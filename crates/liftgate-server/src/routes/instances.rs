//! Dashboard actions scoped to a driver, interactive Web UI sign-in sessions, login metrics,
//! and Pi upstream auth management.
use super::*;
use crate::provider_runtime::login::{
    self, LoginMethodKind, LoginSessionId, LoginState, LoginStatus,
};
use liftgate_login_runner::{ActiveLoginController, LoginInputError, LoginUserSubmission};
use liftgate_types::provider::ProviderId;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddDriverInstance {
    driver: ProviderDriverKind,
    /// The new instance's ID; a free one is chosen when absent.
    #[serde(default)]
    provider_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForkProvider {
    /// The fork's ID; `<source>-fork` (or the next free number) when absent.
    #[serde(default)]
    new_id: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
}

/// An optional ID from a request body: `Ok(None)` when blank, `Err` with the response when invalid.
#[expect(
    clippy::result_large_err,
    reason = "the error is the finished HTTP response, returned unchanged"
)]
fn optional_id(raw: Option<&str>) -> Result<Option<ProviderId>, Response> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => ProviderId::try_new(raw)
            .map(Some)
            .map_err(|_| invalid_provider_id_response()),
        None => Ok(None),
    }
}

/// `201` with the new instance's ID, or `409` when the requested ID (or, without one, every free
/// ID) is taken.
fn created_response<B: AcpBackend>(
    state: &AppState<B>,
    created: Result<Option<ProviderId>, Response>,
    requested: Option<&ProviderId>,
) -> Response {
    match created {
        Ok(Some(id)) => {
            state.telemetry.notify_change();
            (StatusCode::CREATED, Json(json!({"provider_id": id}))).into_response()
        }
        Ok(None) => requested.map_or_else(
            || StatusCode::CONFLICT.into_response(),
            provider_exists_response,
        ),
        Err(response) => response,
    }
}

pub(super) async fn handle_add_driver_instance<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: AddDriverInstance = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let id = match optional_id(payload.provider_id.as_deref()) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (driver, requested) = (payload.driver, id.clone());
    let registry = state.telemetry.provider_registry();
    let created =
        write_off_workers(registry, move |r| r.add_driver_instance(driver, requested)).await;
    created_response(&state, created, id.as_ref())
}

/// Copies an instance under a new ID that signs in to the same account.
pub(super) async fn handle_fork_provider<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(provider_id): Path<String>,
    req: Request,
) -> Response {
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: ForkProvider = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let Ok(source) = ProviderId::try_new(&provider_id) else {
        return invalid_provider_id_response();
    };
    let id = match optional_id(payload.new_id.as_deref()) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let requested = id.clone();
    let registry = state.telemetry.provider_registry();
    let forked = write_off_workers(Arc::clone(&registry), move |r| {
        r.fork_provider(&source, requested, payload.display_name.as_deref())
    })
    .await;
    if let Ok(Some(new)) = &forked {
        let new = new.clone();
        tokio::spawn(async move { registry.refresh_http_catalogs(Some(&new)).await });
    }
    created_response(&state, forked, id.as_ref())
}

/// Headless Web UI sign-in launch specification handed to the installation's login coordinator.
pub struct LoginLaunch {
    pub provider_id: ProviderId,
    /// The driver of a new instance, created only once its sign-in succeeds.
    pub new_driver: Option<ProviderDriverKind>,
    pub session: LoginSessionId,
    /// Explicit sign-in method (`cli_oauth`, `cli_device_code`, `api_key`, `env_var`).
    pub method: Option<LoginMethodKind>,
    /// Upstream auth provider slug (`pi_rpc`: `google-ai-ultra`, etc.; `grok_acp`: `grok` or `cursor`).
    pub upstream_provider: Option<String>,
    /// Optional write-only API key supplied upfront in the initial request (never written to session JSON).
    pub api_key: Option<String>,
    /// Optional environment variable name when `method == Some(LoginMethodKind::EnvVar)`.
    pub env_var: Option<String>,
}

type LoginLauncher = dyn Fn(LoginLaunch) -> bool + Send + Sync;

/// Installation-owned headless login coordinator.
#[derive(Clone)]
pub struct DashboardLogin {
    launch: Arc<LoginLauncher>,
    controller: ActiveLoginController,
    gate: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}
