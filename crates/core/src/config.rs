//! Application configuration.
//!
//! Precedence, last wins: built-in defaults, `config.toml`, `DBLIT_*` environment variables.
//! A bad value never stops the app: it is reported as a [`ConfigWarning`] naming the key, the value
//! and where it came from, and that single key keeps its default.

use std::fmt;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Toml};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Version of the configuration format this build reads and writes.
pub const CURRENT_VERSION: u32 = 1;

const ENV_PREFIX: &str = "DBLIT_";
const LOG_ENV: &str = "DBLIT_LOG";
/// `DBLIT_*` variables that are not configuration keys. Without this list they would show up as
/// "unknown key" warnings.
const RESERVED_ENV_KEYS: &[&str] = &[
    "API_KEY",
    "CONFIG_DIR",
    "DATA_DIR",
    "LOG",
    "OPEN",
    "TEST_REUSE_DEV_DB",
];
/// The key for the model API, for the command line and machines without a keychain. The app
/// keeps it in the system keychain instead; it is never read from or written to `config.toml`.
pub const API_KEY_ENV: &str = "DBLIT_API_KEY";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    pub general: General,
    pub llm: Llm,
    pub limits: Limits,
    pub privacy: Privacy,
    pub logging: Logging,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            general: General::default(),
            llm: Llm::default(),
            limits: Limits::default(),
            privacy: Privacy::default(),
            logging: Logging::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct General {
    pub language: Language,
    pub theme: Theme,
    /// Look for a newer version on the project's GitHub releases at start. The check tells
    /// GitHub that a copy of dblit is running from this address, so it can be turned off.
    pub check_updates: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            language: Language::default(),
            theme: Theme::default(),
            check_updates: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    System,
    It,
    En,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// The model that writes SQL: Ollama on this computer by default, or a model API the user turns
/// on with a key. Either way it receives the schema and the user's notes, never values read from
/// the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct Llm {
    pub provider: ProviderKind,
    /// The remote model, used when `provider` is `api`.
    pub api: ApiLlm,
    pub url: HttpUrl,
    pub model: ModelName,
    /// Empty means the same model as `model`.
    pub describe_model: String,
    /// Sent to Ollama as `num_ctx`. Its own default is smaller and cuts long prompts silently.
    pub context_tokens: ContextTokens,
    /// Room for the schema in the prompt. Reading the prompt is the slow part on a CPU.
    pub schema_budget_tokens: NonZeroU32,
    pub max_repair_attempts: RepairAttempts,
    /// How long Ollama keeps the model in memory after a question; loading it takes seconds.
    pub keep_alive_minutes: u32,
    /// Off by default: on an ordinary PC a small model runs well enough on the processor, and a
    /// graphics card that takes part runs hot for little gain.
    pub use_gpu: bool,
    /// Processor threads for the model; 0 lets Ollama decide. Fewer threads run cooler and slower.
    pub threads: u32,
    /// How the model answers: JSON with a plan, or the SQL alone. `auto` picks SQL for models
    /// whose name contains "sql", which are trained to answer that way.
    pub reply_format: ReplyFormatSetting,
    /// Queries written per question by models that answer in plain SQL, from 1 to 7. They are
    /// all run and the result most of them agree on wins; extra ones cost a second or two each.
    /// 1 by default: on our questions the candidates agreed even when wrong.
    pub candidates: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// Ollama, at `llm.url`.
    #[default]
    Local,
    /// A server speaking the `OpenAI` chat completions protocol, at `llm.api.url`.
    Api,
}

/// A model reached over the network with an API key, such as Groq.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct ApiLlm {
    /// Who serves the model; decides the protocol, how the key is sent and which saved key is
    /// used. `url` and `model` start from its preset and can be changed.
    pub service: ApiService,
    /// Base URL of the API: the part before `/chat/completions`, or before `/v1/messages` for
    /// Anthropic.
    pub url: ApiUrl,
    pub model: ModelName,
    /// Prompt plus reply the model accepts; the remote server enforces its own limit too.
    pub context_tokens: ContextTokens,
}

