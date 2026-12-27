//! Provider identity, capability matrix, optimization policy, and multi-provider configuration models.
//!
//! This module contains zero async runtime, HTTP, or filesystem dependencies. It models both:
//! - **Camp A (`ProviderFamily::StatefulSession`)**: Stateful session protocols
//!   such as `agy acp`, `codex app-server`, `grok acp`, `codebuddy --acp`, and `grok-bot` (Cursor
//!   Connect RPC).
//! - **Camp B (`ProviderFamily::StatelessHttp`)**: Official stateless Platform HTTP/SSE APIs
//!   such as OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), and
//!   Google Gemini (`streamGenerateContent`), as well as compatible custom endpoints.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::{ModelId, ProxyId, ProxyUrl};
use crate::session_key::{MAX_ACP_PROMPT_TEXT_BYTES, McpOrchestratorContract};
use crate::telemetry::TaskProtocol;

/// Maximum length in ASCII bytes of a validated [`ProviderId`].
pub const MAX_PROVIDER_ID_BYTES: usize = 64;

/// In agy 1.6.1 a synthetic MCP text reply retained head/middle/tail
/// sentinels at 10,240 bytes but lost all three at 10,241. Keep margin
/// for older versions, framing and short bridge directives.
pub const AGY_ACP_TOOL_RESULT_SPILL_BYTES: usize = 9_600;

/// Keep room for the cell status and spill reference even with a large tool update.
pub const AGY_ACP_MIN_CELL_PREVIEW_BYTES: usize = 1_024;

/// Single tool-result spill threshold (`16 KiB`) of a stateless HTTP API whose policy turns
/// `spill_truncation` on; these APIs spill nothing by default.
pub const NATIVE_API_TOOL_RESULT_SPILL_BYTES: usize = 16 * 1024;

/// Default eager wire tool budget (`34 KiB`) calibrated for `agy acp 1.5.18`.
pub const AGY_ACP_EAGER_TOOL_BUDGET_BYTES: usize = 34 * 1024;

/// Default eager wire tool budget (`96 KiB`) for native Platform HTTP APIs before engaging
/// unprefixed 3-tier tool virtualization on massive MCP plugin sessions.
pub const NATIVE_API_EAGER_TOOL_BUDGET_BYTES: usize = 96 * 1024;

/// Model id a `codebuddy` instance's built-in catalog offers: the model the CodeBuddy Code CLI
/// itself has selected for the session. Any model id the CLI lists in `session/new` is routable
/// as well; this one stands in for whichever the account defaults to.
pub const CODEBUDDY_DEFAULT_MODEL: &str = "codebuddy-default";

/// The variables Pi signs in to a provider from: keys, tokens, credential files and the
/// account settings that make a cloud provider count as signed in (Pi 1.9.1's `env-api-keys`
/// and the SDKs it bundles). An instance with a sign-in of its own runs without all of them.
pub const PI_CREDENTIAL_ENVS: &[&str] = &[
    "AI_GATEWAY_API_KEY",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_ENVIRONMENT_KEY",
    "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_IDENTITY_TOKEN",
    "ANTHROPIC_IDENTITY_TOKEN_FILE",
    "ANTHROPIC_OAUTH_TOKEN",
    "ANTHROPIC_ORGANIZATION_ID",
    "ANTHROPIC_SERVICE_ACCOUNT_ID",
    "ANTHROPIC_WORKSPACE_ID",
    "ANTHROPIC_WORK_SECRET",
    "ANT_LING_API_KEY",
    "AWS_ACCESS_KEY",
    "AWS_ACCESS_KEY_ID",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_PROFILE",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SECRET_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AZURE_OPENAI_API_KEY",
    "BASETEN_API_KEY",
    "CEREBRAS_API_KEY",
    "CLOUDFLARE_API_KEY",
    "CLOUDSDK_CONFIG",
    "COPILOT_GITHUB_TOKEN",
    "DEEPSEEK_API_KEY",
    "FIREWORKS_API_KEY",
    "GCLOUD_PROJECT",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_API_KEY",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GROQ_API_KEY",
    "HF_TOKEN",
    "KIMI_API_KEY",
    "LLAMA_API_KEY",
    "META_API_KEY",
    "MINIMAX_API_KEY",
    "MINIMAX_CN_API_KEY",
    "MISTRAL_API_KEY",
    "MOONSHOT_API_KEY",
    "NVIDIA_API_KEY",
    "OPENAI_ADMIN_KEY",
    "OPENAI_API_KEY",
    "OPENAI_PROJECT_ID",
    "OPENCODE_API_KEY",
    "OPENROUTER_API_KEY",
    "QWEN_TOKEN_PLAN_API_KEY",
    "QWEN_TOKEN_PLAN_CN_API_KEY",
    "QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY",
    "QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY",
    "QWEN_TOKEN_PLAN_TEAM_API_KEY",
    "QWEN_TOKEN_PLAN_TEAM_CN_API_KEY",
    "RADIUS_API_KEY",
    "TOGETHER_API_KEY",
    "TYPESAFE_API_KEY",
    "XAI_API_KEY",
    "XIAOMI_API_KEY",
    "XIAOMI_TOKEN_PLAN_AMS_API_KEY",
    "XIAOMI_TOKEN_PLAN_CN_API_KEY",
    "XIAOMI_TOKEN_PLAN_SGP_API_KEY",
    "ZAI_API_KEY",
    "ZAI_CODING_CN_API_KEY",
];

