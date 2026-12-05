//! Dashboard actions scoped to a driver or a single managed native login.
use super::*;
use crate::provider_runtime::login::{self, LoginSessionId, LoginState, LoginStatus};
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

/// What the dashboard asks the installation's launcher to open in a terminal on the gateway
/// host: `lg provider login` for one instance, reporting each step to a sign-in session.
pub struct LoginLaunch {
    pub provider_id: ProviderId,
    /// The driver of a new instance, created only once its sign-in succeeds.
    pub new_driver: Option<ProviderDriverKind>,
    pub session: LoginSessionId,
}

type LoginLauncher = dyn Fn(LoginLaunch) -> bool + Send + Sync;

/// Installation-owned launcher. The HTTP request supplies only an instance identifier.
#[derive(Clone)]
pub struct DashboardLogin {
    launch: Arc<LoginLauncher>,
    gate: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}
impl DashboardLogin {
    /// Installs a launcher with a gateway-owned executable and working directory.
    pub fn install(
        router: Router,
        launch: impl Fn(LoginLaunch) -> bool + Send + Sync + 'static,
    ) -> Router {
        router.layer(axum::Extension(Self {
            launch: Arc::new(launch),
            gate: Arc::default(),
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

/// Opens `lg provider login` for an instance in a terminal on the gateway host and answers
/// `202` with the sign-in session to follow. A new instance (`driver`) is created by that run
/// only once its sign-in has succeeded; every run then tests the instance and disables it when
/// the test fails.
pub(super) async fn handle_native_login<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    login: Option<axum::Extension<DashboardLogin>>,
    req: Request,
) -> Response {
    if !local_login_origin(req.headers()) {
        return forbidden_origin_response();
    }
    // The page is the dashboard's own, but only a loopback listener opens a terminal.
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
    // Off the async workers: picking or checking an ID looks at the login directories on disk.
    let target = {
        let registry = Arc::clone(&registry);
        tokio::task::spawn_blocking(move || {
            login_target(&registry, requested, payload.driver).map_err(Box::new)
        })
    };
    let (profile, new_instance) = match target.await {
        Ok(Ok(target)) => target,
        Ok(Err(response)) => return *response,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let Some(axum::Extension(login)) = login.filter(|_| loopback) else {
        return run_the_command_on_the_host();
    };
    let Some(root) = registry.state_root() else {
        return run_the_command_on_the_host();
    };
    if !liftgate_provider_instances::supports_native_login(&profile, Some(&root)) {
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
    let session = LoginSessionId::new();
    let status = LoginStatus::waiting(&profile.id, profile.driver, new_instance);
    let launch = LoginLaunch {
        provider_id: profile.id.clone(),
        new_driver: new_instance.then_some(profile.driver),
        session: session.clone(),
    };
    let (sid, saved) = (session.clone(), status.clone());
    let opened = tokio::task::spawn_blocking(move || {
        login::sweep(&root);
        if login::save(&root, &sid, &saved).is_err() {
            return false;
        }
        let opened = (login.launch)(launch);
        if !opened {
            let failed = saved.at(
                LoginState::Failed,
                Some("no terminal could be opened on the gateway host".to_owned()),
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

/// Cancels a sign-in session. A new instance it was signing in is then never created, and the
/// login directory its sign-in made is removed.
pub(super) async fn handle_cancel_login<B: AcpBackend>(
    State(state): State<AppState<B>>,
    Path(session): Path<String>,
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
    let cancelled = tokio::task::spawn_blocking(move || {
        let status = login::status(&root, &id)?;
        // Done, or past the point where its instance exists: too late to cancel.
        if status.state.is_final() || status.state == LoginState::Testing {
            return Some(status);
        }
        if login::cancel(&root, &id).is_err() {
            return Some(status);
        }
        // Only a sign-in under way has made its new instance's directory: one still waiting has
        // made nothing, and a directory of that name is another sign-in's.
        let made_dir = status.new_instance
            && status.driver.uses_isolated_state_dir()
            && status.state != LoginState::Waiting;
        // Read from disk: the sign-in may have saved the instance a moment ago, before this
        // gateway reloaded, and then takes it out again itself once it sees the cancel.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_login_rejects_missing_intent_and_non_loopback_origins() {
        let mut headers = HeaderMap::new();
        for (host, origin, expected) in [
            ("example.com:8787", "http://example.com:8787", false),
            ("192.168.1.4:8787", "http://192.168.1.4:8787", false),
            ("127.0.0.1:8787", "https://127.0.0.1:8787", false),
            ("[::1]:8787", "http://[::1]:8787", true),
        ] {
            headers.insert("host", HeaderValue::from_static(host));
            headers.insert("origin", HeaderValue::from_static(origin));
            headers.remove("x-liftgate-client");
            assert!(!local_login_origin(&headers));
            headers.insert("x-liftgate-client", HeaderValue::from_static("dashboard"));
            assert_eq!(local_login_origin(&headers), expected);
            headers.remove("origin");
            assert!(!local_login_origin(&headers));
        }
    }
}
