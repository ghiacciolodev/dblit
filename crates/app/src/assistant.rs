//! Commands for the SQL assistant: which model it uses, whether that model is ready,
//! downloading a local model, and asking a question with the steps streamed over a channel.

use std::time::Duration;

use dblit_core::assistant::describe;
use dblit_core::assistant::prompt::ReplyFormat;
use dblit_core::assistant::{self, Answer, AssistError, Previous, Settings, Step};
use dblit_core::config::{self, ApiPreset, ApiService, ProviderChoice, ProviderKind};
use dblit_core::llm::{LlmError, LocalModel, Model, Provider, PullProgress};
use dblit_core::secrets;
use dblit_core::store::{Description, Note, Outcome};
use secrecy::SecretString;
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::commands::{CommandError, ErrorCode, current, remember};

/// Long enough for any question a person types; a paste of a whole document is not one.
const MAX_QUESTION_LEN: usize = 4000;
/// The previous answer's query; an assistant query is a few hundred characters.
const MAX_PREVIOUS_SQL: usize = 20_000;
/// Tables in view sent with a question: the selected one, rarely more.
const MAX_VIEWED: usize = 50;
/// API keys are a few dozen to a couple of hundred characters.
const MAX_KEY_LEN: usize = 1024;

#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct AssistantStatus {
    pub provider: ProviderKind,
    pub url: String,
    pub model: String,
    /// False when the model runs on another machine: it then receives the schema.
    pub local: bool,
    /// Ollama's version when it answered; always `None` for a model API.
    pub version: Option<String>,
    /// Why the model cannot be used now, for the setup screen.
    pub error: Option<String>,
    pub models: Vec<LocalModel>,
    pub model_installed: bool,
    /// The model API settings, shown in the panel even while the local model is in use.
    pub api_service: ApiService,
    pub api_url: String,
    pub api_model: String,
    /// Whether a key for `api_service` is saved; the key itself never leaves the backend.
    pub key_set: bool,
    /// The services with a saved key, so switching to one shows that it has its key.
    pub keys_saved: Vec<ApiService>,
}

