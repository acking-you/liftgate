use liftgate_provider_instances::{
    agy_home, agy_session_args, agy_session_folder, ensure_instance_dir,
};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

use liftgate_executable_path::{canonicalize_clean, resolve_agy_binary};
use liftgate_server::{
    acp_client::{LiveAcpClient, LiveAcpConfig},
    agy_instances::{AgyBackendFactory, AgyBackendPool},
    context_capture::ContextCaptureConfig,
    error::AcpError,
    job::install_panic_cleanup_hook as install_server_panic_hook,
    platform::{prepare_isolated_session_cwd, wait_for_shutdown_signal},
    routes::{
        AdminShutdownHandle, AppState, EmbeddedUiAsset, build_router_with_launchers, serve_router,
    },
    session_pool::SessionPool,
    telemetry::{CacheTelemetryConfig, TelemetryConfig, TelemetryHub},
    tool_calls::ToolCallLimits,
    turn_runner::GatewayRuntimeConfig,
};
use liftgate_types::config::AcpModeId;

use tokio::net::TcpListener;
use tokio::task::JoinSet;

use crate::cli::{AgyWorkspace, ServeArgs, normalize_optional_api_key};
use crate::daemon::{
    registration::{INITIALIZATION_TIMEOUT, ManagedLaunch},
    serve_args_from_daemon_state,
};
use crate::error::CliError;
use crate::start_options::StartOptions;
use crate::state::{
    DaemonPhase, StatePaths, format_connect_url, resolve_effective_agy_auto_update,
    resolve_effective_agy_bin, resolve_effective_capture_full_context,
    resolve_effective_default_model, resolve_effective_lg_auto_update,
    resolve_effective_low_cache_capture_payload, resolve_effective_low_cache_threshold_bps,
    resolve_effective_max_context_capture_mib, resolve_effective_max_context_captures,
    resolve_effective_max_low_cache_records, resolve_effective_mcp_tool_bridge,
    resolve_effective_vision_offload,
};

pub const ENV_SHUTDOWN_TOKEN: &str = "LIFTGATE_SHUTDOWN_TOKEN";
pub const ENV_ALLOW_NO_AGY: &str = "LIFTGATE_ALLOW_NO_AGY";

/// Installs the cross-platform panic hook that tears down supervised `agy acp` child trees.
pub fn install_panic_cleanup_hook() {
    install_server_panic_hook();
}

/// Summary of an initialized foreground gateway server right after its listeners are ready.
#[derive(Clone, Debug)]
pub struct ServeReadyInfo {
    pub listen_url: String,
    pub dashboard_url: String,
    pub default_model: String,
    pub acp_mode: String,
    pub auth_enabled: bool,
    pub full_ui_embedded: bool,
    pub agy_proxy_display: Option<String>,
    pub lg_auto_update: bool,
    pub agy_auto_update: bool,
    pub vision_offload: bool,
    pub mcp_tool_bridge: bool,
}

mod generated {
    include!(concat!(env!("OUT_DIR"), "/embedded_ui.rs"));
}

