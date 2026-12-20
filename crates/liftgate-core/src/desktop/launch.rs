use super::codex_route::Selection;
use super::*;
use liftgate_codex_bridge::Route;

/// One persistent HOME, SQLite database, Electron profile and listener.
/// Re-entering from another shell never changes the global target selection.
pub async fn launch_codex_app(
    state_paths: &StatePaths,
    args: CodexAppArgs,
) -> Result<DesktopLaunchOutcome, CliError> {
    if args.selection.requested() {
        return launch_native(state_paths, args).await;
    }
    launch_from_home(state_paths, args, None).await
}

/// One Electron data directory per login. A second invocation can hand off
/// only to that same profile. Never close another App, write gateway auth,
/// inherit a parent tool bridge or run gateway journal cleanup on this home.
async fn launch_native(
    paths: &StatePaths,
    args: CodexAppArgs,
) -> Result<DesktopLaunchOutcome, CliError> {
    use liftgate_local_accounts::{Accounts, Client};
    let index = Accounts::read(paths.root())?;
    let account =
        index.launch_account(Client::CodexApp, args.selection.native_account.as_deref())?;
    open_native_codex(paths, account, args, true).await
}

pub(crate) async fn open_native_codex(
    paths: &StatePaths,
    account: Option<&liftgate_local_accounts::Account>,
    mut args: CodexAppArgs,
    open_cwd: bool,
) -> Result<DesktopLaunchOutcome, CliError> {
    if args.model.is_some()
        || !matches!(args.passthrough_args.as_slice(), [] | [_])
        || args
            .passthrough_args
            .first()
            .is_some_and(|s| s.starts_with('-') || !Path::new(s).is_dir())
    {
        return Err(CliError::NativeLaunch(
            "native Codex App accepts an optional workspace directory",
        ));
    }
    let binary = resolve_codex_app(args.codex_app_bin.as_deref())?;
    let (name, data, mut env) = if let Some(account) = account {
        let home = account.home(paths.root())?;
        let data = account.desktop_dir(paths.root())?;
        let env = vec![
            ("CODEX_HOME".into(), profile_text(&home)?),
            ("CODEX_SQLITE_HOME".into(), profile_text(&home)?),
            ("CODEX_ELECTRON_USER_DATA_PATH".into(), profile_text(&data)?),
        ];
        (account.name(), data, env)
    } else {
        // With no workspace argument let the App restore its own last project.
        // The data path is only for observing the singleton, never a new flag.
        let env = local_codex_env()?;
        let data = env
            .iter()
            .find(|(key, _)| key == "CODEX_ELECTRON_USER_DATA_PATH")
            .map(|(_, value)| PathBuf::from(value))
            .map_or_else(|| local_electron_dir("Codex"), Ok)?;
        (liftgate_local_accounts::LOCAL, data, env)
    };
    let reuse = native_profile_running(&data);
    let flags = codex_open_args(
        &mut args,
        account.map(|_| data.as_path()),
        reuse,
        open_cwd && account.is_some(),
    )?;
    if let Some(cli) = args.codex_bin {
        env.push((
            "CODEX_CLI_PATH".to_owned(),
            profile_text(&canonicalize_clean(&cli))?,
        ));
    }
    let kind = DesktopKind::CodexApp;
    match &binary {
        DesktopAppBinary::Direct { executable, .. } => {
            let mut child = spawn_direct(kind, executable, &flags, &env, false)?;
            if args.wait {
                let status = child
                    .wait()
                    .await
                    .map_err(|source| CliError::HarnessSpawn {
                        tool: "codex-app",
                        path: executable.clone(),
                        source,
                    })?;
                if !status.success() {
                    return Err(CliError::NativeLaunch(
                        "native Codex App exited unsuccessfully",
                    ));
                }
            }
        }
        #[cfg(windows)]
        DesktopAppBinary::WindowsMsix { .. } => {
            let pid = spawn_desktop_process(paths, kind, &binary, &flags, &env).await?;
            if args.wait {
                // MSIX can return an activator PID or no PID. Never wait
                // on an unrelated process discovered by application name.
                if let Some(pid) = pid {
                    while is_pid_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                } else if !reuse {
                    let acquired = async {
                        while !native_profile_running(&data) {
                            tokio::time::sleep(Duration::from_millis(150)).await;
                        }
                    };
                    tokio::time::timeout(Duration::from_secs(8), acquired)
                        .await
                        .map_err(|_| {
                            CliError::NativeLaunch("could not track the selected Codex App profile")
                        })?;
                }
            }
        }
    }
    if args.wait {
        wait_for_native_profile_exit(&data).await;
    }
    Ok(DesktopLaunchOutcome {
        kind,
        headline: format!("Opened native Codex App · {name}"),
        rows: vec![("Login", name.to_owned())],
        restored_sessions: None,
        waited_foreground: args.wait,
        watcher_fallback_warn: false,
    })
}

