//! Supervised non-interactive version probing and update runners for supported coding harnesses.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use liftgate_harness::{
    ResolvedCommand, claude::resolve_claude_command, codex::resolve_codex_command,
    dsh::resolve_dsh_command, omp::resolve_omp_command, opencode::resolve_opencode_command,
    pi::resolve_pi_command,
};
use liftgate_package_manager::{
    CommandInvocation, FallbackPlan, NodePackageManager, PackageManagerStep,
    augmented_command_path_env, find_package_manager_tools, plan_fallback,
};
use liftgate_proxy_env::{OUTBOUND_PROXY_ENV_KEYS, merge_loopback_no_proxy};
use liftgate_types::{
    config::{AutoUpdateTarget, ProxyUrl},
    telemetry::AutoUpdateLastOutcome,
};
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::{ProbedTargetInfo, SingleTargetRunResult};

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const HARNESS_UPDATE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CHILD_CAPTURE_BYTES: u64 = 128 * 1024;

/// Pluggable OS child process-group / Job Object supervisor injected by the host runtime.
pub trait ChildGroupSupervisor: Send + Sync {
    /// Starts the child with the host's process isolation and supervision hooks.
    fn spawn(&self, cmd: Command) -> std::io::Result<Child>;

    /// Attaches an RAII process-group / Win32 Job Object guard kept alive until the child exits.
    fn attach_guard(&self, child: &Child) -> Option<Box<dyn Send + Sync>>;
}

/// Safe fallback child supervisor using `kill_on_drop(true)` and non-interactive git env flags.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultChildSupervisor;

impl ChildGroupSupervisor for DefaultChildSupervisor {
    fn spawn(&self, mut cmd: Command) -> std::io::Result<Child> {
        cmd.kill_on_drop(true)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .spawn()
    }

    fn attach_guard(&self, _child: &Child) -> Option<Box<dyn Send + Sync>> {
        None
    }
}

/// Resolves a third-party coding harness executable using `liftgate-harness`'s discovery rules.
#[must_use]
pub fn resolve_harness_for_target(target: AutoUpdateTarget) -> Option<ResolvedCommand> {
    match target {
        AutoUpdateTarget::Codex => resolve_codex_command(None).ok(),
        AutoUpdateTarget::Claude => resolve_claude_command(None).ok(),
        AutoUpdateTarget::Opencode => resolve_opencode_command(None).ok(),
        AutoUpdateTarget::Omp => resolve_omp_command(None).ok(),
        AutoUpdateTarget::Pi => resolve_pi_command(None).ok(),
        AutoUpdateTarget::Dsh => resolve_dsh_command(None).ok(),
        AutoUpdateTarget::Liftgate | AutoUpdateTarget::Agy | AutoUpdateTarget::Sidebar => None,
    }
}

/// Probes `<harness> --version` for `target`.
pub async fn probe_harness_info(
    target: AutoUpdateTarget,
    supervisor: &dyn ChildGroupSupervisor,
) -> ProbedTargetInfo {
    let Some(resolved) = resolve_harness_for_target(target) else {
        return ProbedTargetInfo::default();
    };
    let ver = probe_resolved_command_version(&resolved, supervisor).await;
    ProbedTargetInfo {
        binary_path: Some(resolved.program.display().to_string()),
        installed_version: ver,
    }
}

/// Where updater children run: under `supervisor`, stopped by `stop_rx`, downloading through
/// `proxy` (`None` keeps the proxy variables they inherit).
#[derive(Clone, Copy)]
pub(crate) struct ChildEnv<'a> {
    pub(crate) supervisor: &'a dyn ChildGroupSupervisor,
    pub(crate) stop_rx: &'a watch::Receiver<bool>,
    pub(crate) proxy: Option<&'a ProxyUrl>,
}

/// Executes a single non-interactive check or upgrade pass for a coding harness (`codex`,
/// `claude`, `opencode`, `omp`, `pi`, `dsh`), downloading through `proxy`.
pub async fn run_harness_target_pass(
    target: AutoUpdateTarget,
    check_only: bool,
    proxy: Option<&ProxyUrl>,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
) -> SingleTargetRunResult {
    let env = ChildEnv {
        supervisor,
        stop_rx,
        proxy,
    };
    gated_pass(target, check_only, env, || true).await
}

pub(crate) async fn gated_pass(
    target: AutoUpdateTarget,
    check_only: bool,
    env: ChildEnv<'_>,
    idle: impl Fn() -> bool + Send,
) -> SingleTargetRunResult {
    let Some(resolved) = resolve_harness_for_target(target) else {
        return SingleTargetRunResult {
            target,
            status: AutoUpdateLastOutcome::NotInstalled,
            previous_version: None,
            current_version: None,
            latest_version: None,
            note: "not installed in PATH".to_owned(),
        };
    };
    execute_resolved_target_pass(
        target,
        &resolved,
        None,
        check_only,
        env,
        || resolve_harness_for_target(target),
        idle,
    )
    .await
}

