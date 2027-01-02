use super::*;
use crate::provider_runtime::{CatalogProbe, ProviderTestFailure};

#[derive(Deserialize)]
struct SetActiveProviderPayload {
    pub(super) provider_id: String,
}

#[derive(Deserialize)]
struct TestProviderPayload {
    pub(super) provider_id: String,
}

#[derive(Deserialize)]
struct RemoveProviderPayload {
    pub(super) provider_id: String,
    /// Also delete the instance's own state directory (its sign-in), as `lg provider remove
    /// --purge` does.
    #[serde(default)]
    pub(super) purge: bool,
}

/// How long removing an instance with `purge` waits for its `agy` backend to stop before it
/// deletes the directory that backend ran in.
const REMOVED_BACKEND_STOP: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Deserialize)]
struct SetOptimizationPayload {
    #[serde(default)]
    pub(super) mode: Option<String>,
    #[serde(default)]
    pub(super) policy: Option<liftgate_types::provider::OptimizationPolicy>,
}

pub(super) async fn handle_get_providers<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    Json(state.telemetry.provider_registry().snapshot()).into_response()
}

pub(super) async fn handle_set_active_provider<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: SetActiveProviderPayload =
        match read_authenticated_json_body(&state, http_req).await {
            Ok(p) => p,
            Err(err) => return err.into_openai_response(),
        };
    let Ok(id) = liftgate_types::provider::ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    let chosen = id.clone();
    let registry = state.telemetry.provider_registry();
    if let Err(response) = write_off_workers(Arc::clone(&registry), move |r| {
        r.set_active_provider(&chosen)
    })
    .await
    {
        return response;
    }
    let selected = id.clone();
    tokio::spawn(async move { registry.refresh_http_catalogs(Some(&selected)).await });
    state.telemetry.notify_change();
    Json(json!({ "ok": true, "active_provider": id.as_str() })).into_response()
}

pub(super) async fn handle_set_optimization_policy<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: SetOptimizationPayload = match read_authenticated_json_body(&state, http_req).await
    {
        Ok(p) => p,
        Err(err) => return err.into_openai_response(),
    };
    let next_policy = if let Some(pol) = payload.policy {
        pol
    } else if let Some(ref slug) = payload.mode
        && let Some(pol) = liftgate_types::provider::OptimizationPolicy::from_slug(slug)
    {
        pol
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": { "message": "expected `mode` (`optimized` | `passthrough`) or `policy`" } })),
        )
            .into_response();
    };
    let mode = next_policy.mode();
    let policy = next_policy.clone();
    let registry = state.telemetry.provider_registry();
    if let Err(response) =
        write_off_workers(registry, move |r| r.set_optimization_policy(policy)).await
    {
        return response;
    }
    state.telemetry.notify_change();
    Json(json!({
        "ok": true,
        "optimization_mode": mode,
        "optimization_policy": next_policy,
    }))
    .into_response()
}

impl<B: AcpBackend> AppState<B> {
    /// An account change invalidates both main agents, unlike parking a single worker.
    pub(super) fn evict_agy_sessions(&self, id: &str, backend: &Arc<B>) {
        self.pool.evict_provider_sessions(id, backend.as_ref());
        if let Some(peer) = self.agy_backends.client_workspace_for(backend) {
            self.pool.evict_provider_sessions(id, peer.as_ref());
        }
    }

    /// The **Test** of an instance: a connection (or a session) and, for a local CLI, its own
    /// sign-in check. A pass marks it verified, which takes it into automatic pools.
    pub async fn test_provider(
        &self,
        id: &liftgate_types::provider::ProviderId,
    ) -> Result<crate::provider_runtime::ProviderProbeReport, ProviderTestFailure> {
        self.telemetry
            .provider_registry()
            .share_provider_test(id, async |probe| self.test_provider_once(id, probe).await)
            .await
    }

