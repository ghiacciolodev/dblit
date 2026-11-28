//! Client for the Anthropic Messages API: `POST {url}/v1/messages`, streamed as server-sent
//! events. Raw HTTP, as there is no official Rust SDK.
//!
//! API version `2026-10-21`: sampling parameters (`temperature`, `top_p`, `top_k`) are gone, so a
//! repair asked with a higher temperature is sent like any other. Current models think before
//! they answer; the thinking is not shown and counts against `max_tokens`, hence the extra room.

use std::time::{Duration, Instant};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::api::{RATE_LIMIT_WAITS, listing_checked, retry_after, wait_out};
use super::{GenerateRequest, Generated, LineReader, LlmError, Provider, Role, estimate_messages};

const API_VERSION: &str = "2026-10-21";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Thinking runs before the first visible token; a long silence is normal for a while.
const READ_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_REPLY: usize = 256 * 1024;
/// Room for the hidden thinking on top of the reply itself.
const THINKING_ROOM: u32 = 16_000;
/// On a policy decline the API runs the same request on a fallback model it picks. Only these
/// models accept the parameter; for the others it is left out.
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const FALLBACK_MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-5",
];

#[derive(Debug, Clone)]
pub struct AnthropicSettings {
    /// Base URL without `/v1`, such as `https://api.anthropic.com`.
    pub url: String,
    pub model: String,
    pub context_tokens: u32,
    pub key: Option<SecretString>,
}

pub struct AnthropicModel {
    http: reqwest::Client,
    settings: AnthropicSettings,
}

