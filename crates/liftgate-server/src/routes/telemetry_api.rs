use super::*;

fn build_telemetry_snapshot<B: AcpBackend>(state: &AppState<B>) -> GatewayTelemetrySnapshot {
    let default_model = state.config.default_model.get();
    // Another process takes the place of the first one when the proxy or the command changes.
    let built_in = state
        .agy_backends
        .cached_backend(liftgate_types::provider::ProviderId::AGY)
        .unwrap_or_else(|| Arc::clone(&state.backend));
    let acp_process =
        built_in.process_telemetry(default_model.as_str(), state.config.acp_mode.as_str());
    let session_pool = state.pool.snapshot();
    let (metrics, cache_telemetry, active_tasks, recent_tasks) = state.telemetry.snapshot_tasks();
    let elastic_io = state.telemetry.elastic_io_snapshot();
    let registry = state.telemetry.provider_registry();
    let crate::provider_runtime::ProviderSnapshot {
        active_provider,
        optimization_mode,
        optimization_policy,
        providers,
    } = registry.snapshot();
    let active_prov_id =
        liftgate_types::provider::ProviderId::try_new(&active_provider).unwrap_or_default();
    let is_active_agy = providers
        .iter()
        .find(|p| p.id == active_prov_id.as_str())
        .is_some_and(|p| p.driver == ProviderDriverKind::AgyAcp);
    let agy_models = if is_active_agy {
        state
            .agy_backends
            .cached_backend(active_prov_id.as_str())
            .map(|b| b.available_models())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (_, available_models) =
        registry.models_for_provider(&active_prov_id, &agy_models, &default_model);

    GatewayTelemetrySnapshot {
        generated_at_unix_ms: unix_timestamp_ms(),
        gateway_version: Cow::Borrowed(env!("CARGO_PKG_VERSION")),
        active_provider,
        optimization_mode,
        optimization_policy,
        providers,
        vision_offload_enabled: state.config.vision_offload.load(Ordering::Relaxed),
        mcp_tool_bridge_enabled: state.config.mcp_tool_bridge.load(Ordering::Relaxed),
        acp_process,
        session_pool,
        metrics,
        cache_telemetry,
        elastic_io,
        tool_call_telemetry: state.telemetry.tool_call_summary(),
        context_capture: state.telemetry.context_capture_summary(),
        usage: state.telemetry.usage_summary(),
        auto_update: state.telemetry.auto_update_summary(),
        active_tasks,
        recent_tasks,
        available_models,
    }
}

pub(super) async fn handle_telemetry_snapshot<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    if raw_query_param(&uri, "view") == Some("launch") {
        use liftgate_types::telemetry::{AcpLaunchModel, LaunchSnapshot};

        let registry = state.telemetry.provider_registry();
        let (active_provider, providers) = registry.launch_models();
        let default_model = state.config.default_model.get();
        // A remote switch must not wake a parked worker to count models.
        let cached = state
            .agy_backends
            .cached_backend(active_provider.as_str())
            .map(|backend| backend.available_models())
            .unwrap_or_default();
        let (_, available_models) =
            registry.models_for_provider(&active_provider, &cached, &default_model);
        return Json(LaunchSnapshot {
            active_provider,
            providers,
            available_models,
            acp_process: AcpLaunchModel {
                default_model: default_model.as_str().to_owned(),
            },
        })
        .into_response();
    }
    Json(build_telemetry_snapshot(&state)).into_response()
}

pub(super) async fn handle_telemetry_events<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }

    let cap = state.config.limits.channel_capacity().get();
    let (sse_tx, sse_rx) = mpsc::channel::<Result<Bytes, Infallible>>(cap);
    let mut notify_rx = state.telemetry.subscribe();
    let mut shutdown_rx = state.telemetry.subscribe_shutdown();
    if *shutdown_rx.borrow() {
        return sse_body_response(sse_rx);
    }

    tokio::spawn(async move {
        let initial = build_telemetry_snapshot(&state);
        if !send_sse_frame(&sse_tx, "snapshot", &initial).await {
            return;
        }

        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let _ = tick.tick().await;

        loop {
            tokio::select! {
                biased;
                () = sse_tx.closed() => return,
                () = wait_shutdown_signal(&mut shutdown_rx) => return,
                recv_res = notify_rx.recv() => {
                    if matches!(recv_res, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                    let snap = build_telemetry_snapshot(&state);
                    if !send_sse_frame(&sse_tx, "snapshot", &snap).await {
                        return;
                    }
                }
                _ = tick.tick() => {
                    let snap = build_telemetry_snapshot(&state);
                    if !send_sse_frame(&sse_tx, "snapshot", &snap).await {
                        return;
                    }
                }
            }
        }
    });

    sse_body_response(sse_rx)
}