fn profile_text(path: &Path) -> Result<String, CliError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(CliError::CodexAppConfig(
            "the account directory must be UTF-8",
        ))
}

/// Restore the original home when launched inside a gateway session. Leave
/// sqlite_home to Codex's config unless the user set an environment override.
pub(crate) fn local_codex_env() -> Result<Vec<(String, String)>, CliError> {
    let mut env = Vec::new();
    if let Some(home) = liftgate_codex_home::native_home_override() {
        // A shell inside a Liftgate desktop may inherit the bridge's home,
        // database and Electron profile. None belongs to the official login.
        let bridge = home.ends_with("codex-home")
            && home
                .parent()
                .and_then(Path::parent)
                .is_some_and(|dir| dir.ends_with("desktop/sessions"));
        let managed = home
            .parent()
            .is_some_and(|dir| dir.ends_with("accounts/codex"))
            && home
                .file_name()
                .and_then(|id| id.to_str())
                .is_some_and(|id| {
                    liftgate_local_accounts::AccountId::try_from(id.to_owned()).is_ok()
                });
        if bridge || managed {
            return Ok(env);
        }
        env.push(("CODEX_HOME".into(), profile_text(&home)?));
    }
    if let Some(sqlite) = liftgate_codex_home::sqlite_home_override() {
        env.push(("CODEX_SQLITE_HOME".into(), profile_text(&sqlite)?));
    }
    if let Some(data) = local_electron_override() {
        env.push(("CODEX_ELECTRON_USER_DATA_PATH".into(), profile_text(&data)?));
    }
    Ok(env)
}

fn local_electron_override() -> Option<PathBuf> {
    std::env::var_os("CODEX_ELECTRON_USER_DATA_PATH")
        .filter(|s| !s.is_empty() && std::env::var_os(crate::client::LAUNCH_ID_ENV).is_none())
        .map(PathBuf::from)
}

