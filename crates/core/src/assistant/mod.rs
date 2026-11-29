//! The SQL assistant: from a question to a query that ran, with the flow fixed in code.
//!
//! 1. The code picks the tables ([`select`]) and writes them compactly ([`context`]).
//! 2. The model writes one query as constrained JSON ([`prompt`]).
//! 3. The code checks it with [`guard`] and [`analyze`], the same checks the editor shows.
//! 4. On a problem the model gets the exact diagnostics and tries again, a bounded number of times.
//! 5. The code runs the query read-only.
//!
//! A small local model on a CPU cannot afford long tool-calling loops: each call means seconds of
//! prompt reading. Everything that code can do is done by code, and the model does one thing per
//! call. Query results never go back to the model; it sees only the schema, the question and
//! error messages.

pub mod context;
pub mod describe;
pub mod examples;
pub mod facts;
pub mod hints;
pub mod mschema;
pub mod prompt;
pub mod quotes;
pub mod select;

use std::collections::HashSet;
use std::time::Duration;

use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::analyze::{self, QueryFootprint, Severity};
use crate::connect::Database;
use crate::exec::{self, ExecError, QueryResult};
use crate::guard::{GuardContext, guard};
use crate::llm::{GenerateRequest, LlmError, Message, Provider, Role};
use crate::schema::Schema;

use facts::Facts;
use prompt::{Reply, ReplyFormat};

#[derive(Debug, Clone)]
pub struct Settings {
    pub max_tables: usize,
    /// JSON with a plan for general models, the SQL alone for models trained only on SQL.
    pub reply_format: ReplyFormat,
    /// Queries written for the first attempt; above 1 they vote with their results.
    pub candidates: u8,
    /// For plain-SQL models: the template they were trained on (M-Schema, Chinese instructions)
    /// rather than our rules and examples. Off by default: on our questions `XiYanSQL` 3B got
    /// 9 of 12 with ours and 8 of 12 with its own.
    pub native_prompt: bool,
    /// Every table goes to the model instead of the ones chosen by name: only for comparing the
    /// two approaches in the evaluation.
    pub whole_schema: bool,
    pub schema_budget_tokens: u32,
    pub max_repair_attempts: u8,
    /// A reply is a short plan and one query; this bounds a model that starts rambling.
    pub max_output_tokens: u32,
    pub max_rows: u32,
    pub statement_timeout: Duration,
    /// The question answered just before, with the query that answered it: a question that
    /// names no table ("and in 2024?") continues it.
    pub previous: Option<Previous>,
    /// Tables the user is looking at in the diagram (selected or in focus): a question that
    /// names no table is about them.
    pub viewed: Vec<String>,
    /// The model may not see values from the data (a model API, or the user said never): the
    /// database's error messages are passed on with their quoted values replaced, as a
    /// conversion error quotes the cell it failed on.
    pub redact_values: bool,
}

/// An earlier question and the query that answered it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Previous {
    pub question: String,
    pub sql: String,
}

impl Settings {
    /// Defaults for everything the configuration does not set.
    #[must_use]
    pub fn new(
        schema_budget_tokens: u32,
        max_repair_attempts: u8,
        max_rows: u32,
        statement_timeout: Duration,
    ) -> Self {
        Self {
            max_tables: 8,
            reply_format: ReplyFormat::Json,
            candidates: 1,
            native_prompt: false,
            whole_schema: false,
            schema_budget_tokens,
            max_repair_attempts,
            max_output_tokens: 768,
            max_rows,
            statement_timeout,
            previous: None,
            viewed: Vec::new(),
            redact_values: false,
        }
    }
}

