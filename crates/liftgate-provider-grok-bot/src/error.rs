//! Typed runtime errors, retryability predicates, and route-graph [`ErrorClass`] mapping
//! for Grok Bot (`aiserver.v1.{GrokBotService, AiService, DashboardService}`).
//!
//! No variant carries raw Bearer tokens, refresh tokens, `safeStorage` ciphertexts, or OS keyring
//! subprocess output, ensuring zero secret leakage across API responses, route traces, and logs.

use std::sync::Arc;

use liftgate_grok_bot_auth::GrokBotAuthError;
use liftgate_grok_bot_proto::{
    ConnectCodecError, ConnectErrorCode, ConnectWireError, DesktopMcpWireError, ProtoDecodeError,
    TranscriptParseError,
    messages::{
        ErrorDetails, ErrorDetailsCode, GrokBotAttachmentUploadRefusal, GrokBotTurnFailureCode,
        SandAccessBlockReason, SandAccessState,
    },
};
use liftgate_http_transport::error::PlatformApiError;
use liftgate_route_graph::ErrorClass;
use liftgate_types::quota::{QuotaFailure, QuotaFailureKind};
use thiserror::Error;

/// Typed error returned by the Grok Bot Connect RPC client, multiplexed instance workers,
/// connectivity probe, model discovery, and plan-quota reader.
#[derive(Debug, Error)]
pub enum GrokBotRuntimeError {
    /// Credential resolution, desktop `safeStorage` decryption, or OAuth refresh failed.
    #[error("Grok Bot authentication failed")]
    Auth {
        #[from]
        source: GrokBotAuthError,
    },

    /// The provider instance profile has no upstream RPC endpoint configured.
    #[error("Grok Bot instance `{instance_id}` has no RPC endpoint configured")]
    MissingEndpoint { instance_id: String },

    /// The underlying HTTP transport failed before delivering a Connect RPC payload.
    #[error("Grok Bot RPC `{rpc_path}` HTTP transport failed")]
    Transport {
        rpc_path: &'static str,
        #[source]
        source: Box<PlatformApiError>,
    },

    /// Upstream returned a Connect unary HTTP error response or `EndStreamResponse` trailer error.
    #[error("Grok Bot RPC `{rpc_path}` failed with Connect `{}`", error.code)]
    ConnectRpc {
        rpc_path: &'static str,
        #[source]
        error: Box<ConnectWireError>,
    },

    /// Connect 5-byte envelope framing, gzip decompression, or trailer JSON decoding failed.
    #[error("Grok Bot RPC `{rpc_path}` Connect envelope framing failed")]
    Codec {
        rpc_path: &'static str,
        #[source]
        source: ConnectCodecError,
    },

    /// Binary Protobuf v3 message decoding failed.
    #[error("Grok Bot RPC `{rpc_path}` Protobuf payload decoding failed")]
    ProtoDecode {
        rpc_path: &'static str,
        #[source]
        source: ProtoDecodeError,
    },

    /// Decoding a `GrokBotTranscriptEntry` JSON body failed.
    #[error("failed decoding Grok Bot transcript entry")]
    TranscriptParse {
        #[from]
        source: TranscriptParseError,
    },

    /// Encoding or decoding a `desktop_mcp_op` / `desktop_mcp_result` JSON payload failed.
    #[error("failed processing Grok Bot desktop MCP JSON payload")]
    DesktopMcpWire {
        #[from]
        source: DesktopMcpWireError,
    },

    /// `SendGrokBotUserMessage` returned `GrokBotUserMessageDelivery::Refused`.
    #[error("Grok Bot refused message ({failure_code}): {message}")]
    MessageRefused {
        failure_code: String,
        message: String,
    },

    /// `WatchGrokBotTranscripts` emitted a `GrokBotTranscriptWatchTurnFailed` frame for the active turn.
    #[error("Grok Bot turn failed ({}): {summary}", turn_failure_code_slug(*code))]
    TurnFailed {
        code: GrokBotTurnFailureCode,
        summary: String,
        error_details: Option<Box<ErrorDetails>>,
    },

    /// `DashboardService/GetSandAccessStatus` reported that the account cannot use Grok Bot.
    #[error("Grok Bot access unavailable ({}): {detail}", access_state_slug(*state))]
    AccessDenied {
        state: SandAccessState,
        block_reason: SandAccessBlockReason,
        detail: String,
    },

    /// Hidden Bridge Agent bootstrap (`CreateGrokBotTemporalAgent` / fallback) could not obtain an `agent_id`.
    #[error("Grok Bot bridge agent bootstrap failed: {reason}")]
    AgentBootstrapFailed { reason: String },

    /// Upstream refused an image or file attachment upload.
    #[error(
        "Grok Bot attachment upload refused for `{file_name}` ({}, limit={limit_bytes} bytes)",
        attachment_refusal_slug(*refusal)
    )]
    AttachmentUploadRefused {
        file_name: String,
        refusal: GrokBotAttachmentUploadRefusal,
        limit_bytes: i64,
    },

    /// Caller supplied malformed base64 image data.
    #[error("invalid base64 image payload in attachment #{index}")]
    AttachmentInvalidBase64 {
        index: usize,
        #[source]
        source: base64::DecodeError,
    },

    /// Presigned store `PUT`/`GET` or chunk upload did not complete cleanly.
    #[error("Grok Bot attachment `{stage}` transfer failed: {detail}")]
    AttachmentTransfer { stage: &'static str, detail: String },

    /// An operation or turn step exceeded its bounded deadline.
    #[error("Grok Bot `{stage}` timed out after {elapsed_ms} ms")]
    Timeout {
        stage: &'static str,
        elapsed_ms: u64,
    },

    /// An immediate MCP reply could not be delivered to its upstream requester.
    #[error("Grok Bot MCP response {reason}")]
    McpResponseDelivery { reason: &'static str },

    /// The provider instance worker was reconfigured, evicted, or drained while starting or running.
    #[error("Grok Bot instance `{instance_id}` was invalidated while running")]
    Invalidated { instance_id: String },

    /// A background multiplexer failed before becoming ready.
    #[error("Grok Bot `{stage}` multiplexer failed")]
    MultiplexerFailed {
        stage: &'static str,
        #[source]
        source: Arc<GrokBotRuntimeError>,
    },

    /// The current bot has a concrete preference this process previously set.
    #[error(
        "Grok Bot cannot switch this bot back to Auto without a supported preference reset; keep using its concrete model, or start a new unpinned conversation"
    )]
    AutoModelOverride,

    #[error("Tool results do not uniquely match this conversation's pending Grok Bot calls")]
    UnresolvedSuspendedToolResults,

    /// The runtime pool or background multiplexer stopped before the operation completed.
    #[error("Grok Bot runtime worker stopped")]
    Stopped,
}