/// The variables Oh My Pi signs in to a provider from: the keys and tokens `omp --help` lists
/// for its providers (Oh My Pi 19), those of the providers `omp login` takes a key for, and the
/// credential files and account settings of the cloud SDKs it bundles. An instance with a
/// sign-in of its own runs without all of them.
pub const OMP_CREDENTIAL_ENVS: &[&str] = &[
    "ABLITERATION_API_KEY",
    "AI302_API_KEY",
    "AIHUBMIX_API_KEY",
    "AI_GATEWAY_API_KEY",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_OAUTH_TOKEN",
    "ARKANECLOUD_API_KEY",
    "ARK_API_KEY",
    "AWS_ACCESS_KEY",
    "AWS_ACCESS_KEY_ID",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_PROFILE",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SECRET_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AZURE_OPENAI_API_KEY",
    "BASETEN_API_KEY",
    "CEREBRAS_API_KEY",
    "CHARM_HYPER_API_KEY",
    "CHUTES_API_KEY",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLINE_API_KEY",
    "CLOUDFLARE_AI_GATEWAY_API_KEY",
    "CLOUDFLARE_API_KEY",
    "CLOUDFLARE_API_TOKEN",
    "CLOUDSDK_CONFIG",
    "COHERE_API_KEY",
    "COMMANDCODE_API_KEY",
    "COMMAND_CODE_API_KEY",
    "COPILOT_GITHUB_TOKEN",
    "CURSOR_ACCESS_TOKEN",
    "DASHSCOPE_API_KEY",
    "DEEPINFRA_API_KEY",
    "DEEPSEEK_API_KEY",
    "DEVIN_API_KEY",
    "FACTORY_API_KEY",
    "FIREWORKS_API_KEY",
    "GCLOUD_PROJECT",
    "GEMINI_API_KEY",
    "GH_TOKEN",
    "GITHUB_COPILOT_API_KEY",
    "GITHUB_TOKEN",
    "GITLAB_TOKEN",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_API_KEY",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENERATIVE_AI_API_KEY",
    "GROQ_API_KEY",
    "HELMCODE_API_KEY",
    "HF_TOKEN",
    "HUGGINGFACE_HUB_TOKEN",
    "HUNYUAN_API_KEY",
    "HYPERBOLIC_API_KEY",
    "KILO_API_KEY",
    "KIMI_API_KEY",
    "KIRO_API_KEY",
    "MINIMAX_API_KEY",
    "MINIMAX_CN_API_KEY",
    "MINIMAX_CODE_API_KEY",
    "MINIMAX_CODE_CN_API_KEY",
    "MISTRAL_API_KEY",
    "MOONSHOT_API_KEY",
    "NANOGPT_API_KEY",
    "NEBIUS_API_KEY",
    "NOVITA_API_KEY",
    "NVIDIA_API_KEY",
    "OLLAMA_API_KEY",
    "OPENAI_ADMIN_KEY",
    "OPENAI_API_KEY",
    "OPENAI_PROJECT_ID",
    "OPENCODE_API_KEY",
    "OPENROUTER_API_KEY",
    "OTARI_API_KEY",
    "PERPLEXITY_API_KEY",
    "QIANFAN_API_KEY",
    "QWEN_OAUTH_TOKEN",
    "SAMBANOVA_API_KEY",
    "SCW_SECRET_KEY",
    "SILICONFLOW_API_KEY",
    "SILICONFLOW_CN_API_KEY",
    "SINGULARITYAPI_DEV_API_KEY",
    "SINGULARITYAPI_TECH_API_KEY",
    "STEPFUN_API_KEY",
    "SYNTHETIC_API_KEY",
    "TOGETHER_AI_API_KEY",
    "TOGETHER_API_KEY",
    "UMANS_AI_CODING_PLAN_API_KEY",
    "VENICE_API_KEY",
    "VERDA_INFERENCE_API_KEY",
    "VOLCENGINE_API_KEY",
    "WAFER_SERVERLESS_API_KEY",
    "XAI_API_KEY",
    "XIAOMI_API_KEY",
    "XIAOMI_MIMO_API_KEY",
    "YOLO_AUTO_API_KEY",
    "ZAI_API_KEY",
    "ZHIPU_API_KEY",
];

const _: () = assert!(
    NATIVE_API_EAGER_TOOL_BUDGET_BYTES > AGY_ACP_EAGER_TOOL_BUDGET_BYTES,
    "native Platform API tool schema budget must exceed agy acp silent-drop budget"
);

/// Syntax failure when parsing or constructing a [`ProviderId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ProviderIdError {
    #[error("provider identifier must not be empty")]
    Empty,

    #[error("provider identifier exceeds maximum length of {MAX_PROVIDER_ID_BYTES} characters")]
    TooLong,

    #[error(
        "provider identifier must start with [a-z0-9] and contain only lowercase ASCII letters, digits, '-' or '_'"
    )]
    InvalidCharacters,
}

/// Validated lowercase ASCII provider identifier (`^[a-z0-9][a-z0-9_-]{0,63}$`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProviderId(Arc<str>);

/// Why a slug breaks the `^[a-z0-9][a-z0-9_-]{0,63}$` rule that provider and route IDs share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlugFault {
    Empty,
    TooLong,
    InvalidCharacters,
}

/// Checks `slug` against the rule that provider and route IDs share.
pub(crate) fn check_id_slug(slug: &str) -> Result<(), SlugFault> {
    let Some((first, rest)) = slug.as_bytes().split_first() else {
        return Err(SlugFault::Empty);
    };
    if slug.len() > MAX_PROVIDER_ID_BYTES {
        return Err(SlugFault::TooLong);
    }
    let tail = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_';
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) || !rest.iter().all(tail) {
        return Err(SlugFault::InvalidCharacters);
    }
    Ok(())
}

