//! Cross-platform process launcher for the installed Liftgate Sidebar desktop bundle.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use liftgate_cli_args::SidebarLaunchArgs;
use liftgate_core::state::{StatePaths, resolve_effective_target_mode};
use liftgate_executable_path::{canonicalize_clean, own_program};

use crate::error::SidebarInstallError;
use crate::inspect_sidebar_status;

/// Launches the installed Liftgate Sidebar desktop app (or `LIFTGATE_SIDEBAR_BIN` override).
/// Never places API keys or secrets on `argv`.
pub fn launch_sidebar(
    state_paths: &StatePaths,
    args: &SidebarLaunchArgs,
) -> Result<PathBuf, SidebarInstallError> {
    let executable = resolve_launch_executable(state_paths)?;
    let cli = own_program().map_err(|source| SidebarInstallError::LaunchFailed {
        path: executable.clone(),
        source,
    })?;
    let cli = canonicalize_clean(&cli);
    let (mut cmd, wait) = launch_command(&executable, &cli, args.foreground);
    cmd.arg("--state-dir")
        .arg(canonicalize_clean(state_paths.root()));
    if let Some(listen) = args.listen {
        cmd.arg("--listen").arg(listen.to_string());
    }
    if let Some(remote) = args
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // Validate before propagating the target to another process. Only a
        // saved name or a gateway address without credentials belongs on argv.
        resolve_effective_target_mode(None, Some(remote), None, &state_paths.read_settings()?)?;
        cmd.arg("--remote").arg(remote);
    }
    if let Some(edge) = args.edge {
        cmd.arg("--edge").arg(edge.as_str());
    }
    if let Some(lang) = args.lang {
        cmd.arg("--lang").arg(lang.as_str());
    }
    if args.expanded {
        cmd.arg("--expanded");
    }

    if wait {
        let status = cmd
            .status()
            .map_err(|source| SidebarInstallError::LaunchFailed {
                path: executable.clone(),
                source,
            })?;
        if !status.success() {
            return Err(SidebarInstallError::LaunchFailed {
                path: executable,
                source: std::io::Error::other(format!("sidebar exited with status {status}")),
            });
        }
        return Ok(executable);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _child = cmd
        .spawn()
        .map_err(|source| SidebarInstallError::LaunchFailed {
            path: executable.clone(),
            source,
        })?;
    Ok(executable)
}

fn launch_command(executable: &Path, cli: &Path, foreground: bool) -> (Command, bool) {
    // A raw child of lg inherits its macOS privacy identity, including at
    // login. LaunchServices gives the signed app its own Accessibility grant.
    // Start a separate process so Sidebar can forward arguments to its owner.
    #[cfg(target_os = "macos")]
    if executable.ends_with("Liftgate Sidebar.app/Contents/MacOS/liftgate_sidebar")
        && let Some(app) = executable.ancestors().nth(3)
    {
        let mut open = Command::new("/usr/bin/open");
        open.args(["-n", "-g"]);
        if foreground {
            open.arg("-W");
        }
        let mut env = std::ffi::OsString::from("LIFTGATE_SIDEBAR_CLI=");
        env.push(cli);
        open.arg("--env").arg(env).arg(app).arg("--args");
        // Without -W, open returns as soon as the launch is accepted.
        return (open, true);
    }
    let mut cmd = Command::new(executable);
    cmd.env("LIFTGATE_SIDEBAR_CLI", cli);
    (cmd, foreground)
}

fn resolve_launch_executable(state_paths: &StatePaths) -> Result<PathBuf, SidebarInstallError> {
    if let Ok(raw) = std::env::var("LIFTGATE_SIDEBAR_BIN") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    let status = inspect_sidebar_status(state_paths)?;
    let manifest = status
        .manifest
        .filter(|_| status.installed)
        .ok_or(SidebarInstallError::NotInstalled)?;
    Ok(PathBuf::from(manifest.executable_path))
}
