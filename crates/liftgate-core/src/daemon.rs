use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use liftgate_executable_path::{canonicalize_clean, split_expanded_path_var};
use liftgate_types::config::{
    AcpModeId, ContextCaptureDiskMib, ContextCaptureRecordLimit, GatewayEndpoint,
    GatewayTargetMode, LowCacheRecordLimit, ModelId, ProxyUrl, is_endpoint_local_keyword,
};
use liftgate_types::provider::{OptimizationPolicy, ProviderId, ProviderRouteSpec};
use liftgate_types::telemetry::GatewayTelemetrySnapshot;
use serde::Serialize;
use uuid::Uuid;

use crate::ReportTone;
use crate::agy_manager::{
    AgyAuthStatus, probe_agy_auth, probe_agy_version, quick_local_agy_summary,
};
use crate::cli::{
    AliasArgs, DoctorArgs, ModelsArgs, RemoteArgs, RestartArgs, ServeArgs, StatusArgs, UiArgs,
    normalize_optional_api_key,
};
use crate::client::{DiscoveredModel, GatewayClient, percent_encode_query_component};
use crate::config_sync::resolve_fast_model;
use crate::error::{CliError, DaemonStopError, GatewayTransportError};
use crate::harness::{
    resolve_claude_command, resolve_codex_command, resolve_dsh_command, resolve_omp_command,
    resolve_opencode_command, resolve_pi_command,
};
use crate::serve::{ENV_ALLOW_NO_AGY, ENV_SHUTDOWN_TOKEN, active_embedded_ui};
use crate::state::{
    DaemonPhase, DaemonState, EffectiveTargetMode, LiftgateSettings, StatePaths,
    format_connect_url, now_unix_ms, resolve_effective_agy_auto_update, resolve_effective_agy_bin,
    resolve_effective_capture_full_context, resolve_effective_default_model,
    resolve_effective_lg_auto_update, resolve_effective_low_cache_capture_payload,
    resolve_effective_low_cache_threshold_bps, resolve_effective_max_context_capture_mib,
    resolve_effective_max_context_captures, resolve_effective_max_low_cache_records,
    resolve_effective_mcp_tool_bridge, resolve_effective_target_mode,
    resolve_effective_vision_offload, write_file_atomic,
};

const MAX_LOG_TAIL_READ_BYTES: u64 = 256 * 1024;

#[derive(Clone)]
pub struct ActiveGatewayTarget {
    pub client: GatewayClient,
    pub dashboard_url: String,
    pub default_model: String,
    pub api_key: Option<String>,
    pub is_remote: bool,
    /// Optional `/p/<spec>` route selector (`<provider_id>` or `<provider_id>@<opt_mode>`).
    pub route_spec: Option<String>,
    /// The launch scope a launcher gives the harness it starts: `<harness>/<launch id>`.
    pub launch: Option<String>,
}

impl std::fmt::Debug for ActiveGatewayTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveGatewayTarget")
            .field("client", &self.client)
            .field("is_remote", &self.is_remote)
            .finish_non_exhaustive()
    }
}