impl Default for ApiLlm {
    fn default() -> Self {
        // Free for testing, and fast: a large open model answers in about a second.
        let preset = ApiService::Groq.preset();
        Self {
            service: ApiService::Groq,
            url: ApiUrl(preset.url.into()),
            model: ModelName(preset.model.into()),
            context_tokens: ContextTokens(131_072),
        }
    }
}

/// A model API dblit knows how to reach. Most speak the `OpenAI` chat completions protocol;
/// Anthropic has its own, and Azure sends the key in its own header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum ApiService {
    #[default]
    Groq,
    Openai,
    Anthropic,
    Gemini,
    Mistral,
    Deepseek,
    Openrouter,
    Xai,
    Together,
    Fireworks,
    Cerebras,
    Azure,
    /// Any other server with the `OpenAI` protocol: LM Studio, llama.cpp, vLLM, a gateway.
    Custom,
}

/// How a service is spoken to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiProtocol {
    /// `POST {url}/chat/completions`, key as `Authorization: Bearer`.
    OpenAi,
    /// The same protocol with the key in an `api-key` header, as Azure expects it.
    OpenAiKeyHeader,
    /// `POST {url}/v1/messages`, key as `x-api-key`.
    Anthropic,
}

/// Where a service lives and a model to start from. The model names age quickly: they are only
/// what the field is filled with, and the user can write any model the service offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ApiPreset {
    pub service: ApiService,
    pub label: &'static str,
    pub url: &'static str,
    pub model: &'static str,
}

impl ApiService {
    pub const ALL: [Self; 13] = [
        Self::Groq,
        Self::Openai,
        Self::Anthropic,
        Self::Gemini,
        Self::Mistral,
        Self::Deepseek,
        Self::Openrouter,
        Self::Xai,
        Self::Together,
        Self::Fireworks,
        Self::Cerebras,
        Self::Azure,
        Self::Custom,
    ];

    #[must_use]
    pub fn protocol(self) -> ApiProtocol {
        match self {
            Self::Anthropic => ApiProtocol::Anthropic,
            Self::Azure => ApiProtocol::OpenAiKeyHeader,
            _ => ApiProtocol::OpenAi,
        }
    }

