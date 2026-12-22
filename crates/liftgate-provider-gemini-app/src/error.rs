//! Typed runtime errors, classified for route-graph failover and cooldowns from codes alone —
//! never from upstream message text.

use liftgate_gemini_app_auth::{CookieError, ORIGIN};
use liftgate_gemini_app_proto::{Refusal, ReplyError};
use liftgate_http_transport::error::PlatformApiError;
use liftgate_provider_chat::ChatError;
use liftgate_route_graph::ErrorClass;
use liftgate_spill::HistoryError;

/// Why a Gemini App call or turn failed.
#[derive(Debug, thiserror::Error)]
pub enum GeminiAppRuntimeError {
    #[error("Gemini App instance `{instance_id}` can only use {ORIGIN}")]
    UntrustedEndpoint { instance_id: String },
    #[error("Gemini App instance `{instance_id}` has no session cookie")]
    MissingCookie { instance_id: String },
    #[error("Gemini App instance `{instance_id}` has an unusable session cookie")]
    InvalidCookie {
        instance_id: String,
        #[source]
        source: CookieError,
    },
    #[error(
        "Gemini App instance `{instance_id}` has an invalid `model`; expected `id`, `capacity_tail` and `model_number`"
    )]
    InvalidModel { instance_id: String },
    /// The page is served signed out as well, with a success status and no token.
    #[error("Gemini App is signed out{}. Sign in again with a fresh cookie", refused_with(*.status))]
    SignedOut { status: u16 },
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
    #[error("Gemini App gave no complete answer")]
    Reply(#[from] ReplyError),
    #[error("Gemini App's reply has no text and no tool call")]
    EmptyReply,
    #[error(
        "Gemini App returned {reason} after a format correction. No client calls from the invalid batch ran"
    )]
    InvalidToolBatch { reason: &'static str },
    #[error("Gemini App kept calling local tools without a final answer or a client call")]
    LocalToolLimit,
    #[error("Gemini App could not prepare the history excerpt")]
    History(#[from] HistoryError),
    #[error("Gemini App turn timed out after {elapsed_ms} ms")]
    Timeout { elapsed_ms: u64 },
}

fn refused_with(status: u16) -> String {
    if status < 300 {
        String::new()
    } else {
        format!(" (HTTP {status})")
    }
}

impl GeminiAppRuntimeError {
    /// What an HTTP status other than 2xx means. A signed-out browser is redirected to sign in.
    pub(crate) const fn from_status(status: u16, retry_after_ms: Option<u64>) -> Self {
        match status {
            300..=399 | 401 | 403 => Self::SignedOut { status },
            _ => Self::Http {
                status,
                retry_after_ms,
            },
        }
    }

    /// Whether a cached page token may be to blame. The service turned the request away before
    /// it answered, so sending it once more with a new token is safe.
    pub(crate) const fn may_be_stale_page(&self) -> bool {
        matches!(
            self,
            Self::SignedOut { .. } | Self::Http { status: 400, .. }
        )
    }

    /// Whether continuing the same conversation could fail the same way, so that a retry is
    /// better off replaying the history into a new one.
    pub(crate) const fn blames_conversation(&self) -> bool {
        match self {
            Self::Http { status, .. } => matches!(*status, 400..=428 | 430..=499),
            Self::Reply(ReplyError::Refused(refusal)) => matches!(
                refusal,
                Refusal::ModelChanged | Refusal::ModelUnavailable | Refusal::Unknown(_)
            ),
            Self::EmptyReply | Self::InvalidToolBatch { .. } | Self::LocalToolLimit => true,
            Self::UntrustedEndpoint { .. }
            | Self::MissingCookie { .. }
            | Self::InvalidCookie { .. }
            | Self::InvalidModel { .. }
            | Self::SignedOut { .. }
            | Self::Transport { .. }
            | Self::Reply(ReplyError::Incomplete | ReplyError::Oversized)
            | Self::History(_)
            | Self::Timeout { .. } => false,
        }
    }
}

impl ChatError for GeminiAppRuntimeError {
    fn error_class(&self) -> ErrorClass {
        match self {
            Self::MissingCookie { .. } | Self::InvalidCookie { .. } | Self::SignedOut { .. } => {
                ErrorClass::AuthFailed
            }
            Self::UntrustedEndpoint { .. } | Self::InvalidModel { .. } => {
                ErrorClass::InvalidRequest
            }
            Self::Transport { source } => match source {
                PlatformApiError::Timeout { .. } => ErrorClass::Timeout,
                PlatformApiError::Protocol { .. } => ErrorClass::Protocol,
                _ => ErrorClass::Connection,
            },
            Self::Http { status, .. } => match *status {
                429 => ErrorClass::RateLimited,
                500..=599 => ErrorClass::UpstreamUnavailable,
                _ => ErrorClass::InvalidRequest,
            },
            Self::Reply(ReplyError::Refused(refusal)) => match refusal {
                Refusal::SignedOut => ErrorClass::AuthFailed,
                Refusal::UsageLimit => ErrorClass::QuotaExhausted,
                Refusal::AddressBlocked => ErrorClass::RateLimited,
                Refusal::ModelChanged | Refusal::ModelUnavailable => ErrorClass::ModelUnavailable,
                Refusal::Temporary | Refusal::Unknown(_) => ErrorClass::UpstreamUnavailable,
            },
            Self::History(HistoryError::NoRoom) => ErrorClass::ContextOverflow,
            Self::Reply(ReplyError::Incomplete | ReplyError::Oversized)
            | Self::EmptyReply
            | Self::InvalidToolBatch { .. }
            | Self::LocalToolLimit
            | Self::History(_) => ErrorClass::Protocol,
            Self::Timeout { .. } => ErrorClass::Timeout,
        }
    }

    fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::Http { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        }
    }

    fn is_turn_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }
}
