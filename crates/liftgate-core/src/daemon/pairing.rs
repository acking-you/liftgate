//! The machine key is used once over verified HTTPS. Only the random device
//! credential is saved. Server and client identify it by its fingerprint.
use super::*;
use crate::{client::DEFAULT_TIMEOUT, state::LiftgateSettings};
use liftgate_remotes::Profile;
use liftgate_web_access::{Pairing, is_device_token};

pub(super) fn load_profiles(paths: &StatePaths) -> Result<LiftgateSettings, CliError> {
    let mut settings = paths.read_settings()?;
    migrate_remote(&mut settings)?;
    Ok(settings)
}

fn migrate_remote(settings: &mut LiftgateSettings) -> Result<(), CliError> {
    if let Some(endpoint) = &settings.remote_endpoint
        && settings.remotes.by_endpoint(endpoint).is_none()
    {
        settings.remotes.save(
            None,
            Profile {
                endpoint: endpoint.clone(),
                credential: normalize_optional_api_key(settings.remote_api_key.as_deref()),
            },
        )?;
    }
    Ok(())
}

pub(super) fn update_profiles(
    paths: &StatePaths,
    edit: impl FnOnce(&mut LiftgateSettings) -> Result<(), CliError>,
) -> Result<LiftgateSettings, CliError> {
    paths.update_settings(|settings| {
        migrate_remote(settings)?;
        edit(settings)
    })
}

/// Pair only after validating both the certificate and this version of the
/// sign-in endpoint. Do not print untrusted response bodies, even on failure.
pub(super) async fn pair(
    endpoint: &GatewayEndpoint,
    prompt: impl FnOnce(&str) -> Result<String, CliError>,
) -> Result<String, CliError> {
    #[derive(serde::Deserialize)]
    struct Capability {
        mode: String,
        #[serde(default)]
        cli_pairing: bool,
    }
    if !endpoint.is_https() {
        return Err(CliError::RemoteSignInUnavailable);
    }
    let client = GatewayClient::from_endpoint(endpoint.clone(), None);
    let (status, body) = client
        .request("GET", "/api/web/session", &[], None, DEFAULT_TIMEOUT)
        .await?;
    if status != 200
        || !serde_json::from_slice::<Capability>(&body)
            .is_ok_and(|c| c.mode == "remote" && c.cli_pairing)
    {
        return Err(CliError::RemoteSignInUnavailable);
    }

    let key = prompt(endpoint.base_url())?;
    let key = key.trim();
    if key.is_empty() || key.len() > 128 {
        return Err(CliError::EmptyApiKey);
    }
    let name = format!(
        "lg · {} · {:.6}",
        std::env::consts::OS,
        Uuid::new_v4().simple().to_string()
    );
    let (registration, token) = Pairing::new(key.to_owned(), name)?;
    let body = serde_json::to_vec(&registration).map_err(CliError::PairingJson)?;
    let (status, _) = client
        .request("POST", "/api/web/pair", &[], Some(&body), DEFAULT_TIMEOUT)
        .await?;
    if status != 204 {
        return Err(CliError::RemoteRegistration {
            status,
            operation: "device pairing",
        });
    }
    Ok(token)
}

pub(super) async fn revoke(profile: &Profile) -> Result<(), CliError> {
    if !profile.endpoint.is_https() || !profile.credential.as_deref().is_some_and(is_device_token) {
        return Ok(());
    }
    let client = GatewayClient::from_endpoint(profile.endpoint.clone(), profile.credential.clone());
    let (status, _) = client
        .request("POST", "/api/web/unpair", &[], None, DEFAULT_TIMEOUT)
        .await?;
    if !matches!(status, 204 | 401) {
        return Err(CliError::RemoteRegistration {
            status,
            operation: "device removal",
        });
    }
    Ok(())
}

/// Read the latest settings after the prompt. A slow sign-in must not replace
/// changes made to unrelated preferences or another gateway in the meantime.
pub(super) fn remember(
    paths: &StatePaths,
    alias: Option<&str>,
    profile: &Profile,
    select: bool,
    before: &liftgate_remotes::Profiles,
) -> Result<LiftgateSettings, CliError> {
    update_profiles(paths, |settings| {
        if settings.remotes.by_endpoint(&profile.endpoint) != before.by_endpoint(&profile.endpoint)
        {
            return Err(CliError::RemoteChanged);
        }
        settings.remotes.save(alias, profile.clone())?;
        if select {
            settings.target_mode = GatewayTargetMode::Remote;
            settings.remote_endpoint = Some(profile.endpoint.clone());
        }
        if settings.remote_endpoint.as_ref() == Some(&profile.endpoint) {
            settings.remote_api_key = if profile.endpoint.is_https() {
                None
            } else {
                profile.credential.clone()
            };
        }
        Ok(())
    })
}

/// A launcher override remembers the device on first use but never changes
/// the global selection. Saved profiles require no extra network round trip.
pub async fn prepare_harness_remote(
    paths: &StatePaths,
    raw: &str,
    prompt: impl FnOnce(&str) -> Result<String, CliError>,
) -> Result<(), CliError> {
    if is_endpoint_local_keyword(raw) {
        return Ok(());
    }
    let settings = load_profiles(paths)?;
    let mut profile = settings.remotes.resolve(raw.trim())?;
    if !profile.endpoint.is_https() || profile.credential.is_some() {
        return Ok(());
    }
    settings.remotes.name_for(None, &profile.endpoint)?;
    profile.credential = Some(pair(&profile.endpoint, prompt).await?);
    if let Err(err) = remember(paths, None, &profile, false, &settings.remotes) {
        let _ = revoke(&profile).await;
        return Err(err);
    }
    Ok(())
}
