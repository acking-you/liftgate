//! TEMPORARY coordinator shim, replaced by the auth rewrite's compare-and-swap writer.

use liftgate_types::provider::{ApiKeySource, ProviderId};

use crate::{ProviderRegistry, ProviderRegistryError};

impl ProviderRegistry {
    /// Replaces `id`'s stored secret when it is still `expected_old`.
    pub fn replace_stored_secret(
        &self,
        id: &ProviderId,
        expected_old: &str,
        new: String,
    ) -> Result<bool, ProviderRegistryError> {
        let Ok((profile, Some(current), _)) = self.probe_target(id) else {
            return Ok(false);
        };
        if profile.auth != ApiKeySource::Stored || current.trim() != expected_old.trim() {
            return Ok(false);
        }
        self.upsert_provider(profile, Some(new)).map(|()| true)
    }
}