impl From<SlugFault> for ProviderIdError {
    fn from(fault: SlugFault) -> Self {
        match fault {
            SlugFault::Empty => Self::Empty,
            SlugFault::TooLong => Self::TooLong,
            SlugFault::InvalidCharacters => Self::InvalidCharacters,
        }
    }
}

impl ProviderId {
    pub const AGY: &'static str = "agy";
    pub const OPENAI: &'static str = "openai";
    pub const ANTHROPIC: &'static str = "anthropic";
    pub const GEMINI: &'static str = "gemini";
    pub const CODEX_APP_SERVER: &'static str = "codex-app-server";
    pub const GROK_ACP: &'static str = "grok-acp";
    pub const CLAUDE_CODE: &'static str = "claude-code";
    pub const CODEBUDDY: &'static str = "codebuddy";
    pub const GROK_BOT: &'static str = "grok-bot";
    pub const GEMINI_APP: &'static str = "gemini-app";
    pub const PI: &'static str = "pi";
    pub const OMP: &'static str = "omp";

    /// Normalizes common human aliases and validates slug syntax.
    pub fn try_new(raw: impl AsRef<str>) -> Result<Self, ProviderIdError> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            return Err(ProviderIdError::Empty);
        }
        let normalized = Self::normalize_builtin_alias(trimmed);
        check_id_slug(&normalized)?;
        Ok(Self(Arc::from(normalized.as_str())))
    }

    #[must_use]
    pub fn normalize_builtin_alias(raw: &str) -> String {
        let lower = raw.trim().to_ascii_lowercase();
        match lower.as_str() {
            "antigravity" | "agy-acp" | "agy_acp" => Self::AGY.to_owned(),
            "openai-platform" | "openai_platform" => Self::OPENAI.to_owned(),
            "claude" | "claude-api" | "anthropic-platform" => Self::ANTHROPIC.to_owned(),
            "google" | "google-gemini" | "gemini-api" => Self::GEMINI.to_owned(),
            "codex" | "codex-acp" | "codex_app_server" => Self::CODEX_APP_SERVER.to_owned(),
            "grok" | "grok_acp" => Self::GROK_ACP.to_owned(),
            "claude_code" => Self::CLAUDE_CODE.to_owned(),
            "codebuddy-acp" | "codebuddy_acp" | "codebuddy-code" => Self::CODEBUDDY.to_owned(),
            "pi-agent" | "pi_agent" | "pi-rpc" | "pi_rpc" => Self::PI.to_owned(),
            "omp-agent" | "omp_agent" | "omp-rpc" | "omp_rpc" | "oh-my-pi" | "oh_my_pi" => {
                Self::OMP.to_owned()
            }
            _ => lower,
        }
    }

    /// Returns `true` when `raw` matches any built-in provider ID or canonical alias.
    #[must_use]
    pub fn is_builtin_id_or_alias(raw: &str) -> bool {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "agy"
                | "antigravity"
                | "agy-acp"
                | "agy_acp"
                | "openai"
                | "openai-platform"
                | "openai_platform"
                | "anthropic"
                | "claude-api"
                | "anthropic-platform"
                | "gemini"
                | "google"
                | "google-gemini"
                | "gemini-api"
                | "codex-app-server"
                | "codex-acp"
                | "codex_app_server"
                | "grok-acp"
                | "grok"
                | "grok_acp"
                | "claude-code"
                | "claude_code"
                | "codebuddy"
                | "codebuddy-acp"
                | "codebuddy_acp"
                | "codebuddy-code"
                | "grok-bot"
                | "gemini-app"
                | "pi"
                | "pi-agent"
                | "pi_agent"
                | "pi-rpc"
                | "pi_rpc"
                | "omp"
                | "omp-agent"
                | "omp_agent"
                | "omp-rpc"
                | "omp_rpc"
                | "oh-my-pi"
                | "oh_my_pi"
        )
    }

    #[must_use]
    pub fn agy() -> Self {
        Self(Arc::from(Self::AGY))
    }

    #[must_use]
    pub fn openai() -> Self {
        Self(Arc::from(Self::OPENAI))
    }

    #[must_use]
    pub fn anthropic() -> Self {
        Self(Arc::from(Self::ANTHROPIC))
    }

    #[must_use]
    pub fn gemini() -> Self {
        Self(Arc::from(Self::GEMINI))
    }

    #[must_use]
    pub fn codex_app_server() -> Self {
        Self(Arc::from(Self::CODEX_APP_SERVER))
    }

    #[must_use]
    pub fn grok_acp() -> Self {
        Self(Arc::from(Self::GROK_ACP))
    }

    #[must_use]
    pub fn claude_code() -> Self {
        Self(Arc::from(Self::CLAUDE_CODE))
    }

    #[must_use]
    pub fn codebuddy() -> Self {
        Self(Arc::from(Self::CODEBUDDY))
    }

    #[must_use]
    pub fn grok_bot() -> Self {
        Self(Arc::from(Self::GROK_BOT))
    }

    #[must_use]
    pub fn gemini_app() -> Self {
        Self(Arc::from(Self::GEMINI_APP))
    }

    #[must_use]
    pub fn pi() -> Self {
        Self(Arc::from(Self::PI))
    }

    #[must_use]
    pub fn omp() -> Self {
        Self(Arc::from(Self::OMP))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for ProviderId {
    fn default() -> Self {
        Self::agy()
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ProviderId {
    type Error = ProviderIdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<ProviderId> for String {
    fn from(value: ProviderId) -> Self {
        value.0.to_string()
    }
}

/// High-level execution camp of an upstream provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFamily {
    /// Camp A: Stateful JSON-RPC `stdio` subprocess session (`SessionPool` + `job.rs`).
    StatefulSession,
    /// Camp B: Stateless native Platform HTTP/SSE API.
    StatelessHttp,
}

impl ProviderFamily {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::StatefulSession => "stateful_session",
            Self::StatelessHttp => "stateless_http",
        }
    }
}

/// Native upstream wire protocol spoken by a provider driver.
///
/// Serialized names match [`Self::as_str`] (`openai_responses`, never serde's `open_ai_responses`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamWireProtocol {
    ClaudeTui,
    AcpSession,
    AppServerSession,
    GrokBotRpc,
    GeminiAppWeb,
    PiRpcSession,
    OmpRpcSession,
    #[serde(rename = "openai_responses", alias = "open_ai_responses")]
    OpenAiResponses,
    AnthropicMessages,
    GoogleGenerateContent,
}

