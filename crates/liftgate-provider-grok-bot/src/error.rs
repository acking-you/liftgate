//! Typed runtime errors, classified for route-graph failover, cooldowns and the quota view from
//! codes alone — never from upstream message text.

use liftgate_grok_bot_auth::GrokBotAuthError;
use liftgate_grok_bot_proto::{
    ConnectError, ConnectErrorCode, FrameError,
    messages::{
        AttachmentUploadRefusal, ErrorDetailsCode, SandAccessBlockReason, SandAccessState,
        TurnFailureCode,
    },
};
use liftgate_http_transport::error::PlatformApiError;
use liftgate_route_graph::ErrorClass;
use liftgate_types::quota::{QuotaFailure, QuotaFailureKind};

/// Why a Grok Bot call or turn failed.
#[derive(Debug, thiserror::Error)]
pub enum GrokBotRuntimeError {
    #[error("Grok Bot sign-in failed")]
    Auth {
        #[from]
        source: GrokBotAuthError,
    },
    #[error("Grok Bot instance `{instance_id}` has no valid endpoint")]
    InvalidEndpoint { instance_id: String },
    #[error("Grok Bot `{rpc}` could not be reached")]
    Transport {
        rpc: &'static str,
        #[source]
        source: PlatformApiError,
    },
    #[error("Grok Bot `{rpc}` failed")]
    Rpc {
        rpc: &'static str,
        #[source]
        source: ConnectError,
    },
    #[error("Grok Bot `{rpc}` answered with an invalid message")]
    Decode {
        rpc: &'static str,
        #[source]
        source: prost::DecodeError,
    },
    #[error("Grok Bot `{rpc}` stream is malformed")]
    Frame {
        rpc: &'static str,
        #[source]
        source: FrameError,
    },
    #[error("Grok Bot `{rpc}` stream ended without its end-of-stream frame")]
    StreamTruncated { rpc: &'static str },
    #[error("Grok Bot transcript entry is not valid JSON")]
    Transcript {
        #[source]
        source: serde_json::Error,
    },
    #[error("Grok Bot answered `{rpc}` without {missing}")]
    Incomplete {
        rpc: &'static str,
        missing: &'static str,
    },
    #[error("Grok Bot refused the message ({failure_code})")]
    Refused {
        kind: RefusalKind,
        failure_code: String,
    },
    #[error("Grok Bot turn failed ({code:?})")]
    TurnFailed {
        code: TurnFailureCode,
        detail: Option<ErrorDetailsCode>,
    },
    #[error("Grok Bot is not available for this account: {reason}")]
    AccessDenied {
        state: SandAccessState,
        block_reason: SandAccessBlockReason,
        reason: String,
    },
    #[error("Grok Bot refused attachment `{file_name}` ({refusal:?})")]
    AttachmentRefused {
        file_name: String,
        refusal: AttachmentUploadRefusal,
    },
    #[error("attachment {index} is not valid base64")]
    AttachmentBase64 {
        index: usize,
        #[source]
        source: base64::DecodeError,
    },
    #[error("Grok Bot {stage} timed out after {elapsed_ms} ms")]
    Timeout {
        stage: &'static str,
        elapsed_ms: u64,
    },
    #[error("the client fell behind the Grok Bot turn")]
    Backpressure,
    #[error("Grok Bot did not confirm a tool answer")]
    ToolAnswerUnconfirmed,
    #[error("Grok Bot's transcript of the turn was interrupted (stream reconnect or reset)")]
    TranscriptLost,
    #[error("Grok Bot instance `{instance_id}` stopped")]
    Stopped { instance_id: String },
}

/// What a `SendGrokBotUserMessage` refusal's `failure_code` means, parsed at the boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalKind {
    RateLimited,
    QuotaExhausted,
    ModelUnavailable,
    AuthFailed,
    ContextOverflow,
    Timeout,
    InvalidRequest,
    Unavailable,
    Unknown,
}

