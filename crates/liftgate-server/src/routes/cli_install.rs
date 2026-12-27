//! Installing the agent CLIs providers run: how this host can install each, and one install at a
//! time run by the gateway for its own loopback dashboard, through the proxy Liftgate uses.
use super::*;
use liftgate_cli_install::{
    CliTool, Host, InstallMethod, InstallProxy, InstallSlot, Located, StartError,
};
use liftgate_pi_setup::PiCli;
use liftgate_provider_registry::which_in_path;
use liftgate_types::provider::{ApiKeySource, ProviderId};

/// The gateway's one install.
static INSTALL: InstallSlot = InstallSlot::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartInstall {
    driver: ProviderDriverKind,
    method: InstallMethod,
    /// The instance it is for, whose proxy it then goes through.
    #[serde(default)]
    provider_id: Option<String>,
}

/// The CLI `driver` runs, when it is one Liftgate can install.
const fn cli_tool(driver: ProviderDriverKind) -> Option<CliTool> {
    match driver {
        ProviderDriverKind::CodexAppServer => Some(CliTool::Codex),
        ProviderDriverKind::GrokAcp => Some(CliTool::Grok),
        ProviderDriverKind::CodeBuddyAcp => Some(CliTool::CodeBuddy),
        ProviderDriverKind::PiRpc => Some(CliTool::Pi),
        ProviderDriverKind::OmpRpc => Some(CliTool::Omp),
        // Claude Code is user-installed. Liftgate manages `agy` itself.
        ProviderDriverKind::ClaudeCode
        | ProviderDriverKind::AgyAcp
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp => None,
    }
}

/// The secrets an installer must not see: the gateway's key (also as `AGY_GATEWAY_API_KEY`) and
/// shutdown token, the client variables Liftgate strips from its children, every driver's key
/// variables, and the variables instances are set to read their keys from.
fn key_envs<B: AcpBackend>(state: &AppState<B>) -> Vec<String> {
    let mut keys: Vec<String> = [
        "LIFTGATE_API_KEY",
        "LIFTGATE_PI_API_KEY",
        "LIFTGATE_DSH_API_KEY",
        "LIFTGATE_SHUTDOWN_TOKEN",
    ]
    .into_iter()
    .chain(crate::platform::CLIENT_ENV_VARS_TO_STRIP.iter().copied())
    .chain(ProviderDriverKind::ALL.iter().flat_map(|driver| {
        driver
            .credential_envs()
            .iter()
            .chain(driver.child_api_key_envs())
            .copied()
    }))
    .map(str::to_owned)
    .collect();
    keys.extend(
        state
            .telemetry
            .provider_registry()
            .profiles_with_effective_proxy()
            .into_iter()
            .filter_map(|(profile, _)| match profile.auth {
                ApiKeySource::Env { var } => Some(var),
                ApiKeySource::None | ApiKeySource::Stored => None,
            }),
    );
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// `path` as text the page can show (a path that is not UTF-8 too).
fn shown(path: &std::path::Path) -> String {
    path.display().to_string()
}

fn parse_driver(raw: Option<&str>) -> Option<ProviderDriverKind> {
    serde_json::from_value(Value::String(raw?.to_owned())).ok()
}

/// The proxy an install for `instance` (else a new one) goes through.
fn install_proxy<B: AcpBackend>(
    state: &AppState<B>,
    instance: Option<&ProviderProfileConfig>,
) -> InstallProxy {
    let registry = state.telemetry.provider_registry();
    let liftgate = match instance {
        Some(profile) => registry.effective_proxy_for(profile),
        None => registry.default_proxy(),
    };
    let force_direct = instance.is_some_and(|profile| profile.force_direct_proxy);
    InstallProxy::choose(liftgate.map(|url| url.as_str().to_owned()), force_direct)
}

fn instance_of<B: AcpBackend>(
    state: &AppState<B>,
    raw: Option<&str>,
    driver: ProviderDriverKind,
) -> Option<ProviderProfileConfig> {
    let id = ProviderId::try_new(raw?.trim()).ok()?;
    state
        .telemetry
        .provider_registry()
        .profile(&id)
        .filter(|profile| profile.driver == driver)
}

/// Whether this request comes to a loopback listener by a loopback address, where the gateway
/// installs for the dashboard.
pub(super) fn installs_here(
    local: Option<&axum::Extension<LocalDashboard>>,
    headers: &HeaderMap,
) -> bool {
    local.is_some_and(|axum::Extension(LocalDashboard(local))| *local)
        && headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|host| is_loopback_host(&authority_host(host)))
}