/// Checks or updates `resolved`. `re_resolve` finds the harness again after an update: a
/// Homebrew cask or keg swap deletes the versioned directory it ran from.
pub(crate) async fn execute_resolved_target_pass(
    target: AutoUpdateTarget,
    resolved: &ResolvedCommand,
    fallback_override: Option<&[PackageManagerStep]>,
    check_only: bool,
    env: ChildEnv<'_>,
    re_resolve: impl Fn() -> Option<ResolvedCommand> + Send,
    idle: impl Fn() -> bool + Send,
) -> SingleTargetRunResult {
    let deferred = || SingleTargetRunResult {
        target,
        status: AutoUpdateLastOutcome::DeferredBusy,
        previous_version: None,
        current_version: None,
        latest_version: None,
        note: "idle gate closed before updater launch".into(),
    };

    let before_version = probe_resolved_command_version(resolved, env.supervisor).await;
    if check_only && target != AutoUpdateTarget::Omp {
        let note = match &before_version {
            Some(v) => {
                format!("installed v{v} (run without `--check` to invoke `{target}` updater)")
            }
            None => format!("installed at {}", resolved.program.display()),
        };
        return SingleTargetRunResult {
            target,
            status: AutoUpdateLastOutcome::UpToDate,
            previous_version: before_version.clone(),
            current_version: before_version.clone(),
            latest_version: before_version,
            note,
        };
    }

    // DeepSeek Harness (`dsh`) treats positional tokens as `--profile <name>` and has no built-in
    // self-updater, so it upgrades directly through its owning package manager fallback chain.
    // Pi uses `update --self` so modern `@earendil-works/pi-coding-agent` updates only the CLI
    // binary (leaving user extensions untouched during idle sweeps), while legacy `< 0.73`
    // `@mariozechner/pi-coding-agent` (where bare `pi update` only updated extensions and exited 0)
    // rejects `--self` and falls over to its owning package manager.
    let primary_args: Option<&[&str]> = match target {
        AutoUpdateTarget::Codex => Some(&["update"]),
        AutoUpdateTarget::Claude => Some(&["update"]),
        AutoUpdateTarget::Opencode => Some(&["upgrade"]),
        AutoUpdateTarget::Omp => {
            if check_only {
                Some(&["update", "--check"])
            } else {
                Some(&["update"])
            }
        }
        AutoUpdateTarget::Pi => Some(&["update", "--self"]),
        AutoUpdateTarget::Dsh => None,
        AutoUpdateTarget::Liftgate | AutoUpdateTarget::Agy | AutoUpdateTarget::Sidebar => Some(&[]),
    };

    let fallback_plan = plan_fallback(
        target,
        CommandInvocation::new(&resolved.program, &resolved.prefix_args),
        find_package_manager_tools,
    );
    let context_paths = fallback_plan.context_paths().to_vec();

    if !idle() {
        return deferred();
    }
    let mut exec_res = match primary_args {
        Some(args) => {
            run_supervised_command_with_path(
                resolved,
                args,
                &context_paths,
                false,
                HARNESS_UPDATE_TIMEOUT,
                env,
            )
            .await
        }
        None => Err("no built-in self-update subcommand; delegating to package manager".to_owned()),
    };

    if exec_res.is_err() && !check_only {
        if !idle() {
            return deferred();
        }
        let steps = match fallback_override {
            Some(explicit) => explicit.to_vec(),
            None => resolve_fallback_steps(fallback_plan, env).await,
        };
        for step in steps {
            if !idle() {
                return deferred();
            }
            let fb_resolved = ResolvedCommand {
                program: step.program,
                prefix_args: Vec::new(),
            };
            let fb_refs: Vec<&str> = step.args.iter().map(String::as_str).collect();
            exec_res = run_supervised_command_with_path(
                &fb_resolved,
                &fb_refs,
                &context_paths,
                true,
                HARNESS_UPDATE_TIMEOUT,
                env,
            )
            .await;
            if exec_res.is_ok() {
                break;
            }
        }
    }

    match exec_res {
        Ok(output) => {
            // Versioned installs (Homebrew casks and kegs, `claude`) moved: probe the new one.
            let updated = re_resolve().unwrap_or_else(|| resolved.clone());
            let after_version = probe_resolved_command_version(&updated, env.supervisor)
                .await
                .or_else(|| before_version.clone());
            if check_only && target == AutoUpdateTarget::Omp {
                let lower = output.to_ascii_lowercase();
                let has_update = lower.contains("update available")
                    || (lower.contains("available") && !lower.contains("up to date"));
                return SingleTargetRunResult {
                    target,
                    status: if has_update {
                        AutoUpdateLastOutcome::UpdateAvailable
                    } else {
                        AutoUpdateLastOutcome::UpToDate
                    },
                    previous_version: before_version,
                    current_version: after_version.clone(),
                    latest_version: after_version,
                    note: summarize_child_output(&output, "checked"),
                };
            }

            let changed = match (&before_version, &after_version) {
                (Some(b), Some(a)) => b != a,
                _ => false,
            };
            if changed {
                let from_v = before_version
                    .clone()
                    .unwrap_or_else(|| "unknown".to_owned());
                let to_v = after_version
                    .clone()
                    .unwrap_or_else(|| "unknown".to_owned());
                tracing::info!(
                    harness = %target,
                    from = %from_v,
                    to = %to_v,
                    "automatically updated coding harness while gateway was idle"
                );
                SingleTargetRunResult {
                    target,
                    status: AutoUpdateLastOutcome::Updated,
                    previous_version: before_version,
                    current_version: after_version.clone(),
                    latest_version: after_version,
                    note: format!("auto-updated v{from_v} -> v{to_v}"),
                }
            } else {
                SingleTargetRunResult {
                    target,
                    status: AutoUpdateLastOutcome::UpToDate,
                    previous_version: before_version,
                    current_version: after_version.clone(),
                    latest_version: after_version,
                    note: "up to date".to_owned(),
                }
            }
        }
        Err(detail) => {
            tracing::warn!(harness = %target, error = %detail, "harness auto-update command failed");
            SingleTargetRunResult {
                target,
                status: AutoUpdateLastOutcome::Failed,
                previous_version: before_version.clone(),
                current_version: before_version,
                latest_version: None,
                note: detail,
            }
        }
    }
}