impl RefusalKind {
    /// Parses a refusal's wire code (`FREE_TIER_BUSY`, `usage-limit`, ...).
    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_uppercase().replace('-', "_").as_str() {
            "FREE_TIER_BUSY" | "RATE_LIMIT" | "RATE_LIMITED" | "TOO_MANY_REQUESTS"
            | "SLOW_POOL" => Self::RateLimited,
            "FREE_TIER_UPGRADE_REQUIRED"
            | "USAGE_LIMIT"
            | "USAGE_LIMIT_REACHED"
            | "FREE_USER_USAGE_LIMIT"
            | "PRO_USER_USAGE_LIMIT"
            | "QUOTA_EXCEEDED"
            | "QUOTA_EXHAUSTED"
            | "UNPAID_INVOICE"
            | "PAYMENT_REQUIRED"
            | "SPEND_LIMIT_REACHED"
            | "RUN_LIMIT_REACHED" => Self::QuotaExhausted,
            "FREE_TIER_MODEL_REFUSED"
            | "MODEL_UNAVAILABLE"
            | "BAD_MODEL_NAME"
            | "MODEL_BLOCKED"
            | "MODEL_NO_LONGER_SUPPORTED"
            | "MAX_MODE_REQUIRED"
            | "PRO_USER_ONLY" => Self::ModelUnavailable,
            "TEAM_POLICY_UNAVAILABLE"
            | "TAILNET_BOX_REFUSED"
            | "TAILNET_VIEWER_BOX_REFUSED"
            | "UNAUTHENTICATED"
            | "UNAUTHORIZED"
            | "PERMISSION_DENIED"
            | "NOT_LOGGED_IN"
            | "AUTH_TOKEN_EXPIRED" => Self::AuthFailed,
            "CONVERSATION_TOO_LONG"
            | "CONTEXT_LENGTH_EXCEEDED"
            | "CONTEXT_OVERFLOW"
            | "PROMPT_TOO_LONG"
            | "MAX_TOKENS" => Self::ContextOverflow,
            "TIMEOUT" | "DEADLINE_EXCEEDED" => Self::Timeout,
            "PROVIDER_CONTENT_BLOCKED" | "INVALID_ARGUMENT" | "BAD_REQUEST" => Self::InvalidRequest,
            "BOX_UPDATING" | "INTERNAL" | "UNAVAILABLE" => Self::Unavailable,
            _ => Self::Unknown,
        }
    }

    const fn class(self) -> ErrorClass {
        match self {
            Self::RateLimited => ErrorClass::RateLimited,
            Self::QuotaExhausted => ErrorClass::QuotaExhausted,
            Self::ModelUnavailable => ErrorClass::ModelUnavailable,
            Self::AuthFailed => ErrorClass::AuthFailed,
            Self::ContextOverflow => ErrorClass::ContextOverflow,
            Self::Timeout => ErrorClass::Timeout,
            Self::InvalidRequest => ErrorClass::InvalidRequest,
            Self::Unavailable | Self::Unknown => ErrorClass::UpstreamUnavailable,
        }
    }
}

impl GrokBotRuntimeError {
    /// The route-graph class: what failover and cooldowns act on.
    #[must_use]
    pub fn error_class(&self) -> ErrorClass {
        match self {
            Self::Auth { source } => source.error_class(),
            Self::InvalidEndpoint { .. } => ErrorClass::InvalidRequest,
            Self::Transport { source, .. } => transport_class(source),
            Self::Rpc { source, .. } => connect_class(source),
            Self::Decode { .. }
            | Self::Frame { .. }
            | Self::StreamTruncated { .. }
            | Self::Transcript { .. }
            | Self::Incomplete { .. } => ErrorClass::Protocol,
            Self::Refused { kind, .. } => kind.class(),
            Self::TurnFailed { code, detail } => turn_failed_class(*code, *detail),
            Self::AccessDenied {
                state,
                block_reason,
                ..
            } => access_class(*state, *block_reason),
            Self::AttachmentRefused { refusal, .. } => attachment_class(*refusal),
            Self::AttachmentBase64 { .. } => ErrorClass::InvalidRequest,
            Self::Timeout { .. } => ErrorClass::Timeout,
            Self::Backpressure | Self::TranscriptLost | Self::Stopped { .. } => {
                ErrorClass::Connection
            }
            Self::ToolAnswerUnconfirmed => ErrorClass::UpstreamUnavailable,
        }
    }

    /// Whether upstream turned the request away without acting on it (a refusal, a rate or
    /// quota limit, a rejected sign-in), so the bot it was for is as it was.
    pub(crate) fn turned_away(&self) -> bool {
        match self {
            Self::Refused { .. } | Self::Auth { .. } | Self::AccessDenied { .. } => true,
            Self::Rpc { .. } => matches!(
                self.error_class(),
                ErrorClass::RateLimited | ErrorClass::QuotaExhausted | ErrorClass::AuthFailed
            ),
            _ => false,
        }
    }

