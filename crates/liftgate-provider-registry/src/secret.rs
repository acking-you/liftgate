//! Which secrets an instance takes, and where one may go.
//!
//! The vault and an environment variable hold plain text, so what the text is decides. A Google
//! browser session opens a person's whole account: only Gemini App may use one, and only with
//! Google itself.

use liftgate_gemini_app_auth::{ORIGIN, SessionCookie, holds_session, is_origin};
use liftgate_types::provider::{ProviderDriverKind, ProviderProfileConfig};

use crate::error::ProviderRegistryError;

/// `secret` as the vault keeps it for `profile`.
pub(crate) fn accept(
    profile: &ProviderProfileConfig,
    secret: &str,
) -> Result<String, ProviderRegistryError> {
    if profile.driver != ProviderDriverKind::GeminiApp {
        return Ok(secret.to_owned());
    }
    SessionCookie::parse(secret)
        .map(|cookie| cookie.header().to_owned())
        .map_err(|source| ProviderRegistryError::UnusableSecret {
            provider_id: profile.id.as_str().to_owned(),
            source,
        })
}

/// Whether an instance of `driver` may sign in with `secret`.
pub(crate) fn is_for(driver: ProviderDriverKind, secret: &str) -> bool {
    driver == ProviderDriverKind::GeminiApp || !holds_session(secret)
}

/// Refuses an endpoint the instance's secret must not reach.
pub(crate) fn check_endpoint(profile: &ProviderProfileConfig) -> Result<(), ProviderRegistryError> {
    if profile.driver == ProviderDriverKind::GeminiApp
        && !profile.effective_endpoint().is_none_or(is_origin)
    {
        return Err(ProviderRegistryError::ForeignEndpoint {
            provider_id: profile.id.as_str().to_owned(),
            origin: ORIGIN,
        });
    }
    Ok(())
}
