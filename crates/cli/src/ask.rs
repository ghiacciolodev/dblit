//! `dblit-cli ask`: one question to the assistant from the terminal, with every step printed.
//! The same pipeline as the app, so trying a model or a prompt change needs no window.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Context;
use dblit_core::assistant::prompt::ReplyFormat;
use dblit_core::assistant::{self, Answer, Settings, Step};
use dblit_core::config::Config;
use dblit_core::connect::Database;
use dblit_core::exec::Cell;
use dblit_core::llm::{GenerateRequest, Generated, LlmError, Model, Provider};
use dblit_core::schema;
use tokio_util::sync::CancellationToken;

/// Rows printed from the result; the rest are counted.
const PRINTED_ROWS: usize = 10;

pub async fn run(
    config: &Config,
    file: &Path,
    model: Option<&str>,
    question: &str,
    dry_run: bool,
    notes: Option<&Path>,
) -> anyhow::Result<bool> {
    let db = Database::open_file(file)
        .await
        .with_context(|| format!("cannot open {}", file.display()))?;
    let mut schema = schema::introspect(&db).await?;
    schema::infer_relations(&mut schema);

    let llm = &config.llm;
    let provider = Model::from_config(
        llm,
        model,
        dblit_core::secrets::api_key(
            &dblit_core::secrets::KeychainStore,
            llm.api.service,
            llm.api.url.as_str(),
        ),
    )?;
    let model = provider.model().to_owned();
    let mut settings = Settings::new(
        llm.schema_budget_tokens.get(),
        llm.max_repair_attempts.get(),
        config.limits.max_rows.get(),
        Duration::from_millis(u64::from(config.limits.statement_timeout_ms.get())),
    );
    settings.reply_format = ReplyFormat::resolve(llm.reply_format, &model);
    if settings.reply_format == ReplyFormat::Sql {
        settings.candidates = llm.candidates.clamp(1, 7);
    }

    // A model API gets the schema and the notes, never values read from the data.
    settings.redact_values = !provider.may_see_values(config.privacy.sample_rows_to_model);
    let mut facts = if provider.may_see_values(config.privacy.sample_rows_to_model) {
        dblit_core::assistant::facts::gather(&db, &schema, &CancellationToken::new()).await
    } else {
        dblit_core::assistant::facts::Facts::default()
    };
    if let Some(path) = notes {
        let notes = dblit_core::eval::load_notes(path)?;
        facts.set_notes(notes.into_iter().map(|n| (n.table_id, n.column, n.text)));
    }
    if dry_run {
        // Stops at the first request: what the model would read, with nothing loaded or run.
        let answer = assistant::ask(
            &DryRun,
            &db,
            &schema,
            &facts,
            question,
            &settings,
            &|_| {},
            &CancellationToken::new(),
        )
        .await;
        return Ok(matches!(answer, Err(assistant::AssistError::Cancelled)));
    }
    eprintln!("model: {model} at {}", provider.url());
    let started = Instant::now();
    let answer = assistant::ask(
        &provider,
        &db,
        &schema,
        &facts,
        question,
        &settings,
        &print_step,
        &CancellationToken::new(),
    )
    .await?;
    eprintln!("total: {:.1} s", started.elapsed().as_secs_f64());
    Ok(print_answer(answer))
}

/// Prints the answer; true when it is a query that ran or a question for the user.
fn print_answer(answer: Answer) -> bool {
    match answer {
        Answer::Query {
            sql,
            plan,
            result,
            notes,
            attempts,
            ..
        } => {
            println!("plan: {plan}\nattempts: {attempts}\n{sql}\n");
            println!(
                "{}",
                result
                    .columns
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
            for row in result.rows.iter().take(PRINTED_ROWS) {
                println!("{}", row.iter().map(cell).collect::<Vec<_>>().join(" | "));
            }
            if result.rows.len() > PRINTED_ROWS {
                println!("... {} rows in all", result.rows.len());
            }
            for note in notes {
                println!("note: {note}");
            }
            true
        }
        Answer::Question { question, .. } => {
            println!("the model asks: {question}");
            true
        }
        Answer::Failed {
            sql,
            problems,
            attempts,
            ..
        } => {
            println!("failed after {attempts} attempts");
            for problem in problems {
                println!("- {problem}");
            }
            if let Some(sql) = sql {
                println!("last query:\n{sql}");
            }
            false
        }
    }
}

/// A provider that prints the request and declines it.
struct DryRun;

impl Provider for DryRun {
    fn model(&self) -> &'static str {
        "dry run"
    }

    fn context_tokens(&self) -> u32 {
        u32::MAX
    }

    // The trait method is async; printing needs no waiting.
    #[allow(clippy::unused_async_trait_impl)]
    async fn generate(
        &self,
        request: &GenerateRequest,
        _on_progress: &(dyn Fn(u32) + Send + Sync),
        _cancel: &CancellationToken,
    ) -> Result<Generated, LlmError> {
        for message in &request.messages {
            println!("===== {:?}\n{}\n", message.role, message.content);
        }
        println!(
            "about {} tokens",
            dblit_core::llm::estimate_messages(&request.messages)
        );
        Err(LlmError::Cancelled)
    }
}

fn print_step(step: Step) {
    match step {
        Step::Tables { tables, left_out } => {
            eprint!("tables: {}", tables.join(", "));
            if left_out.is_empty() {
                eprintln!();
            } else {
                eprintln!(" (left out: {})", left_out.join(", "));
            }
        }
        Step::Asking { attempt, sent } => {
            eprintln!(
                "attempt {}: sending {} characters",
                attempt + 1,
                sent.chars().count()
            );
            if std::env::var_os("DBLIT_SHOW_PROMPT").is_some() {
                eprintln!("---\n{sent}\n---");
            }
        }
        Step::Writing { .. } | Step::ReadingValues => {}
        Step::Voted {
            candidates,
            agreeing,
        } => eprintln!("  {agreeing} of {candidates} candidate queries agree"),
        Step::Reply {
            sql,
            elapsed_ms,
            prompt_tokens,
            output_tokens,
            ..
        } => {
            eprintln!(
                "  reply in {:.1} s ({prompt_tokens} tokens read, {output_tokens} written): {}",
                f64::from(elapsed_ms) / 1000.0,
                sql.replace('\n', " ")
            );
        }
        Step::Problems { problems, .. } => {
            for problem in problems {
                eprintln!("  problem: {problem}");
            }
        }
        Step::Running { .. } => eprintln!("  running"),
    }
}

fn cell(value: &Cell) -> String {
    match value {
        Cell::Null => "NULL".into(),
        Cell::Bool(b) => b.to_string(),
        Cell::Number(n) => n.to_string(),
        Cell::Text(t) => t.clone(),
    }
}
