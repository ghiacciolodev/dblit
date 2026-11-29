//! Talking to a language model: Ollama on this computer, or a model API that speaks the `OpenAI`
//! protocol. The [`Provider`] trait keeps the assistant independent of both, and lets tests answer
//! with scripted replies.

pub mod anthropic;
pub mod api;
pub mod ollama;
#[cfg(test)]
mod test_server;

use std::future::Future;
use std::time::Duration;

use serde::Serialize;
use tokio_util::sync::CancellationToken;

pub use anthropic::{AnthropicModel, AnthropicSettings};
pub use api::{ApiModel, ApiSettings};
pub(crate) use ollama::LineReader;
pub use ollama::{LocalModel, Ollama, OllamaSettings, PullProgress};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    #[must_use]
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub messages: Vec<Message>,
    /// JSON schema the reply must follow. Ollama enforces it while generating, which is what
    /// keeps a small model from answering in a format of its own. `None` for plain text.
    pub format: Option<serde_json::Value>,
    pub max_output_tokens: u32,
    /// 0 gives the same answer to the same question; a little more helps a model out of a loop.
    pub temperature: f32,
    /// With a temperature above 0, different seeds give different replies to the same prompt.
    pub seed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generated {
    pub text: String,
    /// Prompt tokens the server actually read; a cached prefix is not counted again.
    pub prompt_tokens: u32,
    pub output_tokens: u32,
    pub elapsed_ms: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("the model server at {url} is not reachable: {reason}")]
    Unreachable { url: String, reason: String },
    #[error("the model {0} is not available on the model server")]
    ModelMissing(String),
    #[error("the API key was refused: {0}")]
    KeyRefused(String),
    #[error("no API key is set for the model API")]
    KeyMissing,
    #[error(
        "the prompt is too long for the context window: about {estimated} tokens, limit {limit}"
    )]
    ContextTooLong { estimated: u32, limit: u32 },
    #[error("the model stopped before finishing its reply (output limit reached)")]
    OutputTruncated,
    #[error("the model server answered with an error: {0}")]
    Server(String),
    #[error("unexpected reply from the model server: {0}")]
    Protocol(String),
    #[error("cancelled")]
    Cancelled,
}

/// A model that writes one reply to a conversation.
pub trait Provider: Send + Sync {
    /// Model name, for logs and the interface.
    fn model(&self) -> &str;

    /// Upper bound of prompt plus reply, in tokens.
    fn context_tokens(&self) -> u32;

    /// Generates a reply. `on_progress` receives the number of output chunks so far, so the
    /// interface can show that the model is writing.
    fn generate(
        &self,
        request: &GenerateRequest,
        on_progress: &(dyn Fn(u32) + Send + Sync),
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<Generated, LlmError>> + Send;
}

/// The model the assistant uses, as chosen in the settings.
#[derive(Debug)]
pub enum Model {
    Local(Ollama),
    /// Any service with the `OpenAI` chat completions protocol.
    Api(ApiModel),
    Anthropic(AnthropicModel),
}

impl Model {
    #[must_use]
    pub fn url(&self) -> &str {
        match self {
            Self::Local(model) => model.url(),
            Self::Api(model) => model.url(),
            Self::Anthropic(model) => model.url(),
        }
    }

    /// Whether the model runs on this computer.
    #[must_use]
    pub fn is_local(&self) -> bool {
        match self {
            Self::Local(model) => model.is_local(),
            Self::Api(model) => model.is_local(),
            Self::Anthropic(_) => false,
        }
    }

    /// The models the server offers: installed ones for Ollama, the catalog for a service.
    ///
    /// # Errors
    ///
    /// Fails when the server cannot be reached or refuses the key.
    pub async fn list_models(&self) -> Result<Vec<String>, LlmError> {
        match self {
            Self::Local(model) => Ok(model.models().await?.into_iter().map(|m| m.name).collect()),
            Self::Api(model) => model.list_models().await,
            Self::Anthropic(model) => model.list_models().await,
        }
    }

