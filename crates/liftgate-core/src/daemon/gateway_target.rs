use super::*;

pub fn resolve_client_api_key(
    explicit_cli_key: Option<&str>,
    managed_daemon: Option<&DaemonState>,
    target_listen: SocketAddr,
) -> Option<String> {
    if let Some(explicit) = normalize_optional_api_key(explicit_cli_key) {
        return (!liftgate_web_access::is_device_token(&explicit)).then_some(explicit);
    }
    if let Some(d) = managed_daemon
        && d.listen == target_listen
        && is_pid_alive(d.pid)
    {
        return normalize_optional_api_key(d.api_key.as_deref());
    }
    normalize_optional_api_key(std::env::var("AGY_GATEWAY_API_KEY").ok().as_deref())
        .filter(|key| !liftgate_web_access::is_device_token(key))
}

/// MCP clients can start long after a user has switched defaults. Resolve a
/// launch by its original origin, including when the harness filters its env.
pub fn launch_gateway_client(paths: &StatePaths, gateway: &str) -> Result<GatewayClient, CliError> {
    let endpoint = GatewayEndpoint::try_new(gateway)?;
    let inherited = std::env::var("LIFTGATE_URL")
        .ok()
        .filter(|url| url == endpoint.base_url())
        .and_then(|_| {
            normalize_optional_api_key(std::env::var("LIFTGATE_API_KEY").ok().as_deref())
        });
    let settings = paths.read_settings()?;
    let key = match resolve_effective_target_mode(
        None,
        Some(endpoint.base_url()),
        inherited.as_deref(),
        &settings,
    )? {
        EffectiveTargetMode::Remote { api_key, .. } => api_key,
        EffectiveTargetMode::Local { .. } => None,
    };
    let key = if key.is_none()
        && !endpoint.is_https()
        && let Some(addr) = endpoint.socket_addr()
        && let Some(daemon) = paths
            .read_daemon()?
            .filter(|d| d.listen == addr && is_pid_alive(d.pid))
    {
        normalize_optional_api_key(daemon.api_key.as_deref())
    } else {
        key
    };
    Ok(GatewayClient::from_endpoint(endpoint, key))
}

pub async fn ensure_gateway_ready(
    state_paths: &StatePaths,
    explicit_listen: Option<SocketAddr>,
    explicit_api_key: Option<String>,
    preferred_model: Option<&str>,
    auto_start: bool,
) -> Result<ActiveGatewayTarget, CliError> {
    ensure_gateway_ready_for_target(
        state_paths,
        explicit_listen,
        None,
        explicit_api_key,
        preferred_model,
        auto_start,
    )
    .await
}

pub async fn ensure_gateway_ready_for_target(
    state_paths: &StatePaths,
    explicit_listen: Option<SocketAddr>,
    explicit_remote: Option<&str>,
    explicit_api_key: Option<String>,
    preferred_model: Option<&str>,
    auto_start: bool,
) -> Result<ActiveGatewayTarget, CliError> {
    ensure_gateway_ready_for_provider_target(
        state_paths,
        explicit_listen,
        explicit_remote,
        explicit_api_key,
        preferred_model,
        None,
        None,
        auto_start,
    )
    .await
}

/// Parses per-session `--provider` (`<id>` or `<id>@<mode>`) and `--opt` flags into an optional
/// `/p/<route_spec>` segment and the explicitly chosen provider.
///
/// `--opt` alone yields `@<mode>`: the gateway keeps the session's pinned (or active) provider
/// and only overrides the optimization preset, which also holds for remote gateways whose
/// providers this machine cannot see.
pub fn resolve_session_route_spec(
    raw_provider: Option<&str>,
    raw_opt: Option<&str>,
) -> Result<(Option<String>, Option<ProviderId>), CliError> {
    let explicit_opt = match raw_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(slug) => Some(OptimizationPolicy::from_slug(slug).ok_or_else(|| {
            CliError::InvalidOptimizationMode {
                raw: slug.to_owned(),
            }
        })?),
        None => None,
    };
    let parsed =
        match raw_provider.map(str::trim).filter(|s| !s.is_empty()) {
            Some(spec) => Some(ProviderRouteSpec::parse(spec).ok_or_else(|| {
                CliError::InvalidProviderRoute {
                    spec: spec.to_owned(),
                }
            })?),
            None => None,
        };
    let route = match (parsed, explicit_opt) {
        (Some(mut spec), opt) => {
            if opt.is_some() {
                spec.optimization = opt;
            }
            Some(spec)
        }
        (None, Some(opt)) => Some(ProviderRouteSpec {
            target: None,
            optimization: Some(opt),
        }),
        (None, None) => None,
    };
    let explicit_provider = route.as_ref().and_then(|r| r.provider().cloned());
    Ok((route.map(|r| r.to_route_segment()), explicit_provider))
}

