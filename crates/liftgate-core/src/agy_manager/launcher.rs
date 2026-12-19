use super::*;

/// Resolved `agy-acp` provider target for `lg agy login [--provider <id>]`.
#[derive(Clone, Debug)]
pub struct AgyProviderLoginTarget {
    pub provider_id: String,
    pub binary_path: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub extra_args: Vec<String>,
    pub proxy: Option<ProxyUrl>,
}

/// Resolves the `agy-acp` provider profile, isolated `--gemini-dir` args, binary, and proxy for `lg agy login`.
fn build_agy_login_target_from_profile(
    reg: &liftgate_server::provider_runtime::ProviderRuntimeRegistry,
    profile: &liftgate_types::provider::ProviderProfileConfig,
    settings: &crate::state::LiftgateSettings,
    explicit_agy_bin: Option<PathBuf>,
    explicit_cli_proxy: Option<Option<ProxyUrl>>,
) -> Result<AgyProviderLoginTarget, CliError> {
    if profile.local_account.is_some() {
        return Err(CliError::ProviderRegistry {
            source: liftgate_server::provider_runtime::ProviderRegistryError::LocalAccountBinding,
        });
    }
    let data_dir = reg.resolved_data_dir(profile);
    // `agy acp --login` here signs in the user's own `agy`: an instance with a sign-in of its
    // own signs in through `lg provider login`, and one without would replace the user's.
    let id = profile.id.as_str().to_owned();
    let root = reg.state_root();
    match liftgate_provider_instances::agy_sign_in(profile, data_dir.as_deref(), root.as_deref()) {
        liftgate_provider_instances::AgySignIn::Shared => {}
        liftgate_provider_instances::AgySignIn::Own(_) => {
            return Err(CliError::AgySignsInOnItsOwn { id });
        }
        liftgate_provider_instances::AgySignIn::Unavailable => {
            return Err(CliError::AgySignInUnavailable { id });
        }
    }
    if let Some(ref dir) = data_dir {
        liftgate_provider_instances::ensure_instance_dir(dir).map_err(|source| {
            CliError::StateIo {
                path: dir.clone(),
                source,
            }
        })?;
    }
    let extra_args = liftgate_provider_instances::build_agy_extra_args(
        profile,
        data_dir.as_deref(),
        root.as_deref(),
    );
    let proxy = match explicit_cli_proxy {
        Some(cli_override) => cli_override,
        None => reg.effective_proxy_for(profile),
    };
    let binary_path = explicit_agy_bin
        .and_then(|p| resolve_effective_agy_bin(Some(p), settings))
        .or_else(|| {
            profile
                .command
                .as_ref()
                .and_then(|p| resolve_effective_agy_bin(Some(p.clone()), settings))
        })
        .or_else(|| resolve_effective_agy_bin(None, settings));
    Ok(AgyProviderLoginTarget {
        provider_id: profile.id.as_str().to_owned(),
        binary_path,
        data_dir,
        extra_args,
        proxy,
    })
}