impl GrokBotRuntimeError {
    /// Exhaustive retry classifier matching every variant with NO `_` wildcard arm.
    ///
    /// Per repository invariants, `429` / `ResourceExhausted` / capacity / free-tier busy errors
    /// are NEVER retried in-place.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Auth { source } => source.is_retryable(),
            Self::MissingEndpoint { .. } => false,
            Self::Transport { source, .. } => source.is_retryable(),
            Self::ConnectRpc { error, .. } => {
                // Only `ConnectErrorCode::Unavailable` without a non-retryable / rate-limit / quota detail
                // is eligible for idempotent RPC retry.
                error.http_status != Some(429)
                    && error.is_retryable()
                    && matches!(
                        classify_connect_wire_error(error),
                        ErrorClass::UpstreamUnavailable | ErrorClass::Connection
                    )
            }
            Self::Codec { source, .. } => source.is_retryable(),
            Self::MultiplexerFailed { source, .. } => source.is_retryable(),
            Self::ProtoDecode { .. }
            | Self::TranscriptParse { .. }
            | Self::DesktopMcpWire { .. }
            | Self::MessageRefused { .. }
            | Self::TurnFailed { .. }
            | Self::AccessDenied { .. }
            | Self::AgentBootstrapFailed { .. }
            | Self::AttachmentUploadRefused { .. }
            | Self::AttachmentInvalidBase64 { .. }
            | Self::AttachmentTransfer { .. }
            | Self::Timeout { .. }
            | Self::Invalidated { .. }
            | Self::McpResponseDelivery { .. }
            | Self::UnresolvedSuspendedToolResults
            | Self::AutoModelOverride
            | Self::Stopped => false,
        }
    }

    /// Maps this error onto Liftgate's route-graph [`ErrorClass`] for failover and instance cooldowns,
    /// matching every variant with no `_` wildcard arm.
    #[must_use]
    pub fn error_class(&self) -> ErrorClass {
        match self {
            Self::Auth { source } => classify_auth_error(source),
            Self::MissingEndpoint { .. }
            | Self::UnresolvedSuspendedToolResults
            | Self::AutoModelOverride => ErrorClass::InvalidRequest,
            Self::Transport { source, .. } => classify_platform_api_error(source),
            Self::ConnectRpc { error, .. } => classify_connect_wire_error(error),
            Self::Codec { .. }
            | Self::ProtoDecode { .. }
            | Self::TranscriptParse { .. }
            | Self::DesktopMcpWire { .. } => ErrorClass::Protocol,
            Self::MessageRefused {
                failure_code,
                message,
            } => classify_refusal_code(failure_code, message),
            Self::TurnFailed {
                code,
                summary,
                error_details,
            } => classify_turn_failed(*code, summary, error_details.as_deref()),
            Self::AccessDenied {
                state,
                block_reason,
                ..
            } => classify_access_denied(*state, *block_reason),
            Self::AgentBootstrapFailed { .. } => ErrorClass::UpstreamUnavailable,
            Self::AttachmentUploadRefused { refusal, .. } => classify_attachment_refusal(*refusal),
            Self::AttachmentInvalidBase64 { .. } => ErrorClass::InvalidRequest,
            Self::AttachmentTransfer { .. }
            | Self::Invalidated { .. }
            | Self::McpResponseDelivery { .. }
            | Self::Stopped => ErrorClass::Connection,
            Self::Timeout { .. } => ErrorClass::Timeout,
            Self::MultiplexerFailed { source, .. } => source.error_class(),
        }
    }

    /// Returns any upstream-advertised `Retry-After` backoff duration in milliseconds,
    /// matching every variant with no `_` wildcard arm.
    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::Auth { source } => match source {
                GrokBotAuthError::UpstreamHttp { retry_after_ms, .. } => *retry_after_ms,
                GrokBotAuthError::Transport { source, .. } => platform_api_retry_after_ms(source),
                GrokBotAuthError::DesktopSignInNotFound { .. }
                | GrokBotAuthError::DesktopSecretsFile { .. }
                | GrokBotAuthError::UnsupportedDesktopSecretsVersion { .. }
                | GrokBotAuthError::DesktopSecretsMalformed { .. }
                | GrokBotAuthError::SafeStorageUnavailable { .. }
                | GrokBotAuthError::SafeStorageSpawn { .. }
                | GrokBotAuthError::SafeStorageProcessGroup { .. }
                | GrokBotAuthError::SafeStorageExit { .. }
                | GrokBotAuthError::SafeStorageTimeout { .. }
                | GrokBotAuthError::SafeStorageOutputTooLarge { .. }
                | GrokBotAuthError::Crypto(_)
                | GrokBotAuthError::VaultMalformed { .. }
                | GrokBotAuthError::MissingCredentials { .. }
                | GrokBotAuthError::MissingRefreshToken
                | GrokBotAuthError::HardwareDpopBound
                | GrokBotAuthError::UnsupportedDpopKey { .. }
                | GrokBotAuthError::InvalidUrl { .. }
                | GrokBotAuthError::UnsupportedUrl { .. }
                | GrokBotAuthError::PolicyRefused { .. }
                | GrokBotAuthError::SessionRevoked { .. }
                | GrokBotAuthError::PkceTimedOut { .. }
                | GrokBotAuthError::PkceCancelled
                | GrokBotAuthError::OAuthMalformedResponse { .. }
                | GrokBotAuthError::Stopped => None,
            },
            Self::Transport { source, .. } => platform_api_retry_after_ms(source),
            Self::ConnectRpc { error, .. } => error.retry_after_ms,
            Self::MultiplexerFailed { source, .. } => source.retry_after_ms(),
            Self::MissingEndpoint { .. }
            | Self::Codec { .. }
            | Self::ProtoDecode { .. }
            | Self::TranscriptParse { .. }
            | Self::DesktopMcpWire { .. }
            | Self::MessageRefused { .. }
            | Self::TurnFailed { .. }
            | Self::AccessDenied { .. }
            | Self::AgentBootstrapFailed { .. }
            | Self::AttachmentUploadRefused { .. }
            | Self::AttachmentInvalidBase64 { .. }
            | Self::AttachmentTransfer { .. }
            | Self::Timeout { .. }
            | Self::Invalidated { .. }
            | Self::McpResponseDelivery { .. }
            | Self::UnresolvedSuspendedToolResults
            | Self::AutoModelOverride
            | Self::Stopped => None,
        }
    }

    /// Converts a quota-read failure into a dashboard-safe [`QuotaFailure`] built exclusively from
    /// gateway-known status facts, matching every variant exhaustively with no `_` wildcard arm
    /// and never echoing raw upstream message strings, tokens, headers, or CLI output.
    #[must_use]
    pub fn to_quota_failure(&self) -> QuotaFailure {
        match self {
            Self::Auth { source } => auth_error_to_quota_failure(source),
            Self::MissingEndpoint { .. } => QuotaFailure {
                kind: QuotaFailureKind::SignedOut,
                message: "Grok Bot instance is not configured".to_owned(),
            },
            Self::Transport { source, .. } => platform_api_to_quota_failure(source),
            Self::ConnectRpc { error, .. } => connect_wire_to_quota_failure(error),
            Self::Codec { .. }
            | Self::ProtoDecode { .. }
            | Self::TranscriptParse { .. }
            | Self::DesktopMcpWire { .. } => QuotaFailure {
                kind: QuotaFailureKind::Malformed,
                message: "Grok Bot returned an unreadable quota payload".to_owned(),
            },
            Self::AccessDenied {
                state,
                block_reason,
                ..
            } => access_denied_to_quota_failure(*state, *block_reason),
            Self::Timeout { .. } => QuotaFailure {
                kind: QuotaFailureKind::Timeout,
                message: "Grok Bot quota query timed out".to_owned(),
            },
            Self::TurnFailed {
                code,
                error_details,
                ..
            } => turn_failed_to_quota_failure(*code, error_details.as_deref()),
            Self::MultiplexerFailed { source, .. } => source.to_quota_failure(),
            Self::MessageRefused { .. }
            | Self::AgentBootstrapFailed { .. }
            | Self::AttachmentUploadRefused { .. }
            | Self::AttachmentInvalidBase64 { .. }
            | Self::AttachmentTransfer { .. }
            | Self::Invalidated { .. }
            | Self::McpResponseDelivery { .. }
            | Self::UnresolvedSuspendedToolResults
            | Self::AutoModelOverride
            | Self::Stopped => QuotaFailure {
                kind: QuotaFailureKind::Upstream,
                message: "Grok Bot quota service returned an upstream error".to_owned(),
            },
        }
    }
}

fn quota_failure(kind: QuotaFailureKind, message: &'static str) -> QuotaFailure {
    QuotaFailure {
        kind,
        message: message.to_owned(),
    }
}