#[expect(
    clippy::too_many_arguments,
    reason = "launcher readiness resolver accepts optional listen, remote, api_key, model, provider, optimization, and auto_start"
)]
pub async fn ensure_gateway_ready_for_provider_target(
    state_paths: &StatePaths,
    explicit_listen: Option<SocketAddr>,
    explicit_remote: Option<&str>,
    explicit_api_key: Option<String>,
    preferred_model: Option<&str>,
    raw_provider: Option<&str>,
    raw_opt: Option<&str>,
    auto_start: bool,
) -> Result<ActiveGatewayTarget, CliError> {
    let (route_spec, explicit_prov) = resolve_session_route_spec(raw_provider, raw_opt)?;
    let preferred_model = preferred_model.map(str::trim).filter(|s| !s.is_empty());
    let mode = resolve_effective_target_mode(
        explicit_listen,
        explicit_remote,
        explicit_api_key.as_deref(),
        &state_paths.read_settings()?,
    )?;
    let explicit_listen = match mode {
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            let client = GatewayClient::from_endpoint(endpoint, api_key.clone());
            let default_model = remote_launch_model(
                &client,
                preferred_model,
                explicit_prov.as_ref(),
                route_spec.as_deref(),
            )
            .await?;
            return Ok(ActiveGatewayTarget {
                dashboard_url: format!("{}/", client.base_url()),
                default_model,
                api_key,
                client,
                is_remote: true,
                route_spec,
                launch: None,
            });
        }
        EffectiveTargetMode::Local { explicit_listen } => explicit_listen,
    };

    let registry = state_paths.read_provider_registry();
    let provider = explicit_prov
        .as_ref()
        .unwrap_or_else(|| registry.effective_active());
    let allow_missing_agy = provider.as_str() != ProviderId::AGY;
    let mut target = ensure_local_gateway(
        state_paths,
        explicit_listen,
        explicit_api_key,
        preferred_model,
        route_spec,
        allow_missing_agy,
        auto_start,
    )
    .await?;
    if let Some(model) = preferred_model {
        target.default_model = model.to_owned();
    } else if target.route_spec.is_some() || allow_missing_agy {
        let snapshot = target.client.fetch_launch_snapshot().await.ok();
        if let Some(model) = snapshot
            .as_ref()
            .and_then(|s| s.model_for(explicit_prov.as_ref()))
            .or_else(|| {
                registry
                    .get(provider)
                    .map(|p| p.default_model.as_str())
                    .filter(|s| !s.trim().is_empty())
            })
        {
            target.default_model = model.to_owned();
        } else if let Ok(models) = target
            .client
            .fetch_models_for_route(target.route_spec.as_deref())
            .await
            && let Some(first) = models.first()
        {
            target.default_model = first.id.clone();
        }
    }
    Ok(target)
}

pub(crate) async fn remote_launch_model(
    client: &GatewayClient,
    preferred: Option<&str>,
    provider: Option<&ProviderId>,
    route: Option<&str>,
) -> Result<String, CliError> {
    if let Some(model) = preferred {
        client
            .require_health(crate::client::DEFAULT_TIMEOUT)
            .await?;
        return Ok(model.to_owned());
    }
    // The authenticated snapshot doubles as readiness. Do not consult a
    // local profile or retry authentication failures via a different route.
    match client.fetch_launch_snapshot().await {
        Ok(snapshot) => {
            if let Some(model) = snapshot.model_for(provider) {
                return Ok(model.to_owned());
            }
        }
        Err(CliError::GatewayHttpStatus {
            status: 404 | 405, ..
        }) => {}
        Err(err) => return Err(err),
    }
    let models = client.fetch_models_for_route(route).await?;
    Ok(models
        .into_iter()
        .next()
        .map_or_else(|| ModelId::fallback_primary().to_string(), |m| m.id))
}