    /// The name used in `config.toml` and in the keychain entry of this service's key.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Groq => "groq",
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Mistral => "mistral",
            Self::Deepseek => "deepseek",
            Self::Openrouter => "openrouter",
            Self::Xai => "xai",
            Self::Together => "together",
            Self::Fireworks => "fireworks",
            Self::Cerebras => "cerebras",
            Self::Azure => "azure",
            Self::Custom => "custom",
        }
    }

    #[must_use]
    pub fn preset(self) -> ApiPreset {
        let (label, url, model) = match self {
            Self::Groq => (
                "Groq",
                "https://api.groq.com/openai/v1",
                "openai/gpt-oss-120b",
            ),
            Self::Openai => ("OpenAI", "https://api.openai.com/v1", "gpt-5-mini"),
            Self::Anthropic => ("Anthropic", "https://api.anthropic.com", "claude-opus-5-5"),
            Self::Gemini => (
                "Google Gemini",
                "https://generativelanguage.googleapis.com/v1beta/openai",
                "gemini-2.5-flash",
            ),
            Self::Mistral => (
                "Mistral",
                "https://api.mistral.ai/v1",
                "mistral-large-latest",
            ),
            Self::Deepseek => ("DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat"),
            Self::Openrouter => (
                "OpenRouter",
                "https://openrouter.ai/api/v1",
                "openai/gpt-oss-120b",
            ),
            Self::Xai => ("xAI", "https://api.x.ai/v1", "grok-4"),
            Self::Together => (
                "Together AI",
                "https://api.together.xyz/v1",
                "openai/gpt-oss-120b",
            ),
            Self::Fireworks => (
                "Fireworks AI",
                "https://api.fireworks.ai/inference/v1",
                "accounts/fireworks/models/gpt-oss-120b",
            ),
            Self::Cerebras => ("Cerebras", "https://api.cerebras.ai/v1", "gpt-oss-120b"),
            // The resource name is the user's; the model is the name of their deployment.
            Self::Azure => (
                "Azure OpenAI",
                "https://YOUR-RESOURCE.openai.azure.com/openai/v1",
                "gpt-5-mini",
            ),
            Self::Custom => (
                "Other OpenAI-compatible",
                "http://localhost:1234/v1",
                "local-model",
            ),
        };
        ApiPreset {
            service: self,
            label,
            url,
            model,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum ReplyFormatSetting {
    #[default]
    Auto,
    Json,
    Sql,
}

impl Default for Llm {
    fn default() -> Self {
        Self {
            provider: ProviderKind::Local,
            api: ApiLlm::default(),
            url: HttpUrl("http://127.0.0.1:11434".into()),
            // The best small model on the evaluation, on the processor only: XiYan SQL 3B, a
            // Qwen2.5-Coder fine-tuned for text to SQL, 50 of 57 with the notes against 41 for
            // Qwen3 4B, at 1.9 GB on disk and about 2.4 GB of RAM. It answers in plain SQL, which
            // `reply_format = "auto"` picks from the "sql" in its name.
            model: ModelName("hf.co/mradermacher/XiYanSQL-QwenCoder-3B-2504-GGUF:Q4_K_M".into()),
            describe_model: String::new(),
            context_tokens: ContextTokens(8192),
            schema_budget_tokens: NonZeroU32::new(4000).unwrap_or(NonZeroU32::MIN),
            max_repair_attempts: RepairAttempts(2),
            keep_alive_minutes: 10,
            use_gpu: false,
            threads: 0,
            reply_format: ReplyFormatSetting::Auto,
            candidates: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_rows: NonZeroU32,
    pub statement_timeout_ms: NonZeroU32,
    pub explain_cost_threshold: ExplainCostThreshold,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rows: NonZeroU32::new(1000).unwrap_or(NonZeroU32::MIN),
            statement_timeout_ms: NonZeroU32::new(15_000).unwrap_or(NonZeroU32::MIN),
            explain_cost_threshold: ExplainCostThreshold::default(),
        }
    }
}

/// One threshold per dialect: Postgres and MySQL report plan costs in unrelated units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct ExplainCostThreshold {
    pub postgres: PositiveCost,
    pub mysql: PositiveCost,
}

impl Default for ExplainCostThreshold {
    fn default() -> Self {
        Self {
            postgres: PositiveCost(100_000.0),
            mysql: PositiveCost(100_000.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    /// Default for new connections; each connection can override it.
    pub sample_rows_to_model: SampleRowsPolicy,
    /// Zero is valid: the model then sees column names and types but no values.
    pub max_result_rows_to_model: u32,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            sample_rows_to_model: SampleRowsPolicy::Ask,
            max_result_rows_to_model: 50,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum SampleRowsPolicy {
    Always,
    #[default]
    Ask,
    Never,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, deny_unknown_fields)]
pub struct Logging {
    pub level: LogFilter,
}

/// A model identifier. Validated as non-empty only: the provider is the authority on which names
/// exist, and new models must work without a dblit release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "String", into = "String")]
pub struct ModelName(String);

impl ModelName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ModelName {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.trim().is_empty() {
            Err("model name cannot be empty".into())
        } else {
            Ok(Self(value))
        }
    }
}

impl From<ModelName> for String {
    fn from(value: ModelName) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "String", into = "String")]
pub struct HttpUrl(String);

impl HttpUrl {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Plain `http://` only: the model server is meant to run on this computer, and the client is
/// built without TLS to stay small.
impl TryFrom<String> for HttpUrl {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.strip_prefix("http://") {
            Some(host) if !host.is_empty() && !host.starts_with('/') => {
                Ok(Self(value.trim_end_matches('/').to_owned()))
            }
            _ => Err("expected an http:// URL with a host".into()),
        }
    }
}

impl From<HttpUrl> for String {
    fn from(value: HttpUrl) -> Self {
        value.0
    }
}

/// Where a model API lives. `https://` only, so the key never travels in clear; plain `http://`
/// is accepted for this computer, where servers such as LM Studio or llama.cpp listen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "String", into = "String")]
pub struct ApiUrl(String);

impl ApiUrl {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ApiUrl {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let value = value.trim().trim_end_matches('/');
        let host = |rest: &str| rest.split(['/', ':']).next().unwrap_or_default().to_owned();
        let ok = match (
            value.strip_prefix("https://"),
            value.strip_prefix("http://"),
        ) {
            (Some(rest), _) => !host(rest).is_empty(),
            (None, Some(rest)) => matches!(host(rest).as_str(), "localhost" | "127.0.0.1"),
            (None, None) => false,
        };
        if ok {
            Ok(Self(value.to_owned()))
        } else {
            Err("expected an https:// URL, or http:// on localhost".into())
        }
    }
}

impl From<ApiUrl> for String {
    fn from(value: ApiUrl) -> Self {
        value.0
    }
}

/// Context window for the model, between 2048 and 131072 tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "u32", into = "u32")]
pub struct ContextTokens(u32);

impl ContextTokens {
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

impl TryFrom<u32> for ContextTokens {
    type Error = String;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        if (2048..=131_072).contains(&value) {
            Ok(Self(value))
        } else {
            Err("expected a number between 2048 and 131072".into())
        }
    }
}

impl From<ContextTokens> for u32 {
    fn from(value: ContextTokens) -> Self {
        value.0
    }
}

/// How many times the model may fix a query that failed the checks, at most 5: each attempt
/// costs seconds on a CPU, and a model that missed five times will not get it on the sixth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "u8", into = "u8")]
pub struct RepairAttempts(u8);

impl RepairAttempts {
    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for RepairAttempts {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value <= 5 {
            Ok(Self(value))
        } else {
            Err("expected a number between 0 and 5".into())
        }
    }
}

impl From<RepairAttempts> for u8 {
    fn from(value: RepairAttempts) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "f64", into = "f64")]
pub struct PositiveCost(f64);

impl PositiveCost {
    #[must_use]
    pub fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for PositiveCost {
    type Error = String;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        if value.is_finite() && value > 0.0 {
            Ok(Self(value))
        } else {
            Err("expected a positive number".into())
        }
    }
}

impl From<PositiveCost> for f64 {
    fn from(value: PositiveCost) -> Self {
        value.0
    }
}

/// A `tracing` filter such as `info` or `info,dblit_core::agent=debug`, checked at load time so a
/// typo is reported once instead of silently disabling logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(try_from = "String", into = "String")]
pub struct LogFilter(String);

impl LogFilter {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for LogFilter {
    fn default() -> Self {
        Self("info".into())
    }
}

impl TryFrom<String> for LogFilter {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        tracing_subscriber::EnvFilter::try_new(&value)
            .map(|_| Self(value))
            .map_err(|e| format!("invalid log filter: {e}"))
    }
}

impl From<LogFilter> for String {
    fn from(value: LogFilter) -> Self {
        value.0
    }
}

/// A configuration value that was rejected and replaced by its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ConfigWarning {
    /// Dotted key such as `limits.max_rows`; empty when the whole source could not be read.
    pub key: String,
    /// The rejected value as JSON, when there is one.
    pub value: Option<String>,
    /// File path or environment variable the value came from.
    pub source: String,
    pub reason: String,
}

