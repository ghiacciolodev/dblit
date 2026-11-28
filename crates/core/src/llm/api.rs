//! Client for model APIs that speak the `OpenAI` chat completions protocol: `OpenAI`, Groq,
//! Gemini, Mistral, `DeepSeek`, `OpenRouter`, xAI, Together, Fireworks, Cerebras, Azure, or a
//! local LM Studio. `POST {url}/chat/completions` with the key, streamed as server-sent events.
//!
//! The protocol is shared but the details are not: some servers reject `json_schema` replies,
//! `stream_options`, `max_completion_tokens`, `seed`, or a temperature other than their default
//! (reasoning models). When a server names the parameter it refuses, the request is sent again
//! without it rather than failing.

use std::time::{Duration, Instant};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{GenerateRequest, Generated, LineReader, LlmError, Provider, estimate_messages};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A hosted model starts streaming within seconds; a minute of silence means it is stuck.
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REPLY: usize = 256 * 1024;
/// Free tiers allow a few thousand tokens a minute, so a busy minute is waited out instead of
/// failing the question. Each wait is capped, and so is the total.
pub(super) const RATE_LIMIT_WAITS: u32 = 8;
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Reasoning models such as gpt-oss think before they answer, and the thinking counts against
/// the output limit. Without this room they would stop before writing the query.
const REASONING_ROOM: u32 = 4096;

#[derive(Debug, Clone)]
pub struct ApiSettings {
    /// Base URL without a trailing slash, such as `https://api.groq.com/openai/v1`.
    pub url: String,
    pub model: String,
    pub context_tokens: u32,
    /// `None` until the user sets one; asking then fails with [`LlmError::KeyMissing`].
    pub key: Option<SecretString>,
    /// Send the key as `api-key: ...`, as Azure wants, instead of `Authorization: Bearer`.
    pub key_header: bool,
}

pub struct ApiModel {
    http: reqwest::Client,
    settings: ApiSettings,
}

impl std::fmt::Debug for ApiModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiModel")
            .field("url", &self.settings.url)
            .field("model", &self.settings.model)
            .finish_non_exhaustive()
    }
}

/// What the server accepted so far; each refusal turns one of these off. Independent flags, one
/// per parameter, not states of one thing.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy)]
struct Dialect {
    json_schema: bool,
    usage_option: bool,
    completion_tokens_name: bool,
    seed: bool,
    temperature: bool,
}

impl Dialect {
    const FULL: Self = Self {
        json_schema: true,
        usage_option: true,
        completion_tokens_name: true,
        seed: true,
        temperature: true,
    };

    /// Turns off the parameter a refusal names; false when it names none still on.
    fn drop_refused(&mut self, message: &str) -> bool {
        let lower = message.to_lowercase();
        let flags: [(&mut bool, &[&str]); 5] = [
            (&mut self.json_schema, &["json_schema", "response_format"]),
            (&mut self.usage_option, &["stream_options"]),
            (&mut self.completion_tokens_name, &["max_completion_tokens"]),
            (&mut self.seed, &["seed"]),
            (&mut self.temperature, &["temperature"]),
        ];
        for (flag, names) in flags {
            if *flag && names.iter().any(|n| lower.contains(n)) {
                *flag = false;
                return true;
            }
        }
        false
    }
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
    /// Groq reports usage here instead of `usage`.
    #[serde(default)]
    x_groq: Option<GroqExtra>,
    #[serde(default)]
    error: Option<ErrorDetail>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    /// Reasoning text of thinking models; not part of the reply, but a sign of progress.
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
}

#[derive(Deserialize, Clone, Copy)]
struct Usage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
}

#[derive(Deserialize)]
struct GroqExtra {
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(default)]
    message: String,
}

impl ApiModel {
    /// # Errors
    ///
    /// Fails only if the HTTP client cannot be built, which means the system is out of
    /// resources or has no usable certificate store.
    pub fn new(settings: ApiSettings) -> Result<Self, LlmError> {
        let http = super::http_client(CONNECT_TIMEOUT, READ_TIMEOUT)?;
        Ok(Self { http, settings })
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.settings.url
    }