/// Whether `driver`'s CLI runs on this host, and how to install it when it does not
/// (`GET /api/telemetry/providers/cli-setup?driver=`): the commands its publisher documents, which
/// of them this host can run, and the managed install's proxy and job. A dashboard may
/// offer a separate terminal grant to let the operator run a command manually.
pub(super) async fn handle_cli_setup<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    req: Request,
) -> Response {
    let headers = req.headers();
    let uri = req.uri();
    if !dashboard_origin_ok(headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth_with_query(headers, uri, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let Some(driver) = parse_driver(query_param(uri, "driver")) else {
        return unknown_driver();
    };
    let Some(tool) = cli_tool(driver) else {
        return unknown_driver();
    };
    let terminal = host::terminal_available(&state.config, &req);
    let instance = instance_of(&state, query_param(uri, "provider_id"), driver);
    let configured = instance.as_ref().and_then(|p| p.command.clone());
    let proxy = install_proxy(&state, instance.as_ref());
    // Read before looking: an install this shows as ended ended before the look, which the
    // dashboard takes as the look after it.
    let job = INSTALL.snapshot().filter(|job| job.tool == tool);
    // Off the async workers: it looks on `PATH` and asks `node` (and `pi`) for versions.
    let looked = tokio::task::spawn_blocking(move || {
        // Where the provider looks for it, as it starts it, and where this host has it when the
        // instance's own command is not there.
        let (found, host) = match tool {
            CliTool::Pi | CliTool::Omp => {
                let cli = if tool == CliTool::Pi {
                    PiCli::Pi
                } else {
                    PiCli::Omp
                };
                let found = liftgate_pi_setup::require_cli(cli, configured.as_deref())
                    .map_err(|setup| Some(super::instances::pi_setup_json(&setup)));
                let host = (found.is_err() && configured.is_some())
                    .then(|| liftgate_pi_setup::require_cli(cli, None).ok())
                    .flatten();
                (found, host)
            }
            CliTool::Codex | CliTool::Grok | CliTool::CodeBuddy => {
                let configured = configured
                    .as_deref()
                    .map(|command| command.to_string_lossy());
                let cli = liftgate_cli_install::instance_cli(
                    tool.program(),
                    configured.as_deref(),
                    which_in_path,
                );
                (cli.found.ok_or(None), cli.host)
            }
        };
        // How to install it, only when it is not there.
        let (off_path, plans, terminal) = if found.is_err() {
            let off_path = match liftgate_cli_install::locate(tool) {
                Located::OffPath(path) => Some(path),
                Located::Ready(_) | Located::Missing => None,
            };
            let environment = Host::detect();
            let plans = liftgate_cli_install::install_plans(tool, &environment);
            (
                off_path,
                plans,
                terminal.then(|| environment.install_terminal()),
            )
        } else {
            (None, Vec::new(), None)
        };
        (found, host, off_path, plans, terminal)
    })
    .await;
    let Ok((found, host, off_path, plans, terminal)) = looked else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let (path, pi_setup) = match found {
        Ok(path) => (Some(path), None),
        Err(setup) => (None, setup),
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "driver": driver,
            "tool": tool,
            "program": tool.program(),
            "installed": path.is_some(),
            "path": path.as_deref().map(shown),
            "configured_command": instance.and_then(|p| p.command).as_deref().map(shown),
            "host_path": host.as_deref().map(shown),
            "found_off_path": off_path.as_deref().map(shown),
            "plans": plans,
            "can_install": installs_here(local.as_ref(), headers),
            "terminal": terminal,
            "proxy": proxy.view(),
            "job": job,
            "pi_setup": pi_setup,
        })),
    )
        .into_response()
}

/// Starts installing a driver's CLI by one of its documented methods
/// (`POST /api/telemetry/providers/cli-install`, `202` with the install): only for the gateway's
/// own dashboard on a loopback address, one install at a time.
pub(super) async fn handle_start_cli_install<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    req: Request,
) -> Response {
    if !super::instances::local_login_origin(req.headers()) {
        return forbidden_origin_response();
    }
    let here = installs_here(local.as_ref(), req.headers());
    let payload: StartInstall = match read_authenticated_json_body(&state, req).await {
        Ok(p) => p,
        Err(e) => return e.into_openai_response(),
    };
    if !here {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request_error",
            "install_on_the_host",
            "Run the install command on the gateway host.".to_owned(),
            None,
        );
    }
    let Some(tool) = cli_tool(payload.driver) else {
        return unknown_driver();
    };
    let instance = instance_of(&state, payload.provider_id.as_deref(), payload.driver);
    let proxy = install_proxy(&state, instance.as_ref());
    let Ok(host) = tokio::task::spawn_blocking(Host::detect).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match INSTALL.start(tool, payload.method, &host, proxy, key_envs(&state)) {
        Ok(job) => {
            tracing::info!(
                tool = tool.program(),
                method = ?payload.method,
                "installing an agent CLI for the dashboard"
            );
            (StatusCode::ACCEPTED, Json(json!({ "job": job }))).into_response()
        }
        Err(err) => {
            let (status, code) = match &err {
                StartError::Busy => (StatusCode::CONFLICT, "install_running"),
                StartError::NoSuchMethod(..) => (StatusCode::BAD_REQUEST, "unknown_install_method"),
                StartError::Blocked(_) => (StatusCode::CONFLICT, "install_blocked"),
                StartError::NoShell => (StatusCode::CONFLICT, "no_shell"),
            };
            error_response(status, "invalid_request_error", code, err.to_string(), None)
        }
    }
}

/// The current or last install (`GET /api/telemetry/providers/cli-install`).
pub(super) async fn handle_cli_install_status<B: AcpBackend>(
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
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "job": INSTALL.snapshot() })),
    )
        .into_response()
}

/// Stops install `id` and whatever it started, when it is the one running
/// (`DELETE /api/telemetry/providers/cli-install?id=`).
pub(super) async fn handle_cancel_cli_install<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if !dashboard_origin_ok(&headers, state.config.api_key.is_some()) {
        return forbidden_origin_response();
    }
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let Some(id) = query_param(&uri, "id").filter(|id| !id.is_empty()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "missing_install_id",
            "id must name the install to stop".to_owned(),
            None,
        );
    };
    Json(json!({ "cancelled": INSTALL.cancel(id) })).into_response()
}

fn unknown_driver() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "unknown_cli_driver",
        "driver is not one whose CLI Liftgate installs".to_owned(),
        None,
    )
}
