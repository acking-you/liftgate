//! Typed runtime errors for the Gemini App provider, classified for route-graph failover
//! and cooldowns from codes alone.

use liftgate_gemini_app_proto::error::FrameError;
use liftgate_gemini_app_proto::error::{AccountStatus, GeminiAppErrorCode};
use liftgate_http_transport::error::PlatformApiError;
use liftgate_route_graph::ErrorClass;

/// Why a Gemini App call or turn failed.
#[derive(Debug, thiserror::Error)]
pub enum GeminiAppRuntimeError {
    #[error("Gemini App sign-in is missing or expired")]
    Auth { detail: String },
    #[error("Gemini App instance `{instance_id}` has no valid endpoint")]
    InvalidEndpoint { instance_id: String },
    #[error("Gemini App instance `{instance_id}` has no credential")]
    MissingCredentials { instance_id: String },
    #[error("Gemini App could not be reached")]
    Transport {
        #[source]
        source: PlatformApiError,
    },
    #[error("Gemini App answered HTTP {status}")]
    Http {
        status: u16,
        retry_after_ms: Option<u64>,
    },
    #[error("Gemini App refused the request: {code:?}")]
    Refused { code: GeminiAppErrorCode },
    #[error("Gemini App stream is malformed")]
    Frame(#[from] FrameError),
    #[error("Gemini App reply ended without text or a tool call")]
    EmptyReply,
    #[error("Gemini App {stage} timed out after {elapsed_ms} ms")]
    Timeout {
        stage: &'static str,
        elapsed_ms: u64,
    },
    #[error("Gemini App returned an invalid tool batch: {reason}")]
    InvalidToolBatch { reason: &'static str },
    #[error("Gemini App account is not available: {status:?}")]
    AccountUnavailable { status: AccountStatus },
    #[error("Gemini App `{rpc}` reply was incomplete")]
    Incomplete { rpc: &'static str },
    #[error("Gemini App `{rpc}` stream ended without its end-of-stream frame")]
    StreamTruncated { rpc: &'static str },
    #[error("the client fell behind the Gemini App turn")]
    Backpressure,
}

impl GeminiAppRuntimeError {
    /// Classify this error for route-graph failover and cooldowns.
    #[must_use]
    pub const fn error_class(&self) -> ErrorClass {
        match self {
            Self::Auth { .. }
            | Self::MissingCredentials { .. }
            | Self::AccountUnavailable { .. } => ErrorClass::AuthFailed,
            Self::Refused { code } => match code {
                GeminiAppErrorCode::UsageLimitExceeded => ErrorClass::QuotaExhausted,
                GeminiAppErrorCode::IpBlocked => ErrorClass::RateLimited,
                GeminiAppErrorCode::ModelInconsistent | GeminiAppErrorCode::ModelHeaderInvalid => {
                    ErrorClass::ModelUnavailable
                }
                GeminiAppErrorCode::Temporary | GeminiAppErrorCode::Other(_) => {
                    ErrorClass::UpstreamUnavailable
                }
            },
            Self::Http { status, .. } => match *status {
                429 => ErrorClass::RateLimited,
                401 | 403 => ErrorClass::AuthFailed,
                500..=599 => ErrorClass::UpstreamUnavailable,
                _ => ErrorClass::InvalidRequest,
            },
            Self::Transport { .. } => ErrorClass::Connection,
            Self::Timeout { .. } => ErrorClass::Timeout,
            Self::Frame(_)
            | Self::Incomplete { .. }
            | Self::StreamTruncated { .. }
            | Self::EmptyReply
            | Self::InvalidToolBatch { .. } => ErrorClass::Protocol,
            Self::InvalidEndpoint { .. } => ErrorClass::InvalidRequest,
            Self::Backpressure => ErrorClass::UpstreamUnavailable,
        }
    }

    /// Server-requested retry delay in milliseconds, if any.
    #[must_use]
    pub const fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::Http { retry_after_ms, .. } => *retry_after_ms,
            Self::Auth { .. }
            | Self::InvalidEndpoint { .. }
            | Self::MissingCredentials { .. }
            | Self::Transport { .. }
            | Self::Refused { .. }
            | Self::Frame(_)
            | Self::EmptyReply
            | Self::Timeout { .. }
            | Self::InvalidToolBatch { .. }
            | Self::AccountUnavailable { .. }
            | Self::Incomplete { .. }
            | Self::StreamTruncated { .. }
            | Self::Backpressure => None,
        }
    }
}