    async fn test_provider_once(
        &self,
        id: &liftgate_types::provider::ProviderId,
        probe: &CatalogProbe,
    ) -> Result<crate::provider_runtime::ProviderProbeReport, ProviderTestFailure> {
        let registry = self.telemetry.provider_registry();
        let agy = registry
            .profile(id)
            .filter(|profile| profile.driver == ProviderDriverKind::AgyAcp);
        let probed = match agy {
            Some(profile) => match self.resolve_agy_backend(&profile).await {
                Ok(agy_backend) => {
                    let permit = liftgate_resource_budget::Permit::try_turn().ok_or_else(|| {
                        ProviderTestFailure {
                            kind: "busy",
                            error: "The gateway is busy. Retry after the active turn finishes."
                                .into(),
                        }
                    })?;
                    registry.release_idle_cli(None).await;
                    let _turn = self
                        .pool
                        .prepare_worker(&agy_backend, Some(&self.agy_backends), permit)
                        .await;
                    registry.run_probe(id, agy_backend.as_ref(), probe).await
                }
                Err(err) => {
                    tracing::warn!(provider = %id, error = ?err, "failed to start agy instance for probe");
                    return Err(ProviderTestFailure {
                        kind: "spawn_failed",
                        error: liftgate_types::error::format_error_chain(&err),
                    });
                }
            },
            None => registry.run_probe(id, self.backend.as_ref(), probe).await,
        };
        let report = probed.map_err(|err| {
            tracing::warn!(provider = %id, error = ?err, "provider connectivity probe failed");
            ProviderTestFailure {
                kind: err.kind(),
                error: err.client_message("lg"),
            }
        })?;
        // A local CLI must also be signed in: its own status command says so.
        if let Some(profile) = registry.profile(id)
            && let Some(check) = crate::quota::check_cli_sign_in(self, &profile).await
        {
            match check {
                Ok(true) => {}
                Ok(false) => {
                    return Err(ProviderTestFailure {
                        kind: "signed_out",
                        error: format!(
                            "`{id}` is not signed in: run `lg provider login {id} --cli`"
                        ),
                    });
                }
                Err(err) => {
                    use liftgate_types::quota::QuotaFailureKind;
                    let failure = err.to_failure();
                    let kind = match failure.kind {
                        QuotaFailureKind::NotInstalled => "binary_not_found",
                        QuotaFailureKind::SignedOut => "signed_out",
                        QuotaFailureKind::Timeout => "timeout",
                        QuotaFailureKind::Unsupported
                        | QuotaFailureKind::Upstream
                        | QuotaFailureKind::Malformed
                        | QuotaFailureKind::Unknown => "sign_in_check_failed",
                    };
                    return Err(ProviderTestFailure {
                        kind,
                        error: failure.message,
                    });
                }
            }
        }
        // Only the tested launch may enter automatic pools. Recheck after
        // the write, which also loads any edits another process just saved.
        let marked = write_off_workers(Arc::clone(&registry), {
            let id = id.clone();
            let generation = probe.generation;
            move |r| r.mark_verified(&id, generation, unix_timestamp_ms())
        })
        .await;
        if registry.catalog_generation(id) != probe.generation {
            return Err(ProviderTestFailure {
                kind: "provider_changed",
                error: format!("Provider `{id}` changed during the test"),
            });
        }
        if matches!(marked, Ok(true)) {
            self.with_directory(|registry, dir| registry.routing().instances_changed(dir));
            self.telemetry.notify_change();
        }
        Ok(report)
    }

    /// The caller holds the maintenance permit, so a turn cannot race
    /// the idle check. A pending tool call keeps its process and session.
    pub async fn prepare_agy_login(&self, _guard: &liftgate_resource_budget::Permit) -> bool {
        // The login may run in another process. Release the checked slot for
        // the login child, which must still acquire its own host reservation.
        liftgate_resource_budget::WorkerPermit::acquire_or_reclaim(
            self.pool.park_one_idle_worker(&self.agy_backends),
        )
        .await
        .is_ok()
    }

