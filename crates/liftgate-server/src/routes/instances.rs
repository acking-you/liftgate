//! Dashboard actions scoped to a driver, interactive Web UI sign-in sessions, login metrics,
//! and Pi upstream auth management.
use super::*;
use crate::provider_runtime::login::{
    self, LoginMethodKind, LoginSessionId, LoginState, LoginStatus,
};
use liftgate_login_runner::{ActiveLoginController, LoginInputError, LoginUserSubmission};
use liftgate_pi_setup::PiCli;
use liftgate_types::provider::{ApiKeySource, ProviderId};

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

/// A dashboard sign-in the installation starts. Never logged: it may carry a key.
pub struct LoginLaunch {
    /// Save a local client login only. No provider is published.
    pub local_account: Option<liftgate_local_accounts::Login>,
    pub provider_id: ProviderId,
    /// The driver of a new instance, created only once its sign-in succeeds.
    pub new_driver: Option<ProviderDriverKind>,
    pub session: LoginSessionId,
    /// How the page asked to sign in (`cli_oauth`, `cli_device_code`, `api_key`, `env_var`).
    pub method: Option<LoginMethodKind>,
    /// Pi: the provider it signs in to; Grok: the account (`grok` or `cursor`).
    pub upstream_provider: Option<String>,
    /// The key the page sent, held in memory only (never in the session's file).
    pub api_key: Option<String>,
    /// The variable a key is read from (`env_var`).
    pub env_var: Option<String>,
}

type LoginLauncher = dyn Fn(LoginLaunch, &ActiveLoginController) -> bool + Send + Sync;

/// Where the installation starts the dashboard's sign-ins, and the running ones the page's
/// answers and cancels reach.
#[derive(Clone)]
pub struct DashboardLogin {
    launch: Arc<LoginLauncher>,
    controller: ActiveLoginController,
    /// When the last sign-in started: one may start every few seconds, or once one ends.
    gate: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}

impl DashboardLogin {
    /// Installs `launch`, which starts a sign-in (registering it with the controller it is given
    /// when it runs in this process) and says whether it started.
    pub fn install(
        router: Router,
        launch: impl Fn(LoginLaunch, &ActiveLoginController) -> bool + Send + Sync + 'static,
    ) -> Router {
        let gate: Arc<std::sync::Mutex<Option<std::time::Instant>>> = Arc::default();
        let gate_for_end = Arc::clone(&gate);
        let controller = ActiveLoginController::new().with_on_session_end(move || {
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

pub(super) fn local_login_origin(headers: &HeaderMap) -> bool {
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
    #[serde(default)]
    local_account: Option<liftgate_local_accounts::Login>,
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

pub(super) fn verified_dashboard(req: &Request) -> bool {
    req.extensions()
        .get::<liftgate_web_access::VerifiedAccess>()
        .is_some_and(liftgate_web_access::VerifiedAccess::is_browser)
        && req
            .headers()
            .get("x-liftgate-client")
            .is_some_and(|value| value == "dashboard")
}

fn run_the_command_on_the_host() -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"error":{"message":"Run the instance login command on the gateway host."}})),
    )
        .into_response()
}

