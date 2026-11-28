//! Commands for the SQL assistant: whether Ollama and the model are there, downloading the
//! model, and asking a question with the steps streamed over a channel.

use std::time::Duration;

use dblit_core::assistant::prompt::ReplyFormat;
use dblit_core::assistant::{self, Answer, AssistError, Settings, Step};
use dblit_core::config::SampleRowsPolicy;
use dblit_core::llm::{LlmError, LocalModel, PullProgress};
use dblit_core::store::{Note, Outcome};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::commands::{CommandError, ErrorCode, current, remember};

/// Long enough for any question a person types; a paste of a whole document is not one.
const MAX_QUESTION_LEN: usize = 4000;

#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct AssistantStatus {
    pub url: String,
    pub model: String,
    /// False when the configured endpoint is another machine: it then receives the schema.
    pub local: bool,
    /// Ollama's version when it answered.
    pub version: Option<String>,
    /// Why Ollama could not be reached, for the setup screen.
    pub error: Option<String>,
    pub models: Vec<LocalModel>,
    pub model_installed: bool,
}

impl From<LlmError> for CommandError {
    fn from(error: LlmError) -> Self {
        let code = match error {
            LlmError::Unreachable { .. } | LlmError::ModelMissing(_) => ErrorCode::ModelUnavailable,
            LlmError::Cancelled => ErrorCode::Cancelled,
            _ => ErrorCode::ModelFailed,
        };
        Self::new(code, error.to_string())
    }
}

impl From<AssistError> for CommandError {
    fn from(error: AssistError) -> Self {
        match error {
            AssistError::Llm(error) => error.into(),
            AssistError::Cancelled => Self::new(ErrorCode::Cancelled, "cancelled"),
            AssistError::EmptyQuestion | AssistError::EmptySchema => {
                Self::new(ErrorCode::InvalidInput, error.to_string())
            }
        }
    }
}

/// Ollama names a model without a tag `name:latest`.
fn same_model(installed: &str, wanted: &str) -> bool {
    let full = |name: &str| {
        if name.contains(':') {
            name.to_owned()
        } else {
            format!("{name}:latest")
        }
    };
    full(installed) == full(wanted)
}

/// Whether Ollama runs and the configured model is installed. Never fails: an unreachable Ollama
/// is a state the setup screen explains, not an error.
#[tauri::command]
#[specta::specta]
pub async fn assistant_status(state: State<'_, AppState>) -> Result<AssistantStatus, CommandError> {
    let ollama = &state.ollama;
    let mut status = AssistantStatus {
        url: ollama.url().to_owned(),
        model: state.config.config.llm.model.as_str().to_owned(),
        local: ollama.is_local(),
        version: None,
        error: None,
        models: Vec::new(),
        model_installed: false,
    };
    match ollama.version().await {
        Ok(version) => status.version = Some(version),
        Err(error) => {
            status.error = Some(error.to_string());
            return Ok(status);
        }
    }
    match ollama.models().await {
        Ok(models) => {
            status.model_installed = models.iter().any(|m| same_model(&m.name, &status.model));
            status.models = models;
        }
        Err(error) => status.error = Some(error.to_string()),
    }
    Ok(status)
}

/// Downloads the configured model through Ollama. The interface asks the user first; cancelling
/// the assistant also stops the download.
#[tauri::command]
#[specta::specta]
pub async fn pull_model(
    on_progress: Channel<PullProgress>,
    state: State<'_, AppState>,
) -> Result<(), CommandError> {
    let (id, token) = state.start_assistant();
    let sink = move |progress: PullProgress| {
        // A closed window drops the channel; the download simply continues unobserved.
        let _ = on_progress.send(progress);
    };
    let outcome = state.ollama.pull(&sink, &token).await;
    state.finish_assistant(id);
    tracing::info!(
        ok = outcome.is_ok(),
        model = state.config.config.llm.model.as_str(),
        "model download finished"
    );
    Ok(outcome?)
}