    /// Retire the previous account's answers and continuation handles only
    /// for the instance that signed in and forks sharing its CLI state.
    /// Usage history and unrelated sessions stay intact.
    pub async fn refresh_signed_in(&self, id: &liftgate_types::provider::ProviderId) {
        let registry = self.telemetry.provider_registry();
        let profiles = registry.profiles_with_effective_proxy();
        evict_stale_provider_runtimes(self, &registry, &profiles);
        let affected = registry.signed_in_instances(id);
        for id in &affected {
            registry.invalidate_catalog(id);
            let instance = id.as_str();
            registry.quota_cache().signed_in(instance);
            registry.evict_stateful_provider(instance);
            if let Some(backend) = self.agy_backends.cached_backend(instance) {
                self.evict_agy_sessions(instance, &backend);
            }
            self.pool.forget_provider_resumable_sessions(instance);
            // After its sessions ended: their last failures were the previous account's.
            registry.routing().signed_in(id);
        }
        registry.forget_removed_quota(&profiles);
        for id in &affected {
            if let Some(backend) = self.agy_backends.cached_backend(id.as_str()) {
                for worker in std::iter::once(&backend)
                    .chain(self.agy_backends.client_workspace_for(&backend))
                {
                    // Turns of the previous account may keep its process for a while.
                    worker.sign_in_changed();
                    if let Some(_guard) = liftgate_resource_budget::Permit::maintenance() {
                        worker.park_if_idle(|| {}).await;
                    }
                    worker.clear_login_catalog().await;
                }
                // The previous account's list may have been read again before it was cleared.
                registry.invalidate_catalog(id);
            }
        }
        let refresh = Arc::clone(&registry);
        let telemetry = self.telemetry.clone();
        tokio::spawn(async move {
            // Forks can share CLI state but keep independent routes and limits.
            // Probe each invalidated profile through its own command and proxy.
            for instance in affected {
                refresh.refresh_http_catalogs(Some(&instance)).await;
                telemetry.notify_change();
            }
        });
        self.with_directory(|registry, dir| registry.routing().instances_changed(dir));
        self.telemetry.notify_change();
    }

    /// Reloads `providers.json` / `credentials.json` into this gateway, retiring what changed:
    /// runtimes of removed or changed instances, their pooled sessions and quota answers.
    pub fn reload_providers(&self) -> Result<bool, crate::provider_runtime::ProviderRegistryError> {
        let registry = self.telemetry.provider_registry();
        let prev_agy_rev = builtin_agy_revision(&registry);
        let reloaded = registry.reload_instances()?;
        let profiles = registry.profiles_with_effective_proxy();
        evict_stale_provider_runtimes(self, &registry, &profiles);
        if builtin_agy_revision(&registry) != prev_agy_rev {
            self.evict_agy_sessions(liftgate_types::provider::ProviderId::AGY, &self.backend);
        }
        self.pool
            .retain_resumable_providers(|pid| profiles.iter().any(|(p, _)| p.id.as_str() == pid));
        registry.forget_removed_quota(&profiles);
        tokio::spawn(async move { registry.refresh_http_catalogs(None).await });
        self.with_directory(|registry, dir| registry.routing().instances_changed(dir));
        self.telemetry.notify_change();
        Ok(reloaded)
    }
}

pub(super) async fn handle_test_provider<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    let payload: TestProviderPayload = match read_authenticated_json_body(&state, http_req).await {
        Ok(p) => p,
        Err(err) => return err.into_openai_response(),
    };
    let Ok(id) = liftgate_types::provider::ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    match state.test_provider(&id).await {
        Ok(report) => Json(report).into_response(),
        Err(failure) => probe_failure(&id, failure.kind, failure.error),
    }
}

pub(super) async fn handle_reload_providers<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let Ok(signed_in) = query_param(&uri, "signed_in")
        .map(liftgate_types::provider::ProviderId::try_new)
        .transpose()
    else {
        return invalid_provider_id_response();
    };
    let reload = if signed_in.is_some() {
        state.telemetry.provider_registry().reload_instances()
    } else {
        state.reload_providers()
    };
    match reload {
        Ok(reloaded) => {
            if let Some(id) = &signed_in {
                state.refresh_signed_in(id).await;
            }
            Json(json!({ "ok": true, "reloaded": reloaded, "signed_in": signed_in }))
                .into_response()
        }
        Err(err) => registry_error_response(err),
    }
}

