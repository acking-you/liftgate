use super::*;

pub fn prepare_agy_terminal_spec(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    argv: &[OsString],
    proxy_override: Option<&str>,
    hold_open_on_exit: bool,
) -> Result<TerminalLaunchSpec, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy =
        resolve_effective_agy_proxy(proxy_override.or(env_proxy.as_deref()), &settings)?;
    let agy_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;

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
    if let Some(px) = &effective_proxy {
        for &k in OUTBOUND_PROXY_ENV_KEYS {
            env_set.push((k.to_owned(), px.as_str().to_owned()));
        }
    } else {
        for &k in OUTBOUND_PROXY_ENV_KEYS {
            env_remove.push(k.to_owned());
        }
    }

    Ok(TerminalLaunchSpec {
        title: "Liftgate · Antigravity CLI".to_owned(),
        program: agy_bin,
        args: argv.to_vec(),
        cwd: std::env::current_dir().ok(),
        env_set,
        env_remove,
        cleanup_files: Vec::new(),
        hold_open_on_exit,
    })
}

pub async fn launch_agy_login_in_terminal(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    args: &AgyLoginArgs,
) -> Result<PathBuf, CliError> {
    let settings = state_paths.read_settings()?;
    let agy_bin = match resolve_effective_agy_bin(explicit_agy_bin, &settings) {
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

    let spec = prepare_agy_terminal_spec(
        state_paths,
        Some(agy_bin.clone()),
        &[OsString::from("acp"), OsString::from("--login")],
        args.proxy.as_deref(),
        true,
    )?;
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

pub async fn run_agy_captured(
    state_paths: &StatePaths,
    explicit_agy_bin: Option<PathBuf>,
    argv: &[OsString],
    max_wait: Duration,
) -> Result<AgyCapturedOutput, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    let effective_proxy = resolve_effective_agy_proxy(env_proxy.as_deref(), &settings)?;
    let agy_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;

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
    let mut settings = state_paths.read_settings()?;
    let previous = settings.agy_auto_update;
    let mutated = match args.mode {
        AutoUpdateToggle::Status => false,
        AutoUpdateToggle::On => {
            settings.agy_auto_update = true;
            true
        }
        AutoUpdateToggle::Off => {
            settings.agy_auto_update = false;
            true
        }
    };

    if mutated {
        state_paths.write_settings(&settings)?;
    }

    let mut daemon_restarted = false;
    if mutated
        && !args.no_restart
        && previous != settings.agy_auto_update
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
    let effective_proxy = resolve_effective_agy_proxy(env_proxy.as_deref(), &settings)?;
    let agy_bin = resolve_effective_agy_bin(explicit_agy_bin, &settings)
        .ok_or(CliError::AgyBinaryNotFound)?;
    spawn_interactive_agy(&agy_bin, argv, effective_proxy.as_ref()).await
}

pub async fn spawn_interactive_agy(
    agy_bin: &Path,
    argv: &[OsString],
    proxy: Option<&ProxyUrl>,
) -> Result<i32, CliError> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(argv)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Ok(cwd) = std::env::current_dir() {
        cmd.current_dir(cwd);
    }
    configure_acp_child_env(&mut cmd, proxy);

    let mut child = cmd.spawn().map_err(|source| CliError::HarnessSpawn {
        tool: "agy",
        path: agy_bin.to_path_buf(),
        source,
    })?;

    let mut sig_tasks = JoinSet::new();
    sig_tasks.spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });

    let status = child
        .wait()
        .await
        .map_err(|source| CliError::HarnessSpawn {
            tool: "agy",
            path: agy_bin.to_path_buf(),
            source,
        })?;
    Ok(status.code().unwrap_or(1))
}