pub(super) async fn wait_shutdown_signal(rx: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = rx.wait_for(|&stop| stop).await;
}

pub(super) async fn handle_close_idle_session<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }

    let closed = state
        .pool
        .close_idle_session_with_pool(&session_id, &state.agy_backends);
    if closed {
        state.telemetry.notify_change();
    }
    Json(json!({ "closed": closed, "session_id": session_id })).into_response()
}

#[derive(Deserialize)]
struct VisionOffloadTogglePayload {
    #[serde(default)]
    pub(super) enabled: Option<bool>,
}

fn parse_query_bool_param(uri: &Uri, param_key: &str) -> Result<Option<bool>, &'static str> {
    let Some(query) = uri.query() else {
        return Ok(None);
    };
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == param_key {
            return match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => Ok(Some(true)),
                "0" | "false" | "off" | "no" => Ok(Some(false)),
                _ => Err("invalid boolean query value (expected `true` or `false`)"),
            };
        }
    }
    Ok(None)
}

pub(super) async fn handle_set_vision_offload<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }

    let query_opt = match parse_query_bool_param(&uri, "enabled") {
        Ok(opt) => opt,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": msg,
                        "type": "invalid_request_error",
                    }
                })),
            )
                .into_response();
        }
    };
    let body_opt = if query_opt.is_none() && !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<VisionOffloadTogglePayload>(&body) {
            Ok(parsed) => parsed.enabled,
            Err(err) => {
                return GatewayError::from(RequestBodyError::from(err)).into_openai_response();
            }
        }
    } else {
        None
    };

    let next = match query_opt.or(body_opt) {
        Some(explicit) => {
            state
                .config
                .vision_offload
                .store(explicit, Ordering::Release);
            explicit
        }
        None => !state
            .config
            .vision_offload
            .fetch_xor(true, Ordering::AcqRel),
    };
    if let Some(ref settings_path) = state.config.settings_path {
        crate::telemetry::sync_settings_json_bool_field(settings_path, "vision_offload", next);
    }
    state.telemetry.notify_change();
    Json(json!({ "vision_offload_enabled": next })).into_response()
}

pub(super) async fn handle_set_mcp_tool_bridge<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }

    let query_opt = match parse_query_bool_param(&uri, "enabled") {
        Ok(opt) => opt,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": msg,
                        "type": "invalid_request_error",
                    }
                })),
            )
                .into_response();
        }
    };
    let body_opt = if query_opt.is_none() && !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<VisionOffloadTogglePayload>(&body) {
            Ok(parsed) => parsed.enabled,
            Err(err) => {
                return GatewayError::from(RequestBodyError::from(err)).into_openai_response();
            }
        }
    } else {
        None
    };

    let next = match query_opt.or(body_opt) {
        Some(explicit) => {
            state
                .config
                .mcp_tool_bridge
                .store(explicit, Ordering::Release);
            explicit
        }
        None => !state
            .config
            .mcp_tool_bridge
            .fetch_xor(true, Ordering::AcqRel),
    };
    if let Some(ref settings_path) = state.config.settings_path {
        crate::telemetry::sync_settings_json_bool_field(settings_path, "mcp_tool_bridge", next);
    }
    state.telemetry.notify_change();
    Json(json!({ "mcp_tool_bridge_enabled": next })).into_response()
}

pub(super) async fn handle_get_low_cache_hits<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    Json(state.telemetry.low_cache_hits()).into_response()
}

pub(super) async fn handle_get_low_cache_hit_detail<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    match state.telemetry.low_cache_hit_detail(task_id.trim()) {
        Some(detail) => Json(detail).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": {
                    "message": format!("low-cache diagnostic record `{}` not found", task_id.trim()),
                    "type": "not_found_error",
                }
            })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct ClearLowCachePayload {
    #[serde(default)]
    reset_totals: Option<bool>,
}

