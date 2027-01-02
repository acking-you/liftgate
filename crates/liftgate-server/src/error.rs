use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use liftgate_provider_instances::HomeError;
use liftgate_provider_registry::{ProviderRegistryError, ProxyRegistryError};
use liftgate_route_graph::ErrorClass;
use liftgate_routing::{NoRoute, RouteError};
use liftgate_types::{
    anthropic::{AnthropicErrorBody, AnthropicErrorEnvelope},
    error::{ProtocolError, format_error_chain},
    openai::{OpenAiErrorBody, OpenAiErrorEnvelope},
};
use thiserror::Error;
use tokio_util::codec::LinesCodecError;

use crate::job::ProcessGroupError;

/// Errors originating from ACP subprocess supervision or JSON-RPC transport.
#[derive(Debug, Error)]
pub enum AcpError {
    #[error("upstream ACP model `{model}` context window exceeded: {detail}")]
    ContextLengthExceeded { model: String, detail: String },
    #[error("failed to spawn ACP subprocess `{}`", path.display())]
    SpawnProcess {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// `agy` could not be kept apart from what the user set up for it and from its own tools.
    #[error("Antigravity CLI `{}` was not started", path.display())]
    NotIsolated {
        path: PathBuf,
        #[source]
        source: HomeError,
    },

    #[error("failed to attach ACP subprocess to OS process group / Job Object")]
    ProcessGroup {
        #[from]
        source: ProcessGroupError,
    },

    #[error("ACP subprocess missing `{stream}` pipe")]
    MissingStdioPipe { stream: &'static str },

    #[error("ACP stdio transport closed unexpectedly")]
    TransportClosed,

    #[error("ACP stdout line framing failed")]
    LineCodec {
        #[from]
        source: LinesCodecError,
    },

    #[error("failed to serialize outbound ACP JSON-RPC payload")]
    EncodeJson {
        #[source]
        source: serde_json::Error,
    },

    #[error("failed to decode ACP `{method}` JSON-RPC response")]
    DecodeJson {
        method: &'static str,
        #[source]
        source: serde_json::Error,
    },

    #[error("ACP `{method}` returned JSON-RPC error ({code}): {message}")]
    Rpc {
        method: &'static str,
        code: i64,
        message: String,
    },

    /// No `agy` backend runs: the CLI is not installed.
    #[error("ACP `{method}` returned JSON-RPC error (-32000): {message}")]
    AgentNotInstalled {
        method: &'static str,
        message: &'static str,
    },

    /// The upstream failed the turn and said why in a typed field (Codex `codexErrorInfo`,
    /// ACP's "authentication required" code).
    #[error("upstream failed the turn ({}): {detail}", class.as_str())]
    UpstreamFailed { class: ErrorClass, detail: String },

    #[error("ACP prompt turn timed out after {seconds}s")]
    TurnTimeout { seconds: u64 },

    #[error("upstream ACP model `{model}` rate-limited or capacity exhausted: {detail}")]
    UpstreamRateLimited {
        model: String,
        detail: String,
        /// How long the upstream asked to be left alone (`Retry-After`), when it said.
        retry_after_ms: Option<u64>,
        /// The upstream limited only this model, not the account: routing cools only it.
        model_only: bool,
    },

    #[error("upstream quota exhausted on `{model}`: {detail}")]
    UpstreamQuotaExhausted {
        model: String,
        detail: String,
        /// The upstream refused only this model, not the account: routing cools only it.
        model_only: bool,
        /// How long until the quota resets, when the refusal said.
        retry_after_ms: Option<u64>,
    },

    #[error("upstream ACP agent terminated with fatal error: {detail}")]
    UpstreamAgentTerminated { detail: String },

    #[error(
        "upstream stream truncated or corrupted in-progress `{tool}` tool call before closing tag"
    )]
    CorruptedToolCallStream { tool: String },

    #[error("upstream stream ended before closing active `{protocol}` tool call")]
    UnclosedToolCallStream { protocol: &'static str },

    #[error(
        "upstream ACP model `{model}` returned an empty response (stop_reason={stop_reason}){}",
        format_optional_detail(detail.as_deref())
    )]
    EmptyUpstreamResponse {
        model: String,
        stop_reason: String,
        detail: Option<String>,
    },

    #[error("upstream requested further gateway-local tools after {limit} continuation steps")]
    LocalContinuationLimit { limit: usize },

    #[error("ACP prompt turn was cancelled")]
    Cancelled,
}

