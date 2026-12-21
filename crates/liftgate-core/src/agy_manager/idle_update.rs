use super::*;

// ============================================================================
// Gateway Idle `agy` Auto-Updater Background Task
// ============================================================================

#[derive(Clone, Debug)]
pub(crate) struct IdleAutoUpdateOptions {
    pub initial_delay: Duration,
    pub check_interval: Duration,
    pub defer_retry: Duration,
    pub empty_pool_cooldown_ms: u64,
    pub warm_pool_cooldown_ms: u64,
    pub manifest_base_url: Option<String>,
}

impl IdleAutoUpdateOptions {
    fn from_env() -> Self {
        Self {
            initial_delay: env_duration_secs(
                "LIFTGATE_AGY_UPDATE_INITIAL_DELAY_SECS",
                DEFAULT_AUTO_UPDATE_INITIAL_DELAY_SECS,
            ),
            check_interval: env_duration_secs(
                "LIFTGATE_AGY_UPDATE_INTERVAL_SECS",
                DEFAULT_AUTO_UPDATE_CHECK_INTERVAL_SECS,
            ),
            defer_retry: env_duration_secs(
                "LIFTGATE_AGY_UPDATE_DEFER_SECS",
                DEFAULT_AUTO_UPDATE_DEFER_RETRY_SECS,
            ),
            empty_pool_cooldown_ms: env_u64_ms(
                "LIFTGATE_AGY_IDLE_EMPTY_COOLDOWN_MS",
                DEFAULT_IDLE_QUIET_EMPTY_POOL_MS,
            ),
            warm_pool_cooldown_ms: env_u64_ms(
                "LIFTGATE_AGY_IDLE_WARM_COOLDOWN_MS",
                DEFAULT_IDLE_QUIET_WARM_POOL_MS,
            ),
            manifest_base_url: std::env::var("LIFTGATE_AGY_MANIFEST_BASE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
        }
    }
}

/// Periodically checks the official Antigravity CLI manifest in the background and hot-swaps
/// `agy` when a newer build is published AND the gateway is completely idle.
pub async fn run_idle_agy_auto_updater(
    state_paths: StatePaths,
    live_client: Arc<LiveAcpClient>,
    pool: Arc<SessionPool>,
    telemetry: Arc<TelemetryHub>,
    stop_rx: watch::Receiver<bool>,
) {
    run_idle_agy_auto_updater_with_options(
        state_paths,
        live_client,
        pool,
        telemetry,
        stop_rx,
        IdleAutoUpdateOptions::from_env(),
    )
    .await;
}

pub(crate) async fn run_idle_agy_auto_updater_with_options(
    state_paths: StatePaths,
    live_client: Arc<LiveAcpClient>,
    pool: Arc<SessionPool>,
    telemetry: Arc<TelemetryHub>,
    mut stop_rx: watch::Receiver<bool>,
    opts: IdleAutoUpdateOptions,
) {
    if !liftgate_resource_budget::limits().version_probes {
        live_client.record_auto_update_check(
            None,
            Some("Background version probes are off in resource settings".to_owned()),
        );
        return;
    }
    let Ok(platform_slug) = detect_agy_platform_slug() else {
        live_client.record_auto_update_check(
            None,
            Some("auto-update skipped: unsupported OS/arch".to_owned()),
        );
        return;
    };

    if sleep_or_stop(&mut stop_rx, opts.initial_delay).await {
        return;
    }

    let mut pending_manifest: Option<AgyManifest> = None;

    loop {
        if *stop_rx.borrow() {
            return;
        }

        let proxy = agy_download_proxy(&telemetry);
        let bin_path = live_client.binary_path().to_path_buf();

        let manifest_opt = if let Some(cached) = pending_manifest.clone() {
            Some(cached)
        } else {
            match fetch_agy_manifest(
                opts.manifest_base_url.as_deref(),
                platform_slug,
                proxy.as_ref(),
            )
            .await
            {
                Ok(m) => Some(m),
                Err(err) => {
                    tracing::debug!(error = %err, "periodic `agy` manifest check failed; will retry later");
                    live_client.record_auto_update_check(None, Some(format!("check error: {err}")));
                    telemetry.notify_change();
                    None
                }
            }
        };

        let mut next_sleep = opts.check_interval;

        if let Some(manifest) = manifest_opt {
            let current_ver = match live_client.current_agent_version() {
                Some(v) if !v.trim().is_empty() => Some(v),
                _ => probe_agy_version(&bin_path, proxy.as_ref()).await,
            };

            let newer = match &current_ver {
                Some(cur) => match (SemVer::parse(cur), SemVer::parse(&manifest.version)) {
                    (Some(c), Some(l)) => l > c,
                    _ => *cur != manifest.version,
                },
                None => false,
            };

            if !newer {
                pending_manifest = None;
                live_client.record_auto_update_check(
                    Some(manifest.version),
                    Some("up to date".to_owned()),
                );
                telemetry.notify_change();
            } else if !is_gateway_idle_for_update(&live_client, &pool, &telemetry, &opts) {
                tracing::info!(
                    current = ?current_ver,
                    target = %manifest.version,
                    "newer `agy` version detected; deferring auto-update until gateway is idle"
                );
                live_client.record_auto_update_check(
                    Some(manifest.version.clone()),
                    Some(format!(
                        "v{} ready; waiting for gateway idle window",
                        manifest.version
                    )),
                );
                telemetry.notify_change();
                pending_manifest = Some(manifest);
                next_sleep = opts.defer_retry;
            } else {
                let prev_str = current_ver.unwrap_or_else(|| "unknown".to_owned());
                match apply_idle_agy_hot_update(
                    &state_paths,
                    &live_client,
                    &pool,
                    &telemetry,
                    &prev_str,
                    &manifest,
                    &opts,
                )
                .await
                {
                    Ok(true) => {
                        tracing::info!(
                            from = %prev_str,
                            to = %manifest.version,
                            "automatically updated `agy` CLI while gateway was idle"
                        );
                        telemetry.notify_change();
                        pending_manifest = None;
                        if let Some(parent) = bin_path.parent() {
                            sweep_agy_backups_in_dir(parent);
                        }
                    }
                    Ok(false) => {
                        // Activity arrived mid-staging; retry on next idle check.
                        pending_manifest = Some(manifest);
                        next_sleep = opts.defer_retry;
                    }
                    Err(CliError::Upgrade(liftgate_upgrade::Error::PermissionDenied {
                        path,
                        ..
                    })) => {
                        tracing::warn!(
                            path = %path.display(),
                            target = %manifest.version,
                            "cannot auto-update `agy` in read-only directory; run `lg agy update` with appropriate permissions"
                        );
                        live_client.record_auto_update_check(
                            Some(manifest.version),
                            Some(format!(
                                "permission denied writing {}; run `lg agy update`",
                                path.display()
                            )),
                        );
                        telemetry.notify_change();
                        pending_manifest = None;
                    }
                    Err(err) => {
                        let detail = err.display_chain();
                        tracing::warn!(error = %detail, "idle `agy` auto-update attempt failed");
                        live_client.record_auto_update_check(
                            Some(manifest.version),
                            Some(format!("update failed: {detail}")),
                        );
                        telemetry.notify_change();
                        pending_manifest = None;
                    }
                }
            }
        }

        if sleep_or_stop(&mut stop_rx, next_sleep).await {
            return;
        }
    }
}

/// The proxy `agy` updates download through: the one the built-in `agy` instance runs with.
pub(crate) fn agy_download_proxy(telemetry: &TelemetryHub) -> Option<ProxyUrl> {
    let registry = telemetry.provider_registry();
    match registry.profile(&liftgate_types::provider::ProviderId::agy()) {
        Some(agy) => registry.effective_proxy_for(&agy),
        None => registry.default_proxy(),
    }
}

async fn apply_idle_agy_hot_update(
    state_paths: &StatePaths,
    live_client: &Arc<LiveAcpClient>,
    pool: &Arc<SessionPool>,
    telemetry: &Arc<TelemetryHub>,
    previous_version: &str,
    manifest: &AgyManifest,
    opts: &IdleAutoUpdateOptions,
) -> Result<bool, CliError> {
    let client_ref = Arc::clone(live_client);
    let pool_ref = Arc::clone(pool);
    let telemetry_ref = Arc::clone(telemetry);
    let opts_ref = opts.clone();
    let proxy = agy_download_proxy(telemetry);
    apply_idle_agy_hot_update_if_idle(
        state_paths,
        live_client,
        pool,
        previous_version,
        manifest,
        proxy.as_ref(),
        move || is_gateway_idle_for_update(&client_ref, &pool_ref, &telemetry_ref, &opts_ref),
    )
    .await
}

pub(crate) async fn apply_idle_agy_hot_update_if_idle<F>(
    state_paths: &StatePaths,
    live_client: &Arc<LiveAcpClient>,
    pool: &Arc<SessionPool>,
    previous_version: &str,
    manifest: &AgyManifest,
    download_proxy: Option<&ProxyUrl>,
    is_idle: F,
) -> Result<bool, CliError>
where
    F: Fn() -> bool,
{
    let stage = StageDirGuard::create(state_paths, "agy-auto-stage")?;
    let staged_bin =
        download_and_verify_agy_staged(manifest, &stage.path, download_proxy, None).await?;

    let auto_update_record = Some((
        previous_version.to_owned(),
        manifest.version.clone(),
        Some(format!(
            "auto-updated v{previous_version} -> v{}",
            manifest.version
        )),
    ));
    let swapped = live_client
        .hot_swap_binary_when_idle(pool, auto_update_record, is_idle, move |target_bin| {
            install_staged_agy_binary(&staged_bin, target_bin)
        })
        .await
        .map_err(|err| match err {
            liftgate_server::error::AcpError::SpawnProcess { path, source }
                if source.kind() == io::ErrorKind::PermissionDenied =>
            {
                CliError::Upgrade(liftgate_upgrade::Error::PermissionDenied { path, source })
            }
            other => CliError::AcpInit { source: other },
        })?;

    Ok(swapped.is_some())
}

fn is_gateway_idle_for_update(
    live_client: &LiveAcpClient,
    pool: &SessionPool,
    telemetry: &TelemetryHub,
    opts: &IdleAutoUpdateOptions,
) -> bool {
    let (metrics, _, _, _) = telemetry.snapshot_tasks();
    if metrics.active_requests > 0 {
        return false;
    }
    if live_client.active_activity_counts() != (0, 0) {
        return false;
    }
    let (active_leases, idle_sessions) = pool.idle_and_active_counts();
    if active_leases > 0 || pool.suspended_count() > 0 {
        return false;
    }
    let quiet_required_ms = if idle_sessions == 0 {
        opts.empty_pool_cooldown_ms
    } else {
        opts.warm_pool_cooldown_ms
    };
    now_unix_ms().saturating_sub(pool.last_activity_unix_ms()) >= quiet_required_ms
}

fn env_duration_secs(key: &str, default_secs: u64) -> Duration {
    let secs = std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_secs);
    Duration::from_secs(secs.max(1))
}