impl UpstreamWireProtocol {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeTui => "claude_tui",
            Self::AcpSession => "acp_session",
            Self::AppServerSession => "app_server_session",
            Self::GrokBotRpc => "grok_bot_rpc",
            Self::GeminiAppWeb => "gemini_app_web",
            Self::PiRpcSession => "pi_rpc_session",
            Self::OmpRpcSession => "omp_rpc_session",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GoogleGenerateContent => "google_generate_content",
        }
    }
}

/// How client and virtualized tools are exposed to the upstream model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolWireMode {
    /// Mounted over Liftgate's loopback HTTP MCP server as `mcp_lg_*`.
    AcpLoopbackMcp,
    /// Passed natively in the HTTP API `tools` field without `mcp_lg_` prefix.
    NativeApiTools,
}

/// Tool call execution concurrency profile of the upstream provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDispatchStyle {
    /// Tool round-trips execute sequentially with high per-hop latency; encourage compound batching.
    SerialHighCost,
    /// Upstream model and wire protocol natively emit parallel tool calls in a single turn.
    NativeParallel,
}

/// Upstream prompt cache accounting and breakpoint mechanism.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptCacheSemantics {
    /// Automatic prefix caching (`cached_tokens`, `cachedContentTokenCount`, or stateful session KV).
    ImplicitPrefix,
    /// Explicit cache breakpoint annotations (`cache_control: {"type": "ephemeral"}` on Anthropic).
    ExplicitBreakpoints,
}

/// Closed set of statically dispatched upstream provider protocol drivers.
///
/// Serialized names match [`Self::as_str`] (`openai_responses`, never serde's `open_ai_responses`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDriverKind {
    #[default]
    AgyAcp,
    CodexAppServer,
    GrokAcp,
    /// The official CodeBuddy Code CLI (`codebuddy --acp`), serving a WorkBuddy / CodeBuddy plan.
    #[serde(rename = "codebuddy_acp")]
    CodeBuddyAcp,
    /// An interactive official Claude Code session with loopback MCP.
    ClaudeCode,
    GrokBot,
    GeminiApp,
    PiRpc,
    OmpRpc,
    #[serde(rename = "openai_responses", alias = "open_ai_responses")]
    OpenAiResponses,
    AnthropicMessages,
    GoogleGemini,
}

