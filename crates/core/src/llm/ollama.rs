//! Client for the Ollama HTTP API: `/api/chat` with streaming and a JSON schema, plus the calls
//! the interface needs to tell whether Ollama is running and which models are installed.
//!
//! Replies arrive as newline-delimited JSON. Every line is parsed on its own and bounded in size,
//! so a misbehaving server cannot make the app buffer without limit.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{GenerateRequest, Generated, LlmError, Provider, estimate_messages};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// No byte arrives until the model has read the whole prompt, which on a CPU can take a minute or
/// more with a large model. Longer silences mean the server is stuck.
const READ_TIMEOUT: Duration = Duration::from_secs(300);
/// A single NDJSON line is a few hundred bytes; anything this long is not Ollama.
const MAX_LINE: usize = 1 << 20;
/// Hard stop on the reply text, independent of `num_predict`.
const MAX_REPLY: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub struct OllamaSettings {
    /// Base URL without a trailing slash, such as `http://127.0.0.1:11434`.
    pub url: String,
    pub model: String,
    pub context_tokens: u32,
    pub keep_alive_minutes: u32,
    pub use_gpu: bool,
    /// 0 lets Ollama decide.
    pub threads: u32,
}

/// A model installed in Ollama.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct LocalModel {
    pub name: String,
    /// Size on disk. Typed as a JavaScript number: model files stay far below 2^53 bytes.
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub size_bytes: u64,
    pub parameter_size: Option<String>,
    pub quantization: Option<String>,
}

/// One step of a model download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct PullProgress {
    pub status: String,
    #[cfg_attr(feature = "specta", specta(type = Option<f64>))]
    pub total: Option<u64>,
    #[cfg_attr(feature = "specta", specta(type = Option<f64>))]
    pub completed: Option<u64>,
}

pub struct Ollama {
    http: reqwest::Client,
    settings: OllamaSettings,
}