/// Browser requests to provider endpoints (state changes, and quota reads that start provider
/// CLIs) must come from the dashboard: loopback pages may talk to a loopback gateway on any port
/// (the dashboard can run on its own `--ui-listen` port or the Vite dev server), other pages
/// only to their own authority. Without a gateway API key the host must also be loopback or an
/// IP literal, which defeats DNS rebinding. Browsers omit `Origin` on same-origin `GET`s,
/// navigations and no-CORS subresources; then `Sec-Fetch-Site` tells them apart, `cross-site`
/// is rejected and the host rule still applies. Clients that send neither header (`curl`,
/// `lg`) are not browsers and pass.
pub(super) fn dashboard_origin_ok(headers: &HeaderMap, api_key_configured: bool) -> bool {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let host = header("host").unwrap_or_default();
    let host_name = authority_host(host);
    let host_trusted = api_key_configured || rebinding_safe_host(host);
    let Some(origin) = header("origin") else {
        return match header("sec-fetch-site") {
            None => true,
            Some(site) if site.eq_ignore_ascii_case("cross-site") => false,
            Some(_) => host_trusted,
        };
    };
    let (scheme, origin_authority) = origin.split_once("://").unwrap_or(("", ""));
    // Loopback pages may use a loopback gateway on any port and scheme.
    if is_loopback_host(&authority_host(origin_authority)) && is_loopback_host(&host_name) {
        return true;
    }
    if !origin_authority.eq_ignore_ascii_case(host) {
        return false;
    }
    if api_key_configured {
        return true;
    }
    // Keyless, only the gateway's own origin is the dashboard. The gateway serves plain HTTP,
    // and an explicit port pins the listener: without one, `http://ip` (port 80) and
    // `https://ip` (port 443, a TLS proxy in front) share an authority but are two origins.
    scheme.eq_ignore_ascii_case("http") && has_explicit_port(host) && host_trusted
}

/// Whether `authority` (`host:port`, `[v6]:port`) names its port.
fn has_explicit_port(authority: &str) -> bool {
    authority.rsplit_once(':').is_some_and(|(host, port)| {
        !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && (!host.starts_with('[') || host.ends_with(']'))
    })
}

/// The lowercase host of an `authority` (`host[:port]`, IPv6 without brackets).
pub(super) fn authority_host(authority: &str) -> String {
    let without_port = match authority.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    };
    without_port.trim_matches(['[', ']']).to_ascii_lowercase()
}

pub(super) fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// A loopback or IP-literal `authority`: a page served under another name cannot rebind to it.
pub(super) fn rebinding_safe_host(authority: &str) -> bool {
    let host = authority_host(authority);
    is_loopback_host(&host) || host.parse::<std::net::IpAddr>().is_ok()
}

pub(super) fn forbidden_origin_response() -> Response {
    error_response(
        StatusCode::FORBIDDEN,
        "permission_error",
        "cross_origin_rejected",
        "this request must come from the dashboard origin".to_owned(),
        None,
    )
}

#[derive(Deserialize)]
struct UpsertProviderPayload {
    pub(super) profile: liftgate_types::provider::ProviderProfileConfig,
    /// `None` keeps the stored key, `""` removes it, anything else stores it (write-only).
    #[serde(default)]
    pub(super) api_key: Option<String>,
    /// Reject when a provider with this id already exists.
    #[serde(default)]
    create: bool,
}

#[derive(Deserialize)]
struct SetProviderEnabledPayload {
    pub(super) provider_id: String,
    pub(super) enabled: bool,
}

