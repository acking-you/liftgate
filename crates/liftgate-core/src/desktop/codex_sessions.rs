//! Desktop operations kept outside the App Server wire client.
use super::*;
use crate::cli::{CodexSessionAction, CodexSessionsArgs, CodexSide};
use liftgate_codex_bridge::Route;
use liftgate_codex_sessions::{Desktop, Error, Gateway, Pair};

/// The normal macOS instance can acknowledge a secondary Electron process
/// without actually receiving its URL. Use Launch Services for the existing
/// signed-in bundle. Without a native owner, only start the native profile.
#[cfg(target_os = "macos")]
fn active_native_bundle(bin: &DesktopAppBinary) -> Option<&Path> {
    let DesktopAppBinary::Direct { executable, .. } = bin;
    let macos = executable.parent()?;
    if !macos.ends_with("Contents/MacOS") {
        return None;
    }
    let bundle = macos.parent()?.parent()?;
    if bundle.extension()? != "app" {
        return None;
    }
    let profile = user_home_dir()
        .ok()?
        .join("Library/Application Support/Codex");
    electron_lock_owner(&profile).filter(|&pid| is_pid_alive(pid))?;
    Some(bundle)
}

struct Profiles<'a> {
    state: &'a StatePaths,
    native: &'a Path,
    sqlite: &'a Path,
}

impl Desktop for Profiles<'_> {
    fn lock_running_profile(&self, home: &Path) -> Option<File> {
        let dir = self.state.desktop_journals_dir();
        let path = dir.join(format!("{DEFAULT_CODEX_PROFILE}.json"));
        let session = home.parent()?;
        let data = session
            .parent()?
            .with_file_name(CODEX_APP_ISOLATED_PROFILE_DIR);
        if !path.is_file()
            || !home.join("config.toml").is_file()
            || liftgate_home_links::is_redirected(&[
                &dir,
                &path,
                &path.with_extension("lock"),
                &data,
            ])
        {
            return None;
        }
        let lock = lock_profile_journal(&path, DesktopKind::CodexApp).ok()?;
        let journal = read_journal_file(&path).ok()?;
        profile_is_running(&journal, session, &data)
            .ok()?
            .then_some(lock)
    }

    fn detach(&self, cmd: &mut std::process::Command) {
        configure_detached_command(cmd);
    }

    async fn gateway(&self, home: &Path, refresh: bool) -> Result<Gateway, Error> {
        let lock = self.lock_running_profile(home).ok_or(Error::Offline)?;
        let journal = self
            .state
            .desktop_journals_dir()
            .join(format!("{DEFAULT_CODEX_PROFILE}.json"));
        let file = home.join("agy-models.json");
        if liftgate_home_links::is_redirected(&[&journal.with_extension("route"), &file]) {
            return Err(Error::Overlap);
        }
        let owner = read_journal_file(&journal).map_err(|_| Error::Offline)?;
        let route = Route::load(&journal)?
            .filter(|r| r.session_id == owner.session_id && !r.app_token.is_empty() && r.port != 0)
            .ok_or(Error::Offline)?;
        if !owner.watcher_pid.is_some_and(is_pid_alive) {
            return Err(Error::Offline);
        }
        // Use the existing authenticated loopback bridge. This preserves
        // SSH, launch scope and provider selection without opening a new route.
        let cached = read_bounded_bytes(&file, MAX_DESKTOP_CONFIG_BYTES * 16).ok();
        let mut notified = None;
        let bytes = if refresh {
            let client = crate::client::GatewayClient::new(
                ([127, 0, 0, 1], route.port).into(),
                Some(route.app_token.clone()),
            );
            let bytes = client
                .fetch_codex_catalog_json_with_mode(
                    route.model_alias.as_deref().unwrap_or(&route.model),
                    Some(&route.tool_mode),
                )
                .await
                .map_err(|_| Error::Catalog)?;
            if !is_journal_session_still_running(&owner) {
                return Err(Error::Offline);
            }
            if cached.as_deref() != Some(&bytes) {
                write_file_atomic(&file, &bytes, false).map_err(|_| Error::Catalog)?;
                #[cfg(unix)]
                let changed = liftgate_codex_bridge::app_server::refresh(&control_socket(
                    &journal,
                    &owner.session_id,
                ))
                .await;
                #[cfg(not(unix))]
                let changed = false;
                notified = Some(changed);
            }
            bytes
        } else {
            cached.ok_or(Error::Catalog)?
        };
        Gateway::new(lock, route.port, route.app_token, &bytes, notified)
    }

    async fn open(&self, side: CodexSide, thread: Option<Uuid>) -> Result<(), Error> {
        match side {
            CodexSide::Native => {
                let thread = thread.ok_or(Error::Arguments)?;
                let bin = resolve_codex_app(None).map_err(|_| Error::Open)?;
                // Address the original Electron singleton. A global URL handler
                // may have been claimed by a different running desktop.
                let home = self.native.display().to_string();
                let args = [format!("codex://threads/{thread}")];
                let env = [
                    ("CODEX_HOME".into(), home),
                    (
                        "CODEX_SQLITE_HOME".into(),
                        self.sqlite.display().to_string(),
                    ),
                ];
                #[cfg(target_os = "macos")]
                if let Some(bundle) = active_native_bundle(&bin) {
                    let mut cmd = std::process::Command::new("/usr/bin/open");
                    cmd.arg("-a")
                        .arg(bundle)
                        .args(&args)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    apply_desktop_env(&mut cmd, &env);
                    let status = tokio::time::timeout(
                        Duration::from_secs(8),
                        tokio::process::Command::from(cmd)
                            .kill_on_drop(true)
                            .status(),
                    )
                    .await??;
                    return if status.success() {
                        Ok(())
                    } else {
                        Err(Error::Open)
                    };
                }
                spawn_desktop_application(
                    self.state,
                    DesktopKind::CodexApp,
                    &bin,
                    None,
                    &args,
                    &env,
                )
                .await
                .map_err(|_| Error::Open)?;
            }
            CodexSide::Liftgate => {
                let mut args = CodexAppArgs::default_interactive();
                args.resume = thread;
                launch_from_home(self.state, args, Some(self.native))
                    .await
                    .map_err(|_| Error::Open)?;
            }
        }
        Ok(())
    }
}