fn auth_error_to_quota_failure(err: &GrokBotAuthError) -> QuotaFailure {
    match err {
        GrokBotAuthError::DesktopSignInNotFound { .. }
        | GrokBotAuthError::DesktopSecretsFile { .. }
        | GrokBotAuthError::UnsupportedDesktopSecretsVersion { .. }
        | GrokBotAuthError::DesktopSecretsMalformed { .. }
        | GrokBotAuthError::SafeStorageUnavailable { .. }
        | GrokBotAuthError::SafeStorageSpawn { .. }
        | GrokBotAuthError::SafeStorageProcessGroup { .. }
        | GrokBotAuthError::SafeStorageExit { .. }
        | GrokBotAuthError::Crypto(_)
        | GrokBotAuthError::VaultMalformed { .. }
        | GrokBotAuthError::MissingCredentials { .. }
        | GrokBotAuthError::MissingRefreshToken
        | GrokBotAuthError::HardwareDpopBound
        | GrokBotAuthError::UnsupportedDpopKey { .. }
        | GrokBotAuthError::PolicyRefused { .. }
        | GrokBotAuthError::SessionRevoked { .. } => quota_failure(
            QuotaFailureKind::SignedOut,
            "Grok Bot is not signed in or its Cursor session expired",
        ),
        GrokBotAuthError::SafeStorageTimeout { .. } | GrokBotAuthError::PkceTimedOut { .. } => {
            quota_failure(
                QuotaFailureKind::Timeout,
                "Grok Bot authentication timed out",
            )
        }
        GrokBotAuthError::OAuthMalformedResponse { .. }
        | GrokBotAuthError::SafeStorageOutputTooLarge { .. } => quota_failure(
            QuotaFailureKind::Malformed,
            "Grok Bot returned an unreadable authentication payload",
        ),
        GrokBotAuthError::InvalidUrl { .. } | GrokBotAuthError::UnsupportedUrl { .. } => {
            quota_failure(
                QuotaFailureKind::Unsupported,
                "Grok Bot endpoint URL is not supported",
            )
        }
        GrokBotAuthError::UpstreamHttp { status, .. } => match *status {
            401 | 403 => quota_failure(
                QuotaFailureKind::SignedOut,
                "Grok Bot is not signed in or its Cursor session expired",
            ),
            402 | 404 | 405 | 501 => quota_failure(
                QuotaFailureKind::Unsupported,
                "Grok Bot plan quota is not supported for this account",
            ),
            408 | 504 => quota_failure(QuotaFailureKind::Timeout, "Grok Bot quota query timed out"),
            _ => quota_failure(
                QuotaFailureKind::Upstream,
                "Grok Bot quota service returned an upstream error",
            ),
        },
        GrokBotAuthError::Transport { source, .. } => platform_api_to_quota_failure(source),
        GrokBotAuthError::PkceCancelled | GrokBotAuthError::Stopped => quota_failure(
            QuotaFailureKind::Upstream,
            "Grok Bot quota query was interrupted",
        ),
    }
}

fn platform_api_to_quota_failure(err: &PlatformApiError) -> QuotaFailure {
    match err {
        PlatformApiError::MissingCredentials { .. }
        | PlatformApiError::AuthenticationFailed { .. } => quota_failure(
            QuotaFailureKind::SignedOut,
            "Grok Bot is not signed in or its Cursor session expired",
        ),
        PlatformApiError::QuotaExhausted { status: 402, .. }
        | PlatformApiError::NotFound { .. }
        | PlatformApiError::InvalidUrl { .. } => quota_failure(
            QuotaFailureKind::Unsupported,
            "Grok Bot plan quota is not supported for this account",
        ),
        PlatformApiError::Timeout { .. } => {
            quota_failure(QuotaFailureKind::Timeout, "Grok Bot quota query timed out")
        }
        PlatformApiError::Protocol { .. } => quota_failure(
            QuotaFailureKind::Malformed,
            "Grok Bot returned an unreadable quota payload",
        ),
        PlatformApiError::QuotaExhausted { .. }
        | PlatformApiError::RateLimited { .. }
        | PlatformApiError::InvalidRequest { .. }
        | PlatformApiError::ContextLengthExceeded { .. }
        | PlatformApiError::UpstreamServer { .. }
        | PlatformApiError::Transport { .. } => quota_failure(
            QuotaFailureKind::Upstream,
            "Grok Bot quota service returned an upstream error",
        ),
    }
}

fn error_details_code_to_quota_failure(code: ErrorDetailsCode) -> Option<QuotaFailure> {
    let kind = classify_error_detail(code).1?;
    let message = match kind {
        QuotaFailureKind::SignedOut => "Grok Bot is not signed in or its Cursor session expired",
        QuotaFailureKind::Unsupported => "Grok Bot plan quota is not supported for this account",
        QuotaFailureKind::Timeout => "Grok Bot quota query timed out",
        QuotaFailureKind::NotInstalled
        | QuotaFailureKind::Upstream
        | QuotaFailureKind::Malformed
        | QuotaFailureKind::Unknown => return None,
    };
    Some(quota_failure(kind, message))
}

fn connect_wire_to_quota_failure(err: &ConnectWireError) -> QuotaFailure {
    for detail in err.find_error_details() {
        if let Some(mapped) = error_details_code_to_quota_failure(detail.error) {
            return mapped;
        }
    }

    if let Some(status) = err.http_status {
        match status {
            401 | 403 => {
                return quota_failure(
                    QuotaFailureKind::SignedOut,
                    "Grok Bot is not signed in or its Cursor session expired",
                );
            }
            402 | 501 => {
                return quota_failure(
                    QuotaFailureKind::Unsupported,
                    "Grok Bot plan quota is not supported for this account",
                );
            }
            408 | 504 => {
                return quota_failure(QuotaFailureKind::Timeout, "Grok Bot quota query timed out");
            }
            _ => {}
        }
    }

    match err.code {
        ConnectErrorCode::Unauthenticated | ConnectErrorCode::PermissionDenied => quota_failure(
            QuotaFailureKind::SignedOut,
            "Grok Bot is not signed in or its Cursor session expired",
        ),
        ConnectErrorCode::Unimplemented => quota_failure(
            QuotaFailureKind::Unsupported,
            "Grok Bot plan quota is not supported for this account",
        ),
        ConnectErrorCode::DeadlineExceeded => {
            quota_failure(QuotaFailureKind::Timeout, "Grok Bot quota query timed out")
        }
        ConnectErrorCode::DataLoss => quota_failure(
            QuotaFailureKind::Malformed,
            "Grok Bot returned an unreadable quota payload",
        ),
        ConnectErrorCode::ResourceExhausted
        | ConnectErrorCode::Unavailable
        | ConnectErrorCode::Internal
        | ConnectErrorCode::Aborted
        | ConnectErrorCode::Canceled
        | ConnectErrorCode::NotFound
        | ConnectErrorCode::InvalidArgument
        | ConnectErrorCode::FailedPrecondition
        | ConnectErrorCode::AlreadyExists
        | ConnectErrorCode::OutOfRange
        | ConnectErrorCode::Unknown => quota_failure(
            QuotaFailureKind::Upstream,
            "Grok Bot quota service returned an upstream error",
        ),
    }
}

