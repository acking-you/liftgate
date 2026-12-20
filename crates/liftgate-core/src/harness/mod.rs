//! Async child-process and terminal-window launchers for supported coding harnesses
//! (`lg cc`, `lg cx`, `lg oc`, `lg omp`, `lg pi`, `lg dsh`), delegating synchronous command
//! discovery, config generation, and CLI flag classification to `liftgate-harness`.

mod claude;
mod codex;
mod dsh;
mod native;
pub(crate) use native::{check_original_home, open_local_app};
pub use native::{local_sign_ins, run_native};
mod omp;
mod opencode;
mod pi;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use liftgate_types::config::DEFAULT_TURN_TIMEOUT_SECS;
use tokio::process::Command;
use tokio::task::JoinSet;

use crate::error::CliError;
use crate::state::StatePaths;
use crate::terminal::TerminalLaunchSpec;

pub use claude::{prepare_claude_terminal_spec, run_claude};
pub use codex::{prepare_codex_terminal_spec, run_codex};
pub use dsh::{prepare_dsh_terminal_spec, run_dsh};
pub use liftgate_harness::ResolvedCommand;
pub(crate) use liftgate_harness::codex::toml_inline_string;
pub use omp::{prepare_omp_terminal_spec, run_omp};
pub use opencode::{prepare_opencode_terminal_spec, run_opencode};
pub use pi::{prepare_pi_terminal_spec, run_pi};

pub(super) const DEFAULT_REQUEST_TIMEOUT_MS: u64 = DEFAULT_TURN_TIMEOUT_SECS * 1_000;

/// Only a launcher explicitly pointed at a new remote may request its key.
/// Management commands, forwarded harness arguments and local runs stay noninteractive.
pub fn harness_remote(command: &crate::cli::Commands) -> Option<&str> {
    use crate::cli::Commands;
    use liftgate_harness::{claude, codex, dsh, omp, opencode, pi};

    let (remote, key) = match command {
        Commands::Claude(a)
            if a.remote.is_some()
                && !a.desktop
                && matches!(
                    claude::classify_claude_invocation(&a.passthrough_args),
                    claude::ClaudeInvocationKind::DirectPassthrough
                ) =>
        {
            return None;
        }
        Commands::Claude(a) => (&a.remote, &a.api_key),
        Commands::ClaudeDesktop(a) => (&a.remote, &a.api_key),
        Commands::Codex(a)
            if a.remote.is_some()
                && !a.app
                && matches!(
                    codex::classify_codex_invocation(&a.passthrough_args),
                    codex::CodexInvocationKind::DirectPassthrough
                        | codex::CodexInvocationKind::NativeUpdate
                ) =>
        {
            return None;
        }
        Commands::Codex(a) => (&a.remote, &a.api_key),
        Commands::CodexApp(a) => (&a.remote, &a.api_key),
        Commands::WorkBuddy(a) | Commands::WorkBuddyAi(a) => (&a.remote, &a.api_key),
        Commands::Opencode(a)
            if a.remote.is_some()
                && matches!(
                    opencode::classify_opencode_invocation(&a.passthrough_args),
                    opencode::OpenCodeInvocationKind::DirectPassthrough
                ) =>
        {
            return None;
        }
        Commands::Opencode(a) => (&a.remote, &a.api_key),
        Commands::Omp(a)
            if a.remote.is_some()
                && matches!(
                    omp::classify_omp_invocation(&a.passthrough_args),
                    omp::OmpInvocationKind::DirectPassthrough
                ) =>
        {
            return None;
        }
        Commands::Omp(a) => (&a.remote, &a.api_key),
        Commands::Pi(a)
            if a.remote.is_some()
                && matches!(
                    pi::classify_pi_invocation(&a.passthrough_args),
                    pi::PiInvocationKind::DirectPassthrough
                ) =>
        {
            return None;
        }
        Commands::Pi(a) => (&a.remote, &a.api_key),
        Commands::Dsh(a)
            if a.remote.is_some()
                && matches!(
                    dsh::classify_dsh_invocation(&a.passthrough_args),
                    dsh::DshInvocationKind::DirectPassthrough
                ) =>
        {
            return None;
        }
        Commands::Dsh(a) => (&a.remote, &a.api_key),
        _ => return None,
    };
    remote.as_deref().filter(|_| key.is_none())
}