async fn resolve_fallback_steps(plan: FallbackPlan, env: ChildEnv<'_>) -> Vec<PackageManagerStep> {
    match plan {
        FallbackPlan::Ready { steps, .. } => steps,
        FallbackPlan::ProbeNode(node_plan) => {
            for (manager, tool) in node_plan.probes() {
                if let Some(root) =
                    probe_node_global_root(*manager, tool, node_plan.context_paths(), env).await
                    && let Some(step) = node_plan.verify_root(*manager, tool, &root)
                {
                    return vec![step];
                }
            }
            Vec::new()
        }
    }
}

async fn probe_node_global_root(
    manager: NodePackageManager,
    tool: &Path,
    context_paths: &[PathBuf],
    env: ChildEnv<'_>,
) -> Option<PathBuf> {
    let probe_cmd = ResolvedCommand {
        program: tool.to_path_buf(),
        prefix_args: Vec::new(),
    };
    let (out_bytes, _) = spawn_and_capture(
        &probe_cmd,
        manager.probe_args(),
        context_paths,
        true,
        false,
        VERSION_PROBE_TIMEOUT,
        env,
    )
    .await
    .ok()?;
    let stdout = String::from_utf8_lossy(&out_bytes);
    manager.parse_global_root_stdout(&stdout)
}

/// Runs a `ResolvedCommand` non-interactively with bounded stdout/stderr capture and timeout.
pub async fn run_supervised_resolved_command(
    resolved: &ResolvedCommand,
    extra_args: &[&str],
    max_duration: Duration,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
) -> Result<String, String> {
    let mut context_paths = Vec::with_capacity(1 + resolved.prefix_args.len());
    context_paths.push(resolved.program.clone());
    context_paths.extend(resolved.prefix_args.iter().cloned());
    let env = ChildEnv {
        supervisor,
        stop_rx,
        proxy: None,
    };
    run_supervised_command_with_path(
        resolved,
        extra_args,
        &context_paths,
        false,
        max_duration,
        env,
    )
    .await
}

async fn run_supervised_command_with_path(
    resolved: &ResolvedCommand,
    extra_args: &[&str],
    context_paths: &[PathBuf],
    prioritize_program_dir: bool,
    max_duration: Duration,
    env: ChildEnv<'_>,
) -> Result<String, String> {
    let (out_bytes, err_bytes) = spawn_and_capture(
        resolved,
        extra_args,
        context_paths,
        prioritize_program_dir,
        true,
        max_duration,
        env,
    )
    .await?;
    Ok(merge_captured_output(&out_bytes, &err_bytes))
}