    /// How long upstream asked us to wait, from an HTTP `Retry-After` only.
    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::Auth { source } => source.retry_after_ms(),
            Self::Transport { source, .. } => match source {
                PlatformApiError::RateLimited { retry_after_ms, .. } => *retry_after_ms,
                PlatformApiError::MissingCredentials { .. }
                | PlatformApiError::InvalidUrl { .. }
                | PlatformApiError::AuthenticationFailed { .. }
                | PlatformApiError::QuotaExhausted { .. }
                | PlatformApiError::InvalidRequest { .. }
                | PlatformApiError::ContextLengthExceeded { .. }
                | PlatformApiError::NotFound { .. }
                | PlatformApiError::UpstreamServer { .. }
                | PlatformApiError::Transport { .. }
                | PlatformApiError::Timeout { .. }
                | PlatformApiError::Protocol { .. } => None,
            },
            Self::Rpc { source, .. } => source.retry_after_ms,
            Self::InvalidEndpoint { .. }
            | Self::Decode { .. }
            | Self::Frame { .. }
            | Self::StreamTruncated { .. }
            | Self::Transcript { .. }
            | Self::Incomplete { .. }
            | Self::Refused { .. }
            | Self::TurnFailed { .. }
            | Self::AccessDenied { .. }
            | Self::AttachmentRefused { .. }
            | Self::AttachmentBase64 { .. }
            | Self::Timeout { .. }
            | Self::Backpressure
            | Self::ToolAnswerUnconfirmed
            | Self::TranscriptLost
            | Self::Stopped { .. } => None,
        }
    }

    /// The failure the quota view shows: a stable kind and a fixed message, never upstream text.
    #[must_use]
    pub fn quota_failure(&self) -> QuotaFailure {
        let unsupported = matches!(self, Self::Rpc { source, .. }
            if source.http_status == Some(402) || source.code == ConnectErrorCode::Unimplemented);
        let (kind, message) = if unsupported {
            (
                QuotaFailureKind::Unsupported,
                "Grok Bot plan quota is not available for this account",
            )
        } else {
            match self.error_class() {
                ErrorClass::AuthFailed => (
                    QuotaFailureKind::SignedOut,
                    "Grok Bot is not signed in or its Cursor session expired",
                ),
                ErrorClass::Timeout | ErrorClass::SlowStart => {
                    (QuotaFailureKind::Timeout, "Grok Bot quota query timed out")
                }
                ErrorClass::Protocol => (
                    QuotaFailureKind::Malformed,
                    "Grok Bot returned an unreadable quota answer",
                ),
                ErrorClass::QuotaExhausted
                | ErrorClass::RateLimited
                | ErrorClass::ContextOverflow
                | ErrorClass::InvalidRequest
                | ErrorClass::ModelUnavailable
                | ErrorClass::UpstreamUnavailable
                | ErrorClass::Connection
                | ErrorClass::Any
                | ErrorClass::Unknown => (
                    QuotaFailureKind::Upstream,
                    "Grok Bot quota service returned an error",
                ),
            }
        };
        QuotaFailure {
            kind,
            message: message.to_owned(),
        }
    }
}

fn transport_class(err: &PlatformApiError) -> ErrorClass {
    match err {
        PlatformApiError::MissingCredentials { .. }
        | PlatformApiError::AuthenticationFailed { .. } => ErrorClass::AuthFailed,
        PlatformApiError::RateLimited { .. } => ErrorClass::RateLimited,
        PlatformApiError::QuotaExhausted { .. } => ErrorClass::QuotaExhausted,
        PlatformApiError::InvalidUrl { .. } | PlatformApiError::InvalidRequest { .. } => {
            ErrorClass::InvalidRequest
        }
        PlatformApiError::ContextLengthExceeded { .. } => ErrorClass::ContextOverflow,
        PlatformApiError::NotFound { .. } => ErrorClass::ModelUnavailable,
        PlatformApiError::UpstreamServer { .. } => ErrorClass::UpstreamUnavailable,
        PlatformApiError::Transport { .. } => ErrorClass::Connection,
        PlatformApiError::Timeout { .. } => ErrorClass::Timeout,
        PlatformApiError::Protocol { .. } => ErrorClass::Protocol,
    }
}