/// Run session operations without starting the gateway for local reads.
pub async fn codex_sessions(paths: &StatePaths, args: CodexSessionsArgs) -> Result<i32, CliError> {
    let state = liftgate_codex_home::physical_home(paths.root())?;
    let liftgate = liftgate_launcher_history::default_codex_home(&state);
    let absolute = |p: &Path| {
        std::path::absolute(p).map_err(|source| CliError::StateIo {
            path: p.to_owned(),
            source,
        })
    };
    let (native, sqlite) = match &args.action {
        CodexSessionAction::Mcp {
            native_home,
            native_sqlite_home,
            ..
        }
        | CodexSessionAction::RunTask {
            native_home,
            native_sqlite_home,
        } => {
            // Never adopt the managed App's environment as the original store.
            (
                liftgate_codex_home::physical_home(native_home)?,
                native_sqlite_home.clone(),
            )
        }
        _ => {
            let home = liftgate_codex_home::physical_home(&native_codex_home()?)?;
            if home == liftgate && std::env::var_os(liftgate_codex_home::SOURCE_HOME_ENV).is_none()
            {
                let native = user_home_dir()?.join(".codex");
                (liftgate_codex_home::physical_home(&native)?, None)
            } else {
                (home, liftgate_codex_home::sqlite_home_override())
            }
        }
    };
    let native_sqlite =
        liftgate_codex_home::profile_sqlite_home(&native, sqlite.as_deref().unwrap_or(&native))?;
    let explicit_cli = args.codex_bin.as_deref().map(absolute).transpose()?;
    let bundled = args
        .codex_bin
        .is_none()
        .then(|| resolve_codex_app(None).ok())
        .flatten()
        .as_ref()
        .and_then(bundled_codex_cli);
    let resolved = resolve_codex_command(explicit_cli.as_deref().or(bundled.as_deref()))?;
    let hosts = Profiles {
        state: paths,
        native: &native,
        sqlite: &native_sqlite,
    };
    Pair {
        workers: liftgate_codex_sessions::Workers::default(),
        explicit_cli,
        native_sqlite: native_sqlite.clone(),
        cli: resolved.program,
        cli_args: resolved.prefix_args,
        native: native.clone(),
        liftgate,
        state,
    }
    .run(&hosts, args.action)
    .await?;
    Ok(0)
}