impl DashboardLogin {
    /// Installs a launcher with a fresh in-memory [`ActiveLoginController`].
    pub fn install(
        router: Router,
        launch: impl Fn(LoginLaunch) -> bool + Send + Sync + 'static,
    ) -> Router {
        Self::install_with_controller(router, ActiveLoginController::new(), launch)
    }

    /// Installs a launcher wired to `controller` for interactive Web UI prompt answers & fast cancellation.
    pub fn install_with_controller(
        router: Router,
        controller: ActiveLoginController,
        launch: impl Fn(LoginLaunch) -> bool + Send + Sync + 'static,
    ) -> Router {
        let gate: Arc<std::sync::Mutex<Option<std::time::Instant>>> = Arc::default();
        let gate_for_end = Arc::clone(&gate);
        let controller = controller.with_on_session_end(move || {
            if let Ok(mut last) = gate_for_end.lock() {
                *last = None;
            }
        });
        router.layer(axum::Extension(Self {
            launch: Arc::new(launch),
            controller,
            gate,
        }))
    }
}

fn local_login_origin(headers: &HeaderMap) -> bool {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let Some(host) = get("host") else {
        return false;
    };
    host.parse::<axum::http::uri::Authority>().is_ok()
        && is_loopback_host(&authority_host(host))
        && get("x-liftgate-client") == Some("dashboard")
        && get("origin")
            .and_then(|s| s.strip_prefix("http://"))
            .is_some_and(|a| a.eq_ignore_ascii_case(host))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    /// The instance to sign in; with `driver`, a new one (a free ID when absent).
    #[serde(default)]
    provider_id: Option<String>,
    /// Signs in a new instance of this driver, created only once its sign-in succeeds.
    #[serde(default)]
    driver: Option<ProviderDriverKind>,
    #[serde(default)]
    method: Option<LoginMethodKind>,
    #[serde(default)]
    upstream_provider: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    env_var: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginInputPayload {
    #[serde(default)]
    prompt_seq: Option<u32>,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PiLogoutPayload {
    provider_id: String,
    upstream_provider: String,
}

/// The instance a sign-in is for and whether it is new, or the response that refuses it.
#[expect(
    clippy::result_large_err,
    reason = "the error is the finished HTTP response, returned unchanged"
)]
fn login_target(
    registry: &crate::provider_runtime::ProviderRuntimeRegistry,
    requested: Option<ProviderId>,
    driver: Option<ProviderDriverKind>,
) -> Result<(ProviderProfileConfig, bool), Response> {
    let existing = requested.as_ref().and_then(|id| registry.profile(id));
    match (existing, driver) {
        (Some(profile), Some(driver)) if driver != profile.driver => {
            Err(provider_exists_response(&profile.id))
        }
        (Some(profile), _) => Ok((profile, false)),
        // A free ID needs no second look.
        (None, Some(driver)) if requested.is_none() => registry
            .fresh_instance_id(driver)
            .map(|id| (liftgate_provider_instances::new_instance(id, driver), true))
            .map_err(|e| GatewayError::from(e).into_openai_response()),
        (None, Some(driver)) => {
            let id = requested.ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
            let profile = liftgate_provider_instances::new_instance(id, driver);
            match registry.can_create(&profile) {
                Ok(true) => Ok((profile, true)),
                Ok(false) => Err(provider_exists_response(&profile.id)),
                Err(e) => Err(GatewayError::from(e).into_openai_response()),
            }
        }
        (None, None) if requested.is_some() => Err(StatusCode::NOT_FOUND.into_response()),
        (None, None) => Err(StatusCode::BAD_REQUEST.into_response()),
    }
}

fn run_the_command_on_the_host() -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"error":{"message":"Run the instance login command on the gateway host."}})),
    )
        .into_response()
}