/// A specific `ErrorDetails` code wins; then the HTTP status; then a generic detail code;
/// then the Connect code.
fn connect_class(err: &ConnectError) -> ErrorClass {
    let mut generic = None;
    for detail in &err.details {
        let code = detail.error();
        let Some(class) = detail_class(code) else {
            continue;
        };
        if matches!(
            code,
            ErrorDetailsCode::Internal
                | ErrorDetailsCode::ProviderError
                | ErrorDetailsCode::BadRequest
                | ErrorDetailsCode::CustomMessage
        ) {
            generic.get_or_insert(class);
        } else {
            return class;
        }
    }
    match err.http_status {
        Some(401 | 403) => return ErrorClass::AuthFailed,
        Some(402) => return ErrorClass::QuotaExhausted,
        Some(408) => return ErrorClass::Timeout,
        Some(413 | 431) => return ErrorClass::ContextOverflow,
        Some(429) if err.code != ConnectErrorCode::ResourceExhausted => {
            return ErrorClass::RateLimited;
        }
        _ => {}
    }
    if let Some(class) = generic.filter(|_| err.code != ConnectErrorCode::ResourceExhausted) {
        return class;
    }
    match err.code {
        ConnectErrorCode::Unauthenticated | ConnectErrorCode::PermissionDenied => {
            ErrorClass::AuthFailed
        }
        ConnectErrorCode::ResourceExhausted => ErrorClass::RateLimited,
        ConnectErrorCode::DeadlineExceeded => ErrorClass::Timeout,
        ConnectErrorCode::NotFound | ConnectErrorCode::Unimplemented => {
            ErrorClass::ModelUnavailable
        }
        ConnectErrorCode::OutOfRange => ErrorClass::ContextOverflow,
        ConnectErrorCode::InvalidArgument
        | ConnectErrorCode::FailedPrecondition
        | ConnectErrorCode::AlreadyExists => ErrorClass::InvalidRequest,
        ConnectErrorCode::Canceled => ErrorClass::Connection,
        ConnectErrorCode::DataLoss => ErrorClass::Protocol,
        ConnectErrorCode::Unavailable
        | ConnectErrorCode::Internal
        | ConnectErrorCode::Aborted
        | ConnectErrorCode::Unknown => ErrorClass::UpstreamUnavailable,
    }
}

fn detail_class(code: ErrorDetailsCode) -> Option<ErrorClass> {
    use ErrorDetailsCode as C;
    Some(match code {
        C::FreeUserUsageLimit
        | C::ProUserUsageLimit
        | C::RunLimitReached
        | C::ResourceExhausted
        | C::FreeTierUpgradeRequired
        | C::UsagePricingRequired
        | C::UsagePricingRequiredChangeable => ErrorClass::QuotaExhausted,
        C::FreeUserRateLimitExceeded
        | C::ProUserRateLimitExceeded
        | C::OpenAiRateLimitExceeded
        | C::GenericRateLimitExceeded
        | C::Gpt4VisionPreviewRateLimit
        | C::ApiKeyRateLimit
        | C::Debounced
        | C::RateLimited
        | C::RateLimitedChangeable
        | C::SlowPool => ErrorClass::RateLimited,
        C::BadApiKey
        | C::NotLoggedIn
        | C::InvalidAuthId
        | C::NotHighEnoughPermissions
        | C::UserNotFound
        | C::AuthTokenNotFound
        | C::AuthTokenExpired
        | C::AgentRequiresLogin
        | C::Unauthorized
        | C::BadUserApiKey
        | C::AccountClosed
        | C::TenantRestrictionViolation
        | C::SuspiciousUsageBlocked => ErrorClass::AuthFailed,
        C::BadModelName
        | C::Deprecated
        | C::ModelBlocked
        | C::MaxModeRequired
        | C::ModelNoLongerSupported
        | C::ProUserOnly => ErrorClass::ModelUnavailable,
        C::MaxTokens | C::ClaudeImageTooLarge | C::ConversationTooLong => {
            ErrorClass::ContextOverflow
        }
        C::Timeout | C::ExtensionHostTimeout => ErrorClass::Timeout,
        C::NetworkError | C::UserAbortedRequest => ErrorClass::Connection,
        C::OpenAi | C::ProviderError | C::Internal => ErrorClass::UpstreamUnavailable,
        C::CustomMessage
        | C::OutdatedClient
        | C::FileNotFound
        | C::BadRequest
        | C::RepositoryIsNotInitialized
        | C::NotFound
        | C::GithubNoUserCredentials
        | C::GithubUserNoAccess
        | C::GithubAppNoAccess
        | C::GithubMultipleOwners
        | C::Custom
        | C::HooksBlocked
        | C::PricingWarning
        | C::UnsupportedRegion => ErrorClass::InvalidRequest,
        C::Unspecified => return None,
    })
}