/// Name, executable and arguments for the selected launch's stdio registration.
type HarnessMcp = (&'static str, String, Vec<String>);

impl ActiveGatewayTarget {
    /// Gives this launch of `harness` a scope of its own (`/l/<harness>/<id>`): the gateway then
    /// knows the harness and launch of every request, and `/api/sessions/self` finds them.
    #[must_use]
    pub fn with_launch(mut self, harness: &str) -> Self {
        // An assistant re-enters the CLI on each turn, but its routing session
        // and MCP calls must use one stable launch for the whole native thread.
        if let Some(segment) = std::env::var("LG_ASSISTANT_SEGMENT")
            .ok()
            .and_then(|s| uuid::Uuid::try_parse(&s).ok())
        {
            self.launch = Some(format!("{harness}/l{}", segment.simple()));
            return self;
        }
        let random = uuid::Uuid::new_v4().simple().to_string();
        let id = random.get(..12).unwrap_or(random.as_str());
        self.launch = Some(format!("{harness}/l{id}"));
        self
    }

    /// The path every request of this launch starts with: `/l/<harness>/<id>`, then `/p/<spec>`.
    #[must_use]
    pub fn scope_path(&self) -> String {
        let mut path = String::new();
        if let Some(launch) = &self.launch {
            path.push_str("/l/");
            path.push_str(launch);
        }
        if let Some(spec) = self
            .route_spec
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            path.push_str("/p/");
            path.push_str(spec);
        }
        path
    }

    /// Effective base URL passed to downstream child harnesses (`http://host:port`, then the
    /// launch scope and the `/p/<spec>` route).
    #[must_use]
    pub fn scoped_base_url(&self) -> String {
        format!("{}{}", self.client.base_url(), self.scope_path())
    }

    /// What a launched harness's agent needs to reach Liftgate's API: `LIFTGATE_URL`,
    /// `LIFTGATE_LAUNCH_ID` and, when the gateway has a key, `LIFTGATE_API_KEY`.
    #[must_use]
    pub fn launch_env(&self) -> Vec<(String, String)> {
        let mut env = vec![("LIFTGATE_URL".to_owned(), self.client.base_url().to_owned())];
        if self.is_remote {
            env.push((
                "LIFTGATE_REMOTE".to_owned(),
                self.client.base_url().to_owned(),
            ));
        } else {
            env.push(("LIFTGATE_REMOTE".to_owned(), "local".to_owned()));
        }
        if let Some(launch) = &self.launch {
            env.push((crate::client::LAUNCH_ID_ENV.to_owned(), launch.clone()));
        }
        if let Some(key) = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            env.push(("LIFTGATE_API_KEY".to_owned(), key.to_owned()));
        }
        env
    }

    /// Register the narrow image server unless the user requested the full
    /// management surface. Discovery checks the launch's actual image catalog.
    pub(crate) fn harness_mcp(
        &self,
        paths: &StatePaths,
        full: bool,
        image_provider: Option<&str>,
    ) -> Result<Option<HarnessMcp>, CliError> {
        if !full && !images_enabled() {
            return Ok(None);
        }
        let (program, mut args) = self.mcp_command(paths);
        if !full {
            args.push("--images-only".into());
        }
        let (requested, _) = resolve_session_route_spec(image_provider, None)?;
        if let Some(route) = requested.or_else(|| self.route_spec.clone()) {
            args.extend(["--image-route".into(), route]);
        }
        Ok(Some((
            if full { "liftgate" } else { "liftgate_images" },
            program,
            args,
        )))
    }

    pub(crate) fn desktop_image_server(
        &self,
        paths: &StatePaths,
        image_provider: Option<&str>,
    ) -> Result<Option<serde_json::Value>, CliError> {
        Ok(self
            .harness_mcp(paths, false, image_provider)?
            .map(|(_, command, args)| serde_json::json!({ "command": command, "args": args })))
    }

    /// The command that serves Liftgate's MCP tools to this launch: this `lg` running `mcp`
    /// with the launch scope and the state directory (no key on the command line).
    #[must_use]
    pub fn mcp_command(&self, state_paths: &StatePaths) -> (String, Vec<String>) {
        let program = std::env::current_exe()
            .ok()
            .map_or_else(|| "lg".to_owned(), |p| p.to_string_lossy().into_owned());
        let mut args = vec![
            "mcp".to_owned(),
            "--gateway".to_owned(),
            self.client.base_url().to_owned(),
        ];
        if let Some(launch) = &self.launch {
            args.push("--launch".to_owned());
            args.push(launch.clone());
        }
        args.push("--state-dir".to_owned());
        args.push(
            canonicalize_clean(state_paths.root())
                .to_string_lossy()
                .into_owned(),
        );
        (program, args)
    }
}

pub(crate) fn images_enabled() -> bool {
    std::env::var_os("LG_ASSISTANT_SEGMENT").is_none()
        && !matches!(
            std::env::var("LIFTGATE_IMAGES").as_deref(),
            Ok("off" | "false" | "0")
        )
}

