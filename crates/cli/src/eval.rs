//! `dblit-cli eval`: runs the question set against the assistant and measures how often its
//! result matches the gold query's, how long it takes and where it goes wrong.
//!
//! One question at a time, as the app asks them: running several at once on a CPU would only
//! make each slower and the timings meaningless.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use dblit_core::analyze;
use dblit_core::assistant::prompt::ReplyFormat;
use dblit_core::assistant::{self, Answer, AssistError, Settings, Step};
use dblit_core::config::Config;
use dblit_core::connect::Database;
use dblit_core::eval::{self, Case, Difficulty};
use dblit_core::exec::{self, QueryResult};
use dblit_core::guard::{GuardContext, guard};
use dblit_core::llm::{LlmError, Model, Provider};
use dblit_core::schema::{self, Schema};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

/// Gold results and answers are compared in full, so the row cap is far above any question's.
const MAX_ROWS: u32 = 100_000;
/// After this many questions the average time is a fair guess for the rest.
const ESTIMATE_AFTER: usize = 3;

pub struct Options {
    pub file: PathBuf,
    pub dataset: PathBuf,
    pub model: Option<String>,
    pub limit: Option<usize>,
    pub only: Vec<String>,
    pub repairs: Option<u8>,
    pub whole_schema: bool,
    pub candidates: Option<u8>,
    pub native_prompt: bool,
    /// Notes file; `None` looks for `<dataset>-notes.toml` next to the dataset.
    pub notes: Option<PathBuf>,
    pub no_notes: bool,
    /// Descriptions a model wrote (`dblit-cli describe`), shown where there is no note.
    pub descriptions: Option<PathBuf>,
    pub out: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Correct,
    /// Ran, but the result differs from the gold one.
    Wrong,
    /// Asked the user instead of answering.
    Asked,
    /// No attempt passed the checks.
    Failed,
    /// The model answered with an error or something unusable.
    Error,
}

#[derive(Debug, Serialize)]
struct Record {
    id: String,
    difficulty: Difficulty,
    tags: Vec<String>,
    question: String,
    outcome: Outcome,
    sql: Option<String>,
    attempts: u8,
    seconds: f64,
    prompt_tokens: u32,
    output_tokens: u32,
    /// Tables sent to the model and tables the gold query needs: when the second set is not
    /// inside the first, the selection is to blame, not the model.
    tables_sent: Vec<String>,
    gold_tables: Vec<String>,
    detail: Option<String>,
}

#[derive(Debug, Serialize)]
struct Report {
    model: String,
    dataset: String,
    database: String,
    started_unix: u64,
    max_repair_attempts: u8,
    whole_schema: bool,
    /// The notes file the run used, if any: results with and without notes are not comparable.
    notes: Option<String>,
    /// The descriptions file the run used, if any.
    descriptions: Option<String>,
    context_tokens: u32,
    schema_budget_tokens: u32,
    /// What Ollama reported for the model in memory at the end: weights plus context cache.
    memory_bytes: Option<u64>,
    records: Vec<Record>,
}

/// What one question's steps added up to.
#[derive(Default)]
struct Trace {
    tables: Vec<String>,
    prompt_tokens: u32,
    output_tokens: u32,
}