impl From<liftgate_agy_instances::AgyBackendResolveError<Self>> for AcpError {
    fn from(err: liftgate_agy_instances::AgyBackendResolveError<Self>) -> Self {
        match err {
            liftgate_agy_instances::AgyBackendResolveError::Factory(inner) => inner,
            liftgate_agy_instances::AgyBackendResolveError::LocalAccountUnavailable => {
                Self::UpstreamAgentTerminated {
                    detail: err.to_string(),
                }
            }
            liftgate_agy_instances::AgyBackendResolveError::Invalidated { provider_id } => {
                Self::UpstreamAgentTerminated {
                    detail: format!(
                        "agy instance `{provider_id}` was modified or removed while starting"
                    ),
                }
            }
        }
    }
}

impl AcpError {
    /// The upstream refused only the served model, so routing cools that model alone.
    #[must_use]
    pub const fn model_only(&self) -> bool {
        matches!(
            self,
            Self::UpstreamQuotaExhausted {
                model_only: true,
                ..
            } | Self::UpstreamRateLimited {
                model_only: true,
                ..
            }
        )
    }
}

fn format_optional_detail(detail: Option<&str>) -> String {
    match detail.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => format!(": {text}"),
        None => String::new(),
    }
}

/// Structured validation and transport failures when reading an HTTP JSON request body.
#[derive(Debug, Error)]
pub enum RequestBodyError {
    #[error("invalid Content-Length header")]
    InvalidContentLength,

    #[error("timed out reading HTTP request body")]
    ReadTimeout,

    #[error("failed to read HTTP request body")]
    ReadFrame {
        #[source]
        source: axum::Error,
    },

    #[error("HTTP request body exceeded declared Content-Length")]
    ExceededContentLength,

    #[error("HTTP request body length did not match declared Content-Length")]
    ContentLengthMismatch,

    #[error("malformed JSON request body")]
    MalformedJson {
        #[from]
        source: serde_json::Error,
    },
}

/// Top-level gateway request error mapped cleanly at HTTP boundaries.
#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("invalid or missing gateway API key")]
    Unauthorized,

    #[error("request payload exceeds maximum allowed size ({max_bytes} bytes)")]
    PayloadTooLarge { max_bytes: usize },

    #[error("requested resource `{resource}` was not found")]
    NotFound { resource: String },

    #[error("provider `{provider_id}` is disabled")]
    ProviderDisabled { provider_id: String },

    #[error("previous response `{response_id}` was not found")]
    PreviousResponseNotFound { response_id: String },

    #[error("invalid HTTP request body")]
    InvalidBody {
        #[from]
        source: RequestBodyError,
    },

    #[error("protocol normalization error")]
    Protocol {
        #[from]
        source: ProtocolError,
    },

    #[error("upstream ACP execution error")]
    Acp {
        #[from]
        source: AcpError,
    },

    #[error("upstream ACP stream execution error")]
    SharedAcp {
        #[source]
        source: Arc<AcpError>,
    },

    #[error("upstream provider HTTP error ({status}): {message}")]
    UpstreamProviderHttp {
        status: StatusCode,
        openai_type: &'static str,
        openai_code: &'static str,
        anthropic_type: &'static str,
        message: String,
    },

    /// Provider registry state could not be read or persisted (`providers.json`, `credentials.json`).
    #[error("provider registry state error")]
    ProviderState {
        #[source]
        source: ProviderRegistryError,
    },

    /// A refused change to the saved proxies (`proxies.json`).
    #[error(transparent)]
    Proxy { source: ProxyRegistryError },

    /// No graph or instance takes the request.
    #[error(transparent)]
    Route(#[from] RouteError),
}