pub(crate) fn local_electron_dir(app: &str) -> Result<PathBuf, CliError> {
    #[cfg(target_os = "macos")]
    let base = user_home_dir()?.join("Library/Application Support");
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or(user_home_dir()?.join("AppData/Roaming"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or(user_home_dir()?.join(".config"));
    Ok(base.join(app))
}

/// Only this profile's owner matters, even when other accounts are open.
fn native_profile_running(data: &Path) -> bool {
    #[cfg(unix)]
    {
        electron_lock_owner(data).is_some_and(is_pid_alive)
    }
    #[cfg(windows)]
    {
        is_electron_profile_locked(data)
    }
}

/// A second Electron launch can exit after handing off to the original one.
pub(crate) async fn wait_for_native_profile_exit(data: &Path) {
    while native_profile_running(data) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// A session tool knows the native profile that registered it. Its own
/// process environment might point to the receiving profile instead.
pub(super) async fn launch_from_home(
    state_paths: &StatePaths,
    mut args: CodexAppArgs,
    paired_native: Option<&Path>,
) -> Result<DesktopLaunchOutcome, CliError> {
    if args.gateway_info {
        let selected = Selection::resolve(state_paths, &args, None).await?;
        return codex_gateway_info(
            state_paths,
            &selected.target,
            selected.target.default_model.clone(),
            &selected.mode,
            &selected.catalog,
        );
    }
    sweep_stale_desktop_sessions(state_paths);
    retire_legacy_v1_codex_app_sessions(state_paths).await;
    let session_id = Uuid::new_v4().simple().to_string();
    let sessions_root = state_paths.ensure_desktop_sessions_dir()?;
    let name = if args.ephemeral {
        format!("disposable-{session_id}")
    } else {
        args.history_profile.map_or_else(
            || DEFAULT_CODEX_PROFILE.to_owned(),
            |id| format!("codex-app-{}", id.simple()),
        )
    };
    let session_dir = sessions_root.join(&name);
    let codex_home = session_dir.join("codex-home");
    let user_data_dir = if args.ephemeral || args.history_profile.is_some() {
        session_dir.join("user-data")
    } else {
        sessions_root.with_file_name(CODEX_APP_ISOLATED_PROFILE_DIR)
    };
    if liftgate_home_links::is_redirected(&[&session_dir, &codex_home, &user_data_dir]) {
        return Err(CliError::StateIo {
            path: codex_home,
            source: std::io::Error::other("expected a physical Liftgate profile directory"),
        });
    }
    if args.history_profile.is_some() {
        fs::read_dir(&codex_home).map_err(|source| CliError::StateIo {
            path: codex_home.clone(),
            source,
        })?;
    }
    if args.passthrough_args.iter().any(|arg| {
        arg.split('=').next().is_some_and(|s| {
            s.trim_start_matches('-')
                .eq_ignore_ascii_case("user-data-dir")
        })
    }) {
        return Err(CliError::CodexAppConfig(
            "the launcher owns --user-data-dir; use --ephemeral for a separate profile",
        ));
    }
    let path = state_paths
        .ensure_desktop_journals_dir()?
        .join(format!("{name}.json"));
    let reservation = if args.ephemeral {
        None
    } else {
        Some(reserve_codex_profile(&path).await?)
    };
    let active = current_profile(&path, &session_dir, &user_data_dir)?;
    let previous = active
        .as_ref()
        .map(|journal| {
            Ok::<_, CliError>(Route::load(&path)?.filter(|r| r.session_id == journal.session_id))
        })
        .transpose()?
        .flatten();
    let reuse = active.is_some() && !args.restart_app;
    // Persist the effective path across restarts, including re-entry from
    // another project after an initial relative --codex-app-bin.
    args.codex_app_bin = args
        .codex_app_bin
        .as_deref()
        .map(canonicalize_clean)
        .or_else(|| active.as_ref()?.explicit_bin.clone());
    let app_bin = resolve_codex_app(args.codex_app_bin.as_deref())?;
    let cli = args
        .codex_bin
        .as_deref()
        .or_else(|| previous.as_ref()?.cli_bin.as_deref())
        .map(|p| resolve_codex_command(Some(p)))
        .transpose()?
        .map(|c| c.program);
    let launch_args =
        codex_open_args(&mut args, Some(&user_data_dir), reuse, !codex_home.exists())?;
    let mut current = previous;
    let mut selected = None;
    if let Some(journal) = &active {
        if reuse {
            let route = current.as_mut().ok_or(CliError::CodexAppConfig(
                "older launch detected, use --restart-app once",
            ))?;
            if !journal.watcher_pid.is_some_and(is_pid_alive) {
                return Err(CliError::CodexAppConfig(
                    "the bridge stopped, use --restart-app to reconnect",
                ));
            }
            if (args.full_access && route.no_bypass)
                || (args.no_bypass && (!route.no_bypass || route.approve_for_me))
                || (args.approve_for_me && !route.approve_for_me)
                || (args.no_code_mode && route.tool_mode != "direct")
                || (args.code_mode && route.tool_mode != "code_mode")
                || (args.code_mode_only && route.tool_mode != "code_mode_only")
                || cli != route.cli_bin
                || args.codex_app_bin != journal.explicit_bin
            {
                return Err(CliError::CodexAppConfig(
                    "use --restart-app to change App binaries, approval settings or tool mode",
                ));
            }
            if args.local
                || args.remote.is_some()
                || args.listen.is_some()
                || args.provider.is_some()
                || args.image_provider.is_some()
                || args.opt.is_some()
                || args.model.is_some()
                || args.api_key.is_some()
            {
                let new = Selection::resolve(state_paths, &args, Some(route)).await?;
                if !is_journal_session_still_running(journal) {
                    return Err(CliError::CodexAppConfig(
                        "the App closed while switching, run the command again",
                    ));
                }
                let catalog = codex_home.join("agy-models.json");
                let changed = !read_bounded_bytes(&catalog, MAX_DESKTOP_CONFIG_BYTES)
                    .is_ok_and(|old| old == new.catalog);
                new.update(route);
                if changed {
                    write_file_atomic(&catalog, &new.catalog, false)?;
                }
                liftgate_codex_home::update_desktop_model(&codex_home, &route.model)?;
                route.save(&path)?;
                if changed {
                    #[cfg(unix)]
                    let refreshed = liftgate_codex_bridge::app_server::refresh(&control_socket(
                        &path,
                        &journal.session_id,
                    ))
                    .await;
                    #[cfg(not(unix))]
                    let refreshed = false;
                    if !refreshed {
                        tracing::warn!(
                            "gateway switched. Use --restart-app if the model picker still shows the prior catalog"
                        );
                    }
                }
            }
            let env = codex_app_env(route, &codex_home, &user_data_dir, None);
            // Launch the exact same profile. Electron hands this invocation
            // to its owner, which receives the deep link and retains its PID.
            match &app_bin {
                DesktopAppBinary::Direct { executable, .. } => {
                    // Keep the profile reservation until the second process
                    // has handed off. Otherwise a concurrent restart can stop
                    // the owner and leave this process holding SingletonLock.
                    let mut opener =
                        spawn_direct(DesktopKind::CodexApp, executable, &launch_args, &env, true)?;
                    match tokio::time::timeout(Duration::from_secs(8), opener.wait()).await {
                        Ok(Ok(status)) if status.success() => {}
                        Err(_) => {
                            // Only the short-lived opener belongs to this
                            // call. Reap it before releasing the reservation.
                            let _ =
                                tokio::time::timeout(Duration::from_secs(2), opener.kill()).await;
                            return Err(CliError::CodexAppConfig(
                                "the running App did not accept the open request in time",
                            ));
                        }
                        Ok(_) => {
                            return Err(CliError::CodexAppConfig(
                                "could not reopen the running App",
                            ));
                        }
                    }
                }
                #[cfg(windows)]
                DesktopAppBinary::WindowsMsix { .. } => {
                    spawn_desktop_application(
                        state_paths,
                        DesktopKind::CodexApp,
                        &app_bin,
                        journal.explicit_bin.as_deref(),
                        &launch_args,
                        &env,
                    )
                    .await?;
                }
            }
            drop(reservation);
            return codex_outcome(&path, journal, route, &codex_home, true, args.wait).await;
        }
        // Resolve before closing a good session. A wrong target/key must
        // leave the active window and its in-flight requests untouched.
        selected = Some(Selection::resolve(state_paths, &args, current.as_ref()).await?);
        restart_codex_profile(&path, journal, &user_data_dir).await?;
    }
    let selected = match selected {
        Some(s) => s,
        None => Selection::resolve(state_paths, &args, None).await?,
    };
    let initial = DesktopSessionJournal {
        session_id,
        kind: DesktopKind::CodexApp,
        created_at_unix_ms: now_unix_ms(),
        launcher_pid: std::process::id(),
        watcher_pid: None,
        tracked_pids: Vec::new(),
        explicit_bin: args.codex_app_bin.clone(),
        payload: if args.ephemeral {
            DesktopSessionPayload::CodexApp {
                session_dir,
                user_data_dir: user_data_dir.clone(),
                ephemeral_user_data: true,
                disposable: true,
            }
        } else {
            DesktopSessionPayload::CodexProfile {
                session_dir,
                user_data_dir: Some(user_data_dir.clone()),
            }
        },
    };
    let mut guard = ForegroundJournalGuard::create(path, initial, reservation)?;
    let pending = PendingBridge::start(&guard.journal_path, &guard.journal.session_id).await?;
    // A fresh launch defaults to Full Access. Reopening an active profile
    // preserves the user's current policy until an explicit mode change.
    let review = args.approve_for_me
        || (!args.full_access
            && !args.no_bypass
            && current.as_ref().is_some_and(|r| r.approve_for_me));
    let inherit =
        args.no_bypass || (!args.full_access && current.as_ref().is_some_and(|r| r.no_bypass));
    let (route, catalog) = selected.new_route(
        guard.journal.session_id.clone(),
        pending.port,
        cli,
        // Waking a closed window to deliver a message must not grant full access.
        inherit || paired_native.is_some(),
        review,
    )?;
    route.save(&guard.journal_path)?;
    let native = match paired_native {
        Some(home) => home.to_owned(),
        None => native_codex_home()?,
    };
    let image_program = std::env::current_exe()
        .ok()
        .filter(|_| crate::daemon::images_enabled());
    let image_args = [
        "mcp".to_owned(),
        "--images-only".to_owned(),
        "--codex-app-bridge".to_owned(),
        "--state-dir".to_owned(),
        canonicalize_clean(state_paths.root()).display().to_string(),
    ];
    seed_desktop_profile(
        &codex_home,
        Some(&native),
        &route.app_token,
        &catalog,
        image_program
            .as_deref()
            .and_then(Path::to_str)
            .map(|p| (p, image_args.as_slice())),
        liftgate_codex_home::DesktopConfig {
            gateway_base_url: &route.origin(),
            primary_model: &route.model,
            catalog_path: &codex_home.join("agy-models.json"),
            no_bypass: route.no_bypass,
            approve_for_me: route.approve_for_me,
            no_code_mode: route.tool_mode == "direct",
            code_mode_only: route.tool_mode == "code_mode_only",
        },
    )?;
    fs::create_dir_all(&user_data_dir).map_err(|source| CliError::StateIo {
        path: user_data_dir.clone(),
        source,
    })?;
    let cli = route.cli_bin.as_deref();
    let env = codex_app_env(&route, &codex_home, &user_data_dir, cli);
    #[cfg(unix)]
    let env = {
        let mut env = env;
        install_catalog_refresh(&mut env, &app_bin, cli, &guard)?;
        env
    };
    let pids = spawn_desktop_application(
        state_paths,
        DesktopKind::CodexApp,
        &app_bin,
        args.codex_app_bin.as_deref(),
        &launch_args,
        &env,
    )
    .await?;
    // Wait for the actual profile owner, not any other instance of the
    // same executable that happened to start at the same time.
    #[cfg(unix)]
    let pids = {
        let until = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(owner) =
                electron_lock_owner(&user_data_dir).filter(|&pid| is_pid_alive(pid))
            {
                break vec![owner];
            }
            if tokio::time::Instant::now() >= until {
                break pids.into_iter().filter(|&pid| is_pid_alive(pid)).collect();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    if pids.is_empty() {
        return Err(CliError::CodexAppConfig(
            "the App exited before acquiring its profile",
        ));
    }
    pending.commit(&mut guard, pids).await?;
    codex_outcome(
        &guard.journal_path,
        &guard.journal,
        &route,
        &codex_home,
        false,
        args.wait,
    )
    .await
}

fn codex_open_args(
    args: &mut CodexAppArgs,
    data: Option<&Path>,
    reuse: bool,
    first: bool,
) -> Result<Vec<String>, CliError> {
    let mut flags = std::mem::take(&mut args.passthrough_args);
    if let Some(id) = args.resume {
        flags.push(format!("codex://threads/{id}"));
    } else if flags.is_empty() && first && !reuse {
        flags.push(".".to_owned());
    }
    if let [dir] = flags.as_mut_slice()
        && !dir.starts_with('-')
        && Path::new(dir).is_dir()
    {
        let absolute = canonicalize_clean(Path::new(dir));
        let text = absolute
            .to_str()
            .ok_or(CliError::CodexAppConfig("the workspace must be UTF-8"))?;
        if reuse {
            // --open-project is only honored at first launch on macOS.
            // Never use the global URL handler: it might reach the user's App.
            *dir = format!(
                "codex://threads/new?path={}",
                crate::client::percent_encode_query_component(text)
            );
        } else {
            *dir = text.to_owned();
            #[cfg(target_os = "macos")]
            flags.insert(0, "--open-project".to_owned());
        }
    }
    if let Some(data) = data {
        flags.insert(0, format!("--user-data-dir={}", data.display()));
    }
    Ok(flags)
}

fn codex_app_env(
    route: &Route,
    home: &Path,
    data: &Path,
    cli: Option<&Path>,
) -> Vec<(String, String)> {
    let origin = route.origin();
    let mut env = vec![
        ("CODEX_HOME".into(), home.display().to_string()),
        ("CODEX_SQLITE_HOME".into(), home.display().to_string()),
        (
            "CODEX_ELECTRON_USER_DATA_PATH".into(),
            data.display().to_string(),
        ),
        (
            liftgate_codex_home::GATEWAY_KEY_ENV.into(),
            route.app_token.clone(),
        ),
        ("LIFTGATE_API_KEY".into(), route.app_token.clone()),
        ("LIFTGATE_URL".into(), origin.clone()),
        ("LIFTGATE_REMOTE".into(), origin.clone()),
        (crate::client::LAUNCH_ID_ENV.into(), route.launch.clone()),
    ];
    env.extend(desktop_no_proxy(&origin));
    if let Some(cli) = cli {
        env.push(("CODEX_CLI_PATH".into(), cli.display().to_string()));
    }
    env
}

async fn codex_outcome(
    path: &Path,
    journal: &DesktopSessionJournal,
    route: &Route,
    home: &Path,
    reused: bool,
    wait: bool,
) -> Result<DesktopLaunchOutcome, CliError> {
    let waited = wait && wait_for_desktop_session_exit(path, journal, true).await;
    Ok(DesktopLaunchOutcome {
        kind: DesktopKind::CodexApp,
        headline: if reused {
            "Reused the running Liftgate Codex App"
        } else {
            "Launched Codex App via Liftgate"
        }
        .into(),
        rows: vec![
            ("Gateway", route.destination()),
            (
                "Provider",
                route
                    .provider
                    .clone()
                    .unwrap_or_else(|| "default".to_owned()),
            ),
            ("Default Model", route.model.clone()),
            ("Code Mode", route.tool_mode.clone()),
            (
                "Approvals",
                if route.approve_for_me {
                    "Approve for me (workspace-write)"
                } else if route.no_bypass {
                    "Use Codex settings"
                } else {
                    "Full Access"
                }
                .to_owned(),
            ),
            ("CODEX_HOME", home.display().to_string()),
        ],
        restored_sessions: None,
        waited_foreground: waited,
        watcher_fallback_warn: false,
    })
}

/// Launches **Claude Desktop** routed through Liftgate's `/claude-desktop` 3P endpoint,
/// restoring original user configuration automatically once Claude Desktop closes.
pub async fn launch_claude_desktop(
    state_paths: &StatePaths,
    args: ClaudeDesktopArgs,
) -> Result<DesktopLaunchOutcome, CliError> {
    if args.restore {
        let restored = force_restore_claude_desktop_sessions(state_paths)?;
        let headline = if restored > 0 {
            format!("Restored {restored} Claude Desktop Liftgate session(s) to original state")
        } else {
            "No active or leftover Liftgate Claude Desktop session state found".to_owned()
        };
        return Ok(DesktopLaunchOutcome {
            kind: DesktopKind::ClaudeDesktop,
            headline,
            rows: Vec::new(),
            restored_sessions: Some(restored),
            waited_foreground: false,
            watcher_fallback_warn: false,
        });
    }

    sweep_stale_desktop_sessions(state_paths);

    let app_bin = resolve_claude_desktop(args.claude_desktop_bin.as_deref())?;
    let running = find_running_desktop_pids(
        DesktopKind::ClaudeDesktop,
        args.claude_desktop_bin.as_deref(),
    );
    if !running.is_empty() {
        if !args.restart_app {
            let pids = running
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(CliError::DesktopAppAlreadyRunning {
                app: "Claude Desktop",
                pids,
            });
        }
        stop_running_desktop_app(
            DesktopKind::ClaudeDesktop,
            args.claude_desktop_bin.as_deref(),
        )
        .await;
    }

    let target = ensure_gateway_ready_for_provider_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        args.model.as_deref(),
        args.provider.as_deref(),
        args.opt.as_deref(),
        true,
    )
    .await?
    // Its requests carry the launch: the dashboard groups its sessions, and routing knows the
    // harness without guessing.
    .with_launch("claude-desktop");

    let image_server = target.desktop_image_server(state_paths, args.image_provider.as_deref())?;
    let primary_model = args
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&target.default_model)
        .to_owned();
    let auth_token = normalize_optional_api_key(target.api_key.as_deref())
        .unwrap_or_else(|| PLACEHOLDER_API_KEY.to_owned());

    let discovered = target
        .client
        .fetch_models_for_route(target.route_spec.as_deref())
        .await
        .unwrap_or_default();

    let path_sets = resolve_claude_desktop_path_sets()?;
    let journals = state_paths.ensure_desktop_journals_dir()?;
    let journal_path = journals.join("claude-desktop.json");
    // A just-closed window may still have a watcher restoring its previous settings.
    wait_for_journal_release(&journal_path).await;
    let reservation = lock_profile_journal(&journal_path, DesktopKind::ClaudeDesktop)?;
    // Earlier versions used one journal per launch; their watchers can still be restoring the same profile.
    let journal_io = |source| CliError::StateIo {
        path: journals.clone(),
        source,
    };
    for entry in fs::read_dir(&journals).map_err(&journal_io)? {
        let entry = entry.map_err(&journal_io)?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("claude-desktop") && name.ends_with(".json"))
        {
            return Err(CliError::ClaudeProfileInUse { path: entry.path() });
        }
    }
    let journal = DesktopSessionJournal {
        session_id: Uuid::new_v4().simple().to_string(),
        kind: DesktopKind::ClaudeDesktop,
        created_at_unix_ms: now_unix_ms(),
        launcher_pid: std::process::id(),
        watcher_pid: None,
        tracked_pids: Vec::new(),
        explicit_bin: args.claude_desktop_bin.clone(),
        payload: DesktopSessionPayload::ClaudeDesktop {
            backups: snapshot_claude_desktop_path_sets(&path_sets, image_server.as_ref())?,
        },
    };
    let mut guard = ForegroundJournalGuard::create(journal_path, journal, Some(reservation))?;

    let scoped_base_url = target.scoped_base_url();
    let gateway_3p_url = format!("{}/claude-desktop", scoped_base_url.trim_end_matches('/'));
    let profile_doc =
        build_claude_desktop_3p_profile(&gateway_3p_url, &auth_token, &primary_model, &discovered);
    if let DesktopSessionPayload::ClaudeDesktop { backups } = &guard.journal.payload {
        apply_claude_desktop_3p_profile(backups, &profile_doc)?;
    }

    let mut proxy_env = Vec::from(desktop_no_proxy(target.client.base_url()));
    if image_server.is_some() {
        proxy_env.extend(target.launch_env());
    }

    let tracked_pids = spawn_desktop_application(
        state_paths,
        DesktopKind::ClaudeDesktop,
        &app_bin,
        args.claude_desktop_bin.as_deref(),
        &args.passthrough_args,
        &proxy_env,
    )
    .await?;

    finalize_or_watch_session(
        &mut guard,
        tracked_pids,
        args.wait,
        "Claude Desktop launched via Liftgate (auto-restore armed)",
        vec![
            ("App", app_bin.display_label().to_owned()),
            ("3P Gateway", gateway_3p_url),
            ("Default Model", primary_model),
            (
                "Auto-Restore",
                "restores original 1P/3P state automatically when Claude Desktop exits".to_owned(),
            ),
        ],
    )
    .await
}

pub(super) fn desktop_no_proxy(base_url: &str) -> [(String, String); 2] {
    let value = merge_endpoint_no_proxy(
        std::env::var("NO_PROXY")
            .or_else(|_| std::env::var("no_proxy"))
            .ok()
            .as_deref(),
        Some(base_url),
    );
    [
        ("NO_PROXY".to_owned(), value.clone()),
        ("no_proxy".to_owned(), value),
    ]
}
