//! TEMPORARY coordinator shim: the contract API the new runtime codes against, on top of the old
//! auth crate. Replaced wholesale by the rewritten auth crate.

use liftgate_http_transport::error::PlatformApiError;
use liftgate_route_graph::ErrorClass;

use crate::{GrokBotAuthError, StoredGrokBotCredentials};

/// See the auth rewrite contract.
pub type VaultRefreshHook = std::sync::Arc<dyn Fn(&str, &str, String) + Send + Sync>;

#[must_use]
pub fn client_version() -> &'static str {
    "1.9.0"
}

impl GrokBotAuthError {
    #[must_use]
    pub fn error_class(&self) -> ErrorClass {
        classify_auth_error(self)
    }

    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::UpstreamHttp { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        }
    }

    #[must_use]
    pub const fn is_missing_credentials(&self) -> bool {
        matches!(
            self,
            Self::MissingCredentials { .. } | Self::DesktopSignInNotFound { .. }
        )
    }
}

impl StoredGrokBotCredentials {
    #[must_use]
    pub fn account_scope(&self) -> Option<String> {
        Some(crate::vault::account_scope_of_token(&self.access_token))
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