static FALLBACK_DASHBOARD_HTML: &[u8] = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Liftgate · Dashboard</title>
  <style>
    body { font-family: system-ui, -apple-system, sans-serif; background: #0b0f17; color: #e5e7eb; margin: 0; padding: 2rem; }
    .wrap { max-width: 960px; margin: 0 auto; }
    .card { background: #131a27; border: 1px solid #243044; border-radius: 10px; padding: 1.25rem; margin-bottom: 1rem; }
    h1 { margin: 0 0 0.5rem; font-size: 1.35rem; }
    pre { background: #090d14; padding: 0.85rem; border-radius: 8px; overflow-x: auto; font-size: 0.82rem; line-height: 1.45; }
    .muted { color: #9ca3af; font-size: 0.9rem; }
  </style>
</head>
<body>
  <div class="wrap">
    <div class="card">
      <h1>Liftgate Live Telemetry</h1>
      <div class="muted" id="status">Connecting to /api/telemetry/events ...</div>
    </div>
    <div class="card">
      <pre id="payload">Loading snapshot...</pre>
    </div>
  </div>
  <script>
    const hash = new URLSearchParams(location.hash.slice(1));
    let key = '', base = '';
    const storageKey = 'agy_gateway_connection';
    try {
      const raw = localStorage.getItem(storageKey);
      const saved = raw === null
        ? {apiKey: localStorage.getItem('agy_gateway_api_key') || '', baseUrl: localStorage.getItem('agy_gateway_base_url') || ''}
        : JSON.parse(raw);
      if (typeof saved?.apiKey === 'string' && typeof saved?.baseUrl === 'string') {
        key = saved.apiKey;
        base = saved.baseUrl.trim().replace(/\/+$/, '');
      }
    } catch {}
    if (hash.has('api_key') || hash.has('base_url')) {
      const selected = (hash.get('base_url') || '').trim().replace(/\/+$/, '');
      if (hash.has('api_key') || selected !== base) key = (hash.get('api_key') || '').trim();
      base = selected;
      history.replaceState(null, '', location.pathname + location.search);
      try {
        localStorage.setItem(storageKey, JSON.stringify({apiKey: key, baseUrl: base}));
        localStorage.removeItem('agy_gateway_api_key');
        localStorage.removeItem('agy_gateway_base_url');
      } catch {}
    }
    const sseUrl = base + '/api/telemetry/events' + (key ? '?api_key=' + encodeURIComponent(key) : '');
    const es = new EventSource(sseUrl);
    es.addEventListener('snapshot', (e) => {
      document.getElementById('status').textContent = 'Connected · Live SSE';
      document.getElementById('payload').textContent = JSON.stringify(JSON.parse(e.data), null, 2);
    });
    es.onerror = () => {
      document.getElementById('status').textContent = 'Reconnecting (set api_key if --api-key is active)...';
    };
  </script>
</body>
</html>
"#
.as_bytes();

static FALLBACK_UI_ASSETS: &[EmbeddedUiAsset] = &[("index.html", FALLBACK_DASHBOARD_HTML)];

#[must_use]
pub fn active_embedded_ui() -> (&'static [EmbeddedUiAsset], bool) {
    if generated::EMBEDDED_UI_ASSETS.is_empty() {
        (FALLBACK_UI_ASSETS, false)
    } else {
        (generated::EMBEDDED_UI_ASSETS, true)
    }
}

pub async fn run_serve(state_paths: &StatePaths, args: ServeArgs) -> Result<(), CliError> {
    run_serve_with_hook(state_paths, args, None).await
}

pub async fn run_serve_with_hook(
    state_paths: &StatePaths,
    args: ServeArgs,
    on_ready: Option<&(dyn Fn(&ServeReadyInfo) + Send + Sync)>,
) -> Result<(), CliError> {
    serve(state_paths, args, on_ready, None).await
}

/// A managed child claims its reservation before binding and retains the owner lock
/// through shutdown. The launching terminal can disconnect at any point.
pub async fn run_managed_serve(paths: &StatePaths) -> Result<(), CliError> {
    let mut launch = ManagedLaunch::claim(paths).await?;
    let mut args = serve_args_from_daemon_state(paths, &launch.state)?;
    if launch.state.command_line.is_none() {
        // The launcher of an earlier version wrote down what it would have used itself.
        StartOptions::given(&args)?.note_in(&mut launch.state, &paths.read_settings()?);
    }
    args.agy_proxy = Some(
        launch
            .state
            .agy_proxy
            .clone()
            .unwrap_or_else(|| "off".to_owned()),
    );
    let (ready, initialized) = tokio::sync::oneshot::channel();
    let mut server = serve(paths, args, None, Some((&mut launch, ready)));
    tokio::select! {
        biased;
        () = wait_for_shutdown_signal() => Ok(()),
        result = &mut server => result,
        initialized = tokio::time::timeout(INITIALIZATION_TIMEOUT, initialized) => {
            let _ = initialized.map_err(|_| CliError::DaemonInitTimeout)?;
            server.await
        }
    }
}

// Keep the gateway future out of the CLI dispatcher's stack even in debug builds.
fn serve<'a>(
    state_paths: &'a StatePaths,
    args: ServeArgs,
    on_ready: Option<&'a (dyn Fn(&ServeReadyInfo) + Send + Sync)>,
    managed: Option<(&'a mut ManagedLaunch, tokio::sync::oneshot::Sender<()>)>,
) -> Pin<Box<impl Future<Output = Result<(), CliError>> + 'a>> {
    Box::pin(serve_inner(state_paths, args, on_ready, managed))
}

async fn serve_inner(
    state_paths: &StatePaths,
    mut args: ServeArgs,
    on_ready: Option<&(dyn Fn(&ServeReadyInfo) + Send + Sync)>,
    mut managed: Option<(&mut ManagedLaunch, tokio::sync::oneshot::Sender<()>)>,
) -> Result<(), CliError> {
    let api_key = normalize_optional_api_key(args.api_key.as_deref()).map(Arc::<str>::from);
    liftgate_web_access::configure(
        args.listen,
        &mut args.ui_listen,
        &mut args.web_origin,
        api_key.is_some(),
    )?;
    let acp_mode = AcpModeId::try_new(&args.acp_mode)?;
    let resources = crate::resources::for_gateway(&args)?;
    let limits = crate::resources::gateway_limits(&resources.effective)?;
    tracing::info!(
        memory_mib = resources.machine.memory_mib(),
        cpus = resources.machine.cpus,
        runtime_threads = resources.effective.runtime_threads,
        max_workers = resources.effective.max_workers,
        max_active_turns = resources.effective.max_active_turns,
        lazy_workers = resources.effective.lazy_workers,
        "resolved gateway resources"
    );

    let settings = state_paths.read_settings()?;
    let default_model = resolve_effective_default_model(args.default_model.as_deref(), &settings)?;
    let lg_auto_update_enabled =
        resolve_effective_lg_auto_update(args.lg_auto_update, args.no_lg_auto_update, &settings);
    let auto_update_enabled =
        resolve_effective_agy_auto_update(args.agy_auto_update, args.no_agy_auto_update, &settings);
    let vision_offload_enabled =
        resolve_effective_vision_offload(args.vision_offload, args.no_vision_offload, &settings);
    let mcp_tool_bridge_enabled =
        resolve_effective_mcp_tool_bridge(args.mcp_tool_bridge, args.no_mcp_tool_bridge, &settings);
    let max_low_cache_records =
        resolve_effective_max_low_cache_records(args.max_low_cache_records, &settings)?;
    let low_cache_threshold_bps =
        resolve_effective_low_cache_threshold_bps(args.low_cache_threshold_pct, &settings)?;
    let capture_low_cache_payload = resolve_effective_low_cache_capture_payload(
        args.low_cache_capture_payload,
        args.no_low_cache_capture_payload,
        &settings,
    );
    let capture_full_context = resolve_effective_capture_full_context(
        args.capture_full_context,
        args.no_capture_full_context,
        &settings,
    );
    let max_context_captures =
        resolve_effective_max_context_captures(args.max_context_captures, &settings)?;
    let max_context_capture_mib =
        resolve_effective_max_context_capture_mib(args.max_context_capture_mib, &settings)?;
    let context_capture_dir = state_paths.ensure_context_capture_dir()?;
    let provider_registry = Arc::new(crate::provider_cmd::load_registry_with_proxy(
        state_paths,
        &default_model,
        args.agy_proxy.as_deref(),
    )?);
    let agy_proxy = provider_registry.default_proxy();
    // The default backend is the built-in `agy` instance, with its own proxy choice.
    let builtin_agy_proxy = provider_registry
        .profile(&liftgate_types::provider::ProviderId::agy())
        .map_or_else(
            || agy_proxy.clone(),
            |p| provider_registry.effective_proxy_for(&p),
        );
    let allow_missing_agy = provider_registry.active_provider().as_str() != "agy"
        || std::env::var(ENV_ALLOW_NO_AGY).as_deref() == Ok("1");
    // A managed launch receives an already resolved path, even when the
    // executable was merely found on PATH.
    let configured_agy =
        (managed.is_none() && args.agy_bin.is_some()) || settings.agy_bin.is_some();
    let maybe_binary_path = if managed.is_some() {
        args.agy_bin
    } else {
        resolve_effective_agy_bin(args.agy_bin, &settings)
    };
    if maybe_binary_path.is_none() && !allow_missing_agy {
        return Err(CliError::AgyBinaryNotFound);
    }
    let (_, isolated_session_cwd) = prepare_isolated_session_cwd(args.acp_cwd)?;
    let spill_dir = state_paths.ensure_spill_dir()?;

    // Bind TCP listeners BEFORE spawning `agy acp` so port conflicts fail instantaneously
    // without leaving orphaned initialization work.
    let listener =
        TcpListener::bind(args.listen)
            .await
            .map_err(|source| CliError::BindListener {
                addr: args.listen,
                source,
            })?;
    let ui_listener = if let Some(ui_addr) = args.ui_listen.filter(|&a| a != args.listen) {
        Some(
            TcpListener::bind(ui_addr)
                .await
                .map_err(|source| CliError::BindListener {
                    addr: ui_addr,
                    source,
                })?,
        )
    } else {
        None
    };

    if let Some((launch, _)) = &mut managed {
        launch.state.resources = Some(Box::new(resources.clone()));
        launch.publish(state_paths, DaemonPhase::Starting)?;
    }

    tracing::info!(
        listen = %args.listen,
        ui_listen = ?args.ui_listen,
        agy_bin = %maybe_binary_path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none (non-agy provider mode)".to_owned()),
        session_cwd = %isolated_session_cwd.display(),
        agy_client_workspace = ?args.agy_client_workspace,
        default_model = %default_model,
        acp_mode = %acp_mode,
        agy_proxy = agy_proxy
            .as_ref()
            .map(liftgate_types::config::ProxyUrl::redacted_display)
            .as_deref()
            .unwrap_or("none"),
        lg_auto_update = lg_auto_update_enabled,
        agy_auto_update = auto_update_enabled,
        vision_offload = vision_offload_enabled,
        mcp_tool_bridge = mcp_tool_bridge_enabled,
        max_low_cache_records = max_low_cache_records.get(),
        low_cache_threshold_bps = low_cache_threshold_bps.get(),
        low_cache_capture_payload = capture_low_cache_payload,
        capture_full_context,
        max_context_captures = max_context_captures.get(),
        max_context_capture_mib = max_context_capture_mib.get(),
        "starting liftgate"
    );

    let mut workspace_backend = None;
    let live_client = match &maybe_binary_path {
        Some(binary_path) => {
            let config = LiveAcpConfig {
                binary_path: binary_path.clone(),
                extra_args: Vec::new(),
                client_workspace: args.agy_client_workspace == AgyWorkspace::Client,
                session_cwd: isolated_session_cwd.clone(),
                spill_dir: Some(spill_dir.clone()),
                limits,
                agy_proxy: builtin_agy_proxy.clone(),
                auto_update_enabled,
                home: None,
                folder: crate::agy_manager::builtin_session_folder(state_paths),
            };
            // Keep an unused installation available for an explicit request
            // without starting the CLI or reading its live catalog.
            let warm = provider_registry
                .profile(&liftgate_types::provider::ProviderId::agy())
                .is_some_and(|profile| {
                    provider_registry.may_probe_in_background(&profile)
                        || (configured_agy
                            && profile.enabled
                            && provider_registry.active_provider() == profile.id)
                });
            let mut client = if warm {
                LiveAcpClient::spawn_and_init(config).await?
            } else {
                LiveAcpClient::standby(config)
            };
            if args.agy_client_workspace == AgyWorkspace::Auto {
                workspace_backend = Some(Arc::new(Some(client.add_workspace_peer())));
            }
            Some(Arc::new(client))
        }
        None => None,
    };

    let pool = Arc::new(SessionPool::with_resumable_store_path(
        limits,
        state_paths.resumable_sessions_file(),
    ));
    // As much as the idle sessions may hold, which is less on a small machine.
    let conversations = provider_registry.responses();
    conversations.limit_bytes(pool.max_idle_retained_bytes());
    let telemetry = Arc::new(TelemetryHub::with_telemetry_config(TelemetryConfig {
        cache: CacheTelemetryConfig {
            persist_path: Some(state_paths.cache_telemetry_file()),
            settings_path: Some(state_paths.settings_file()),
            max_low_cache_records,
            low_cache_threshold_bps,
            capture_request_details: capture_low_cache_payload,
        },
        tool_calls: ToolCallLimits::default(),
        tool_failures_path: Some(state_paths.tool_failures_file()),
        tool_failure_limits: Default::default(),
        context_capture: ContextCaptureConfig {
            enabled: capture_full_context,
            capture_failures: settings.capture_failed_turns,
            max_records: max_context_captures,
            max_disk: max_context_capture_mib,
            dir: Some(context_capture_dir),
            ..ContextCaptureConfig::default()
        },
        pricing_path: Some(state_paths.model_pricing_file()),
        usage_path: Some(state_paths.usage_ledger_file()),
        quota_samples_path: Some(state_paths.quota_samples_file()),
    }));
    telemetry.set_provider_registry(Arc::clone(&provider_registry));
    {
        // Warm the catalogs of the API and CLI instances the user chose.
        let registry = Arc::clone(&provider_registry);
        tokio::spawn(async move { registry.refresh_http_catalogs(None).await });
    }
    // A public page must not pick up arbitrary assets from the working directory.
    let web_access = args
        .web_origin
        .as_deref()
        .map(|origin| {
            liftgate_web_access::WebAccess::open(state_paths.root(), origin, api_key.as_deref())
        })
        .transpose()?;
    let ui_dist_dir = if web_access.is_some() {
        args.ui_dir
    } else {
        resolve_ui_dist_dir(args.ui_dir)
    };
    let (embedded_ui, full_bundle_embedded) = active_embedded_ui();
    let auth_enabled = api_key.is_some();
    let default_model_str = default_model.as_str().to_owned();
    let acp_mode_str = acp_mode.as_str().to_owned();

    let shutdown_token = std::env::var(ENV_SHUTDOWN_TOKEN)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let (admin_shutdown, mut admin_rx) = match shutdown_token {
        Some(tok) => {
            let (handle, rx) = AdminShutdownHandle::new(Arc::from(tok));
            (Some(handle), Some(rx))
        }
        None => (None, None),
    };

    let mcp_server = match liftgate_server::mcp_bridge::LoopbackMcpServer::bind(
        limits.max_body_bytes(),
        limits.channel_capacity(),
    )
    .await
    {
        Ok(srv) => Some(srv),
        Err(err) => {
            tracing::warn!(
                error = ?err,
                "failed to bind loopback MCP tool bridge listener; falling back to pure XML client tools"
            );
            None
        }
    };

    let backend: Arc<Option<Arc<LiveAcpClient>>> = Arc::new(live_client.clone());
    let factory_binary_fallback = maybe_binary_path.clone();
    let factory_state_root = state_paths.root().to_path_buf();
    let factory_session_cwd = isolated_session_cwd.clone();
    let factory_spill_dir = spill_dir.clone();
    let live_factory: AgyBackendFactory<Option<Arc<LiveAcpClient>>> =
        Arc::new(move |profile, data_dir, proxy| {
            let fallback_bin = factory_binary_fallback.clone();
            let session_cwd = factory_session_cwd.clone();
            let state_root = factory_state_root.clone();
            let spill_dir = factory_spill_dir.clone();
            Box::pin(async move {
                if let Some(ref dir) = data_dir {
                    ensure_instance_dir(dir).map_err(|source| AcpError::SpawnProcess {
                        path: dir.clone(),
                        source,
                    })?;
                }
                let binary_path = profile
                    .command
                    .as_ref()
                    .and_then(|p| resolve_agy_binary(Some(p.clone())))
                    .or(fallback_bin)
                    .or_else(|| resolve_agy_binary(None))
                    .ok_or_else(|| AcpError::SpawnProcess {
                        path: profile
                            .command
                            .clone()
                            .unwrap_or_else(|| PathBuf::from("agy")),
                        source: std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "agy binary not found",
                        ),
                    })?;
                let root = Some(state_root.as_path());
                // An isolated instance runs in its own home, with its own sign-in.
                let home = agy_home(&profile, data_dir.as_deref(), root);
                let folder = agy_session_folder(&profile, data_dir.as_deref(), root);
                let client = LiveAcpClient::spawn_and_init(LiveAcpConfig {
                    binary_path,
                    extra_args: agy_session_args(&profile),
                    client_workspace: false,
                    session_cwd,
                    spill_dir: Some(spill_dir),
                    limits,
                    agy_proxy: proxy,
                    auto_update_enabled: false,
                    home,
                    folder,
                })
                .await?;
                Ok(Arc::new(Some(Arc::new(client))))
            })
        });
    let agy_backends = Arc::new(
        AgyBackendPool::with_factory(Arc::clone(&backend), live_factory)
            .with_client_workspace(workspace_backend)
            .with_default_proxy(builtin_agy_proxy),
    );

    let app_state = AppState {
        backend,
        agy_backends: Arc::clone(&agy_backends),
        pool: Arc::clone(&pool),
        telemetry: Arc::clone(&telemetry),
        config: GatewayRuntimeConfig {
            resources: Some(Arc::new(resources)),
            title_model_file: Some(state_paths.title_model_file()),
            spill_dir: Some(spill_dir),
            settings_path: Some(state_paths.settings_file()),
            default_model: default_model.into(),
            acp_mode,
            api_key,
            limits,
            vision_offload: Arc::new(AtomicBool::new(vision_offload_enabled)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(mcp_tool_bridge_enabled)),
            mcp_server,
            isolated_session_cwd: Some(isolated_session_cwd),
        },
        ui_dist_dir: ui_dist_dir.clone(),
        embedded_ui,
        admin_shutdown,
    };

    let launcher_paths = state_paths.clone();
    let router = build_router_with_launchers(app_state.clone(), move |local_titles| {
        crate::desktop::launcher_storage(&launcher_paths, local_titles)
            .inspect_err(|error| {
                tracing::warn!(%error, "failed to inspect launcher data directories");
            })
            .ok()
    });
    let router = match std::env::current_exe() {
        Ok(program) => liftgate_server::routes::with_assistant_launcher(
            router,
            program,
            state_paths.root().to_path_buf(),
        ),
        Err(error) => {
            tracing::warn!(
                ?error,
                "could not locate the CLI for the dashboard assistant"
            );
            router
        }
    };
    // Dashboard sign-ins run in this gateway, headless, with the CLI's prompts and links on the
    // page and no terminal window on this host.
    let sign_ins = crate::provider_cmd::GatewaySignIns {
        state_paths: state_paths.clone(),
        app: app_state.clone(),
        agy_bin: maybe_binary_path,
        runtime: tokio::runtime::Handle::current(),
    };
    let router =
        liftgate_server::routes::DashboardLogin::install(router, move |launch, running| {
            sign_ins.start(launch, running)
        });
    let local_paths = state_paths.clone();
    let probe_paths = state_paths.clone();
    let router = liftgate_server::routes::with_account_launcher(
        router,
        state_paths.command_prefix(),
        move |client, account| {
            let paths = local_paths.clone();
            async move {
                crate::harness::open_local_app(&paths, client, account.as_ref())
                    .await
                    .is_ok()
            }
        },
        move || {
            let paths = probe_paths.clone();
            async move { crate::harness::local_sign_ins(&paths).await }
        },
    );
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut bg_tasks = JoinSet::new();
    let snapshots = liftgate_server::scheduler::SnapshotWorker::start(
        Arc::clone(&pool),
        Arc::clone(&telemetry),
        Duration::from_millis(liftgate_resource_budget::limits().snapshot_interval_ms),
    );
    let shutdown_telemetry = Arc::clone(&telemetry);
    let shutdown_stop_tx = stop_tx.clone();
    bg_tasks.spawn(async move {
        tokio::select! {
            biased;
            () = wait_admin_shutdown(&mut admin_rx), if admin_rx.is_some() => {
                tracing::info!("received authenticated admin shutdown request");
            }
            () = wait_for_shutdown_signal() => {}
        }
        shutdown_telemetry.signal_shutdown();
        let _ = shutdown_stop_tx.send_replace(true);
    });

    // Only the Antigravity target needs an ACP client. The other updaters run independently.
    let updater = {
        let cli_overrides = crate::auto_update::AutoUpdateCliOverrides {
            lg: if args.no_lg_auto_update {
                Some(false)
            } else {
                args.lg_auto_update
            },
            agy: if args.no_agy_auto_update {
                Some(false)
            } else {
                args.agy_auto_update
            },
        };
        crate::auto_update::scheduled_fleet(
            state_paths.clone(),
            live_client.clone(),
            Arc::clone(&pool),
            Arc::clone(&telemetry),
            cli_overrides,
            stop_tx.clone(),
        )
    };
    bg_tasks.spawn(liftgate_server::scheduler::run(
        app_state.clone(),
        stop_rx.clone(),
        Some(updater),
    ));
    bg_tasks.spawn(liftgate_server::provider_runtime::run_routing_maintenance(
        Arc::clone(&provider_registry),
        stop_rx.clone(),
    ));

    if let Some((launch, ready)) = managed {
        launch.publish(state_paths, DaemonPhase::Ready)?;
        let _ = ready.send(());
    }

    tracing::info!(
        dashboard_url = %format!("http://{}/", args.listen),
        telemetry_url = %format!("http://{}/api/telemetry/snapshot", args.listen),
        openai_responses_url = %format!("http://{}/v1/responses", args.listen),
        anthropic_messages_url = %format!("http://{}/v1/messages", args.listen),
        models_url = %format!("http://{}/v1/models", args.listen),
        ui_disk_override = ui_dist_dir.is_some(),
        ui_embedded_bundle = full_bundle_embedded,
        "gateway listening and ready"
    );

    let listen_url = format_connect_url(args.listen);
    let dash_url = args.web_origin.unwrap_or_else(|| {
        args.ui_listen
            .map_or_else(|| listen_url.clone(), format_connect_url)
    });
    let proxy_banner = agy_proxy
        .as_ref()
        .map(|p| p.redacted_display().into_owned());
    let ready_info = ServeReadyInfo {
        listen_url,
        dashboard_url: dash_url,
        default_model: default_model_str,
        acp_mode: acp_mode_str,
        auth_enabled,
        full_ui_embedded: full_bundle_embedded,
        agy_proxy_display: proxy_banner,
        lg_auto_update: lg_auto_update_enabled,
        agy_auto_update: auto_update_enabled,
        vision_offload: vision_offload_enabled,
        mcp_tool_bridge: mcp_tool_bridge_enabled,
    };
    if let Some(cb) = on_ready {
        cb(&ready_info);
    }

    if let Some(extra_listener) = ui_listener {
        let ui_router = match web_access {
            Some(access) => liftgate_server::routes::protected_dashboard(router.clone(), access),
            None => router.clone(),
        };
        let mut ui_stop_rx = stop_rx.clone();
        bg_tasks.spawn(async move {
            let _ = serve_router(extra_listener, ui_router, async move {
                let _ = ui_stop_rx.wait_for(|&stop| stop).await;
            })
            .await;
        });
    }

    let mut main_stop_rx = stop_rx.clone();
    let serve_fut = serve_router(listener, router, async move {
        let _ = main_stop_rx.wait_for(|&stop| stop).await;
    });
    tokio::pin!(serve_fut);

    let mut drain_stop_rx = stop_rx;
    let serve_res: Result<(), CliError> = tokio::select! {
        biased;
        res = &mut serve_fut => {
            res.map_err(|source| CliError::Serve { source })
        }
        () = async {
            let _ = drain_stop_rx.wait_for(|&stop| stop).await;
            tokio::time::sleep(Duration::from_secs(3)).await;
        } => {
            tracing::info!("graceful HTTP drain budget elapsed; closing remaining connections");
            Ok(())
        }
    };

    bg_tasks.abort_all();
    while bg_tasks.join_next().await.is_some() {}

    tracing::info!("shutting down ACP subprocess tree");
    if let Some(ref client) = live_client {
        client.shutdown().await;
    }
    for extra_backend in agy_backends.drain_all() {
        liftgate_server::agy_instances::ManagedAgyBackend::shutdown(&*extra_backend).await;
    }
    provider_registry.shutdown_chat_runtimes().await;
    provider_registry.responses().flush().await;
    if let Some(worker) = snapshots {
        worker.shutdown().await;
    }
    pool.clear_for_shutdown();
    pool.flush_resumable_sessions().await;
    drop(app_state);

    serve_res
}

async fn wait_admin_shutdown(rx: &mut Option<tokio::sync::watch::Receiver<bool>>) {
    if let Some(r) = rx {
        let _ = r.wait_for(|&stop| stop).await;
    }
}

fn resolve_ui_dist_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return dir
            .join("index.html")
            .is_file()
            .then(|| canonicalize_clean(&dir));
    }

    if !generated::EMBEDDED_UI_ASSETS.is_empty() {
        return None;
    }

    let cwd_candidate = PathBuf::from("web").join("dist");
    if cwd_candidate.join("index.html").is_file() {
        return Some(canonicalize_clean(&cwd_candidate));
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        for ancestor in [exe_dir.to_path_buf(), exe_dir.join("..").join("..")] {
            let candidate = ancestor.join("web").join("dist");
            if candidate.join("index.html").is_file() {
                return Some(canonicalize_clean(&candidate));
            }
        }
    }

    None
}