/// Starts a headless Web UI sign-in session (`202 Accepted`) without opening any host terminal.
/// A new instance (`driver`) is created only once its sign-in succeeds; every run then tests the
/// instance, records `LoginAttemptMetrics`, and disables the instance when the test fails.
pub(super) async fn handle_native_login<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    login: Option<axum::Extension<DashboardLogin>>,
    req: Request,
) -> Response {
    if !local_login_origin(req.headers()) {
        return forbidden_origin_response();
    }
    let loopback = local.is_some_and(|axum::Extension(LocalDashboard(local))| local);
    let payload: Login = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let requested = match optional_id(payload.provider_id.as_deref()) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let registry = state.telemetry.provider_registry();
    let target = {
        let registry = Arc::clone(&registry);
        let driver = payload.driver;
        tokio::task::spawn_blocking(move || {
            login_target(&registry, requested, driver).map_err(Box::new)
        })
    };
    let (profile, new_instance) = match target.await {
        Ok(Ok(target)) => target,
        Ok(Err(response)) => return *response,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    let clean_upstream = payload
        .upstream_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if profile.driver == ProviderDriverKind::PiRpc
        && let Some(ref up) = clean_upstream
        && !liftgate_pi_catalog::is_valid_pi_provider_slug(up)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_upstream_provider",
            "invalid Pi upstream provider identifier".to_owned(),
            None,
        );
    }

    let Some(axum::Extension(login)) = login.filter(|_| loopback) else {
        return run_the_command_on_the_host();
    };
    let Some(root) = registry.state_root() else {
        return run_the_command_on_the_host();
    };

    let uses_key_or_env = matches!(
        payload.method,
        Some(LoginMethodKind::ApiKey | LoginMethodKind::EnvVar)
    );
    let allowed = if uses_key_or_env && profile.driver != ProviderDriverKind::PiRpc {
        liftgate_provider_instances::supports_web_login(&profile, Some(&root))
    } else {
        liftgate_provider_instances::supports_native_login(&profile, Some(&root))
    };
    if !allowed {
        return run_the_command_on_the_host();
    }

    {
        let Ok(mut last) = login.gate.lock() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
        *last = Some(std::time::Instant::now());
    }

    let effective_upstream = match (profile.driver, clean_upstream) {
        (ProviderDriverKind::PiRpc, None) => {
            Some(liftgate_pi_catalog::GOOGLE_AI_ULTRA_PROVIDER_ID.to_owned())
        }
        (_, other) => other,
    };
    let session = LoginSessionId::new();
    let status = LoginStatus::waiting(&profile.id, profile.driver, new_instance)
        .with_context(payload.method, effective_upstream.clone());
    let launch = LoginLaunch {
        provider_id: profile.id.clone(),
        new_driver: new_instance.then_some(profile.driver),
        session: session.clone(),
        method: payload.method,
        upstream_provider: effective_upstream,
        api_key: payload
            .api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty()),
        env_var: payload
            .env_var
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty()),
    };
    let (sid, saved) = (session.clone(), status);
    let opened = tokio::task::spawn_blocking(move || {
        login::sweep(&root);
        if login::save(&root, &sid, &saved).is_err() {
            return false;
        }
        let opened = (login.launch)(launch);
        if !opened {
            let mut failed = saved.at(
                LoginState::Failed,
                Some("headless sign-in runner could not start on the gateway host".to_owned()),
            );
            failed.metrics.set_failure(
                login::LoginFailureStage::Spawn,
                login::LoginFailureKind::SpawnFailed,
                "headless sign-in runner returned false",
            );
            let _ = login::save(&root, &sid, &failed);
        }
        opened
    })
    .await;
    match opened {
        Ok(true) => (
            StatusCode::ACCEPTED,
            Json(json!({
                "opened": true,
                "session": session.as_str(),
                "provider_id": profile.id.as_str(),
                "new_instance": new_instance,
            })),
        )
            .into_response(),
        _ => run_the_command_on_the_host(),
    }
}

