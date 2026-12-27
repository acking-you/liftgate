use super::*;
use crate::{cli::RemoteCommand, state::LiftgateSettings};
use liftgate_remotes::{Profile, Profiles};
use pairing::{load_profiles, pair, remember, revoke, update_profiles};

#[derive(Clone, Debug, Serialize)]
pub struct RemoteProbeSummary {
    pub healthy: bool,
    pub latency_ms: u64,
    pub default_model: Option<String>,
    pub live_model_count: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteSummary {
    pub name: String,
    pub endpoint: String,
    pub authenticated: bool,
    pub active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteOutcome {
    pub updated: bool,
    pub target_mode: GatewayTargetMode,
    pub configured_endpoint: Option<String>,
    pub has_saved_api_key: bool,
    pub env_override: Option<String>,
    pub effective_endpoint: String,
    pub effective_is_remote: bool,
    pub settings_file: PathBuf,
    pub probe: Option<RemoteProbeSummary>,
    pub profiles: Vec<RemoteSummary>,
}

async fn probe_remote_endpoint(profile: &Profile) -> Result<RemoteProbeSummary, CliError> {
    let client = GatewayClient::from_endpoint(profile.endpoint.clone(), profile.credential.clone());
    let started = std::time::Instant::now();
    // Check the protected endpoint even on legacy servers with public health.
    let snapshot = client.fetch_launch_snapshot().await?;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(RemoteProbeSummary {
        healthy: true,
        latency_ms,
        default_model: snapshot.model_for(None).map(str::to_owned),
        live_model_count: (!snapshot.available_models.is_empty())
            .then_some(snapshot.available_models.len()),
    })
}

fn use_local(settings: &mut LiftgateSettings) {
    settings.target_mode = GatewayTargetMode::Local;
    settings.remote_endpoint = None;
    settings.remote_api_key = None;
}

enum Action<'a> {
    Status,
    List,
    Local,
    Select(Option<&'a str>, Profile),
    Remove(&'a str),
}

fn action<'a>(settings: &LiftgateSettings, args: &'a RemoteArgs) -> Result<Action<'a>, CliError> {
    let profiles = &settings.remotes;
    let action = match &args.command {
        Some(RemoteCommand::List) => Action::List,
        Some(RemoteCommand::Remove { name }) => Action::Remove(name),
        Some(RemoteCommand::Add { name, address }) => {
            let endpoint = liftgate_remotes::parse_endpoint(address)?;
            profiles.name_for(Some(name), &endpoint)?;
            let credential = profiles
                .by_endpoint(&endpoint)
                .and_then(|(_, p)| p.credential.clone());
            Action::Select(
                Some(name),
                Profile {
                    endpoint,
                    credential,
                },
            )
        }
        Some(RemoteCommand::Use { name }) if is_endpoint_local_keyword(name) => Action::Local,
        Some(RemoteCommand::Use { name }) => Action::Select(None, profiles.saved(name)?.1.clone()),
        None if args.off => Action::Local,
        None => match args.target.as_deref().map(str::trim) {
            Some(t) if is_endpoint_local_keyword(t) => Action::Local,
            Some(t) if matches!(t.to_ascii_lowercase().as_str(), "status" | "st" | "show") => {
                Action::Status
            }
            Some(t) => Action::Select(None, profiles.resolve(t)?),
            None if args.clear_key || args.api_key.is_some() || args.key_stdin => {
                let (_, profile) = settings
                    .remote_endpoint
                    .as_ref()
                    .and_then(|ep| profiles.by_endpoint(ep))
                    .ok_or(CliError::RemoteSelection)?;
                Action::Select(None, profile.clone())
            }
            None => Action::Status,
        },
    };
    if !matches!(action, Action::Select(..))
        && (args.key_stdin
            || args.api_key.is_some()
            || (args.clear_key && !matches!(action, Action::Local)))
    {
        return Err(CliError::RemoteSelection);
    }
    Ok(action)
}

async fn select_profile(
    paths: &StatePaths,
    args: &RemoteArgs,
    alias: Option<&str>,
    mut profile: Profile,
    before: &Profiles,
    prompt: impl FnOnce(&str) -> Result<String, CliError>,
) -> Result<(LiftgateSettings, Option<RemoteProbeSummary>), CliError> {
    let https = profile.endpoint.is_https();
    if (https && (args.api_key.is_some() || args.clear_key)) || (!https && args.key_stdin) {
        return Err(CliError::RemoteKeyOption);
    }
    if args.clear_key || args.api_key.is_some() {
        profile.credential = normalize_optional_api_key(args.api_key.as_deref());
    }
    if profile
        .credential
        .as_deref()
        .is_some_and(|key| !crate::client::accepts_gateway_key(&profile.endpoint, key))
    {
        return Err(CliError::RemoteKeyOption);
    }
    let mut paired = false;
    let probe = if args.no_verify {
        None
    } else {
        let check = if https && profile.credential.is_none() {
            None
        } else {
            match probe_remote_endpoint(&profile).await {
                Err(CliError::PairingRequired { .. }) if https => None,
                result => Some(result?),
            }
        };
        if check.is_some() {
            check
        } else {
            profile.credential = Some(pair(&profile.endpoint, prompt).await?);
            paired = true;
            match probe_remote_endpoint(&profile).await {
                Ok(probe) => Some(probe),
                Err(err) => {
                    let _ = revoke(&profile).await;
                    return Err(err);
                }
            }
        }
    };
    match remember(paths, alias, &profile, true, before) {
        Ok(settings) => Ok((settings, probe)),
        Err(err) => {
            if paired {
                let _ = revoke(&profile).await;
            }
            Err(err)
        }
    }
}

pub async fn execute_remote(
    paths: &StatePaths,
    args: &RemoteArgs,
) -> Result<RemoteOutcome, CliError> {
    execute_remote_with_prompt(paths, args, |endpoint| {
        Err(CliError::PairingRequired {
            endpoint: endpoint.to_owned(),
        })
    })
    .await
}

pub async fn execute_remote_with_prompt(
    paths: &StatePaths,
    args: &RemoteArgs,
    prompt: impl FnOnce(&str) -> Result<String, CliError>,
) -> Result<RemoteOutcome, CliError> {
    let mut settings = load_profiles(paths)?;
    let action = action(&settings, args)?;
    let updated = !matches!(action, Action::Status | Action::List);
    let inspect = matches!(action, Action::Status) && !args.no_verify;
    let mut probe = None;
    match action {
        Action::Status | Action::List => {}
        Action::Local => {
            settings = update_profiles(paths, |latest| {
                if args.clear_key
                    && let Some(endpoint) = &latest.remote_endpoint
                {
                    if endpoint.is_https() {
                        return Err(CliError::RemoteKeyOption);
                    }
                    latest.remotes.save(
                        None,
                        Profile {
                            endpoint: endpoint.clone(),
                            credential: None,
                        },
                    )?;
                }
                use_local(latest);
                Ok(())
            })?;
        }
        Action::Remove(name) => {
            let profile = settings.remotes.saved(name)?.1;
            if !args.no_verify {
                revoke(profile).await?;
            }
            settings = update_profiles(paths, |latest| {
                if latest
                    .remotes
                    .by_endpoint(&profile.endpoint)
                    .map(|(_, p)| p)
                    != Some(profile)
                {
                    return Err(CliError::RemoteChanged);
                }
                latest.remotes.remove(profile.endpoint.base_url())?;
                if latest.remote_endpoint.as_ref() == Some(&profile.endpoint) {
                    use_local(latest);
                }
                Ok(())
            })?;
        }
        Action::Select(alias, profile) => {
            settings.remotes.name_for(alias, &profile.endpoint)?;
            (settings, probe) =
                select_profile(paths, args, alias, profile, &settings.remotes, prompt).await?;
        }
    }
    let effective = resolve_effective_target_mode(None, None, None, &settings)?;
    let (effective_endpoint, effective_is_remote) = match effective {
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            let url = endpoint.base_url().to_owned();
            if inspect {
                probe = Some(
                    probe_remote_endpoint(&Profile {
                        endpoint,
                        credential: api_key,
                    })
                    .await
                    .unwrap_or(RemoteProbeSummary {
                        healthy: false,
                        latency_ms: 0,
                        default_model: None,
                        live_model_count: None,
                    }),
                );
            }
            (url, true)
        }
        EffectiveTargetMode::Local { .. } => {
            let daemon = paths.read_daemon().ok().flatten();
            let listen = daemon
                .as_ref()
                .map_or_else(|| ServeArgs::default().listen, |d| d.listen);
            (format_connect_url(listen), false)
        }
    };
    let env_override = ["AGY_REMOTE", "LIFTGATE_REMOTE"]
        .into_iter()
        .find(|key| std::env::var(key).is_ok_and(|s| !s.trim().is_empty()))
        .map(|_| effective_endpoint.clone());
    let profiles = settings
        .remotes
        .entries()
        .map(|(name, p)| RemoteSummary {
            name: name.to_owned(),
            endpoint: p.endpoint.to_string(),
            authenticated: p.credential.is_some(),
            active: effective_is_remote && effective_endpoint == p.endpoint.base_url(),
        })
        .collect();
    Ok(RemoteOutcome {
        updated,
        target_mode: settings.target_mode,
        configured_endpoint: settings.remote_endpoint.as_ref().map(ToString::to_string),
        has_saved_api_key: settings
            .remote_endpoint
            .as_ref()
            .and_then(|ep| settings.remotes.by_endpoint(ep))
            .is_some_and(|(_, p)| p.credential.is_some()),
        env_override,
        effective_endpoint,
        effective_is_remote,
        settings_file: paths.settings_file(),
        probe,
        profiles,
    })
}