const fn proxy_status(err: &ProxyRegistryError) -> StatusCode {
    match err {
        ProxyRegistryError::Full | ProxyRegistryError::MaskedPassword(_) => StatusCode::BAD_REQUEST,
        ProxyRegistryError::Unknown { .. } => StatusCode::NOT_FOUND,
        ProxyRegistryError::Exists { .. } | ProxyRegistryError::InUse { .. } => {
            StatusCode::CONFLICT
        }
        ProxyRegistryError::StateFile(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

const fn proxy_kind(err: &ProxyRegistryError) -> (&'static str, &'static str) {
    match err {
        ProxyRegistryError::Full => ("invalid_request_error", "proxy_limit_reached"),
        ProxyRegistryError::Unknown { .. } => ("not_found_error", "proxy_not_found"),
        ProxyRegistryError::Exists { .. } => ("invalid_request_error", "proxy_exists"),
        ProxyRegistryError::InUse { .. } => ("invalid_request_error", "proxy_in_use"),
        ProxyRegistryError::MaskedPassword(_) => ("invalid_request_error", "proxy_password_masked"),
        ProxyRegistryError::StateFile(_) => ("api_error", "provider_state_error"),
    }
}

/// The HTTP status of a routing refusal: `liftgate-routing` has no HTTP.
const fn route_status(err: &RouteError) -> StatusCode {
    match err {
        RouteError::UnknownRoute(_) | RouteError::NoRoute(NoRoute::ModelNotServed { .. }) => {
            StatusCode::NOT_FOUND
        }
        RouteError::NoRoute(NoRoute::NoEligibleInstance) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// The wire `(type, code)` of a routing refusal.
const fn route_kind(err: &RouteError) -> (&'static str, &'static str) {
    match err {
        RouteError::UnknownRoute(_) => ("not_found_error", "route_not_found"),
        RouteError::NoRoute(NoRoute::ModelNotServed { .. }) => {
            ("invalid_request_error", "model_not_found")
        }
        RouteError::NoRoute(NoRoute::NoEligibleInstance) => ("api_error", "no_eligible_instance"),
    }
}

impl From<liftgate_response_history::UnknownResponse> for GatewayError {
    fn from(err: liftgate_response_history::UnknownResponse) -> Self {
        Self::PreviousResponseNotFound {
            response_id: err.response_id,
        }
    }
}

impl From<ProviderRegistryError> for GatewayError {
    fn from(err: ProviderRegistryError) -> Self {
        match err {
            ProviderRegistryError::UnknownProvider { provider_id } => Self::NotFound {
                resource: format!("provider:{provider_id}"),
            },
            ProviderRegistryError::Proxy(ProxyRegistryError::Unknown { id }) => Self::NotFound {
                resource: format!("proxy:{id}"),
            },
            ProviderRegistryError::InvalidRouteSpec { spec } => Self::NotFound {
                resource: format!("provider:{spec}"),
            },
            ProviderRegistryError::ProviderDisabled { provider_id }
            | ProviderRegistryError::ActiveProviderCannotBeDisabled { provider_id } => {
                Self::ProviderDisabled { provider_id }
            }
            ProviderRegistryError::Proxy(
                source @ (ProxyRegistryError::Full
                | ProxyRegistryError::Exists { .. }
                | ProxyRegistryError::InUse { .. }
                | ProxyRegistryError::MaskedPassword(_)),
            ) => Self::Proxy { source },
            source @ (ProviderRegistryError::LocalAccountBinding
            | ProviderRegistryError::LocalAccountUnavailable) => Self::UpstreamProviderHttp {
                status: StatusCode::CONFLICT,
                openai_type: "invalid_request_error",
                openai_code: "local_account_conflict",
                anthropic_type: "invalid_request_error",
                message: source.to_string(),
            },
            source @ ProviderRegistryError::ClaudeCodeIsolation => Self::UpstreamProviderHttp {
                status: StatusCode::BAD_REQUEST,
                openai_type: "invalid_request_error",
                openai_code: "claude_code_isolation",
                anthropic_type: "invalid_request_error",
                message: source.to_string(),
            },
            source @ ProviderRegistryError::EndpointUnsupported { .. } => {
                Self::UpstreamProviderHttp {
                    status: StatusCode::BAD_REQUEST,
                    openai_type: "invalid_request_error",
                    openai_code: "endpoint_unsupported",
                    anthropic_type: "invalid_request_error",
                    message: source.to_string(),
                }
            }
            source @ (ProviderRegistryError::InstanceLimit
            | ProviderRegistryError::CorruptStateFile { .. }
            | ProviderRegistryError::ReadStateFile { .. }
            | ProviderRegistryError::DeleteStateDir { .. }
            | ProviderRegistryError::Proxy(ProxyRegistryError::StateFile(_))
            | ProviderRegistryError::Persist(_)) => Self::ProviderState { source },
        }
    }
}

/// The code of [`GatewayError::accounts_busy`].
const ACCOUNTS_BUSY: &str = "accounts_busy";

impl GatewayError {
    pub(crate) fn gateway_busy() -> Self {
        Self::UpstreamProviderHttp {
            status: StatusCode::SERVICE_UNAVAILABLE,
            openai_type: "server_error",
            openai_code: "gateway_busy",
            anthropic_type: "overloaded_error",
            message: "This gateway is at its memory or concurrency limit. Retry shortly.".into(),
        }
    }

    /// A route pool has as many accounts online as it may, and all of them are busy.
    pub(crate) fn accounts_busy(max: u8) -> Self {
        Self::UpstreamProviderHttp {
            status: StatusCode::SERVICE_UNAVAILABLE,
            openai_type: "server_error",
            openai_code: ACCOUNTS_BUSY,
            anthropic_type: "overloaded_error",
            message: format!(
                "The route keeps at most {max} of its accounts online, and they are busy. Retry shortly, or raise max_online."
            ),
        }
    }

    #[must_use]
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::PayloadTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::ProviderDisabled { .. }
            | Self::PreviousResponseNotFound { .. }
            | Self::InvalidBody { .. }
            | Self::Protocol { .. } => StatusCode::BAD_REQUEST,
            Self::Acp { source } => Self::acp_status(source),
            Self::SharedAcp { source } => Self::acp_status(source),
            Self::UpstreamProviderHttp { status, .. } => *status,
            Self::ProviderState { .. } => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Proxy { source } => proxy_status(source),
            Self::Route(err) => route_status(err),
        }
    }

    /// HTTP status code for Anthropic `/v1/messages` responses.
    ///
    /// Exhausted account quota and empty upstream responses map to `400 Bad Request`
    /// (`invalid_request_error`) so `@anthropic-ai/sdk` and Claude Code halt immediately
    /// and display the diagnostic message rather than entering multi-attempt retry loops.
    #[must_use]
    pub fn anthropic_status_code(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::PayloadTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::ProviderDisabled { .. }
            | Self::PreviousResponseNotFound { .. }
            | Self::InvalidBody { .. }
            | Self::Protocol { .. } => StatusCode::BAD_REQUEST,
            Self::Acp { source } => Self::acp_anthropic_status(source),
            Self::SharedAcp { source } => Self::acp_anthropic_status(source),
            Self::UpstreamProviderHttp { status, .. } => *status,
            Self::ProviderState { .. } => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Proxy { source } => proxy_status(source),
            Self::Route(err) => route_status(err),
        }
    }

    fn acp_status(source: &AcpError) -> StatusCode {
        match source {
            AcpError::ContextLengthExceeded { .. } => StatusCode::BAD_REQUEST,
            AcpError::TurnTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
            AcpError::SpawnProcess { source, .. }
                if source.kind() == std::io::ErrorKind::WouldBlock =>
            {
                StatusCode::SERVICE_UNAVAILABLE
            }
            AcpError::UpstreamRateLimited { .. } | AcpError::UpstreamQuotaExhausted { .. } => {
                StatusCode::TOO_MANY_REQUESTS
            }
            AcpError::UpstreamFailed {
                class: ErrorClass::InvalidRequest,
                ..
            } => StatusCode::BAD_REQUEST,
            AcpError::UpstreamFailed {
                class: ErrorClass::ModelUnavailable,
                ..
            } => StatusCode::NOT_FOUND,
            AcpError::UpstreamAgentTerminated { .. }
            | AcpError::LocalContinuationLimit { .. }
            | AcpError::CorruptedToolCallStream { .. }
            | AcpError::UnclosedToolCallStream { .. }
            | AcpError::EmptyUpstreamResponse { .. }
            | AcpError::Cancelled
            | AcpError::SpawnProcess { .. }
            | AcpError::NotIsolated { .. }
            | AcpError::ProcessGroup { .. }
            | AcpError::MissingStdioPipe { .. }
            | AcpError::TransportClosed
            | AcpError::LineCodec { .. }
            | AcpError::EncodeJson { .. }
            | AcpError::DecodeJson { .. }
            | AcpError::Rpc { .. }
            | AcpError::AgentNotInstalled { .. }
            | AcpError::UpstreamFailed { .. } => StatusCode::BAD_GATEWAY,
        }
    }

    fn acp_anthropic_status(source: &AcpError) -> StatusCode {
        match source {
            AcpError::ContextLengthExceeded { .. } => StatusCode::BAD_REQUEST,
            AcpError::TurnTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
            AcpError::SpawnProcess { source, .. }
                if source.kind() == std::io::ErrorKind::WouldBlock =>
            {
                StatusCode::SERVICE_UNAVAILABLE
            }
            AcpError::UpstreamRateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            AcpError::UpstreamQuotaExhausted { .. } | AcpError::EmptyUpstreamResponse { .. } => {
                StatusCode::BAD_REQUEST
            }
            AcpError::UpstreamFailed {
                class: ErrorClass::InvalidRequest,
                ..
            } => StatusCode::BAD_REQUEST,
            AcpError::UpstreamFailed {
                class: ErrorClass::ModelUnavailable,
                ..
            } => StatusCode::NOT_FOUND,
            AcpError::UpstreamAgentTerminated { .. }
            | AcpError::LocalContinuationLimit { .. }
            | AcpError::CorruptedToolCallStream { .. }
            | AcpError::UnclosedToolCallStream { .. }
            | AcpError::Cancelled
            | AcpError::SpawnProcess { .. }
            | AcpError::NotIsolated { .. }
            | AcpError::ProcessGroup { .. }
            | AcpError::MissingStdioPipe { .. }
            | AcpError::TransportClosed
            | AcpError::LineCodec { .. }
            | AcpError::EncodeJson { .. }
            | AcpError::DecodeJson { .. }
            | AcpError::Rpc { .. }
            | AcpError::AgentNotInstalled { .. }
            | AcpError::UpstreamFailed { .. } => StatusCode::BAD_GATEWAY,
        }
    }

    #[must_use]
    pub fn stable_kind(&self) -> (&'static str, &'static str) {
        match self {
            Self::Unauthorized => ("authentication_error", "invalid_api_key"),
            Self::PayloadTooLarge { .. } => ("invalid_request_error", "request_too_large"),
            Self::NotFound { .. } => ("not_found_error", "not_found"),
            Self::ProviderDisabled { .. } => ("invalid_request_error", "provider_disabled"),
            Self::PreviousResponseNotFound { .. } => {
                ("invalid_request_error", "previous_response_not_found")
            }
            Self::InvalidBody { .. } => ("invalid_request_error", "invalid_request"),
            Self::Protocol { source } => {
                if source.context_overflow_bytes().is_some() {
                    ("invalid_request_error", "context_length_exceeded")
                } else {
                    ("invalid_request_error", "invalid_request")
                }
            }
            Self::Acp { source } => Self::acp_kind(source),
            Self::SharedAcp { source } => Self::acp_kind(source),
            Self::UpstreamProviderHttp {
                openai_type,
                openai_code,
                ..
            } => (*openai_type, *openai_code),
            Self::ProviderState { .. } => ("api_error", "provider_state_error"),
            Self::Proxy { source } => proxy_kind(source),
            Self::Route(err) => route_kind(err),
        }
    }

    /// Anthropic wire `error.type` string for HTTP JSON envelopes and SSE `event: error` frames.
    #[must_use]
    pub fn anthropic_error_type(&self) -> &'static str {
        match self {
            Self::Unauthorized => "authentication_error",
            Self::PayloadTooLarge { .. } => "request_too_large",
            Self::NotFound { .. } => "not_found_error",
            Self::ProviderDisabled { .. }
            | Self::PreviousResponseNotFound { .. }
            | Self::InvalidBody { .. }
            | Self::Protocol { .. } => "invalid_request_error",
            Self::Proxy { source } => proxy_kind(source).0,
            Self::Acp { source } => Self::acp_anthropic_error_type(source),
            Self::SharedAcp { source } => Self::acp_anthropic_error_type(source),
            Self::UpstreamProviderHttp { anthropic_type, .. } => anthropic_type,
            Self::ProviderState { .. } => "api_error",
            Self::Route(err) => route_kind(err).0,
        }
    }

    const fn acp_kind(source: &AcpError) -> (&'static str, &'static str) {
        match source {
            AcpError::ContextLengthExceeded { .. } => {
                ("invalid_request_error", "context_length_exceeded")
            }
            AcpError::TurnTimeout { .. } => ("api_error", "upstream_timeout"),
            AcpError::UpstreamRateLimited { .. } => ("rate_limit_error", "rate_limit_exceeded"),
            AcpError::UpstreamQuotaExhausted { .. } => ("insufficient_quota", "insufficient_quota"),
            AcpError::UpstreamAgentTerminated { .. }
            | AcpError::CorruptedToolCallStream { .. }
            | AcpError::UnclosedToolCallStream { .. } => ("api_error", "upstream_agent_error"),
            AcpError::LocalContinuationLimit { .. } => ("api_error", "local_continuation_limit"),
            AcpError::EmptyUpstreamResponse { .. } => ("api_error", "empty_upstream_response"),
            AcpError::Rpc { .. } | AcpError::AgentNotInstalled { .. } => {
                ("api_error", "acp_rpc_error")
            }
            AcpError::UpstreamFailed { class, .. } => match class {
                ErrorClass::InvalidRequest => ("invalid_request_error", "upstream_rejected"),
                ErrorClass::ModelUnavailable => ("not_found_error", "model_not_found"),
                ErrorClass::AuthFailed => ("api_error", "upstream_auth_failed"),
                ErrorClass::UpstreamUnavailable => ("api_error", "upstream_unavailable"),
                ErrorClass::Connection => ("api_error", "upstream_connection_error"),
                _ => ("api_error", "upstream_error"),
            },
            AcpError::SpawnProcess { .. }
            | AcpError::NotIsolated { .. }
            | AcpError::ProcessGroup { .. }
            | AcpError::MissingStdioPipe { .. }
            | AcpError::TransportClosed
            | AcpError::LineCodec { .. }
            | AcpError::EncodeJson { .. }
            | AcpError::DecodeJson { .. }
            | AcpError::Cancelled => ("api_error", "acp_transport_error"),
        }
    }

    const fn acp_anthropic_error_type(source: &AcpError) -> &'static str {
        match source {
            AcpError::ContextLengthExceeded { .. } => "invalid_request_error",
            AcpError::UpstreamRateLimited { .. } => "rate_limit_error",
            AcpError::UpstreamQuotaExhausted { .. } | AcpError::EmptyUpstreamResponse { .. } => {
                "invalid_request_error"
            }
            AcpError::UpstreamFailed {
                class: ErrorClass::InvalidRequest,
                ..
            } => "invalid_request_error",
            AcpError::UpstreamFailed {
                class: ErrorClass::ModelUnavailable,
                ..
            } => "not_found_error",
            AcpError::TurnTimeout { .. }
            | AcpError::UpstreamAgentTerminated { .. }
            | AcpError::LocalContinuationLimit { .. }
            | AcpError::CorruptedToolCallStream { .. }
            | AcpError::UnclosedToolCallStream { .. }
            | AcpError::Rpc { .. }
            | AcpError::AgentNotInstalled { .. }
            | AcpError::UpstreamFailed { .. }
            | AcpError::SpawnProcess { .. }
            | AcpError::NotIsolated { .. }
            | AcpError::ProcessGroup { .. }
            | AcpError::MissingStdioPipe { .. }
            | AcpError::TransportClosed
            | AcpError::LineCodec { .. }
            | AcpError::EncodeJson { .. }
            | AcpError::DecodeJson { .. }
            | AcpError::Cancelled => "api_error",
        }
    }

    /// Returns `Some((used_tokens, max_tokens))` when this error represents a context-window
    /// overflow so OpenAI Codex (`context_length_exceeded`) and Anthropic Claude Code
    /// (`prompt is too long: N tokens > M maximum`) can trigger automatic reactive compaction.
    #[must_use]
    pub fn context_overflow_tokens(&self) -> Option<(u64, u64)> {
        match self {
            Self::Protocol { source } => {
                let bytes = source.context_overflow_bytes()?;
                let max_tokens = liftgate_types::model::GEMINI_DEFAULT_WINDOW;
                let used_tokens = ((bytes as u64) / 4).max(max_tokens + 1);
                Some((used_tokens, max_tokens))
            }
            Self::Acp { source } => Self::acp_context_overflow_tokens(source),
            Self::SharedAcp { source } => Self::acp_context_overflow_tokens(source),
            Self::Unauthorized
            | Self::PayloadTooLarge { .. }
            | Self::NotFound { .. }
            | Self::ProviderDisabled { .. }
            | Self::PreviousResponseNotFound { .. }
            | Self::InvalidBody { .. }
            | Self::UpstreamProviderHttp { .. }
            | Self::ProviderState { .. }
            | Self::Proxy { .. }
            | Self::Route(_) => None,
        }
    }

    /// How long the upstream asked to be left alone (`Retry-After`), when it said.
    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        let source: &AcpError = match self {
            Self::Acp { source } => source,
            Self::SharedAcp { source } => source,
            _ => return None,
        };
        match source {
            AcpError::UpstreamRateLimited { retry_after_ms, .. }
            | AcpError::UpstreamQuotaExhausted { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        }
    }

    /// The upstream refused only the served model, so routing cools that model alone.
    #[must_use]
    pub fn model_only(&self) -> bool {
        match self {
            Self::Acp { source } => source.model_only(),
            Self::SharedAcp { source } => source.model_only(),
            _ => false,
        }
    }

    /// The class of this failure as routing sees it, judged from typed errors only: what a
    /// route graph's conditions match. `None` for failures that are the caller's or the
    /// gateway's own.
    #[must_use]
    pub fn error_class(&self) -> Option<ErrorClass> {
        match self {
            Self::Acp { source } => acp_error_class(source),
            Self::SharedAcp { source } => acp_error_class(source),
            Self::UpstreamProviderHttp {
                status,
                openai_code,
                ..
            } => Some(match (*status, *openai_code) {
                (_, "upstream_transport_error") => ErrorClass::Connection,
                // The account was never asked: this says nothing about it.
                (_, ACCOUNTS_BUSY) => return None,
                (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _) => ErrorClass::AuthFailed,
                (StatusCode::PAYMENT_REQUIRED, _) => ErrorClass::QuotaExhausted,
                (StatusCode::TOO_MANY_REQUESTS, _) => ErrorClass::RateLimited,
                (StatusCode::NOT_FOUND, _) => ErrorClass::ModelUnavailable,
                (StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY, _) => {
                    ErrorClass::InvalidRequest
                }
                (s, _) if s.is_server_error() => ErrorClass::UpstreamUnavailable,
                _ => return None,
            }),
            Self::Unauthorized
            | Self::PayloadTooLarge { .. }
            | Self::NotFound { .. }
            | Self::ProviderDisabled { .. }
            | Self::PreviousResponseNotFound { .. }
            | Self::InvalidBody { .. }
            | Self::Protocol { .. }
            | Self::ProviderState { .. }
            | Self::Proxy { .. }
            | Self::Route(_) => None,
        }
    }

    fn acp_context_overflow_tokens(source: &AcpError) -> Option<(u64, u64)> {
        match source {
            AcpError::ContextLengthExceeded { model, .. } => {
                let (max_tokens, _) = liftgate_types::model::context_limits(model);
                Some((max_tokens + 1, max_tokens))
            }
            AcpError::SpawnProcess { .. }
            | AcpError::NotIsolated { .. }
            | AcpError::ProcessGroup { .. }
            | AcpError::MissingStdioPipe { .. }
            | AcpError::TransportClosed
            | AcpError::LineCodec { .. }
            | AcpError::EncodeJson { .. }
            | AcpError::DecodeJson { .. }
            | AcpError::Rpc { .. }
            | AcpError::AgentNotInstalled { .. }
            | AcpError::UpstreamFailed { .. }
            | AcpError::TurnTimeout { .. }
            | AcpError::UpstreamRateLimited { .. }
            | AcpError::UpstreamQuotaExhausted { .. }
            | AcpError::UpstreamAgentTerminated { .. }
            | AcpError::LocalContinuationLimit { .. }
            | AcpError::CorruptedToolCallStream { .. }
            | AcpError::UnclosedToolCallStream { .. }
            | AcpError::EmptyUpstreamResponse { .. }
            | AcpError::Cancelled => None,
        }
    }

    #[must_use]
    pub fn openai_param(&self) -> Option<&'static str> {
        if matches!(self, Self::PreviousResponseNotFound { .. }) {
            Some("previous_response_id")
        } else if self.context_overflow_tokens().is_some() {
            Some("input")
        } else {
            None
        }
    }

    #[must_use]
    pub fn client_message(&self) -> String {
        match self {
            Self::Unauthorized => "Invalid or missing API key.".to_owned(),
            Self::PayloadTooLarge { max_bytes } => {
                format!("Request body exceeds maximum allowed size ({max_bytes} bytes).")
            }
            Self::NotFound { resource } => format!("Resource `{resource}` was not found."),
            Self::ProviderDisabled { provider_id } => format!(
                "Provider `{provider_id}` is disabled. Enable it with `lg provider enable {provider_id}`."
            ),
            Self::PreviousResponseNotFound { response_id } => {
                format!("Previous response with id '{response_id}' not found.")
            }
            Self::InvalidBody { source } => match source {
                RequestBodyError::MalformedJson { source: json_err } => {
                    format!("Malformed JSON request body: {json_err}")
                }
                RequestBodyError::InvalidContentLength
                | RequestBodyError::ReadTimeout
                | RequestBodyError::ReadFrame { .. }
                | RequestBodyError::ExceededContentLength
                | RequestBodyError::ContentLengthMismatch => format_error_chain(source),
            },
            Self::Protocol { source } => format_error_chain(source),
            Self::Acp { source } => format_error_chain(source),
            Self::SharedAcp { source } => format_error_chain(source.as_ref()),
            Self::UpstreamProviderHttp { message, .. } => message.clone(),
            Self::ProviderState { source } => format_error_chain(source),
            Self::Proxy { source } => format_error_chain(source),
            Self::Route(err) => format!("{err}."),
        }
    }

    /// Standard OpenAI wire message (`Your input exceeds the context window of this model...`)
    /// recognized by OpenAI Codex (`codex-rs`) for automatic reactive context compaction.
    #[must_use]
    pub fn openai_client_message(&self) -> String {
        if self.context_overflow_tokens().is_some() {
            "Your input exceeds the context window of this model. Please adjust your input and try again."
                .to_owned()
        } else {
            self.client_message()
        }
    }

    /// Standard Anthropic wire message (`prompt is too long: N tokens > M maximum`) recognized
    /// by Claude Code (`cc`) for automatic reactive context compaction.
    #[must_use]
    pub fn anthropic_client_message(&self) -> String {
        if let Some((used_tokens, max_tokens)) = self.context_overflow_tokens() {
            format!("prompt is too long: {used_tokens} tokens > {max_tokens} maximum")
        } else {
            self.client_message()
        }
    }

    #[must_use]
    pub fn into_openai_response(self) -> Response {
        tracing::error!(error = ?self, "OpenAI endpoint request failed");
        let status = self.status_code();
        let (error_type, code) = self.stable_kind();
        let param = self.openai_param().map(str::to_owned);
        let body = OpenAiErrorEnvelope {
            error: OpenAiErrorBody {
                message: self.openai_client_message(),
                error_type,
                code,
                param,
            },
        };
        self.with_retry_after((status, Json(body)).into_response())
    }

    #[must_use]
    pub fn into_anthropic_response(self) -> Response {
        tracing::error!(error = ?self, "Anthropic endpoint request failed");
        let status = self.anthropic_status_code();
        let error_type = self.anthropic_error_type();
        let body = AnthropicErrorEnvelope {
            envelope_type: "error",
            error: AnthropicErrorBody {
                error_type,
                message: self.anthropic_client_message(),
            },
        };
        self.with_retry_after((status, Json(body)).into_response())
    }

    fn with_retry_after(&self, mut response: Response) -> Response {
        if response.status() == StatusCode::TOO_MANY_REQUESTS
            && let Some(ms) = self.retry_after_ms().filter(|ms| *ms > 0)
        {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, ms.div_ceil(1000).into());
        }
        response
    }
}