pub(super) async fn handle_get_provider_templates<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let registry = state.telemetry.provider_registry();
    match tokio::task::spawn_blocking(move || {
        liftgate_types::provider::ProviderDriverKind::ALL
            .iter()
            .map(|driver| {
                let suggested_id = registry.fresh_instance_id(*driver)?;
                let suggested_display_name = driver.default_instance_display_name(&suggested_id);
                let default_data_dir = registry
                    .default_instance_data_dir(*driver, &suggested_id)
                    .map(|p| p.display().to_string());
                let mut profile = liftgate_types::provider::ProviderProfileConfig::builtin(
                    suggested_id.clone(),
                    *driver,
                );
                profile.display_name = suggested_display_name.clone();
                Ok(json!({
                    "driver": driver,
                    "display_name": driver.display_name(),
                    "family": driver.family(),
                    "suggested_id": suggested_id.as_str(),
                    "suggested_display_name": suggested_display_name,
                    "default_data_dir": default_data_dir,
                    "uses_isolated_state_dir": driver.uses_isolated_state_dir(),
                    "profile": profile,
                }))
            })
            .collect::<Result<Vec<_>, liftgate_provider_registry::ProviderRegistryError>>()
    })
    .await
    {
        Ok(Ok(templates)) => Json(json!({ "templates": templates })).into_response(),
        Ok(Err(err)) => registry_error_response(err),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub(super) async fn handle_get_provider_detail<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(provider_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let Ok(id) = liftgate_types::provider::ProviderId::try_new(&provider_id) else {
        return invalid_provider_id_response();
    };
    let registry = state.telemetry.provider_registry();
    let Some(profile) = registry.profile(&id) else {
        return GatewayError::NotFound {
            resource: format!("provider:{id}"),
        }
        .into_openai_response();
    };
    let effective_proxy = registry
        .effective_proxy_for(&profile)
        .map(|p| p.redacted_display().into_owned());
    // The editor sends the masked address back unchanged, which keeps the stored one.
    let mut shown = json!(profile);
    if let (Some(url), Some(fields)) = (&profile.proxy, shown.as_object_mut()) {
        fields.insert("proxy".to_owned(), json!(url.redacted_display()));
    }
    let resolved_data_dir = registry.resolved_data_dir(&profile);
    Json(json!({
        "profile": shown,
        "builtin": liftgate_types::provider::ProviderId::is_builtin_id_or_alias(id.as_str()),
        "has_stored_key": registry.has_stored_key(&id),
        "status": registry.readiness(&id),
        "effective_proxy": effective_proxy,
        "resolved_data_dir": resolved_data_dir.as_ref().filter(|_| profile.local_account.is_none()).map(|p| p.display().to_string()),
        "isolated_state": resolved_data_dir.is_some(),
        "catalog": registry.catalog_for(&id).unwrap_or_default(),
        "default_catalog": registry.default_catalog_for(&id).unwrap_or_default(),
    }))
    .into_response()
}

pub(super) async fn handle_upsert_provider<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: UpsertProviderPayload = match read_authenticated_json_body(&state, http_req).await
    {
        Ok(p) => p,
        Err(err) => return err.into_openai_response(),
    };
    let registry = state.telemetry.provider_registry();
    let id = payload.profile.id.clone();
    let prev_agy_rev = (id == liftgate_types::provider::ProviderId::agy())
        .then(|| builtin_agy_revision(&registry))
        .flatten();
    let writer = registry.clone();
    let written = tokio::task::spawn_blocking(move || {
        if payload.create {
            writer.create_provider(payload.profile, payload.api_key)
        } else {
            writer
                .upsert_provider(payload.profile, payload.api_key)
                .map(|()| true)
        }
    })
    .await;
    match written {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return provider_exists_response(&id),
        Ok(Err(err)) => return registry_error_response(err),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
    let profiles = registry.profiles_with_effective_proxy();
    evict_stale_provider_runtimes(&state, &registry, &profiles);
    registry.evict_stateful_provider(id.as_str());
    if id == liftgate_types::provider::ProviderId::agy()
        && builtin_agy_revision(&registry) != prev_agy_rev
    {
        state.evict_agy_sessions(id.as_str(), &state.backend);
    }
    let refresh = state.telemetry.provider_registry();
    let refresh_id = id.clone();
    tokio::spawn(async move { refresh.refresh_http_catalogs(Some(&refresh_id)).await });
    state.telemetry.notify_change();
    Json(json!({ "ok": true, "provider_id": id.as_str(), "status": registry.readiness(&id) }))
        .into_response()
}

pub(super) async fn handle_remove_provider<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: RemoveProviderPayload = match read_authenticated_json_body(&state, http_req).await
    {
        Ok(p) => p,
        Err(err) => return err.into_openai_response(),
    };
    let Ok(id) = liftgate_types::provider::ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    let registry = state.telemetry.provider_registry();
    let removed_profile = registry.profile(&id);
    let target = id.clone();
    match write_off_workers(std::sync::Arc::clone(&registry), move |r| {
        r.remove_provider(&target)
    })
    .await
    {
        Ok(removed) => {
            registry.set_discovered_models(&id, Vec::new());
            // Taken out before the sweep below, so that its shutdown can be awaited.
            let evicted = state.agy_backends.evict(id.as_str());
            let profiles = registry.profiles_with_effective_proxy();
            evict_stale_provider_runtimes(&state, &registry, &profiles);
            state.pool.forget_provider_resumable_sessions(id.as_str());
            let stopping = if let Some(evicted) = evicted {
                state.pool.evict_provider_sessions(id.as_str(), &*evicted);
                Some(tokio::spawn(async move {
                    evicted.shutdown().await;
                }))
            } else {
                state.evict_agy_sessions(id.as_str(), &state.backend);
                None
            };
            registry.evict_stateful_provider(id.as_str());
            registry.forget_removed_quota(&profiles);
            state.telemetry.notify_change();
            let state_dir = match removed_profile.filter(|_| removed) {
                // A task of its own, so a client that hangs up never leaves it half done.
                Some(profile) => tokio::spawn(settle_state_dir(
                    std::sync::Arc::clone(&registry),
                    std::sync::Arc::clone(&state.telemetry),
                    profile,
                    payload.purge,
                    stopping,
                ))
                .await
                .unwrap_or(Value::Null),
                None => Value::Null,
            };
            Json(json!({
                "ok": true,
                "removed": removed,
                "reset": liftgate_types::provider::ProviderId::is_builtin_id_or_alias(id.as_str()),
                "active_provider": registry.active_provider().as_str(),
                "state_dir": state_dir,
            }))
            .into_response()
        }
        Err(response) => response,
    }
}

