//! Typed errors for Grok Bot credential resolution, `safeStorage` decryption, PKCE sign-in, and
//! OAuth token refresh.
//!
//! No variant carries raw tokens, passwords, ciphertexts, or subprocess output (`security` /
//! `secret-tool`), preventing secret leakage across API responses and logs.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use liftgate_http_transport::error::PlatformApiError;
use liftgate_process_group::ProcessGroupError;
use liftgate_state_file::StateFileError;
use thiserror::Error;

use crate::crypto::CryptoError;

/// Typed errors returned by Grok Bot desktop credential discovery, vault decoding, PKCE browser
/// login, and `/oauth/token` single-flight refresh.
#[derive(Clone, Debug, Error)]
pub enum GrokBotAuthError {
    /// `sand-secrets.json` is missing or contains no active/top-level Cursor sign-in.
    #[error("Grok Bot desktop sign-in not found at `{}`", path.display())]
    DesktopSignInNotFound { path: PathBuf },

    /// Reading or decoding a state JSON file (`sand-secrets.json` or `Local State`) failed.
    #[error("failed reading Grok Bot desktop state file")]
    DesktopSecretsFile {
        #[source]
        source: Arc<StateFileError>,
    },

    /// `sand-secrets.json` carries a `version` other than `1`.
    #[error("unsupported `sand-secrets.json` version {version} at `{}`", path.display())]
    UnsupportedDesktopSecretsVersion { path: PathBuf, version: i64 },

    /// `sand-secrets.json` or `Local State` carries an unreadable structure or secret slot.
    #[error("malformed Grok Bot desktop credentials: {reason}")]
    DesktopSecretsMalformed { reason: &'static str },

    /// The OS secure-storage master key is unavailable on this platform or account.
    #[error("OS secure storage (`{backend}`) unavailable: {reason}")]
    SafeStorageUnavailable {
        backend: &'static str,
        reason: &'static str,
    },

    /// Spawning an OS keyring helper (`/usr/bin/security` or `secret-tool`) failed.
    #[error("failed spawning `{program}` for Grok Bot safeStorage lookup")]
    SafeStorageSpawn {
        program: &'static str,
        #[source]
        source: Arc<io::Error>,
    },

    /// Attaching OS process-group supervision to a keyring helper failed.
    #[error("failed attaching process-group supervision to safeStorage helper")]
    SafeStorageProcessGroup {
        #[source]
        source: Arc<ProcessGroupError>,
    },

    /// An OS keyring helper exited non-zero or was terminated by a signal.
    #[error("`{program}` failed reading Grok Bot safeStorage key ({})", format_exit_code(*code))]
    SafeStorageExit {
        program: &'static str,
        code: Option<i32>,
    },

    /// An OS keyring helper exceeded its bounded deadline.
    #[error("`{program}` timed out after {elapsed_ms} ms reading Grok Bot safeStorage key")]
    SafeStorageTimeout {
        program: &'static str,
        elapsed_ms: u64,
    },

    /// An OS keyring helper wrote more bytes to stdout than the safety bound allows.
    #[error("`{program}` output exceeded {max_bytes} byte safety bound")]
    SafeStorageOutputTooLarge {
        program: &'static str,
        max_bytes: usize,
    },

    /// Symmetric decryption or key derivation failed.
    #[error("Grok Bot safeStorage decryption failed")]
    Crypto(#[from] CryptoError),

    /// A `credentials.json` vault entry for a Grok Bot instance is empty or malformed.
    #[error("malformed stored Grok Bot vault credential: {reason}")]
    VaultMalformed { reason: &'static str },

    /// No credentials are configured for the requested provider instance.
    #[error("no Grok Bot credentials configured for instance `{instance_id}`")]
    MissingCredentials { instance_id: String },

    /// Access token refresh was requested, but no refresh token is available.
    #[error("Grok Bot session has no refresh token to renew an expired access token")]
    MissingRefreshToken,

    /// The desktop refresh token is bound to an OS hardware enclave DPoP key (`hardware-p256`)
    /// that only `Grok Bot.app` can sign with.
    #[error(
        "Grok Bot desktop refresh token is hardware-DPoP bound (`hardware-p256`); open Grok Bot.app to renew or run `lg provider login`"
    )]
    HardwareDpopBound,

    /// The refresh token requires a DPoP proof key kind that cannot be signed here.
    #[error("Grok Bot refresh token uses unsupported DPoP key kind `{kind}`")]
    UnsupportedDpopKey { kind: String },

    /// An upstream website or API base URL failed syntax parsing.
    #[error("invalid Grok Bot auth URL `{url}`")]
    InvalidUrl {
        url: String,
        #[source]
        source: url::ParseError,
    },

    /// An upstream website or API base URL uses an unsupported scheme or lacks a host.
    #[error("unsupported Grok Bot auth URL `{url}`: {reason}")]
    UnsupportedUrl { url: String, reason: &'static str },

    /// Upstream refused login or refresh due to account/team policy (`HTTP 403`).
    #[error("Cursor account or team policy refused Grok Bot authentication (HTTP {status})")]
    PolicyRefused { status: u16 },

    /// Upstream rejected or revoked the refresh token (`HTTP 400`/`401` or `shouldLogout: true`).
    #[error("Cursor session expired or was revoked (HTTP {status}); sign in again")]
    SessionRevoked { status: u16 },

    /// Browser PKCE sign-in did not complete within the configured polling window.
    #[error(
        "Grok Bot browser PKCE login timed out after {elapsed_ms} ms ({attempts} poll attempts)"
    )]
    PkceTimedOut { elapsed_ms: u64, attempts: u32 },