impl From<LlmError> for CommandError {
    fn from(error: LlmError) -> Self {
        let code = match error {
            LlmError::Unreachable { .. }
            | LlmError::ModelMissing(_)
            | LlmError::KeyMissing
            | LlmError::KeyRefused(_) => ErrorCode::ModelUnavailable,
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

/// Whether the model in use is ready. Never fails: an unreachable Ollama or a missing key is a
/// state the setup screen explains, not an error.
#[tauri::command]
#[specta::specta]
pub async fn assistant_status(state: State<'_, AppState>) -> Result<AssistantStatus, CommandError> {
    let (settings, model) = state.active_model();
    let mut status = AssistantStatus {
        provider: settings.provider,
        url: model.url().to_owned(),
        model: model.model().to_owned(),
        local: model.is_local(),
        version: None,
        error: None,
        models: Vec::new(),
        model_installed: false,
        api_service: settings.api.service,
        api_url: settings.api.url.as_str().to_owned(),
        api_model: settings.api.model.as_str().to_owned(),
        key_set: secrets::api_key(
            state.secrets.as_ref(),
            settings.api.service,
            settings.api.url.as_str(),
        )
        .is_some(),
        keys_saved: ApiService::ALL
            .into_iter()
            .filter(|&s| {
                state
                    .secrets
                    .get(&secrets::api_key_entry(s))
                    .ok()
                    .flatten()
                    .is_some()
            })
            .collect(),
    };
    let ollama = match model.as_ref() {
        Model::Local(ollama) => ollama,
        Model::Api(_) | Model::Anthropic(_) => {
            // Nothing to install; whether the key works shows with the first question.
            status.model_installed = true;
            if !status.key_set {
                status.error = Some(LlmError::KeyMissing.to_string());
            }
            return Ok(status);
        }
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

/// Switches between the local model and a model API, saving the choice in `config.toml`.
/// `api_key`, when given, replaces the saved key in the system keychain.
#[tauri::command]
#[specta::specta]
pub async fn save_model_settings(
    choice: ProviderChoice,
    api_key: Option<String>,
    state: State<'_, AppState>,
) -> Result<AssistantStatus, CommandError> {
    if let Some(key) = api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        if key.len() > MAX_KEY_LEN || key.chars().any(char::is_whitespace) {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "invalid API key",
            ));
        }
        secrets::save_api_key(
            state.secrets.as_ref(),
            choice.api_service,
            &choice.api_url,
            &SecretString::from(key.to_owned()),
        )?;
    }
    let (settings, _) = state.active_model();
    let mut current = state.config.config.clone();
    current.llm = settings;
    let saved = config::save_provider(&state.paths.config_file, &current, &choice)
        .map_err(|e| CommandError::new(ErrorCode::InvalidInput, e.to_string()))?;
    rebuild_model(&state, saved.llm)?;
    // The key is not logged; which provider is in use is.
    tracing::info!(provider = ?choice.provider, service = choice.api_service.id(), "model settings saved");
    assistant_status(state).await
}

/// Checks a model API before saving it: lists the models the service offers with the key given,
/// or the one saved for that service. Listing costs no tokens. Nothing is saved.
#[tauri::command]
#[specta::specta]
pub async fn check_api(
    choice: ProviderChoice,
    api_key: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<String>, CommandError> {
    let invalid = |e: String| CommandError::new(ErrorCode::InvalidInput, e);
    let (mut settings, _) = state.active_model();
    settings.provider = ProviderKind::Api;
    settings.api.service = choice.api_service;
    settings.api.url = config::ApiUrl::try_from(choice.api_url.clone()).map_err(invalid)?;
    // The model does not matter for the listing; an empty field must not block the check.
    if let Ok(model) = config::ModelName::try_from(choice.api_model) {
        settings.api.model = model;
    }
    let key = match api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) if key.len() > MAX_KEY_LEN || key.chars().any(char::is_whitespace) => {
            return Err(invalid("invalid API key".into()));
        }
        Some(key) => Some(SecretString::from(key.to_owned())),
        // The saved key only for the host it was saved for: this check never sends it elsewhere.
        None => secrets::api_key(state.secrets.as_ref(), choice.api_service, &choice.api_url),
    };
    let model = Model::from_config(&settings, None, key)?;
    Ok(model.list_models().await?)
}

/// The model APIs dblit knows, with the address and a model to start from.
#[tauri::command]
#[specta::specta]
#[must_use]
pub fn api_presets() -> Vec<ApiPreset> {
    ApiService::ALL
        .into_iter()
        .map(ApiService::preset)
        .collect()
}

/// Removes the saved key of `service` from the system keychain.
#[tauri::command]
#[specta::specta]
pub async fn forget_api_key(
    service: ApiService,
    state: State<'_, AppState>,
) -> Result<AssistantStatus, CommandError> {
    secrets::forget_api_key(state.secrets.as_ref(), service)?;
    let (settings, _) = state.active_model();
    rebuild_model(&state, settings)?;
    assistant_status(state).await
}

fn rebuild_model(state: &AppState, settings: config::Llm) -> Result<(), CommandError> {
    let key = (settings.provider == ProviderKind::Api)
        .then(|| {
            secrets::api_key(
                state.secrets.as_ref(),
                settings.api.service,
                settings.api.url.as_str(),
            )
        })
        .flatten();
    let model = Model::from_config(&settings, None, key)?;
    state.set_active_model(settings, model);
    Ok(())
}

/// Downloads the configured model through Ollama. The interface asks the user first; cancelling
/// the assistant also stops the download.
#[tauri::command]
#[specta::specta]
pub async fn pull_model(
    on_progress: Channel<PullProgress>,
    state: State<'_, AppState>,
) -> Result<(), CommandError> {
    let (_, model) = state.active_model();
    let Model::Local(ollama) = model.as_ref() else {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "a model API has nothing to download",
        ));
    };
    let (id, token) = state.start_assistant();
    let sink = move |progress: PullProgress| {
        // A closed window drops the channel; the download simply continues unobserved.
        let _ = on_progress.send(progress);
    };
    let outcome = ollama.pull(&sink, &token).await;
    state.finish_assistant(id);
    tracing::info!(
        ok = outcome.is_ok(),
        model = ollama.model(),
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
    previous: Option<Previous>,
    viewed: Vec<String>,
    on_step: Channel<Step>,
    state: State<'_, AppState>,
) -> Result<Answer, CommandError> {
    let too_long = previous
        .as_ref()
        .is_some_and(|p| p.question.len() > MAX_QUESTION_LEN || p.sql.len() > MAX_PREVIOUS_SQL);
    if question.len() > MAX_QUESTION_LEN || too_long || viewed.len() > MAX_VIEWED {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "the question is too long",
        ));
    }
    let session = current(&state).await?;
    let schema = session.schema()?;
    let config = &state.config.config;
    let (llm, model) = state.active_model();
    let mut settings = Settings::new(
        llm.schema_budget_tokens.get(),
        llm.max_repair_attempts.get(),
        config.limits.max_rows.get(),
        Duration::from_millis(u64::from(config.limits.statement_timeout_ms.get())),
    );
    settings.reply_format = ReplyFormat::resolve(llm.reply_format, model.model());
    if settings.reply_format == ReplyFormat::Sql {
        settings.candidates = llm.candidates.clamp(1, 7);
    }
    // A question naming no table continues the previous one, or asks about the table in view.
    settings.previous = previous;
    settings.viewed = viewed;

    let (id, token) = state.start_assistant();
    let sink = move |step: Step| {
        let _ = on_step.send(step);
    };
    // Values are data. A model API never sees them: it gets the schema and the notes. A local
    // model may, unless the user said never.
    let allow_values = model.may_see_values(config.privacy.sample_rows_to_model);
    settings.redact_values = !allow_values;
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
        model.as_ref(),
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