pub(super) async fn handle_clear_low_cache_hits<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }

    let query_opt = match parse_query_bool_param(&uri, "reset_totals") {
        Ok(opt) => opt,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": msg,
                        "type": "invalid_request_error",
                    }
                })),
            )
                .into_response();
        }
    };
    let body_opt = if query_opt.is_none() && !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<ClearLowCachePayload>(&body) {
            Ok(parsed) => parsed.reset_totals,
            Err(err) => {
                return GatewayError::from(RequestBodyError::from(err)).into_openai_response();
            }
        }
    } else {
        None
    };

    let summary = state
        .telemetry
        .clear_low_cache_hits(query_opt.or(body_opt).unwrap_or(false));
    Json(summary).into_response()
}

#[derive(Deserialize)]
struct CacheConfigUpdatePayload {
    #[serde(default)]
    max_low_cache_records: Option<usize>,
    #[serde(default)]
    low_cache_threshold_bps: Option<u16>,
    #[serde(default)]
    low_cache_threshold_pct: Option<u8>,
    #[serde(default)]
    capture_request_details: Option<bool>,
}

pub(super) async fn handle_set_cache_config<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }

    let parsed: CacheConfigUpdatePayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return GatewayError::from(RequestBodyError::from(err)).into_openai_response();
        }
    };

    let next_limit = match parsed.max_low_cache_records {
        Some(raw) => match LowCacheRecordLimit::try_new(raw) {
            Ok(valid) => Some(valid),
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "message": err.to_string(),
                            "type": "invalid_request_error",
                        }
                    })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    let next_threshold = if let Some(bps) = parsed.low_cache_threshold_bps {
        match CacheHitThresholdBps::try_new(bps) {
            Ok(valid) => Some(valid),
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "message": err.to_string(),
                            "type": "invalid_request_error",
                        }
                    })),
                )
                    .into_response();
            }
        }
    } else if let Some(pct) = parsed.low_cache_threshold_pct {
        match CacheHitThresholdBps::try_from_percent(pct) {
            Ok(valid) => Some(valid),
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "message": err.to_string(),
                            "type": "invalid_request_error",
                        }
                    })),
                )
                    .into_response();
            }
        }
    } else {
        None
    };

    let summary = state.telemetry.update_cache_config(
        next_limit,
        next_threshold,
        parsed.capture_request_details,
    );
    Json(summary).into_response()
}

fn private_dashboard_denial(req: &Request, api_key: Option<&str>) -> Option<Response> {
    let headers = req.headers();
    let uri = req.uri();
    if let Err(err) = check_auth_with_query(headers, uri, api_key) {
        return Some(err.into_openai_response());
    }
    // The separate HTTPS listener already verified the configured external
    // authority, origin and device before forwarding. Only uncredentialed
    // direct requests are limited to a loopback or IP-literal host.
    let authenticated = api_key.is_some()
        || req
            .extensions()
            .get::<liftgate_web_access::VerifiedAccess>()
            .is_some();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| uri.authority().map(|a| a.as_str()))
        .unwrap_or_default();
    if !(authenticated || rebinding_safe_host(host))
        || !dashboard_origin_ok(headers, authenticated)
        || !dashboard_client_ok(headers, host, authenticated)
    {
        return Some(forbidden_origin_response());
    }
    None
}

/// Return only the built-in account's ACP models. The public model menu also
/// includes overrides and a synthetic default, neither of which proves login.
/// An instance that is turned off is not started for this.
pub(super) async fn handle_agy_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let Some(profile) = state
        .telemetry
        .provider_registry()
        .profile(&liftgate_types::provider::ProviderId::agy())
        .filter(|p| p.enabled && p.driver == ProviderDriverKind::AgyAcp)
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(backend) = state.resolve_agy_backend(&profile).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let models = match read_agy_catalog(&state, &backend).await {
        Ok(models) => models,
        Err(liftgate_route_graph::ErrorClass::AuthFailed) => Vec::new(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(models)).into_response()
}

