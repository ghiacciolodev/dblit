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
pub mod examples;
pub mod facts;
pub mod hints;
pub mod prompt;
pub mod select;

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
use prompt::Reply;

#[derive(Debug, Clone)]
pub struct Settings {
    pub max_tables: usize,
    /// Every table goes to the model instead of the ones chosen by name: only for comparing the
    /// two approaches in the evaluation.
    pub whole_schema: bool,
    pub schema_budget_tokens: u32,
    pub max_repair_attempts: u8,
    /// A reply is a short plan and one query; this bounds a model that starts rambling.
    pub max_output_tokens: u32,
    pub max_rows: u32,
    pub statement_timeout: Duration,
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
            whole_schema: false,
            schema_budget_tokens,
            max_repair_attempts,
            max_output_tokens: 768,
            max_rows,
            statement_timeout,
        }
    }
}

/// Progress, streamed to the interface as it happens.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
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
    /// What reading the question found, sent under it.
    notes: Vec<String>,
    on_step: &'a (dyn Fn(Step) + Send + Sync),
    chosen: Vec<usize>,
    messages: Vec<Message>,
    unsent: String,
    /// Queries that already failed, normalised, to notice a model sending one back unchanged.
    failed: Vec<String>,
    temperature: f32,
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
        let holding_values: Vec<usize> = hits
            .iter()
            .filter_map(|h| schema.tables.iter().position(|t| t.id == h.table_id))
            .collect();
        let mut conversation = Self {
            schema,
            facts,
            settings,
            question,
            notes: hints::for_question(question, schema, &hits),
            on_step,
            chosen: if settings.whole_schema {
                (0..schema.tables.len()).collect()
            } else {
                select::choose(schema, question, settings.max_tables, &holding_values)
            },
            messages: Vec::new(),
            unsent: String::new(),
            failed: Vec::new(),
            temperature: 0.0,
        };
        conversation.open();
        conversation
    }

    /// Starts from the instructions with the chosen tables and the question. Starting over
    /// instead of appending keeps the prefix identical for the server's cache.
    fn open(&mut self) {
        let rendered = context::render(
            self.schema,
            self.facts,
            &self.chosen,
            self.settings.schema_budget_tokens,
        );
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
        let system = prompt::system(self.schema.dialect, &rendered.text);
        let question = prompt::question(self.question, &self.notes);
        let mut messages = vec![Message::new(Role::System, system)];
        // Examples go in as earlier turns: the model sees questions on these very tables
        // answered in the exact format it must use.
        for example in examples::build(self.schema, self.facts, &rendered.included) {
            messages.push(Message::new(Role::User, example.question));
            messages.push(Message::new(Role::Assistant, example.reply));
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
            format: prompt::reply_schema(),
            max_output_tokens: self.settings.max_output_tokens,
            temperature: self.temperature,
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
        let fix = prompt::repair(problems, self.schema, footprint, repeated);
        self.unsent.clone_from(&fix);
        self.messages.push(Message::new(Role::User, fix));
    }

    fn last_reply(&self) -> Option<Reply> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant)
            .and_then(|m| prompt::parse_reply(&m.content).ok())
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

        let parsed = prompt::parse_reply(&generated.text);
        let (plan, sql) = parsed.as_ref().map_or_else(
            |_| (String::new(), String::new()),
            |r| (r.plan.clone(), r.sql.clone()),
        );
        on_step(Step::Reply {
            attempt,
            plan,
            sql,
            elapsed_ms: generated.elapsed_ms,
            prompt_tokens: generated.prompt_tokens,
            output_tokens: generated.output_tokens,
        });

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
            } => match execute(db, &sql, settings, on_step, cancel).await {
                Ok(result) => return Ok(answered(sql, plan, footprint, result, notes, attempt)),
                Err(ExecError::Cancelled) => return Err(AssistError::Cancelled),
                // Asking a small model to make a slow query fast rarely works; the user decides
                // what to do with it.
                Err(error @ ExecError::Timeout(_)) => {
                    return Ok(Answer::Failed {
                        sql: Some(sql),
                        plan,
                        problems: vec![error.to_string()],
                        attempts: attempt + 1,
                    });
                }
                Err(error) => (
                    vec![format!("the database refused it: {error}")],
                    Some(footprint),
                ),
            },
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
    let errors: Vec<String> = footprint
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    let warnings: Vec<String> = footprint
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Warning)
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