pub fn resolve_agy_login_target(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    args: &AgyLoginArgs,
) -> Result<AgyProviderLoginTarget, CliError> {
    let settings = state_paths.read_settings()?;
    // `--proxy` replaces the instance's own choice; `AGY_PROXY` replaces the saved default.
    let explicit_cli_proxy = match args.proxy.as_deref() {
        Some(raw) => Some(state_paths.resolve_effective_default_proxy(Some(raw), &settings)?),
        None => None,
    };
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let registry = crate::provider_cmd::load_registry_with_proxy(
        state_paths,
        &liftgate_types::config::ModelId::fallback_primary(),
        env_proxy.as_deref(),
    );

    if let Some(raw_provider) = args
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let id = liftgate_types::provider::ProviderId::try_new(raw_provider).map_err(|source| {
            CliError::InvalidProviderId {
                raw: raw_provider.to_owned(),
                source,
            }
        })?;
        let reg = registry?;
        let profile =
            reg.config_snapshot()
                .get(&id)
                .cloned()
                .ok_or_else(|| CliError::ProviderRegistry {
                    source:
                        liftgate_server::provider_runtime::ProviderRegistryError::UnknownProvider {
                            provider_id: id.as_str().to_owned(),
                        },
                })?;
        if profile.driver != liftgate_types::provider::ProviderDriverKind::AgyAcp {
            return Err(CliError::ProviderDriverMismatch {
                id: id.as_str().to_owned(),
                expected: liftgate_types::provider::ProviderDriverKind::AgyAcp.as_str(),
                actual: profile.driver.as_str(),
            });
        }
        return build_agy_login_target_from_profile(
            &reg,
            &profile,
            &settings,
            explicit_agy_bin,
            explicit_cli_proxy,
        );
    }

    if let Ok(reg) = registry
        && let Some(profile) = reg
            .config_snapshot()
            .get(&liftgate_types::provider::ProviderId::agy())
            .cloned()
        && profile.driver == liftgate_types::provider::ProviderDriverKind::AgyAcp
    {
        return build_agy_login_target_from_profile(
            &reg,
            &profile,
            &settings,
            explicit_agy_bin,
            explicit_cli_proxy,
        );
    }

    let effective_proxy = match explicit_cli_proxy {
        Some(proxy) => proxy,
        None => state_paths.resolve_effective_default_proxy(env_proxy.as_deref(), &settings)?,
    };
    let binary_path = resolve_effective_agy_bin(explicit_agy_bin, &settings);
    Ok(AgyProviderLoginTarget {
        provider_id: liftgate_types::provider::ProviderId::AGY.to_owned(),
        binary_path,
        data_dir: None,
        extra_args: Vec::new(),
        proxy: effective_proxy,
    })
}

pub fn prepare_agy_terminal_spec_with_proxy(
    agy_bin: PathBuf,
    argv: &[OsString],
    effective_proxy: Option<&ProxyUrl>,
    hold_open_on_exit: bool,
) -> TerminalLaunchSpec {
    let mut env_remove: Vec<String> = CLIENT_ENV_VARS_TO_STRIP
        .iter()
        .map(|&k| k.to_owned())
        .collect();
    let merged_no_proxy = merge_loopback_no_proxy(
        std::env::var("NO_PROXY")
            .ok()
            .or_else(|| std::env::var("no_proxy").ok())
            .as_deref(),
    );
    let mut env_set = vec![
        ("NO_PROXY".to_owned(), merged_no_proxy.clone()),
        ("no_proxy".to_owned(), merged_no_proxy),
    ];
    if let Some(px) = effective_proxy {
        for &k in OUTBOUND_PROXY_ENV_KEYS {
            env_set.push((k.to_owned(), px.as_str().to_owned()));
        }
    } else {
        for &k in OUTBOUND_PROXY_ENV_KEYS {
            env_remove.push(k.to_owned());
        }
    }

    TerminalLaunchSpec {
        title: "Liftgate · Antigravity CLI".to_owned(),
        program: agy_bin,
        args: argv.to_vec(),
        cwd: std::env::current_dir().ok(),
        env_set,
        env_remove,
        cleanup_files: Vec::new(),
        hold_open_on_exit,
    }
}

pub fn prepare_agy_terminal_spec(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    argv: &[OsString],
    proxy_override: Option<&str>,
    hold_open_on_exit: bool,
) -> Result<TerminalLaunchSpec, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy = state_paths
        .resolve_effective_default_proxy(proxy_override.or(env_proxy.as_deref()), &settings)?;
    let agy_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;

    Ok(prepare_agy_terminal_spec_with_proxy(
        agy_bin,
        argv,
        effective_proxy.as_ref(),
        hold_open_on_exit,
    ))
}