pub async fn run(config: &Config, options: &Options) -> anyhow::Result<()> {
    let mut cases = eval::load(&options.dataset)?;
    if !options.only.is_empty() {
        cases.retain(|c| options.only.contains(&c.id));
    }
    if let Some(limit) = options.limit {
        cases.truncate(limit);
    }
    anyhow::ensure!(!cases.is_empty(), "no questions to run");

    let db = Database::open_file(&options.file)
        .await
        .with_context(|| format!("cannot open {}", options.file.display()))?;
    let mut schema = schema::introspect(&db).await?;
    schema::infer_relations(&mut schema);

    let llm = &config.llm;
    let provider = Model::from_config(
        llm,
        options.model.as_deref(),
        dblit_core::secrets::api_key(
            &dblit_core::secrets::KeychainStore,
            llm.api.service,
            llm.api.url.as_str(),
        ),
    )?;
    let model = provider.model().to_owned();
    let timeout = Duration::from_millis(u64::from(config.limits.statement_timeout_ms.get()));
    let mut settings = settings_for(config, options, &model, timeout);
    // The same rule as the app: a model API gets the schema and the notes, never values.
    let values = provider.may_see_values(config.privacy.sample_rows_to_model);
    settings.redact_values = !values;
    let (facts, notes_file) = facts_for(&db, &schema, options, values).await?;

    print_header(cases.len(), &model, &settings, notes_file.as_deref());
    println!(
        "server: {}, values from the data: {}",
        provider.url(),
        if values { "sent" } else { "not sent" }
    );
    let started = Instant::now();
    let mut records = Vec::with_capacity(cases.len());
    for (index, case) in cases.iter().enumerate() {
        let record = run_case(&provider, &db, &schema, &facts, &settings, case, timeout).await?;
        println!(
            "[{:>2}/{}] {:<9} {:<6} {:<7} {} att {:>5.1} s{}",
            index + 1,
            cases.len(),
            record.id,
            format!("{:?}", record.difficulty).to_lowercase(),
            format!("{:?}", record.outcome).to_lowercase(),
            record.attempts,
            record.seconds,
            record
                .detail
                .as_deref()
                .map_or_default(|d| format!("  {d}"))
        );
        records.push(record);
        if index + 1 == ESTIMATE_AFTER && cases.len() > ESTIMATE_AFTER {
            let each = started.elapsed().as_secs_f64() / float(ESTIMATE_AFTER);
            println!(
                "about {:.0} minutes left",
                each * float(cases.len() - ESTIMATE_AFTER) / 60.0
            );
        }
    }

    let memory_bytes = match &provider {
        Model::Local(ollama) => ollama.loaded().await.ok().and_then(|models| {
            models
                .into_iter()
                .find(|(name, _)| *name == model)
                .map(|(_, size)| size)
        }),
        Model::Api(_) | Model::Anthropic(_) => None,
    };
    let report = Report {
        model,
        dataset: options.dataset.display().to_string(),
        database: options.file.display().to_string(),
        started_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        max_repair_attempts: settings.max_repair_attempts,
        whole_schema: settings.whole_schema,
        notes: notes_file.as_ref().map(|p| p.display().to_string()),
        descriptions: options
            .descriptions
            .as_ref()
            .map(|p| p.display().to_string()),
        context_tokens: provider.context_tokens(),
        schema_budget_tokens: settings.schema_budget_tokens,
        memory_bytes,
        records,
    };
    print_summary(&report, started.elapsed());
    if let Some(out) = &options.out {
        write_report(&report, out)?;
        println!("details written to {}", out.display());
    }
    Ok(())
}

fn settings_for(config: &Config, options: &Options, model: &str, timeout: Duration) -> Settings {
    let llm = &config.llm;
    let mut settings = Settings::new(
        llm.schema_budget_tokens.get(),
        options.repairs.unwrap_or(llm.max_repair_attempts.get()),
        MAX_ROWS,
        timeout,
    );
    settings.reply_format = ReplyFormat::resolve(llm.reply_format, model);
    if settings.reply_format == ReplyFormat::Sql {
        settings.candidates = options.candidates.unwrap_or(llm.candidates).clamp(1, 7);
        settings.native_prompt = options.native_prompt;
    }
    settings.whole_schema = options.whole_schema;
    settings
}

fn print_header(questions: usize, model: &str, settings: &Settings, notes: Option<&Path>) {
    println!(
        "{questions} questions, model {model}, repairs {}, {}",
        settings.max_repair_attempts,
        if settings.whole_schema {
            "whole schema"
        } else {
            "tables chosen by name"
        }
    );
    println!(
        "notes: {}",
        notes.map_or_else(|| "none".to_owned(), |p| p.display().to_string())
    );
}