    /// Browser PKCE sign-in was cancelled by the caller.
    #[error("Grok Bot browser PKCE login was cancelled")]
    PkceCancelled,

    /// Upstream `/auth/poll` or `/oauth/token` returned `200` with an unreadable or incomplete body.
    #[error("upstream `{endpoint}` returned malformed OAuth payload: {reason}")]
    OAuthMalformedResponse {
        endpoint: &'static str,
        reason: &'static str,
    },

    /// Upstream `/auth/poll` or `/oauth/token` returned an unexpected HTTP status.
    #[error("upstream `{endpoint}` failed with HTTP {status}")]
    UpstreamHttp {
        endpoint: &'static str,
        status: u16,
        retry_after_ms: Option<u64>,
    },

    /// The underlying HTTP transport failed before receiving a usable upstream status.
    #[error("HTTP request to `{endpoint}` failed")]
    Transport {
        endpoint: &'static str,
        #[source]
        source: Arc<PlatformApiError>,
    },

    /// `GrokBotAuthCache` was shut down while an asynchronous refresh was in flight.
    #[error("Grok Bot auth cache stopped before credential resolution completed")]
    Stopped,
}

impl From<StateFileError> for GrokBotAuthError {
    fn from(source: StateFileError) -> Self {
        Self::DesktopSecretsFile {
            source: Arc::new(source),
        }
    }
}

impl From<ProcessGroupError> for GrokBotAuthError {
    fn from(source: ProcessGroupError) -> Self {
        Self::SafeStorageProcessGroup {
            source: Arc::new(source),
        }
    }
}

impl GrokBotAuthError {
    /// Exhaustive retry classifier (no `_` wildcard arm).
    ///
    /// Per repository invariants, `429` rate limits, OS keychain failures, and revoked/policy
    /// refusals are never automatically retried. Only transient transport errors and `502..=504`
    /// gateway statuses are retryable.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::DesktopSignInNotFound { .. }
            | Self::DesktopSecretsFile { .. }
            | Self::UnsupportedDesktopSecretsVersion { .. }
            | Self::DesktopSecretsMalformed { .. }
            | Self::SafeStorageUnavailable { .. }
            | Self::SafeStorageSpawn { .. }
            | Self::SafeStorageProcessGroup { .. }
            | Self::SafeStorageExit { .. }
            | Self::SafeStorageTimeout { .. }
            | Self::SafeStorageOutputTooLarge { .. }
            | Self::Crypto(_)
            | Self::VaultMalformed { .. }
            | Self::MissingCredentials { .. }
            | Self::MissingRefreshToken
            | Self::HardwareDpopBound
            | Self::UnsupportedDpopKey { .. }
            | Self::InvalidUrl { .. }
            | Self::UnsupportedUrl { .. }
            | Self::PolicyRefused { .. }
            | Self::SessionRevoked { .. }
            | Self::PkceTimedOut { .. }
            | Self::PkceCancelled
            | Self::OAuthMalformedResponse { .. }
            | Self::Stopped => false,
            Self::UpstreamHttp { status, .. } => matches!(*status, 502..=504),
            Self::Transport { source, .. } => source.is_retryable(),
        }
    }
}

fn format_exit_code(code: Option<i32>) -> String {
    code.map_or_else(
        || "terminated by signal".to_owned(),
        |c| format!("exit status {c}"),
    )
}