fn access_denied_to_quota_failure(
    state: SandAccessState,
    block_reason: SandAccessBlockReason,
) -> QuotaFailure {
    match state {
        SandAccessState::PaymentRequired => {
            return quota_failure(
                QuotaFailureKind::Unsupported,
                "Grok Bot plan quota is not supported for this account",
            );
        }
        SandAccessState::Granted
        | SandAccessState::Unavailable
        | SandAccessState::Unspecified
        | SandAccessState::Unknown(_) => {}
    }

    match block_reason {
        SandAccessBlockReason::PaywallIndividual
        | SandAccessBlockReason::PaywallTeamMember
        | SandAccessBlockReason::PaywallTeamAdmin
        | SandAccessBlockReason::FreeTrialAvailable
        | SandAccessBlockReason::NotOffered
        | SandAccessBlockReason::UnderMinimumAge
        | SandAccessBlockReason::FreeTierTrainingRequired => quota_failure(
            QuotaFailureKind::Unsupported,
            "Grok Bot plan quota is not supported for this account",
        ),
        SandAccessBlockReason::TeamPrivacyMode
        | SandAccessBlockReason::TeamSetupRequired
        | SandAccessBlockReason::TeamAccessRequired
        | SandAccessBlockReason::None
        | SandAccessBlockReason::Unspecified
        | SandAccessBlockReason::Unknown(_) => quota_failure(
            QuotaFailureKind::SignedOut,
            "Grok Bot access is denied for this account",
        ),
    }
}

fn turn_failed_to_quota_failure(
    code: GrokBotTurnFailureCode,
    details: Option<&ErrorDetails>,
) -> QuotaFailure {
    match code {
        GrokBotTurnFailureCode::Timeout => {
            quota_failure(QuotaFailureKind::Timeout, "Grok Bot quota query timed out")
        }
        GrokBotTurnFailureCode::UnpaidInvoice | GrokBotTurnFailureCode::FreeTierUpgradeRequired => {
            quota_failure(
                QuotaFailureKind::Unsupported,
                "Grok Bot plan quota is not supported for this account",
            )
        }
        GrokBotTurnFailureCode::TeamPolicyUnavailable
        | GrokBotTurnFailureCode::TailnetBoxRefused
        | GrokBotTurnFailureCode::TailnetViewerBoxRefused => quota_failure(
            QuotaFailureKind::SignedOut,
            "Grok Bot access is denied for this account",
        ),
        GrokBotTurnFailureCode::UsageLimit
        | GrokBotTurnFailureCode::RateLimit
        | GrokBotTurnFailureCode::FreeTierBusy
        | GrokBotTurnFailureCode::FreeTierModelRefused
        | GrokBotTurnFailureCode::ProviderContentBlocked
        | GrokBotTurnFailureCode::BoxUpdating
        | GrokBotTurnFailureCode::Internal
        | GrokBotTurnFailureCode::Unspecified
        | GrokBotTurnFailureCode::Unknown(_) => details
            .and_then(|d| error_details_code_to_quota_failure(d.error))
            .unwrap_or_else(|| {
                quota_failure(
                    QuotaFailureKind::Upstream,
                    "Grok Bot quota service returned an upstream error",
                )
            }),
    }
}

const fn platform_api_retry_after_ms(err: &PlatformApiError) -> Option<u64> {
    match err {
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
    }
}

fn classify_auth_error(err: &GrokBotAuthError) -> ErrorClass {
    match err {
        GrokBotAuthError::DesktopSignInNotFound { .. }
        | GrokBotAuthError::DesktopSecretsFile { .. }
        | GrokBotAuthError::UnsupportedDesktopSecretsVersion { .. }
        | GrokBotAuthError::DesktopSecretsMalformed { .. }
        | GrokBotAuthError::SafeStorageUnavailable { .. }
        | GrokBotAuthError::SafeStorageExit { .. }
        | GrokBotAuthError::Crypto(_)
        | GrokBotAuthError::VaultMalformed { .. }
        | GrokBotAuthError::MissingCredentials { .. }
        | GrokBotAuthError::MissingRefreshToken
        | GrokBotAuthError::HardwareDpopBound
        | GrokBotAuthError::UnsupportedDpopKey { .. }
        | GrokBotAuthError::PolicyRefused { .. }
        | GrokBotAuthError::SessionRevoked { .. } => ErrorClass::AuthFailed,
        GrokBotAuthError::SafeStorageTimeout { .. } | GrokBotAuthError::PkceTimedOut { .. } => {
            ErrorClass::Timeout
        }
        GrokBotAuthError::InvalidUrl { .. } | GrokBotAuthError::UnsupportedUrl { .. } => {
            ErrorClass::InvalidRequest
        }
        GrokBotAuthError::OAuthMalformedResponse { .. }
        | GrokBotAuthError::SafeStorageOutputTooLarge { .. } => ErrorClass::Protocol,
        GrokBotAuthError::SafeStorageSpawn { .. }
        | GrokBotAuthError::SafeStorageProcessGroup { .. }
        | GrokBotAuthError::PkceCancelled
        | GrokBotAuthError::Stopped => ErrorClass::Connection,
        GrokBotAuthError::UpstreamHttp { status, .. } => match *status {
            401 | 403 => ErrorClass::AuthFailed,
            402 => ErrorClass::QuotaExhausted,
            408 | 504 => ErrorClass::Timeout,
            429 => ErrorClass::RateLimited,
            500..=599 => ErrorClass::UpstreamUnavailable,
            _ => ErrorClass::InvalidRequest,
        },
        GrokBotAuthError::Transport { source, .. } => classify_platform_api_error(source),
    }
}