impl fmt::Display for ConfigWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.key, &self.value) {
            (key, _) if key.is_empty() => write!(f, "{}: {}", self.source, self.reason),
            (key, Some(value)) => write!(f, "{}: {key} = {value}: {}", self.source, self.reason),
            (key, None) => write!(f, "{}: {key}: {}", self.source, self.reason),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub config: Config,
    pub warnings: Vec<ConfigWarning>,
}

#[derive(Debug, Clone)]
enum Source {
    File(PathBuf),
    Env,
    LogEnv,
}

impl Source {
    fn label(&self, key: &str) -> String {
        match self {
            Self::File(path) => path.display().to_string(),
            Self::Env if key.is_empty() => format!("{ENV_PREFIX}* environment variables"),
            Self::Env => format!("{ENV_PREFIX}{}", key.replace('.', "__").to_uppercase()),
            Self::LogEnv => LOG_ENV.to_owned(),
        }
    }
}

/// Loads the configuration from `config_file` and the process environment.
///
/// Never fails: problems are returned as warnings and the affected keys keep their defaults.
#[must_use]
pub fn load(config_file: &Path) -> LoadedConfig {
    let sources = [
        (
            Figment::from(Toml::file(config_file)),
            Source::File(config_file.to_path_buf()),
        ),
        (
            Figment::from(
                Env::prefixed(ENV_PREFIX)
                    .ignore(RESERVED_ENV_KEYS)
                    .split("__"),
            ),
            Source::Env,
        ),
        (
            Figment::from(Env::raw().only(&[LOG_ENV]).map(|_| "logging.level".into())),
            Source::LogEnv,
        ),
    ];
    load_from(&sources)
}