/// Progress, streamed to the interface as it happens.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    /// Several candidate queries ran; `agreeing` of them returned the result that was kept.
    Voted {
        candidates: u8,
        agreeing: u8,
    },
    /// Reading the values of short code lists, once per database: the first question waits for
    /// it, the next ones reuse it.
    ReadingValues,
    /// Tables chosen for the question, by id. `left_out` did not fit the token budget.
    Tables {
        tables: Vec<String>,
        left_out: Vec<String>,
    },
    /// A request to the model; `sent` is the text it receives that it has not seen before.
    Asking {
        attempt: u8,
        sent: String,
    },
    /// The model is writing; `chunks` grows with every piece of the reply.
    Writing {
        attempt: u8,
        chunks: u32,
    },
    Reply {
        attempt: u8,
        plan: String,
        sql: String,
        elapsed_ms: u32,
        prompt_tokens: u32,
        output_tokens: u32,
    },
    /// What was wrong with the reply; another attempt follows if allowed.
    Problems {
        attempt: u8,
        problems: Vec<String>,
    },
    Running {
        sql: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    Query {
        sql: String,
        plan: String,
        footprint: QueryFootprint,
        result: QueryResult,
        /// Things worth knowing about a query that ran: no rows, a join without a relation.
        notes: Vec<String>,
        attempts: u8,
    },
    /// The model needs the user to choose before it can write the query.
    Question { question: String, plan: String },
    /// No attempt passed the checks. The last query, if there was one, is given for the user to
    /// look at and fix in the editor.
    Failed {
        sql: Option<String>,
        plan: String,
        problems: Vec<String>,
        attempts: u8,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum AssistError {
    #[error("the question is empty")]
    EmptyQuestion,
    #[error("the database has no tables to ask about")]
    EmptySchema,
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("cancelled")]
    Cancelled,
}

/// How a checked reply should continue.
enum Verdict {
    /// Final: a question for the user.
    Done(Answer),
    /// The model asked for tables it was not shown, and they exist.
    Widen(Vec<usize>),
    Run {
        sql: String,
        plan: String,
        footprint: QueryFootprint,
        notes: Vec<String>,
    },
    Retry {
        problems: Vec<String>,
        footprint: Option<QueryFootprint>,
    },
}

/// The messages sent so far and what the model has not seen yet.
struct Conversation<'a> {
    schema: &'a Schema,
    facts: &'a Facts,
    settings: &'a Settings,
    question: &'a str,
    /// Values of the database the question names, found once.
    hits: Vec<facts::ValueHit>,
    /// The tables the question is about, for the join paths.
    core: Vec<usize>,
    /// Columns the question names: kept when the schema is cut to fit the budget.
    keep: context::Keep,
    /// What reading the question found, sent under it; written in `open` from the tables that
    /// made it into the prompt, so no note points at a table the model does not see.
    notes: Vec<String>,
    on_step: &'a (dyn Fn(Step) + Send + Sync),
    chosen: Vec<usize>,
    messages: Vec<Message>,
    unsent: String,
    /// Queries that already failed, normalised, to notice a model sending one back unchanged.
    failed: Vec<String>,
    temperature: f32,
    /// The earlier question this one continues, given to the model as the turn before it.
    continued: Option<Previous>,
}

impl<'a> Conversation<'a> {
    fn start(
        schema: &'a Schema,
        facts: &'a Facts,
        settings: &'a Settings,
        question: &'a str,
        on_step: &'a (dyn Fn(Step) + Send + Sync),
    ) -> Self {
        let hits = facts.values_in(question);
        let defined = select::notes_matching(schema, facts, question);
        // Tables holding a value the question names, or a definition it relies on, count as
        // named by it. The definitions are not repeated under the question: tried on the
        // evaluation, a repeated note was followed too literally (a status code where a view
        // was meant) and cost 2 of 57.
        let mut holding_values: Vec<usize> = hits
            .iter()
            .filter_map(|h| schema.tables.iter().position(|t| t.id == h.table_id))
            .chain(defined.iter().map(|d| d.table))
            .collect();
        // A question that names no table continues the previous one, or is about the tables in
        // view: theirs count as named. A question that names its own tables starts afresh.
        // Only names count here: "and in Spain?" or "only the cancelled ones" touch a value or a
        // note, yet they continue the question before.
        let follow_up = select::core_tables(schema, question, &[]).is_empty();
        let mut continued = None;
        if follow_up {
            if let Some(previous) = &settings.previous {
                let footprint = crate::analyze::analyze(&previous.sql, schema);
                let before = holding_values.len();
                holding_values.extend(footprint.tables.iter().filter_map(|t| {
                    let id = t.table_id.as_deref()?;
                    schema.tables.iter().position(|table| table.id == id)
                }));
                if holding_values.len() > before {
                    continued = Some(previous.clone());
                }
            }
            if continued.is_none() {
                holding_values.extend(
                    settings
                        .viewed
                        .iter()
                        .filter_map(|id| schema.tables.iter().position(|t| &t.id == id)),
                );
            }
        }
        let chosen: Vec<usize> = if settings.whole_schema {
            (0..schema.tables.len()).collect()
        } else {
            select::choose(schema, question, settings.max_tables, &holding_values)
        };
        let mut conversation = Self {
            schema,
            facts,
            settings,
            question,
            core: select::core_tables(schema, question, &holding_values),
            keep: select::question_columns(schema, question),
            hits,
            notes: Vec::new(),
            on_step,
            chosen,
            messages: Vec::new(),
            unsent: String::new(),
            failed: Vec::new(),
            temperature: 0.0,
            continued,
        };
        conversation.open();
        conversation
    }