fn classify_platform_api_error(err: &PlatformApiError) -> ErrorClass {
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

// A detail code has distinct meanings for routing and the quota UI. Keep its two
// classifications together so a new code is not accidentally handled by only one.
fn classify_error_detail(code: ErrorDetailsCode) -> (Option<ErrorClass>, Option<QuotaFailureKind>) {
    use ErrorDetailsCode::*;
    match code {
        FreeUserUsageLimit | ProUserUsageLimit | RunLimitReached | ResourceExhausted => {
            (Some(ErrorClass::QuotaExhausted), None)
        }
        FreeTierUpgradeRequired | UsagePricingRequired | UsagePricingRequiredChangeable => (
            Some(ErrorClass::QuotaExhausted),
            Some(QuotaFailureKind::Unsupported),
        ),
        FreeUserRateLimitExceeded
        | ProUserRateLimitExceeded
        | OpenAiRateLimitExceeded
        | GenericRateLimitExceeded
        | Gpt4VisionPreviewRateLimit
        | ApiKeyRateLimit
        | Debounced
        | RateLimited
        | RateLimitedChangeable
        | SlowPool => (Some(ErrorClass::RateLimited), None),
        BadApiKey
        | NotLoggedIn
        | InvalidAuthId
        | NotHighEnoughPermissions
        | UserNotFound
        | AuthTokenNotFound
        | AuthTokenExpired
        | AgentRequiresLogin
        | Unauthorized
        | BadUserApiKey
        | AccountClosed
        | TenantRestrictionViolation
        | SuspiciousUsageBlocked => (
            Some(ErrorClass::AuthFailed),
            Some(QuotaFailureKind::SignedOut),
        ),
        BadModelName | Deprecated | ModelBlocked | MaxModeRequired | ModelNoLongerSupported => {
            (Some(ErrorClass::ModelUnavailable), None)
        }
        ProUserOnly => (
            Some(ErrorClass::ModelUnavailable),
            Some(QuotaFailureKind::Unsupported),
        ),
        MaxTokens | ClaudeImageTooLarge | ConversationTooLong => {
            (Some(ErrorClass::ContextOverflow), None)
        }
        Timeout | ExtensionHostTimeout => {
            (Some(ErrorClass::Timeout), Some(QuotaFailureKind::Timeout))
        }
        NetworkError | UserAbortedRequest => (Some(ErrorClass::Connection), None),
        OpenAi | ProviderError | Internal => (Some(ErrorClass::UpstreamUnavailable), None),
        CustomMessage
        | OutdatedClient
        | FileNotFound
        | BadRequest
        | RepositoryIsNotInitialized
        | NotFound
        | GithubNoUserCredentials
        | GithubUserNoAccess
        | GithubAppNoAccess
        | GithubMultipleOwners
        | Custom
        | HooksBlocked
        | PricingWarning => (Some(ErrorClass::InvalidRequest), None),
        UnsupportedRegion => (
            Some(ErrorClass::InvalidRequest),
            Some(QuotaFailureKind::Unsupported),
        ),
        Unspecified | Unknown(_) => (None, None),
    }
}

fn classify_error_details_code(code: ErrorDetailsCode) -> Option<ErrorClass> {
    classify_error_detail(code).0
}

fn classify_connect_wire_error(err: &ConnectWireError) -> ErrorClass {
    let mut generic_detail = None;
    for detail in err.find_error_details() {
        if let Some(mapped) = classify_error_details_code(detail.error) {
            match detail.error {
                ErrorDetailsCode::Internal
                | ErrorDetailsCode::ProviderError
                | ErrorDetailsCode::BadRequest
                | ErrorDetailsCode::CustomMessage => {
                    generic_detail.get_or_insert(mapped);
                }
                _ => return mapped,
            }
        }
    }

    if let Some(status) = err.http_status {
        match status {
            401 | 403 => return ErrorClass::AuthFailed,
            402 => return ErrorClass::QuotaExhausted,
            408 => return ErrorClass::Timeout,
            413 | 431 => return ErrorClass::ContextOverflow,
            429 if err.code != ConnectErrorCode::ResourceExhausted => {
                return ErrorClass::RateLimited;
            }
            _ => {}
        }
    }

    if let Some(mapped) = generic_detail.filter(|_| err.code != ConnectErrorCode::ResourceExhausted)
    {
        return mapped;
    }

    match err.code {
        ConnectErrorCode::Unauthenticated | ConnectErrorCode::PermissionDenied => {
            ErrorClass::AuthFailed
        }
        ConnectErrorCode::ResourceExhausted => {
            // Keep the legacy quota hint when no recognized wire detail was present.
            if generic_detail.is_none() && message_indicates_quota_exhausted(&err.message) {
                ErrorClass::QuotaExhausted
            } else {
                ErrorClass::RateLimited
            }
        }
        ConnectErrorCode::DeadlineExceeded => ErrorClass::Timeout,
        ConnectErrorCode::NotFound | ConnectErrorCode::Unimplemented => {
            ErrorClass::ModelUnavailable
        }
        ConnectErrorCode::OutOfRange => ErrorClass::ContextOverflow,
        ConnectErrorCode::InvalidArgument
        | ConnectErrorCode::FailedPrecondition
        | ConnectErrorCode::AlreadyExists => {
            if message_indicates_context_overflow(&err.message) {
                ErrorClass::ContextOverflow
            } else if message_indicates_model_unavailable(&err.message) {
                ErrorClass::ModelUnavailable
            } else if message_indicates_quota_exhausted(&err.message) {
                ErrorClass::QuotaExhausted
            } else {
                ErrorClass::InvalidRequest
            }
        }
        ConnectErrorCode::Canceled => ErrorClass::Connection,
        ConnectErrorCode::DataLoss => ErrorClass::Protocol,
        ConnectErrorCode::Unavailable
        | ConnectErrorCode::Internal
        | ConnectErrorCode::Aborted
        | ConnectErrorCode::Unknown => ErrorClass::UpstreamUnavailable,
    }
}

fn classify_turn_failed(
    code: GrokBotTurnFailureCode,
    summary: &str,
    details: Option<&ErrorDetails>,
) -> ErrorClass {
    if let Some(mapped) = details.and_then(|d| classify_error_details_code(d.error)) {
        // When `code` carries a specific primary verdict, let explicit turn codes win unless
        // `code` is generic (`Internal` / `Unspecified` / `Unknown`).
        if matches!(
            code,
            GrokBotTurnFailureCode::Unspecified
                | GrokBotTurnFailureCode::Internal
                | GrokBotTurnFailureCode::Unknown(_)
        ) {
            return mapped;
        }
    }

    match code {
        GrokBotTurnFailureCode::UsageLimit
        | GrokBotTurnFailureCode::UnpaidInvoice
        | GrokBotTurnFailureCode::FreeTierUpgradeRequired => ErrorClass::QuotaExhausted,

        GrokBotTurnFailureCode::RateLimit | GrokBotTurnFailureCode::FreeTierBusy => {
            ErrorClass::RateLimited
        }

        GrokBotTurnFailureCode::FreeTierModelRefused => ErrorClass::ModelUnavailable,

        GrokBotTurnFailureCode::TeamPolicyUnavailable
        | GrokBotTurnFailureCode::TailnetBoxRefused
        | GrokBotTurnFailureCode::TailnetViewerBoxRefused => ErrorClass::AuthFailed,

        GrokBotTurnFailureCode::Timeout => ErrorClass::Timeout,

        GrokBotTurnFailureCode::ProviderContentBlocked => ErrorClass::InvalidRequest,

        GrokBotTurnFailureCode::BoxUpdating => ErrorClass::UpstreamUnavailable,

        GrokBotTurnFailureCode::Internal
        | GrokBotTurnFailureCode::Unspecified
        | GrokBotTurnFailureCode::Unknown(_) => {
            if message_indicates_context_overflow(summary) {
                ErrorClass::ContextOverflow
            } else if message_indicates_quota_exhausted(summary) {
                ErrorClass::QuotaExhausted
            } else {
                ErrorClass::UpstreamUnavailable
            }
        }
    }
}

fn classify_refusal_code(failure_code: &str, message: &str) -> ErrorClass {
    let normalized = failure_code.trim().to_ascii_uppercase().replace('-', "_");
    match normalized.as_str() {
        "FREE_TIER_BUSY" | "RATE_LIMIT" | "RATE_LIMITED" | "TOO_MANY_REQUESTS" | "SLOW_POOL" => {
            ErrorClass::RateLimited
        }
        "FREE_TIER_MODEL_REFUSED"
        | "MODEL_UNAVAILABLE"
        | "BAD_MODEL_NAME"
        | "MODEL_BLOCKED"
        | "MODEL_NO_LONGER_SUPPORTED"
        | "MAX_MODE_REQUIRED"
        | "PRO_USER_ONLY" => ErrorClass::ModelUnavailable,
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
        | "RUN_LIMIT_REACHED" => ErrorClass::QuotaExhausted,
        "TEAM_POLICY_UNAVAILABLE"
        | "TAILNET_BOX_REFUSED"
        | "TAILNET_VIEWER_BOX_REFUSED"
        | "UNAUTHENTICATED"
        | "UNAUTHORIZED"
        | "PERMISSION_DENIED"
        | "NOT_LOGGED_IN"
        | "AUTH_TOKEN_EXPIRED" => ErrorClass::AuthFailed,
        "CONVERSATION_TOO_LONG"
        | "CONTEXT_LENGTH_EXCEEDED"
        | "CONTEXT_OVERFLOW"
        | "PROMPT_TOO_LONG"
        | "MAX_TOKENS" => ErrorClass::ContextOverflow,
        "TIMEOUT" | "DEADLINE_EXCEEDED" => ErrorClass::Timeout,
        "PROVIDER_CONTENT_BLOCKED" | "INVALID_ARGUMENT" | "BAD_REQUEST" => {
            ErrorClass::InvalidRequest
        }
        "BOX_UPDATING" | "INTERNAL" | "UNAVAILABLE" => ErrorClass::UpstreamUnavailable,
        _ => {
            if message_indicates_quota_exhausted(message) {
                ErrorClass::QuotaExhausted
            } else if message_indicates_context_overflow(message) {
                ErrorClass::ContextOverflow
            } else if message_indicates_model_unavailable(message) {
                ErrorClass::ModelUnavailable
            } else {
                ErrorClass::UpstreamUnavailable
            }
        }
    }
}

const fn classify_access_denied(
    state: SandAccessState,
    block_reason: SandAccessBlockReason,
) -> ErrorClass {
    match state {
        SandAccessState::PaymentRequired => return ErrorClass::QuotaExhausted,
        SandAccessState::Granted
        | SandAccessState::Unavailable
        | SandAccessState::Unspecified
        | SandAccessState::Unknown(_) => {}
    }

    match block_reason {
        SandAccessBlockReason::PaywallIndividual
        | SandAccessBlockReason::PaywallTeamMember
        | SandAccessBlockReason::PaywallTeamAdmin
        | SandAccessBlockReason::FreeTrialAvailable => ErrorClass::QuotaExhausted,
        SandAccessBlockReason::TeamPrivacyMode
        | SandAccessBlockReason::TeamSetupRequired
        | SandAccessBlockReason::TeamAccessRequired
        | SandAccessBlockReason::NotOffered
        | SandAccessBlockReason::UnderMinimumAge
        | SandAccessBlockReason::FreeTierTrainingRequired
        | SandAccessBlockReason::None
        | SandAccessBlockReason::Unspecified
        | SandAccessBlockReason::Unknown(_) => ErrorClass::AuthFailed,
    }
}

const fn classify_attachment_refusal(refusal: GrokBotAttachmentUploadRefusal) -> ErrorClass {
    match refusal {
        GrokBotAttachmentUploadRefusal::TooLarge | GrokBotAttachmentUploadRefusal::AgentFull => {
            ErrorClass::ContextOverflow
        }
        GrokBotAttachmentUploadRefusal::NotAnImage
        | GrokBotAttachmentUploadRefusal::UnsupportedType
        | GrokBotAttachmentUploadRefusal::SizeMismatch
        | GrokBotAttachmentUploadRefusal::Incomplete => ErrorClass::InvalidRequest,
        GrokBotAttachmentUploadRefusal::Expired
        | GrokBotAttachmentUploadRefusal::TargetChanged
        | GrokBotAttachmentUploadRefusal::Unspecified
        | GrokBotAttachmentUploadRefusal::Unknown(_) => ErrorClass::UpstreamUnavailable,
    }
}

fn message_indicates_quota_exhausted(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("usage limit")
        || lower.contains("usage_limit")
        || lower.contains("weekly limit")
        || lower.contains("spend limit")
        || lower.contains("insufficient_quota")
        || lower.contains("quota exceeded")
        || lower.contains("quota exhausted")
        || lower.contains("upgrade required")
        || lower.contains("free_tier_upgrade_required")
        || lower.contains("unpaid invoice")
}

fn message_indicates_context_overflow(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("context_length_exceeded")
        || lower.contains("context length")
        || lower.contains("context window")
        || lower.contains("conversation too long")
        || lower.contains("prompt is too long")
        || lower.contains("maximum context")
}

fn message_indicates_model_unavailable(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("model not found")
        || lower.contains("bad_model_name")
        || lower.contains("model is not supported")
        || lower.contains("unknown model")
}

const fn turn_failure_code_slug(code: GrokBotTurnFailureCode) -> &'static str {
    match code {
        GrokBotTurnFailureCode::Unspecified => "unspecified",
        GrokBotTurnFailureCode::Internal => "internal",
        GrokBotTurnFailureCode::Timeout => "timeout",
        GrokBotTurnFailureCode::UsageLimit => "usage_limit",
        GrokBotTurnFailureCode::RateLimit => "rate_limit",
        GrokBotTurnFailureCode::TeamPolicyUnavailable => "team_policy_unavailable",
        GrokBotTurnFailureCode::UnpaidInvoice => "unpaid_invoice",
        GrokBotTurnFailureCode::ProviderContentBlocked => "provider_content_blocked",
        GrokBotTurnFailureCode::BoxUpdating => "box_updating",
        GrokBotTurnFailureCode::TailnetBoxRefused => "tailnet_box_refused",
        GrokBotTurnFailureCode::TailnetViewerBoxRefused => "tailnet_viewer_box_refused",
        GrokBotTurnFailureCode::FreeTierBusy => "free_tier_busy",
        GrokBotTurnFailureCode::FreeTierModelRefused => "free_tier_model_refused",
        GrokBotTurnFailureCode::FreeTierUpgradeRequired => "free_tier_upgrade_required",
        GrokBotTurnFailureCode::Unknown(_) => "unknown",
    }
}