pub(super) async fn handle_get_launchers<B: AcpBackend>(
    State(state): State<AppState<B>>,
    inventory: Option<axum::Extension<InspectLaunchers>>,
    local: Option<axum::Extension<LocalDashboard>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let Some(axum::Extension(inspect)) = inventory else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let local_titles = local.is_some_and(|axum::Extension(LocalDashboard(local))| local)
        && launcher_titles_allowed(req.headers());
    match tokio::task::spawn_blocking(move || inspect(local_titles)).await {
        Ok(Some(rows)) => Json(rows).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

// Titles can contain personal conversation content. A separate loopback origin can inspect
// launcher metadata, while only the gateway's own page and local non-browser clients see titles.
fn launcher_titles_allowed(headers: &HeaderMap) -> bool {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    is_loopback_host(&authority_host(host))
        && headers.get(header::ORIGIN).is_none_or(|origin| {
            origin
                .to_str()
                .ok()
                .and_then(|value| value.strip_prefix("http://"))
                .is_some_and(|authority| authority.eq_ignore_ascii_case(host))
        })
        && headers
            .get("sec-fetch-site")
            .is_none_or(|site| site == "same-origin" || site == "none")
}

/// `GET /api/telemetry/quota[?provider=<id>][&refresh=1]`: plan quota of every enabled
/// stateful provider, read through its official CLI. Per-provider failures are reported inside
/// the body, so the endpoint answers `200` whenever the request itself is valid.
pub(super) async fn handle_get_quota<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let only = match provider_filter(req.uri()) {
        Ok(only) => only,
        Err(response) => return response,
    };
    let force = query_param(req.uri(), "refresh")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let cache_only = query_param(req.uri(), "cache_only")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mode = match (cache_only, force) {
        (true, _) => crate::quota::QuotaRead::CacheOnly,
        (false, true) => crate::quota::QuotaRead::Force,
        (false, false) => crate::quota::QuotaRead::Normal,
    };
    let ctx = crate::quota::QuotaContext::for_gateway(&state);
    let registry = state.telemetry.provider_registry();
    let report =
        crate::quota::read_with_backends(Arc::clone(&registry), ctx, only, mode, Some(&state))
            .await;
    crate::quota::record_quota_samples(
        &state.telemetry,
        &registry,
        crate::quota::current_answers(&report),
    );
    Json(report).into_response()
}

/// The instance `?provider=` asks for, `None` without the parameter. A value that names no
/// provider is refused, never read as "every provider".
#[expect(
    clippy::result_large_err,
    reason = "the error is the refusal the handler returns as it is"
)]
fn provider_filter(uri: &Uri) -> Result<Option<liftgate_types::provider::ProviderId>, Response> {
    raw_query_param(uri, "provider")
        .map(|raw| {
            liftgate_types::provider::ProviderId::try_new(raw)
                .map_err(|_| invalid_provider_id_response())
        })
        .transpose()
}

/// Longest lookback `GET /api/telemetry/quota/estimates` accepts, in hours: what samples keep.
const MAX_ESTIMATE_LOOKBACK_HOURS: u64 = liftgate_quota_ledger::RETENTION_MS / 3_600_000;

/// `GET /api/telemetry/quota/estimates`: what each quota window of every configured instance
/// (or only `?provider=`) is worth in USD, from the gateway's own samples. Never starts a read.
pub(super) async fn handle_get_quota_estimates<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let only = match provider_filter(req.uri()) {
        Ok(only) => only,
        Err(response) => return response,
    };
    let lookback_hours = match query_param(req.uri(), "lookback_hours") {
        None => None,
        Some(raw) => match raw.parse::<u64>() {
            Ok(hours) if (1..=MAX_ESTIMATE_LOOKBACK_HOURS).contains(&hours) => Some(hours),
            _ => {
                return telemetry_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!(
                        "`lookback_hours` must be a whole number from 1 to {MAX_ESTIMATE_LOOKBACK_HOURS}"
                    ),
                );
            }
        },
    };
    let registry = state.telemetry.provider_registry();
    let instances: Vec<String> = registry
        .config_snapshot()
        .providers
        .iter()
        .filter(|p| only.as_ref().is_none_or(|id| *id == p.id))
        .map(|p| p.id.as_str().to_owned())
        .collect();
    Json(state.telemetry.quota_estimates(
        &instances,
        unix_timestamp_ms(),
        lookback_hours.map(|hours| hours * 3_600_000),
    ))
    .into_response()
}

/// The trimmed value of `key` in the query string, empty included.
fn raw_query_param<'a>(uri: &'a Uri, key: &str) -> Option<&'a str> {
    uri.query()?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key).then_some(v.trim())
    })
}

/// Header the dashboard sends with quota reads, and that direct clients of a keyless gateway
/// on a non-loopback address must send too (any value).
const DASHBOARD_CLIENT_HEADER: &str = "x-liftgate-client";