/// Where describing the tables has got to, for the progress bar.
#[derive(Debug, Clone, Serialize, specta::Type)]
pub struct DescribeProgress {
    pub done: u32,
    pub total: u32,
    /// The table being described now; `None` once all are done.
    pub table: Option<String>,
}

/// Has the model describe the open database's tables, in the background: one call per table,
/// only for tables never described or changed since, unless `again`. Each table is saved as
/// soon as it is done, so stopping keeps what was written. Returns the saved descriptions.
#[tauri::command]
#[specta::specta]
pub async fn describe_tables(
    again: bool,
    on_progress: Channel<DescribeProgress>,
    state: State<'_, AppState>,
) -> Result<Vec<Description>, CommandError> {
    let session = current(&state).await?;
    let schema = session.schema()?;
    let (_, model) = state.active_model();
    let config = &state.config.config;
    let (id, token) = state.start_assistant();
    let outcome = async {
        // The same rule as for questions: a model API never sees values from the data.
        let allow_values = model.may_see_values(config.privacy.sample_rows_to_model);
        let known = session
            .facts(&state.store, allow_values, || {}, &token)
            .await?;
        let saved = state.store.descriptions(&session.source).await?;
        let pending: Vec<_> = schema
            .tables
            .iter()
            .filter(|table| {
                again
                    || !saved.iter().any(|d| {
                        d.table_id == table.id && d.fingerprint == describe::fingerprint(table)
                    })
            })
            .collect();
        let total = u32::try_from(pending.len()).unwrap_or(u32::MAX);
        for (done, table) in (0u32..).zip(&pending) {
            let _ = on_progress.send(DescribeProgress {
                done,
                total,
                table: Some(table.name.clone()),
            });
            let description =
                describe::describe_table(model.as_ref(), &schema, &known, table, &token).await?;
            let mut entries: Vec<(Option<String>, String)> = Vec::new();
            if let Some(text) = description.table {
                entries.push((None, text));
            }
            entries.extend(description.columns.into_iter().map(|(c, t)| (Some(c), t)));
            state
                .store
                .save_descriptions(
                    &session.source,
                    &table.id,
                    &describe::fingerprint(table),
                    model.model(),
                    &entries,
                )
                .await?;
        }
        let _ = on_progress.send(DescribeProgress {
            done: total,
            total,
            table: None,
        });
        Ok::<_, CommandError>(())
    }
    .await;
    state.finish_assistant(id);
    tracing::info!(ok = outcome.is_ok(), "tables described");
    outcome?;
    Ok(state.store.descriptions(&session.source).await?)
}

/// The descriptions saved for the open database.
#[tauri::command]
#[specta::specta]
pub async fn list_descriptions(
    state: State<'_, AppState>,
) -> Result<Vec<Description>, CommandError> {
    let session = current(&state).await?;
    Ok(state.store.descriptions(&session.source).await?)
}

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