/// The class of an upstream ACP failure as routing sees it.
#[must_use]
pub fn acp_error_class(source: &AcpError) -> Option<ErrorClass> {
    match source {
        AcpError::UpstreamQuotaExhausted { .. } => Some(ErrorClass::QuotaExhausted),
        AcpError::UpstreamRateLimited { .. } => Some(ErrorClass::RateLimited),
        AcpError::ContextLengthExceeded { .. } => Some(ErrorClass::ContextOverflow),
        AcpError::TurnTimeout { .. } => Some(ErrorClass::Timeout),
        AcpError::SpawnProcess { .. }
        | AcpError::NotIsolated { .. }
        | AcpError::ProcessGroup { .. }
        | AcpError::MissingStdioPipe { .. }
        | AcpError::TransportClosed
        | AcpError::UpstreamAgentTerminated { .. } => Some(ErrorClass::Connection),
        AcpError::CorruptedToolCallStream { .. }
        | AcpError::UnclosedToolCallStream { .. }
        | AcpError::EmptyUpstreamResponse { .. }
        | AcpError::LineCodec { .. }
        | AcpError::EncodeJson { .. }
        | AcpError::DecodeJson { .. } => Some(ErrorClass::Protocol),
        AcpError::UpstreamFailed { class, .. } => Some(*class),
        AcpError::AgentNotInstalled { .. } => Some(ErrorClass::Connection),
        // ACP's "authentication required": the agent is signed out (the gateway's own errors
        // name no ACP method).
        AcpError::Rpc {
            method:
                "initialize" | "authenticate" | "session/new" | "session/load" | "session/prompt",
            code: ACP_AUTH_REQUIRED,
            ..
        } => Some(ErrorClass::AuthFailed),
        AcpError::Rpc { .. } | AcpError::LocalContinuationLimit { .. } | AcpError::Cancelled => {
            None
        }
    }
}

/// ACP's error code for "authentication required".
const ACP_AUTH_REQUIRED: i64 = -32000;
