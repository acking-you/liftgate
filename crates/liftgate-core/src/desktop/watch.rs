use super::*;

/// Internal detached watcher (`lg __desktop-watch --journal <path>`) that waits for the
/// launched GUI session to exit and immediately restores/cleans up temporary session state.
pub async fn run_desktop_watch(args: DesktopWatchArgs) -> Result<(), CliError> {
    let journal = match read_journal_file(&args.journal) {
        Ok(j) => j,
        Err(CliError::StateIo { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(());
        }
        Err(err) => return Err(err),
    };

    if args
        .session_id
        .as_ref()
        .is_some_and(|id| *id != journal.session_id)
    {
        return Ok(());
    }
    if args.codex_bridge {
        if journal.kind != DesktopKind::CodexApp {
            return Err(CliError::CodexAppConfig("expected a Codex App journal"));
        }
        return run_codex_bridge(args.journal, journal).await;
    }
    wait_for_desktop_session_exit(&args.journal, &journal, false).await;
    finish_session_journal(&args.journal, &journal).await
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MsixLaunchSpec {
    #[serde(default)]
    pub(super) codex: bool,
    pub(super) executable: PathBuf,
    #[serde(default)]
    pub(super) args: Vec<String>,
    #[serde(default)]
    pub(super) env: Vec<(String, String)>,
    pub(super) result_path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MsixLaunchResult {
    pub(super) pid: Option<u32>,
    pub(super) error: Option<String>,
}

/// Internal in-container launcher (`lg __desktop-msix-launch --spec <path>`) executed inside a
/// Windows MSIX package context (`Invoke-CommandInDesktopPackage -PreventBreakaway`).
///
/// Because Windows's out-of-process `IDesktopAppXActivator` COM server spawns packaged processes
/// from the session logon token rather than inheriting the calling process's environment block,
/// running `liftgate` itself inside the MSIX bubble allows `CreateProcessW` to pass `CODEX_HOME`,
/// `AGY_GATEWAY_API_KEY`, `NO_PROXY`, and `CODEX_CLI_PATH` losslessly to the target GUI binary.
pub fn run_desktop_msix_launch(args: DesktopMsixLaunchArgs) -> Result<(), CliError> {
    let spec_bytes = read_bounded_bytes(&args.spec, MAX_DESKTOP_CONFIG_BYTES)?;
    let _ = fs::remove_file(&args.spec);
    let spec: MsixLaunchSpec =
        serde_json::from_slice(&spec_bytes).map_err(|source| CliError::StateJson {
            path: args.spec.clone(),
            source,
        })?;

    let mut cmd = std::process::Command::new(&spec.executable);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_desktop_env(
        &mut cmd,
        &spec.env,
        spec.codex || spec.env.iter().any(|(key, _)| key == "CODEX_HOME"),
    );

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    configure_detached_command(&mut cmd);

    #[cfg(windows)]
    let _inherit_guard = crate::daemon::StdioInheritGuard::suspend_current();

    let outcome = match cmd.spawn() {
        Ok(child) => MsixLaunchResult {
            pid: Some(child.id()),
            error: None,
        },
        Err(err) => MsixLaunchResult {
            pid: None,
            error: Some(format!("{}: {err}", spec.executable.display())),
        },
    };
    #[cfg(windows)]
    drop(_inherit_guard);

    let mut result_bytes = serde_json::to_vec(&outcome).map_err(|source| CliError::StateJson {
        path: spec.result_path.clone(),
        source,
    })?;
    result_bytes.push(b'\n');
    write_file_atomic(&spec.result_path, &result_bytes, true)
}

pub(super) async fn finalize_or_watch_session(
    guard: &mut ForegroundJournalGuard,
    tracked_pids: Vec<u32>,
    wait_foreground: bool,
    headline_text: &str,
    kv_rows: Vec<(&'static str, String)>,
) -> Result<DesktopLaunchOutcome, CliError> {
    guard.record_processes(tracked_pids)?;
    let kind = guard.journal.kind;
    let journal = &guard.journal;

    let mut watcher_fallback_warn = false;
    let mut waited_foreground =
        wait_foreground && wait_for_desktop_session_exit(&guard.journal_path, journal, true).await;
    if !waited_foreground {
        match spawn_detached_watcher(&guard.journal_path, &journal.session_id) {
            Ok(()) => guard.disarm(),
            Err(_) => {
                watcher_fallback_warn = true;
                waited_foreground =
                    wait_for_desktop_session_exit(&guard.journal_path, journal, false).await;
            }
        }
    }
    if waited_foreground {
        guard.finish().await?;
    }
    Ok(DesktopLaunchOutcome {
        kind,
        headline: headline_text.to_owned(),
        rows: kv_rows,
        restored_sessions: None,
        waited_foreground,
        watcher_fallback_warn,
    })
}

fn watcher_command(
    journal_path: &Path,
    session_id: &str,
) -> Result<std::process::Command, CliError> {
    let current_exe =
        std::env::current_exe().map_err(|source| CliError::DesktopAppLaunchFailed {
            app: "liftgate watcher",
            source: DesktopLaunchError::LocateCurrentExe(source),
        })?;
    let mut cmd = std::process::Command::new(&current_exe);
    cmd.arg("__desktop-watch")
        .arg("--journal")
        .arg(journal_path)
        .arg("--session-id")
        .arg(session_id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_detached_command(&mut cmd);
    Ok(cmd)
}

fn spawn_detached_watcher(journal_path: &Path, session_id: &str) -> Result<(), CliError> {
    let mut cmd = watcher_command(journal_path, session_id)?;
    #[cfg(windows)]
    let _inherit_guard = crate::daemon::StdioInheritGuard::suspend_current();

    cmd.spawn()
        .map_err(|source| CliError::DesktopAppLaunchFailed {
            app: "liftgate watcher",
            source: DesktopLaunchError::Spawn {
                executable: PathBuf::from(cmd.get_program()),
                source,
            },
        })?;
    #[cfg(windows)]
    drop(_inherit_guard);

    Ok(())
}

pub(super) async fn wait_for_desktop_session_exit(
    path: &Path,
    journal: &DesktopSessionJournal,
    honor_ctrl_c: bool,
) -> bool {
    let mut consecutive_dead_checks: u8 = 0;
    loop {
        let tracked = journal.tracked_pids.iter().copied().any(is_pid_alive);
        // A fast restart may replace the Electron lock between two polls.
        // A watcher must never follow a new owner of the same directory.
        if !tracked && journal.kind == DesktopKind::CodexApp {
            match read_journal_file(path) {
                Ok(active) if active.session_id != journal.session_id => return true,
                Err(CliError::StateIo { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    return true;
                }
                _ => {}
            }
        }
        if !tracked && !profile_is_running(journal) {
            consecutive_dead_checks = consecutive_dead_checks.saturating_add(1);
            if consecutive_dead_checks >= 2 {
                return true;
            }
        } else {
            consecutive_dead_checks = 0;
        }

        if honor_ctrl_c {
            tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => return false,
                () = tokio::time::sleep(Duration::from_millis(600)) => {}
            }
        } else {
            tokio::time::sleep(Duration::from_millis(900)).await;
        }
    }
}

pub(super) fn is_journal_session_still_running(journal: &DesktopSessionJournal) -> bool {
    journal.tracked_pids.iter().copied().any(is_pid_alive) || profile_is_running(journal)
}

fn profile_is_running(journal: &DesktopSessionJournal) -> bool {
    match &journal.payload {
        DesktopSessionPayload::CodexProfile {
            user_data_dir: Some(dir),
            ..
        }
        | DesktopSessionPayload::CodexApp {
            user_data_dir: dir, ..
        } => is_electron_profile_locked(dir),
        DesktopSessionPayload::CodexProfile { .. } if !journal.tracked_pids.is_empty() => false,
        DesktopSessionPayload::CodexProfile { .. }
        | DesktopSessionPayload::ClaudeDesktop { .. } => {
            !find_running_desktop_pids(journal.kind, journal.explicit_bin.as_deref()).is_empty()
        }
    }
}

fn bridge_io(source: std::io::Error) -> CliError {
    CliError::DesktopAppLaunchFailed {
        app: "Codex App bridge",
        source: DesktopLaunchError::Bridge(source),
    }
}

/// The watcher owns the socket from the start. Only the port and a one-byte
/// commit travel over the pipes, never the App key or gateway credentials.
pub(super) struct PendingBridge {
    child: tokio::process::Child,
    pub(super) port: u16,
}

impl PendingBridge {
    pub(super) async fn start(path: &Path, session_id: &str) -> Result<Self, CliError> {
        use tokio::io::AsyncReadExt as _;
        let mut cmd = watcher_command(path, session_id)?;
        cmd.arg("--codex-bridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = {
            #[cfg(windows)]
            let _inherit_guard = crate::daemon::StdioInheritGuard::suspend_current();
            tokio::process::Command::from(cmd)
                .spawn()
                .map_err(bridge_io)?
        };
        let mut stdout = child
            .stdout
            .take()
            .ok_or(CliError::CodexAppConfig("no bridge response pipe"))?;
        let port = tokio::time::timeout(Duration::from_secs(8), stdout.read_u16())
            .await
            .map_err(|_| CliError::CodexAppConfig("bridge startup timed out"))?
            .map_err(bridge_io)?;
        Ok(Self { child, port })
    }

    pub(super) async fn commit(
        mut self,
        guard: &mut ForegroundJournalGuard,
        pids: Vec<u32>,
    ) -> Result<(), CliError> {
        use tokio::io::AsyncWriteExt as _;
        guard.journal.watcher_pid = self.child.id();
        guard.journal.tracked_pids = pids;
        write_journal_file(&guard.journal_path, &guard.journal)?;
        let mut stdin = self
            .child
            .stdin
            .take()
            .ok_or(CliError::CodexAppConfig("no bridge activation pipe"))?;
        stdin.write_u8(1).await.map_err(bridge_io)?;
        guard.disarm();
        guard.reservation.take();
        Ok(())
    }
}

async fn run_codex_bridge(path: PathBuf, initial: DesktopSessionJournal) -> Result<(), CliError> {
    use std::io::Write as _;
    use tokio::io::AsyncReadExt as _;

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(bridge_io)?;
    let port = listener.local_addr().map_err(bridge_io)?.port();
    {
        let mut pipe = std::io::stdout().lock();
        pipe.write_all(&port.to_be_bytes())
            .and_then(|()| pipe.flush())
            .map_err(bridge_io)?;
    }
    // If the launcher fails or is killed before committing, EOF releases
    // the listener. The foreground guard or a stale sweep owns the rollback.
    if !matches!(tokio::io::stdin().read_u8().await, Ok(1)) {
        return Ok(());
    }
    let journal = read_journal_file(&path)?;
    if journal.session_id != initial.session_id || journal.watcher_pid != Some(std::process::id()) {
        return Ok(());
    }
    tokio::select! {
        result = liftgate_codex_bridge::serve(listener, path.clone(), initial.session_id) => result.map_err(bridge_io),
        _ = wait_for_desktop_session_exit(&path, &journal, false) => finish_session_journal(&path, &journal).await,
    }
}