impl std::fmt::Debug for AnthropicModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicModel")
            .field("url", &self.settings.url)
            .field("model", &self.settings.model)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    MessageStart {
        message: StartMessage,
    },
    ContentBlockDelta {
        delta: Delta,
    },
    MessageDelta {
        #[serde(default)]
        delta: MessageDeltaBody,
        #[serde(default)]
        usage: Option<OutputUsage>,
    },
    Error {
        error: ErrorDetail,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct StartMessage {
    #[serde(default)]
    usage: Option<InputUsage>,
}

#[derive(Deserialize, Clone, Copy)]
struct InputUsage {
    #[serde(default)]
    input_tokens: u32,
}

#[derive(Deserialize, Clone, Copy)]
struct OutputUsage {
    #[serde(default)]
    output_tokens: u32,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Delta {
    TextDelta {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Default)]
struct MessageDeltaBody {
    #[serde(default)]
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    message: String,
}

impl AnthropicModel {
    /// # Errors
    ///
    /// Fails only if the HTTP client cannot be built.
    pub fn new(settings: AnthropicSettings) -> Result<Self, LlmError> {
        let http = super::http_client(CONNECT_TIMEOUT, READ_TIMEOUT)?;
        Ok(Self { http, settings })
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.settings.url
    }

    /// The model ids the service offers, sorted. It costs no tokens, so it is also how the panel
    /// checks a key before the first question.
    ///
    /// # Errors
    ///
    /// Fails when the key is missing or refused, or the service cannot be reached.
    pub async fn list_models(&self) -> Result<Vec<String>, LlmError> {
        #[derive(Deserialize)]
        struct List {
            #[serde(default)]
            data: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: String,
        }
        let key = self.settings.key.as_ref().ok_or(LlmError::KeyMissing)?;
        // One page holds every model the API lists.
        let response = self
            .http
            .get(format!("{}/v1/models?limit=1000", self.settings.url))
            .header("x-api-key", key.expose_secret())
            .header("anthropic-version", API_VERSION)
            .send()
            .await
            .map_err(|e| self.unreachable(&e))?;
        let list: List = listing_checked(response)
            .await?
            .json()
            .await
            .map_err(|e| LlmError::Protocol(e.to_string()))?;
        let mut ids: Vec<String> = list.data.into_iter().map(|e| e.id).collect();
        ids.sort();
        Ok(ids)
    }

    fn uses_fallbacks(&self) -> bool {
        FALLBACK_MODELS.contains(&self.settings.model.as_str())
    }

    fn body(&self, request: &GenerateRequest, fallbacks: bool) -> Value {
        // The system prompt is a field of its own; the rest alternates user and assistant.
        let system: Vec<&str> = request
            .messages
            .iter()
            .filter(|m| m.role == Role::System)
            .map(|m| m.content.as_str())
            .collect();
        let messages: Vec<Value> = request
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .map(|m| json!({ "role": m.role, "content": m.content }))
            .collect();
        let mut body = json!({
            "model": self.settings.model,
            "max_tokens": request.max_output_tokens.saturating_add(THINKING_ROOM),
            "messages": messages,
            "stream": true,
        });
        let Some(map) = body.as_object_mut() else {
            return body;
        };
        if !system.is_empty() {
            map.insert("system".into(), Value::from(system.join("\n\n")));
        }
        if let Some(schema) = &request.format {
            map.insert(
                "output_config".into(),
                json!({ "format": { "type": "json_schema", "schema": supported_schema(schema) } }),
            );
        }
        if fallbacks {
            map.insert("fallbacks".into(), Value::from("default"));
        }
        body
    }

    fn unreachable(&self, error: &reqwest::Error) -> LlmError {
        LlmError::Unreachable {
            url: self.settings.url.clone(),
            reason: if error.is_connect() {
                "connection failed; check the URL and the network".into()
            } else if error.is_timeout() {
                "no answer in time".into()
            } else {
                error.to_string()
            },
        }
    }

    async fn start(
        &self,
        request: &GenerateRequest,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, LlmError> {
        let key = self.settings.key.as_ref().ok_or(LlmError::KeyMissing)?;
        let url = format!("{}/v1/messages", self.settings.url);
        let mut fallbacks = self.uses_fallbacks();
        let mut waits = 0;
        loop {
            let mut post = self
                .http
                .post(&url)
                .header("x-api-key", key.expose_secret())
                .header("anthropic-version", API_VERSION);
            if fallbacks {
                post = post.header("anthropic-beta", FALLBACK_BETA);
            }
            let response = post
                .json(&self.body(request, fallbacks))
                .send()
                .await
                .map_err(|e| self.unreachable(&e))?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let retry = retry_after(response.headers());
            let text = response.text().await.unwrap_or_default();
            let message = serde_json::from_str::<ErrorBody>(&text)
                .map(|b| b.error.message)
                .ok()
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| format!("HTTP {status}"));
            match status.as_u16() {
                // 529: the API is overloaded for a moment, which is waited out like a limit.
                429 | 529 if waits < RATE_LIMIT_WAITS => {
                    waits += 1;
                    wait_out(retry, &message, cancel).await?;
                }
                401 | 403 => return Err(LlmError::KeyRefused(message)),
                404 if message.contains("model") => {
                    return Err(LlmError::ModelMissing(self.settings.model.clone()));
                }
                // An account or a platform without the fallback beta: ask again without it.
                400 if fallbacks && message.contains("fallback") => fallbacks = false,
                _ => return Err(LlmError::Server(message)),
            }
        }
    }
}

impl Provider for AnthropicModel {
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
            response = self.start(request, cancel) => response?,
        };

        let mut lines = LineReader::new(response);
        let mut text = String::new();
        let mut chunks = 0u32;
        let mut input_tokens = 0;
        let mut output_tokens = None;
        let mut stop = None;
        while let Some(line) = lines.next(cancel).await? {
            // `event:` lines repeat the type that the data carries; only `data:` is read.
            let Some(data) = line.strip_prefix(b"data:") else {
                continue;
            };
            let event: Event = serde_json::from_slice(data.trim_ascii())
                .map_err(|e| LlmError::Protocol(e.to_string()))?;
            match event {
                Event::MessageStart { message } => {
                    input_tokens = message.usage.map_or(0, |u| u.input_tokens);
                }
                Event::ContentBlockDelta { delta } => {
                    if let Delta::TextDelta { text: piece } = delta {
                        if text.len() + piece.len() > MAX_REPLY {
                            return Err(LlmError::OutputTruncated);
                        }
                        text.push_str(&piece);
                    }
                    // Thinking arrives as deltas too: not part of the reply, but progress.
                    chunks += 1;
                    on_progress(chunks);
                }
                Event::MessageDelta { delta, usage } => {
                    if delta.stop_reason.is_some() {
                        stop = delta.stop_reason;
                    }
                    if let Some(usage) = usage {
                        output_tokens = Some(usage.output_tokens);
                    }
                }
                Event::Error { error } => {
                    return Err(LlmError::Server(if error.kind.is_empty() {
                        error.message
                    } else {
                        format!("{}: {}", error.kind, error.message)
                    }));
                }
                Event::Other => {}
            }
        }
        match stop.as_deref() {
            Some("max_tokens") => return Err(LlmError::OutputTruncated),
            Some("refusal") => {
                return Err(LlmError::Server(
                    "the model declined to answer this request".into(),
                ));
            }
            None => {
                return Err(LlmError::Protocol(
                    "the reply ended before it was complete".into(),
                ));
            }
            Some(_) => {}
        }
        Ok(Generated {
            text,
            prompt_tokens: input_tokens,
            output_tokens: output_tokens.unwrap_or(chunks),
            elapsed_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
        })
    }
}

/// The schema without the keywords structured outputs do not accept (length and count limits);
/// the prompt and the parser still keep replies short. Every object gets
/// `additionalProperties: false`, which the API requires.
fn supported_schema(schema: &Value) -> Value {
    const UNSUPPORTED: &[&str] = &[
        "maxLength",
        "minLength",
        "maxItems",
        "minItems",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
    ];
    match schema {
        Value::Object(map) => {
            let mut out: Map<String, Value> = map
                .iter()
                .filter(|(k, _)| !UNSUPPORTED.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), supported_schema(v)))
                .collect();
            if out.get("type").and_then(Value::as_str) == Some("object") {
                out.insert("additionalProperties".into(), Value::Bool(false));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(supported_schema).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests;
