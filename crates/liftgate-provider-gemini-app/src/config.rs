//! One Gemini App instance's endpoint, cookie credential, language, model selector and proxy.

use std::collections::BTreeMap;

use liftgate_gemini_app_proto::{DEFAULT_ENDPOINT, request::ModelSelector};
use liftgate_types::{
    config::ProxyUrl,
    provider::{ProviderId, ProviderProfileConfig},
};
use sha2::{Digest as _, Sha256};

use crate::error::GeminiAppRuntimeError;

/// What a Gemini App instance talks to and signs in with.
#[derive(Clone, Debug)]
pub struct GeminiAppInstanceConfig {
    pub instance_id: ProviderId,
    /// Origin without a trailing slash, e.g. `https://gemini.google.com`.
    pub endpoint: String,
    /// The vault credential: either a raw cookie header value (`__Secure-1PSID=...; __Secure-1PSIDTS=...`)
    /// or a JSON object of cookie name -> value.
    pub credential: String,
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    /// UI language sent as `hl=`; default `"en"`.
    pub language: String,
    pub model_selector: Option<ModelSelector>,
}

impl GeminiAppInstanceConfig {
    /// Build an instance config from a provider profile, resolved credential and effective proxy.
    pub fn from_profile(
        profile: &ProviderProfileConfig,
        credential: Option<&str>,
        proxy: Option<ProxyUrl>,
    ) -> Result<Self, GeminiAppRuntimeError> {
        let endpoint = profile
            .effective_endpoint()
            .unwrap_or(DEFAULT_ENDPOINT)
            .trim()
            .trim_end_matches('/')
            .to_owned();
        // The credential is a Google browser session cookie, not a token issued for whatever
        // host the endpoint names, so production talks only to Gemini's own origin over HTTPS.
        // A loopback fake peer is reachable only in test builds (see `endpoint_is_trusted`).
        if !endpoint_is_trusted(&endpoint) {
            return Err(GeminiAppRuntimeError::InvalidEndpoint {
                instance_id: profile.id.as_str().to_owned(),
            });
        }

        let credential = credential
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .ok_or_else(|| GeminiAppRuntimeError::MissingCredentials {
                instance_id: profile.id.as_str().to_owned(),
            })?
            .to_owned();

        let language = profile
            .extra
            .get("language")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|lang| !lang.is_empty())
            .unwrap_or("en")
            .to_owned();

        let model_selector = parse_model_selector(profile.extra.get("model"));

        Ok(Self {
            instance_id: profile.id.clone(),
            endpoint,
            credential,
            proxy,
            force_direct_proxy: profile.force_direct_proxy,
            language,
            model_selector,
        })
    }

    /// Refuses an endpoint that may not receive the cookie. [`Self::from_profile`] already
    /// checks this; the client calls it again so a config built by hand cannot bypass it.
    pub(crate) fn check_endpoint(&self) -> Result<(), GeminiAppRuntimeError> {
        if endpoint_is_trusted(&self.endpoint) {
            return Ok(());
        }
        Err(GeminiAppRuntimeError::InvalidEndpoint {
            instance_id: self.instance_id.as_str().to_owned(),
        })
    }

    /// `Cookie:` header value built from `self.credential`; fails with `MissingCredentials`
    /// when no `__Secure-1PSID` pair is present.
    pub fn cookie_header(&self) -> Result<String, GeminiAppRuntimeError> {
        let trimmed = self.credential.trim();
        if trimmed.is_empty() {
            return Err(GeminiAppRuntimeError::MissingCredentials {
                instance_id: self.instance_id.as_str().to_owned(),
            });
        }

        let header = if trimmed.starts_with('{') {
            let map: BTreeMap<String, String> = serde_json::from_str(trimmed).map_err(|_| {
                GeminiAppRuntimeError::MissingCredentials {
                    instance_id: self.instance_id.as_str().to_owned(),
                }
            })?;
            let mut pairs = Vec::with_capacity(map.len());
            for (k, v) in map {
                let k = k.trim();
                let v = v.trim();
                if !k.is_empty() && !v.is_empty() {
                    pairs.push(format!("{k}={v}"));
                }
            }
            pairs.join("; ")
        } else {
            trimmed.to_owned()
        };

        let has_psid = header.split(';').any(|part| {
            let Some((name, val)) = part.trim().split_once('=') else {
                return false;
            };
            name.trim() == "__Secure-1PSID" && !val.trim().is_empty()
        });
        if !has_psid {
            return Err(GeminiAppRuntimeError::MissingCredentials {
                instance_id: self.instance_id.as_str().to_owned(),
            });
        }
        Ok(header)
    }

    /// Changes when the instance's worker must be replaced.
    #[must_use]
    pub fn revision(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.instance_id.as_str().as_bytes());
        hasher.update(b"\0");
        hasher.update(self.endpoint.as_bytes());
        hasher.update(b"\0");
        if let Some(proxy) = &self.proxy {
            hasher.update(proxy.as_str().as_bytes());
        }
        hasher.update(b"\0");
        hasher.update([u8::from(self.force_direct_proxy)]);
        hasher.update(b"\0");
        hasher.update(self.language.as_bytes());
        hasher.update(b"\0");
        if let Some(sel) = &self.model_selector {
            hasher.update(sel.model_id.as_bytes());
            hasher.update(b"\0");
            hasher.update(sel.capacity_tail.to_le_bytes());
            hasher.update(sel.model_number.to_le_bytes());
        }
        hasher.update(b"\0");
        let cookie_hash = Sha256::digest(
            self.cookie_header()
                .unwrap_or_else(|_| self.credential.clone())
                .as_bytes(),
        );
        hasher.update(cookie_hash);
        use std::fmt::Write as _;
        let mut hex = String::with_capacity(64);
        for b in hasher.finalize() {
            let _ = write!(hex, "{b:02x}");
        }
        hex
    }
}

/// Whether `endpoint` may receive the instance's cookie. Only Gemini's own HTTPS origin
/// qualifies; a loopback fake peer (`testing::MockGeminiApp`) is accepted in test builds,
/// where `cfg(test)` or the `test-support` feature is on.
fn endpoint_is_trusted(endpoint: &str) -> bool {
    endpoint == DEFAULT_ENDPOINT || test_loopback_endpoint(endpoint)
}

/// `http://127.0.0.1:<port>` or `http://[::1]:<port>` with a real port and nothing else —
/// no path, query, userinfo or host suffix.
#[cfg(any(test, feature = "test-support"))]
fn test_loopback_endpoint(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("http://") else {
        return false;
    };
    let port = rest
        .strip_prefix("127.0.0.1:")
        .or_else(|| rest.strip_prefix("[::1]:"))
        .unwrap_or("");
    matches!(port.parse::<u16>(), Ok(port) if port != 0)
}

#[cfg(not(any(test, feature = "test-support")))]
fn test_loopback_endpoint(_endpoint: &str) -> bool {
    false
}

fn parse_model_selector(value: Option<&serde_json::Value>) -> Option<ModelSelector> {
    let obj = value?.as_object()?;
    let id = obj.get("id")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let capacity_tail = u32::try_from(obj.get("capacity_tail")?.as_u64()?).ok()?;
    let model_number = u32::try_from(obj.get("model_number")?.as_u64()?).ok()?;
    Some(ModelSelector {
        model_id: id.to_owned(),
        capacity_tail,
        model_number,
    })
}