    /// The model `llm` chooses, with `model` in place of the configured name when given.
    /// `key` is the key of the service `llm.api.service` names; unused for the local model.
    ///
    /// # Errors
    ///
    /// Fails only if the HTTP client cannot be built.
    pub fn from_config(
        llm: &crate::config::Llm,
        model: Option<&str>,
        key: Option<secrecy::SecretString>,
    ) -> Result<Self, LlmError> {
        use crate::config::{ApiProtocol, ProviderKind};
        let api = &llm.api;
        let api_model = model.unwrap_or(api.model.as_str()).to_owned();
        Ok(match (llm.provider, api.service.protocol()) {
            (ProviderKind::Local, _) => Self::Local(Ollama::new(OllamaSettings {
                url: llm.url.as_str().to_owned(),
                model: model.unwrap_or(llm.model.as_str()).to_owned(),
                context_tokens: llm.context_tokens.get(),
                keep_alive_minutes: llm.keep_alive_minutes,
                use_gpu: llm.use_gpu,
                threads: llm.threads,
            })?),
            (ProviderKind::Api, ApiProtocol::Anthropic) => {
                Self::Anthropic(AnthropicModel::new(AnthropicSettings {
                    url: api.url.as_str().to_owned(),
                    model: api_model,
                    context_tokens: api.context_tokens.get(),
                    key,
                })?)
            }
            (ProviderKind::Api, protocol) => Self::Api(ApiModel::new(ApiSettings {
                url: api.url.as_str().to_owned(),
                model: api_model,
                context_tokens: api.context_tokens.get(),
                key,
                key_header: protocol == ApiProtocol::OpenAiKeyHeader,
            })?),
        })
    }

    /// Whether values read from the database may go into the prompt. Never for a model API:
    /// it gets the schema and the notes only. A local model follows the user's policy.
    #[must_use]
    pub fn may_see_values(&self, policy: crate::config::SampleRowsPolicy) -> bool {
        use crate::config::SampleRowsPolicy;
        match self {
            Self::Api(_) | Self::Anthropic(_) => false,
            Self::Local(ollama) => match policy {
                SampleRowsPolicy::Always => true,
                SampleRowsPolicy::Ask => ollama.is_local(),
                SampleRowsPolicy::Never => false,
            },
        }
    }
}

impl Provider for Model {
    fn model(&self) -> &str {
        match self {
            Self::Local(model) => model.model(),
            Self::Api(model) => model.model(),
            Self::Anthropic(model) => model.model(),
        }
    }

    fn context_tokens(&self) -> u32 {
        match self {
            Self::Local(model) => model.context_tokens(),
            Self::Api(model) => model.context_tokens(),
            Self::Anthropic(model) => model.context_tokens(),
        }
    }

    async fn generate(
        &self,
        request: &GenerateRequest,
        on_progress: &(dyn Fn(u32) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Generated, LlmError> {
        match self {
            Self::Local(model) => model.generate(request, on_progress, cancel).await,
            Self::Api(model) => model.generate(request, on_progress, cancel).await,
            Self::Anthropic(model) => model.generate(request, on_progress, cancel).await,
        }
    }
}

/// Makes ring the TLS crypto provider for the whole process, once: every HTTPS client in the app
/// (model APIs, updates) uses rustls without a provider of its own.
pub fn install_tls_provider() {
    // Installing twice is harmless: the second call only reports that one is in place.
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// The HTTP client every provider uses. TLS goes through rustls with the ring provider, the one
/// sqlx already brings, and the operating system's certificate verifier.
pub(crate) fn http_client(connect: Duration, read: Duration) -> Result<reqwest::Client, LlmError> {
    // Installing twice is harmless: the second call only reports that one is in place.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .connect_timeout(connect)
        .read_timeout(read)
        .build()
        .map_err(|e| LlmError::Protocol(e.to_string()))
}

/// A conservative token estimate: about three characters per token for English, Italian and
/// SQL identifiers. Overestimating only shrinks the schema; underestimating would let Ollama cut
/// the prompt.
#[must_use]
pub fn estimate_tokens(text: &str) -> u32 {
    let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    chars.div_ceil(3)
}

/// Estimated prompt size of a conversation, with a few tokens per message for the chat template.
#[must_use]
pub fn estimate_messages(messages: &[Message]) -> u32 {
    messages
        .iter()
        .map(|m| estimate_tokens(&m.content).saturating_add(8))
        .fold(0, u32::saturating_add)
}