    /// Starts from the instructions with the chosen tables and the question. Starting over
    /// instead of appending keeps the prefix identical for the server's cache.
    fn open(&mut self) {
        let format = self.settings.reply_format;
        let native = format == ReplyFormat::Sql && self.settings.native_prompt;
        let rendered = if native {
            mschema::render(
                self.schema,
                self.facts,
                "db",
                &self.chosen,
                self.settings.schema_budget_tokens,
            )
        } else {
            context::render(
                self.schema,
                self.facts,
                &self.chosen,
                self.settings.schema_budget_tokens,
                &self.keep,
            )
        };
        let sent: Vec<String> = rendered
            .included
            .iter()
            .filter_map(|&i| self.schema.tables.get(i).map(|t| t.id.clone()))
            .collect();
        self.notes = hints::for_question(self.question, self.schema, self.facts, &self.hits, &sent);
        self.notes.extend(select::join_paths(
            self.schema,
            &self.core,
            &rendered.included,
        ));
        if self.continued.is_some() {
            // Without it a short follow-up ("only the cancelled ones") is answered on its own,
            // losing the grouping or the filter of the question before.
            self.notes.push(
                "This question continues the previous one: start from the previous query and \
                 change only what this question asks; keep its grouping, filters and columns."
                    .into(),
            );
        }
        let ids = |indices: &[usize]| {
            indices
                .iter()
                .filter_map(|&i| self.schema.tables.get(i).map(|t| t.id.clone()))
                .collect()
        };
        (self.on_step)(Step::Tables {
            tables: ids(&rendered.included),
            left_out: ids(&rendered.dropped),
        });
        if native {
            // Models made for SQL get the one message they were trained on, nothing else.
            let text = mschema::prompt(
                self.schema.dialect,
                &rendered.text,
                self.question,
                &self.notes,
            );
            self.unsent.clone_from(&text);
            self.messages = vec![Message::new(Role::User, text)];
            return;
        }
        let system = prompt::system(self.schema.dialect, &rendered.text, format);
        let question = prompt::question(self.question, &self.notes);
        let mut messages = vec![Message::new(Role::System, system)];
        // Examples go in as earlier turns: the model sees questions on these very tables
        // answered in the exact format it must use.
        for example in examples::build(self.schema, self.facts, &rendered.included) {
            let reply = example.reply(format);
            messages.push(Message::new(Role::User, example.question));
            messages.push(Message::new(Role::Assistant, reply));
        }
        // The question it continues, answered as the model would have, right before it.
        if let Some(previous) = &self.continued {
            messages.push(Message::new(Role::User, previous.question.clone()));
            messages.push(Message::new(
                Role::Assistant,
                format.example(&[], "", &previous.sql),
            ));
        }
        messages.push(Message::new(Role::User, question));
        self.unsent = messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        self.messages = messages;
    }

    fn request(&mut self, attempt: u8) -> GenerateRequest {
        (self.on_step)(Step::Asking {
            attempt,
            sent: std::mem::take(&mut self.unsent),
        });
        GenerateRequest {
            messages: self.messages.clone(),
            format: self.settings.reply_format.constraint(),
            max_output_tokens: self.settings.max_output_tokens,
            temperature: self.temperature,
            seed: 7,
        }
    }

    fn add_repair(&mut self, problems: &[String], footprint: Option<&QueryFootprint>) {
        let sql = self.last_reply().map_or_default(|r| normalise(&r.sql));
        let repeated = !sql.is_empty() && self.failed.contains(&sql);
        if !sql.is_empty() && !repeated {
            self.failed.push(sql);
        }
        // The same deterministic prompt would produce the same mistake again; a little
        // randomness is what gets a model out of the loop.
        self.temperature = if repeated { 0.5 } else { 0.0 };
        let fix = prompt::repair(
            problems,
            self.schema,
            footprint,
            repeated,
            self.settings.reply_format,
        );
        self.unsent.clone_from(&fix);
        self.messages.push(Message::new(Role::User, fix));
    }

