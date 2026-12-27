//! Cross-platform process launcher for the installed Liftgate Sidebar desktop bundle.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use liftgate_cli_args::SidebarLaunchArgs;
use liftgate_core::state::StatePaths;
use liftgate_executable_path::{canonicalize_clean, own_program};

use crate::error::SidebarInstallError;
use crate::read_installed_manifest;

/// Launches the installed Liftgate Sidebar desktop app (or `LIFTGATE_SIDEBAR_BIN` override).
/// Never places API keys or secrets on `argv`.
pub fn launch_sidebar(
    state_paths: &StatePaths,
    args: &SidebarLaunchArgs,
) -> Result<PathBuf, SidebarInstallError> {
    let executable = resolve_launch_executable(state_paths)?;
    let mut cmd = Command::new(&executable);
    let cli = own_program().map_err(|source| SidebarInstallError::LaunchFailed {
        path: executable.clone(),
        source,
    })?;
    cmd.env("LIFTGATE_SIDEBAR_CLI", canonicalize_clean(&cli));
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

    if args.foreground {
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
    let manifest =
        read_installed_manifest(state_paths)?.ok_or(SidebarInstallError::NotInstalled)?;
    let exe = PathBuf::from(&manifest.executable_path);
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(SidebarInstallError::NotInstalled)
    }
}