async fn spawn_and_capture(
    resolved: &ResolvedCommand,
    extra_args: &[&str],
    context_paths: &[PathBuf],
    prioritize_program_dir: bool,
    capture_stderr: bool,
    max_duration: Duration,
    env: ChildEnv<'_>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let ChildEnv {
        supervisor,
        stop_rx,
        proxy,
    } = env;
    let mut cmd = Command::new(&resolved.program);
    cmd.args(&resolved.prefix_args)
        .args(extra_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if capture_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .env("CI", "1")
        .env("NONINTERACTIVE", "1")
        .env("NPM_CONFIG_YES", "true")
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        // Still refresh the cask and formula index: a stale one names downloads that are gone.
        .env("HOMEBREW_FORCE_API_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .env("HOMEBREW_NO_ASK", "1")
        .env("NO_COLOR", "1");
    if let Some(proxy) = proxy {
        let no_proxy = merge_loopback_no_proxy(
            std::env::var("NO_PROXY")
                .or_else(|_| std::env::var("no_proxy"))
                .ok()
                .as_deref(),
        );
        cmd.env("NO_PROXY", &no_proxy).env("no_proxy", &no_proxy);
        for &key in OUTBOUND_PROXY_ENV_KEYS {
            cmd.env(key, proxy.as_str());
        }
    }
    if let Some(path_env) =
        augmented_command_path_env(&resolved.program, context_paths, prioritize_program_dir)
    {
        cmd.env("PATH", path_env);
    }
    let mut child = supervisor
        .spawn(cmd)
        .map_err(|e| format!("failed to spawn `{}`: {e}", resolved.program.display()))?;
    let _group_guard = supervisor.attach_guard(&child);

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let read_out = async move {
        let mut buf = Vec::new();
        if let Some(out) = stdout_pipe {
            let _ = out
                .take(MAX_CHILD_CAPTURE_BYTES)
                .read_to_end(&mut buf)
                .await;
        }
        buf
    };
    let read_err = async move {
        let mut buf = Vec::new();
        if let Some(err) = stderr_pipe {
            let _ = err
                .take(MAX_CHILD_CAPTURE_BYTES)
                .read_to_end(&mut buf)
                .await;
        }
        buf
    };

    let mut stop_clone = stop_rx.clone();
    let wait_fut = async {
        let (out_bytes, err_bytes, wait_res) = tokio::join!(read_out, read_err, child.wait());
        (out_bytes, err_bytes, wait_res)
    };

    let outcome = tokio::select! {
        biased;
        Ok(_) = stop_clone.wait_for(|&stop| stop) => {
            return Err("aborted due to gateway shutdown".to_owned());
        }
        timed = timeout(max_duration, wait_fut) => timed,
    };

    let Ok((out_bytes, err_bytes, wait_res)) = outcome else {
        return Err(format!("timed out after {}s", max_duration.as_secs()));
    };
    let status = wait_res.map_err(|e| format!("wait failed: {e}"))?;
    if status.success() {
        Ok((out_bytes, err_bytes))
    } else {
        let combined = merge_captured_output(&out_bytes, &err_bytes);
        let detail = summarize_child_output(
            &combined,
            &format!("exited with status {}", status.code().unwrap_or(-1)),
        );
        Err(detail)
    }
}

/// Probes `<resolved> --version` and extracts a clean SemVer-like token.
pub async fn probe_resolved_command_version(
    resolved: &ResolvedCommand,
    supervisor: &dyn ChildGroupSupervisor,
) -> Option<String> {
    let (_stop_tx, stop_rx) = watch::channel(false);
    let output = run_supervised_resolved_command(
        resolved,
        &["--version"],
        VERSION_PROBE_TIMEOUT,
        supervisor,
        &stop_rx,
    )
    .await
    .ok()?;
    extract_clean_version_token(&output)
}

/// Extracts a clean SemVer-like version token (e.g. `0.171.0`, `2.1.326`, `19.2.1`) from `--version` output.
#[must_use]
pub fn extract_clean_version_token(raw: &str) -> Option<String> {
    let first_line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    for token in first_line.split(|c: char| c.is_whitespace() || c == '/' || c == '(' || c == ')') {
        let clean_punct = token.trim_matches(|c: char| c == ',' || c == ';');
        let trimmed = clean_punct
            .strip_prefix('v')
            .or_else(|| clean_punct.strip_prefix('V'))
            .unwrap_or(clean_punct);
        if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) && trimmed.contains('.') {
            return Some(trimmed.to_owned());
        }
    }
    Some(first_line.chars().take(48).collect())
}

fn merge_captured_output(stdout: &[u8], stderr: &[u8]) -> String {
    let out_s = String::from_utf8_lossy(stdout);
    let err_s = String::from_utf8_lossy(stderr);
    match (out_s.trim().is_empty(), err_s.trim().is_empty()) {
        (false, true) => out_s.trim().to_owned(),
        (true, false) => err_s.trim().to_owned(),
        (false, false) => format!("{}\n{}", out_s.trim(), err_s.trim()),
        (true, true) => String::new(),
    }
}

fn summarize_child_output(raw: &str, fallback: &str) -> String {
    let line = raw
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(fallback);
    line.chars().take(140).collect()
}