pub(super) async fn ensure_local_gateway(
    state_paths: &StatePaths,
    resolved_explicit_listen: Option<SocketAddr>,
    explicit_api_key: Option<String>,
    preferred_model: Option<&str>,
    route_spec: Option<String>,
    allow_missing_agy: bool,
    auto_start: bool,
) -> Result<ActiveGatewayTarget, CliError> {
    let daemon = state_paths.read_daemon()?;
    let settings = state_paths.read_settings()?;
    // A gateway that starts for this launch takes its model, unless the user saved one.
    let start_model = preferred_model
        .filter(|_| settings.saved_default_model().is_none())
        .map(str::to_owned);
    if let Some(addr) = resolved_explicit_listen {
        let key = resolve_client_api_key(explicit_api_key.as_deref(), daemon.as_ref(), addr);
        let client = GatewayClient::new(addr, key.clone());
        if client.check_health(Duration::from_millis(800)).await {
            let matching_daemon = daemon
                .as_ref()
                .filter(|d| d.listen == addr && is_pid_alive(d.pid));
            let dash_url = matching_daemon.map_or_else(
                || format!("{}/", client.base_url()),
                |d| format!("{}/", d.dashboard_base_url()),
            );
            let model_fallback = matching_daemon
                .map(|d| d.default_model.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("gemini-4-carbon-high");
            return Ok(ActiveGatewayTarget {
                dashboard_url: dash_url,
                default_model: preferred_model.unwrap_or(model_fallback).to_owned(),
                api_key: key,
                client,
                is_remote: false,
                route_spec,
                launch: None,
            });
        }
        let conflicting_managed_daemon = daemon
            .as_ref()
            .is_some_and(|d| d.listen != addr && is_pid_alive(d.pid));
        if !auto_start || conflicting_managed_daemon {
            return Err(CliError::GatewayUnreachable {
                url: format!("{}/healthz", client.base_url()),
                source: GatewayTransportError::NotRunning,
            });
        }
        let mut serve = ServeArgs {
            listen: addr,
            api_key: key,
            ..ServeArgs::default()
        };
        serve.default_model = start_model.or(serve.default_model);
        let daemon = start_daemon_with_options(state_paths, None, serve, false, allow_missing_agy)
            .await?
            .daemon;
        let client = GatewayClient::new(daemon.listen, daemon.api_key.clone());
        return Ok(ActiveGatewayTarget {
            dashboard_url: format!("{}/", daemon.dashboard_base_url()),
            default_model: daemon.default_model,
            api_key: daemon.api_key,
            client,
            is_remote: false,
            route_spec,
            launch: None,
        });
    }

    if let Some(mut daemon) = daemon {
        if auto_start && daemon.phase.is_starting() && is_pid_alive(daemon.pid) {
            daemon = wait_for_daemon(state_paths, &daemon, None, true)
                .await?
                .daemon;
        }
        let key = resolve_client_api_key(explicit_api_key.as_deref(), Some(&daemon), daemon.listen);
        let client = GatewayClient::new(daemon.listen, key.clone());
        if is_pid_alive(daemon.pid) && client.check_health(Duration::from_millis(800)).await {
            return Ok(ActiveGatewayTarget {
                dashboard_url: format!("{}/", daemon.dashboard_base_url()),
                default_model: if daemon.default_model.is_empty() {
                    "gemini-4-carbon-high".to_owned()
                } else {
                    daemon.default_model
                },
                api_key: key,
                client,
                is_remote: false,
                route_spec,
                launch: None,
            });
        }
    }

    let default_serve = ServeArgs::default();
    let fallback_key = normalize_optional_api_key(explicit_api_key.as_deref())
        .or_else(|| default_serve.api_key.clone());
    let fallback_client = GatewayClient::new(default_serve.listen, fallback_key.clone());
    if fallback_client
        .check_health(Duration::from_millis(500))
        .await
    {
        return Ok(ActiveGatewayTarget {
            dashboard_url: format!("{}/", fallback_client.base_url()),
            default_model: resolve_effective_default_model(
                preferred_model.or(default_serve.default_model.as_deref()),
                &settings,
            )?
            .into(),
            api_key: fallback_key,
            client: fallback_client,
            is_remote: false,
            route_spec,
            launch: None,
        });
    }

    if !auto_start {
        return Err(CliError::GatewayUnreachable {
            url: format!("{}/healthz", fallback_client.base_url()),
            source: GatewayTransportError::NotRunning,
        });
    }

    let mut serve = default_serve;
    if let Some(key) = explicit_api_key {
        serve.api_key = Some(key);
    }
    serve.default_model = start_model.or(serve.default_model);
    let daemon = start_daemon_with_options(state_paths, None, serve, false, allow_missing_agy)
        .await?
        .daemon;
    let client = GatewayClient::new(daemon.listen, daemon.api_key.clone());
    Ok(ActiveGatewayTarget {
        dashboard_url: format!("{}/", daemon.dashboard_base_url()),
        default_model: daemon.default_model,
        api_key: daemon.api_key,
        client,
        is_remote: false,
        route_spec,
        launch: None,
    })
}