/// The dashboard's view of a sign-in session: where it stands, never a credential.
pub(super) async fn handle_login_status<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(session): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let (Some(id), Some(root)) = (
        LoginSessionId::parse(&session),
        state.telemetry.provider_registry().state_root(),
    ) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::task::spawn_blocking(move || login::status(&root, &id)).await {
        Ok(Some(status)) => (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(status),
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Delivers write-only interactive prompt input (authorization code, callback URL, option ID, or
/// secret) from the Web UI into a running headless sign-in session in memory.
pub(super) async fn handle_login_input<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(session): Path<String>,
    login: Option<axum::Extension<DashboardLogin>>,
    req: Request,
) -> Response {
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: LoginInputPayload = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let Some(id) = LoginSessionId::parse(&session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(axum::Extension(login)) = login else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match login.controller.submit_input(
        &id,
        LoginUserSubmission {
            prompt_seq: payload.prompt_seq,
            value: payload.value,
        },
    ) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(LoginInputError::SessionInactive) => StatusCode::CONFLICT.into_response(),
        Err(LoginInputError::QueueFull) => StatusCode::TOO_MANY_REQUESTS.into_response(),
    }
}

/// Cancels a sign-in session. Terminates any active headless PTY child immediately, prevents a new
/// instance from being created, removes its unclaimed login directory, and resets the launch gate.
pub(super) async fn handle_cancel_login<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(session): Path<String>,
    login: Option<axum::Extension<DashboardLogin>>,
    req: Request,
) -> Response {
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth(req.headers(), state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let registry = state.telemetry.provider_registry();
    let (Some(id), Some(root)) = (LoginSessionId::parse(&session), registry.state_root()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(axum::Extension(ref login_ext)) = login {
        login_ext.controller.signal_cancel(&id);
        if let Ok(mut gate) = login_ext.gate.lock() {
            *gate = None;
        }
    }
    let cancelled = tokio::task::spawn_blocking(move || {
        let status = login::status(&root, &id)?;
        if status.state.is_final() || status.state == LoginState::Testing {
            return Some(status);
        }
        if login::cancel(&root, &id).is_err() {
            return Some(status);
        }
        let made_dir = status.new_instance
            && status.driver.uses_isolated_state_dir()
            && status.state != LoginState::Waiting;
        if made_dir
            && let Ok(provider) = ProviderId::try_new(&status.provider_id)
            && registry.saved_on_disk(&provider) == Some(false)
        {
            let dir = liftgate_provider_instances::provider_instance_dir(&root, &provider);
            let _ = std::fs::remove_dir_all(dir);
        }
        login::status(&root, &id)
    })
    .await;
    match cancelled {
        Ok(Some(status)) => Json(status).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Aggregated login metrics & recent attempt diagnostics (`GET /api/telemetry/providers/login-metrics`).
pub(super) async fn handle_login_metrics<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let Some(root) = state.telemetry.provider_registry().state_root() else {
        return (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(login::LoginMetricsReport::default()),
        )
            .into_response();
    };
    match tokio::task::spawn_blocking(move || login::metrics_report(&root)).await {
        Ok(report) => (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(report),
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Returns the full Pi upstream auth provider catalog (`google-ai-ultra`, `openai-codex`, `anthropic`,
/// `github-copilot`, Token Plans, Platform APIs, Cloud) plus `connected_providers` when `?provider_id=`
/// names an existing `pi_rpc` instance.
pub(super) async fn handle_pi_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(&headers, &uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let query_provider_id = uri.query().and_then(|q| {
        q.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (k == "provider_id" && !v.is_empty()).then_some(v)
        })
    });
    let mut connected_providers: Vec<String> = Vec::new();
    let mut pi_installed = crate::provider_runtime::resolve_pi_executable(None).is_some();
    if let Some(raw_id) = query_provider_id
        && let Ok(pid) = ProviderId::try_new(raw_id)
    {
        let registry = state.telemetry.provider_registry();
        if let Some(profile) = registry.profile(&pid)
            && profile.driver == ProviderDriverKind::PiRpc
        {
            pi_installed =
                crate::provider_runtime::resolve_pi_executable(profile.command.as_deref())
                    .is_some();
            if let Ok(found) = registry.inspect_pi_connected_providers(&pid).await {
                connected_providers = found;
            }
        }
    }
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "pi_installed": pi_installed,
            "providers": liftgate_pi_catalog::PI_AUTH_PROVIDERS,
            "connected_providers": connected_providers,
        })),
    )
        .into_response()
}

/// Disconnects one upstream Pi auth provider (`pi auth logout <upstream_provider>`) inside an
/// instance's `PI_CODING_AGENT_DIR` and refreshes its live model catalog.
pub(super) async fn handle_pi_logout<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: PiLogoutPayload = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let Ok(pid) = ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    let registry = state.telemetry.provider_registry();
    match registry
        .logout_pi_upstream_provider(&pid, payload.upstream_provider.trim())
        .await
    {
        Ok(remaining) => {
            state.telemetry.notify_change();
            Json(json!({
                "ok": true,
                "provider_id": pid.as_str(),
                "connected_providers": remaining,
            }))
            .into_response()
        }
        Err(err) => error_response(
            StatusCode::BAD_GATEWAY,
            "api_error",
            err.kind(),
            err.to_string(),
            None,
        ),
    }
}