fn load_from(sources: &[(Figment, Source)]) -> LoadedConfig {
    let mut warnings = Vec::new();
    let Ok(mut current) = serde_json::to_value(Config::default()) else {
        return LoadedConfig {
            config: Config::default(),
            warnings,
        };
    };

    for (figment, source) in sources {
        let values: Value = match figment.extract() {
            Ok(values) => values,
            Err(error) => {
                // A syntax error makes the whole source unreadable. The other sources still apply.
                warnings.push(ConfigWarning {
                    key: String::new(),
                    value: None,
                    source: source.label(""),
                    reason: error.to_string(),
                });
                continue;
            }
        };

        let mut leaves = Vec::new();
        collect_leaves(&mut Vec::new(), &values, &mut leaves);

        // Applying one key at a time is what lets a single bad value fall back to its default
        // without discarding the valid keys around it.
        for (path, value) in leaves {
            let mut candidate = current.clone();
            set_path(&mut candidate, &path, value.clone());
            match serde_json::from_value::<Config>(candidate.clone()) {
                Ok(_) => current = candidate,
                Err(error) => {
                    let key = path.join(".");
                    warnings.push(ConfigWarning {
                        source: source.label(&key),
                        key,
                        value: Some(value.to_string()),
                        reason: error.to_string(),
                    });
                }
            }
        }
    }

    let mut config: Config = serde_json::from_value(current).unwrap_or_default();
    if config.version != CURRENT_VERSION {
        warnings.push(ConfigWarning {
            key: "version".into(),
            value: Some(config.version.to_string()),
            source: "configuration".into(),
            reason: format!(
                "unsupported format version; this build reads version {CURRENT_VERSION}"
            ),
        });
        config.version = CURRENT_VERSION;
    }

    LoadedConfig { config, warnings }
}

fn collect_leaves(path: &mut Vec<String>, value: &Value, out: &mut Vec<(Vec<String>, Value)>) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, child) in map {
                path.push(key.clone());
                collect_leaves(path, child, out);
                path.pop();
            }
        }
        Value::Object(_) => {}
        leaf => out.push((path.clone(), leaf.clone())),
    }
}

fn set_path(root: &mut Value, path: &[String], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut node = root;
    for key in parents {
        if !node.is_object() {
            *node = Value::Object(Map::new());
        }
        let Value::Object(map) = node else { return };
        node = map
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    if !node.is_object() {
        *node = Value::Object(Map::new());
    }
    if let Value::Object(map) = node {
        map.insert(last.clone(), value);
    }
}

impl Language {
    /// The interface language to show: the chosen one, or for `system` the one of the
    /// operating system when dblit has it, English otherwise. `system_locale` is a tag such as
    /// `it-IT` or `en_US`.
    #[must_use]
    pub fn resolve(self, system_locale: Option<&str>) -> &'static str {
        match self {
            Self::It => "it",
            Self::En => "en",
            Self::System => match system_locale {
                Some(tag) if tag.to_lowercase().starts_with("it") => "it",
                _ => "en",
            },
        }
    }
}

/// Writes `general.language` into `config_file`, keeping the rest of the file as it is.
///
/// # Errors
///
/// Fails when the file is not valid TOML or cannot be written.
pub fn save_language(config_file: &Path, language: Language) -> Result<(), SaveError> {
    save_general(
        config_file,
        "language",
        match language {
            Language::System => "system",
            Language::It => "it",
            Language::En => "en",
        },
    )
}

/// Writes `general.theme` into `config_file`, keeping the rest of the file as it is.
///
/// # Errors
///
/// Fails when the file is not valid TOML or cannot be written.
pub fn save_theme(config_file: &Path, theme: Theme) -> Result<(), SaveError> {
    save_general(
        config_file,
        "theme",
        match theme {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        },
    )
}