    /// Whether the API runs on this computer, as LM Studio or llama.cpp do.
    #[must_use]
    pub fn is_local(&self) -> bool {
        let rest = self
            .settings
            .url
            .split_once("://")
            .map_or(self.settings.url.as_str(), |(_, rest)| rest);
        let host = rest.split(['/', ':']).next().unwrap_or_default();
        matches!(host, "localhost" | "127.0.0.1")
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
        let get = self.http.get(format!("{}/models", self.settings.url));
        let get = if self.settings.key_header {
            get.header("api-key", key.expose_secret())
        } else {
            get.bearer_auth(key.expose_secret())
        };
        let response = get.send().await.map_err(|e| self.unreachable(&e))?;
        let response = listing_checked(response).await?;
        let list: List = response
            .json()
            .await
            .map_err(|e| LlmError::Protocol(e.to_string()))?;
        // Gemini names its models "models/gemini-..."; the chat endpoint wants the bare name.
        let mut ids: Vec<String> = list
            .data
            .into_iter()
            .map(|e| {
                e.id.strip_prefix("models/")
                    .map_or(e.id.clone(), str::to_owned)
            })
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    fn body(&self, request: &GenerateRequest, dialect: Dialect) -> Value {
        let limit = request.max_output_tokens.saturating_add(REASONING_ROOM);
        let mut body = json!({
            "model": self.settings.model,
            "messages": request.messages,
            "stream": true,
        });
        let Some(map) = body.as_object_mut() else {
            return body;
        };
        if dialect.temperature {
            map.insert("temperature".into(), Value::from(request.temperature));
        }
        if dialect.seed {
            map.insert("seed".into(), Value::from(request.seed));
        }
        let limit_name = if dialect.completion_tokens_name {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        map.insert(limit_name.into(), Value::from(limit));
        if dialect.usage_option {
            map.insert("stream_options".into(), json!({ "include_usage": true }));
        }
        if let Some(schema) = &request.format {
            let format = if dialect.json_schema {
                json!({
                    "type": "json_schema",
                    "json_schema": { "name": "reply", "schema": schema },
                })
            } else {
                // Valid JSON at least; the schema is also described in the prompt.
                json!({ "type": "json_object" })
            };
            map.insert("response_format".into(), format);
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
        let mut dialect = Dialect::FULL;
        let key = self.settings.key.as_ref().ok_or(LlmError::KeyMissing)?;
        let url = format!("{}/chat/completions", self.settings.url);
        let mut refusals = 0;
        let mut waits = 0;
        // One retry per parameter a server may refuse, plus the waits for the rate limit.
        while refusals < 5 {
            let post = self.http.post(&url);
            let post = if self.settings.key_header {
                post.header("api-key", key.expose_secret())
            } else {
                post.bearer_auth(key.expose_secret())
            };
            let response = post
                .json(&self.body(request, dialect))
                .send()
                .await
                .map_err(|e| self.unreachable(&e))?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let retry_after = retry_after(response.headers());
            let text = response.text().await.unwrap_or_default();
            let message = serde_json::from_str::<ErrorBody>(&text)
                .map(|b| b.error.message)
                .ok()
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| format!("HTTP {status}"));
            match status.as_u16() {
                429 if waits < RATE_LIMIT_WAITS => {
                    waits += 1;
                    wait_out(retry_after, &message, cancel).await?;
                }
                401 | 403 => return Err(LlmError::KeyRefused(message)),
                404 if message.contains("model") => {
                    return Err(LlmError::ModelMissing(self.settings.model.clone()));
                }
                400 | 422 => {
                    if !dialect.drop_refused(&message) {
                        return Err(LlmError::Server(message));
                    }
                    refusals += 1;
                }
                _ => return Err(LlmError::Server(message)),
            }
        }
        Err(LlmError::Protocol(
            "the server refused every form of the request".into(),
        ))
    }
}

impl Provider for ApiModel {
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
        let mut usage = None;
        let mut finish = None;
        while let Some(line) = lines.next(cancel).await? {
            // Server-sent events: only `data:` lines carry content; comments keep the line alive.
            let Some(data) = line.strip_prefix(b"data:") else {
                continue;
            };
            let data = data.trim_ascii();
            if data == b"[DONE]" {
                break;
            }
            let chunk: Chunk =
                serde_json::from_slice(data).map_err(|e| LlmError::Protocol(e.to_string()))?;
            if let Some(error) = chunk.error {
                return Err(LlmError::Server(error.message));
            }
            if let Some(found) = chunk.usage.or(chunk.x_groq.and_then(|x| x.usage)) {
                usage = Some(found);
            }
            for choice in chunk.choices {
                if let Some(content) = choice.delta.content.filter(|c| !c.is_empty()) {
                    if text.len() + content.len() > MAX_REPLY {
                        return Err(LlmError::OutputTruncated);
                    }
                    text.push_str(&content);
                    chunks += 1;
                    on_progress(chunks);
                } else if choice
                    .delta
                    .reasoning
                    .or(choice.delta.reasoning_content)
                    .is_some_and(|r| !r.is_empty())
                {
                    chunks += 1;
                    on_progress(chunks);
                }
                if choice.finish_reason.is_some() {
                    finish = choice.finish_reason;
                }
            }
        }
        match finish.as_deref() {
            Some("length") => return Err(LlmError::OutputTruncated),
            None if text.is_empty() => {
                return Err(LlmError::Protocol(
                    "the reply ended before it was complete".into(),
                ));
            }
            _ => {}
        }
        Ok(Generated {
            text,
            prompt_tokens: usage.map_or(0, |u| u.prompt_tokens),
            output_tokens: usage.map_or(chunks, |u| u.completion_tokens),
            elapsed_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
        })
    }
}

/// A listing's error status as an error: a refused key says so, the rest carry the message.
pub(super) async fn listing_checked(
    response: reqwest::Response,
) -> Result<reqwest::Response, LlmError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let text = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ErrorBody>(&text)
        .map(|b| b.error.message)
        .ok()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| format!("HTTP {status}"));
    Err(match status.as_u16() {
        401 | 403 => LlmError::KeyRefused(message),
        _ => LlmError::Server(message),
    })
}

/// The `retry-after` header in seconds, when the server sent one.
pub(super) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<f64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
}

/// Waits out a rate limit: the time the server gave, a little more, at most `MAX_WAIT`.
pub(super) async fn wait_out(
    retry_after: Option<f64>,
    message: &str,
    cancel: &CancellationToken,
) -> Result<(), LlmError> {
    let wait = retry_after
        .or_else(|| wait_in_message(message))
        .map_or(Duration::from_secs(5), |s| {
            // The window often reopens just after the time given.
            Duration::from_secs_f64(s.max(0.0) + 0.5)
        })
        .min(MAX_WAIT);
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(LlmError::Cancelled),
        () = tokio::time::sleep(wait) => Ok(()),
    }
}

/// Seconds to wait from a message such as "Please try again in 6.795s", as Groq writes it.
fn wait_in_message(message: &str) -> Option<f64> {
    let rest = &message[message.find("try again in ")? + "try again in ".len()..];
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let value: f64 = number.parse().ok()?;
    let unit = &rest[number.len()..];
    Some(if unit.starts_with("ms") {
        value / 1000.0
    } else if unit.starts_with('m') {
        value * 60.0
    } else {
        value
    })
}

#[cfg(test)]
mod tests;
