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

    wait_for_desktop_session_exit(&journal, false).await;
    cleanup_session_journal(&args.journal, &journal);
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MsixLaunchSpec {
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
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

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
    kind: DesktopKind,
    journal_path: &Path,
    guard: &mut ForegroundJournalGuard,
    tracked_pids: Vec<u32>,
    wait_foreground: bool,
    headline_text: &str,
    kv_rows: Vec<(&'static str, String)>,
) -> Result<DesktopLaunchOutcome, CliError> {
    if let Some(journal) = guard.journal.as_mut() {
        journal.tracked_pids = tracked_pids;
        write_journal_file(journal_path, journal)?;
    }

    if wait_foreground {
        if let Some(journal) = guard.journal.as_ref() {
            wait_for_desktop_session_exit(journal, true).await;
        }
        guard.finish();
        return Ok(DesktopLaunchOutcome {
            kind,
            headline: headline_text.to_owned(),
            rows: kv_rows,
            restored_sessions: None,
            waited_foreground: true,
            watcher_fallback_warn: false,
        });
    }

    match spawn_detached_watcher(journal_path) {
        Ok(watcher_pid) => {
            if let Some(journal) = guard.journal.as_mut() {
                journal.watcher_pid = Some(watcher_pid);
                let _ = write_journal_file(journal_path, journal);
            }
            guard.disarm();
            Ok(DesktopLaunchOutcome {
                kind,
                headline: headline_text.to_owned(),
                rows: kv_rows,
                restored_sessions: None,
                waited_foreground: false,
                watcher_fallback_warn: false,
            })
        }
        Err(_) => {
            if let Some(journal) = guard.journal.as_ref() {
                wait_for_desktop_session_exit(journal, true).await;
            }
            guard.finish();
            Ok(DesktopLaunchOutcome {
                kind,
                headline: headline_text.to_owned(),
                rows: kv_rows,
                restored_sessions: None,
                waited_foreground: true,
                watcher_fallback_warn: true,
            })
        }
    }
}

fn spawn_detached_watcher(journal_path: &Path) -> Result<u32, CliError> {
    let current_exe =
        std::env::current_exe().map_err(|source| CliError::DesktopAppLaunchFailed {
            app: "liftgate watcher",
            source: DesktopLaunchError::LocateCurrentExe(source),
        })?;
    let mut cmd = std::process::Command::new(&current_exe);
    cmd.arg("__desktop-watch")
        .arg("--journal")
        .arg(journal_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_detached_command(&mut cmd);

    #[cfg(windows)]
    let _inherit_guard = crate::daemon::StdioInheritGuard::suspend_current();

    let child = cmd
        .spawn()
        .map_err(|source| CliError::DesktopAppLaunchFailed {
            app: "liftgate watcher",
            source: DesktopLaunchError::Spawn {
                executable: current_exe,
                source,
            },
        })?;
    #[cfg(windows)]
    drop(_inherit_guard);

    Ok(child.id())
}

async fn wait_for_desktop_session_exit(journal: &DesktopSessionJournal, honor_ctrl_c: bool) {
    let mut consecutive_dead_checks: u8 = 0;
    loop {
        if !is_journal_session_still_running(journal) {
            consecutive_dead_checks = consecutive_dead_checks.saturating_add(1);
            if consecutive_dead_checks >= 2 {
                break;
            }
        } else {
            consecutive_dead_checks = 0;
        }

        if honor_ctrl_c {
            tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => break,
                () = tokio::time::sleep(Duration::from_millis(600)) => {}
            }
        } else {
            tokio::time::sleep(Duration::from_millis(900)).await;
        }
    }
}

pub(super) fn is_journal_session_still_running(journal: &DesktopSessionJournal) -> bool {
    if journal.tracked_pids.iter().copied().any(is_pid_alive) {
        return true;
    }
    match journal.kind {
        DesktopKind::ClaudeDesktop => {
            !find_running_desktop_pids(DesktopKind::ClaudeDesktop, journal.explicit_bin.as_deref())
                .is_empty()
        }
        DesktopKind::CodexApp => {
            if journal.tracked_pids.is_empty() {
                !find_running_desktop_pids(DesktopKind::CodexApp, journal.explicit_bin.as_deref())
                    .is_empty()
            } else {
                false
            }
        }
    }
}
