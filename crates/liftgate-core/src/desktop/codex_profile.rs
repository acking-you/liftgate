use super::*;

// ---------------------------------------------------------------------------
// Codex App Zero-Pollution Seeding
// ---------------------------------------------------------------------------

/// Keep the catalog in Liftgate's state, outside disposable homes. Refreshing
/// one gateway or tool mode must not change another provider's model list.
pub(super) fn codex_gateway_info(
    state_paths: &StatePaths,
    target: &crate::daemon::ActiveGatewayTarget,
    model: String,
    mode: &str,
    catalog: &[u8],
) -> Result<DesktopLaunchOutcome, CliError> {
    state_paths.ensure_root_dir()?;
    let base = target.scoped_base_url();
    let id = liftgate_home_links::home_id(&[base.as_bytes(), mode.as_bytes()]);
    let path = state_paths
        .root()
        .join("codex-catalogs")
        .join(format!("{id}.json"));
    write_file_atomic(&path, catalog, true)?;
    let catalog =
        dunce::canonicalize(&path).map_err(|source| CliError::StateIo { path, source })?;
    let slash = catalog.to_string_lossy().replace('\\', "/");
    let auth = if target.client.endpoint().is_https() {
        "Paired device (use lg cxa with this remote, keep the machine key private)".to_owned()
    } else if target.client.has_credential() {
        format!(
            "Environment variable ({})",
            liftgate_codex_home::GATEWAY_KEY_ENV
        )
    } else {
        "None".to_owned()
    };
    let mut rows = vec![
        ("Name", "Liftgate".to_owned()),
        ("Base URL", format!("{base}/v1")),
        ("Authentication", auth),
    ];
    // Codex accepts HTTP catalog URLs on loopback only. HTTPS remotes
    // managed by the launcher use a device credential, never an App key.
    let endpoint = target.client.endpoint();
    if !endpoint.is_https()
        && (endpoint.host().eq_ignore_ascii_case("localhost")
            || endpoint
                .socket_addr()
                .is_some_and(|addr| addr.ip().is_loopback()))
    {
        let url = crate::client::codex_catalog_path(&base, &model, Some(mode));
        rows.push(("Provider TOML", format!("model_catalog_url = {url:?}")));
    }
    rows.extend([
        ("Default model", model),
        (
            "Top-level fallback",
            format!("model_catalog_json = {slash:?}"),
        ),
        (
            "Without cached search",
            "web_search = \"disabled\"  # only if this gateway lacks cached search".to_owned(),
        ),
    ]);
    Ok(DesktopLaunchOutcome {
        kind: DesktopKind::CodexApp,
        headline: "Codex App · Gateway or custom provider".to_owned(),
        rows,
        restored_sessions: None,
        waited_foreground: false,
        watcher_fallback_warn: false,
    })
}

/// The user's own Codex home, also from inside a Codex session `lg cx` started.
pub(crate) fn native_codex_home() -> Result<PathBuf, CliError> {
    liftgate_codex_home::native_home_override()
        .map_or_else(|| user_home_dir().map(|home| home.join(".codex")), Ok)
}

#[expect(
    clippy::too_many_arguments,
    reason = "isolated CODEX_HOME builder receives validated session parameters directly"
)]
pub fn seed_codex_home(
    codex_home: &Path,
    source_codex_dir: Option<&Path>,
    gateway_base_url: &str,
    primary_model: &str,
    auth_token: &str,
    catalog_bytes: &[u8],
    no_bypass: bool,
    no_code_mode: bool,
    code_mode_only: bool,
) -> Result<(), CliError> {
    seed_desktop_profile(
        codex_home,
        source_codex_dir,
        auth_token,
        catalog_bytes,
        None,
        liftgate_codex_home::DesktopConfig {
            gateway_base_url,
            primary_model,
            catalog_path: &codex_home.join("agy-models.json"),
            no_bypass,
            approve_for_me: false,
            no_code_mode,
            code_mode_only,
        },
    )
}

