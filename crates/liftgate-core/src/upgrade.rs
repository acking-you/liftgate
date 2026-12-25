//! Liftgate-specific idle checks and managed gateway restarts around shared release installation.
use crate::{daemon, error::CliError, state::StatePaths};
pub use liftgate_upgrade::*;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::{process::Command, sync::watch};

#[cfg(test)]
mod tests;

pub async fn execute_upgrade(
    state_paths: &StatePaths,
    args: &UpgradeArgs,
    current_exe: &Path,
) -> Result<UpgradeOutcome, CliError> {
    execute_upgrade_with_progress(state_paths, args, current_exe, None).await
}

pub(crate) enum IdleSelfUpgradeOutcome {
    UpToDate {
        current_version: String,
        latest_version: String,
    },
    SkippedPackagedBundle {
        current_version: String,
        bundle_kind: &'static str,
    },
    DeferredBusy {
        current_version: String,
        target_version: String,
    },
    Installed {
        from_version: String,
        to_version: String,
        liftgate_exe: PathBuf,
    },
}

/// Checks GitHub Releases while idle, stages and verifies `SHA256SUMS` + `--version`, re-checks
/// `is_idle` right before modifying disk binaries, and atomically replaces `liftgate` and `lg`
/// without stopping the caller process (allowing a managed daemon to spawn a detached respawn helper).
pub(crate) async fn stage_and_install_upgrade_if_idle<F>(
    state_paths: &StatePaths,
    args: &UpgradeArgs,
    current_exe: &Path,
    mut is_idle: F,
) -> Result<IdleSelfUpgradeOutcome, CliError>
where
    F: FnMut() -> bool,
{
    if let Some(bundle_kind) = detect_packaged_bundle_kind(current_exe) {
        return Ok(IdleSelfUpgradeOutcome::SkippedPackagedBundle {
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            bundle_kind,
        });
    }
    let proxy = resolve_upgrade_proxy(state_paths, args.proxy.as_deref())?;
    let release = Product::Liftgate
        .check(
            args,
            current_exe,
            proxy.as_ref().map(liftgate_types::config::ProxyUrl::as_str),
            None,
        )
        .await?;
    let current_version = release.outcome.current_version.clone();
    let target_version = release.outcome.target_version.clone();
    if !release.should_install {
        return Ok(IdleSelfUpgradeOutcome::UpToDate {
            current_version,
            latest_version: target_version,
        });
    }
    if !is_idle() {
        return Ok(IdleSelfUpgradeOutcome::DeferredBusy {
            current_version,
            target_version,
        });
    }
    let staged = release
        .stage(&state_paths.ensure_ephemeral_dir()?, None)
        .await?;
    if !is_idle() {
        return Ok(IdleSelfUpgradeOutcome::DeferredBusy {
            current_version,
            target_version,
        });
    }
    let liftgate_exe = staged.executable().to_owned();
    staged.install()?;
    Ok(IdleSelfUpgradeOutcome::Installed {
        from_version: current_version,
        to_version: target_version,
        liftgate_exe,
    })
}

pub async fn execute_upgrade_with_progress(
    state_paths: &StatePaths,
    args: &UpgradeArgs,
    current_exe: &Path,
    progress: Option<watch::Sender<TransferProgress>>,
) -> Result<UpgradeOutcome, CliError> {
    let proxy = resolve_upgrade_proxy(state_paths, args.proxy.as_deref())?;
    let release = Product::Liftgate
        .check(
            args,
            current_exe,
            proxy.as_ref().map(liftgate_types::config::ProxyUrl::as_str),
            progress.as_ref(),
        )
        .await?;
    if !release.should_install {
        return Ok(release.outcome);
    }
    let staged = release
        .stage(&state_paths.ensure_ephemeral_dir()?, progress.as_ref())
        .await?;
    let new_daemon_exe = staged.executable().to_owned();
    let previous = if args.no_restart {
        None
    } else {
        daemon::stop_registered_daemon(state_paths).await?
    };

    let mut outcome = match staged.install() {
        Ok(outcome) => outcome,
        Err(error) => {
            if let Some(previous) = previous
                && let Ok(serve_cfg) = daemon::serve_args_from_daemon_state(state_paths, &previous)
            {
                let _ =
                    daemon::start_daemon_with_exe(state_paths, Some(current_exe), serve_cfg, false)
                        .await;
            }
            return Err(error.into());
        }
    };
    if let Some(previous) = previous {
        let legacy_target =
            SemVer::parse(&outcome.tag).is_some_and(|v| (v.major, v.minor, v.patch) < (0, 3, 17));
        let new_daemon_exe = new_daemon_exe.as_path();
        let restart = if legacy_target {
            restart_legacy_binary(state_paths, new_daemon_exe, previous).await
        } else {
            restart_as_before(state_paths, new_daemon_exe, &previous).await
        };
        outcome.daemon_restarted = restart.unwrap_or_else(|err| {
            tracing::warn!(error = %err, "installed release but could not restart gateway");
            false
        });
    }

    Ok(outcome)
}

async fn restart_as_before(
    paths: &StatePaths,
    exe: &Path,
    previous: &crate::state::DaemonState,
) -> Result<bool, CliError> {
    let serve_cfg = daemon::serve_args_from_daemon_state(paths, previous)?;
    daemon::start_daemon_with_exe(paths, Some(exe), serve_cfg, false).await?;
    Ok(true)
}

async fn restart_legacy_binary(
    paths: &StatePaths,
    exe: &Path,
    mut previous: crate::state::DaemonState,
) -> Result<bool, CliError> {
    let _control = daemon::registration::control_lock(paths).await?;
    if paths.read_daemon()?.is_some() {
        return Ok(false);
    }
    previous.pid = 0;
    previous.shutdown_token.clear();
    paths.write_daemon(&previous)?;
    let status = Command::new(exe)
        .arg("--state-dir")
        .arg(paths.root())
        .arg("restart")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map_err(|source| CliError::DaemonSpawn { source })?;
    Ok(status.success())
}

/// `--proxy`, else `AGY_PROXY`, else the default proxy.
fn resolve_upgrade_proxy(
    state_paths: &StatePaths,
    cli_proxy: Option<&str>,
) -> Result<Option<liftgate_types::config::ProxyUrl>, CliError> {
    let settings = state_paths.read_settings()?;
    let env_proxy = std::env::var("AGY_PROXY").ok();
    state_paths.resolve_effective_default_proxy(cli_proxy.or(env_proxy.as_deref()), &settings)
}