#[derive(Clone, Debug, Serialize)]
pub struct DaemonStartOutcome {
    pub daemon: DaemonState,
    pub already_running: bool,
    pub config_matches: bool,
    pub live_model_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct StopOutcome {
    pub stopped_pid: Option<u32>,
}

pub async fn start_daemon(
    state_paths: &StatePaths,
    serve: ServeArgs,
    force_restart: bool,
) -> Result<DaemonStartOutcome, CliError> {
    start_daemon_with_options(state_paths, None, serve, force_restart, false).await
}

pub async fn start_daemon_with_exe(
    state_paths: &StatePaths,
    explicit_exe: Option<&Path>,
    serve: ServeArgs,
    force_restart: bool,
) -> Result<DaemonStartOutcome, CliError> {
    start_daemon_with_options(state_paths, explicit_exe, serve, force_restart, false).await
}

pub async fn start_daemon_with_options(
    state_paths: &StatePaths,
    explicit_exe: Option<&Path>,
    serve: ServeArgs,
    force_restart: bool,
    allow_missing_agy: bool,
) -> Result<DaemonStartOutcome, CliError> {
    let control = registration::control_lock(state_paths).await?;
    start_locked(
        state_paths,
        explicit_exe,
        serve,
        force_restart,
        allow_missing_agy,
        control,
    )
    .await
}

pub(crate) async fn start_locked(
    state_paths: &StatePaths,
    explicit_exe: Option<&Path>,
    mut serve: ServeArgs,
    force_restart: bool,
    allow_missing_agy: bool,
    control: File,
) -> Result<DaemonStartOutcome, CliError> {
    liftgate_web_access::configure(
        serve.listen,
        &mut serve.ui_listen,
        &mut serve.web_origin,
        normalize_optional_api_key(serve.api_key.as_deref()).is_some(),
    )?;
    let settings = state_paths.read_settings()?;
    let command_line = given_settings(&serve);
    let effective_default_model =
        resolve_effective_default_model(serve.default_model.as_deref(), &settings)?;
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(serve.agy_proxy.as_deref(), &settings)?;
    let effective_auto_update = resolve_effective_agy_auto_update(
        serve.agy_auto_update,
        serve.no_agy_auto_update,
        &settings,
    );
    let effective_lg_auto_update =
        resolve_effective_lg_auto_update(serve.lg_auto_update, serve.no_lg_auto_update, &settings);
    let effective_vision_offload =
        resolve_effective_vision_offload(serve.vision_offload, serve.no_vision_offload, &settings);
    let effective_mcp_tool_bridge = resolve_effective_mcp_tool_bridge(
        serve.mcp_tool_bridge,
        serve.no_mcp_tool_bridge,
        &settings,
    );
    let effective_max_low_cache_records =
        resolve_effective_max_low_cache_records(serve.max_low_cache_records, &settings)?;
    let effective_low_cache_threshold_bps =
        resolve_effective_low_cache_threshold_bps(serve.low_cache_threshold_pct, &settings)?;
    let effective_low_cache_capture_payload = resolve_effective_low_cache_capture_payload(
        serve.low_cache_capture_payload,
        serve.no_low_cache_capture_payload,
        &settings,
    );
    let effective_capture_full_context = resolve_effective_capture_full_context(
        serve.capture_full_context,
        serve.no_capture_full_context,
        &settings,
    );
    let effective_max_context_captures =
        resolve_effective_max_context_captures(serve.max_context_captures, &settings)?;
    let effective_max_context_capture_mib =
        resolve_effective_max_context_capture_mib(serve.max_context_capture_mib, &settings)?;
    let _ = AcpModeId::try_new(&serve.acp_mode)?;
    let resources = crate::resources::for_gateway(&serve)?;
    let limits = resources.effective;

    let existing_daemon = state_paths.read_daemon()?;
    let live = match &existing_daemon {
        Some(d) if registration::active_or_launching(state_paths, d)? => Some(d),
        _ => None,
    };
    if !force_restart && let Some(existing) = live {
        let existing_client = GatewayClient::new(existing.listen, existing.api_key.clone());
        if existing.phase != DaemonPhase::Legacy
            || existing_client
                .check_health(Duration::from_millis(800))
                .await
        {
            let requested_key = normalize_optional_api_key(serve.api_key.as_deref());
            let config_matches = existing.listen == serve.listen
                && existing.ui_listen == serve.ui_listen
                && existing.web_origin == serve.web_origin
                && existing.default_model == effective_default_model.as_str()
                && existing.acp_mode == serve.acp_mode
                && existing.agy_client_workspace == serve.agy_client_workspace.as_override()
                && existing.api_key == requested_key
                && existing.agy_proxy.as_deref() == effective_proxy.as_ref().map(ProxyUrl::as_str)
                && existing.lg_auto_update == effective_lg_auto_update
                && existing.agy_auto_update == effective_auto_update
                && existing.vision_offload == effective_vision_offload
                && existing.mcp_tool_bridge == effective_mcp_tool_bridge
                && existing.max_low_cache_records == effective_max_low_cache_records
                && existing.low_cache_threshold_bps == effective_low_cache_threshold_bps
                && existing.capture_low_cache_request_details
                    == effective_low_cache_capture_payload
                && existing.capture_full_context == effective_capture_full_context
                && existing.max_context_captures == effective_max_context_captures
                && existing.max_context_capture_mib == effective_max_context_capture_mib
                && existing.max_line_bytes == limits.max_line_bytes
                && existing.max_body_bytes == limits.max_body_bytes
                && existing.channel_capacity == limits.channel_capacity
                && existing.max_idle_sessions == limits.max_idle_sessions
                && existing.max_stored_responses == limits.max_stored_responses
                && existing.turn_timeout_secs == limits.turn_timeout_secs
                && existing
                    .resources
                    .as_ref()
                    .is_some_and(|active| active.effective == limits);
            drop(control);
            return wait_for_daemon(state_paths, existing, None, config_matches).await;
        }
    }

    let active_non_agy = state_paths
        .read_provider_registry()
        .active_provider
        .as_str()
        != "agy";
    let can_skip_agy = allow_missing_agy || active_non_agy;
    let maybe_resolved_agy = resolve_effective_agy_bin(
        serve
            .agy_bin
            .clone()
            .or_else(|| existing_daemon.as_ref().and_then(|d| d.agy_bin.clone())),
        &settings,
    );
    if maybe_resolved_agy.is_none() && !can_skip_agy {
        return Err(CliError::AgyBinaryNotFound);
    }

    // Check all requested sockets before stopping a managed gateway on another address.
    // Binding again in the child is authoritative if another process wins the race.
    for addr in std::iter::once(serve.listen).chain(serve.ui_listen.filter(|&a| a != serve.listen))
    {
        if !live.is_some_and(|d| d.listen == addr || d.ui_listen == Some(addr)) {
            std::net::TcpListener::bind(addr).map_err(|source| {
                if source.kind() == io::ErrorKind::AddrInUse {
                    CliError::PortOccupiedUnmanaged { addr }
                } else {
                    CliError::BindListener { addr, source }
                }
            })?;
        }
    }
    if let Some(existing) = existing_daemon {
        stop_instance(state_paths, &existing).await?;
    }

    let log_out = state_paths.prepare_log_file_for_spawn()?;
    let log_err = log_out.try_clone().map_err(|source| CliError::StateIo {
        path: state_paths.log_file(),
        source,
    })?;

    let exe_path = match explicit_exe {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe().map_err(|source| CliError::DaemonSpawn { source })?,
    };
    let shutdown_token = Uuid::new_v4().to_string();
    let clean_api_key = normalize_optional_api_key(serve.api_key.as_deref());

    let mut cmd = Command::new(&exe_path);
    // A daemon started from inside `lg cx` signs Codex providers in with the user's own Codex
    // home, never with the launcher's gateway-only one.
    if let Some(native) =
        std::env::var_os(liftgate_codex_home::SOURCE_HOME_ENV).filter(|v| !v.is_empty())
    {
        cmd.env("CODEX_HOME", native)
            .env_remove(liftgate_codex_home::SOURCE_HOME_ENV);
    }
    cmd.arg("--state-dir")
        .arg(state_paths.root())
        .arg("__daemon-serve");
    if can_skip_agy {
        cmd.env(ENV_ALLOW_NO_AGY, "1");
    }
    if let Some(value) = serve
        .no_agy_auto_update
        .then_some(false)
        .or(serve.agy_auto_update)
    {
        cmd.env("AGY_AUTO_UPDATE", value.to_string());
    }
    if let Some(value) = serve
        .no_lg_auto_update
        .then_some(false)
        .or(serve.lg_auto_update)
    {
        cmd.env("LG_AUTO_UPDATE", value.to_string());
    }
    cmd.env(ENV_SHUTDOWN_TOKEN, &shutdown_token)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    configure_detached_command(&mut cmd);

    let mut child = {
        #[cfg(windows)]
        let _stdio_guard = StdioInheritGuard::suspend_current();
        tokio::process::Command::from(cmd)
            .spawn()
            .map_err(|source| CliError::DaemonSpawn { source })?
    };
    let pid = child.id().ok_or(CliError::DaemonLaunchCancelled)?;

    let state = DaemonState {
        phase: DaemonPhase::Launching,
        pid,
        listen: serve.listen,
        ui_listen: serve.ui_listen,
        web_origin: serve.web_origin,
        default_model: effective_default_model.into(),
        acp_mode: serve.acp_mode,
        api_key: clean_api_key,
        agy_bin: maybe_resolved_agy,
        acp_cwd: serve.acp_cwd,
        agy_client_workspace: serve.agy_client_workspace.as_override(),
        ui_dir: serve.ui_dir,
        agy_proxy: effective_proxy.as_ref().map(|p| p.as_str().to_owned()),
        lg_auto_update: effective_lg_auto_update,
        agy_auto_update: effective_auto_update,
        vision_offload: effective_vision_offload,
        mcp_tool_bridge: effective_mcp_tool_bridge,
        max_low_cache_records: effective_max_low_cache_records,
        low_cache_threshold_bps: effective_low_cache_threshold_bps,
        capture_low_cache_request_details: effective_low_cache_capture_payload,
        capture_full_context: effective_capture_full_context,
        max_context_captures: effective_max_context_captures,
        max_context_capture_mib: effective_max_context_capture_mib,
        command_line: Some(command_line),
        resources: Some(Box::new(resources)),
        max_line_bytes: limits.max_line_bytes,
        max_body_bytes: limits.max_body_bytes,
        channel_capacity: limits.channel_capacity,
        max_idle_sessions: limits.max_idle_sessions,
        max_stored_responses: limits.max_stored_responses,
        turn_timeout_secs: limits.turn_timeout_secs,
        shutdown_token,
        started_at_unix_ms: now_unix_ms(),
        log_file: state_paths.log_file(),
    };
    // The child takes the same control lock before binding. An interrupted or failed
    // reservation can never result in an unregistered listener.
    if let Err(err) = state_paths.write_daemon(&state) {
        let _ = child.kill().await;
        return Err(err);
    }
    drop(control);
    wait_for_daemon(state_paths, &state, Some(child), true).await
}

async fn wait_for_daemon(
    paths: &StatePaths,
    expected: &DaemonState,
    mut child: Option<tokio::process::Child>,
    config_matches: bool,
) -> Result<DaemonStartOutcome, CliError> {
    let client = GatewayClient::new(expected.listen, expected.api_key.clone());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let exit = child.as_mut().and_then(|c| c.try_wait().ok().flatten());
        if exit.is_some() || !is_pid_alive(expected.pid) {
            return Err(CliError::DaemonExitedEarly {
                code: exit.and_then(|s| s.code()),
                log_tail: tail_file_lines(&paths.log_file(), 25).unwrap_or_default(),
            });
        }
        let current = paths
            .read_daemon()?
            .filter(|d| d.pid == expected.pid && d.shutdown_token == expected.shutdown_token)
            .ok_or(CliError::DaemonLaunchCancelled)?;
        let ready = match current.phase {
            // Legacy reuse already verified health before releasing the control lock.
            DaemonPhase::Legacy => true,
            DaemonPhase::Ready => client.check_health(Duration::from_millis(500)).await,
            DaemonPhase::Launching | DaemonPhase::Starting => false,
        };
        if ready {
            return Ok(DaemonStartOutcome {
                // On a small host a readiness check must never start a model process.
                live_model_count: if liftgate_resource_budget::limits().lazy_workers {
                    0
                } else {
                    client.fetch_models().await.map_or(0, |m| m.len())
                },
                daemon: current,
                already_running: child.is_none(),
                config_matches,
            });
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(CliError::DaemonHealthTimeout {
                pid: expected.pid,
                url: format!("{}/healthz", client.base_url()),
                log_path: paths.log_file(),
            });
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn stop_daemon(state_paths: &StatePaths) -> Result<StopOutcome, CliError> {
    Ok(StopOutcome {
        stopped_pid: stop_registered_daemon(state_paths).await?.map(|d| d.pid),
    })
}

/// Return the configuration of the instance actually stopped, so an upgrade restores
/// that instance even when another controller was active before we acquired the lock.
pub(crate) async fn stop_registered_daemon(
    state_paths: &StatePaths,
) -> Result<Option<DaemonState>, CliError> {
    let _control = registration::control_lock(state_paths).await?;
    let Some(daemon) = state_paths.read_daemon()? else {
        return Ok(None);
    };
    let active = registration::active_or_launching(state_paths, &daemon)?;
    stop_instance(state_paths, &daemon).await?;
    Ok(active.then_some(daemon))
}

async fn stop_instance(state_paths: &StatePaths, daemon: &DaemonState) -> Result<(), CliError> {
    let pid = daemon.pid;
    if registration::owns_process(state_paths, daemon)? {
        let client = GatewayClient::new(daemon.listen, daemon.api_key.clone());
        let graceful = !daemon.phase.is_starting()
            && !daemon.shutdown_token.is_empty()
            && client
                .request_shutdown(&daemon.shutdown_token)
                .await
                .is_ok();
        if graceful {
            wait_for_exit(state_paths, daemon, Duration::from_secs(5)).await?;
        }
        if registration::owns_process(state_paths, daemon)?
            && (daemon.phase != DaemonPhase::Legacy || is_liftgate_process(pid))
        {
            terminate_pid_fallback(pid)?;
            if !wait_for_exit(state_paths, daemon, Duration::from_secs(2)).await? {
                force_kill_pid_if_needed(pid)?;
                if !wait_for_exit(state_paths, daemon, Duration::from_secs(1)).await? {
                    return Err(CliError::DaemonStopFailed {
                        pid,
                        source: DaemonStopError::StillAliveAfterSignal,
                    });
                }
            }
        }
    }

    state_paths.remove_daemon()
}

async fn wait_for_exit(
    paths: &StatePaths,
    daemon: &DaemonState,
    grace: Duration,
) -> Result<bool, CliError> {
    let deadline = tokio::time::Instant::now() + grace;
    while registration::owns_process(paths, daemon)? {
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(true)
}

/// The settings that these arguments give, by their names in `settings.json`.
fn given_settings(serve: &ServeArgs) -> BTreeSet<String> {
    [
        ("default_model", serve.default_model.is_some()),
        (
            "vision_offload",
            serve.vision_offload.is_some() || serve.no_vision_offload,
        ),
        (
            "mcp_tool_bridge",
            serve.mcp_tool_bridge.is_some() || serve.no_mcp_tool_bridge,
        ),
        (
            "max_low_cache_records",
            serve.max_low_cache_records.is_some(),
        ),
        (
            "low_cache_threshold_bps",
            serve.low_cache_threshold_pct.is_some(),
        ),
        (
            "capture_low_cache_request_details",
            serve.low_cache_capture_payload.is_some() || serve.no_low_cache_capture_payload,
        ),
        (
            "capture_full_context",
            serve.capture_full_context.is_some() || serve.no_capture_full_context,
        ),
        ("max_context_captures", serve.max_context_captures.is_some()),
        (
            "max_context_capture_mib",
            serve.max_context_capture_mib.is_some(),
        ),
    ]
    .into_iter()
    .filter(|(_, is_given)| *is_given)
    .map(|(name, _)| name.to_owned())
    .collect()
}

/// The arguments that start this gateway again. What the command line did not give is left out,
/// so that it comes from `settings.json`.
pub fn serve_args_from_daemon_state(old: &DaemonState, settings: &LiftgateSettings) -> ServeArgs {
    let defaults = ServeArgs::default();
    let unset = LiftgateSettings::default();
    macro_rules! given {
        ($name:ident) => {
            old.command_line
                .as_ref()
                .map_or_else(
                    // An earlier version did not write it down. A value that is not the default
                    // and not from `settings.json` is from the command line.
                    || settings.$name == unset.$name && old.$name != unset.$name,
                    |names| names.contains(stringify!($name)),
                )
                .then_some(old.$name)
        };
    }
    let is_model_given = old.command_line.as_ref().map_or_else(
        || {
            settings.default_model.is_none()
                && old.default_model != ModelId::fallback_primary().as_str()
        },
        |names| names.contains("default_model"),
    );
    // A daemon started with the previous built-in limits picks up the new defaults on restart
    // or upgrade; limits a user chose explicitly are kept.
    let legacy_limits = old.phase == DaemonPhase::Legacy
        && old.max_body_bytes == liftgate_types::config::LEGACY_DEFAULT_MAX_BODY_BYTES
        && old.max_line_bytes == liftgate_types::config::LEGACY_DEFAULT_MAX_LINE_BYTES;
    let flags = old.resources.as_ref().map_or_else(
        || {
            use liftgate_types::config::*;
            liftgate_resource_budget::Overrides {
                max_line_bytes: (!legacy_limits && old.max_line_bytes != DEFAULT_MAX_LINE_BYTES)
                    .then_some(old.max_line_bytes),
                max_body_bytes: (!legacy_limits && old.max_body_bytes != DEFAULT_MAX_BODY_BYTES)
                    .then_some(old.max_body_bytes),
                channel_capacity: (old.channel_capacity != DEFAULT_CHANNEL_CAPACITY)
                    .then_some(old.channel_capacity),
                max_idle_sessions: (old.max_idle_sessions != DEFAULT_MAX_IDLE_SESSIONS)
                    .then_some(old.max_idle_sessions),
                max_stored_responses: (old.max_stored_responses != DEFAULT_MAX_STORED_RESPONSES)
                    .then_some(old.max_stored_responses),
                turn_timeout_secs: (old.turn_timeout_secs != DEFAULT_TURN_TIMEOUT_SECS)
                    .then_some(old.turn_timeout_secs),
                ..Default::default()
            }
        },
        |active| active.command_line,
    );
    ServeArgs {
        listen: old.listen,
        ui_listen: old.ui_listen,
        web_origin: old.web_origin.clone(),
        default_model: (is_model_given && !old.default_model.is_empty())
            .then(|| old.default_model.clone()),
        acp_mode: if old.acp_mode.is_empty() {
            defaults.acp_mode
        } else {
            old.acp_mode.clone()
        },
        api_key: old.api_key.clone(),
        agy_bin: old.agy_bin.clone(),
        acp_cwd: old.acp_cwd.clone(),
        agy_client_workspace: old.agy_client_workspace.into(),
        ui_dir: old.ui_dir.clone(),
        vision_offload: given!(vision_offload),
        mcp_tool_bridge: given!(mcp_tool_bridge),
        max_low_cache_records: given!(max_low_cache_records).map(LowCacheRecordLimit::get),
        // The command line gives whole percents.
        low_cache_threshold_pct: given!(low_cache_threshold_bps)
            .and_then(|bps| u8::try_from(bps.get() / 100).ok()),
        low_cache_capture_payload: given!(capture_low_cache_request_details),
        capture_full_context: given!(capture_full_context),
        max_context_captures: given!(max_context_captures).map(ContextCaptureRecordLimit::get),
        max_context_capture_mib: given!(max_context_capture_mib).map(ContextCaptureDiskMib::get),
        max_line_bytes: flags.max_line_bytes,
        max_body_bytes: flags.max_body_bytes,
        channel_capacity: flags.channel_capacity,
        max_idle_sessions: flags.max_idle_sessions,
        max_stored_responses: flags.max_stored_responses,
        turn_timeout_secs: flags.turn_timeout_secs,
        ..defaults
    }
}

pub async fn restart_daemon(
    state_paths: &StatePaths,
    args: RestartArgs,
) -> Result<DaemonStartOutcome, CliError> {
    let control = registration::control_lock(state_paths).await?;
    let settings = state_paths.read_settings()?;
    let mut serve = state_paths
        .read_daemon()?
        .map_or_else(ServeArgs::default, |prev| {
            serve_args_from_daemon_state(&prev, &settings)
        });

    if let Some(listen) = args.listen {
        serve.listen = listen;
    }
    if args.local {
        serve.listen = SocketAddr::from(([127, 0, 0, 1], serve.listen.port()));
        serve.ui_listen = None;
        serve.web_origin = None;
    } else if let Some(origin) = args.web_origin {
        serve.web_origin = Some(origin);
    }
    if let Some(ui_listen) = args.ui_listen {
        serve.ui_listen = Some(ui_listen);
    }
    if let Some(model) = args.default_model {
        serve.default_model = Some(model);
    }
    if let Some(mode) = args.acp_mode {
        serve.acp_mode = mode;
    }
    if let Some(key) = args.api_key {
        serve.api_key = Some(key);
    }
    if let Some(bin) = args.agy_bin {
        serve.agy_bin = Some(bin);
    }
    if let Some(policy) = args.agy_client_workspace {
        serve.agy_client_workspace = policy;
    }
    if let Some(px) = args.agy_proxy {
        serve.agy_proxy = Some(px);
    }
    if let Some(au) = args.agy_auto_update {
        serve.agy_auto_update = Some(au);
    }
    if args.no_agy_auto_update {
        serve.no_agy_auto_update = true;
    }
    if let Some(lg_au) = args.lg_auto_update {
        serve.lg_auto_update = Some(lg_au);
        serve.no_lg_auto_update = false;
    }
    if args.no_lg_auto_update {
        serve.lg_auto_update = None;
        serve.no_lg_auto_update = true;
    }
    if let Some(vo) = args.vision_offload {
        serve.vision_offload = Some(vo);
        serve.no_vision_offload = false;
    }
    if args.no_vision_offload {
        serve.vision_offload = None;
        serve.no_vision_offload = true;
    }
    if let Some(mb) = args.mcp_tool_bridge {
        serve.mcp_tool_bridge = Some(mb);
        serve.no_mcp_tool_bridge = false;
    }
    if args.no_mcp_tool_bridge {
        serve.mcp_tool_bridge = None;
        serve.no_mcp_tool_bridge = true;
    }
    if let Some(cap) = args.max_low_cache_records {
        serve.max_low_cache_records = Some(cap);
    }
    if let Some(pct) = args.low_cache_threshold_pct {
        serve.low_cache_threshold_pct = Some(pct);
    }
    if let Some(cp) = args.low_cache_capture_payload {
        serve.low_cache_capture_payload = Some(cp);
        serve.no_low_cache_capture_payload = false;
    }
    if args.no_low_cache_capture_payload {
        serve.low_cache_capture_payload = None;
        serve.no_low_cache_capture_payload = true;
    }
    if let Some(cf) = args.capture_full_context {
        serve.capture_full_context = Some(cf);
        serve.no_capture_full_context = false;
    }
    if args.no_capture_full_context {
        serve.capture_full_context = None;
        serve.no_capture_full_context = true;
    }
    if let Some(cap) = args.max_context_captures {
        serve.max_context_captures = Some(cap);
    }
    if let Some(mib) = args.max_context_capture_mib {
        serve.max_context_capture_mib = Some(mib);
    }

    let outcome = start_locked(state_paths, None, serve, true, false, control).await?;
    if args.open {
        let url = build_authenticated_dashboard_url(
            &outcome.daemon.dashboard_base_url(),
            &outcome.daemon.connect_base_url(),
            outcome.daemon.api_key.as_deref(),
        );
        open_browser(&url)?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests;

mod gateway_target;
pub use gateway_target::*;

mod status;
pub use status::*;

mod pairing;
pub use pairing::prepare_harness_remote;
mod remote;
pub use remote::*;

mod doctor;
pub use doctor::*;

mod aliases;
pub use crate::cli::render_completions;
pub use aliases::*;

mod platform;
pub use platform::*;

pub(crate) mod registration;