/// The column facts read from the data, plus the notes the run uses, if any.
async fn facts_for(
    db: &Database,
    schema: &Schema,
    options: &Options,
    values: bool,
) -> anyhow::Result<(dblit_core::assistant::facts::Facts, Option<PathBuf>)> {
    let mut facts = if values {
        dblit_core::assistant::facts::gather(db, schema, &CancellationToken::new()).await
    } else {
        dblit_core::assistant::facts::Facts::default()
    };
    let notes_file = notes_path(options);
    if let Some(path) = &notes_file {
        let notes = eval::load_notes(path)?;
        facts.set_notes(notes.into_iter().map(|n| (n.table_id, n.column, n.text)));
    }
    if let Some(path) = &options.descriptions {
        let descriptions = eval::load_notes(path)?;
        facts.set_descriptions(
            descriptions
                .into_iter()
                .map(|n| (n.table_id, n.column, n.text)),
        );
        println!("descriptions: {}", path.display());
    }
    Ok((facts, notes_file))
}

/// The notes the run uses: the given file, else `<dataset>-notes.toml` when it exists.
fn notes_path(options: &Options) -> Option<PathBuf> {
    if options.no_notes {
        return None;
    }
    if let Some(path) = &options.notes {
        return Some(path.clone());
    }
    let stem = options.dataset.file_stem()?.to_string_lossy().into_owned();
    let guess = options.dataset.with_file_name(format!("{stem}-notes.toml"));
    guess.exists().then_some(guess)
}

/// The settings for one case: a follow-up gets the question it continues.
fn with_previous(settings: &Settings, case: &Case) -> Settings {
    let mut settings = settings.clone();
    settings.previous = match (&case.previous_question, &case.previous_sql) {
        (Some(question), Some(sql)) => Some(assistant::Previous {
            question: question.clone(),
            sql: sql.clone(),
        }),
        _ => None,
    };
    settings
}

async fn run_case(
    provider: &Model,
    db: &Database,
    schema: &Schema,
    facts: &dblit_core::assistant::facts::Facts,
    settings: &Settings,
    case: &Case,
    timeout: Duration,
) -> anyhow::Result<Record> {
    let gold = run_gold(db, schema, case, timeout)
        .await
        .with_context(|| format!("the gold query of {} does not run", case.id))?;
    let gold_tables = tables_of(&case.gold_sql, schema);

    let trace = Mutex::new(Trace::default());
    let on_step = |step: Step| {
        let mut trace = trace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match step {
            Step::Tables { tables, .. } => trace.tables = tables,
            Step::Reply {
                prompt_tokens,
                output_tokens,
                ..
            } => {
                trace.prompt_tokens += prompt_tokens;
                trace.output_tokens += output_tokens;
            }
            _ => {}
        }
    };
    let started = Instant::now();
    let answer = assistant::ask(
        provider,
        db,
        schema,
        facts,
        &case.question,
        &with_previous(settings, case),
        &on_step,
        &CancellationToken::new(),
    )
    .await;
    let seconds = started.elapsed().as_secs_f64();
    let trace = trace
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (outcome, sql, attempts, detail) = match answer {
        Ok(Answer::Query {
            sql,
            result,
            attempts,
            ..
        }) => {
            let correct = eval::same_result(&gold, &result, case.order_matters);
            let detail = (!correct)
                .then(|| format!("{} rows, expected {}", result.rows.len(), gold.rows.len()));
            let outcome = if correct {
                Outcome::Correct
            } else {
                Outcome::Wrong
            };
            (outcome, Some(sql), attempts, detail)
        }
        Ok(Answer::Question { question, .. }) => (Outcome::Asked, None, 1, Some(question)),
        Ok(Answer::Failed {
            sql,
            problems,
            attempts,
            ..
        }) => (Outcome::Failed, sql, attempts, problems.first().cloned()),
        // Without Ollama or the model every question would fail the same way: stop here.
        Err(AssistError::Llm(
            error @ (LlmError::Unreachable { .. } | LlmError::ModelMissing(_)),
        )) => {
            return Err(error.into());
        }
        Err(error) => (Outcome::Error, None, 0, Some(error.to_string())),
    };

    Ok(Record {
        id: case.id.clone(),
        difficulty: case.difficulty,
        tags: case.tags.clone(),
        question: case.question.clone(),
        outcome,
        sql,
        attempts,
        seconds,
        prompt_tokens: trace.prompt_tokens,
        output_tokens: trace.output_tokens,
        tables_sent: trace.tables,
        gold_tables,
        detail,
    })
}