/// Answers a question about the open database. Steps arrive on `on_step` while it works; the
/// final answer is the command's result. A new question cancels the one still running.
#[tauri::command]
#[specta::specta]
pub async fn ask_assistant(
    question: String,
    on_step: Channel<Step>,
    state: State<'_, AppState>,
) -> Result<Answer, CommandError> {
    if question.len() > MAX_QUESTION_LEN {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "the question is too long",
        ));
    }
    let session = current(&state).await?;
    let schema = session.schema()?;
    let config = &state.config.config;
    let mut settings = Settings::new(
        config.llm.schema_budget_tokens.get(),
        config.llm.max_repair_attempts.get(),
        config.limits.max_rows.get(),
        Duration::from_millis(u64::from(config.limits.statement_timeout_ms.get())),
    );
    settings.reply_format =
        ReplyFormat::resolve(config.llm.reply_format, config.llm.model.as_str());
    if settings.reply_format == ReplyFormat::Sql {
        settings.candidates = config.llm.candidates.clamp(1, 7);
    }

    let (id, token) = state.start_assistant();
    let sink = move |step: Step| {
        let _ = on_step.send(step);
    };
    // Values are data. A model on this computer may see them unless the user said never; one on
    // another machine only if the user said always.
    let policy = config.privacy.sample_rows_to_model;
    let allow_values = match policy {
        SampleRowsPolicy::Always => true,
        SampleRowsPolicy::Ask => state.ollama.is_local(),
        SampleRowsPolicy::Never => false,
    };
    let known = session
        .facts(
            &state.store,
            allow_values,
            || sink(Step::ReadingValues),
            &token,
        )
        .await?;
    // Questions and SQL can contain data, so they are logged only at debug level.
    tracing::debug!(%question, "assistant question");
    let outcome = assistant::ask(
        &state.ollama,
        &session.db,
        &schema,
        &known,
        &question,
        &settings,
        &sink,
        &token,
    )
    .await;
    state.finish_assistant(id);

    let answer = outcome?;
    if let Answer::Query { sql, result, .. } = &answer {
        let count = u32::try_from(result.rows.len()).unwrap_or(u32::MAX);
        remember(
            &state,
            &session,
            sql,
            &Outcome::Rows {
                count,
                elapsed_ms: result.elapsed_ms,
            },
        )
        .await;
    }
    tracing::info!(
        outcome = match &answer {
            Answer::Query { .. } => "query",
            Answer::Question { .. } => "question",
            Answer::Failed { .. } => "failed",
        },
        "assistant finished"
    );
    Ok(answer)
}

/// Notes are free text for the model to read; this is plenty for "1 = new, 2 = paid, ...".
const MAX_NOTE_LEN: usize = 2000;

/// The user's notes on the open database's tables and columns.
#[tauri::command]
#[specta::specta]
pub async fn list_notes(state: State<'_, AppState>) -> Result<Vec<Note>, CommandError> {
    let session = current(&state).await?;
    Ok(state.store.notes(&session.source).await?)
}

/// Saves a note on a table or one of its columns; empty text removes it. Returns every note.
#[tauri::command]
#[specta::specta]
pub async fn save_note(note: Note, state: State<'_, AppState>) -> Result<Vec<Note>, CommandError> {
    let session = current(&state).await?;
    let schema = session.schema()?;
    let known = schema.table(&note.table_id).is_some_and(|table| {
        note.column
            .as_deref()
            .is_none_or(|c| table.columns.iter().any(|col| col.name == c))
    });
    if !known || note.text.len() > MAX_NOTE_LEN {
        return Err(CommandError::new(ErrorCode::InvalidInput, "invalid note"));
    }
    state.store.save_note(&session.source, &note).await?;
    Ok(state.store.notes(&session.source).await?)
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)] // Tauri hands state over by value.
pub fn cancel_assistant(state: State<'_, AppState>) {
    state.cancel_assistant();
}

#[cfg(test)]
mod tests {
    use super::same_model;

    #[test]
    fn untagged_names_mean_latest() {
        assert!(same_model("qwen3:4b", "qwen3:4b"));
        assert!(same_model("llama3:latest", "llama3"));
        assert!(!same_model("qwen3:8b", "qwen3:4b"));
    }
}