pub fn resolve_claude_command(explicit: Option<&Path>) -> Result<ResolvedCommand, CliError> {
    Ok(liftgate_harness::claude::resolve_claude_command(explicit)?)
}

pub fn resolve_codex_command(explicit: Option<&Path>) -> Result<ResolvedCommand, CliError> {
    Ok(liftgate_harness::codex::resolve_codex_command(explicit)?)
}

pub fn resolve_opencode_command(explicit: Option<&Path>) -> Result<ResolvedCommand, CliError> {
    Ok(liftgate_harness::opencode::resolve_opencode_command(
        explicit,
    )?)
}

pub fn resolve_omp_command(explicit: Option<&Path>) -> Result<ResolvedCommand, CliError> {
    Ok(liftgate_harness::omp::resolve_omp_command(explicit)?)
}

pub fn resolve_pi_command(explicit: Option<&Path>) -> Result<ResolvedCommand, CliError> {
    Ok(liftgate_harness::pi::resolve_pi_command(explicit)?)
}

pub fn resolve_dsh_command(explicit: Option<&Path>) -> Result<ResolvedCommand, CliError> {
    Ok(liftgate_harness::dsh::resolve_dsh_command(explicit)?)
}

/// `env` with what the launched harness's agent needs to reach Liftgate's API.
pub(super) fn launch_env_set(
    mut env: Vec<(String, String)>,
    target: &crate::daemon::ActiveGatewayTarget,
) -> Vec<(String, String)> {
    env.extend(target.launch_env());
    env
}

pub(super) fn command_from_terminal_spec(spec: &TerminalLaunchSpec) -> Command {
    let mut cmd = Command::new(&spec.program);
    cmd.env_remove("LG_ASSISTANT_SEGMENT");
    // Never inherit credentials or target overrides from an enclosing launch.
    // The selected target supplies its own environment below.
    for key in [
        "AGY_GATEWAY_API_KEY",
        "LIFTGATE_API_KEY",
        "AGY_REMOTE",
        "LIFTGATE_REMOTE",
    ] {
        cmd.env_remove(key);
    }
    cmd.args(&spec.args);
    if let Some(ref cwd) = spec.cwd {
        cmd.current_dir(cwd);
    }
    for key in &spec.env_remove {
        cmd.env_remove(key);
    }
    for (k, v) in &spec.env_set {
        cmd.env(k, v);
    }
    cmd
}

pub(super) async fn spawn_and_wait_interactive(
    state_paths: &StatePaths,
    tool: &'static str,
    program_path: &Path,
    mut cmd: Command,
) -> Result<i32, CliError> {
    let _active_session_guard = state_paths.register_active_client_session(tool);
    if let Ok(cwd) = std::env::current_dir() {
        // Harnesses such as OpenCode report `$PWD` as their working directory. A parent that
        // changed directory without updating `PWD` (e.g. Python `subprocess.run(cwd=...)`)
        // would otherwise point the model at the wrong project.
        if let Some(pwd) = stale_pwd_override(&cwd, std::env::var_os("PWD").as_deref()) {
            cmd.env("PWD", pwd);
        }
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let mut child = cmd.spawn().map_err(|source| CliError::HarnessSpawn {
        tool,
        path: program_path.to_path_buf(),
        source,
    })?;

    let mut sig_tasks = JoinSet::new();
    sig_tasks.spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });

    let status = child
        .wait()
        .await
        .map_err(|source| CliError::HarnessSpawn {
            tool,
            path: program_path.to_path_buf(),
            source,
        })?;

    Ok(status.code().unwrap_or(1))
}

/// Returns `cwd` when an inherited `PWD` is set but does not name the same directory, keeping a
/// matching (possibly symlinked, e.g. `/tmp` vs `/private/tmp`) `PWD` untouched.
fn stale_pwd_override(cwd: &Path, pwd: Option<&OsStr>) -> Option<PathBuf> {
    let pwd = Path::new(pwd?);
    let same_dir = pwd.is_absolute()
        && match (std::fs::canonicalize(pwd), std::fs::canonicalize(cwd)) {
            (Ok(a), Ok(b)) => a == b,
            _ => pwd == cwd,
        };
    (!same_dir).then(|| cwd.to_path_buf())
}
