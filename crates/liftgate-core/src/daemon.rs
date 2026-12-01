use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use clap::CommandFactory as _;
use liftgate_server::platform::{canonicalize_clean, split_expanded_path_var};
use liftgate_types::config::{
    AcpModeId, GatewayEndpoint, GatewayLimits, GatewayTargetMode, ModelId, ProxyUrl,
    is_endpoint_local_keyword,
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
    AliasArgs, Cli, DoctorArgs, ModelsArgs, RemoteArgs, RestartArgs, ServeArgs, StatusArgs, UiArgs,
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
    DaemonState, EffectiveTargetMode, StatePaths, format_connect_url, now_unix_ms,
    resolve_effective_agy_auto_update, resolve_effective_agy_bin, resolve_effective_agy_proxy,
    resolve_effective_capture_full_context, resolve_effective_lg_auto_update,
    resolve_effective_low_cache_capture_payload, resolve_effective_low_cache_threshold_bps,
    resolve_effective_max_context_capture_mib, resolve_effective_max_context_captures,
    resolve_effective_max_low_cache_records, resolve_effective_mcp_tool_bridge,
    resolve_effective_target_mode, resolve_effective_vision_offload, write_file_atomic,
};

const MAX_LOG_TAIL_READ_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug)]
pub struct ActiveGatewayTarget {
    pub client: GatewayClient,
    pub dashboard_url: String,
    pub default_model: String,
    pub api_key: Option<String>,
    pub is_remote: bool,
    /// Optional `/p/<spec>` route selector (`<provider_id>` or `<provider_id>@<opt_mode>`).
    pub route_spec: Option<String>,
}

impl ActiveGatewayTarget {
    /// Effective base URL passed to downstream child harnesses (`http://host:port` or `http://host:port/p/<spec>`).
    #[must_use]
    pub fn scoped_base_url(&self) -> String {
        self.client.scoped_base_url(self.route_spec.as_deref())
    }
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
    let settings = state_paths.read_settings()?;
    let effective_proxy = resolve_effective_agy_proxy(serve.agy_proxy.as_deref(), &settings)?;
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
    let _ = ModelId::try_new(&serve.default_model)?;
    let _ = AcpModeId::try_new(&serve.acp_mode)?;
    let _ = GatewayLimits::try_new(
        serve.max_line_bytes,
        serve.max_body_bytes,
        serve.channel_capacity,
        serve.max_idle_sessions,
        serve.max_stored_responses,
        serve.turn_timeout_secs,
    )?;