const fn access_state_slug(state: SandAccessState) -> &'static str {
    match state {
        SandAccessState::Unspecified => "unspecified",
        SandAccessState::Granted => "granted",
        SandAccessState::Unavailable => "unavailable",
        SandAccessState::PaymentRequired => "payment_required",
        SandAccessState::Unknown(_) => "unknown",
    }
}

const fn attachment_refusal_slug(refusal: GrokBotAttachmentUploadRefusal) -> &'static str {
    match refusal {
        GrokBotAttachmentUploadRefusal::Unspecified => "unspecified",
        GrokBotAttachmentUploadRefusal::TooLarge => "too_large",
        GrokBotAttachmentUploadRefusal::AgentFull => "agent_full",
        GrokBotAttachmentUploadRefusal::Expired => "expired",
        GrokBotAttachmentUploadRefusal::Incomplete => "incomplete",
        GrokBotAttachmentUploadRefusal::SizeMismatch => "size_mismatch",
        GrokBotAttachmentUploadRefusal::NotAnImage => "not_an_image",
        GrokBotAttachmentUploadRefusal::TargetChanged => "target_changed",
        GrokBotAttachmentUploadRefusal::UnsupportedType => "unsupported_type",
        GrokBotAttachmentUploadRefusal::Unknown(_) => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use liftgate_grok_bot_proto::{
        ConnectErrorDetail, ProtoMessage as _, messages::CustomErrorDetails,
    };

    use super::*;

    #[test]
    fn preserves_error_source_without_repeating_cause_in_display() {
        let wire = ConnectWireError {
            code: ConnectErrorCode::Unavailable,
            message: "upstream temporarily restarting".to_owned(),
            http_status: Some(503),
            retry_after_ms: Some(1_250),
            details: Vec::new(),
        };
        let err = GrokBotRuntimeError::ConnectRpc {
            rpc_path: "/aiserver.v1.GrokBotService/SendGrokBotUserMessage",
            error: Box::new(wire),
        };
        assert!(err.source().is_some());
        assert!(!err.to_string().contains("upstream temporarily restarting"));
        assert!(err.is_retryable());
        assert_eq!(err.error_class(), ErrorClass::UpstreamUnavailable);
        assert_eq!(err.retry_after_ms(), Some(1_250));
    }

    #[test]
    fn connect_specific_details_and_throttling_win_over_generic_details() {
        let rpc = |code, http_status, message: &str, details: &[ErrorDetailsCode]| {
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.GrokBotService/SendGrokBotUserMessage",
                error: Box::new(ConnectWireError {
                    code,
                    message: message.to_owned(),
                    http_status,
                    retry_after_ms: Some(4_000),
                    details: details
                        .iter()
                        .map(|&error| ConnectErrorDetail {
                            type_url: "aiserver.v1.ErrorDetails".to_owned(),
                            value: Some(base64::Engine::encode(
                                &base64::engine::general_purpose::STANDARD_NO_PAD,
                                ErrorDetails {
                                    error,
                                    details: None,
                                    is_expected: None,
                                }
                                .encode_to_vec(),
                            )),
                            debug: None,
                        })
                        .collect(),
                }),
            }
        };
        use ConnectErrorCode::{Internal, ResourceExhausted, Unknown};
        use ErrorDetailsCode::{
            BadModelName, BadRequest, CustomMessage, ProUserUsageLimit, ProviderError,
        };
        for (details, expected) in [
            (&[][..], ErrorClass::RateLimited),
            (
                &[ErrorDetailsCode::NetworkError][..],
                ErrorClass::Connection,
            ),
        ] {
            let err = rpc(
                ConnectErrorCode::Unavailable,
                Some(429),
                "temporary",
                details,
            );
            assert_eq!(err.error_class(), expected);
            assert_eq!(err.retry_after_ms(), Some(4_000));
            assert!(!err.is_retryable());
        }
        let generic = [
            ErrorDetailsCode::Internal,
            ProviderError,
            BadRequest,
            CustomMessage,
        ];
        for weak in generic {
            for details in [[weak, ProUserUsageLimit], [ProUserUsageLimit, weak]] {
                assert_eq!(
                    rpc(ResourceExhausted, Some(429), "temporary", &details).error_class(),
                    ErrorClass::QuotaExhausted
                );
            }
            for (code, status) in [(Internal, Some(429)), (ResourceExhausted, None)] {
                let err = rpc(code, status, "weekly limit reached", &[weak]);
                assert_eq!(err.error_class(), ErrorClass::RateLimited);
                assert_eq!(err.retry_after_ms(), Some(4_000));
                assert!(!err.is_retryable());
            }
        }
        assert_eq!(
            rpc(ResourceExhausted, Some(429), "weekly limit reached", &[]).error_class(),
            ErrorClass::QuotaExhausted
        );
        assert_eq!(
            rpc(Internal, Some(500), "not specified", &[ProviderError]).error_class(),
            ErrorClass::UpstreamUnavailable
        );
        assert_eq!(
            rpc(
                Unknown,
                Some(404),
                "not specified",
                &[BadRequest, ProviderError]
            )
            .error_class(),
            ErrorClass::InvalidRequest
        );
        assert_eq!(
            rpc(
                Internal,
                Some(500),
                "not specified",
                &[BadModelName, ProUserUsageLimit]
            )
            .error_class(),
            ErrorClass::ModelUnavailable
        );
    }

    #[test]
    fn classifies_all_ten_route_error_classes_across_rpc_refusals_and_turn_failures() {
        // 1. QuotaExhausted: FREE_TIER_UPGRADE_REQUIRED, UsageLimit, PaymentRequired, 402
        let upgrade_turn = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::FreeTierUpgradeRequired,
            summary: "Free tier allowance exhausted".to_owned(),
            error_details: None,
        };
        assert_eq!(upgrade_turn.error_class(), ErrorClass::QuotaExhausted);
        assert!(!upgrade_turn.is_retryable());

        let usage_refused = GrokBotRuntimeError::MessageRefused {
            failure_code: "FREE_TIER_UPGRADE_REQUIRED".to_owned(),
            message: "Upgrade required".to_owned(),
        };
        assert_eq!(usage_refused.error_class(), ErrorClass::QuotaExhausted);

        let paywall = GrokBotRuntimeError::AccessDenied {
            state: SandAccessState::PaymentRequired,
            block_reason: SandAccessBlockReason::PaywallIndividual,
            detail: "subscription required".to_owned(),
        };
        assert_eq!(paywall.error_class(), ErrorClass::QuotaExhausted);

        // 2. RateLimited: FREE_TIER_BUSY, RateLimit, Connect ResourceExhausted (429) with Retry-After
        let busy_refused = GrokBotRuntimeError::MessageRefused {
            failure_code: "FREE_TIER_BUSY".to_owned(),
            message: "Capacity busy".to_owned(),
        };
        assert_eq!(busy_refused.error_class(), ErrorClass::RateLimited);
        assert!(!busy_refused.is_retryable());

        let busy_turn = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::FreeTierBusy,
            summary: "Free tier busy".to_owned(),
            error_details: None,
        };
        assert_eq!(busy_turn.error_class(), ErrorClass::RateLimited);

        let connect_429 = GrokBotRuntimeError::ConnectRpc {
            rpc_path: "/aiserver.v1.GrokBotService/SendGrokBotUserMessage",
            error: Box::new(ConnectWireError {
                code: ConnectErrorCode::ResourceExhausted,
                message: "too many requests".to_owned(),
                http_status: Some(429),
                retry_after_ms: Some(4_000),
                details: Vec::new(),
            }),
        };
        assert_eq!(connect_429.error_class(), ErrorClass::RateLimited);
        assert_eq!(connect_429.retry_after_ms(), Some(4_000));
        assert!(!connect_429.is_retryable());

        // 3. AuthFailed: Unauthenticated, MissingCredentials, TeamPolicyUnavailable
        let auth_err = GrokBotRuntimeError::Auth {
            source: GrokBotAuthError::MissingCredentials {
                instance_id: "grok-bot-2".to_owned(),
            },
        };
        assert_eq!(auth_err.error_class(), ErrorClass::AuthFailed);
        assert_eq!(
            auth_err.to_quota_failure().kind,
            QuotaFailureKind::SignedOut
        );

        let policy_turn = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::TeamPolicyUnavailable,
            summary: "Team policy disabled Grok Bot".to_owned(),
            error_details: None,
        };
        assert_eq!(policy_turn.error_class(), ErrorClass::AuthFailed);

        // 4. ModelUnavailable: FREE_TIER_MODEL_REFUSED, BadModelName in ErrorDetails
        let model_turn = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::FreeTierModelRefused,
            summary: "Model requires SuperGrok".to_owned(),
            error_details: None,
        };
        assert_eq!(model_turn.error_class(), ErrorClass::ModelUnavailable);

        let detail_bytes = ErrorDetails {
            error: ErrorDetailsCode::BadModelName,
            details: Some(CustomErrorDetails {
                title: "Invalid model".to_owned(),
                detail: "grok-99 does not exist".to_owned(),
                ..CustomErrorDetails::default()
            }),
            is_expected: Some(true),
        }
        .encode_to_vec();
        let encoded_detail = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD_NO_PAD,
            detail_bytes,
        );
        let connect_bad_model = GrokBotRuntimeError::ConnectRpc {
            rpc_path: "/aiserver.v1.GrokBotService/SetGrokBotAgentPreference",
            error: Box::new(ConnectWireError {
                code: ConnectErrorCode::InvalidArgument,
                message: "invalid argument".to_owned(),
                http_status: Some(400),
                retry_after_ms: None,
                details: vec![ConnectErrorDetail {
                    type_url: "aiserver.v1.ErrorDetails".to_owned(),
                    value: Some(encoded_detail),
                    debug: None,
                }],
            }),
        };
        assert_eq!(
            connect_bad_model.error_class(),
            ErrorClass::ModelUnavailable
        );

        // 5. ContextOverflow: ConversationTooLong, Attachment TooLarge, HTTP 413
        let overflow_turn = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::Internal,
            summary: "Conversation exceeded context limit".to_owned(),
            error_details: Some(Box::new(ErrorDetails {
                error: ErrorDetailsCode::ConversationTooLong,
                details: None,
                is_expected: Some(true),
            })),
        };
        assert_eq!(overflow_turn.error_class(), ErrorClass::ContextOverflow);

        let att_large = GrokBotRuntimeError::AttachmentUploadRefused {
            file_name: "huge.png".to_owned(),
            refusal: GrokBotAttachmentUploadRefusal::TooLarge,
            limit_bytes: 10_000_000,
        };
        assert_eq!(att_large.error_class(), ErrorClass::ContextOverflow);

        // 6. UpstreamUnavailable: BoxUpdating, HTTP 503
        let box_updating = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::BoxUpdating,
            summary: "Sandbox updating".to_owned(),
            error_details: None,
        };
        assert_eq!(box_updating.error_class(), ErrorClass::UpstreamUnavailable);

        // 7. Timeout: TurnFailed::Timeout, DeadlineExceeded, GrokBotRuntimeError::Timeout
        let timeout_err = GrokBotRuntimeError::Timeout {
            stage: "turn",
            elapsed_ms: 30_000,
        };
        assert_eq!(timeout_err.error_class(), ErrorClass::Timeout);

        // 8. Connection: Transport, Invalidated, Stopped
        let transport_err = GrokBotRuntimeError::Transport {
            rpc_path: "/aiserver.v1.GrokBotService/WatchGrokBotTranscripts",
            source: Box::new(PlatformApiError::Transport {
                message: "connection reset".to_owned(),
                source: None,
            }),
        };
        assert_eq!(transport_err.error_class(), ErrorClass::Connection);
        assert!(transport_err.is_retryable());

        // 9. Protocol: Codec, ProtoDecode
        let codec_err = GrokBotRuntimeError::Codec {
            rpc_path: "/aiserver.v1.GrokBotService/WatchGrokBotTranscripts",
            source: ConnectCodecError::UnsupportedFlags { flags: 0x80 },
        };
        assert_eq!(codec_err.error_class(), ErrorClass::Protocol);
        assert!(!codec_err.is_retryable());

        // 10. InvalidRequest: ProviderContentBlocked, InvalidArgument, MissingEndpoint
        let blocked_content = GrokBotRuntimeError::TurnFailed {
            code: GrokBotTurnFailureCode::ProviderContentBlocked,
            summary: "Content blocked".to_owned(),
            error_details: None,
        };
        assert_eq!(blocked_content.error_class(), ErrorClass::InvalidRequest);
    }

    #[test]
    fn to_quota_failure_maps_all_categories_and_never_echoes_secrets_or_server_text() {
        let secret = "Bearer secret_jwt_token_99999";

        // SignedOut: auth, 401/403, keychain/safeStorage, unconfigured endpoint
        let signed_out_cases = [
            GrokBotRuntimeError::Auth {
                source: GrokBotAuthError::MissingCredentials {
                    instance_id: secret.to_owned(),
                },
            },
            GrokBotRuntimeError::Auth {
                source: GrokBotAuthError::SafeStorageUnavailable {
                    backend: "keychain",
                    reason: secret,
                },
            },
            GrokBotRuntimeError::Auth {
                source: GrokBotAuthError::UpstreamHttp {
                    endpoint: "oauth/token",
                    status: 403,
                    retry_after_ms: None,
                },
            },
            GrokBotRuntimeError::MissingEndpoint {
                instance_id: secret.to_owned(),
            },
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                error: Box::new(ConnectWireError {
                    code: ConnectErrorCode::Unauthenticated,
                    message: secret.to_owned(),
                    http_status: Some(401),
                    retry_after_ms: None,
                    details: Vec::new(),
                }),
            },
            GrokBotRuntimeError::Transport {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                source: Box::new(PlatformApiError::AuthenticationFailed {
                    status: 403,
                    message: secret.to_owned(),
                }),
            },
        ];
        for err in signed_out_cases {
            let qf = err.to_quota_failure();
            assert_eq!(qf.kind, QuotaFailureKind::SignedOut, "{err:?}");
            assert!(
                !qf.message.contains(secret),
                "leaked secret: {}",
                qf.message
            );
        }

        // Unsupported: payment required (402), unimplemented, paywall
        let unsupported_cases = [
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                error: Box::new(ConnectWireError {
                    code: ConnectErrorCode::Unimplemented,
                    message: secret.to_owned(),
                    http_status: Some(501),
                    retry_after_ms: None,
                    details: Vec::new(),
                }),
            },
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                error: Box::new(ConnectWireError {
                    code: ConnectErrorCode::FailedPrecondition,
                    message: secret.to_owned(),
                    http_status: Some(402),
                    retry_after_ms: None,
                    details: Vec::new(),
                }),
            },
            GrokBotRuntimeError::AccessDenied {
                state: SandAccessState::PaymentRequired,
                block_reason: SandAccessBlockReason::PaywallIndividual,
                detail: secret.to_owned(),
            },
            GrokBotRuntimeError::Transport {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                source: Box::new(PlatformApiError::QuotaExhausted {
                    status: 402,
                    message: secret.to_owned(),
                }),
            },
        ];
        for err in unsupported_cases {
            let qf = err.to_quota_failure();
            assert_eq!(qf.kind, QuotaFailureKind::Unsupported, "{err:?}");
            assert!(
                !qf.message.contains(secret),
                "leaked secret: {}",
                qf.message
            );
        }

        // Timeout: runtime timeout, Connect deadline_exceeded, transport timeout, safeStorage timeout
        let timeout_cases = [
            GrokBotRuntimeError::Timeout {
                stage: "quota",
                elapsed_ms: 30_000,
            },
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                error: Box::new(ConnectWireError {
                    code: ConnectErrorCode::DeadlineExceeded,
                    message: secret.to_owned(),
                    http_status: Some(504),
                    retry_after_ms: None,
                    details: Vec::new(),
                }),
            },
            GrokBotRuntimeError::Transport {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                source: Box::new(PlatformApiError::Timeout { elapsed_ms: 30_000 }),
            },
            GrokBotRuntimeError::Auth {
                source: GrokBotAuthError::SafeStorageTimeout {
                    program: "security",
                    elapsed_ms: 5_000,
                },
            },
        ];
        for err in timeout_cases {
            let qf = err.to_quota_failure();
            assert_eq!(qf.kind, QuotaFailureKind::Timeout, "{err:?}");
            assert!(
                !qf.message.contains(secret),
                "leaked secret: {}",
                qf.message
            );
        }

        // Malformed: codec, proto decode, data_loss, transport protocol
        let malformed_cases = [
            GrokBotRuntimeError::Codec {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                source: ConnectCodecError::UnsupportedFlags { flags: 0x80 },
            },
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                error: Box::new(ConnectWireError {
                    code: ConnectErrorCode::DataLoss,
                    message: secret.to_owned(),
                    http_status: Some(500),
                    retry_after_ms: None,
                    details: Vec::new(),
                }),
            },
            GrokBotRuntimeError::Transport {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                source: Box::new(PlatformApiError::Protocol {
                    message: secret.to_owned(),
                }),
            },
        ];
        for err in malformed_cases {
            let qf = err.to_quota_failure();
            assert_eq!(qf.kind, QuotaFailureKind::Malformed, "{err:?}");
            assert!(
                !qf.message.contains(secret),
                "leaked secret: {}",
                qf.message
            );
        }

        // Upstream: transport, 5xx, rate-limit, stopped, multiplexer failure wrapping upstream
        let upstream_cases = [
            GrokBotRuntimeError::Transport {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                source: Box::new(PlatformApiError::UpstreamServer {
                    status: 503,
                    message: secret.to_owned(),
                }),
            },
            GrokBotRuntimeError::ConnectRpc {
                rpc_path: "/aiserver.v1.DashboardService/GetSandUsageStatus",
                error: Box::new(ConnectWireError {
                    code: ConnectErrorCode::ResourceExhausted,
                    message: secret.to_owned(),
                    http_status: Some(429),
                    retry_after_ms: Some(2_000),
                    details: Vec::new(),
                }),
            },
            GrokBotRuntimeError::Stopped,
            GrokBotRuntimeError::MultiplexerFailed {
                stage: "WatchGrokBotTranscripts",
                source: Arc::new(GrokBotRuntimeError::Stopped),
            },
        ];
        for err in upstream_cases {
            let qf = err.to_quota_failure();
            assert_eq!(qf.kind, QuotaFailureKind::Upstream, "{err:?}");
            assert!(
                !qf.message.contains(secret),
                "leaked secret: {}",
                qf.message
            );
        }

        // MultiplexerFailed preserves SignedOut and ErrorClass::AuthFailed
        let mux_auth = GrokBotRuntimeError::MultiplexerFailed {
            stage: "WatchGrokBotTranscripts",
            source: Arc::new(GrokBotRuntimeError::Auth {
                source: GrokBotAuthError::MissingCredentials {
                    instance_id: "grok-bot".to_owned(),
                },
            }),
        };
        assert_eq!(mux_auth.error_class(), ErrorClass::AuthFailed);
        assert_eq!(
            mux_auth.to_quota_failure().kind,
            QuotaFailureKind::SignedOut
        );
        assert!(mux_auth.source().is_some());
    }
}
