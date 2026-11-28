//! Talking to a language model. Only Ollama for now; the [`Provider`] trait keeps the assistant
//! independent of it, and lets tests answer with scripted replies.

pub mod ollama;

use std::future::Future;

use serde::Serialize;
use tokio_util::sync::CancellationToken;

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
    #[error("Ollama is not reachable at {url}: {reason}")]
    Unreachable { url: String, reason: String },
    #[error("the model {0} is not installed in Ollama")]
    ModelMissing(String),
    #[error(
        "the prompt is too long for the context window: about {estimated} tokens, limit {limit}"
    )]
    ContextTooLong { estimated: u32, limit: u32 },
    #[error("the model stopped before finishing its reply (output limit reached)")]
    OutputTruncated,
    #[error("Ollama answered with an error: {0}")]
    Server(String),
    #[error("unexpected reply from Ollama: {0}")]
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