/// Settles the directory a removed instance kept its sign-in in. With `purge`, its own
/// directory is deleted once nothing runs there: its `agy` backend has stopped and no Codex or
/// Grok turn of it runs. Still running after [`REMOVED_BACKEND_STOP`], it is kept and reported.
async fn settle_state_dir(
    registry: std::sync::Arc<crate::provider_runtime::ProviderRuntimeRegistry>,
    telemetry: std::sync::Arc<crate::telemetry::TelemetryHub>,
    profile: ProviderProfileConfig,
    purge: bool,
    stopping: Option<tokio::task::JoinHandle<()>>,
) -> Value {
    let mut stopped = true;
    if purge {
        let deadline = tokio::time::Instant::now() + REMOVED_BACKEND_STOP;
        if let Some(stopping) = stopping {
            stopped = tokio::time::timeout_at(deadline, stopping).await.is_ok();
        }
        // A Codex or Grok child lives as long as its turn: wait for those (a turn that ends
        // notifies the hub), then drop the sessions they parked again, with their groups.
        let mut changes = telemetry.subscribe();
        while stopped && telemetry.provider_busy(profile.id.as_str()) {
            stopped = tokio::time::timeout_at(deadline, changes.recv())
                .await
                .is_ok();
        }
        registry.evict_stateful_provider(profile.id.as_str());
    }
    let delete = purge && stopped;
    let settled =
        tokio::task::spawn_blocking(move || registry.settle_removed_state_dir(&profile, delete))
            .await;
    match settled {
        // Never deleted under a process that still runs there.
        Ok(Ok(Some(crate::provider_runtime::RemovedStateDir::Kept(dir)))) if purge => json!({
            "path": dir.display().to_string(),
            "outcome": "failed",
            "error": "the instance was still running there; delete the directory once it stops",
        }),
        Ok(Ok(Some(settled))) => removed_state_dir_json(&settled),
        Ok(Ok(None)) => Value::Null,
        Ok(Err(crate::provider_runtime::ProviderRegistryError::DeleteStateDir {
            path,
            source,
        })) => {
            json!({
                "path": path.display().to_string(),
                "outcome": "failed",
                "error": source.to_string(),
            })
        }
        Ok(Err(_)) | Err(_) => json!({ "outcome": "failed" }),
    }
}

/// `{"path", "outcome": "deleted" | "kept" | "shared" | "custom", "shared_with"?}`.
fn removed_state_dir_json(settled: &crate::provider_runtime::RemovedStateDir) -> Value {
    use crate::provider_runtime::RemovedStateDir;
    let path = settled.dir().display().to_string();
    match settled {
        RemovedStateDir::Deleted(_) => json!({ "path": path, "outcome": "deleted" }),
        RemovedStateDir::Kept(_) => json!({ "path": path, "outcome": "kept" }),
        RemovedStateDir::Shared { by, .. } => {
            json!({ "path": path, "outcome": "shared", "shared_with": by.as_str() })
        }
        RemovedStateDir::Custom(_) => json!({ "path": path, "outcome": "custom" }),
    }
}