pub async fn launch_agy_login_in_terminal(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    args: &AgyLoginArgs,
) -> Result<PathBuf, CliError> {
    let target = resolve_agy_login_target(state_paths, explicit_agy_bin, args)?;
    let agy_bin = match target.binary_path {
        Some(found) => found,
        None if args.install => {
            execute_agy_install(
                state_paths,
                &AgyInstallArgs {
                    proxy: args.proxy.clone(),
                    ..AgyInstallArgs::default()
                },
            )
            .await?
            .binary_path
        }
        None => return Err(CliError::AgyBinaryNotFound),
    };

    let mut argv = vec![OsString::from("acp"), OsString::from("--login")];
    argv.extend(target.extra_args.into_iter().map(OsString::from));
    let spec =
        prepare_agy_terminal_spec_with_proxy(agy_bin.clone(), &argv, target.proxy.as_ref(), true);
    spawn_in_system_terminal(state_paths, &spec)?;
    Ok(agy_bin)
}

#[derive(Clone, Debug, Serialize)]
pub struct AgyCapturedOutput {
    pub exit_ok: bool,
    pub stdout: String,
    pub stderr: String,
    pub binary_path: PathBuf,
}

fn check_agy_command(argv: &[OsString]) -> Result<(), CliError> {
    let policy = liftgate_resource_budget::limits();
    if (!policy.agy_usage
        && argv
            .first()
            .is_some_and(|arg| arg == "usage" || arg == "models"))
        || (!policy.process_per_session
            && argv
                .iter()
                .any(|arg| arg == "--process-per-session" || arg == "--process-per-session=true"))
    {
        return Err(CliError::AgyMultiProcess);
    }
    Ok(())
}

pub async fn run_agy_captured(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    argv: &[OsString],
    max_wait: Duration,
) -> Result<AgyCapturedOutput, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(env_proxy.as_deref(), &settings)?;
    let agy_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;

    check_agy_command(argv)?;
    let _slot =
        liftgate_resource_budget::WorkerPermit::acquire().map_err(|_| CliError::AgyMemoryBusy)?;
    let mut cmd = Command::new(&agy_bin);
    cmd.args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Ok(cwd) = std::env::current_dir() {
        cmd.current_dir(cwd);
    }
    configure_acp_child_env(&mut cmd, effective_proxy.as_ref());
    suppress_windows_console(&mut cmd);

    match run_command_bounded(&mut cmd, max_wait).await {
        Ok((exit_ok, stdout, stderr)) => Ok(AgyCapturedOutput {
            exit_ok,
            stdout,
            stderr,
            binary_path: agy_bin,
        }),
        Err(err) => Ok(AgyCapturedOutput {
            exit_ok: false,
            stdout: String::new(),
            stderr: format_error_chain(&err),
            binary_path: agy_bin,
        }),
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AgyAutoUpdateOutcome {
    pub updated: bool,
    pub agy_auto_update: bool,
    pub daemon_restarted: bool,
    pub settings_file: PathBuf,
}

pub async fn execute_agy_auto_update(
    state_paths: &StatePaths,
    args: &AgyAutoUpdateArgs,
) -> Result<AgyAutoUpdateOutcome, CliError> {
    let mutated = !matches!(args.mode, AutoUpdateToggle::Status);
    let mut changed = false;
    let settings = if mutated {
        state_paths.update_settings(|s| {
            let enable = matches!(args.mode, AutoUpdateToggle::On);
            changed = s.agy_auto_update != enable;
            s.agy_auto_update = enable;
            Ok(())
        })?
    } else {
        state_paths.read_settings()?
    };
    let mut daemon_restarted = false;
    if changed
        && !args.no_restart
        && let Some(d) = state_paths.read_daemon()?
        && daemon::is_pid_alive(d.pid)
    {
        let _ = daemon::restart_daemon(state_paths, RestartArgs::default()).await?;
        daemon_restarted = true;
    }

    Ok(AgyAutoUpdateOutcome {
        updated: mutated,
        agy_auto_update: settings.agy_auto_update,
        daemon_restarted,
        settings_file: state_paths.settings_file(),
    })
}

pub async fn run_agy_passthrough(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    argv: &[OsString],
) -> Result<i32, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy =
        state_paths.resolve_effective_default_proxy(env_proxy.as_deref(), &settings)?;
    let agy_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;
    if !liftgate_resource_budget::limits().agy_usage && matches!(argv, [arg] if arg == "models") {
        let models =
            probe::small_host_models(state_paths, &agy_bin, effective_proxy.as_ref()).await?;
        if models.is_empty() {
            return Err(CliError::AgyUsageNoAnswer);
        }
        for model in models {
            println!("{}\t{}", model.model_id, model.name);
        }
        return Ok(0);
    }
    spawn_interactive_agy(&agy_bin, argv, effective_proxy.as_ref()).await
}

