//! One instance's endpoint, sign-in and proxy.

use std::path::PathBuf;

use liftgate_grok_bot_auth::{GrokBotAuthRequest, GrokBotAuthSource, StoredGrokBotCredentials};
use liftgate_types::{
    config::ProxyUrl,
    provider::{ApiKeySource, ProviderId, ProviderProfileConfig},
};
use sha2::{Digest as _, Sha256};

use crate::error::GrokBotRuntimeError;

/// What a Grok Bot instance talks to and signs in with.
#[derive(Clone, Debug)]
pub struct GrokBotInstanceConfig {
    pub instance_id: ProviderId,
    /// The Connect origin, without a trailing slash.
    pub endpoint: String,
    pub auth_source: GrokBotAuthSource,
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    /// IANA zone sent with each message (`extra.timezone`).
    pub timezone: Option<String>,
}

impl GrokBotInstanceConfig {
    /// `profile` with its resolved credential (`Stored`/`Env`) and effective proxy. A profile
    /// without a credential uses the Grok Bot desktop app's sign-in in `desktop_dir`; the caller
    /// decides which instances may.
    pub fn from_profile(
        profile: &ProviderProfileConfig,
        credential: Option<&str>,
        proxy: Option<ProxyUrl>,
        desktop_dir: Option<PathBuf>,
    ) -> Result<Self, GrokBotRuntimeError> {
        let endpoint = profile
            .effective_endpoint()
            .map(|ep| ep.trim().trim_end_matches('/').to_owned())
            .filter(|ep| ep.starts_with("https://") || ep.starts_with("http://"))
            .ok_or_else(|| GrokBotRuntimeError::InvalidEndpoint {
                instance_id: profile.id.as_str().to_owned(),
            })?;
        let auth_source = match profile.auth {
            ApiKeySource::None => GrokBotAuthSource::Desktop {
                user_data_dir: desktop_dir,
            },
            ApiKeySource::Stored | ApiKeySource::Env { .. } => GrokBotAuthSource::Vault {
                raw_value: credential
                    .map(str::trim)
                    .filter(|raw| !raw.is_empty())
                    .ok_or_else(
                        || liftgate_grok_bot_auth::GrokBotAuthError::MissingCredentials {
                            instance_id: profile.id.as_str().to_owned(),
                        },
                    )?
                    .to_owned(),
            },
        };
        let timezone = profile
            .extra
            .get("timezone")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|tz| !tz.is_empty())
            .map(str::to_owned);
        Ok(Self {
            instance_id: profile.id.clone(),
            endpoint,
            auth_source,
            proxy,
            force_direct_proxy: profile.force_direct_proxy,
            timezone,
        })
    }

    #[must_use]
    pub fn auth_request(&self) -> GrokBotAuthRequest {
        GrokBotAuthRequest {
            instance_id: self.instance_id.as_str().to_owned(),
            source: self.auth_source.clone(),
            api_url: self.endpoint.clone(),
            proxy: self.proxy.clone(),
            force_direct_proxy: self.force_direct_proxy,
        }
    }

    /// Changes when the instance's worker must be replaced: another endpoint, proxy, desktop
    /// directory or account. Refreshed tokens and per-message settings (the time zone) keep it.
    #[must_use]
    pub fn revision(&self) -> String {
        let mut hasher = Sha256::new();
        for part in [
            self.instance_id.as_str(),
            self.endpoint.as_str(),
            self.proxy.as_ref().map_or("", ProxyUrl::as_str),
            if self.force_direct_proxy {
                "direct"
            } else {
                ""
            },
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
        match &self.auth_source {
            GrokBotAuthSource::Desktop { user_data_dir } => {
                hasher.update(b"desktop\0");
                if let Some(dir) = user_data_dir {
                    hasher.update(dir.to_string_lossy().as_bytes());
                }
            }
            GrokBotAuthSource::Vault { raw_value } => {
                hasher.update(b"vault\0");
                let account = StoredGrokBotCredentials::parse_vault_value(raw_value)
                    .ok()
                    .and_then(|creds| creds.account_scope());
                hasher.update(account.unwrap_or_default().as_bytes());
            }
        }
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}