impl ProviderDriverKind {
    pub const ALL: [Self; 12] = [
        Self::AgyAcp,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
        Self::GoogleGemini,
        Self::CodexAppServer,
        Self::GrokAcp,
        Self::CodeBuddyAcp,
        Self::ClaudeCode,
        Self::GrokBot,
        Self::GeminiApp,
        Self::PiRpc,
        Self::OmpRpc,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgyAcp => "agy_acp",
            Self::CodexAppServer => "codex_app_server",
            Self::GrokAcp => "grok_acp",
            Self::ClaudeCode => "claude_code",
            Self::CodeBuddyAcp => "codebuddy_acp",
            Self::GrokBot => "grok_bot",
            Self::GeminiApp => "gemini_app",
            Self::PiRpc => "pi_rpc",
            Self::OmpRpc => "omp_rpc",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GoogleGemini => "google_gemini",
        }
    }

    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agy" | "agy_acp" | "agy-acp" | "antigravity" => Some(Self::AgyAcp),
            "codex" | "codex_app_server" | "codex-app-server" | "app-server" => {
                Some(Self::CodexAppServer)
            }
            "grok" | "grok_acp" | "grok-acp" => Some(Self::GrokAcp),
            "claude_code" | "claude-code" => Some(Self::ClaudeCode),
            "codebuddy" | "codebuddy_acp" | "codebuddy-acp" | "codebuddy-code" | "workbuddy" => {
                Some(Self::CodeBuddyAcp)
            }
            "grok-bot" | "grok_bot" | "grokbot" => Some(Self::GrokBot),
            "gemini-app" | "gemini_app" | "geminiapp" => Some(Self::GeminiApp),
            "pi" | "pi_rpc" | "pi-rpc" | "pi-agent" | "pi_agent" => Some(Self::PiRpc),
            "omp" | "omp_rpc" | "omp-rpc" | "omp-agent" | "omp_agent" | "oh-my-pi" | "oh_my_pi" => {
                Some(Self::OmpRpc)
            }
            "openai" | "openai_responses" | "openai-responses" => Some(Self::OpenAiResponses),
            "anthropic" | "anthropic_messages" | "anthropic-messages" | "claude" => {
                Some(Self::AnthropicMessages)
            }
            "gemini" | "google" | "google_gemini" | "google-gemini" => Some(Self::GoogleGemini),
            _ => None,
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AgyAcp => "Google Antigravity (agy acp)",
            Self::CodexAppServer => "OpenAI Codex App-Server (stdio)",
            Self::GrokAcp => "Grok ACP (stdio)",
            Self::ClaudeCode => "Claude Code (TUI)",
            Self::CodeBuddyAcp => "CodeBuddy Code ACP (stdio)",
            Self::GrokBot => "Grok Bot (Cursor RPC)",
            Self::GeminiApp => "Gemini App (gemini.google.com)",
            Self::PiRpc => "Pi Coding Agent (pi --mode rpc)",
            Self::OmpRpc => "Oh My Pi (omp --mode rpc)",
            Self::OpenAiResponses => "OpenAI Platform (/v1/responses)",
            Self::AnthropicMessages => "Anthropic Platform (/v1/messages)",
            Self::GoogleGemini => "Google Gemini API (streamGenerateContent)",
        }
    }

    #[must_use]
    pub const fn family(self) -> ProviderFamily {
        match self {
            Self::AgyAcp
            | Self::CodexAppServer
            | Self::GrokAcp
            | Self::ClaudeCode
            | Self::CodeBuddyAcp
            | Self::PiRpc
            | Self::OmpRpc
            | Self::GrokBot
            | Self::GeminiApp => ProviderFamily::StatefulSession,
            Self::OpenAiResponses | Self::AnthropicMessages | Self::GoogleGemini => {
                ProviderFamily::StatelessHttp
            }
        }
    }

    #[must_use]
    pub const fn wire_protocol(self) -> UpstreamWireProtocol {
        match self {
            Self::AgyAcp | Self::GrokAcp | Self::CodeBuddyAcp => UpstreamWireProtocol::AcpSession,
            Self::ClaudeCode => UpstreamWireProtocol::ClaudeTui,
            Self::CodexAppServer => UpstreamWireProtocol::AppServerSession,
            Self::GrokBot => UpstreamWireProtocol::GrokBotRpc,
            Self::GeminiApp => UpstreamWireProtocol::GeminiAppWeb,
            Self::PiRpc => UpstreamWireProtocol::PiRpcSession,
            Self::OmpRpc => UpstreamWireProtocol::OmpRpcSession,
            Self::OpenAiResponses => UpstreamWireProtocol::OpenAiResponses,
            Self::AnthropicMessages => UpstreamWireProtocol::AnthropicMessages,
            Self::GoogleGemini => UpstreamWireProtocol::GoogleGenerateContent,
        }
    }

    #[must_use]
    pub const fn default_endpoint(self) -> Option<&'static str> {
        match self {
            Self::AgyAcp
            | Self::CodexAppServer
            | Self::GrokAcp
            | Self::ClaudeCode
            | Self::CodeBuddyAcp
            | Self::OmpRpc
            | Self::PiRpc => None,
            Self::GrokBot => Some("https://api2.cursor.sh"),
            Self::GeminiApp => Some("https://gemini.google.com"),
            Self::OpenAiResponses => Some("https://api.openai.com/v1"),
            Self::AnthropicMessages => Some("https://api.anthropic.com"),
            Self::GoogleGemini => Some("https://generativelanguage.googleapis.com"),
        }
    }

    /// Whether an instance can use an address other than its vendor's.
    #[must_use]
    pub const fn takes_endpoint(self) -> bool {
        match self {
            Self::CodexAppServer
            | Self::GrokBot
            | Self::OpenAiResponses
            | Self::AnthropicMessages
            | Self::GoogleGemini => true,
            Self::AgyAcp
            | Self::GrokAcp
            | Self::ClaudeCode
            | Self::CodeBuddyAcp
            | Self::PiRpc
            | Self::OmpRpc
            | Self::GeminiApp => false,
        }
    }

    /// What a person calls the credential an instance of this driver keeps.
    #[must_use]
    pub const fn credential_name(self) -> &'static str {
        match self {
            Self::GrokBot => "Cursor sign-in",
            Self::GeminiApp => "browser connection",
            Self::ClaudeCode => "Claude Code sign-in",
            Self::AgyAcp
            | Self::CodexAppServer
            | Self::GrokAcp
            | Self::CodeBuddyAcp
            | Self::PiRpc
            | Self::OmpRpc
            | Self::OpenAiResponses
            | Self::AnthropicMessages
            | Self::GoogleGemini => "API key",
        }
    }

    /// Environment variable a built-in profile reads its API key from. Stdio agents (`agy`,
    /// `codex`, `grok`, `codebuddy`, `pi`) and Grok Bot default to their own sign-in instead.
    #[must_use]
    pub const fn default_api_key_env(self) -> Option<&'static str> {
        match self {
            Self::AgyAcp
            | Self::CodexAppServer
            | Self::GrokAcp
            | Self::ClaudeCode
            | Self::CodeBuddyAcp
            | Self::PiRpc
            | Self::OmpRpc
            | Self::GrokBot
            | Self::GeminiApp => None,
            Self::OpenAiResponses => Some("OPENAI_API_KEY"),
            Self::AnthropicMessages => Some("ANTHROPIC_API_KEY"),
            Self::GoogleGemini => Some("GEMINI_API_KEY"),
        }
    }

    /// Environment variables through which a configured API key is handed to a stdio child.
    #[must_use]
    pub const fn child_api_key_envs(self) -> &'static [&'static str] {
        match self {
            Self::CodexAppServer => &["OPENAI_API_KEY", "CODEX_API_KEY"],
            Self::GrokAcp => &["XAI_API_KEY"],
            Self::CodeBuddyAcp => &["CODEBUDDY_API_KEY"],
            Self::ClaudeCode
            | Self::AgyAcp
            | Self::GrokBot
            | Self::GeminiApp
            | Self::PiRpc
            | Self::OmpRpc
            | Self::OpenAiResponses
            | Self::AnthropicMessages
            | Self::GoogleGemini => &[],
        }
    }

    /// The credential variables the CLI reads from its environment. An instance that signs in in
    /// a directory of its own and has no key of its own runs without them, so a key exported in
    /// the gateway's shell never stands in for its sign-in.
    #[must_use]
    pub const fn credential_envs(self) -> &'static [&'static str] {
        match self {
            Self::PiRpc => PI_CREDENTIAL_ENVS,
            Self::OmpRpc => OMP_CREDENTIAL_ENVS,
            Self::CodeBuddyAcp => &["CODEBUDDY_API_KEY", "CODEBUDDY_AUTH_TOKEN"],
            other => other.child_api_key_envs(),
        }
    }

    #[must_use]
    pub const fn default_binary_name(self) -> Option<&'static str> {
        match self {
            Self::AgyAcp => Some("agy"),
            Self::CodexAppServer => Some("codex"),
            Self::GrokAcp => Some("grok"),
            Self::ClaudeCode => Some("claude"),
            Self::CodeBuddyAcp => Some("codebuddy"),
            Self::PiRpc => Some("pi"),
            Self::OmpRpc => Some("omp"),
            Self::GrokBot
            | Self::GeminiApp
            | Self::OpenAiResponses
            | Self::AnthropicMessages
            | Self::GoogleGemini => None,
        }
    }

    #[must_use]
    pub const fn default_primary_model(self) -> &'static str {
        match self {
            Self::AgyAcp => "gemini-4-carbon-high",
            Self::CodexAppServer => "gpt-6.2-astra",
            Self::GrokAcp => "grok-4.7",
            Self::CodeBuddyAcp => CODEBUDDY_DEFAULT_MODEL,
            Self::GrokBot => "grok-bot-auto",
            Self::GeminiApp => "gemini-app-carbon",
            Self::PiRpc => "gemini-4-carbon",
            Self::OmpRpc => "gemini-4-carbon",
            Self::OpenAiResponses => "gpt-6.2-astra",
            Self::ClaudeCode | Self::AnthropicMessages => "claude-opus-5-5",
            Self::GoogleGemini => "gemini-4-carbon",
        }
    }

    #[must_use]
    pub const fn default_fast_model(self) -> &'static str {
        match self {
            Self::AgyAcp => "gemini-4-hydrogen-low",
            Self::CodexAppServer => "gpt-6-luna",
            Self::GrokAcp => "grok-4.7-build-fast",
            Self::CodeBuddyAcp => CODEBUDDY_DEFAULT_MODEL,
            Self::GrokBot => "grok-bot-auto",
            Self::GeminiApp => "gemini-app-helium",
            Self::PiRpc => "gemini-3.5-flash-lite",
            Self::OmpRpc => "gemini-3.5-flash-lite",
            Self::OpenAiResponses => "gpt-6-luna",
            Self::ClaudeCode | Self::AnthropicMessages => "claude-haiku-5-5",
            Self::GoogleGemini => "gemini-3.5-flash-lite",
        }
    }

    #[must_use]
    pub const fn default_title_model(self) -> &'static str {
        self.default_fast_model()
    }

    #[must_use]
    pub const fn default_instance_id_prefix(self) -> &'static str {
        match self {
            Self::AgyAcp => ProviderId::AGY,
            Self::OpenAiResponses => ProviderId::OPENAI,
            Self::AnthropicMessages => ProviderId::ANTHROPIC,
            Self::GoogleGemini => ProviderId::GEMINI,
            Self::CodexAppServer => ProviderId::CODEX_APP_SERVER,
            Self::GrokAcp => ProviderId::GROK_ACP,
            Self::ClaudeCode => ProviderId::CLAUDE_CODE,
            Self::CodeBuddyAcp => ProviderId::CODEBUDDY,
            Self::GrokBot => ProviderId::GROK_BOT,
            Self::GeminiApp => ProviderId::GEMINI_APP,
            Self::PiRpc => ProviderId::PI,
            Self::OmpRpc => ProviderId::OMP,
        }
    }

    #[must_use]
    pub const fn uses_isolated_state_dir(self) -> bool {
        matches!(
            self,
            Self::AgyAcp
                | Self::CodexAppServer
                | Self::GrokAcp
                | Self::ClaudeCode
                | Self::CodeBuddyAcp
                | Self::PiRpc
                | Self::OmpRpc
        )
    }

    #[must_use]
    pub fn default_instance_display_name(self, id: &ProviderId) -> String {
        let base = self.default_instance_id_prefix();
        if id.as_str() == base {
            return self.display_name().to_owned();
        }
        if let Some(n) = id
            .as_str()
            .strip_prefix(base)
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|n| n.parse::<u32>().ok())
        {
            return format!("{} #{n}", self.display_name());
        }
        format!("{} ({})", self.display_name(), id.as_str())
    }
}

