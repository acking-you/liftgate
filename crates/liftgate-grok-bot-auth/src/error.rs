//! Why a Grok Bot sign-in could not be read, renewed or completed. No variant carries a token,
//! a ciphertext or what a keyring helper printed.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use liftgate_http_transport::error::PlatformApiError;
use liftgate_route_graph::ErrorClass;
use liftgate_state_file::StateFileError;
use thiserror::Error;

/// Typed failures of Grok Bot credential resolution, token refresh and browser sign-in.
///
/// `Clone`, so the cache can answer every request with a remembered refresh failure.
#[derive(Clone, Debug, Error)]
pub enum GrokBotAuthError {
    /// The instance has no credential: nothing stored and no environment token.
    #[error("Grok Bot instance `{instance_id}` has no credentials")]
    MissingCredentials { instance_id: String },

    /// Grok Bot.app holds no sign-in at `path`, or its data directory is unknown.
    #[error("Grok Bot.app is not signed in (no sign-in in `{}`)", path.display())]
    DesktopSignedOut { path: PathBuf },

    /// Grok Bot.app's access token expired or was rejected. Only the app renews it.
    #[error("the Grok Bot.app sign-in expired; open Grok Bot.app to renew it")]
    DesktopSessionExpired,

    /// `sand-secrets.json` (or Windows `Local State`) could not be read.
    #[error("cannot read the Grok Bot.app sign-in")]
    DesktopFile {
        #[source]
        source: Arc<StateFileError>,
    },

    /// `sand-secrets.json` holds a sign-in this version cannot use.
    #[error("unusable Grok Bot.app sign-in in `{}`: {reason}", path.display())]
    DesktopSecretsMalformed { path: PathBuf, reason: &'static str },

    /// The OS key store did not give Grok Bot.app's encryption key.
    #[error("cannot read Grok Bot.app's encryption key from the {backend}")]
    SafeStorage {
        backend: &'static str,
        #[source]
        source: Arc<io::Error>,
    },

    /// A stored or entered credential is not a Grok Bot credential.
    #[error("malformed Grok Bot credential: {reason}")]
    VaultMalformed { reason: &'static str },

    /// The access token expired and there is no refresh token to renew it.
    #[error("the Grok Bot access token expired; sign in again")]
    TokenExpired,

    /// Cursor refused the refresh token (HTTP 400/401, or `shouldLogout`).
    #[error("Cursor ended the Grok Bot session (HTTP {status}); sign in again")]
    SessionRevoked { status: u16 },

    /// Cursor refused the account or its team (HTTP 403).
    #[error("Cursor refused the account or its team (HTTP {status})")]
    PolicyRefused { status: u16 },

    /// `/auth/poll` or `/oauth/token` answered another HTTP status.
    #[error("Cursor `{endpoint}` answered HTTP {status}")]
    UpstreamHttp {
        endpoint: &'static str,
        status: u16,
        retry_after_ms: Option<u64>,
    },

    /// `/auth/poll` or `/oauth/token` answered success with an unusable body.
    #[error("Cursor `{endpoint}` answered an unusable body: {reason}")]
    OAuthMalformed {
        endpoint: &'static str,
        reason: &'static str,
    },

    /// The request to Cursor failed before it was answered.
    #[error("the request to Cursor `{endpoint}` failed")]
    Transport {
        endpoint: &'static str,
        #[source]
        source: Arc<PlatformApiError>,
    },

    /// The browser sign-in did not finish within `secs`.
    #[error("the browser sign-in did not finish within {secs} s")]
    PkceTimedOut { secs: u64 },

    /// The instance's endpoint is not an `http(s)://` URL. The URL is left out: the browser
    /// sign-in's would hold its verifier.
    #[error("the Grok Bot endpoint is not an http(s) URL")]
    InvalidEndpoint,

    /// The runtime stopped while the sign-in was being resolved.
    #[error("the gateway stopped while resolving the Grok Bot sign-in")]
    Stopped,
}

impl GrokBotAuthError {
    /// The route-graph class of this failure, judged from its type alone.
    #[must_use]
    pub fn error_class(&self) -> ErrorClass {
        match self {
            // Only Grok Bot.app renews its token, out of sight here: a short cooldown, not one
            // that waits for a sign-in through liftgate. A failed read is usually the app
            // rewriting the file.
            Self::DesktopSessionExpired | Self::DesktopFile { .. } => {
                ErrorClass::UpstreamUnavailable
            }
            Self::MissingCredentials { .. }
            | Self::DesktopSignedOut { .. }
            | Self::DesktopSecretsMalformed { .. }
            | Self::VaultMalformed { .. }
            | Self::TokenExpired
            | Self::SessionRevoked { .. }
            | Self::PolicyRefused { .. } => ErrorClass::AuthFailed,
            // An unanswered keychain prompt is a timeout, not a refused sign-in.
            Self::SafeStorage { source, .. } if source.kind() == io::ErrorKind::TimedOut => {
                ErrorClass::Timeout
            }
            Self::SafeStorage { .. } => ErrorClass::AuthFailed,
            Self::UpstreamHttp { status, .. } => match *status {
                401 | 403 => ErrorClass::AuthFailed,
                402 => ErrorClass::QuotaExhausted,
                408 | 504 => ErrorClass::Timeout,
                429 => ErrorClass::RateLimited,
                500..=599 => ErrorClass::UpstreamUnavailable,
                _ => ErrorClass::InvalidRequest,
            },
            Self::OAuthMalformed { .. } => ErrorClass::Protocol,
            Self::InvalidEndpoint => ErrorClass::InvalidRequest,
            Self::Transport { source, .. } => transport_failure(source).0,
            Self::PkceTimedOut { .. } => ErrorClass::Timeout,
            Self::Stopped => ErrorClass::Connection,
        }
    }

    /// The `Retry-After` Cursor sent with this failure, in milliseconds.
    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::UpstreamHttp { retry_after_ms, .. } => *retry_after_ms,
            Self::Transport { source, .. } => transport_failure(source).1,
            Self::MissingCredentials { .. }
            | Self::DesktopSignedOut { .. }
            | Self::DesktopSessionExpired
            | Self::DesktopFile { .. }
            | Self::DesktopSecretsMalformed { .. }
            | Self::SafeStorage { .. }
            | Self::VaultMalformed { .. }
            | Self::TokenExpired
            | Self::SessionRevoked { .. }
            | Self::PolicyRefused { .. }
            | Self::OAuthMalformed { .. }
            | Self::PkceTimedOut { .. }
            | Self::InvalidEndpoint
            | Self::Stopped => None,
        }
    }