pub(super) fn seed_desktop_profile(
    codex_home: &Path,
    source_codex_dir: Option<&Path>,
    auth_token: &str,
    catalog_bytes: &[u8],
    images: Option<(&str, &[String])>,
    settings: liftgate_codex_home::DesktopConfig<'_>,
) -> Result<(), CliError> {
    fs::create_dir_all(codex_home).map_err(|source| CliError::StateIo {
        path: codex_home.to_path_buf(),
        source,
    })?;

    // Codex may read the generated configuration from a different working directory.
    let codex_home = dunce::canonicalize(codex_home).map_err(|source| CliError::StateIo {
        path: codex_home.to_owned(),
        source,
    })?;
    let catalog_path = codex_home.join("agy-models.json");
    write_file_atomic(&catalog_path, catalog_bytes, false)?;

    liftgate_codex_home::DesktopConfig {
        catalog_path: &catalog_path,
        ..settings
    }
    .write_with_images(source_codex_dir, &codex_home, images)?;

    // Always synthesize a clean API-key `auth.json` (`0o600`) paired with
    // `cli_auth_credentials_store = "file"` and `forced_login_method = "api"` in `config.toml`.
    // Copying `~/.codex/auth.json` would leak the user's ChatGPT OAuth session into `app-server`,
    // causing Codex App to sign into their ChatGPT account and spawn remote cloud executors
    // instead of routing through Liftgate.
    liftgate_codex_home::write_gateway_auth(&codex_home, auth_token)?;

    if let Some(src_dir) = source_codex_dir {
        for doc_name in ["AGENTS.md", "instructions.md"] {
            let src_doc = src_dir.join(doc_name);
            let dest = codex_home.join(doc_name);
            if !dest.exists()
                && let Ok(bytes) = read_bounded_bytes(&src_doc, MAX_USER_DOC_COPY_BYTES)
            {
                let _ = write_file_atomic(&dest, &bytes, false);
            }
        }
    }

    Ok(())
}

// Retain the public entry point used by callers that prepare disposable homes.
pub use seed_codex_home as seed_ephemeral_codex_home;

#[cfg(unix)]
pub(super) fn electron_lock_owner(profile_dir: &Path) -> Option<u32> {
    let target = fs::read_link(profile_dir.join("SingletonLock")).ok()?;
    let pid = target.to_str()?.rsplit('-').next()?.parse::<u32>().ok()?;
    (pid > 0).then_some(pid)
}

pub(super) fn is_electron_profile_locked(profile_dir: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;

        let lockfile = profile_dir.join("lockfile");
        if !lockfile.is_file() {
            return false;
        }
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&lockfile)
        {
            Ok(_) => false,
            Err(err) => matches!(err.raw_os_error(), Some(32 | 33)),
        }
    }

    #[cfg(unix)]
    {
        electron_lock_owner(profile_dir).map_or_else(
            || {
                profile_dir.join("SingletonLock").is_symlink()
                    && !find_running_desktop_pids(DesktopKind::CodexApp, None).is_empty()
            },
            is_pid_alive,
        )
    }
}