impl std::fmt::Debug for Ollama {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ollama")
            .field("url", &self.settings.url)
            .field("model", &self.settings.model)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct ChatLine {
    #[serde(default)]
    message: Option<ChatMessage>,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    done_reason: Option<String>,
    #[serde(default)]
    prompt_eval_count: Option<u32>,
    #[serde(default)]
    eval_count: Option<u32>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct PullLine {
    #[serde(default)]
    status: String,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    completed: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

impl Ollama {
    /// # Errors
    ///
    /// Fails only if the HTTP client cannot be built, which means the system is out of
    /// resources.
    pub fn new(settings: OllamaSettings) -> Result<Self, LlmError> {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|e| LlmError::Protocol(e.to_string()))?;
        Ok(Self { http, settings })
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.settings.url
    }

    /// Whether the URL points at this computer. A remote endpoint receives the schema and the
    /// questions, so the interface warns about it.
    #[must_use]
    pub fn is_local(&self) -> bool {
        let host = self
            .settings
            .url
            .strip_prefix("http://")
            .unwrap_or(&self.settings.url);
        let host = host.split('/').next().unwrap_or_default();
        let host = match host.rsplit_once(':') {
            // [::1]:11434 keeps its brackets; a bare IPv6 address has more than one colon.
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host,
        };
        matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.starts_with("127.")
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.settings.url)
    }

    fn unreachable(&self, error: &reqwest::Error) -> LlmError {
        LlmError::Unreachable {
            url: self.settings.url.clone(),
            reason: if error.is_connect() {
                "connection refused; is Ollama running?".into()
            } else if error.is_timeout() {
                "no answer in time".into()
            } else {
                error.to_string()
            },
        }
    }

    /// The Ollama version, which also tells whether it is running.
    ///
    /// # Errors
    ///
    /// Fails when Ollama is not reachable or answers something unexpected.
    pub async fn version(&self) -> Result<String, LlmError> {
        #[derive(Deserialize)]
        struct Version {
            version: String,
        }
        let response = self
            .http
            .get(self.endpoint("/api/version"))
            .send()
            .await
            .map_err(|e| self.unreachable(&e))?;
        let body: Version = checked(response)
            .await?
            .json()
            .await
            .map_err(|e| LlmError::Protocol(e.to_string()))?;
        Ok(body.version)
    }

    /// Models installed locally, largest first.
    ///
    /// # Errors
    ///
    /// Fails when Ollama is not reachable or answers something unexpected.
    pub async fn models(&self) -> Result<Vec<LocalModel>, LlmError> {
        #[derive(Deserialize)]
        struct Tags {
            #[serde(default)]
            models: Vec<Tag>,
        }
        #[derive(Deserialize)]
        struct Tag {
            name: String,
            #[serde(default)]
            size: u64,
            #[serde(default)]
            details: Option<Details>,
        }
        #[derive(Deserialize)]
        struct Details {
            parameter_size: Option<String>,
            quantization_level: Option<String>,
        }
        let response = self
            .http
            .get(self.endpoint("/api/tags"))
            .send()
            .await
            .map_err(|e| self.unreachable(&e))?;
        let tags: Tags = checked(response)
            .await?
            .json()
            .await
            .map_err(|e| LlmError::Protocol(e.to_string()))?;
        let mut models: Vec<LocalModel> = tags
            .models
            .into_iter()
            .map(|tag| LocalModel {
                name: tag.name,
                size_bytes: tag.size,
                parameter_size: tag.details.as_ref().and_then(|d| d.parameter_size.clone()),
                quantization: tag.details.and_then(|d| d.quantization_level),
            })
            .collect();
        models.sort_by_key(|m| std::cmp::Reverse(m.size_bytes));
        Ok(models)
    }

    /// Models loaded in memory now, with the memory each one takes (weights plus context cache).
    ///
    /// # Errors
    ///
    /// Fails when Ollama is not reachable or answers something unexpected.
    pub async fn loaded(&self) -> Result<Vec<(String, u64)>, LlmError> {
        #[derive(Deserialize)]
        struct Ps {
            #[serde(default)]
            models: Vec<Running>,
        }
        #[derive(Deserialize)]
        struct Running {
            name: String,
            #[serde(default)]
            size: u64,
        }
        let response = self
            .http
            .get(self.endpoint("/api/ps"))
            .send()
            .await
            .map_err(|e| self.unreachable(&e))?;
        let ps: Ps = checked(response)
            .await?
            .json()
            .await
            .map_err(|e| LlmError::Protocol(e.to_string()))?;
        Ok(ps.models.into_iter().map(|m| (m.name, m.size)).collect())
    }

    /// Downloads the configured model. Only called after the user confirmed in the interface.
    ///
    /// # Errors
    ///
    /// Fails when Ollama is not reachable, the model name does not exist, or the download is
    /// cancelled.
    pub async fn pull(
        &self,
        on_progress: &(dyn Fn(PullProgress) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<(), LlmError> {
        let response = self
            .http
            .post(self.endpoint("/api/pull"))
            .json(&json!({ "model": self.settings.model, "stream": true }))
            .send()
            .await
            .map_err(|e| self.unreachable(&e))?;
        let response = checked(response).await?;
        let mut lines = LineReader::new(response);
        while let Some(line) = lines.next(cancel).await? {
            let line: PullLine =
                serde_json::from_slice(&line).map_err(|e| LlmError::Protocol(e.to_string()))?;
            if let Some(error) = line.error {
                return Err(LlmError::Server(error));
            }
            let done = line.status == "success";
            on_progress(PullProgress {
                status: line.status,
                total: line.total,
                completed: line.completed,
            });
            if done {
                return Ok(());
            }
        }
        Err(LlmError::Protocol(
            "the download ended without success".into(),
        ))
    }

    fn chat_body(&self, request: &GenerateRequest, disable_thinking: bool) -> Value {
        let mut body = json!({
            "model": self.settings.model,
            "messages": request.messages,
            "stream": true,
            "keep_alive": format!("{}m", self.settings.keep_alive_minutes),
            "options": {
                "temperature": request.temperature,
                "seed": request.seed,
                "num_ctx": self.settings.context_tokens,
                "num_predict": request.max_output_tokens,
            },
        });
        if let (Some(format), Some(map)) = (&request.format, body.as_object_mut()) {
            map.insert("format".into(), format.clone());
        }
        if let Some(options) = body.get_mut("options").and_then(Value::as_object_mut) {
            if !self.settings.use_gpu {
                // No layers on the graphics card: the model runs on the processor only.
                options.insert("num_gpu".into(), Value::from(0));
            }
            if self.settings.threads > 0 {
                options.insert("num_thread".into(), Value::from(self.settings.threads));
            }
        }
        if disable_thinking && let Some(map) = body.as_object_mut() {
            // Thinking models such as Qwen3 would write hundreds of tokens of reasoning first,
            // which on a CPU means a long wait for no visible gain on this task.
            map.insert("think".into(), Value::Bool(false));
        }
        body
    }

    async fn start_chat(&self, request: &GenerateRequest) -> Result<reqwest::Response, LlmError> {
        let send = |body: Value| {
            self.http
                .post(self.endpoint("/api/chat"))
                .json(&body)
                .send()
        };
        let response = send(self.chat_body(request, true))
            .await
            .map_err(|e| self.unreachable(&e))?;
        match checked(response).await {
            // Older servers and models without a thinking mode reject the flag; ask again
            // without it rather than failing.
            Err(LlmError::Server(message)) if message.contains("think") => {
                let response = send(self.chat_body(request, false))
                    .await
                    .map_err(|e| self.unreachable(&e))?;
                checked(response).await
            }
            Err(LlmError::Server(message)) if message.contains("not found") => {
                Err(LlmError::ModelMissing(self.settings.model.clone()))
            }
            other => other,
        }
    }
}

impl Provider for Ollama {
    fn model(&self) -> &str {
        &self.settings.model
    }

    fn context_tokens(&self) -> u32 {
        self.settings.context_tokens
    }

    async fn generate(
        &self,
        request: &GenerateRequest,
        on_progress: &(dyn Fn(u32) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Generated, LlmError> {
        // Ollama cuts a prompt that does not fit without saying so, and the model then answers
        // a question it never fully saw. Refusing here is the only reliable signal.
        let estimated = estimate_messages(&request.messages);
        let limit = self
            .settings
            .context_tokens
            .saturating_sub(request.max_output_tokens);
        if estimated > limit {
            return Err(LlmError::ContextTooLong { estimated, limit });
        }

        let started = Instant::now();
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(LlmError::Cancelled),
            response = self.start_chat(request) => response?,
        };

        let mut lines = LineReader::new(response);
        let mut text = String::new();
        let mut chunks = 0u32;
        while let Some(line) = lines.next(cancel).await? {
            let line: ChatLine =
                serde_json::from_slice(&line).map_err(|e| LlmError::Protocol(e.to_string()))?;
            if let Some(error) = line.error {
                return Err(LlmError::Server(error));
            }
            if let Some(message) = line.message
                && !message.content.is_empty()
            {
                if text.len() + message.content.len() > MAX_REPLY {
                    return Err(LlmError::OutputTruncated);
                }
                text.push_str(&message.content);
                chunks += 1;
                on_progress(chunks);
            }
            if line.done {
                if line.done_reason.as_deref() == Some("length") {
                    return Err(LlmError::OutputTruncated);
                }
                return Ok(Generated {
                    text,
                    prompt_tokens: line.prompt_eval_count.unwrap_or(0),
                    output_tokens: line.eval_count.unwrap_or(chunks),
                    elapsed_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
                });
            }
        }
        Err(LlmError::Protocol(
            "the reply ended before it was complete".into(),
        ))
    }
}

/// Turns an HTTP error status into an error carrying Ollama's own message.
async fn checked(response: reqwest::Response) -> Result<reqwest::Response, LlmError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ErrorBody>(&body)
        .map_or_else(|_| format!("HTTP {status}"), |b| b.error);
    Err(LlmError::Server(message))
}

/// Splits a streamed body into lines, bounded in length, and stops when cancelled. Dropping the
/// response closes the connection, which makes Ollama stop generating.
struct LineReader {
    stream: futures_util::stream::BoxStream<'static, reqwest::Result<bytes::Bytes>>,
    buffer: Vec<u8>,
    finished: bool,
}

impl LineReader {
    fn new(response: reqwest::Response) -> Self {
        Self {
            stream: response.bytes_stream().boxed(),
            buffer: Vec::new(),
            finished: false,
        }
    }

    async fn next(&mut self, cancel: &CancellationToken) -> Result<Option<Vec<u8>>, LlmError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                let line = line.trim_ascii();
                if line.is_empty() {
                    continue;
                }
                return Ok(Some(line.to_vec()));
            }
            if self.finished {
                let rest = std::mem::take(&mut self.buffer);
                let rest = rest.trim_ascii();
                return Ok((!rest.is_empty()).then(|| rest.to_vec()));
            }
            if self.buffer.len() > MAX_LINE {
                return Err(LlmError::Protocol("a reply line is too long".into()));
            }
            let chunk = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(LlmError::Cancelled),
                chunk = self.stream.next() => chunk,
            };
            match chunk {
                Some(Ok(bytes)) => self.buffer.extend_from_slice(&bytes),
                Some(Err(error)) => {
                    return Err(LlmError::Protocol(if error.is_timeout() {
                        "Ollama stopped answering".into()
                    } else {
                        error.to_string()
                    }));
                }
                None => self.finished = true,
            }
        }
    }
}

#[cfg(test)]
mod tests;