/// Ask only this installation's running local daemon to release an idle
/// worker before the terminal takes the Linux user-wide process slot.
pub async fn prepare_local_agy_login(paths: &StatePaths) -> Result<(), CliError> {
    if liftgate_resource_budget::limits().max_workers > 0
        && let Some(daemon) = paths.read_daemon()?
        && daemon.listen.ip().is_loopback()
        && !daemon.shutdown_token.is_empty()
        && !daemon.phase.is_starting()
        && daemon::registration::owns_process(paths, &daemon)?
    {
        GatewayClient::new(daemon.listen, None)
            .prepare_agy_login(&daemon.shutdown_token)
            .await?;
    }
    Ok(())
}

/// Runs `agy` in this terminal with the user's own state.
pub async fn spawn_interactive_agy(
    agy_bin: &Path,
    argv: &[OsString],
    proxy: Option<&ProxyUrl>,
) -> Result<i32, CliError> {
    Ok(run_interactive_agy(agy_bin, argv, proxy, None, None)
        .await?
        .unwrap_or(1))
}

/// How often a running interactive sign-in is asked whether to stop.
const STOP_POLL: Duration = Duration::from_millis(500);

/// Waits for `child`, or kills it and answers `None` once `stop` says so.
pub async fn wait_or_stop(
    child: &mut tokio::process::Child,
    stop: impl Fn() -> bool,
) -> io::Result<Option<std::process::ExitStatus>> {
    loop {
        tokio::select! {
            status = child.wait() => return status.map(Some),
            () = tokio::time::sleep(STOP_POLL) => {
                if stop() {
                    child.kill().await?;
                    return Ok(None);
                }
            }
        }
    }
}

/// Runs `agy` in this terminal: its exit code, or `None` when `stop` stopped it.
pub async fn run_interactive_agy(
    agy_bin: &Path,
    argv: &[OsString],
    proxy: Option<&ProxyUrl>,
    home: Option<&liftgate_provider_instances::AgyHome>,
    stop: Option<&(dyn Fn() -> bool + Sync)>,
) -> Result<Option<i32>, CliError> {
    if let Some(home) = home {
        prepare_agy_home(home).await?;
    }
    check_agy_command(argv)?;
    let _slot =
        liftgate_resource_budget::WorkerPermit::acquire().map_err(|_| CliError::AgyMemoryBusy)?;
    let mut cmd = Command::new(agy_bin);
    cmd.args(argv)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Ok(cwd) = std::env::current_dir() {
        cmd.current_dir(cwd);
    }
    configure_agy_env(&mut cmd, proxy, home);
    cmd.kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|source| CliError::HarnessSpawn {
        tool: "agy",
        path: agy_bin.to_path_buf(),
        source,
    })?;

    let mut sig_tasks = JoinSet::new();
    sig_tasks.spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });

    let status = match stop {
        Some(stop) => wait_or_stop(&mut child, stop).await,
        None => child.wait().await.map(Some),
    };
    let status = status.map_err(|source| CliError::HarnessSpawn {
        tool: "agy",
        path: agy_bin.to_path_buf(),
        source,
    })?;
    Ok(status.map(|status| status.code().unwrap_or(1)))
}