    /// Whether nobody signed this instance in: no stored or environment credential, or no
    /// Grok Bot.app sign-in. Other failures concern a sign-in that exists.
    #[must_use]
    pub fn is_missing_credentials(&self) -> bool {
        match self {
            Self::MissingCredentials { .. } | Self::DesktopSignedOut { .. } => true,
            Self::DesktopSessionExpired
            | Self::DesktopFile { .. }
            | Self::DesktopSecretsMalformed { .. }
            | Self::SafeStorage { .. }
            | Self::VaultMalformed { .. }
            | Self::TokenExpired
            | Self::SessionRevoked { .. }
            | Self::PolicyRefused { .. }
            | Self::UpstreamHttp { .. }
            | Self::OAuthMalformed { .. }
            | Self::Transport { .. }
            | Self::PkceTimedOut { .. }
            | Self::InvalidEndpoint
            | Self::Stopped => false,
        }
    }
}

/// The class and `Retry-After` of a transport failure.
fn transport_failure(err: &PlatformApiError) -> (ErrorClass, Option<u64>) {
    match err {
        PlatformApiError::RateLimited { retry_after_ms, .. } => {
            (ErrorClass::RateLimited, *retry_after_ms)
        }
        PlatformApiError::MissingCredentials { .. }
        | PlatformApiError::AuthenticationFailed { .. } => (ErrorClass::AuthFailed, None),
        PlatformApiError::QuotaExhausted { .. } => (ErrorClass::QuotaExhausted, None),
        PlatformApiError::InvalidUrl { .. } | PlatformApiError::InvalidRequest { .. } => {
            (ErrorClass::InvalidRequest, None)
        }
        PlatformApiError::ContextLengthExceeded { .. } => (ErrorClass::ContextOverflow, None),
        PlatformApiError::NotFound { .. } => (ErrorClass::ModelUnavailable, None),
        PlatformApiError::UpstreamServer { .. } => (ErrorClass::UpstreamUnavailable, None),
        PlatformApiError::Transport { .. } => (ErrorClass::Connection, None),
        PlatformApiError::Timeout { .. } => (ErrorClass::Timeout, None),
        PlatformApiError::Protocol { .. } => (ErrorClass::Protocol, None),
    }
}