/// Serialize cold starts, route changes and explicit restarts. A racing
/// opener waits for the first launch to publish its actual Electron owner.
pub(super) async fn reserve_codex_profile(path: &Path) -> Result<File, CliError> {
    let until = tokio::time::Instant::now() + Duration::from_secs(40);
    loop {
        match lock_profile_journal(path, DesktopKind::CodexApp) {
            Err(CliError::StateIo { source, .. })
                if source.kind() == std::io::ErrorKind::WouldBlock
                    && tokio::time::Instant::now() < until =>
            {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            result => return result,
        }
    }
}

/// Check the exact profile and Electron owner without cleaning up a stale
/// journal. Session registration may only touch a live managed copy.
pub(super) fn profile_is_running(
    journal: &DesktopSessionJournal,
    session: &Path,
    data: &Path,
) -> Result<bool, CliError> {
    let busy = || CliError::CodexProfileInUse {
        path: session.join("codex-home"),
    };
    if journal.kind != DesktopKind::CodexApp
        || !matches!(&journal.payload, DesktopSessionPayload::CodexProfile {
            session_dir, user_data_dir: Some(owner_dir)
        } if session_dir == session && owner_dir == data)
    {
        return Err(busy());
    }
    if !is_journal_session_still_running(journal) {
        return Ok(false);
    }
    #[cfg(unix)]
    if !electron_lock_owner(data)
        .is_some_and(|pid| journal.tracked_pids.contains(&pid) && is_pid_alive(pid))
    {
        return Err(busy());
    }
    Ok(true)
}

pub(super) fn current_profile(
    path: &Path,
    session: &Path,
    data: &Path,
) -> Result<Option<DesktopSessionJournal>, CliError> {
    let busy = || CliError::CodexProfileInUse {
        path: session.join("codex-home"),
    };
    match read_journal_file(path) {
        Ok(journal) => {
            if profile_is_running(&journal, session, data)? {
                return Ok(Some(journal));
            }
            cleanup_locked_journal(path, &journal)?;
        }
        Err(CliError::StateIo { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if is_electron_profile_locked(data) {
        return Err(busy());
    }
    Ok(None)
}

pub(super) async fn restart_codex_profile(
    path: &Path,
    journal: &DesktopSessionJournal,
    data: &Path,
) -> Result<(), CliError> {
    let mut running =
        find_running_desktop_pids(DesktopKind::CodexApp, journal.explicit_bin.as_deref());
    running.retain(|pid| journal.tracked_pids.contains(pid));
    #[cfg(unix)]
    {
        let owner = electron_lock_owner(data);
        running.retain(|pid| Some(*pid) == owner);
    }
    terminate_specific_pids(&running).await;
    if is_journal_session_still_running(journal) {
        return Err(CliError::CodexProfileInUse {
            path: data.to_owned(),
        });
    }
    cleanup_locked_journal(path, journal)
}

#[cfg(unix)]
pub(super) fn control_socket(journal: &Path, id: &str) -> PathBuf {
    // macOS has a 104-byte sockaddr_un path limit.
    let key = liftgate_home_links::home_id(&[id.as_bytes()]);
    journal.with_file_name(format!("{}.sock", key.get(..16).unwrap_or(&key)))
}

pub(crate) fn bundled_codex_cli(app: &DesktopAppBinary) -> Option<PathBuf> {
    let executable = match app {
        DesktopAppBinary::Direct { executable, .. } => executable,
        #[cfg(windows)]
        DesktopAppBinary::WindowsMsix {
            executable_full, ..
        } => executable_full,
    };
    let dir = executable.parent()?;
    let resources = if dir.ends_with("Contents/MacOS") {
        dir.parent()?.join("Resources")
    } else {
        dir.join("resources")
    };
    let cli = format!("codex{}", std::env::consts::EXE_SUFFIX);
    [
        resources.join("codex-cli/CodexCLI.app/Contents/MacOS/codex"),
        resources.join("codex-cli").join(&cli),
        resources.join(cli),
    ]
    .into_iter()
    .find(|path| is_executable_file(path))
}

#[cfg(unix)]
pub(super) fn install_catalog_refresh(
    env: &mut Vec<(String, String)>,
    app: &DesktopAppBinary,
    cli: Option<&Path>,
    guard: &ForegroundJournalGuard,
) -> Result<(), CliError> {
    use std::os::unix::fs::PermissionsExt as _;

    let bundled = bundled_codex_cli(app);
    let Some(program) = cli.or(bundled.as_deref()) else {
        return Ok(());
    };
    let socket = control_socket(&guard.journal_path, &guard.journal.session_id);
    if socket.as_os_str().len() >= 104 {
        return Ok(());
    }
    let wrapper = socket.with_extension("cli");
    let map = |source| CliError::StateIo {
        path: wrapper.clone(),
        source,
    };
    let host = std::env::current_exe().map_err(map)?;
    // The App also invokes CODEX_CLI_PATH from MCP servers with a filtered
    // environment. Those launches need the real CLI even without our variables.
    // Quote the executable as one POSIX literal. No credentials go in the shim.
    let literal = program.to_string_lossy().replace('\'', "'\\''");
    let script = format!("#!/bin/sh\nset -eu\ncli='{literal}'\n")
        + r#"server=no
desktop=no
for arg do
  case "$arg" in
    app-server) server=yes ;;
    --analytics-default-enabled) desktop=yes ;;
    --startup-*|--print-startup-config|--help|--version|--listen*|daemon|proxy)
      exec "$cli" "$@" ;;
  esac
done
if [ "$server" = yes ] && [ "$desktop" = yes ] && [ -n "${LIFTGATE_APP_HOST:-}" ]; then
  exec "$LIFTGATE_APP_HOST" __codex-app-stdio -- "$@"
fi
exec "$cli" "$@"
"#;
    write_file_atomic(&wrapper, script.as_bytes(), true)?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).map_err(map)?;
    env.retain(|(k, _)| k != "CODEX_CLI_PATH");
    env.extend([
        ("LIFTGATE_APP_HOST".into(), host.display().to_string()),
        ("LIFTGATE_APP_CLI".into(), program.display().to_string()),
        ("LIFTGATE_APP_SYNC".into(), socket.display().to_string()),
        ("CODEX_CLI_PATH".into(), wrapper.display().to_string()),
    ]);
    Ok(())
}

#[cfg(unix)]
pub async fn run_codex_app_stdio(args: &[std::ffi::OsString]) -> Result<i32, CliError> {
    let env_path = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .ok_or(CliError::CodexAppConfig(
                "missing App Server launch environment",
            ))
    };
    let socket = env_path("LIFTGATE_APP_SYNC")?;
    if args.is_empty() {
        return liftgate_codex_bridge::app_server::relay(&socket, &env_path("LIFTGATE_APP_PIPE")?)
            .await
            .map_err(|source| CliError::DesktopAppLaunchFailed {
                app: "Codex App Server",
                source: DesktopLaunchError::Bridge(source),
            });
    }
    let cli = env_path("LIFTGATE_APP_CLI")?;
    liftgate_codex_bridge::app_server::launch(&cli, args, &socket)
        .await
        .map_err(|source| CliError::DesktopAppLaunchFailed {
            app: "Codex App Server",
            source: DesktopLaunchError::Spawn {
                executable: cli,
                source,
            },
        })
}