async fn run_gold(
    db: &Database,
    schema: &Schema,
    case: &Case,
    timeout: Duration,
) -> anyhow::Result<QueryResult> {
    let guarded = guard(
        &case.gold_sql,
        &GuardContext {
            dialect: schema.dialect,
            max_rows: MAX_ROWS,
        },
    )?;
    Ok(exec::run(db, &guarded, timeout, &CancellationToken::new()).await?)
}

fn tables_of(sql: &str, schema: &Schema) -> Vec<String> {
    let mut tables: Vec<String> = analyze::analyze(sql, schema)
        .tables
        .into_iter()
        .filter_map(|t| t.table_id)
        .collect();
    tables.sort();
    tables.dedup();
    tables
}

fn print_summary(report: &Report, elapsed: Duration) {
    let records = &report.records;
    let correct = |rs: &[&Record]| rs.iter().filter(|r| r.outcome == Outcome::Correct).count();
    let line = |label: &str, rs: &[&Record]| {
        if !rs.is_empty() {
            println!(
                "  {label:<12} {:>3}/{:<3} {:>5.1}%",
                correct(rs),
                rs.len(),
                100.0 * float(correct(rs)) / float(rs.len())
            );
        }
    };

    println!("\naccuracy");
    let all: Vec<&Record> = records.iter().collect();
    line("all", &all);
    for difficulty in [Difficulty::Easy, Difficulty::Medium, Difficulty::Hard] {
        let rs: Vec<&Record> = all
            .iter()
            .copied()
            .filter(|r| r.difficulty == difficulty)
            .collect();
        line(&format!("{difficulty:?}").to_lowercase(), &rs);
    }
    for tag in [
        "english",
        "coded",
        "date-format",
        "join",
        "revenue",
        "hierarchy",
    ] {
        let rs: Vec<&Record> = all
            .iter()
            .copied()
            .filter(|r| r.tags.iter().any(|t| t == tag))
            .collect();
        line(tag, &rs);
    }

    let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
    for r in records {
        *outcomes
            .entry(format!("{:?}", r.outcome).to_lowercase())
            .or_default() += 1;
    }
    println!(
        "\noutcomes: {}",
        outcomes
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    );

    let repaired = records
        .iter()
        .filter(|r| r.outcome == Outcome::Correct && r.attempts > 1)
        .count();
    let selection_missed = records
        .iter()
        .filter(|r| r.gold_tables.iter().any(|t| !r.tables_sent.contains(t)))
        .count();
    let mut seconds: Vec<f64> = records.iter().map(|r| r.seconds).collect();
    seconds.sort_by(f64::total_cmp);
    let median = seconds.get(seconds.len() / 2).copied().unwrap_or(0.0);
    let mean = seconds.iter().sum::<f64>() / float(seconds.len().max(1));
    println!("correct after a repair: {repaired}");
    println!("questions where a needed table was not sent: {selection_missed}");
    println!(
        "time per question: median {median:.1} s, mean {mean:.1} s, slowest {:.1} s; total {:.1} min",
        seconds.last().copied().unwrap_or(0.0),
        elapsed.as_secs_f64() / 60.0
    );
    if let Some(bytes) = report.memory_bytes {
        println!(
            "model in memory: {:.1} GB",
            f64::from(u32::try_from(bytes / 1_000_000).unwrap_or(u32::MAX)) / 1000.0
        );
    }
}

fn write_report(report: &Report, out: &Path) -> anyhow::Result<()> {
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(out, json).with_context(|| format!("cannot write {}", out.display()))
}

/// Counts become floats only for percentages and averages; they never come near 2^32.
fn float(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}
