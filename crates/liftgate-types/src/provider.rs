//! Provider identity, capability matrix, optimization policy, and multi-provider configuration models.
//!
//! This module contains zero async runtime, HTTP, or filesystem dependencies. It models both:
//! - **Camp A (`ProviderFamily::StatefulSession`)**: Stateful JSON-RPC `stdio` session protocols
//!   such as `agy acp`, `codex app-server`, and `grok acp`.
//! - **Camp B (`ProviderFamily::StatelessHttp`)**: Official stateless Platform HTTP/SSE APIs
//!   such as OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), and
//!   Google Gemini (`streamGenerateContent`), as well as compatible custom endpoints.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::{ModelId, ProxyUrl};
use crate::session_key::{
    DSH_PTC_RUNTIME_GUIDANCE, MAX_ACP_PROMPT_TEXT_BYTES, McpOrchestratorContract,
};
use crate::telemetry::TaskProtocol;

/// Maximum length in ASCII bytes of a validated [`ProviderId`].
pub const MAX_PROVIDER_ID_BYTES: usize = 64;

/// Default single tool-result spill threshold (`9.6 KB`) calibrated for `agy acp` `~10 KiB` truncation wall.
pub const AGY_ACP_TOOL_RESULT_SPILL_BYTES: usize = 9_600;

/// Default eager wire tool budget (`34 KiB`) calibrated for `agy acp 1.5.18`.
pub const AGY_ACP_EAGER_TOOL_BUDGET_BYTES: usize = 34 * 1024;

/// Default eager wire tool budget (`96 KiB`) for native Platform HTTP APIs before engaging
/// unprefixed 3-tier tool virtualization on massive MCP plugin sessions.
pub const NATIVE_API_EAGER_TOOL_BUDGET_BYTES: usize = 96 * 1024;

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

impl ProviderId {
    pub const AGY: &'static str = "agy";
    pub const OPENAI: &'static str = "openai";
    pub const ANTHROPIC: &'static str = "anthropic";
    pub const GEMINI: &'static str = "gemini";
    pub const CODEX_APP_SERVER: &'static str = "codex-app-server";
    pub const GROK_ACP: &'static str = "grok-acp";

    /// Normalizes common human aliases and validates slug syntax.
    pub fn try_new(raw: impl AsRef<str>) -> Result<Self, ProviderIdError> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            return Err(ProviderIdError::Empty);
        }
        let normalized = Self::normalize_builtin_alias(trimmed);
        if normalized.len() > MAX_PROVIDER_ID_BYTES {
            return Err(ProviderIdError::TooLong);
        }
        let mut bytes = normalized.bytes();
        let Some(first) = bytes.next() else {
            return Err(ProviderIdError::Empty);
        };
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return Err(ProviderIdError::InvalidCharacters);
        }
        if !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
            return Err(ProviderIdError::InvalidCharacters);
        }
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
    AcpSession,
    AppServerSession,
    #[serde(rename = "openai_responses", alias = "open_ai_responses")]
    OpenAiResponses,
    AnthropicMessages,
    GoogleGenerateContent,
}

impl UpstreamWireProtocol {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AcpSession => "acp_session",
            Self::AppServerSession => "app_server_session",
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
    #[serde(rename = "openai_responses", alias = "open_ai_responses")]
    OpenAiResponses,
    AnthropicMessages,
    GoogleGemini,
}