/// Declarative capability profile governing how Liftgate optimizes and forwards turns to a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub family: ProviderFamily,
    pub wire_protocol: UpstreamWireProtocol,
    pub tool_wire_mode: ToolWireMode,
    pub tool_dispatch: ToolDispatchStyle,
    pub cache_semantics: PromptCacheSemantics,
    /// Hard single-turn prompt text ceiling (`Some(180_224)` on `agy acp`, `None` on native HTTP APIs).
    pub single_turn_input_limit_bytes: Option<NonZeroUsize>,
    /// Single tool-output truncation watermark (`Some(9_600)` on `agy acp`, `None` on native HTTP APIs).
    pub tool_result_spill_limit_bytes: Option<NonZeroUsize>,
    /// Serialized tool-definition byte budget before engaging 3-tier virtualization.
    pub eager_tool_wire_budget_bytes: Option<NonZeroUsize>,
    /// Whether upstream natively accepts freeform Custom Tools (`exec`, `apply_patch`).
    pub supports_custom_freeform_tools: bool,
    /// Whether upstream natively provides server-side web search grounding.
    pub supports_native_web_search: bool,
    /// Whether upstream natively accepts inline multimodal image inputs without vision offload.
    pub supports_vision_inline: bool,
    /// Default uncompacted context window size in tokens when not overridden per model.
    pub default_context_window_tokens: u64,
}

