//! One instance's session cookie, language, model and proxy.

use liftgate_gemini_app_proto::{ModelSelector, SessionCookie};
use liftgate_types::{
    config::ProxyUrl,
    provider::{ProviderId, ProviderProfileConfig, is_official_gemini_app_endpoint},
};
use serde_json::Value;

use crate::error::GeminiAppRuntimeError;

const DEFAULT_LANGUAGE: &str = "en";

/// What an instance signs in with and asks for. Where it connects is not configurable: the
/// cookie is a Google browser session, which only `gemini.google.com` may see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeminiAppInstanceConfig {
    pub instance_id: ProviderId,
    pub cookie: SessionCookie,
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    /// The interface language, `extra.language`.
    pub language: String,
    /// The model to use instead of the account's default, `extra.model`.
    pub model: Option<ModelSelector>,
}

impl GeminiAppInstanceConfig {
    /// `profile` with its resolved credential and effective proxy.
    pub fn from_profile(
        profile: &ProviderProfileConfig,
        credential: Option<&str>,
        proxy: Option<ProxyUrl>,
    ) -> Result<Self, GeminiAppRuntimeError> {
        let instance_id = || profile.id.as_str().to_owned();
        // The registry refuses another endpoint too, but `providers.json` can be edited by hand.
        if !profile
            .effective_endpoint()
            .is_none_or(is_official_gemini_app_endpoint)
        {
            return Err(GeminiAppRuntimeError::UntrustedEndpoint {
                instance_id: instance_id(),
            });
        }
        let cookie = credential
            .filter(|raw| !raw.trim().is_empty())
            .ok_or_else(|| GeminiAppRuntimeError::MissingCookie {
                instance_id: instance_id(),
            })?;
        let cookie = SessionCookie::parse(cookie).map_err(|source| {
            GeminiAppRuntimeError::InvalidCookie {
                instance_id: instance_id(),
                source,
            }
        })?;
        let model = profile
            .extra
            .get("model")
            .filter(|value| !value.is_null())
            .map(|value| {
                model_selector(value).ok_or_else(|| GeminiAppRuntimeError::InvalidModel {
                    instance_id: instance_id(),
                })
            })
            .transpose()?;
        let language = profile
            .extra
            .get("language")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|language| !language.is_empty())
            .unwrap_or(DEFAULT_LANGUAGE)
            .to_owned();
        Ok(Self {
            instance_id: profile.id.clone(),
            cookie,
            proxy,
            force_direct_proxy: profile.force_direct_proxy,
            language,
            model,
        })
    }
}

/// `{ "id": "...", "capacity_tail": 1, "model_number": 3 }`
fn model_selector(value: &Value) -> Option<ModelSelector> {
    let number = |key: &str| u32::try_from(value.get(key)?.as_u64()?).ok();
    Some(ModelSelector {
        model_id: value
            .get("id")?
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())?
            .to_owned(),
        capacity_tail: number("capacity_tail")?,
        model_number: number("model_number")?,
    })
}