fn env_u64_ms(key: &str, default_ms: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_ms)
}

async fn sleep_or_stop(stop_rx: &mut watch::Receiver<bool>, duration: Duration) -> bool {
    if *stop_rx.borrow() {
        return true;
    }
    tokio::select! {
        biased;
        _ = stop_rx.wait_for(|&stop| stop) => return true,
        () = tokio::time::sleep(duration) => {}
    }
    *stop_rx.borrow()
}

/// Quick summary of local `agy` presence and version for `lg status` / `lg` cockpit.
#[derive(Clone, Debug)]
pub struct LocalAgySummary {
    pub binary_path: Option<PathBuf>,
    pub version: Option<String>,
    pub proxy: Option<ProxyUrl>,
    pub auto_update_enabled: bool,
}

pub async fn quick_local_agy_summary(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
) -> LocalAgySummary {
    let settings = state_paths.read_settings().unwrap_or_default();
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let proxy = state_paths
        .resolve_effective_default_proxy(env_proxy.as_deref(), &settings)
        .ok()
        .flatten();
    let binary_path = resolve_effective_agy_bin(explicit_agy_bin, &settings);
    let version = match &binary_path {
        Some(p) if liftgate_resource_budget::limits().version_probes => {
            probe_agy_version(p, proxy.as_ref()).await
        }
        Some(_) | None => None,
    };
    LocalAgySummary {
        binary_path,
        version,
        proxy,
        auto_update_enabled: settings.agy_auto_update,
    }
}