impl ProviderCapabilities {
    #[must_use]
    pub const fn for_driver(driver: ProviderDriverKind) -> Self {
        match driver {
            ProviderDriverKind::AgyAcp => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::AcpSession,
                tool_wire_mode: ToolWireMode::AcpLoopbackMcp,
                tool_dispatch: ToolDispatchStyle::SerialHighCost,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: NonZeroUsize::new(MAX_ACP_PROMPT_TEXT_BYTES),
                tool_result_spill_limit_bytes: NonZeroUsize::new(AGY_ACP_TOOL_RESULT_SPILL_BYTES),
                eager_tool_wire_budget_bytes: NonZeroUsize::new(AGY_ACP_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 500_000,
            },
            ProviderDriverKind::CodexAppServer => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::AppServerSession,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: true,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 1_048_576,
            },
            ProviderDriverKind::GrokAcp => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::AcpSession,
                tool_wire_mode: ToolWireMode::AcpLoopbackMcp,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 500_000,
            },
            ProviderDriverKind::ClaudeCode | ProviderDriverKind::CodeBuddyAcp => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: driver.wire_protocol(),
                tool_wire_mode: ToolWireMode::AcpLoopbackMcp,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                // `codebuddy --acp` runs with its built-in tools (WebSearch / WebFetch included)
                // turned off: the caller harness owns the workspace and its web tools.
                supports_native_web_search: false,
                supports_vision_inline: true,
                default_context_window_tokens: 200_000,
            },
            ProviderDriverKind::GrokBot => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::GrokBotRpc,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 256_000,
            },
            ProviderDriverKind::GeminiApp => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::GeminiAppWeb,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: false,
                supports_vision_inline: false,
                default_context_window_tokens: 128_000,
            },
            ProviderDriverKind::PiRpc => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::PiRpcSession,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: false,
                supports_vision_inline: true,
                default_context_window_tokens: 200_000,
            },
            ProviderDriverKind::OmpRpc => Self {
                family: ProviderFamily::StatefulSession,
                wire_protocol: UpstreamWireProtocol::OmpRpcSession,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: false,
                supports_vision_inline: true,
                default_context_window_tokens: 200_000,
            },
            ProviderDriverKind::OpenAiResponses => Self {
                family: ProviderFamily::StatelessHttp,
                wire_protocol: UpstreamWireProtocol::OpenAiResponses,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: true,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 400_000,
            },
            ProviderDriverKind::AnthropicMessages => Self {
                family: ProviderFamily::StatelessHttp,
                wire_protocol: UpstreamWireProtocol::AnthropicMessages,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ExplicitBreakpoints,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 200_000,
            },
            ProviderDriverKind::GoogleGemini => Self {
                family: ProviderFamily::StatelessHttp,
                wire_protocol: UpstreamWireProtocol::GoogleGenerateContent,
                tool_wire_mode: ToolWireMode::NativeApiTools,
                tool_dispatch: ToolDispatchStyle::NativeParallel,
                cache_semantics: PromptCacheSemantics::ImplicitPrefix,
                single_turn_input_limit_bytes: None,
                tool_result_spill_limit_bytes: None,
                eager_tool_wire_budget_bytes: NonZeroUsize::new(NATIVE_API_EAGER_TOOL_BUDGET_BYTES),
                supports_custom_freeform_tools: false,
                supports_native_web_search: true,
                supports_vision_inline: true,
                default_context_window_tokens: 1_048_576,
            },
        }
    }

    /// Returns `true` when the ingress wire protocol matches the upstream native protocol.
    #[must_use]
    pub const fn is_isomorphic_ingress(&self, ingress: TaskProtocol) -> bool {
        matches!(
            (ingress, self.wire_protocol),
            (
                TaskProtocol::OpenaiResponses,
                UpstreamWireProtocol::OpenAiResponses
            ) | (
                TaskProtocol::AnthropicMessages,
                UpstreamWireProtocol::AnthropicMessages
            )
        )
    }

    /// Effective tool-result spill byte threshold after applying `policy`.
    ///
    /// A per-result limit applies automatically on agy ACP and optionally on
    /// stateless HTTP. Other stateful sessions budget the entire batch of
    /// history and replies separately when they have a local history reader.
    #[must_use]
    pub const fn effective_spill_limit(&self, policy: &OptimizationPolicy) -> Option<NonZeroUsize> {
        match policy.spill_truncation {
            Some(false) => None,
            Some(true) => match self.tool_result_spill_limit_bytes {
                Some(limit) => Some(limit),
                None => match self.family {
                    ProviderFamily::StatelessHttp => {
                        NonZeroUsize::new(NATIVE_API_TOOL_RESULT_SPILL_BYTES)
                    }
                    ProviderFamily::StatefulSession => None,
                },
            },
            None => {
                if matches!(policy.mode(), OptimizationMode::Passthrough) {
                    None
                } else {
                    self.tool_result_spill_limit_bytes
                }
            }
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < ProviderDriverKind::ALL.len() {
        let caps = ProviderCapabilities::for_driver(ProviderDriverKind::ALL[i]);
        if matches!(caps.family, ProviderFamily::StatelessHttp) {
            assert!(
                caps.tool_result_spill_limit_bytes.is_none(),
                "stateless HTTP APIs must never enable tool-result spill truncation by default"
            );
        }
        assert!(
            caps.tool_result_spill_limit_bytes.is_some()
                == caps.single_turn_input_limit_bytes.is_some(),
            "automatic tool-result spill truncation applies only to providers with a per-turn byte limit"
        );
        i += 1;
    }
};

/// High-level optimization preset for Harness context & tool transformations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimizationMode {
    /// Full provider-aware optimization (prompt distillation + adaptive tool virtualization + Code Mode self-heal).
    #[default]
    Optimized,
    /// Pure observe-only passthrough: zero prompt distillation and zero tool virtualization while capturing full telemetry.
    Passthrough,
    /// Granular custom combination of individual optimization stages.
    Custom,
}