impl ProviderDriverKind {
    pub const ALL: [Self; 6] = [
        Self::AgyAcp,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
        Self::GoogleGemini,
        Self::CodexAppServer,
        Self::GrokAcp,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgyAcp => "agy_acp",
            Self::CodexAppServer => "codex_app_server",
            Self::GrokAcp => "grok_acp",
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
            Self::OpenAiResponses => "OpenAI Platform (/v1/responses)",
            Self::AnthropicMessages => "Anthropic Platform (/v1/messages)",
            Self::GoogleGemini => "Google Gemini API (streamGenerateContent)",
        }
    }

    #[must_use]
    pub const fn family(self) -> ProviderFamily {
        match self {
            Self::AgyAcp | Self::CodexAppServer | Self::GrokAcp => ProviderFamily::StatefulSession,
            Self::OpenAiResponses | Self::AnthropicMessages | Self::GoogleGemini => {
                ProviderFamily::StatelessHttp
            }
        }
    }

    #[must_use]
    pub const fn wire_protocol(self) -> UpstreamWireProtocol {
        match self {
            Self::AgyAcp | Self::GrokAcp => UpstreamWireProtocol::AcpSession,
            Self::CodexAppServer => UpstreamWireProtocol::AppServerSession,
            Self::OpenAiResponses => UpstreamWireProtocol::OpenAiResponses,
            Self::AnthropicMessages => UpstreamWireProtocol::AnthropicMessages,
            Self::GoogleGemini => UpstreamWireProtocol::GoogleGenerateContent,
        }
    }

    #[must_use]
    pub const fn default_endpoint(self) -> Option<&'static str> {
        match self {
            Self::AgyAcp | Self::CodexAppServer | Self::GrokAcp => None,
            Self::OpenAiResponses => Some("https://api.openai.com/v1"),
            Self::AnthropicMessages => Some("https://api.anthropic.com"),
            Self::GoogleGemini => Some("https://generativelanguage.googleapis.com"),
        }
    }

    /// Environment variable a built-in profile reads its API key from. Stdio agents (`agy`,
    /// `codex`, `grok`) default to their CLI's own login instead.
    #[must_use]
    pub const fn default_api_key_env(self) -> Option<&'static str> {
        match self {
            Self::AgyAcp | Self::CodexAppServer | Self::GrokAcp => None,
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
            Self::AgyAcp | Self::OpenAiResponses | Self::AnthropicMessages | Self::GoogleGemini => {
                &[]
            }
        }
    }

    #[must_use]
    pub const fn default_binary_name(self) -> Option<&'static str> {
        match self {
            Self::AgyAcp => Some("agy"),
            Self::CodexAppServer => Some("codex"),
            Self::GrokAcp => Some("grok"),
            Self::OpenAiResponses | Self::AnthropicMessages | Self::GoogleGemini => None,
        }
    }

    #[must_use]
    pub const fn default_primary_model(self) -> &'static str {
        match self {
            Self::AgyAcp => "gemini-4-carbon-high",
            Self::CodexAppServer => "gpt-6.2-astra",
            Self::GrokAcp => "grok-4.7",
            Self::OpenAiResponses => "gpt-6.2-astra",
            Self::AnthropicMessages => "claude-opus-5-5",
            Self::GoogleGemini => "gemini-4-carbon",
        }
    }

    #[must_use]
    pub const fn default_fast_model(self) -> &'static str {
        match self {
            Self::AgyAcp => "gemini-4-hydrogen-low",
            Self::CodexAppServer => "gpt-6-luna",
            Self::GrokAcp => "grok-4.7-build-fast",
            Self::OpenAiResponses => "gpt-6-luna",
            Self::AnthropicMessages => "claude-haiku-5-5",
            Self::GoogleGemini => "gemini-3.5-flash-lite",
        }
    }

    #[must_use]
    pub const fn default_title_model(self) -> &'static str {
        self.default_fast_model()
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
    #[must_use]
    pub const fn effective_spill_limit(&self, policy: &OptimizationPolicy) -> Option<NonZeroUsize> {
        match policy.spill_truncation {
            Some(false) => None,
            Some(true) => match self.tool_result_spill_limit_bytes {
                Some(limit) => Some(limit),
                None => NonZeroUsize::new(AGY_ACP_TOOL_RESULT_SPILL_BYTES),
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
    /// `None` = follow `ProviderCapabilities` (`Some` on `agy acp`, `None` on native Platform APIs).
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

/// Model descriptor carried by a provider profile with authentic context window limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelEntry {
    pub id: String,
    pub display_name: String,
    pub context_window_tokens: u64,
    pub auto_compact_token_limit: u64,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u64,
    #[serde(default = "default_true")]
    pub supports_reasoning: bool,
    #[serde(default = "default_true")]
    pub supports_vision: bool,
    /// Context window advertised to launched harnesses (`lg cx` / `cc` / `oc` / `omp` / `cd`);
    /// `None` derives it from the public window (see [`harness_context_limits`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_context_window_tokens: Option<u64>,
    /// Harness auto-compact threshold; `None` derives it from the harness window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_auto_compact_token_limit: Option<u64>,
}

impl ProviderModelEntry {
    /// `(context_window, auto_compact_token_limit)` advertised to launched harnesses.
    #[must_use]
    pub fn harness_limits(&self) -> (u64, u64) {
        harness_context_limits(
            self.context_window_tokens,
            self.auto_compact_token_limit,
            self.harness_context_window_tokens,
            self.harness_auto_compact_token_limit,
        )
    }
}

/// Public windows at or above this size are capped for harnesses by default.
pub const HARNESS_LONG_CONTEXT_THRESHOLD: u64 = 1_000_000;
/// Default harness window for long-context (1M+) models, leaving room for auto-compact.
pub const HARNESS_LONG_CONTEXT_WINDOW: u64 = 500_000;
/// Default harness auto-compact threshold for long-context (1M+) models.
pub const HARNESS_LONG_CONTEXT_COMPACT_LIMIT: u64 = 425_000;

/// Derives the harness-facing `(window, auto_compact)` from a model's public limits and
/// optional user overrides. Without overrides, 1M+ windows default to 500K / 425K so harness
/// auto-compact triggers long before the provider's hard limit; smaller windows pass through.
/// Overrides never exceed the public window, and the compact limit never exceeds the window.
#[must_use]
pub fn harness_context_limits(
    public_window: u64,
    public_compact: u64,
    window_override: Option<u64>,
    compact_override: Option<u64>,
) -> (u64, u64) {
    let window_override = window_override.filter(|w| *w > 0);
    let long_context = public_window >= HARNESS_LONG_CONTEXT_THRESHOLD;
    let window = match window_override {
        Some(w) if public_window > 0 => w.min(public_window),
        Some(w) => w,
        None if long_context => HARNESS_LONG_CONTEXT_WINDOW,
        None => public_window,
    };
    let default_compact = if window_override.is_some() {
        window.saturating_mul(85) / 100
    } else if long_context {
        HARNESS_LONG_CONTEXT_COMPACT_LIMIT
    } else if public_compact > 0 {
        public_compact
    } else {
        window.saturating_mul(85) / 100
    };
    let compact = compact_override
        .filter(|c| *c > 0)
        .unwrap_or(default_compact)
        .min(window);
    (window, compact)
}

const fn default_max_output_tokens() -> u64 {
    32_768
}

/// Returns the built-in curated model catalog for `driver`.
#[must_use]
pub fn builtin_models_for_driver(driver: ProviderDriverKind) -> Vec<ProviderModelEntry> {
    match driver {
        ProviderDriverKind::AgyAcp => vec![
            ProviderModelEntry {
                id: "gemini-4-carbon-high".to_owned(),
                display_name: "Gemini 4 Carbon (High)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-neon-high".to_owned(),
                display_name: "Gemini 4 Neon (High)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-hydrogen-low".to_owned(),
                display_name: "Gemini 4 Hydrogen (Low)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-opus-5-5-high".to_owned(),
                display_name: "Claude Opus 5.5 (High)".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-sonnet-5-5-high".to_owned(),
                display_name: "Claude Sonnet 5.5 (High)".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::OpenAiResponses => vec![
            ProviderModelEntry {
                id: "gpt-6.2-astra".to_owned(),
                display_name: "GPT-6.2 Astra".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6.2-sol".to_owned(),
                display_name: "GPT-6.2 Sol".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6.1-terra".to_owned(),
                display_name: "GPT-6.1 Terra".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6-luna".to_owned(),
                display_name: "GPT-6 Luna".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.5".to_owned(),
                display_name: "GPT-5.5".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.4".to_owned(),
                display_name: "GPT-5.4".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.4-mini".to_owned(),
                display_name: "GPT-5.4 Mini".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.3-codex".to_owned(),
                display_name: "GPT-5.3 Codex".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5-mini".to_owned(),
                display_name: "GPT-5 Mini".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "o4-mini".to_owned(),
                display_name: "o4-mini".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 100_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::AnthropicMessages => vec![
            ProviderModelEntry {
                id: "claude-opus-5-5".to_owned(),
                display_name: "Claude Opus 5.5".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-sonnet-5-5".to_owned(),
                display_name: "Claude Sonnet 5.5".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-haiku-5-5".to_owned(),
                display_name: "Claude Haiku 5.5".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-fable-5-2".to_owned(),
                display_name: "Claude Fable 5.2".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-opus-4-6".to_owned(),
                display_name: "Claude Opus 4.6".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-sonnet-4-6".to_owned(),
                display_name: "Claude Sonnet 4.6".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "claude-haiku-4-5".to_owned(),
                display_name: "Claude Haiku 4.5".to_owned(),
                context_window_tokens: 200_000,
                auto_compact_token_limit: 170_000,
                max_output_tokens: 64_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::GoogleGemini => vec![
            ProviderModelEntry {
                id: "gemini-4-carbon".to_owned(),
                display_name: "Gemini 4 Carbon".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-argon".to_owned(),
                display_name: "Gemini 4 Argon".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-neon".to_owned(),
                display_name: "Gemini 4 Neon".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-4-hydrogen".to_owned(),
                display_name: "Gemini 4 Hydrogen".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3.8-flash".to_owned(),
                display_name: "Gemini 3.8 Flash".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3.5-flash-lite".to_owned(),
                display_name: "Gemini 3.5 Flash-Lite".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3.1-pro-preview".to_owned(),
                display_name: "Gemini 3.1 Pro Preview".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-3-flash-preview".to_owned(),
                display_name: "Gemini 3 Flash Preview".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-2.5-pro".to_owned(),
                display_name: "Gemini 2.5 Pro".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-2.5-flash".to_owned(),
                display_name: "Gemini 2.5 Flash".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gemini-2.5-flash-lite".to_owned(),
                display_name: "Gemini 2.5 Flash-Lite".to_owned(),
                context_window_tokens: 1_048_576,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::CodexAppServer => vec![
            ProviderModelEntry {
                id: "gpt-6.2-astra".to_owned(),
                display_name: "GPT-6.2 Astra (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6.2-sol".to_owned(),
                display_name: "GPT-6.2 Sol (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-6-luna".to_owned(),
                display_name: "GPT-6 Luna (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.3-codex".to_owned(),
                display_name: "GPT-5.3 Codex (App-Server)".to_owned(),
                context_window_tokens: 400_000,
                auto_compact_token_limit: 272_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "gpt-5.4".to_owned(),
                display_name: "GPT-5.4 (App-Server)".to_owned(),
                context_window_tokens: 1_050_000,
                auto_compact_token_limit: 890_000,
                max_output_tokens: 128_000,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
        ProviderDriverKind::GrokAcp => vec![
            ProviderModelEntry {
                id: "grok-4.7".to_owned(),
                display_name: "Grok 4.7 (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.7-build-fast".to_owned(),
                display_name: "Grok 4.7 Fast (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.6".to_owned(),
                display_name: "Grok 4.6 (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.5".to_owned(),
                display_name: "Grok 4.5 (ACP)".to_owned(),
                context_window_tokens: 500_000,
                auto_compact_token_limit: 425_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
            ProviderModelEntry {
                id: "grok-4.3".to_owned(),
                display_name: "Grok 4.3 (ACP)".to_owned(),
                context_window_tokens: 1_000_000,
                auto_compact_token_limit: 850_000,
                max_output_tokens: 65_536,
                supports_reasoning: true,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            },
        ],
    }
}

/// Persisted configuration for a single upstream provider instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfileConfig {
    pub id: ProviderId,
    pub driver: ProviderDriverKind,
    #[serde(default)]
    pub display_name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_args: Vec<String>,
    #[serde(default)]
    pub auth: ApiKeySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxyUrl>,
    #[serde(default)]
    pub force_direct_proxy: bool,
    pub default_model: ModelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_model: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<OptimizationPolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_models: Vec<ProviderModelEntry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ProviderProfileConfig {
    /// Constructs the default profile for a built-in driver and provider ID.
    #[must_use]
    pub fn builtin(id: ProviderId, driver: ProviderDriverKind) -> Self {
        let default_model = ModelId::try_new(driver.default_primary_model())
            .unwrap_or_else(|_| ModelId::fallback_primary());
        let fast_model = ModelId::try_new(driver.default_fast_model()).ok();
        let title_model = ModelId::try_new(driver.default_title_model()).ok();
        let auth = match driver.default_api_key_env() {
            Some(var) => ApiKeySource::Env {
                var: var.to_owned(),
            },
            None => ApiKeySource::None,
        };
        Self {
            id,
            driver,
            display_name: driver.display_name().to_owned(),
            enabled: true,
            endpoint: driver.default_endpoint().map(str::to_owned),
            command: None,
            command_args: Vec::new(),
            auth,
            proxy: None,
            force_direct_proxy: false,
            default_model,
            fast_model,
            title_model,
            optimization: None,
            custom_models: Vec::new(),
            extra: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn capabilities(&self) -> ProviderCapabilities {
        let mut caps = ProviderCapabilities::for_driver(self.driver);
        if let Some(ep) = self.effective_endpoint() {
            let trimmed = ep.trim().trim_end_matches('/');
            match self.driver {
                ProviderDriverKind::OpenAiResponses => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::OPENAI && is_loopback_endpoint(trimmed);
                    if !is_official_openai_endpoint(trimmed) && !builtin_loopback_mock {
                        // Custom `/v1/responses` Base URLs rarely support server-side state,
                        // proprietary freeform `type: "custom"` tools, or hosted `web_search_preview`;
                        // default to pure stateless JSON `function` tools unless explicitly enabled.
                        caps.supports_custom_freeform_tools = false;
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::AnthropicMessages => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::ANTHROPIC && is_loopback_endpoint(trimmed);
                    if !is_official_anthropic_endpoint(trimmed) && !builtin_loopback_mock {
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::GoogleGemini => {
                    let builtin_loopback_mock =
                        self.id.as_str() == ProviderId::GEMINI && is_loopback_endpoint(trimmed);
                    if !is_official_google_gemini_endpoint(trimmed) && !builtin_loopback_mock {
                        caps.supports_native_web_search = false;
                    }
                }
                ProviderDriverKind::AgyAcp
                | ProviderDriverKind::CodexAppServer
                | ProviderDriverKind::GrokAcp => {}
            }
        }
        if let Some(v) = self
            .extra
            .get("supports_custom_freeform_tools")
            .and_then(serde_json::Value::as_bool)
        {
            caps.supports_custom_freeform_tools = v;
        }
        if let Some(v) = self
            .extra
            .get("supports_native_web_search")
            .and_then(serde_json::Value::as_bool)
        {
            caps.supports_native_web_search = v;
        }
        caps
    }

    /// Returns the merged model catalog (custom entries override built-in entries of the same ID).
    #[must_use]
    pub fn effective_models(&self) -> Vec<ProviderModelEntry> {
        let mut out = self.custom_models.clone();
        for builtin in builtin_models_for_driver(self.driver) {
            if !out.iter().any(|m| m.id.eq_ignore_ascii_case(&builtin.id)) {
                out.push(builtin);
            }
        }
        if let Some(pos) = out
            .iter()
            .position(|m| m.id.eq_ignore_ascii_case(self.default_model.as_str()))
        {
            if pos > 0 {
                let default_entry = out.remove(pos);
                out.insert(0, default_entry);
            }
        } else {
            let (win, compact) =
                context_limits_for_driver(self.default_model.as_str(), self.driver);
            out.insert(
                0,
                ProviderModelEntry {
                    id: self.default_model.as_str().to_owned(),
                    display_name: self.default_model.as_str().to_owned(),
                    context_window_tokens: win,
                    auto_compact_token_limit: compact,
                    max_output_tokens: 65_536,
                    supports_reasoning: true,
                    supports_vision: true,
                    harness_context_window_tokens: None,
                    harness_auto_compact_token_limit: None,
                },
            );
        }
        out
    }

    /// Merges a live model list with the profile: custom entries, then the default model, then
    /// discovered models (curated metadata wins for known ids; unknown ids get driver limits).
    /// Curated entries the endpoint does not list are dropped. Without a discovered list this is
    /// [`Self::effective_models`].
    #[must_use]
    pub fn merged_models(
        &self,
        discovered: Option<&[ProviderModelEntry]>,
    ) -> Vec<ProviderModelEntry> {
        let Some(live) = discovered.filter(|d| !d.is_empty()) else {
            return self.effective_models();
        };
        let curated = builtin_models_for_driver(self.driver);
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let mut out: Vec<ProviderModelEntry> = self.custom_models.clone();
        let push = |entry: ProviderModelEntry, out: &mut Vec<ProviderModelEntry>| {
            if !out.iter().any(|m| same(&m.id, &entry.id)) {
                out.push(entry);
            }
        };
        let default_id = self.default_model.as_str();
        if let Some(entry) = live.iter().find(|m| same(&m.id, default_id)) {
            let meta = curated.iter().find(|c| same(&c.id, default_id)).cloned();
            push(meta.unwrap_or_else(|| entry.clone()), &mut out);
        } else if !out.iter().any(|m| same(&m.id, default_id)) {
            let (win, compact) = context_limits_for_driver(default_id, self.driver);
            out.insert(
                0,
                ProviderModelEntry {
                    id: default_id.to_owned(),
                    display_name: default_id.to_owned(),
                    context_window_tokens: win,
                    auto_compact_token_limit: compact,
                    max_output_tokens: default_max_output_tokens(),
                    supports_reasoning: true,
                    supports_vision: true,
                    harness_context_window_tokens: None,
                    harness_auto_compact_token_limit: None,
                },
            );
        }
        for known in &curated {
            if live.iter().any(|m| same(&m.id, &known.id)) {
                push(known.clone(), &mut out);
            }
        }
        let mut rest: Vec<&ProviderModelEntry> = live.iter().collect();
        rest.sort_by(|a, b| a.id.cmp(&b.id));
        for entry in rest {
            push(entry.clone(), &mut out);
        }
        if let Some(pos) = out.iter().position(|m| same(&m.id, default_id))
            && pos > 0
        {
            let entry = out.remove(pos);
            out.insert(0, entry);
        }
        out
    }

    #[must_use]
    pub fn effective_endpoint(&self) -> Option<&str> {
        self.endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.driver.default_endpoint())
    }
}

/// Returns built-in provider profiles shipped out-of-the-box.
#[must_use]
pub fn builtin_provider_profiles() -> Vec<ProviderProfileConfig> {
    vec![
        ProviderProfileConfig::builtin(ProviderId::agy(), ProviderDriverKind::AgyAcp),
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses),
        ProviderProfileConfig::builtin(
            ProviderId::anthropic(),
            ProviderDriverKind::AnthropicMessages,
        ),
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini),
        ProviderProfileConfig::builtin(
            ProviderId::codex_app_server(),
            ProviderDriverKind::CodexAppServer,
        ),
        ProviderProfileConfig::builtin(ProviderId::grok_acp(), ProviderDriverKind::GrokAcp),
    ]
}

/// Top-level multi-provider configuration persisted in `~/.liftgate/providers.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRegistryConfig {
    #[serde(default)]
    pub active_provider: ProviderId,
    #[serde(default)]
    pub optimization: OptimizationPolicy,
    #[serde(default)]
    pub providers: Vec<ProviderProfileConfig>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for ProviderRegistryConfig {
    fn default() -> Self {
        Self {
            active_provider: ProviderId::agy(),
            optimization: OptimizationPolicy::optimized(),
            providers: builtin_provider_profiles(),
            extra: BTreeMap::new(),
        }
    }
}

impl ProviderRegistryConfig {
    /// Ensures all built-in providers are present while preserving user customizations and order.
    pub fn normalized(mut self) -> Self {
        for builtin in builtin_provider_profiles() {
            if !self.providers.iter().any(|p| p.id == builtin.id) {
                self.providers.push(builtin);
            }
        }
        for profile in &mut self.providers {
            // Before 0.3.1 the built-in `grok-acp` profile required `XAI_API_KEY`, which hid the
            // `grok` CLI's own login. The child still inherits an exported `XAI_API_KEY`, so
            // switching that exact old default to CLI login changes nothing but readiness.
            if profile.driver == ProviderDriverKind::GrokAcp
                && matches!(&profile.auth, ApiKeySource::Env { var } if var == "XAI_API_KEY")
            {
                profile.auth = ApiKeySource::None;
            }
            if profile.driver == ProviderDriverKind::GrokAcp {
                let replace_fast = profile.fast_model.as_ref().is_some_and(|m| {
                    m.as_str().starts_with("grok-4-1-fast") || m.as_str() == "grok-3-mini"
                });
                if replace_fast && let Ok(fast) = ModelId::try_new("grok-4.7-build-fast") {
                    profile.fast_model = Some(fast);
                }
                let replace_title = profile.title_model.as_ref().is_some_and(|m| {
                    m.as_str().starts_with("grok-4-1-fast") || m.as_str() == "grok-3-mini"
                });
                if replace_title && let Ok(tm) = ModelId::try_new("grok-4.7-build-fast") {
                    profile.title_model = Some(tm);
                }
            }
        }
        if !self.providers.iter().any(|p| p.id == self.active_provider) {
            self.active_provider = ProviderId::agy();
        }
        self
    }

    #[must_use]
    pub fn get(&self, id: &ProviderId) -> Option<&ProviderProfileConfig> {
        self.providers.iter().find(|p| &p.id == id)
    }

    pub fn get_mut(&mut self, id: &ProviderId) -> Option<&mut ProviderProfileConfig> {
        self.providers.iter_mut().find(|p| &p.id == id)
    }

    #[must_use]
    pub fn active(&self) -> Option<&ProviderProfileConfig> {
        self.get(&self.active_provider)
    }

    pub fn upsert(&mut self, profile: ProviderProfileConfig) {
        if let Some(existing) = self.get_mut(&profile.id) {
            *existing = profile;
        } else {
            self.providers.push(profile);
        }
    }
}

/// Resolves `(context_window_tokens, auto_compact_token_limit)` tailored to `driver` and `model_id`.
#[must_use]
pub fn context_limits_for_driver(model_id: &str, driver: ProviderDriverKind) -> (u64, u64) {
    let lower = model_id.trim().to_ascii_lowercase();
    if lower.contains("[1m]") || lower.ends_with("-1m") {
        return (1_000_000, 850_000);
    }
    match driver {
        ProviderDriverKind::AgyAcp => crate::model::context_limits(model_id),
        ProviderDriverKind::OpenAiResponses | ProviderDriverKind::CodexAppServer => {
            openai_public_limits(&lower)
        }
        ProviderDriverKind::AnthropicMessages => {
            if lower.starts_with("claude") {
                let long = lower.contains("mythos")
                    || claude_version(&lower)
                        .is_some_and(|(major, minor)| major >= 5 || (major == 4 && minor >= 6));
                if long {
                    (1_000_000, 850_000)
                } else {
                    (200_000, 170_000)
                }
            } else if lower.starts_with("gpt-")
                || (lower.starts_with('o')
                    && lower.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
            {
                // Anthropic-compatible relays may also serve OpenAI models.
                openai_public_limits(&lower)
            } else {
                (200_000, 170_000)
            }
        }
        ProviderDriverKind::GoogleGemini => (1_048_576, 890_000),
        ProviderDriverKind::GrokAcp => {
            if lower.starts_with("grok-4-1-fast") || lower.starts_with("grok-4-fast") {
                (2_000_000, 1_700_000)
            } else if lower.starts_with("grok-4.3") || lower.starts_with("grok-4.20") {
                (1_000_000, 850_000)
            } else if lower.starts_with("grok-4.7")
                || lower.starts_with("grok-4.6")
                || lower.starts_with("grok-4.5")
            {
                (500_000, 425_000)
            } else if lower.starts_with("grok-3-mini") {
                (131_072, 110_000)
            } else {
                (256_000, 215_000)
            }
        }
    }
}

/// Public OpenAI windows from `developers.openai.com/api/docs/models/<id>`.
fn openai_public_limits(lower: &str) -> (u64, u64) {
    let small = lower.contains("-mini") || lower.contains("-nano");
    if lower.starts_with("gpt-4o") || lower.starts_with("chatgpt-4o") {
        (128_000, 108_800)
    } else if lower.starts_with("gpt-4.1") {
        (1_047_576, 890_000)
    } else if lower.starts_with("o1") || lower.starts_with("o3") || lower.starts_with("o4") {
        (200_000, 170_000)
    } else if lower.starts_with("gpt-6")
        || lower.starts_with("gpt-5.5")
        || (lower.starts_with("gpt-5.6") && !lower.contains("cyber"))
        || (lower.starts_with("gpt-5.4") && !small)
    {
        (1_050_000, 890_000)
    } else {
        (400_000, 272_000)
    }
}

/// Parses `(major, minor)` from a Claude id: `claude-opus-4-6` → `(4, 6)`,
/// `claude-3-5-sonnet-20241022` → `(3, 5)`, `claude-haiku-4-5-20251001` → `(4, 5)`,
/// `claude-fable-5` → `(5, 0)`. Date suffixes stop the scan because they exceed two digits.
fn claude_version(lower: &str) -> Option<(u32, u32)> {
    let rest = lower.strip_prefix("claude-")?;
    let mut nums = rest
        .split(['-', '.'])
        .skip_while(|t| !t.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .take_while(|t| t.len() <= 2 && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()));
    let major = nums.next()?.parse().ok()?;
    let minor = nums.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// Context limits advertised for one model: the provider's public window (what the API accepts)
/// plus the harness-facing window launched harnesses use to trigger auto-compact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelContextLimits {
    pub context_window: u64,
    pub auto_compact_token_limit: u64,
    pub max_output_tokens: u64,
    pub harness_context_window: u64,
    pub harness_auto_compact_token_limit: u64,
}

impl ModelContextLimits {
    #[must_use]
    pub fn from_entry(entry: &ProviderModelEntry) -> Self {
        let (harness_context_window, harness_auto_compact_token_limit) = entry.harness_limits();
        Self {
            context_window: entry.context_window_tokens,
            auto_compact_token_limit: entry.auto_compact_token_limit,
            max_output_tokens: entry.max_output_tokens,
            harness_context_window,
            harness_auto_compact_token_limit,
        }
    }

    /// Limits for `model_id` from a provider's merged catalog (case-insensitive id match),
    /// falling back to the curated per-driver public limits.
    #[must_use]
    pub fn for_model(
        model_id: &str,
        driver: ProviderDriverKind,
        catalog: &[ProviderModelEntry],
    ) -> Self {
        if let Some(entry) = catalog
            .iter()
            .find(|m| m.id.eq_ignore_ascii_case(model_id.trim()))
        {
            return Self::from_entry(entry);
        }
        let (context_window, auto_compact_token_limit) =
            context_limits_for_driver(model_id, driver);
        let (harness_context_window, harness_auto_compact_token_limit) =
            harness_context_limits(context_window, auto_compact_token_limit, None, None);
        Self {
            context_window,
            auto_compact_token_limit,
            max_output_tokens: default_max_output_tokens(),
            harness_context_window,
            harness_auto_compact_token_limit,
        }
    }
}

/// Parsed `/p/<spec>` route selector: `<provider_id>`, `<provider_id>@<mode>`, or `@<mode>`.
///
/// `@<mode>` keeps the caller's pinned (or active) provider and only overrides the
/// optimization preset, so `lg cx --opt passthrough` never has to guess the active provider
/// from a local file that may not describe a remote gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRouteSpec {
    pub provider: Option<ProviderId>,
    pub optimization: Option<OptimizationPolicy>,
}

impl ProviderRouteSpec {
    /// Parses a route spec; returns `None` for empty input, invalid ids, or unknown modes.
    #[must_use]
    pub fn parse(raw_spec: &str) -> Option<Self> {
        let trimmed = raw_spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (prov_part, opt_part) = match trimmed.split_once('@') {
            Some((prov, opt)) => (prov.trim(), Some(opt.trim())),
            None => (trimmed, None),
        };
        let provider = if prov_part.is_empty() {
            None
        } else {
            Some(ProviderId::try_new(prov_part).ok()?)
        };
        let optimization = match opt_part {
            Some(slug) => Some(OptimizationPolicy::from_slug(slug)?),
            None => None,
        };
        if provider.is_none() && optimization.is_none() {
            return None;
        }
        Some(Self {
            provider,
            optimization,
        })
    }

    /// Renders the canonical URL-safe form (`openai`, `openai@passthrough`, `@passthrough`).
    #[must_use]
    pub fn to_route_segment(&self) -> String {
        let prov = self.provider.as_ref().map_or("", ProviderId::as_str);
        match &self.optimization {
            Some(policy) => format!("{prov}@{}", policy.mode().as_str()),
            None => prov.to_owned(),
        }
    }
}

/// Parses a URL route provider specifier that names a provider (`<provider_id>` or
/// `<provider_id>@<opt_mode>`); see [`ProviderRouteSpec::parse`] for the full grammar.
#[must_use]
pub fn parse_route_provider_spec(
    raw_spec: &str,
) -> Option<(ProviderId, Option<OptimizationPolicy>)> {
    let spec = ProviderRouteSpec::parse(raw_spec)?;
    Some((spec.provider?, spec.optimization))
}

/// Builds clean, unprefixed `<api_gateway_bridge_rules>` for native Platform HTTP APIs when
/// native tool virtualization or Code Mode enhancements are active.
#[must_use]
pub fn build_native_api_bridge_rules(
    capabilities: &ProviderCapabilities,
    orchestrator: Option<McpOrchestratorContract<'_>>,
    virtualized_hubs: &[(String, String, usize)],
    has_virtualized_dispatch: bool,
) -> Option<String> {
    if !has_virtualized_dispatch && orchestrator.is_none() {
        return None;
    }
    let mut out = String::with_capacity(768);
    out.push_str("<api_gateway_bridge_rules>\n");
    // Code Mode orchestrators (Codex `exec`, OpenCode full `execute`, OMP `eval`) batch
    // independent calls inside one script; advertising native parallel calls next to them steers
    // models into fan-outs of direct shell/read calls.
    let batches = orchestrator.is_some_and(|c| c.batches_workspace_calls());
    if !batches
        && matches!(
            capabilities.tool_dispatch,
            ToolDispatchStyle::NativeParallel
        )
    {
        out.push_str(
            "- Native parallel tool calls are supported: emit independent read, search, or check tool calls in parallel in the same turn whenever safe.\n",
        );
    }
    if let Some(contract) = orchestrator {
        match contract {
            McpOrchestratorContract::CodexExec {
                mcp_name,
                has_apply_patch,
                has_update_plan,
            } => {
                out.push_str(&format!(
                    "- Codex Code Mode (`{mcp_name}`) is the default for workspace work: run any step that needs 2+ commands, reads, searches, or checks as ONE `{mcp_name}` script (independent calls via `await Promise.all([tools.exec_command(...), ...])`, dependent calls chained in the same script) and print only what you need via `text(...)` (<= 8 KB). Call top-level `exec_command` only for a single command, an interactive PTY session (`write_stdin`), or a long-running process you poll.\n\
                     - `{mcp_name}` takes raw JavaScript in `{{\"code\": \"...\"}}` (no markdown fences; bare V8 isolate with `btoa`/`atob`, no Node `Buffer`/`require`/`fs`/`process`/`console`); `tools.exec_command(...)` resolves to `{{ output, exit_code, session_id, wall_time_seconds }}`.\n"
                ));
                if has_apply_patch {
                    out.push_str(
                        "- File edits (`apply_patch`): call top-level `apply_patch` directly for 1-4 file surgical V4A patches (`*** Begin Patch ... *** End Patch`) after reading target lines.\n",
                    );
                }
                if has_update_plan {
                    out.push_str(
                        "- Multi-step tracking: maintain live checklist progress via `update_plan` (at most one `in_progress` step) when executing 3+ step tasks outside Plan Mode.\n",
                    );
                }
            }
            McpOrchestratorContract::ClaudeBashFirst {
                bash_mcp_name,
                file_tools,
            } => {
                let reads = file_tools.parallel_read_list("");
                if file_tools.has_search_tools() {
                    out.push_str(&format!(
                        "- Compound shell work (`{bash_mcp_name}`): chain dependent shell checks with `&&` while issuing independent file {reads} calls in parallel.\n"
                    ));
                } else {
                    out.push_str(&format!(
                        "- Compound shell work (`{bash_mcp_name}`): put searches and dependent shell checks in one `{bash_mcp_name}` command chained with `&&`, while issuing independent file {reads} calls in parallel.\n"
                    ));
                }
            }
            McpOrchestratorContract::ClaudeCodeRepl { mcp_name } => {
                out.push_str(&format!(
                    "- Claude Code Mode (`{mcp_name}`) is the default for workspace work: run any step that needs 2+ shell commands, reads, searches, or checks as ONE `{mcp_name}` script (independent calls via `await Promise.all([$`cmd`.text(), view(path), ...])`, dependent calls chained in the same script, `edit(path, old, new)` / `create(path, content)` for mechanical edits) and return only what you need (<= 8 KB). Pass raw JavaScript in `code` without markdown fences; call `Read`/`Edit`/`Write`/`Bash` directly only for a single step, images/PDFs/notebooks, or edits that need checkpoints and UI diffs.\n"
                ));
            }
            McpOrchestratorContract::OpenCodeExecute {
                mcp_name,
                full_code_mode: true,
            } => {
                out.push_str(&format!(
                    "- OpenCode Code Mode (`{mcp_name}`) is the default for workspace work: run any step that needs 2+ reads, searches, shell commands, or checks as ONE `{mcp_name}` script (independent calls via `await Promise.all([tools.read(...), tools.shell(...), ...])`, dependent calls chained in the same script) and return only what you need (<= 8 KB). Pass raw JavaScript in `code` without markdown fences; call top-level tools directly only for a single step or tools not reachable inside `{mcp_name}`.\n"
                ));
            }
            McpOrchestratorContract::OpenCodeExecute { mcp_name, .. } => {
                out.push_str(&format!(
                    "- OpenCode Code Mode (`{mcp_name}`): pass raw JavaScript without markdown fences and compose multi-step `# Code Mode` catalog calls inside ONE `{mcp_name}` script.\n"
                ));
            }
            McpOrchestratorContract::OmpPolyglotEval { mcp_name, .. } => {
                out.push_str(&format!(
                    "- OMP Polyglot Code Mode (`{mcp_name}`) is the default for workspace work: run any step that needs 2+ reads, searches, or shell commands as ONE `{mcp_name}` cell (js: `await Promise.all([tool.read(...), tool.grep(...), sh(...)])`; py: `await tool.<name>(args)` / `sh(...)`), print only what you need (<= 8 KB) and keep raw state in kernel variables. Call top-level tools directly only for a single step, or for `edit`/`write` after reading the target lines via `tool.read` inside `{mcp_name}`.\n"
                ));
            }
            McpOrchestratorContract::PiCodemode {
                mcp_name,
                only_mode,
            } => {
                out.push_str(&format!(
                    "- Pi Code Mode (`{mcp_name}`) is the default for workspace work: run any step that needs 2+ reads, searches, or shell commands as ONE `{mcp_name}` QuickJS script (`await Promise.all([tools.read(...), tools.bash(...), ...])`, `text(...)` / `return`, `store`/`load`, optional line-1 `// @options: {{\"max_output_tokens\": 2000, \"timeout_ms\": 60000}}`) without markdown fences, keeping output <= 8 KB."
                ));
                if only_mode {
                    out.push_str(&format!(
                        " Direct workspace tools are hidden under `codemode.mode = \"only\"`; reach `tools.read`, `tools.bash`, `tools.edit`, `tools.write`, and MCP tools inside `{mcp_name}`.\n"
                    ));
                } else {
                    out.push_str(
                        " Call top-level `edit`/`write` directly for surgical 1-2 file mutations, or single-step calls.\n",
                    );
                }
            }
            McpOrchestratorContract::DshRunCode { mcp_name } => {
                out.push_str(&format!(
                    "- DeepSeek Harness PTC Code Mode (`{mcp_name}`) is the default for workspace work: pass `{{\"code\": \"...\", \"description\": \"...\"}}` without Markdown fences. {DSH_PTC_RUNTIME_GUIDANCE}\n"
                ));
            }
        }
    }
    if has_virtualized_dispatch {
        if !virtualized_hubs.is_empty() {
            let hubs: Vec<String> = virtualized_hubs
                .iter()
                .map(|(hub_name, ns, count)| format!("`{hub_name}` ({ns}: {count} actions)"))
                .collect();
            out.push_str(&format!(
                "- Virtualized client tool hubs: {}.\n",
                hubs.join(", ")
            ));
        }
        out.push_str(
            "- Virtualized tool discovery & dispatch: call `search_client_tools` first (0-RTT gateway-resolved) to inspect exact action names and JSON `inputSchema`s, then invoke grouped actions via `ns__<namespace>` (`{\"action\": \"<action>\", \"args\": {{ ... }}}}`) or long-tail tools via `call_client_tool` (`{\"name\": \"<exact_tool_name>\", \"arguments\": {{ ... }}}}`).\n",
        );
    }
    out.push_str("</api_gateway_bridge_rules>");
    Some(out)
}

/// Extracts the normalized hostname from an HTTP(S) base URL without trailing port or path.
#[must_use]
pub fn extract_endpoint_host(endpoint: &str) -> Option<&str> {
    let trimmed = endpoint.trim();
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .filter(|s| !s.is_empty())?;
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host = if let Some(bracketed) = hostport.strip_prefix('[') {
        bracketed.split_once(']').map(|(h, _)| h)?
    } else {
        hostport.split_once(':').map_or(hostport, |(h, _)| h)
    };
    (!host.is_empty()).then_some(host)
}

/// Returns `true` when `endpoint` targets an official first-party OpenAI Platform host.
#[must_use]
pub fn is_official_openai_endpoint(endpoint: &str) -> bool {
    extract_endpoint_host(endpoint).is_some_and(|h| {
        h.eq_ignore_ascii_case("api.openai.com") || h.eq_ignore_ascii_case("chatgpt.com")
    })
}

/// Returns `true` when `endpoint` points to a local loopback interface (`127.0.0.1`, `localhost`, `::1`).
#[must_use]
pub fn is_loopback_endpoint(endpoint: &str) -> bool {
    extract_endpoint_host(endpoint)
        .is_some_and(|h| h == "127.0.0.1" || h == "::1" || h.eq_ignore_ascii_case("localhost"))
}

/// Returns `true` when `endpoint` targets the official first-party Anthropic API host.
#[must_use]
pub fn is_official_anthropic_endpoint(endpoint: &str) -> bool {
    extract_endpoint_host(endpoint).is_some_and(|h| h.eq_ignore_ascii_case("api.anthropic.com"))
}

/// Returns `true` when `endpoint` targets the official Google AI Studio Gemini API host.
#[must_use]
pub fn is_official_google_gemini_endpoint(endpoint: &str) -> bool {
    extract_endpoint_host(endpoint)
        .is_some_and(|h| h.eq_ignore_ascii_case("generativelanguage.googleapis.com"))
}

/// Builds concise bridge instructions specifically tailored for `codex app-server` dynamic tools.
#[must_use]
pub fn build_codex_app_server_bridge_rules(
    capabilities: &ProviderCapabilities,
    orchestrator: Option<McpOrchestratorContract<'_>>,
    virtualized_hubs: &[(String, String, usize)],
    has_virtualized_dispatch: bool,
) -> String {
    let mut out = String::with_capacity(768);
    out.push_str("<api_gateway_bridge_rules>\n");
    out.push_str(
        "- External coding harness gateway contract: execute all workspace reads, edits, and shell commands strictly via the caller's declared tools; never rely on gateway-host tools.\n",
    );
    // Code Mode orchestrators batch independent calls inside one script instead.
    if !orchestrator.is_some_and(|c| c.batches_workspace_calls()) {
        out.push_str(
            "- Emit independent read, search, and verification tool calls in parallel in the same turn whenever safe.\n",
        );
    }
    if let Some(inner) = build_native_api_bridge_rules(
        capabilities,
        orchestrator,
        virtualized_hubs,
        has_virtualized_dispatch,
    ) {
        let stripped = inner
            .trim_start_matches("<api_gateway_bridge_rules>")
            .trim_end_matches("</api_gateway_bridge_rules>")
            .trim();
        for line in stripped.lines() {
            if !line.starts_with("- Native parallel tool calls") {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out.push_str("</api_gateway_bridge_rules>");
    out
}

/// Builds concise bridge instructions specifically tailored for `grok agent stdio` (ACP) without `agy`-specific quirks.
#[must_use]
pub fn build_grok_acp_bridge_rules(
    mcp_server_name: &str,
    orchestrator: Option<McpOrchestratorContract<'_>>,
    virtualized_hubs: &[(String, String, usize)],
    has_virtualized_dispatch: bool,
) -> String {
    let prefix = format!("{mcp_server_name}__");
    let mut out = String::with_capacity(1024);
    out.push_str("<api_gateway_bridge_rules>\n");
    out.push_str(&format!(
        "- External coding harness ACP gateway contract: caller tools are mounted on MCP server `{mcp_server_name}` as `{prefix}<tool>`: invoke them via `use_tool` with `{{\"tool_name\": \"{prefix}<tool>\", \"tool_input\": {{ ... }}}}` (use `search_tool` with `{{\"query\": \"{mcp_server_name} <keyword>\"}}` when you need an unfamiliar tool's parameter schema). Never invoke internal Grok host tools or `x.ai/*` operations.\n"
    ));
    if !orchestrator.is_some_and(|c| c.batches_workspace_calls()) {
        out.push_str(
            "- Native parallel tool calls are supported: emit independent `use_tool` calls in parallel in the same turn whenever safe.\n",
        );
    }
    if let Some(contract) = orchestrator {
        match contract {
            McpOrchestratorContract::CodexExec {
                has_apply_patch,
                has_update_plan,
                ..
            } => {
                out.push_str(&format!(
                    "- Codex Code Mode (`{prefix}exec` via `use_tool`) is the default for workspace work: run any step that needs 2+ commands, reads, searches, or checks as ONE `{prefix}exec` script (independent calls via `await Promise.all(...)`, dependent calls chained in the same script) and print only what you need via `text(...)`; call `{prefix}exec_command` only for a single command or an interactive PTY session. Pass `{{\"tool_name\": \"{prefix}exec\", \"tool_input\": {{\"code\": \"...\"}}}}` (bare V8 isolate with `btoa`/`atob`, no Node `fs`/`process`/`require`).\n"
                ));
                if has_apply_patch {
                    out.push_str(&format!(
                        "- File edits (`{prefix}apply_patch` via `use_tool`): pass `{{\"tool_name\": \"{prefix}apply_patch\", \"tool_input\": {{\"patch\": \"*** Begin Patch\\n...\\n*** End Patch\"}}}}` directly after reading target lines.\n"
                    ));
                }
                if has_update_plan {
                    out.push_str(&format!(
                        "- Multi-step plan (`{prefix}update_plan` via `use_tool` or `tools.update_plan`): keep at most one `in_progress` step.\n"
                    ));
                }
            }
            McpOrchestratorContract::ClaudeBashFirst {
                bash_mcp_name,
                file_tools,
            } => {
                let reads = file_tools.parallel_read_list(&prefix);
                if file_tools.has_search_tools() {
                    out.push_str(&format!(
                        "- Compound shell work (`{prefix}{bash_mcp_name}` via `use_tool`): chain dependent shell checks with `&&` while issuing independent {reads} calls via `use_tool` in parallel.\n"
                    ));
                } else {
                    out.push_str(&format!(
                        "- Compound shell work (`{prefix}{bash_mcp_name}` via `use_tool`): put searches and dependent shell checks in one `{prefix}{bash_mcp_name}` command chained with `&&`, while issuing independent {reads} calls via `use_tool` in parallel.\n"
                    ));
                }
            }
            McpOrchestratorContract::ClaudeCodeRepl { mcp_name } => {
                out.push_str(&format!(
                    "- Claude Code Mode (`{prefix}{mcp_name}` via `use_tool`) is the default for workspace work: run any step that needs 2+ shell commands, reads, searches, or checks as ONE `{prefix}{mcp_name}` script (`await Promise.all([$`cmd`.text(), view(path), ...])`), returning only what you need; pass raw JavaScript without markdown fences in `tool_input.code`.\n"
                ));
            }
            McpOrchestratorContract::OpenCodeExecute {
                full_code_mode: true,
                ..
            } => {
                out.push_str(&format!(
                    "- OpenCode Code Mode (`{prefix}execute` via `use_tool`) is the default for workspace work: run any step that needs 2+ reads, searches, shell commands, or checks as ONE `{prefix}execute` script (`await Promise.all([tools.read(...), tools.shell(...), ...])`), returning only what you need; pass raw JavaScript without markdown fences in `tool_input.code`.\n"
                ));
            }
            McpOrchestratorContract::OpenCodeExecute { .. } => {
                out.push_str(&format!(
                    "- OpenCode Code Mode (`{prefix}execute` via `use_tool`): pass raw JavaScript without markdown fences in `tool_input` and compose multi-step `# Code Mode` catalog calls inside ONE script.\n"
                ));
            }
            McpOrchestratorContract::OmpPolyglotEval { .. } => {
                out.push_str(&format!(
                    "- OMP Polyglot Code Mode (`{prefix}eval` via `use_tool`) is the default for workspace work: run any step that needs 2+ reads, searches, or shell commands as ONE `{prefix}eval` cell (`await Promise.all([tool.read(...), tool.grep(...), sh(...)])`), printing only what you need; call other `{prefix}*` tools directly only for a single step or for edits.\n"
                ));
            }
            McpOrchestratorContract::PiCodemode {
                mcp_name,
                only_mode,
            } => {
                out.push_str(&format!(
                    "- Pi Code Mode (`{prefix}{mcp_name}` via `use_tool`) is the default for workspace work: run any step that needs 2+ reads, searches, or shell commands as ONE `{prefix}{mcp_name}` QuickJS script (`await Promise.all([tools.read(...), tools.bash(...), ...])` in `tool_input.code` without markdown fences), returning <= 8 KB{}.\n",
                    if only_mode {
                        " (`codemode.mode = \"only\"` hides direct workspace tools; reach them via `tools.*`)"
                    } else {
                        ""
                    }
                ));
            }
            McpOrchestratorContract::DshRunCode { mcp_name } => {
                out.push_str(&format!(
                    "- DeepSeek Harness PTC Code Mode (`{prefix}{mcp_name}` via `use_tool`) is the default for workspace work: pass `tool_input` (`code` + `description`) without Markdown fences. {DSH_PTC_RUNTIME_GUIDANCE}\n"
                ));
            }
        }
    }
    if has_virtualized_dispatch {
        if !virtualized_hubs.is_empty() {
            let summary: Vec<String> = virtualized_hubs
                .iter()
                .map(|(hub, ns, cnt)| {
                    let bare = hub.strip_prefix("mcp_lg_").unwrap_or(hub.as_str());
                    let safe_hub = collapse_underscore_runs(bare);
                    format!("`{prefix}{safe_hub}` ({ns}: {cnt} actions)")
                })
                .collect();
            out.push_str(&format!(
                "- Virtualized tool hubs: {}.\n",
                summary.join(", ")
            ));
        }
        out.push_str(&format!(
            "- Virtualized lookup & dispatch: call `{prefix}search_client_tools` via `use_tool` (or `search_tool`) first to inspect schemas, then invoke `{prefix}ns_<namespace>` or `{prefix}call_client_tool` via `use_tool`.\n"
        ));
    }
    out.push_str("</api_gateway_bridge_rules>");
    out
}

fn collapse_underscore_runs(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch == '_' {
            if !prev_underscore {
                out.push('_');
            }
            prev_underscore = true;
        } else {
            prev_underscore = false;
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_retention_defaults_keep_the_saved_mode() {
        let legacy_opt: OptimizationPolicy = serde_json::from_str("{}").unwrap();
        assert!(legacy_opt.media_retention);
        assert_eq!(legacy_opt.mode(), OptimizationMode::Optimized);
        let legacy_pass: OptimizationPolicy = serde_json::from_str(
            r#"{"prompt_distillation":false,"tool_virtualization":false,"code_mode_enhancements":false,"strip_billing_noise":false,"spill_truncation":false}"#,
        )
        .unwrap();
        assert!(!legacy_pass.media_retention);
        assert_eq!(legacy_pass.mode(), OptimizationMode::Passthrough);
        let off: OptimizationPolicy = serde_json::from_str(r#"{"media_retention":false}"#).unwrap();
        assert_eq!(off.mode(), OptimizationMode::Custom);
        let round: OptimizationPolicy =
            serde_json::from_value(serde_json::to_value(&off).unwrap()).unwrap();
        assert_eq!(round, off);
    }

    #[test]
    fn codex_exec_bridge_rules_make_code_mode_the_default() {
        let codex = Some(McpOrchestratorContract::CodexExec {
            mcp_name: "exec",
            has_apply_patch: true,
            has_update_plan: true,
        });
        let caps = ProviderCapabilities::for_driver(ProviderDriverKind::AnthropicMessages);
        let native = build_native_api_bridge_rules(&caps, codex, &[], false).unwrap_or_default();
        assert!(native.contains("Codex Code Mode (`exec`) is the default for workspace work"));
        assert!(native.contains("Call top-level `exec_command` only for a single command"));
        assert!(
            !native.contains("Native parallel tool calls are supported"),
            "parallel direct calls compete with Code Mode batching: {native}"
        );

        let app_server = build_codex_app_server_bridge_rules(&caps, codex, &[], false);
        assert!(app_server.contains("is the default for workspace work"));
        assert!(
            !app_server.contains("tool calls in parallel"),
            "parallel direct calls compete with Code Mode batching: {app_server}"
        );

        let grok = build_grok_acp_bridge_rules("lg", codex, &[], false);
        assert!(grok.contains("Codex Code Mode (`lg__exec` via `use_tool`) is the default"));
        assert!(!grok.contains("Native parallel tool calls are supported"));

        // Harnesses without Code Mode keep the native parallel-call hint.
        let claude = build_native_api_bridge_rules(
            &caps,
            Some(McpOrchestratorContract::ClaudeBashFirst {
                bash_mcp_name: "Bash",
                file_tools: crate::session_key::ClaudeFileTools {
                    grep: true,
                    glob: true,
                    multi_edit: false,
                },
            }),
            &[],
            false,
        )
        .unwrap_or_default();
        assert!(claude.contains("Native parallel tool calls are supported"));
        assert!(claude.contains("independent file `Read`/`Grep`/`Glob` calls in parallel"));

        // Claude Code 2.1.3xx declares no `Grep`/`Glob`: the rules must not name them.
        let bash_only = Some(McpOrchestratorContract::ClaudeBashFirst {
            bash_mcp_name: "Bash",
            file_tools: crate::session_key::ClaudeFileTools::default(),
        });
        let native =
            build_native_api_bridge_rules(&caps, bash_only, &[], false).unwrap_or_default();
        assert!(native.contains("put searches and dependent shell checks in one `Bash` command"));
        assert!(native.contains("independent file `Read` calls in parallel"));
        assert!(
            !native.contains("Grep") && !native.contains("Glob"),
            "{native}"
        );
        let grok = build_grok_acp_bridge_rules("lg", bash_only, &[], false);
        assert!(grok.contains("one `lg__Bash` command"));
        assert!(!grok.contains("Grep") && !grok.contains("Glob"), "{grok}");

        // Claude Code Mode `REPL` batches workspace calls like Codex `exec`.
        let repl = Some(McpOrchestratorContract::ClaudeCodeRepl { mcp_name: "REPL" });
        let native = build_native_api_bridge_rules(&caps, repl, &[], false).unwrap_or_default();
        assert!(native.contains("Claude Code Mode (`REPL`) is the default for workspace work"));
        assert!(!native.contains("Native parallel tool calls are supported"));
        let grok = build_grok_acp_bridge_rules("lg", repl, &[], false);
        assert!(grok.contains("Claude Code Mode (`lg__REPL` via `use_tool`) is the default"));
        assert!(!grok.contains("Native parallel tool calls are supported"));
    }

    #[test]
    fn opencode_and_omp_code_mode_rules_make_the_orchestrator_the_default() {
        let caps = ProviderCapabilities::for_driver(ProviderDriverKind::AnthropicMessages);
        let omp = Some(McpOrchestratorContract::OmpPolyglotEval {
            mcp_name: "eval",
            elided_subordinate_tools: true,
        });
        let opencode_full = Some(McpOrchestratorContract::OpenCodeExecute {
            mcp_name: "execute",
            full_code_mode: true,
        });
        for (contract, needle) in [
            (omp, "OMP Polyglot Code Mode (`eval`) is the default"),
            (
                opencode_full,
                "OpenCode Code Mode (`execute`) is the default",
            ),
        ] {
            let native =
                build_native_api_bridge_rules(&caps, contract, &[], false).unwrap_or_default();
            assert!(native.contains(needle), "{native}");
            assert!(!native.contains("Native parallel tool calls are supported"));
            let app_server = build_codex_app_server_bridge_rules(&caps, contract, &[], false);
            assert!(
                !app_server.contains("tool calls in parallel"),
                "{app_server}"
            );
            let grok = build_grok_acp_bridge_rules("lg", contract, &[], false);
            assert!(grok.contains("is the default for workspace work"), "{grok}");
            assert!(!grok.contains("Native parallel tool calls are supported"));
        }

        // Catalog-only OpenCode `execute` cannot reach shell/read tools, so direct parallel
        // calls stay the batching strategy.
        let catalog_only = Some(McpOrchestratorContract::OpenCodeExecute {
            mcp_name: "execute",
            full_code_mode: false,
        });
        let native =
            build_native_api_bridge_rules(&caps, catalog_only, &[], false).unwrap_or_default();
        assert!(native.contains("Native parallel tool calls are supported"));
    }

    #[test]
    fn harness_limits_cap_long_context_models_at_500k() {
        assert_eq!(
            harness_context_limits(1_048_576, 890_000, None, None),
            (500_000, 425_000)
        );
        assert_eq!(
            harness_context_limits(1_000_000, 850_000, None, None),
            (500_000, 425_000)
        );
        // Smaller windows pass through with their public compact limit.
        assert_eq!(
            harness_context_limits(400_000, 272_000, None, None),
            (400_000, 272_000)
        );
        assert_eq!(
            harness_context_limits(200_000, 0, None, None),
            (200_000, 170_000)
        );
    }

    #[test]
    fn harness_limit_overrides_are_clamped() {
        // Window override derives an 85% compact limit and never exceeds the public window.
        assert_eq!(
            harness_context_limits(1_048_576, 890_000, Some(800_000), None),
            (800_000, 680_000)
        );
        assert_eq!(
            harness_context_limits(400_000, 272_000, Some(900_000), None),
            (400_000, 340_000)
        );
        // Compact override is clamped to the window; zero overrides are ignored.
        assert_eq!(
            harness_context_limits(1_048_576, 890_000, None, Some(600_000)),
            (500_000, 500_000)
        );
        assert_eq!(
            harness_context_limits(1_048_576, 890_000, Some(0), Some(0)),
            (500_000, 425_000)
        );
    }

    #[test]
    fn model_context_limits_prefer_catalog_entries() {
        let gemini = ProviderProfileConfig::builtin(
            ProviderId::try_new("gemini").unwrap(),
            ProviderDriverKind::GoogleGemini,
        );
        let mut catalog = gemini.effective_models();
        let id = catalog[0].id.clone();
        let limits = ModelContextLimits::for_model(&id, ProviderDriverKind::GoogleGemini, &catalog);
        assert_eq!(limits.context_window, catalog[0].context_window_tokens);
        assert_eq!(limits.harness_context_window, 500_000);
        catalog[0].harness_context_window_tokens = Some(700_000);
        let limits = ModelContextLimits::for_model(
            &id.to_ascii_uppercase(),
            ProviderDriverKind::GoogleGemini,
            &catalog,
        );
        assert_eq!(
            (
                limits.harness_context_window,
                limits.harness_auto_compact_token_limit
            ),
            (700_000, 595_000)
        );
        // Unknown model: curated driver limits.
        let unknown =
            ModelContextLimits::for_model("gpt-4.1", ProviderDriverKind::OpenAiResponses, &[]);
        assert_eq!(
            (unknown.context_window, unknown.harness_context_window),
            (1_047_576, 500_000)
        );
    }

    #[test]
    fn public_context_windows_follow_provider_docs() {
        let window = |id: &str, driver| context_limits_for_driver(id, driver).0;
        let oai = ProviderDriverKind::OpenAiResponses;
        for id in [
            "gpt-6-luna",
            "gpt-6.2-sol",
            "gpt-5.6-sol",
            "gpt-5.5",
            "gpt-5.4",
            "gpt-5.4-pro",
        ] {
            assert_eq!(window(id, oai), 1_050_000, "{id}");
        }
        for id in [
            "gpt-5.4-mini",
            "gpt-5.4-nano",
            "gpt-5.6-cyber",
            "gpt-5.3-codex",
            "gpt-5",
        ] {
            assert_eq!(window(id, oai), 400_000, "{id}");
        }
        assert_eq!(window("gpt-4.1-mini", oai), 1_047_576);
        assert_eq!(window("gpt-4o", oai), 128_000);
        assert_eq!(window("o3", oai), 200_000);
        assert_eq!(window("o1", oai), 200_000);

        let ant = ProviderDriverKind::AnthropicMessages;
        for id in [
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8-thinking",
            "claude-sonnet-4-6",
            "claude-opus-5.5-high",
            "claude-fable-5",
            "claude-mythos-preview",
        ] {
            assert_eq!(window(id, ant), 1_000_000, "{id}");
        }
        for id in [
            "claude-haiku-4-5-20251001",
            "claude-opus-4-5-20251101-thinking",
            "claude-sonnet-4-5-20250929",
            "claude-sonnet-4",
            "claude-3-5-sonnet-20241022",
            "glm-5",
        ] {
            assert_eq!(window(id, ant), 200_000, "{id}");
        }
        assert_eq!(window("gpt-5.6-sol", ant), 1_050_000);

        let grok = ProviderDriverKind::GrokAcp;
        assert_eq!(window("grok-4.20-0309-reasoning", grok), 1_000_000);
        assert_eq!(window("grok-4.5", grok), 500_000);
    }

    #[test]
    fn provider_id_validates_and_normalizes_aliases() {
        assert_eq!(
            ProviderId::try_new("antigravity").unwrap(),
            ProviderId::agy()
        );
        assert_eq!(
            ProviderId::try_new("OpenAI-Platform").unwrap(),
            ProviderId::openai()
        );
        assert_eq!(
            ProviderId::try_new("claude-api").unwrap(),
            ProviderId::anthropic()
        );
        assert_eq!(ProviderId::try_new("google").unwrap(), ProviderId::gemini());
        assert_eq!(
            ProviderId::try_new("my-openrouter_1").unwrap().as_str(),
            "my-openrouter_1"
        );
        assert!(ProviderId::try_new("").is_err());
        assert!(ProviderId::try_new("-bad").is_err());
        assert!(ProviderId::try_new("summarize repo").is_err());
    }

    #[test]
    fn capabilities_differentiate_stateful_agy_from_stateless_native_apis() {
        let agy = ProviderCapabilities::for_driver(ProviderDriverKind::AgyAcp);
        assert_eq!(agy.family, ProviderFamily::StatefulSession);
        assert!(agy.single_turn_input_limit_bytes.is_some());
        assert!(agy.tool_result_spill_limit_bytes.is_some());
        assert_eq!(agy.tool_wire_mode, ToolWireMode::AcpLoopbackMcp);

        let oai = ProviderCapabilities::for_driver(ProviderDriverKind::OpenAiResponses);
        assert_eq!(oai.family, ProviderFamily::StatelessHttp);
        assert!(oai.single_turn_input_limit_bytes.is_none());
        assert!(oai.tool_result_spill_limit_bytes.is_none());
        assert_eq!(oai.tool_wire_mode, ToolWireMode::NativeApiTools);
        assert!(oai.supports_custom_freeform_tools);
        assert!(oai.is_isomorphic_ingress(TaskProtocol::OpenaiResponses));
        assert!(!oai.is_isomorphic_ingress(TaskProtocol::AnthropicMessages));

        let anth = ProviderCapabilities::for_driver(ProviderDriverKind::AnthropicMessages);
        assert_eq!(
            anth.cache_semantics,
            PromptCacheSemantics::ExplicitBreakpoints
        );
        assert!(anth.is_isomorphic_ingress(TaskProtocol::AnthropicMessages));
    }

    #[test]
    fn route_spec_parses_provider_and_optional_optimization_mode() {
        let (id, opt) = parse_route_provider_spec("openai@passthrough").unwrap();
        assert_eq!(id, ProviderId::openai());
        assert_eq!(opt.unwrap().mode(), OptimizationMode::Passthrough);

        let (id2, opt2) = parse_route_provider_spec("anthropic").unwrap();
        assert_eq!(id2, ProviderId::anthropic());
        assert!(opt2.is_none());

        let opt_only = ProviderRouteSpec::parse("@passthrough").unwrap();
        assert_eq!(opt_only.provider, None);
        assert_eq!(
            opt_only.optimization.as_ref().map(OptimizationPolicy::mode),
            Some(OptimizationMode::Passthrough)
        );
        assert_eq!(opt_only.to_route_segment(), "@passthrough");
        assert!(parse_route_provider_spec("@passthrough").is_none());
        assert!(ProviderRouteSpec::parse("@").is_none());
        assert!(ProviderRouteSpec::parse("openai@turbo").is_none());
        assert_eq!(
            ProviderRouteSpec::parse("Claude@raw")
                .unwrap()
                .to_route_segment(),
            "anthropic@passthrough"
        );
    }

    #[test]
    fn driver_and_wire_protocol_serialize_with_canonical_slugs() {
        for driver in ProviderDriverKind::ALL {
            let json = serde_json::to_value(driver).unwrap();
            assert_eq!(json.as_str(), Some(driver.as_str()));
            assert_eq!(
                serde_json::to_value(driver.wire_protocol())
                    .unwrap()
                    .as_str(),
                Some(driver.wire_protocol().as_str())
            );
        }
        let legacy: ProviderDriverKind =
            serde_json::from_value(serde_json::json!("open_ai_responses")).unwrap();
        assert_eq!(legacy, ProviderDriverKind::OpenAiResponses);
    }

    #[test]
    fn merged_models_keep_only_live_ids_with_curated_metadata() {
        let entry = |id: &str, win: u64| ProviderModelEntry {
            id: id.to_owned(),
            display_name: id.to_owned(),
            context_window_tokens: win,
            auto_compact_token_limit: win,
            max_output_tokens: 32_000,
            supports_reasoning: true,
            supports_vision: true,
            harness_context_window_tokens: None,
            harness_auto_compact_token_limit: None,
        };
        let mut kiro = ProviderProfileConfig::builtin(
            ProviderId::try_new("kiro").unwrap(),
            ProviderDriverKind::AnthropicMessages,
        );
        kiro.default_model = ModelId::try_new("claude-opus-5-5").unwrap();
        let live = vec![
            entry("qwen3-coder-next", 1),
            entry("claude-opus-5-5", 2),
            entry("claude-opus-4-6", 3),
        ];
        let merged = kiro.merged_models(Some(&live));
        let ids: Vec<&str> = merged.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["claude-opus-5-5", "claude-opus-4-6", "qwen3-coder-next"]
        );
        // Curated metadata wins for known ids; unknown ids keep the discovered entry.
        assert_eq!(merged[0].display_name, "Claude Opus 5.5");
        assert_eq!(merged[2].context_window_tokens, 1);
        // Curated ids the endpoint does not serve (e.g. claude-haiku-5-5) are dropped.
        assert!(!ids.contains(&"claude-haiku-5-5"));
        // No discovery: curated catalog.
        assert_eq!(kiro.merged_models(None), kiro.effective_models());
    }

    #[test]
    fn effective_models_places_configured_default_model_first() {
        let anth = ProviderProfileConfig::builtin(
            ProviderId::anthropic(),
            ProviderDriverKind::AnthropicMessages,
        );
        assert_eq!(anth.default_model.as_str(), "claude-opus-5-5");
        assert_eq!(
            anth.fast_model.as_ref().map(ModelId::as_str),
            Some("claude-haiku-5-5")
        );
        let anth_models = anth.effective_models();
        assert_eq!(anth_models[0].id, "claude-opus-5-5");
        assert!(anth_models.iter().any(|m| m.id == "claude-opus-4-6"));

        let mut oai = ProviderProfileConfig::builtin(
            ProviderId::openai(),
            ProviderDriverKind::OpenAiResponses,
        );
        oai.default_model = ModelId::try_new("gpt-5-mini").unwrap();
        let oai_models = oai.effective_models();
        assert_eq!(oai_models[0].id, "gpt-5-mini");
        assert!(oai_models.iter().any(|m| m.id == "gpt-5.4"));
    }
}