/// One key of `[general]`, set with `toml_edit` so comments and the other keys stay as written.
fn save_general(config_file: &Path, key: &str, value: &str) -> Result<(), SaveError> {
    let path = config_file.display().to_string();
    let text = match std::fs::read_to_string(config_file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            format!("version = {CURRENT_VERSION}\n")
        }
        Err(error) => {
            return Err(SaveError::Write {
                path,
                reason: error.to_string(),
            });
        }
    };
    let unreadable = |reason: String| SaveError::Unreadable {
        path: path.clone(),
        reason,
    };
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| unreadable(e.to_string()))?;
    let general = document
        .entry("general")
        .or_insert_with(toml_edit::table)
        .as_table_mut()
        .ok_or_else(|| unreadable("general is not a table".into()))?;
    general[key] = toml_edit::value(value);
    let write_error = |e: std::io::Error| SaveError::Write {
        path: path.clone(),
        reason: e.to_string(),
    };
    if let Some(parent) = config_file.parent() {
        std::fs::create_dir_all(parent).map_err(write_error)?;
    }
    std::fs::write(config_file, document.to_string()).map_err(write_error)
}

/// The model choice made in the interface, written into `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ProviderChoice {
    pub provider: ProviderKind,
    pub api_service: ApiService,
    pub api_url: String,
    pub api_model: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("{key}: {reason}")]
    Invalid { key: &'static str, reason: String },
    #[error("{path} is not valid TOML: {reason}")]
    Unreadable { path: String, reason: String },
    #[error("cannot write {path}: {reason}")]
    Write { path: String, reason: String },
}

/// Writes the model choice into `config_file` and returns the configuration with it applied.
///
/// Only `llm.provider`, `llm.api.url` and `llm.api.model` change: the rest of the file, comments
/// included, stays as the user wrote it.
///
/// # Errors
///
/// Fails when a value is invalid, the file is not valid TOML, or it cannot be written.
pub fn save_provider(
    config_file: &Path,
    current: &Config,
    choice: &ProviderChoice,
) -> Result<Config, SaveError> {
    let url = ApiUrl::try_from(choice.api_url.clone()).map_err(|reason| SaveError::Invalid {
        key: "llm.api.url",
        reason,
    })?;
    let model = ModelName::try_from(choice.api_model.trim().to_owned()).map_err(|reason| {
        SaveError::Invalid {
            key: "llm.api.model",
            reason,
        }
    })?;
    let path = config_file.display().to_string();
    let text = match std::fs::read_to_string(config_file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            format!("version = {CURRENT_VERSION}\n")
        }
        Err(error) => {
            return Err(SaveError::Write {
                path,
                reason: error.to_string(),
            });
        }
    };
    let unreadable = |reason: String| SaveError::Unreadable {
        path: path.clone(),
        reason,
    };
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| unreadable(e.to_string()))?;
    let kind = match choice.provider {
        ProviderKind::Local => "local",
        ProviderKind::Api => "api",
    };
    let llm = document
        .entry("llm")
        .or_insert_with(toml_edit::table)
        .as_table_mut()
        .ok_or_else(|| unreadable("llm is not a table".into()))?;
    llm["provider"] = toml_edit::value(kind);
    let api = llm
        .entry("api")
        .or_insert_with(toml_edit::table)
        .as_table_mut()
        .ok_or_else(|| unreadable("llm.api is not a table".into()))?;
    api["url"] = toml_edit::value(url.as_str());
    api["service"] = toml_edit::value(choice.api_service.id());
    api["model"] = toml_edit::value(model.as_str());
    let write_error = |e: std::io::Error| SaveError::Write {
        path: path.clone(),
        reason: e.to_string(),
    };
    if let Some(parent) = config_file.parent() {
        std::fs::create_dir_all(parent).map_err(write_error)?;
    }
    std::fs::write(config_file, document.to_string()).map_err(write_error)?;

    let mut config = current.clone();
    config.llm.provider = choice.provider;
    config.llm.api.url = url;
    config.llm.api.model = model;
    config.llm.api.service = choice.api_service;
    Ok(config)
}