/// A specific turn code wins; a generic one defers to the attached detail code.
fn turn_failed_class(code: TurnFailureCode, detail: Option<ErrorDetailsCode>) -> ErrorClass {
    use TurnFailureCode as T;
    match code {
        T::UsageLimit | T::UnpaidInvoice | T::FreeTierUpgradeRequired => ErrorClass::QuotaExhausted,
        T::RateLimit | T::FreeTierBusy => ErrorClass::RateLimited,
        T::FreeTierModelRefused => ErrorClass::ModelUnavailable,
        T::TeamPolicyUnavailable | T::TailnetBoxRefused | T::TailnetViewerBoxRefused => {
            ErrorClass::AuthFailed
        }
        T::Timeout => ErrorClass::Timeout,
        T::ProviderContentBlocked => ErrorClass::InvalidRequest,
        T::BoxUpdating => ErrorClass::UpstreamUnavailable,
        T::Internal | T::Unspecified => detail
            .and_then(detail_class)
            .unwrap_or(ErrorClass::UpstreamUnavailable),
    }
}

const fn access_class(state: SandAccessState, reason: SandAccessBlockReason) -> ErrorClass {
    use SandAccessBlockReason as R;
    if matches!(state, SandAccessState::PaymentRequired) {
        return ErrorClass::QuotaExhausted;
    }
    match reason {
        R::PaywallIndividual
        | R::PaywallTeamMember
        | R::PaywallTeamAdmin
        | R::FreeTrialAvailable => ErrorClass::QuotaExhausted,
        R::TeamPrivacyMode
        | R::TeamSetupRequired
        | R::TeamAccessRequired
        | R::NotOffered
        | R::UnderMinimumAge
        | R::FreeTierTrainingRequired
        | R::None
        | R::Unspecified => ErrorClass::AuthFailed,
    }
}

const fn attachment_class(refusal: AttachmentUploadRefusal) -> ErrorClass {
    use AttachmentUploadRefusal as A;
    match refusal {
        A::TooLarge | A::AgentFull => ErrorClass::ContextOverflow,
        A::NotAnImage | A::UnsupportedType | A::SizeMismatch | A::Incomplete => {
            ErrorClass::InvalidRequest
        }
        A::Expired | A::TargetChanged | A::Unspecified => ErrorClass::UpstreamUnavailable,
    }
}

#[cfg(test)]
mod tests {
    use liftgate_grok_bot_proto::messages::ErrorDetails;

    use super::*;

    fn rpc(
        code: ConnectErrorCode,
        status: Option<u16>,
        details: &[ErrorDetailsCode],
    ) -> GrokBotRuntimeError {
        GrokBotRuntimeError::Rpc {
            rpc: "test",
            source: ConnectError {
                code,
                message: "usage limit reached".into(),
                http_status: status,
                retry_after_ms: None,
                details: details
                    .iter()
                    .map(|&c| ErrorDetails {
                        error: c.into(),
                        details: None,
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn classifies_from_codes_never_from_message_text() {
        use ConnectErrorCode as C;
        use ErrorDetailsCode as D;
        // A specific detail beats the status and the code.
        assert_eq!(
            rpc(C::ResourceExhausted, Some(429), &[D::ProUserUsageLimit]).error_class(),
            ErrorClass::QuotaExhausted
        );
        // "usage limit" in the message changes nothing.
        assert_eq!(
            rpc(C::ResourceExhausted, None, &[]).error_class(),
            ErrorClass::RateLimited
        );
        assert_eq!(
            rpc(C::InvalidArgument, None, &[]).error_class(),
            ErrorClass::InvalidRequest
        );
        assert_eq!(
            rpc(C::Unknown, Some(401), &[D::Internal]).error_class(),
            ErrorClass::AuthFailed
        );
        let quota = rpc(C::Unimplemented, Some(404), &[]).quota_failure();
        assert_eq!(quota.kind, QuotaFailureKind::Unsupported);
        assert!(!quota.message.contains("usage limit"));
    }
}