impl OptimizationMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optimized => "optimized",
            Self::Passthrough => "passthrough",
            Self::Custom => "custom",
        }
    }

    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "optimized" | "opt" | "full" | "default" => Some(Self::Optimized),
            "passthrough" | "observe" | "observe-only" | "observe_only" | "raw" | "off" => {
                Some(Self::Passthrough)
            }
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

const fn default_true() -> bool {
    true
}

/// Fine-grained optimization switches governing prompt distillation, tool virtualization, and Code Mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawOptimizationPolicy")]
pub struct OptimizationPolicy {
    pub prompt_distillation: bool,
    pub tool_virtualization: bool,
    pub code_mode_enhancements: bool,
    pub strip_billing_noise: bool,
    /// `None` selects the driver default, including large history bursts on
    /// tool-enabled stateful sessions. Passthrough opts out by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spill_truncation: Option<bool>,
    /// Forward only the most recent images (and other media) of a conversation; older ones are
    /// replaced by a short text note in the outbound copy.
    pub media_retention: bool,
}

/// Wire form of [`OptimizationPolicy`]: every switch is optional so older files and clients load.
#[derive(Deserialize)]
struct RawOptimizationPolicy {
    #[serde(default = "default_true")]
    prompt_distillation: bool,
    #[serde(default = "default_true")]
    tool_virtualization: bool,
    #[serde(default = "default_true")]
    code_mode_enhancements: bool,
    #[serde(default = "default_true")]
    strip_billing_noise: bool,
    #[serde(default)]
    spill_truncation: Option<bool>,
    #[serde(default)]
    media_retention: Option<bool>,
}

impl From<RawOptimizationPolicy> for OptimizationPolicy {
    fn from(raw: RawOptimizationPolicy) -> Self {
        let RawOptimizationPolicy {
            prompt_distillation,
            tool_virtualization,
            code_mode_enhancements,
            strip_billing_noise,
            spill_truncation,
            media_retention,
        } = raw;
        // A policy saved before `media_retention` existed keeps its mode: a passthrough policy
        // stays passthrough, every other one gets the new default (on).
        let legacy_passthrough = !prompt_distillation
            && !tool_virtualization
            && !code_mode_enhancements
            && !strip_billing_noise;
        Self {
            prompt_distillation,
            tool_virtualization,
            code_mode_enhancements,
            strip_billing_noise,
            spill_truncation,
            media_retention: media_retention.unwrap_or(!legacy_passthrough),
        }
    }
}

impl Default for OptimizationPolicy {
    fn default() -> Self {
        Self::optimized()
    }
}

impl OptimizationPolicy {
    #[must_use]
    pub const fn optimized() -> Self {
        Self {
            prompt_distillation: true,
            tool_virtualization: true,
            code_mode_enhancements: true,
            strip_billing_noise: true,
            spill_truncation: None,
            media_retention: true,
        }
    }

    #[must_use]
    pub const fn passthrough() -> Self {
        Self {
            prompt_distillation: false,
            tool_virtualization: false,
            code_mode_enhancements: false,
            strip_billing_noise: false,
            spill_truncation: Some(false),
            media_retention: false,
        }
    }

    #[must_use]
    pub fn from_mode(mode: OptimizationMode) -> Self {
        match mode {
            OptimizationMode::Optimized | OptimizationMode::Custom => Self::optimized(),
            OptimizationMode::Passthrough => Self::passthrough(),
        }
    }

    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match OptimizationMode::from_slug(raw)? {
            OptimizationMode::Optimized => Some(Self::optimized()),
            OptimizationMode::Passthrough => Some(Self::passthrough()),
            OptimizationMode::Custom => None,
        }
    }

    #[must_use]
    pub const fn mode(&self) -> OptimizationMode {
        if self.prompt_distillation
            && self.tool_virtualization
            && self.code_mode_enhancements
            && self.strip_billing_noise
            && self.spill_truncation.is_none()
            && self.media_retention
        {
            OptimizationMode::Optimized
        } else if !self.prompt_distillation
            && !self.tool_virtualization
            && !self.code_mode_enhancements
            && !self.strip_billing_noise
            && matches!(self.spill_truncation, Some(false) | None)
            && !self.media_retention
        {
            OptimizationMode::Passthrough
        } else {
            OptimizationMode::Custom
        }
    }
}

/// Credential binding policy for a provider profile (never embeds plaintext keys in `providers.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApiKeySource {
    /// Uses CLI session auth (e.g. `agy login` or `codex login`) or unauthenticated local endpoint.
    #[default]
    None,
    /// Reads API key at request time from the named environment variable.
    Env { var: String },
    /// Reads API key from Liftgate's mode-0600 `credentials.json` vault keyed by `ProviderId`.
    Stored,
}

impl ApiKeySource {
    #[must_use]
    pub fn summary_label(&self) -> String {
        match self {
            Self::None => "cli/none".to_owned(),
            Self::Env { var } => format!("env:{var}"),
            Self::Stored => "stored:vault".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests;

mod model_catalog;
pub use model_catalog::*;

mod profiles;
pub use profiles::*;

mod context_limits;
pub use context_limits::*;

mod routing;
pub use routing::*;