#[cfg(test)]
// figment::Jail fixes the closure's error type to figment::Error; it cannot be boxed from here.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;
    use figment::Jail;

    fn load_in(jail: &Jail) -> LoadedConfig {
        load(&jail.directory().join("config.toml"))
    }

    #[test]
    fn every_preset_is_a_valid_url_and_model() {
        for service in ApiService::ALL {
            let preset = service.preset();
            assert!(
                ApiUrl::try_from(preset.url.to_owned()).is_ok(),
                "{service:?}"
            );
            assert!(
                ModelName::try_from(preset.model.to_owned()).is_ok(),
                "{service:?}"
            );
            let id = serde_json::to_value(service).unwrap();
            assert_eq!(
                id,
                service.id(),
                "the config name and the keychain name agree"
            );
        }
    }

    #[test]
    fn the_language_follows_the_choice_or_the_system() {
        assert_eq!(Language::It.resolve(Some("en-US")), "it");
        assert_eq!(Language::En.resolve(Some("it-IT")), "en");
        assert_eq!(Language::System.resolve(Some("it_IT")), "it");
        assert_eq!(Language::System.resolve(Some("de-DE")), "en");
        assert_eq!(Language::System.resolve(None), "en");
    }

    #[test]
    fn saving_the_language_keeps_the_rest_of_the_file() {
        Jail::expect_with(|jail| {
            jail.create_file(
                "config.toml",
                "version = 1\n# mine\n[limits]\nmax_rows = 50\n",
            )?;
            let path = jail.directory().join("config.toml");
            save_language(&path, Language::It).expect("saved");
            save_theme(&path, Theme::Dark).expect("saved");
            let loaded = load(&path);
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            assert_eq!(loaded.config.general.language, Language::It);
            assert_eq!(loaded.config.general.theme, Theme::Dark);
            assert_eq!(loaded.config.limits.max_rows.get(), 50);
            assert!(
                std::fs::read_to_string(&path)
                    .expect("read")
                    .contains("# mine")
            );
            Ok(())
        });
    }

    #[test]
    fn api_urls_need_tls_unless_local() {
        assert!(ApiUrl::try_from("https://api.groq.com/openai/v1/".to_owned()).is_ok());
        assert!(ApiUrl::try_from("http://localhost:1234/v1".to_owned()).is_ok());
        assert!(ApiUrl::try_from("http://api.groq.com/openai/v1".to_owned()).is_err());
        assert!(ApiUrl::try_from("https://".to_owned()).is_err());
        assert!(ApiUrl::try_from("ftp://example.com".to_owned()).is_err());
    }

    #[test]
    fn saving_the_provider_keeps_the_rest_of_the_file() {
        Jail::expect_with(|jail| {
            jail.create_file(
                "config.toml",
                "version = 1\n\n# my limits\n[limits]\nmax_rows = 50\n",
            )?;
            let path = jail.directory().join("config.toml");
            let choice = ProviderChoice {
                provider: ProviderKind::Api,
                api_service: ApiService::Custom,
                api_url: "https://example.com/v1".into(),
                api_model: "some-model".into(),
            };
            let saved = save_provider(&path, &Config::default(), &choice).expect("saved");
            assert_eq!(saved.llm.provider, ProviderKind::Api);
            let text = std::fs::read_to_string(&path).expect("read back");
            assert!(text.contains("# my limits"), "{text}");
            let loaded = load(&path);
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            assert_eq!(loaded.config.llm.provider, ProviderKind::Api);
            assert_eq!(loaded.config.llm.api.url.as_str(), "https://example.com/v1");
            assert_eq!(loaded.config.llm.api.service, ApiService::Custom);
            assert_eq!(loaded.config.limits.max_rows.get(), 50);

            let bad = ProviderChoice {
                api_url: "http://example.com".into(),
                ..choice
            };
            assert!(save_provider(&path, &Config::default(), &bad).is_err());
            Ok(())
        });
    }

    #[test]
    fn defaults_without_file_or_env() {
        Jail::expect_with(|jail| {
            let loaded = load_in(jail);
            assert_eq!(loaded.config, Config::default());
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            Ok(())
        });
    }

    #[test]
    fn example_file_matches_defaults() {
        // The documented example must stay in sync with the code, or it stops being documentation.
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/config.example.toml");
        Jail::expect_with(|_| {
            let loaded = load(&example);
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            assert_eq!(loaded.config, Config::default());
            Ok(())
        });
    }

    #[test]
    fn bad_value_keeps_default_and_valid_neighbours() {
        Jail::expect_with(|jail| {
            jail.create_file(
                "config.toml",
                "[general]\ntheme = \"dark\"\n[limits]\nmax_rows = 0\n",
            )?;
            let loaded = load_in(jail);
            assert_eq!(loaded.config.general.theme, Theme::Dark);
            assert_eq!(loaded.config.limits.max_rows, Limits::default().max_rows);
            assert_eq!(loaded.warnings.len(), 1);
            let warning = &loaded.warnings[0];
            assert_eq!(warning.key, "limits.max_rows");
            assert_eq!(warning.value.as_deref(), Some("0"));
            assert!(warning.source.ends_with("config.toml"));
            Ok(())
        });
    }

    #[test]
    fn unknown_key_is_reported() {
        Jail::expect_with(|jail| {
            jail.create_file("config.toml", "[limits]\nmax_rowz = 10\n")?;
            let loaded = load_in(jail);
            assert_eq!(loaded.config, Config::default());
            assert_eq!(loaded.warnings[0].key, "limits.max_rowz");
            Ok(())
        });
    }

    #[test]
    fn unreadable_file_still_applies_env() {
        Jail::expect_with(|jail| {
            jail.create_file("config.toml", "[limits\nmax_rows = ")?;
            jail.set_env("DBLIT_LIMITS__MAX_ROWS", "500");
            let loaded = load_in(jail);
            assert_eq!(loaded.config.limits.max_rows.get(), 500);
            assert_eq!(loaded.warnings.len(), 1);
            assert_eq!(loaded.warnings[0].key, "");
            Ok(())
        });
    }

    #[test]
    fn env_overrides_file() {
        Jail::expect_with(|jail| {
            jail.create_file("config.toml", "[limits]\nmax_rows = 200\n")?;
            jail.set_env("DBLIT_LIMITS__MAX_ROWS", "500");
            jail.set_env("DBLIT_LIMITS__EXPLAIN_COST_THRESHOLD__MYSQL", "2500.5");
            let loaded = load_in(jail);
            assert_eq!(loaded.config.limits.max_rows.get(), 500);
            assert!(
                (loaded.config.limits.explain_cost_threshold.mysql.get() - 2500.5).abs() < 1e-9
            );
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            Ok(())
        });
    }

    #[test]
    fn log_env_overrides_level_and_reserved_vars_are_ignored() {
        Jail::expect_with(|jail| {
            jail.set_env("DBLIT_LOG", "debug,dblit_core=trace");
            jail.set_env("DBLIT_DATA_DIR", "somewhere");
            jail.set_env("DBLIT_CONFIG_DIR", "elsewhere");
            let loaded = load_in(jail);
            assert_eq!(
                loaded.config.logging.level.as_str(),
                "debug,dblit_core=trace"
            );
            assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
            Ok(())
        });
    }

    #[test]
    fn env_warning_names_the_variable() {
        Jail::expect_with(|jail| {
            jail.set_env("DBLIT_LLM__URL", "localhost:11434");
            let loaded = load_in(jail);
            assert_eq!(loaded.config.llm.url, Llm::default().url);
            assert_eq!(loaded.warnings[0].source, "DBLIT_LLM__URL");
            Ok(())
        });
    }

    #[test]
    fn invalid_log_filter_is_rejected() {
        Jail::expect_with(|jail| {
            jail.create_file("config.toml", "[logging]\nlevel = \"info,[=\"\n")?;
            let loaded = load_in(jail);
            assert_eq!(loaded.config.logging.level, LogFilter::default());
            assert_eq!(loaded.warnings[0].key, "logging.level");
            Ok(())
        });
    }

    #[test]
    fn unsupported_version_is_reported() {
        Jail::expect_with(|jail| {
            jail.create_file("config.toml", "version = 2\n")?;
            let loaded = load_in(jail);
            assert_eq!(loaded.config.version, CURRENT_VERSION);
            assert_eq!(loaded.warnings[0].key, "version");
            Ok(())
        });
    }
}