pub(super) async fn handle_set_provider_enabled<B: AcpBackend>(
    State(state): State<AppState<B>>,
    http_req: Request,
) -> Response {
    if !dashboard_origin_ok(http_req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: SetProviderEnabledPayload =
        match read_authenticated_json_body(&state, http_req).await {
            Ok(p) => p,
            Err(err) => return err.into_openai_response(),
        };
    let Ok(id) = liftgate_types::provider::ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    let (target, enabled) = (id.clone(), payload.enabled);
    let registry = state.telemetry.provider_registry();
    match write_off_workers(Arc::clone(&registry), move |r| {
        r.set_provider_enabled(&target, enabled)
    })
    .await
    {
        Ok(()) => {
            registry.retain_live_chat_runtimes(&registry.profiles_with_effective_proxy());
            if enabled {
                let selected = id.clone();
                tokio::spawn(async move { registry.refresh_http_catalogs(Some(&selected)).await });
            } else {
                registry.evict_stateful_provider(id.as_str());
            }
            state.telemetry.notify_change();
            Json(json!({ "ok": true, "provider_id": id.as_str(), "enabled": payload.enabled }))
                .into_response()
        }
        Err(response) => response,
    }
}

/// `409`: the ID names another profile or vault entry, or a removed instance's retained login.
pub(super) fn provider_exists_response(id: &liftgate_types::provider::ProviderId) -> Response {
    error_response(
        StatusCode::CONFLICT,
        "invalid_request_error",
        "provider_exists",
        format!("provider ID `{id}` is already in use or has retained state"),
        None,
    )
}

/// `502` with the probe failure body the dashboard and `lg provider test` read.
fn probe_failure(id: &liftgate_types::provider::ProviderId, kind: &str, error: String) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "ok": false, "provider_id": id.as_str(), "kind": kind, "error": error })),
    )
        .into_response()
}

pub(super) fn invalid_provider_id_response() -> Response {
    invalid_id_response("provider")
}

/// `400` for a request whose `kind` id (`provider`, `route`, `model`) is not a valid one.
pub(super) fn invalid_id_response(kind: &str) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        &format!("invalid_{kind}_id"),
        format!("invalid {kind} id"),
        None,
    )
}

/// Runs a registry write on the blocking pool: it re-reads and fsyncs the state files.
#[expect(
    clippy::result_large_err,
    reason = "the error is the finished HTTP response, returned unchanged"
)]
pub(super) async fn write_off_workers<R, T>(
    registry: std::sync::Arc<R>,
    write: impl FnOnce(&R) -> Result<T, liftgate_provider_registry::ProviderRegistryError>
    + Send
    + 'static,
) -> Result<T, Response>
where
    R: Send + Sync + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(move || write(&registry)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(registry_error_response(err)),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    }
}

/// Maps a registry failure to a stable JSON error envelope; the cause chain goes to the log.
pub(super) fn registry_error_response(
    err: liftgate_provider_registry::ProviderRegistryError,
) -> Response {
    tracing::warn!(error = ?err, "provider registry update failed");
    GatewayError::from(err).into_openai_response()
}

pub(super) fn builtin_agy_revision(
    registry: &crate::provider_runtime::ProviderRuntimeRegistry,
) -> Option<String> {
    let agy_id = liftgate_types::provider::ProviderId::agy();
    let profile = registry.profile(&agy_id)?;
    let proxy = registry.effective_proxy_for(&profile);
    Some(liftgate_provider_registry::launch_revision(
        &profile,
        proxy.as_ref(),
    ))
}

pub(super) fn evict_stale_provider_runtimes<B: AcpBackend>(
    state: &AppState<B>,
    registry: &crate::provider_runtime::ProviderRuntimeRegistry,
    profiles: &[(
        ProviderProfileConfig,
        Option<liftgate_types::config::ProxyUrl>,
    )],
) {
    registry.retain_live_chat_runtimes(profiles);
    let live_revisions: HashMap<String, String> = profiles
        .iter()
        .map(|(profile, proxy)| {
            (
                profile.id.as_str().to_owned(),
                liftgate_provider_registry::launch_revision(profile, proxy.as_ref()),
            )
        })
        .collect();
    for (stale_id, stale_backend) in state.agy_backends.retain_matching(&live_revisions) {
        state
            .pool
            .evict_provider_sessions(&stale_id, &*stale_backend);
        registry.evict_stateful_provider(&stale_id);
        tokio::spawn(async move {
            stale_backend.shutdown().await;
        });
    }
}
