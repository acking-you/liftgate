use super::*;

#[derive(Clone, Debug, Serialize)]
pub struct RemoteProbeSummary {
    pub healthy: bool,
    pub latency_ms: u64,
    pub default_model: Option<String>,
    pub live_model_count: Option<usize>,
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
}

async fn probe_remote_endpoint(
    endpoint: &GatewayEndpoint,
    api_key: Option<String>,
    strict: bool,
) -> Result<RemoteProbeSummary, CliError> {
    let client = GatewayClient::from_endpoint(endpoint.clone(), api_key);
    let started = std::time::Instant::now();
    let healthy = client.check_health(Duration::from_secs(3)).await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if !healthy {
        if strict {
            return Err(CliError::GatewayUnreachable {
                url: format!("{}/healthz", client.base_url()),
                source: GatewayTransportError::NotRunning,
            });
        }
        return Ok(RemoteProbeSummary {
            healthy: false,
            latency_ms,
            default_model: None,
            live_model_count: None,
        });
    }

    let models = match client.fetch_models().await {
        Ok(list) => Some(list),
        Err(err) if strict => return Err(err),
        Err(_) => None,
    };
    let default_model = client
        .fetch_telemetry()
        .await
        .ok()
        .map(|s| s.acp_process.default_model)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            models
                .as_ref()
                .and_then(|m| m.first())
                .map(|m| m.id.clone())
        });

    Ok(RemoteProbeSummary {
        healthy: true,
        latency_ms,
        default_model,
        live_model_count: models.as_ref().map(Vec::len),
    })
}

/// Inspects, configures (`lg remote <host:port>`), or clears (`lg remote local`) persistent remote
/// gateway routing in `~/.liftgate/settings.json`.
pub async fn execute_remote(
    state_paths: &StatePaths,
    args: &RemoteArgs,
) -> Result<RemoteOutcome, CliError> {
    execute_remote_with_ambient_key(state_paths, args, crate::state::ambient_gateway_api_key())
        .await
}

pub(super) async fn execute_remote_with_ambient_key(
    state_paths: &StatePaths,
    args: &RemoteArgs,
    ambient_api_key: Option<String>,
) -> Result<RemoteOutcome, CliError> {
    let mut settings = state_paths.read_settings()?;
    let raw_target = args
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_status_only = matches!(raw_target, Some(t) if t.eq_ignore_ascii_case("status") || t.eq_ignore_ascii_case("st") || t.eq_ignore_ascii_case("show"));
    let wants_local = args.off || raw_target.is_some_and(is_endpoint_local_keyword);

    let mut updated = false;
    let mut probe: Option<RemoteProbeSummary> = None;

    if wants_local {
        settings.target_mode = GatewayTargetMode::Local;
        settings.remote_endpoint = None;
        if args.clear_key {
            settings.remote_api_key = None;
        }
        state_paths.write_settings(&settings)?;
        updated = true;
    } else if !is_status_only && let Some(raw_ep) = raw_target {
        let endpoint = GatewayEndpoint::try_new(raw_ep)?;
        let persisted_key = if args.clear_key {
            None
        } else if args.api_key.is_some() {
            normalize_optional_api_key(args.api_key.as_deref())
        } else if settings.remote_endpoint.as_ref() == Some(&endpoint) {
            normalize_optional_api_key(settings.remote_api_key.as_deref())
        } else {
            None
        };
        if !args.no_verify {
            let verify_key = persisted_key.clone().or_else(|| ambient_api_key.clone());
            probe = Some(probe_remote_endpoint(&endpoint, verify_key, true).await?);
        }
        settings.target_mode = GatewayTargetMode::Remote;
        settings.remote_endpoint = Some(endpoint);
        settings.remote_api_key = persisted_key;
        state_paths.write_settings(&settings)?;
        updated = true;
    } else if !is_status_only && (args.api_key.is_some() || args.clear_key) {
        let persisted_key = if args.clear_key {
            None
        } else {
            normalize_optional_api_key(args.api_key.as_deref())
        };
        if let Some(ref endpoint) = settings.remote_endpoint
            && !args.no_verify
        {
            let verify_key = persisted_key.clone().or_else(|| ambient_api_key.clone());
            probe = Some(probe_remote_endpoint(endpoint, verify_key, true).await?);
        }
        settings.remote_api_key = persisted_key;
        state_paths.write_settings(&settings)?;
        updated = true;
    }

    let env_override = std::env::var("AGY_REMOTE")
        .ok()
        .or_else(|| std::env::var("LIFTGATE_REMOTE").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let effective =
        resolve_effective_target_mode(None, None, ambient_api_key.as_deref(), &settings)?;
    let (effective_endpoint, effective_is_remote) = match &effective {
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            if probe.is_none() && !args.no_verify {
                probe = probe_remote_endpoint(endpoint, api_key.clone(), false)
                    .await
                    .ok();
            }
            (endpoint.base_url().to_owned(), true)
        }
        EffectiveTargetMode::Local { .. } => {
            let daemon = state_paths.read_daemon().ok().flatten();
            let listen = daemon
                .as_ref()
                .map_or_else(|| ServeArgs::default().listen, |d| d.listen);
            (format_connect_url(listen), false)
        }
    };

    Ok(RemoteOutcome {
        updated,
        target_mode: settings.target_mode,
        configured_endpoint: settings
            .remote_endpoint
            .as_ref()
            .map(|e| e.base_url().to_owned()),
        has_saved_api_key: normalize_optional_api_key(settings.remote_api_key.as_deref()).is_some(),
        env_override,
        effective_endpoint,
        effective_is_remote,
        settings_file: state_paths.settings_file(),
        probe,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct ResolvedUiTarget {
    pub authenticated_url: String,
    pub display_url: String,
}

pub async fn resolve_ui_target(
    state_paths: &StatePaths,
    args: &UiArgs,
) -> Result<ResolvedUiTarget, CliError> {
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