    let existing_daemon = state_paths.read_daemon()?;
    if !force_restart
        && let Some(existing) = &existing_daemon
        && is_pid_alive(existing.pid)
    {
        let existing_client = GatewayClient::new(existing.listen, existing.api_key.clone());
        if existing_client
            .check_health(Duration::from_millis(800))
            .await
        {
            let requested_key = normalize_optional_api_key(serve.api_key.as_deref());
            let config_matches = existing.listen == serve.listen
                && existing.ui_listen == serve.ui_listen
                && existing.default_model == serve.default_model
                && existing.acp_mode == serve.acp_mode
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
                && existing.max_line_bytes == serve.max_line_bytes
                && existing.max_body_bytes == serve.max_body_bytes
                && existing.channel_capacity == serve.channel_capacity
                && existing.max_idle_sessions == serve.max_idle_sessions
                && existing.max_stored_responses == serve.max_stored_responses
                && existing.turn_timeout_secs == serve.turn_timeout_secs;
            let live_model_count = existing_client.fetch_models().await.map_or(0, |m| m.len());
            return Ok(DaemonStartOutcome {
                daemon: existing.clone(),
                already_running: true,
                config_matches,
                live_model_count,
            });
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

    let existing_owns_target_listen = existing_daemon
        .as_ref()
        .is_some_and(|d| is_pid_alive(d.pid) && d.listen == serve.listen);
    if !existing_owns_target_listen {
        let pre_probe = GatewayClient::new(serve.listen, serve.api_key.clone());
        if pre_probe.check_health(Duration::from_millis(500)).await {
            return Err(CliError::PortOccupiedUnmanaged { addr: serve.listen });
        }
    }

    if let Some(existing) = existing_daemon {
        if is_pid_alive(existing.pid) {
            let _ = stop_daemon(state_paths).await?;
        } else {
            state_paths.remove_daemon()?;
        }
    }

    let probe = GatewayClient::new(serve.listen, serve.api_key.clone());
    if probe.check_health(Duration::from_millis(400)).await {
        return Err(CliError::PortOccupiedUnmanaged { addr: serve.listen });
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
    cmd.arg("--state-dir")
        .arg(state_paths.root())
        .arg("serve")
        .arg("--listen")
        .arg(serve.listen.to_string())
        .arg("--agy-proxy")
        .arg(effective_proxy.as_ref().map_or("off", ProxyUrl::as_str))
        .arg("--vision-offload")
        .arg(if effective_vision_offload {
            "true"
        } else {
            "false"
        })
        .arg("--mcp-tool-bridge")
        .arg(if effective_mcp_tool_bridge {
            "true"
        } else {
            "false"
        })
        .arg("--max-low-cache-records")
        .arg(effective_max_low_cache_records.get().to_string())
        .arg("--low-cache-threshold-pct")
        .arg((effective_low_cache_threshold_bps.get() / 100).to_string())
        .arg("--low-cache-capture-payload")
        .arg(if effective_low_cache_capture_payload {
            "true"
        } else {
            "false"
        })
        .arg("--capture-full-context")
        .arg(if effective_capture_full_context {
            "true"
        } else {
            "false"
        })
        .arg("--max-context-captures")
        .arg(effective_max_context_captures.get().to_string())
        .arg("--max-context-capture-mib")
        .arg(effective_max_context_capture_mib.get().to_string())
        .arg("--default-model")
        .arg(&serve.default_model)
        .arg("--acp-mode")
        .arg(&serve.acp_mode)
        .arg("--max-line-bytes")
        .arg(serve.max_line_bytes.to_string())
        .arg("--max-body-bytes")
        .arg(serve.max_body_bytes.to_string())
        .arg("--channel-capacity")
        .arg(serve.channel_capacity.to_string())
        .arg("--max-idle-sessions")
        .arg(serve.max_idle_sessions.to_string())
        .arg("--max-stored-responses")
        .arg(serve.max_stored_responses.to_string())
        .arg("--turn-timeout-secs")
        .arg(serve.turn_timeout_secs.to_string());

    if let Some(ref resolved_agy) = maybe_resolved_agy {
        cmd.arg("--agy-bin").arg(resolved_agy);
    } else if can_skip_agy {
        cmd.env(ENV_ALLOW_NO_AGY, "1");
    }
    if let Some(ui_addr) = serve.ui_listen {
        cmd.arg("--ui-listen").arg(ui_addr.to_string());
    }
    if let Some(cwd) = &serve.acp_cwd {
        cmd.arg("--acp-cwd").arg(cwd);
    }
    if let Some(ui_dir) = &serve.ui_dir {
        cmd.arg("--ui-dir").arg(ui_dir);
    }
    if serve.no_agy_auto_update || serve.agy_auto_update.is_some() {
        cmd.arg("--agy-auto-update").arg(if effective_auto_update {
            "true"
        } else {
            "false"
        });
    }
    if serve.no_lg_auto_update || serve.lg_auto_update.is_some() {
        cmd.arg("--lg-auto-update")
            .arg(if effective_lg_auto_update {
                "true"
            } else {
                "false"
            });
    }
    if let Some(key) = &clean_api_key {
        cmd.env("AGY_GATEWAY_API_KEY", key);
    } else {
        cmd.env_remove("AGY_GATEWAY_API_KEY");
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
        cmd.spawn()
            .map_err(|source| CliError::DaemonSpawn { source })?
    };
    let pid = child.id();

    let client = GatewayClient::new(serve.listen, clean_api_key.clone());
    let mut ready = false;
    for _ in 0..50 {
        if let Ok(Some(exit_status)) = child.try_wait() {
            let log_tail = tail_file_lines(&state_paths.log_file(), 25).unwrap_or_default();
            return Err(CliError::DaemonExitedEarly {
                code: exit_status.code(),
                log_tail,
            });
        }
        if client.check_health(Duration::from_millis(500)).await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    if !ready {
        let _ = terminate_pid_fallback(pid);
        let _ = force_kill_pid_if_needed(pid);
        return Err(CliError::DaemonHealthTimeout {
            url: format!("{}/healthz", client.base_url()),
            log_path: state_paths.log_file(),
        });
    }

    let state = DaemonState {
        pid,
        listen: serve.listen,
        ui_listen: serve.ui_listen,
        default_model: serve.default_model,
        acp_mode: serve.acp_mode,
        api_key: clean_api_key,
        agy_bin: maybe_resolved_agy,
        acp_cwd: serve.acp_cwd,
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
        max_line_bytes: serve.max_line_bytes,
        max_body_bytes: serve.max_body_bytes,
        channel_capacity: serve.channel_capacity,
        max_idle_sessions: serve.max_idle_sessions,
        max_stored_responses: serve.max_stored_responses,
        turn_timeout_secs: serve.turn_timeout_secs,
        shutdown_token,
        started_at_unix_ms: now_unix_ms(),
        log_file: state_paths.log_file(),
    };
    state_paths.write_daemon(&state)?;

    let live_model_count = client.fetch_models().await.map_or(0, |m| m.len());
    Ok(DaemonStartOutcome {
        daemon: state,
        already_running: false,
        config_matches: true,
        live_model_count,
    })
}

pub async fn stop_daemon(state_paths: &StatePaths) -> Result<StopOutcome, CliError> {
    let Some(daemon) = state_paths.read_daemon()? else {
        return Ok(StopOutcome { stopped_pid: None });
    };

    let pid = daemon.pid;
    if is_pid_alive(pid) {
        let client = GatewayClient::new(daemon.listen, daemon.api_key.clone());
        let mut graceful_sent = false;
        if !daemon.shutdown_token.is_empty()
            && client
                .request_shutdown(&daemon.shutdown_token)
                .await
                .is_ok()
        {
            graceful_sent = true;
        }

        if graceful_sent {
            for _ in 0..50 {
                if !is_pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }

        if is_pid_alive(pid) && is_liftgate_process(pid) {
            terminate_pid_fallback(pid)?;
            for _ in 0..20 {
                if !is_pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if is_pid_alive(pid) {
                let _ = force_kill_pid_if_needed(pid);
                for _ in 0..10 {
                    if !is_pid_alive(pid) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            if is_pid_alive(pid) {
                return Err(CliError::DaemonStopFailed {
                    pid,
                    source: DaemonStopError::StillAliveAfterSignal,
                });
            }
        }
    }

    state_paths.remove_daemon()?;
    Ok(StopOutcome {
        stopped_pid: Some(pid),
    })
}

pub fn serve_args_from_daemon_state(old: &DaemonState) -> ServeArgs {
    let defaults = ServeArgs::default();
    // A daemon started with the previous built-in limits picks up the new defaults on restart
    // or upgrade; limits a user chose explicitly are kept.
    let legacy_limits = old.max_body_bytes == liftgate_types::config::LEGACY_DEFAULT_MAX_BODY_BYTES
        && old.max_line_bytes == liftgate_types::config::LEGACY_DEFAULT_MAX_LINE_BYTES;
    let (max_line_bytes, max_body_bytes) = if legacy_limits {
        (defaults.max_line_bytes, defaults.max_body_bytes)
    } else {
        (old.max_line_bytes, old.max_body_bytes)
    };
    ServeArgs {
        listen: old.listen,
        ui_listen: old.ui_listen,
        default_model: if old.default_model.is_empty() {
            defaults.default_model
        } else {
            old.default_model.clone()
        },
        acp_mode: if old.acp_mode.is_empty() {
            defaults.acp_mode
        } else {
            old.acp_mode.clone()
        },
        api_key: old.api_key.clone(),
        agy_bin: old.agy_bin.clone(),
        acp_cwd: old.acp_cwd.clone(),
        ui_dir: old.ui_dir.clone(),
        vision_offload: Some(old.vision_offload),
        mcp_tool_bridge: Some(old.mcp_tool_bridge),
        max_low_cache_records: Some(old.max_low_cache_records.get()),
        low_cache_threshold_pct: Some(
            u8::try_from(old.low_cache_threshold_bps.get() / 100).unwrap_or(50),
        ),
        low_cache_capture_payload: Some(old.capture_low_cache_request_details),
        capture_full_context: Some(old.capture_full_context),
        max_context_captures: Some(old.max_context_captures.get()),
        max_context_capture_mib: Some(old.max_context_capture_mib.get()),
        max_line_bytes,
        max_body_bytes,
        channel_capacity: old.channel_capacity,
        max_idle_sessions: old.max_idle_sessions,
        max_stored_responses: old.max_stored_responses,
        turn_timeout_secs: old.turn_timeout_secs,
        ..defaults
    }
}

pub async fn restart_daemon(
    state_paths: &StatePaths,
    args: RestartArgs,
) -> Result<DaemonStartOutcome, CliError> {
    let prev = state_paths.read_daemon()?;
    let mut serve = prev
        .as_ref()
        .map_or_else(ServeArgs::default, serve_args_from_daemon_state);

    if let Some(listen) = args.listen {
        serve.listen = listen;
    }
    if let Some(ui_listen) = args.ui_listen {
        serve.ui_listen = Some(ui_listen);
    }
    if let Some(model) = args.default_model {
        serve.default_model = model;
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

    let outcome = start_daemon(state_paths, serve, true).await?;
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

mod remote;
pub use remote::*;

mod doctor;
pub use doctor::*;

mod aliases;
pub use aliases::*;

mod platform;
pub use platform::*;