    fn last_reply(&self) -> Option<Reply> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant)
            .and_then(|m| self.settings.reply_format.parse(&m.content).ok())
    }
}

/// Answers `question` with a query that ran on `db`.
///
/// # Errors
///
/// Fails when the question is empty, the model cannot be reached or the user cancels. Queries
/// that keep failing are not an error: they come back as [`Answer::Failed`].
// The inputs are independent of each other; a struct around them would only rename them.
#[allow(clippy::too_many_arguments)]
pub async fn ask<P: Provider>(
    provider: &P,
    db: &Database,
    schema: &Schema,
    facts: &Facts,
    question: &str,
    settings: &Settings,
    on_step: &(dyn Fn(Step) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<Answer, AssistError> {
    let question = question.trim();
    if question.is_empty() {
        return Err(AssistError::EmptyQuestion);
    }
    if schema.tables.is_empty() {
        return Err(AssistError::EmptySchema);
    }

    let mut conversation = Conversation::start(schema, facts, settings, question, on_step);
    let mut attempt = 0u8;
    let mut widened = false;
    let mut join_warning_retried = false;
    loop {
        let request = conversation.request(attempt);
        let progress = |chunks: u32| on_step(Step::Writing { attempt, chunks });
        let generated = match provider.generate(&request, &progress, cancel).await {
            Ok(generated) => generated,
            Err(LlmError::Cancelled) => return Err(AssistError::Cancelled),
            // A conversation that outgrew the window after repairs ends like a failed query,
            // not like an outage: the user still gets the last attempt.
            Err(LlmError::ContextTooLong { .. }) if attempt > 0 => {
                let problems = vec!["the conversation no longer fits the model's context".into()];
                return Ok(gave_up(&conversation, problems, attempt));
            }
            Err(error) => return Err(error.into()),
        };
        conversation
            .messages
            .push(Message::new(Role::Assistant, generated.text.clone()));

        let parsed = settings.reply_format.parse(&generated.text);
        report_reply(on_step, attempt, parsed.as_ref().ok(), &generated);

        let verdict = match parsed {
            Err(message) => Verdict::Retry {
                problems: vec![format!("the reply is not valid JSON: {message}")],
                footprint: None,
            },
            Ok(reply) => judge(
                &conversation,
                reply,
                attempt,
                widened,
                &mut join_warning_retried,
            ),
        };

        let (problems, footprint) = match verdict {
            Verdict::Done(answer) => return Ok(answer),
            Verdict::Widen(extra) => {
                widened = true;
                conversation.chosen.extend(extra);
                conversation.open();
                continue;
            }
            Verdict::Run {
                sql,
                plan,
                footprint,
                notes,
            } => {
                let candidate = Candidate {
                    sql,
                    plan,
                    footprint,
                    notes,
                };
                let outcome = run_candidate(
                    provider,
                    db,
                    &conversation,
                    &request,
                    candidate,
                    attempt,
                    on_step,
                    cancel,
                )
                .await?;
                match outcome {
                    Ok(answer) => return Ok(answer),
                    Err(rejected) => rejected,
                }
            }
            Verdict::Retry {
                problems,
                footprint,
            } => (problems, footprint),
        };

        on_step(Step::Problems {
            attempt,
            problems: problems.clone(),
        });
        if attempt >= settings.max_repair_attempts {
            return Ok(gave_up(&conversation, problems, attempt + 1));
        }
        conversation.add_repair(&problems, footprint.as_ref());
        attempt += 1;
    }
}

fn report_reply(
    on_step: &(dyn Fn(Step) + Send + Sync),
    attempt: u8,
    reply: Option<&Reply>,
    generated: &crate::llm::Generated,
) {
    on_step(Step::Reply {
        attempt,
        plan: reply.map_or_default(|r| r.plan.clone()),
        sql: reply.map_or_default(|r| r.sql.clone()),
        elapsed_ms: generated.elapsed_ms,
        prompt_tokens: generated.prompt_tokens,
        output_tokens: generated.output_tokens,
    });
}

/// A query that passed the checks, waiting to run.
struct Candidate {
    sql: String,
    plan: String,
    footprint: QueryFootprint,
    notes: Vec<String>,
}

/// What running a checked query led to: an answer for the user, or problems for a repair.
type RunOutcome = Result<Answer, (Vec<String>, Option<QueryFootprint>)>;

/// Runs the query of a reply, with a vote among extra candidates on the first attempt when the
/// settings ask for it.
#[allow(clippy::too_many_arguments)] // Everything the run needs; grouping them would only rename them.
async fn run_candidate<P: Provider>(
    provider: &P,
    db: &Database,
    conversation: &Conversation<'_>,
    request: &GenerateRequest,
    candidate: Candidate,
    attempt: u8,
    on_step: &(dyn Fn(Step) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<RunOutcome, AssistError> {
    let settings = conversation.settings;
    if attempt == 0 && settings.candidates > 1 {
        return vote(
            provider,
            db,
            conversation,
            request,
            candidate,
            on_step,
            cancel,
        )
        .await;
    }
    let Candidate {
        sql,
        plan,
        footprint,
        notes,
    } = candidate;
    match execute(db, &sql, settings, on_step, cancel).await {
        Ok(result) => Ok(Ok(answered(sql, plan, footprint, result, notes, attempt))),
        Err(ExecError::Cancelled) => Err(AssistError::Cancelled),
        // Asking a small model to make a slow query fast rarely works; the user decides what to
        // do with it.
        Err(error @ ExecError::Timeout(_)) => Ok(Ok(Answer::Failed {
            sql: Some(sql),
            plan,
            problems: vec![error.to_string()],
            attempts: attempt + 1,
        })),
        Err(error) => Ok(Err((
            vec![refusal(&error, settings, &db_schema_names(&footprint))],
            Some(footprint),
        ))),
    }
}

/// What goes back to the model when the database refused a query.
fn refusal(error: &ExecError, settings: &Settings, names: &HashSet<String>) -> String {
    let message = error.to_string();
    let message = if settings.redact_values {
        redact_quoted(&message, names)
    } else {
        message
    };
    format!("the database refused it: {message}")
}

/// The names a refusal may quote without revealing data: the tables and columns the query used.
fn db_schema_names(footprint: &QueryFootprint) -> HashSet<String> {
    footprint
        .tables
        .iter()
        .flat_map(|t| [Some(t.name.clone()), t.alias.clone()])
        .chain(footprint.columns.iter().map(|c| Some(c.column.clone())))
        .flatten()
        .map(|name| name.to_lowercase())
        .collect()
}

/// Replaces every quoted part of `text` that is not one of `names` with `<value>`. Engines quote
/// the value they failed on (`invalid input syntax for type integer: "Mario"`, `Could not
/// convert string 'Mario'`) as well as identifiers; only the identifiers are schema.
#[must_use]
pub fn redact_quoted<S: std::hash::BuildHasher>(text: &str, names: &HashSet<String, S>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(['\'', '"', '`']) {
        let quote = rest[start..].chars().next().unwrap_or('"');
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find(quote) else {
            // An unclosed quote: everything after it may be the value.
            out.push(quote);
            out.push_str("<value>");
            return out;
        };
        let inner = &after[..end];
        out.push(quote);
        if names.contains(&inner.to_lowercase()) {
            out.push_str(inner);
        } else {
            out.push_str("<value>");
        }
        out.push(quote);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Temperature for the extra candidates: enough to vary the query, not enough to stray.
const CANDIDATE_TEMPERATURE: f32 = 0.7;

/// Writes more candidates for the same prompt, runs every one that passes the checks, and keeps
/// the result most of them agree on. A small model that is right most of the time is right more
/// often by majority, and its occasional odd query is outvoted. Ties go to the first candidate,
/// written at temperature 0.
///
/// Returns the problems of the first candidate when no candidate runs, for the repair loop.
async fn vote<P: Provider>(
    provider: &P,
    db: &Database,
    conversation: &Conversation<'_>,
    request: &GenerateRequest,
    first: Candidate,
    on_step: &(dyn Fn(Step) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<RunOutcome, AssistError> {
    let settings = conversation.settings;
    let mut ran: Vec<(Candidate, QueryResult)> = Vec::new();
    let mut first_problem = None;
    match execute(db, &first.sql, settings, on_step, cancel).await {
        Ok(result) => ran.push((first, result)),
        Err(ExecError::Cancelled) => return Err(AssistError::Cancelled),
        Err(error) => {
            first_problem = Some((
                vec![refusal(
                    &error,
                    settings,
                    &db_schema_names(&first.footprint),
                )],
                Some(first.footprint),
            ));
        }
    }

    let total = settings.candidates.min(7);
    for seed in 1..total {
        let mut extra = request.clone();
        extra.temperature = CANDIDATE_TEMPERATURE;
        extra.seed = 7 + u32::from(seed);
        let generated = match provider.generate(&extra, &|_| {}, cancel).await {
            Ok(generated) => generated,
            Err(LlmError::Cancelled) => return Err(AssistError::Cancelled),
            // An extra candidate is a bonus: a failed one is simply not counted.
            Err(_) => continue,
        };
        let Ok(reply) = settings.reply_format.parse(&generated.text) else {
            continue;
        };
        if reply.sql.trim().is_empty() {
            continue;
        }
        let mut warned = true;
        let Verdict::Run {
            sql,
            plan,
            footprint,
            notes,
        } = check(
            conversation.schema,
            reply,
            settings,
            settings.max_repair_attempts,
            &mut warned,
        )
        else {
            continue;
        };
        match quiet_execute(db, &sql, settings, cancel).await {
            Ok(result) => ran.push((
                Candidate {
                    sql,
                    plan,
                    footprint,
                    notes,
                },
                result,
            )),
            Err(ExecError::Cancelled) => return Err(AssistError::Cancelled),
            Err(_) => {}
        }
    }

    if ran.is_empty() {
        return Ok(Err(first_problem.unwrap_or_else(|| {
            (vec!["no candidate query could run".into()], None)
        })));
    }
    // Candidates are grouped by what they return, not by how they are written.
    let prints: Vec<String> = ran
        .iter()
        .map(|(_, r)| crate::eval::fingerprint(r))
        .collect();
    let mut best = 0;
    let mut best_votes = 0;
    for (i, print) in prints.iter().enumerate() {
        let votes = prints.iter().filter(|p| *p == print).count();
        if votes > best_votes {
            best = i;
            best_votes = votes;
        }
    }
    on_step(Step::Voted {
        candidates: u8::try_from(ran.len()).unwrap_or(u8::MAX),
        agreeing: u8::try_from(best_votes).unwrap_or(u8::MAX),
    });
    let (winner, result) = ran.swap_remove(best);
    on_step(Step::Running {
        sql: winner.sql.clone(),
    });
    Ok(Ok(answered(
        winner.sql,
        winner.plan,
        winner.footprint,
        result,
        winner.notes,
        0,
    )))
}

/// Runs a checked query without announcing it: extra candidates are not shown one by one.
async fn quiet_execute(
    db: &Database,
    sql: &str,
    settings: &Settings,
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    let guarded = guard(
        sql,
        &GuardContext {
            dialect: db.kind().dialect(),
            max_rows: settings.max_rows,
        },
    )
    .map_err(|_| ExecError::Interrupted)?;
    exec::run(db, &guarded, settings.statement_timeout, cancel).await
}

/// Decides what a parsed reply leads to, without running anything.
fn judge(
    conversation: &Conversation<'_>,
    reply: Reply,
    attempt: u8,
    widened: bool,
    join_warning_retried: &mut bool,
) -> Verdict {
    let schema = conversation.schema;
    // A reply with a query gets its query run even if it also asks something: small models add
    // questions they do not need, and the result answers most of them. A "question" that only
    // repeats the user's words is not one.
    if reply.sql.trim().is_empty()
        && !reply.question.trim().is_empty()
        && normalise(&reply.question) != normalise(conversation.question)
    {
        return Verdict::Done(Answer::Question {
            question: reply.question,
            plan: reply.plan,
        });
    }
    if reply.sql.trim().is_empty() {
        // Tables the model asked for are added once; asking again for more is a problem to fix.
        let extra = resolve_missing(schema, &reply.missing_tables, &conversation.chosen);
        if !widened && !extra.is_empty() {
            return Verdict::Widen(extra);
        }
        return Verdict::Retry {
            problems: vec![missing_problem(schema, &reply)],
            footprint: None,
        };
    }
    check(
        schema,
        reply,
        conversation.settings,
        attempt,
        join_warning_retried,
    )
}

fn answered(
    sql: String,
    plan: String,
    footprint: QueryFootprint,
    result: QueryResult,
    mut notes: Vec<String>,
    attempt: u8,
) -> Answer {
    if result.rows.is_empty() {
        notes.push("The query returned no rows: check the values in the filters.".into());
    }
    Answer::Query {
        sql,
        plan,
        footprint,
        result,
        notes,
        attempts: attempt + 1,
    }
}

fn gave_up(conversation: &Conversation<'_>, problems: Vec<String>, attempts: u8) -> Answer {
    let last = conversation.last_reply();
    Answer::Failed {
        sql: last
            .as_ref()
            .map(|r| r.sql.clone())
            .filter(|s| !s.trim().is_empty()),
        plan: last.map_or_else(String::new, |r| r.plan),
        problems,
        attempts,
    }
}

/// Tables named by the model that exist and are not shown yet.
fn resolve_missing(schema: &Schema, names: &[String], chosen: &[usize]) -> Vec<usize> {
    let mut found = Vec::new();
    for name in names.iter().take(8) {
        let parts: Vec<String> = name
            .split('.')
            .map(|p| p.trim_matches(['"', '`']).to_owned())
            .collect();
        if let Some(index) = schema.resolve_table_index(&parts)
            && !chosen.contains(&index)
            && !found.contains(&index)
        {
            found.push(index);
        }
    }
    found
}

fn missing_problem(schema: &Schema, reply: &Reply) -> String {
    if reply.missing_tables.is_empty() {
        return "the reply has no SQL".into();
    }
    // Listing every table is what lets the model pick a real one; capped for huge schemas.
    let names: Vec<String> = schema
        .tables
        .iter()
        .take(60)
        .map(|t| context::sql_name(schema.dialect, t))
        .collect();
    format!(
        "these tables do not exist: {}. The database has: {}",
        reply.missing_tables.join(", "),
        names.join(", ")
    )
}

/// The checks the editor runs, plus the guard. Errors always ask for a repair; a join without a
/// relation asks once, since it is usually a wrong column but can be deliberate.
fn check(
    schema: &Schema,
    reply: Reply,
    settings: &Settings,
    attempt: u8,
    join_warning_retried: &mut bool,
) -> Verdict {
    let mut reply = reply;
    reply.sql = quotes::single_quote_strings(&reply.sql, schema);
    let sql = reply.sql.as_str();
    if let Err(error) = guard(
        sql,
        &GuardContext {
            dialect: schema.dialect,
            max_rows: settings.max_rows,
        },
    ) {
        return Verdict::Retry {
            problems: vec![error.to_string()],
            footprint: None,
        };
    }
    let footprint = analyze::analyze(sql, schema);
    // Half of a composite key is only a warning in the editor, where a person decides; from
    // the model it is a mistake every time, so it always asks for a fix.
    let must_fix = |d: &&crate::analyze::Diagnostic| {
        d.severity == Severity::Error || d.kind == crate::analyze::DiagnosticKind::PartialKey
    };
    let errors: Vec<String> = footprint
        .diagnostics
        .iter()
        .filter(must_fix)
        .map(|d| d.message.clone())
        .collect();
    let warnings: Vec<String> = footprint
        .diagnostics
        .iter()
        .filter(|d| !must_fix(d))
        .map(|d| d.message.clone())
        .collect();
    let can_retry = attempt < settings.max_repair_attempts;
    if !errors.is_empty() {
        return Verdict::Retry {
            problems: errors,
            footprint: Some(footprint),
        };
    }
    if !warnings.is_empty() && !*join_warning_retried && can_retry {
        *join_warning_retried = true;
        return Verdict::Retry {
            problems: warnings,
            footprint: Some(footprint),
        };
    }
    Verdict::Run {
        sql: reply.sql,
        plan: reply.plan,
        footprint,
        notes: warnings,
    }
}

async fn execute(
    db: &Database,
    sql: &str,
    settings: &Settings,
    on_step: &(dyn Fn(Step) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<QueryResult, ExecError> {
    // Already checked, so this cannot fail; guarding again keeps the GuardedQuery type the only
    // way into the executor.
    let guarded = guard(
        sql,
        &GuardContext {
            dialect: db.kind().dialect(),
            max_rows: settings.max_rows,
        },
    )
    .map_err(|_| ExecError::Interrupted)?;
    on_step(Step::Running {
        sql: guarded.sql().to_owned(),
    });
    exec::run(db, &guarded, settings.statement_timeout, cancel).await
}

/// Whitespace and case do not make a different query.
fn normalise(sql: &str) -> String {
    sql.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(';')
        .to_lowercase()
}

#[cfg(test)]
mod tests;