/// Starts a sign-in the page follows (`202` with its session): the gateway runs the CLI's own
/// sign-in headless and relays its prompts and links, or stores a key. A new instance (`driver`)
/// is created only once its sign-in succeeds; every run then tests the instance and disables it
/// when the test fails.
pub(super) async fn handle_native_login<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    login: Option<axum::Extension<DashboardLogin>>,
    req: Request,
) -> Response {
    let verified = verified_dashboard(&req);
    if !verified && !local_login_origin(req.headers()) {
        return forbidden_origin_response();
    }
    let loopback = local.is_some_and(|axum::Extension(LocalDashboard(local))| local);
    let local_origin = loopback && local_login_origin(req.headers());
    let payload: Login = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let requested = match optional_id(payload.provider_id.as_deref()) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let registry = state.telemetry.provider_registry();
    let target = if let Some(account) = &payload.local_account {
        if !local_origin {
            return forbidden_origin_response();
        }
        if requested.is_some()
            || payload.driver != Some(account.client.driver())
            || payload.api_key.is_some()
            || payload.env_var.is_some()
            || !matches!(
                payload.method,
                None | Some(LoginMethodKind::CliOauth | LoginMethodKind::CliDeviceCode)
            )
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        if let Err(error) = account.client.check() {
            return super::accounts::account_error(error);
        }
        (account.session_profile(), true)
    } else {
        let registry = Arc::clone(&registry);
        let driver = payload.driver;
        match tokio::task::spawn_blocking(move || {
            login_target(&registry, requested, driver).map_err(Box::new)
        })
        .await
        {
            Ok(Ok(target)) => target,
            Ok(Err(response)) => return *response,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    };
    let (profile, new_instance) = target;

    let clean_upstream = payload
        .upstream_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    // Pi and Oh My Pi take the provider as an argument of their sign-in command.
    if matches!(
        profile.driver,
        ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc
    ) && let Some(up) = &clean_upstream
        && !liftgate_pi_catalog::is_valid_pi_provider_slug(up)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_upstream_provider",
            "invalid upstream provider identifier".to_owned(),
            None,
        );
    }

    let Some(axum::Extension(login)) = login.filter(|_| loopback || verified) else {
        return run_the_command_on_the_host();
    };
    let Some(root) = registry.state_root() else {
        return run_the_command_on_the_host();
    };

    // A key or a variable for a driver that takes one; otherwise the CLI's own sign-in, which
    // runs only the installation's own CLI in the instance's managed state.
    let allowed = match payload.method {
        Some(LoginMethodKind::ApiKey | LoginMethodKind::EnvVar)
            if !matches!(
                profile.driver,
                ProviderDriverKind::PiRpc | ProviderDriverKind::OmpRpc
            ) =>
        {
            liftgate_provider_instances::supports_web_login(&profile, Some(&root))
        }
        _ => {
            // The CLI's own sign-in takes the place of a key the instance has.
            let mut signs_in = profile.clone();
            if liftgate_provider_instances::own_sign_in(profile.driver) == ApiKeySource::None {
                signs_in.auth = ApiKeySource::None;
            }
            liftgate_provider_instances::supports_native_login(&signs_in, Some(&root))
        }
    };
    if !allowed {
        return run_the_command_on_the_host();
    }
    let env_var = payload
        .env_var
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    if payload
        .api_key
        .as_ref()
        .is_some_and(|key| key.len() > login::MAX_LOGIN_ANSWER_BYTES)
    {
        return answer_too_large();
    }
    // Named every time, as `lg provider login --env VAR` names it: a vendor's variable taken by
    // default would send its key wherever the instance points.
    if payload.method == Some(LoginMethodKind::EnvVar) && env_var.is_none() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "missing_env_var",
            "name the environment variable the key is read from".to_owned(),
            None,
        );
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
            Some(liftgate_pi_catalog::DEFAULT_PI_AUTH_PROVIDER.to_owned())
        }
        (ProviderDriverKind::OmpRpc, None) => {
            Some(liftgate_omp_catalog::DEFAULT_OMP_AUTH_PROVIDER.to_owned())
        }
        (_, other) => other,
    };
    let session = LoginSessionId::new();
    let status = LoginStatus::waiting(&profile.id, profile.driver, new_instance)
        .with_context(payload.method, effective_upstream.clone());
    let launch = LoginLaunch {
        local_account: payload.local_account,
        provider_id: profile.id.clone(),
        new_driver: new_instance.then_some(profile.driver),
        session: session.clone(),
        method: payload.method,
        upstream_provider: effective_upstream,
        api_key: payload
            .api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty()),
        env_var,
    };
    let (sid, saved) = (session.clone(), status);
    let opened = tokio::task::spawn_blocking(move || {
        login::sweep(&root);
        if login::save(&root, &sid, &saved).is_err() {
            return false;
        }
        let opened = (login.launch)(launch, &login.controller);
        if !opened {
            let message = "the sign-in could not start on the gateway host";
            let mut failed = saved.at(LoginState::Failed, Some(message.to_owned()));
            failed.metrics.set_failure(
                login::LoginFailureStage::Spawn,
                login::LoginFailureKind::SpawnFailed,
                message,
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
    if payload.value.len() > login::MAX_LOGIN_ANSWER_BYTES {
        return answer_too_large();
    }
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
    if let Some(axum::Extension(login_ext)) = &login {
        login_ext.controller.signal_cancel(&id);
    }
    // Marked for a sign-in another process runs (a terminal's), unless it is past cancelling.
    let marked = {
        let (root, id) = (root.clone(), id.clone());
        tokio::task::spawn_blocking(move || {
            let status = login::status(&root, &id)?;
            let stoppable = !(status.state.is_final() || status.state == LoginState::Testing);
            Some(stoppable && login::cancel(&root, &id).is_ok())
        })
        .await
    };
    let marked = match marked {
        Ok(Some(marked)) => marked,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let controller = login.as_ref().map(|axum::Extension(l)| &l.controller);
    if marked && let Some(record) = wait_for_owner(&root, &id, controller).await {
        // No sign-in concluded: its process is gone (the gateway restarted, its terminal
        // closed). The directory it made goes too, while it still carries its claim: never one a
        // retry of the same ID made since.
        if let Some(claim) = record.instance_dir_claim
            && let Ok(provider) = ProviderId::try_new(&record.provider_id)
            && registry.saved_on_disk(&provider) == Some(false)
        {
            let dir = liftgate_provider_instances::provider_instance_dir(&root, &provider);
            let _ = tokio::task::spawn_blocking(move || {
                liftgate_provider_instances::remove_claimed_instance_dir(&dir, &claim)
            })
            .await;
        }
    }
    // The start gate stays: a sign-in that ends frees it itself.
    match tokio::task::spawn_blocking(move || login::status(&root, &id)).await {
        Ok(Some(status)) => Json(status).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// How long a cancelled sign-in's owner gets to stop and clean up after itself.
const OWNER_STOP: Duration = Duration::from_secs(5);

/// Waits for the sign-in that owns session `id` to stop: one running in this gateway until it has
/// left `controller` (it cleaned up and freed the start gate), one in a terminal until it recorded
/// that it stopped (after cleaning up). The record as it stands when a sign-in not running here
/// did not stop in time (its process is gone), else `None`.
async fn wait_for_owner(
    root: &std::path::Path,
    id: &LoginSessionId,
    controller: Option<&ActiveLoginController>,
) -> Option<LoginStatus> {
    let deadline = tokio::time::Instant::now() + OWNER_STOP;
    loop {
        let (r, i) = (root.to_path_buf(), id.clone());
        let record = tokio::task::spawn_blocking(move || login::load(&r, &i))
            .await
            .ok()
            .flatten()?;
        let running_here = controller.is_some_and(|c| c.is_active(id));
        if !running_here && record.state.is_final() {
            return None;
        }
        if tokio::time::Instant::now() >= deadline {
            // One still running here cleans up after itself whenever it stops.
            return (!running_here).then_some(record);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `413` for an answer or key longer than a sign-in takes.
fn answer_too_large() -> Response {
    error_response(
        StatusCode::PAYLOAD_TOO_LARGE,
        "invalid_request_error",
        "answer_too_large",
        format!(
            "an answer or key is at most {} KiB",
            login::MAX_LOGIN_ANSWER_BYTES / 1024
        ),
        None,
    )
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

/// The providers Pi signs in to (`pi auth login <provider>`), whether this host can run `pi`
/// (and what to install when it cannot), and, for `?provider_id=` naming a Pi instance, the
/// providers it is signed in to.
pub(super) async fn handle_pi_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    cli_catalog(&state, &headers, &uri, PiCli::Pi).await
}

/// [`handle_pi_catalog`], for Oh My Pi (`omp login <provider>`).
pub(super) async fn handle_omp_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    cli_catalog(&state, &headers, &uri, PiCli::Omp).await
}

async fn cli_catalog<B: AcpBackend>(
    state: &AppState<B>,
    headers: &HeaderMap,
    uri: &Uri,
    cli: PiCli,
) -> Response {
    if !dashboard_origin_ok(headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(headers, uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let (driver, providers) = match cli {
        PiCli::Pi => (
            ProviderDriverKind::PiRpc,
            liftgate_pi_catalog::PI_AUTH_PROVIDERS,
        ),
        PiCli::Omp => (
            ProviderDriverKind::OmpRpc,
            liftgate_omp_catalog::OMP_AUTH_PROVIDERS,
        ),
    };
    let registry = state.telemetry.provider_registry();
    let instance = query_param(uri, "provider_id")
        .and_then(|raw| ProviderId::try_new(raw).ok())
        .and_then(|id| registry.profile(&id))
        .filter(|p| p.driver == driver);
    let command = instance.as_ref().and_then(|p| p.command.clone());
    // Off the async workers: it may ask `pi` and `node` for their versions.
    let found = tokio::task::spawn_blocking(move || {
        liftgate_pi_setup::require_cli(cli, command.as_deref())
    })
    .await
    .ok();
    let installed = matches!(found, Some(Ok(_)));
    let signed_in = match (&instance, cli) {
        (Some(profile), PiCli::Pi) if installed => {
            registry.pi_signed_in_providers(&profile.id).await
        }
        (Some(profile), PiCli::Omp) if installed => {
            registry.omp_signed_in_providers(&profile.id).await
        }
        _ => Ok(Vec::new()),
    };
    let setup = found
        .and_then(Result::err)
        .map(|setup| pi_setup_json(&setup));
    let mut body = json!({
        "installed": installed,
        "setup": setup,
        "providers": providers,
        "connected_providers": signed_in.unwrap_or_default(),
    });
    if cli == PiCli::Pi {
        body["pi_installed"] = installed.into();
    }
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}

/// What this host lacks to run Pi or Oh My Pi, and the commands that install it.
pub(super) fn pi_setup_json(setup: &liftgate_pi_setup::PiSetup) -> Value {
    let (pi_install, pi_install_alt) = setup.pi_install_commands();
    let (omp_install, omp_install_alt) = setup.omp_install_commands();
    json!({
        "pi_version": setup.pi_version.map(|v| v.to_string()),
        "min_pi_version": liftgate_pi_setup::PI_MIN_VERSION.to_string(),
        "node_version": setup.node_version.map(|v| v.to_string()),
        "min_node_version": liftgate_pi_setup::PI_MIN_NODE_VERSION.to_string(),
        "node_runs_pi": setup.node_runs_pi(),
        "omp_installed": setup.omp.is_some(),
        "node_upgrade_command": setup.node_upgrade_command,
        "pi_install_command": pi_install,
        "pi_install_command_alt": pi_install_alt,
        "omp_install_command": omp_install,
        "omp_install_command_alt": omp_install_alt,
    })
}

/// Signs a Pi instance out of one provider (`pi auth logout <provider>` in its own agent
/// directory), and answers with the providers it is still signed in to.
pub(super) async fn handle_pi_logout<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    cli_logout(&state, req, PiCli::Pi).await
}

/// [`handle_pi_logout`], for an Oh My Pi instance (every account of the provider, through
/// `omp --mode rpc`).
pub(super) async fn handle_omp_logout<B: AcpBackend>(
    State(state): State<AppState<B>>,
    req: Request,
) -> Response {
    cli_logout(&state, req, PiCli::Omp).await
}

async fn cli_logout<B: AcpBackend>(state: &AppState<B>, req: Request, cli: PiCli) -> Response {
    if !dashboard_origin_ok(req.headers(), state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    let payload: PiLogoutPayload = match read_authenticated_json_body(state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    let Ok(pid) = ProviderId::try_new(&payload.provider_id) else {
        return invalid_provider_id_response();
    };
    let registry = state.telemetry.provider_registry();
    let upstream = payload.upstream_provider.trim();
    let signed_out = match cli {
        PiCli::Pi => registry.logout_pi_provider(&pid, upstream).await,
        PiCli::Omp => registry.logout_omp_provider(&pid, upstream).await,
    };
    match signed_out {
        Ok(remaining) => {
            state.telemetry.notify_change();
            Json(json!({
                "ok": true,
                "provider_id": pid.as_str(),
                "connected_providers": remaining,
            }))
            .into_response()
        }
        Err(err) => {
            use crate::provider_runtime::ProviderProbeError as E;
            let status = match &err {
                E::NotPi { .. }
                | E::InvalidPiProvider { .. }
                | E::NotOmp { .. }
                | E::InvalidOmpProvider { .. } => StatusCode::BAD_REQUEST,
                E::OmpNoStoredSignIn { .. }
                | E::Registry(
                    liftgate_provider_registry::ProviderRegistryError::UnknownProvider { .. },
                ) => StatusCode::NOT_FOUND,
                _ => StatusCode::BAD_GATEWAY,
            };
            error_response(
                status,
                "api_error",
                err.kind(),
                liftgate_types::error::format_error_chain(&err),
                None,
            )
        }
    }
}