#[derive(Clone, Serialize)]
pub struct ResolvedUiTarget {
    pub authenticated_url: String,
    pub display_url: String,
}

impl std::fmt::Debug for ResolvedUiTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedUiTarget")
            .field("display_url", &self.display_url)
            .finish_non_exhaustive()
    }
}

pub async fn resolve_ui_target(
    state_paths: &StatePaths,
    args: &UiArgs,
) -> Result<ResolvedUiTarget, CliError> {
    // Browser trust is independent from the CLI. Opening a remote dashboard
    // must work even before this computer has a device credential.
    if let EffectiveTargetMode::Remote { endpoint, .. } = resolve_effective_target_mode(
        args.listen,
        args.remote.as_deref(),
        None,
        &state_paths.read_settings()?,
    )? && endpoint.is_https()
    {
        let display_url = format!("{endpoint}/");
        return Ok(ResolvedUiTarget {
            authenticated_url: display_url.clone(),
            display_url,
        });
    }
    let target = ensure_gateway_ready_for_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        None,
        !args.no_start,
    )
    .await?;

    let authenticated_url = build_authenticated_dashboard_url(
        target.dashboard_url.trim_end_matches('/'),
        target.client.base_url(),
        target.api_key.as_deref(),
    );
    Ok(ResolvedUiTarget {
        authenticated_url,
        display_url: target.dashboard_url,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelsReport {
    pub gateway_url: String,
    pub is_remote: bool,
    pub default_model: String,
    pub fast_model: String,
    pub title_model: String,
    pub models: Vec<DiscoveredModel>,
}

/// Validates and atomically persists the session title generation model (`~/.liftgate/title-model`),
/// taking effect on the very next title request without restarting active sessions.
pub fn set_title_model(state_paths: &StatePaths, model_id: &str) -> Result<ModelId, CliError> {
    let validated = ModelId::try_new(model_id)?;
    write_file_atomic(
        &state_paths.title_model_file(),
        validated.as_str().as_bytes(),
        false,
    )?;
    Ok(validated)
}

pub async fn inspect_quota(
    state_paths: &StatePaths,
    args: &liftgate_cli_args::QuotaArgs,
) -> Result<liftgate_types::quota::QuotaReport, CliError> {
    let provider = args
        .provider
        .as_ref()
        .map(|raw| {
            liftgate_types::provider::ProviderId::try_new(raw).map_err(|source| {
                CliError::InvalidProviderId {
                    raw: raw.clone(),
                    source,
                }
            })
        })
        .transpose()?;
    // Quota is its own authenticated read. In particular, a cache-only
    // request must never discover models as a side effect of resolving a target.
    let client = match resolve_effective_target_mode(
        args.listen,
        args.remote.as_deref(),
        None,
        &state_paths.read_settings()?,
    )? {
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            GatewayClient::from_endpoint(endpoint, api_key)
        }
        EffectiveTargetMode::Local { explicit_listen } => {
            let allow_missing_agy = state_paths
                .read_provider_registry()
                .effective_active()
                .as_str()
                != ProviderId::AGY;
            ensure_local_gateway(
                state_paths,
                explicit_listen,
                None,
                None,
                None,
                allow_missing_agy,
                !args.cache_only,
            )
            .await?
            .client
        }
    };
    client
        .fetch_quota(provider.as_ref(), args.refresh, args.cache_only)
        .await
}

pub async fn inspect_models(
    state_paths: &StatePaths,
    args: &ModelsArgs,
) -> Result<ModelsReport, CliError> {
    let target = ensure_gateway_ready_for_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        None,
        !args.no_start,
    )
    .await?;
    let models: Vec<DiscoveredModel> = target.client.fetch_models().await?;
    let fast_model = resolve_fast_model(None, &target.default_model, &models);
    let title_model =
        liftgate_server::title_model::title_model(Some(&state_paths.title_model_file()))
            .await
            .as_str()
            .to_owned();
    Ok(ModelsReport {
        gateway_url: target.client.base_url().to_owned(),
        is_remote: target.is_remote,
        default_model: target.default_model,
        fast_model,
        title_model,
        models,
    })
}