/// Over plain HTTP to a non-loopback address, a browser sends neither `Origin` nor
/// `Sec-Fetch-Site` on a cross-site no-CORS `GET` (`<img src>`), so any page could start the
/// CLIs of a keyless gateway there; and a page on another port of the same address is
/// `same-site`. Without `Origin`, such a request must be `same-origin` (or user-initiated,
/// `none`) or carry [`DASHBOARD_CLIENT_HEADER`], which a no-CORS request cannot send: a page can
/// only add it after a CORS preflight, and then its `Origin` shows. Loopback hosts are exempt:
/// browsers always send `Sec-Fetch-Site` to them, and loopback pages may use the gateway.
fn dashboard_client_ok(headers: &HeaderMap, host: &str, api_key_configured: bool) -> bool {
    let site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    api_key_configured
        || headers.contains_key(header::ORIGIN)
        || site.eq_ignore_ascii_case("same-origin")
        || site.eq_ignore_ascii_case("none")
        || is_loopback_host(&authority_host(host))
        || headers
            .get(DASHBOARD_CLIENT_HEADER)
            .is_some_and(|v| !v.is_empty())
}

pub(super) fn telemetry_error(status: StatusCode, kind: &'static str, message: String) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "message": message,
                "type": kind,
            }
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct RunJobPayload {
    id: String,
}

/// `POST /api/telemetry/scheduler/run` `{"id"}`: queues one run of a job now, ahead of its next
/// deadline, which stays. Answers what happened: `queued`, `pending` (already queued or
/// running), `paused` or `unknown` (`404`).
pub(super) async fn handle_scheduler_run<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let payload: RunJobPayload = match read_authenticated_json_body(&state, req).await {
        Ok(payload) => payload,
        Err(err) => return err.into_openai_response(),
    };
    let registry = state.telemetry.provider_registry();
    let Some(service) = registry.scheduler.get() else {
        let message = "the scheduler has not started".to_owned();
        return telemetry_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "scheduler_unavailable",
            message,
        );
    };
    let run = service.run_now(&payload.id);
    let status = if run == crate::scheduler::RunNow::Unknown {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::OK
    };
    (status, Json(json!({ "run": run }))).into_response()
}

/// `POST /api/telemetry/auto-update` `{"targets"?, "interval_mins"?, "reset"?}`: saves a change to
/// the fleet's idle auto-update settings, as `lg auto-update` does, and answers with the
/// summary that follows (`{"auto_update"}`).
pub(super) async fn handle_auto_update<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let change: crate::scheduler::FleetChange =
        match read_authenticated_json_body(&state, req).await {
            Ok(change) => change,
            Err(err) => return err.into_openai_response(),
        };
    let registry = state.telemetry.provider_registry();
    let Some(updater) = registry
        .scheduler
        .get()
        .and_then(|service| service.updater())
    else {
        let message = "this gateway runs no auto-update".to_owned();
        return telemetry_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "auto_update_unavailable",
            message,
        );
    };
    let saved = tokio::task::spawn_blocking(move || {
        updater.configure(&change)?;
        // Publishes the new summary now rather than at the next reconcile.
        let _ = updater.refresh_period();
        Ok::<(), String>(())
    })
    .await;
    match saved {
        Ok(Ok(())) => {
            state.telemetry.notify_change();
            Json(json!({ "auto_update": state.telemetry.auto_update_summary() })).into_response()
        }
        Ok(Err(message)) => telemetry_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "auto_update_save_failed",
            message,
        ),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub(super) async fn handle_scheduler<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if let Some(response) = private_dashboard_denial(&req, state.config.api_key.as_deref()) {
        return response;
    }
    let registry = state.telemetry.provider_registry();
    let edit = if req.method() == axum::http::Method::POST {
        match read_authenticated_json_body::<liftgate_scheduler::Edit, B>(&state, req).await {
            Ok(edit) => Some(edit),
            Err(err) => return err.into_openai_response(),
        }
    } else {
        None
    };
    tokio::task::spawn_blocking(move || {
        let Some(service) = registry.scheduler.get() else {
            let message = "the scheduler has not started".to_owned();
            return telemetry_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "scheduler_unavailable",
                message,
            );
        };
        if let Some(edit) = edit
            && let Err(err) = service.edit(edit)
        {
            use crate::scheduler::EditError;
            let (status, kind) = match &err {
                EditError::Disabled => (StatusCode::CONFLICT, "scheduler_disabled"),
                EditError::Rejected | EditError::Essential => {
                    (StatusCode::BAD_REQUEST, "invalid_scheduler_edit")
                }
                EditError::Persist(cause) => {
                    tracing::error!(error = ?cause, "cannot save scheduler.json");
                    (StatusCode::INTERNAL_SERVER_ERROR, "scheduler_save_failed")
                }
            };
            return telemetry_error(status, kind, err.to_string());
        }
        Json(service.snapshot()).into_response()
    })
    .await
    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
