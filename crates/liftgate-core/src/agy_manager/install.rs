use super::*;

// ============================================================================
// `lg agy` Structured Headless Control Plane
// ============================================================================

#[derive(Clone, Debug, Serialize)]
pub struct AgyStatusReport {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub auth_status: AgyAuthStatus,
    pub effective_proxy: Option<ProxyUrl>,
    pub auto_update_enabled: bool,
    pub live_telemetry: Option<GatewayTelemetrySnapshot>,
}

pub async fn inspect_agy_status(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    args: &AgyStatusArgs,
) -> Result<AgyStatusReport, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(env_proxy.as_deref(), &settings)?;
    let resolved_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings);

    let latest_manifest = if args.offline {
        None
    } else if let Ok(slug) = detect_agy_platform_slug() {
        timeout(
            Duration::from_secs(5),
            fetch_agy_manifest(None, slug, effective_proxy.as_ref()),
        )
        .await
        .ok()
        .and_then(Result::ok)
    } else {
        None
    };

    let auth_status = match (&resolved_bin, args.no_auth_check) {
        (None, _) => AgyAuthStatus::NotInstalled,
        (Some(_), true) => AgyAuthStatus::Skipped,
        (Some(bin_path), false) => {
            probe_agy_auth(state_paths, bin_path, effective_proxy.as_ref()).await
        }
    };

    let daemon = state_paths.read_daemon().ok().flatten();
    let live_telemetry = if let Some(d) = &daemon
        && daemon::is_pid_alive(d.pid)
    {
        let client = GatewayClient::new(d.listen, d.api_key.clone());
        client.fetch_telemetry().await.ok()
    } else {
        None
    };

    let installed_version = match &resolved_bin {
        Some(path) if liftgate_resource_budget::limits().version_probes => {
            probe_agy_version(path, effective_proxy.as_ref()).await
        }
        Some(path) => live_telemetry
            .as_ref()
            .map(|snapshot| &snapshot.acp_process)
            .filter(|process| {
                canonicalize_clean(Path::new(&process.binary_path)) == canonicalize_clean(path)
            })
            .and_then(|process| process.agent_version.clone()),
        None => None,
    };
    let update_available = match (&installed_version, &latest_manifest) {
        (Some(cur), Some(m)) => match (SemVer::parse(cur), SemVer::parse(&m.version)) {
            (Some(c), Some(l)) => l > c,
            _ => m.version != *cur,
        },
        _ => false,
    };

    Ok(AgyStatusReport {
        installed: resolved_bin.is_some(),
        binary_path: resolved_bin,
        version: installed_version,
        latest_version: latest_manifest.map(|m| m.version),
        update_available,
        auth_status,
        effective_proxy,
        auto_update_enabled: settings.agy_auto_update,
        live_telemetry,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgyInstallStatus {
    Checked,
    AlreadyInstalled,
    Installed,
}

#[derive(Clone, Debug, Serialize)]
pub struct AgyInstallOutcome {
    pub status: AgyInstallStatus,
    pub platform: String,
    pub installed: bool,
    pub previous_version: Option<String>,
    pub version: String,
    pub sha512: String,
    pub binary_path: PathBuf,
    pub target_path: PathBuf,
    pub up_to_date: bool,
    pub dir_in_path: bool,
    pub daemon_restarted: bool,
}

pub async fn execute_agy_install(
    state_paths: &StatePaths,
    args: &AgyInstallArgs,
) -> Result<AgyInstallOutcome, CliError> {
    execute_agy_install_with_progress(state_paths, args, None).await
}

pub async fn execute_agy_install_with_progress(
    state_paths: &StatePaths,
    args: &AgyInstallArgs,
    progress: Option<watch::Sender<TransferProgress>>,
) -> Result<AgyInstallOutcome, CliError> {
    let progress_tx = progress.as_ref();
    let settings = state_paths.read_settings()?;
    let cli_proxy = args
        .proxy
        .clone()
        .or_else(|| std::env::var("AGY_PROXY").ok());
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(cli_proxy.as_deref(), &settings)?;
    let platform_slug = detect_agy_platform_slug()?;

    let target_dir = match &args.dir {
        Some(custom) => custom.clone(),
        None => default_agy_install_dir()?,
    };
    let target_bin = target_dir.join(agy_binary_filename());
    let existing_bin = if target_bin.is_file() {
        Some(canonicalize_clean(&target_bin))
    } else {
        resolve_effective_agy_bin(None, &settings)
    };
    let current_ver = match &existing_bin {
        Some(p) => probe_agy_version(p, effective_proxy.as_ref()).await,
        None => None,
    };

    emit_progress(
        progress_tx,
        TransferProgress::checking(format!(
            "Fetching official Antigravity manifest ({platform_slug})…"
        )),
    );
    let manifest = fetch_agy_manifest(
        args.manifest_base_url.as_deref(),
        platform_slug,
        effective_proxy.as_ref(),
    )
    .await?;

    let already_up_to_date = args.dir.is_none()
        && existing_bin.is_some()
        && current_ver.as_deref().is_some_and(|cur| {
            match (SemVer::parse(cur), SemVer::parse(&manifest.version)) {
                (Some(c), Some(l)) => c >= l,
                _ => cur == manifest.version,
            }
        });

    if args.check {
        let installed = existing_bin.is_some();
        let binary_path = existing_bin.unwrap_or_else(|| target_bin.clone());
        let dir_in_path = binary_path.parent().is_some_and(|dir| {
            split_expanded_path_var()
                .into_iter()
                .any(|p| canonicalize_clean(&p) == canonicalize_clean(dir))
        });
        return Ok(AgyInstallOutcome {
            status: AgyInstallStatus::Checked,
            platform: platform_slug.to_owned(),
            installed,
            previous_version: current_ver,
            version: manifest.version,
            sha512: manifest.sha512,
            binary_path,
            target_path: target_bin,
            up_to_date: already_up_to_date,
            dir_in_path,
            daemon_restarted: false,
        });
    }

    if already_up_to_date
        && !args.force
        && let Some(existing_path) = existing_bin
    {
        let dir_in_path = existing_path.parent().is_some_and(|dir| {
            split_expanded_path_var()
                .into_iter()
                .any(|p| canonicalize_clean(&p) == canonicalize_clean(dir))
        });
        let version = current_ver.clone().unwrap_or(manifest.version);
        return Ok(AgyInstallOutcome {
            status: AgyInstallStatus::AlreadyInstalled,
            platform: platform_slug.to_owned(),
            installed: true,
            previous_version: current_ver,
            version,
            sha512: manifest.sha512,
            binary_path: existing_path,
            target_path: target_bin,
            up_to_date: true,
            dir_in_path,
            daemon_restarted: false,
        });
    }

    let install_dest = if args.dir.is_some() {
        target_bin.clone()
    } else {
        existing_bin.unwrap_or_else(|| target_bin.clone())
    };

    let stage = StageDirGuard::create(state_paths, "agy-install-stage")?;
    let staged_bin = download_and_verify_agy_staged(
        &manifest,
        &stage.path,
        effective_proxy.as_ref(),
        progress_tx,
    )
    .await?;

    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Installing,
            format!("Installing `agy` v{} & updating gateway…", manifest.version),
            Some(asset_name_from_url(&manifest.url)),
            Some(format!("v{}", manifest.version)),
        ),
    );
    // If a managed background daemon is running on the binary we're replacing, stop it cleanly first.
    let was_daemon_running = if let Some(d) = state_paths.read_daemon()?
        && daemon::is_pid_alive(d.pid)
    {
        let _ = daemon::stop_daemon(state_paths).await?;
        true
    } else {
        false
    };

    let swap_guard = install_staged_agy_binary(&staged_bin, &install_dest)
        .map_err(|e| map_install_io_error(&install_dest, e))?;
    swap_guard.commit();
    let clean_installed = canonicalize_clean(&install_dest);

    // Run official `agy install` PATH setup (absorbing non-fatal shell profile warnings).
    if !args.skip_path {
        let mut setup_cmd = Command::new(&clean_installed);
        setup_cmd.arg("install").arg("--skip-aliases");
        if let Some(custom_dir) = &args.dir {
            setup_cmd.arg("--dir").arg(custom_dir);
        }
        setup_cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_acp_child_env(&mut setup_cmd, effective_proxy.as_ref());
        suppress_windows_console(&mut setup_cmd);
        let _ = timeout(Duration::from_secs(10), setup_cmd.status()).await;
    }

    // Persist custom `agy_bin` in `settings.json` so `lg` locates it immediately even before shell restart.
    state_paths.update_settings(|settings| {
        settings.agy_bin = Some(clean_installed.clone());
        Ok(())
    })?;

    if was_daemon_running {
        let _ = daemon::restart_daemon(state_paths, RestartArgs::default()).await?;
    }

    let dir_in_path = clean_installed.parent().is_some_and(|dir| {
        split_expanded_path_var()
            .into_iter()
            .any(|p| canonicalize_clean(&p) == canonicalize_clean(dir))
    });
    Ok(AgyInstallOutcome {
        status: AgyInstallStatus::Installed,
        platform: platform_slug.to_owned(),
        installed: true,
        previous_version: current_ver,
        version: manifest.version,
        sha512: manifest.sha512,
        binary_path: clean_installed,
        target_path: target_bin,
        up_to_date: true,
        dir_in_path,
        daemon_restarted: was_daemon_running,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgyUpdateStatus {
    UpdateAvailable,
    UpToDate,
    Updated,
    InstalledFresh,
}

#[derive(Clone, Debug, Serialize)]
pub struct AgyUpdateOutcome {
    pub status: AgyUpdateStatus,
    pub previous_version: Option<String>,
    pub latest_version: String,
    pub update_available: bool,
    pub sha512: String,
    pub binary_path: PathBuf,
    pub daemon_restarted: bool,
}

pub async fn execute_agy_update(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    args: &AgyUpdateArgs,
) -> Result<AgyUpdateOutcome, CliError> {
    execute_agy_update_with_progress(state_paths, explicit_agy_bin, args, None).await
}

pub async fn execute_agy_update_with_progress(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    args: &AgyUpdateArgs,
    progress: Option<watch::Sender<TransferProgress>>,
) -> Result<AgyUpdateOutcome, CliError> {
    let progress_tx = progress.as_ref();
    let settings = state_paths.read_settings()?;
    let cli_proxy = args
        .proxy
        .clone()
        .or_else(|| std::env::var("AGY_PROXY").ok());
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(cli_proxy.as_deref(), &settings)?;

    let Some(target_bin) = resolve_effective_agy_bin(explicit_agy_bin, &settings) else {
        if args.check {
            return Err(CliError::AgyBinaryNotFound);
        }
        let inst = execute_agy_install_with_progress(
            state_paths,
            &AgyInstallArgs {
                check: false,
                force: args.force,
                dir: None,
                proxy: args.proxy.clone(),
                skip_path: false,
                manifest_base_url: args.manifest_base_url.clone(),
            },
            progress,
        )
        .await?;
        return Ok(AgyUpdateOutcome {
            status: AgyUpdateStatus::InstalledFresh,
            previous_version: inst.previous_version,
            latest_version: inst.version,
            update_available: false,
            sha512: inst.sha512,
            binary_path: inst.binary_path,
            daemon_restarted: inst.daemon_restarted,
        });
    };

    let platform_slug = detect_agy_platform_slug()?;
    let current_ver = probe_agy_version(&target_bin, effective_proxy.as_ref()).await;
    emit_progress(
        progress_tx,
        TransferProgress::checking(format!(
            "Checking official Antigravity manifest ({platform_slug})…"
        )),
    );
    let manifest = fetch_agy_manifest(
        args.manifest_base_url.as_deref(),
        platform_slug,
        effective_proxy.as_ref(),
    )
    .await?;

    let update_available = match &current_ver {
        Some(cur) => match (SemVer::parse(cur), SemVer::parse(&manifest.version)) {
            (Some(c), Some(l)) => l > c,
            _ => *cur != manifest.version,
        },
        None => true,
    };

    if args.check || (!update_available && !args.force) {
        return Ok(AgyUpdateOutcome {
            status: if update_available {
                AgyUpdateStatus::UpdateAvailable
            } else {
                AgyUpdateStatus::UpToDate
            },
            previous_version: current_ver,
            latest_version: manifest.version,
            update_available,
            sha512: manifest.sha512,
            binary_path: target_bin,
            daemon_restarted: false,
        });
    }

    let stage = StageDirGuard::create(state_paths, "agy-update-stage")?;
    let staged_bin = download_and_verify_agy_staged(
        &manifest,
        &stage.path,
        effective_proxy.as_ref(),
        progress_tx,
    )
    .await?;

    emit_progress(
        progress_tx,
        TransferProgress::stage(
            TransferStage::Installing,
            format!(
                "Installing `agy` v{} & restarting gateway…",
                manifest.version
            ),
            Some(asset_name_from_url(&manifest.url)),
            Some(format!("v{}", manifest.version)),
        ),
    );
    let should_restart_daemon = !args.no_restart
        && state_paths
            .read_daemon()?
            .is_some_and(|d| daemon::is_pid_alive(d.pid));
    if should_restart_daemon {
        let _ = daemon::stop_daemon(state_paths).await?;
    }

    let swap_guard = install_staged_agy_binary(&staged_bin, &target_bin)
        .map_err(|e| map_install_io_error(&target_bin, e))?;
    swap_guard.commit();

    state_paths.update_settings(|settings| {
        settings.agy_bin = Some(canonicalize_clean(&target_bin));
        Ok(())
    })?;

    if should_restart_daemon {
        let _ = daemon::restart_daemon(state_paths, RestartArgs::default()).await?;
    }

    Ok(AgyUpdateOutcome {
        status: AgyUpdateStatus::Updated,
        previous_version: current_ver,
        latest_version: manifest.version,
        update_available: false,
        sha512: manifest.sha512,
        binary_path: target_bin,
        daemon_restarted: should_restart_daemon,
    })
}
