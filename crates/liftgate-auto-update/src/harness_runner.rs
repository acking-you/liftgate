//! Supervised non-interactive version probing and update runners for supported coding harnesses.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[cfg(not(windows))]
use liftgate_harness::fs_util::is_executable_file;
use liftgate_harness::{
    ResolvedCommand,
    claude::resolve_claude_command,
    codex::resolve_codex_command,
    dsh::resolve_dsh_command,
    fs_util::{canonicalize_clean, split_expanded_path_var},
    omp::resolve_omp_command,
    opencode::resolve_opencode_command,
    pi::resolve_pi_command,
};
use liftgate_types::{config::AutoUpdateTarget, telemetry::AutoUpdateLastOutcome};
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::{ProbedTargetInfo, SingleTargetRunResult};

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const HARNESS_UPDATE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CHILD_CAPTURE_BYTES: u64 = 128 * 1024;
const MAX_CMD_SHIM_BYTES: u64 = 64 * 1024;

/// Pluggable OS child process-group / Job Object supervisor injected by the host runtime.
pub trait ChildGroupSupervisor: Send + Sync {
    /// Applies pre-spawn process isolation settings (`process_group(0)` / Win32 creation flags).
    fn configure_command(&self, cmd: &mut Command);

    /// Attaches an RAII process-group / Win32 Job Object guard kept alive until the child exits.
    fn attach_guard(&self, child: &Child) -> Option<Box<dyn Send + Sync>>;
}

/// Safe fallback child supervisor using `kill_on_drop(true)` and non-interactive git env flags.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultChildSupervisor;

impl ChildGroupSupervisor for DefaultChildSupervisor {
    fn configure_command(&self, cmd: &mut Command) {
        cmd.kill_on_drop(true)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat");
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
        AutoUpdateTarget::Liftgate | AutoUpdateTarget::Agy => None,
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

/// Executes a single non-interactive check or upgrade pass for a coding harness (`codex`, `claude`, `opencode`, `omp`).
pub async fn run_harness_target_pass(
    target: AutoUpdateTarget,
    check_only: bool,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
) -> SingleTargetRunResult {
    gated_pass(target, check_only, supervisor, stop_rx, || true).await
}

pub(crate) async fn gated_pass(
    target: AutoUpdateTarget,
    check_only: bool,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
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

    let before_version = probe_resolved_command_version(&resolved, supervisor).await;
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
    // self-updater, so it upgrades directly through its owning Node package manager.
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
        AutoUpdateTarget::Pi => Some(&["update"]),
        AutoUpdateTarget::Dsh => None,
        AutoUpdateTarget::Liftgate | AutoUpdateTarget::Agy => Some(&[]),
    };

    if !idle() {
        return deferred();
    }
    let mut exec_res = match primary_args {
        Some(args) => {
            run_supervised_resolved_command(
                &resolved,
                args,
                HARNESS_UPDATE_TIMEOUT,
                supervisor,
                stop_rx,
            )
            .await
        }
        None => Err("no built-in self-update subcommand; delegating to package manager".to_owned()),
    };

    if exec_res.is_err()
        && !check_only
        && let Some((fallback_cmd, fallback_args)) =
            detect_package_manager_fallback(target, &resolved, supervisor, stop_rx).await
    {
        let fb_resolved = ResolvedCommand {
            program: fallback_cmd,
            prefix_args: Vec::new(),
        };
        let fb_refs: Vec<&str> = fallback_args.iter().map(String::as_str).collect();
        if !idle() {
            return deferred();
        }
        exec_res = run_supervised_resolved_command(
            &fb_resolved,
            &fb_refs,
            HARNESS_UPDATE_TIMEOUT,
            supervisor,
            stop_rx,
        )
        .await;
    }

    match exec_res {
        Ok(output) => {
            let after_version = probe_resolved_command_version(&resolved, supervisor)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClaudeNodeManager {
    Pnpm,
    Bun,
    Npm,
}

impl ClaudeNodeManager {
    fn tool_name(self) -> &'static str {
        match self {
            Self::Pnpm => "pnpm",
            Self::Bun => "bun",
            Self::Npm => "npm",
        }
    }

    fn install_args(self, pkg: &str) -> Vec<String> {
        match self {
            Self::Pnpm => vec!["add".to_owned(), "-g".to_owned(), pkg.to_owned()],
            Self::Bun | Self::Npm => vec!["install".to_owned(), "-g".to_owned(), pkg.to_owned()],
        }
    }

    fn probe_args(self) -> &'static [&'static str] {
        match self {
            Self::Pnpm | Self::Npm => &["root", "-g"],
            Self::Bun => &["pm", "ls", "-g"],
        }
    }

    fn store_dir_name(self) -> Option<&'static str> {
        match self {
            Self::Pnpm => Some(".pnpm"),
            Self::Bun => Some(".bun"),
            Self::Npm => None,
        }
    }
}

async fn detect_package_manager_fallback(
    target: AutoUpdateTarget,
    resolved: &ResolvedCommand,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
) -> Option<(PathBuf, Vec<String>)> {
    let claude_paths = if target == AutoUpdateTarget::Claude {
        claude_effective_paths(resolved)
    } else {
        Vec::new()
    };
    let mut probed_roots: Vec<(&'static str, PathBuf)> = Vec::new();
    for &manager in claude_node_manager_candidates(target, resolved, &claude_paths) {
        if let Some(tool) = find_tool_in_path(manager.tool_name())
            && let Some(root) = probe_node_global_root(manager, &tool, supervisor, stop_rx).await
        {
            let owned = claude_paths_owned_by_global_root(&claude_paths, manager, &root);
            probed_roots.push((manager.tool_name(), root));
            if owned {
                break;
            }
        }
    }
    detect_package_manager_fallback_with(target, resolved, find_tool_in_path, |name, _| {
        probed_roots
            .iter()
            .find(|(m, _)| *m == name)
            .map(|(_, root)| root.clone())
    })
}

fn normalize_path_for_match(path: &Path) -> String {
    let raw = canonicalize_clean(path)
        .to_string_lossy()
        .replace('\\', "/");
    let (prefix, rest) = if let Some(after_unc) = raw.strip_prefix("//") {
        ("//", after_unc)
    } else if let Some(after_root) = raw.strip_prefix('/') {
        ("/", after_root)
    } else if raw.as_bytes().get(1) == Some(&b':')
        && raw.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && let Some((drive, tail)) = raw.split_at_checked(2)
    {
        (drive, tail.trim_start_matches('/'))
    } else {
        ("", raw.as_str())
    };

    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            other => stack.push(other),
        }
    }

    let joined = stack.join("/");
    let combined = match (prefix, joined.is_empty()) {
        ("", _) => joined,
        ("/" | "//", true) => prefix.to_owned(),
        ("/" | "//", false) => format!("{prefix}{joined}"),
        (drive, true) => drive.to_owned(),
        (drive, false) => format!("{drive}/{joined}"),
    };
    combined.trim_end_matches('/').to_ascii_lowercase()
}

fn resolved_has_path_marker(resolved: &ResolvedCommand, marker: &str) -> bool {
    normalize_path_for_match(&resolved.program).contains(marker)
        || resolved
            .prefix_args
            .iter()
            .any(|arg| normalize_path_for_match(arg).contains(marker))
}

fn is_homebrew_path(path_str: &str) -> bool {
    path_str.contains("/homebrew/")
        || path_str.contains("/Cellar/")
        || path_str.contains("/Caskroom/")
        || path_str.contains("/linuxbrew/")
}

/// Collects `resolved.program`, `resolved.prefix_args`, and any target script path referenced
/// by a plain-text Node `cmd-shim` (`$PNPM_HOME/claude` on Unix, `claude.cmd` / `claude.ps1`
/// on Windows), where `pnpm` generates wrapper scripts instead of symlinks.
fn claude_effective_paths(resolved: &ResolvedCommand) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(2 + resolved.prefix_args.len());
    out.push(resolved.program.clone());
    if let Some(target) = unwrap_node_cmd_shim_target(&resolved.program) {
        out.push(target);
    }
    for arg in &resolved.prefix_args {
        out.push(arg.clone());
        if let Some(target) = unwrap_node_cmd_shim_target(arg) {
            out.push(target);
        }
    }
    out
}

fn unwrap_node_cmd_shim_target(path: &Path) -> Option<PathBuf> {
    use std::io::Read as _;

    if normalize_path_for_match(path).contains("@anthropic-ai/claude-code") {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CMD_SHIM_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_CMD_SHIM_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_CMD_SHIM_BYTES || buf.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    let trimmed_start = text.trim_start_matches('\u{feff}').trim_start();
    if !trimmed_start.starts_with("#!") && !trimmed_start.starts_with('@') {
        return None;
    }
    let shim_dir = path.parent()?;
    parse_cmd_shim_package_script(text, shim_dir, "@anthropic-ai/claude-code")
}

fn parse_cmd_shim_package_script(text: &str, shim_dir: &Path, pkg_marker: &str) -> Option<PathBuf> {
    for line in text.lines() {
        let lower_line = line.to_ascii_lowercase();
        if lower_line.contains("node_path") || lower_line.contains("prepend_path") {
            continue;
        }
        let mut rest = line;
        while let Some((_, after_open)) = rest.split_once('"') {
            let Some((quoted, after_close)) = after_open.split_once('"') else {
                break;
            };
            rest = after_close;
            let slash_quoted = quoted.replace('\\', "/");
            let lower_q = slash_quoted.to_ascii_lowercase();
            if !lower_q.contains(pkg_marker)
                || slash_quoted.contains(';')
                || lower_q.ends_with("/node_modules")
                || lower_q.contains("/node_modules:")
            {
                continue;
            }
            if let Some(rel) = slash_quoted.strip_prefix("$basedir/") {
                return Some(shim_dir.join(rel));
            }
            if (lower_q.starts_with("%~dp0/") || lower_q.starts_with("%dp0%/"))
                && let Some((_, rel)) = slash_quoted.split_once('/')
            {
                return Some(shim_dir.join(rel));
            }
            let has_win_drive = slash_quoted.as_bytes().get(1) == Some(&b':')
                && slash_quoted
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphabetic);
            let candidate = Path::new(quoted);
            if candidate.is_absolute() || slash_quoted.starts_with('/') || has_win_drive {
                return Some(candidate.to_path_buf());
            }
        }
    }
    None
}

fn claude_node_manager_candidates(
    target: AutoUpdateTarget,
    resolved: &ResolvedCommand,
    effective_paths: &[PathBuf],
) -> &'static [ClaudeNodeManager] {
    if target != AutoUpdateTarget::Claude {
        return &[];
    }
    let canon = canonicalize_clean(&resolved.program);
    if is_homebrew_path(&canon.to_string_lossy()) {
        return &[];
    }
    let has_marker = |marker: &str| {
        effective_paths
            .iter()
            .any(|p| normalize_path_for_match(p).contains(marker))
    };
    if !has_marker("@anthropic-ai/claude-code") {
        return &[];
    }
    if has_marker("/pnpm/") || has_marker("/.pnpm/") {
        &[ClaudeNodeManager::Pnpm]
    } else if has_marker("/.bun/") || has_marker("/bun/") {
        &[ClaudeNodeManager::Bun]
    } else {
        // Generic paths (including custom `globalDir` locations without a manager marker)
        // are matched strictly by whichever manager's probed global root owns the path.
        &[
            ClaudeNodeManager::Npm,
            ClaudeNodeManager::Pnpm,
            ClaudeNodeManager::Bun,
        ]
    }
}

fn claude_paths_owned_by_global_root(
    effective_paths: &[PathBuf],
    manager: ClaudeNodeManager,
    global_root: &Path,
) -> bool {
    let normalized_root = normalize_path_for_match(global_root);
    if normalized_root.is_empty() {
        return false;
    }
    let lexical_pkg_root = format!("{normalized_root}/@anthropic-ai/claude-code");
    let canonical_pkg_root =
        normalize_path_for_match(&global_root.join("@anthropic-ai/claude-code"));

    let mut store_prefixes = Vec::with_capacity(2);
    if let Some(store) = manager.store_dir_name() {
        store_prefixes.push(format!("{normalized_root}/{store}/"));
        // `pnpm` global layout v5 places `.pnpm/` alongside `node_modules/`
        // (`<global-dir>/5/.pnpm/...`) while `pnpm root -g` prints `<global-dir>/5/node_modules`.
        if manager == ClaudeNodeManager::Pnpm
            && let Some(parent) = normalized_root.strip_suffix("/node_modules")
            && !parent.is_empty()
            && !parent.ends_with(':')
        {
            store_prefixes.push(format!("{parent}/{store}/"));
        }
    }

    let is_under_pkg_root = |normalized: &str, pkg_root: &str| {
        !pkg_root.is_empty()
            && (normalized == pkg_root
                || normalized
                    .strip_prefix(pkg_root)
                    .is_some_and(|rest| rest.starts_with('/')))
    };
    let matches_pkg = |path: &Path| {
        let normalized = normalize_path_for_match(path);
        if is_under_pkg_root(&normalized, &lexical_pkg_root)
            || is_under_pkg_root(&normalized, &canonical_pkg_root)
        {
            return true;
        }
        if store_prefixes
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
        {
            return normalized.ends_with("/node_modules/@anthropic-ai/claude-code")
                || normalized.contains("/node_modules/@anthropic-ai/claude-code/");
        }
        false
    };
    effective_paths.iter().any(|p| matches_pkg(p))
}

async fn probe_node_global_root(
    manager: ClaudeNodeManager,
    tool: &Path,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
) -> Option<PathBuf> {
    let mut cmd = Command::new(tool);
    cmd.args(manager.probe_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("CI", "1")
        .env("NONINTERACTIVE", "1")
        .env("NO_COLOR", "1");
    supervisor.configure_command(&mut cmd);

    let mut child = cmd.spawn().ok()?;
    let _group_guard = supervisor.attach_guard(&child);

    let stdout_pipe = child.stdout.take();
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

    let mut stop_clone = stop_rx.clone();
    let wait_fut = async { tokio::join!(read_out, child.wait()) };
    let outcome = tokio::select! {
        biased;
        Ok(_) = stop_clone.wait_for(|&stop| stop) => return None,
        timed = timeout(VERSION_PROBE_TIMEOUT, wait_fut) => timed,
    };

    let Ok((out_bytes, Ok(status))) = outcome else {
        return None;
    };
    if !status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out_bytes);
    match manager {
        ClaudeNodeManager::Pnpm | ClaudeNodeManager::Npm => stdout
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(PathBuf::from),
        ClaudeNodeManager::Bun => parse_bun_global_root_from_pm_ls(&stdout),
    }
}

pub(crate) fn parse_bun_global_root_from_pm_ls(stdout: &str) -> Option<PathBuf> {
    // `bun pm ls -g` prints `<globalDir> node_modules (<count>)` on its header line,
    // reflecting the actual configured `install.globalDir` / `BUN_INSTALL_GLOBAL_DIR` rather
    // than deriving it from `globalBinDir`.
    for line in stdout.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        let Some((global_dir, suffix)) = line.rsplit_once(" node_modules") else {
            continue;
        };
        if !suffix.is_empty() && !suffix.starts_with(' ') && !suffix.starts_with('(') {
            continue;
        }
        let global_dir = global_dir.trim();
        if !global_dir.is_empty() {
            return Some(PathBuf::from(global_dir).join("node_modules"));
        }
    }
    None
}

pub(crate) fn detect_package_manager_fallback_with(
    target: AutoUpdateTarget,
    resolved: &ResolvedCommand,
    find_tool: impl Fn(&str) -> Option<PathBuf>,
    global_root: impl Fn(&str, &Path) -> Option<PathBuf>,
) -> Option<(PathBuf, Vec<String>)> {
    let canon = canonicalize_clean(&resolved.program);
    let path_str = canon.to_string_lossy();
    let has_path_marker = |marker: &str| resolved_has_path_marker(resolved, marker);
    let is_homebrew = is_homebrew_path(&path_str);

    if target == AutoUpdateTarget::Claude {
        if is_homebrew {
            return find_tool("brew")
                .map(|brew| (brew, vec!["upgrade".to_owned(), "claude-code".to_owned()]));
        }
        // Only fall back to a Node package manager for Claude Code when the resolved
        // binary, script, or `cmd-shim` comes from `@anthropic-ai/claude-code` and a candidate
        // manager's probed global root actually owns it, so native, project-local,
        // or differently prefixed installs are never shadowed by a second global copy.
        let claude_paths = claude_effective_paths(resolved);
        for &manager in claude_node_manager_candidates(target, resolved, &claude_paths) {
            let tool_name = manager.tool_name();
            let Some(tool) = find_tool(tool_name) else {
                continue;
            };
            let Some(root) = global_root(tool_name, &tool) else {
                continue;
            };
            if claude_paths_owned_by_global_root(&claude_paths, manager, &root) {
                return Some((
                    tool,
                    manager.install_args("@anthropic-ai/claude-code@latest"),
                ));
            }
        }
        return None;
    }

    let brew_package = match target {
        AutoUpdateTarget::Codex => Some("codex"),
        AutoUpdateTarget::Opencode => Some("opencode"),
        AutoUpdateTarget::Claude
        | AutoUpdateTarget::Omp
        | AutoUpdateTarget::Pi
        | AutoUpdateTarget::Dsh
        | AutoUpdateTarget::Liftgate
        | AutoUpdateTarget::Agy => None,
    };
    if is_homebrew
        && let Some(pkg) = brew_package
        && let Some(brew) = find_tool("brew")
    {
        return Some((brew, vec!["upgrade".to_owned(), pkg.to_owned()]));
    }

    let node_pkg = match target {
        AutoUpdateTarget::Pi => Some(if has_path_marker("@mariozechner/pi-coding-agent") {
            "@mariozechner/pi-coding-agent@latest"
        } else {
            "@earendil-works/pi-coding-agent@latest"
        }),
        AutoUpdateTarget::Dsh => Some("@deepseek-ai/dsh@latest"),
        _ => None,
    };

    if let Some(npm_pkg) = node_pkg {
        if (has_path_marker("/pnpm/") || has_path_marker("/.pnpm/"))
            && let Some(pnpm) = find_tool("pnpm")
        {
            return Some((
                pnpm,
                vec!["add".to_owned(), "-g".to_owned(), npm_pkg.to_owned()],
            ));
        }
        if (has_path_marker("/.bun/") || has_path_marker("/bun/"))
            && let Some(bun) = find_tool("bun")
        {
            return Some((
                bun,
                vec!["install".to_owned(), "-g".to_owned(), npm_pkg.to_owned()],
            ));
        }
        if let Some(npm) = find_tool("npm") {
            return Some((
                npm,
                vec!["install".to_owned(), "-g".to_owned(), npm_pkg.to_owned()],
            ));
        }
        if let Some(pnpm) = find_tool("pnpm") {
            return Some((
                pnpm,
                vec!["add".to_owned(), "-g".to_owned(), npm_pkg.to_owned()],
            ));
        }
        if let Some(bun) = find_tool("bun") {
            return Some((
                bun,
                vec!["install".to_owned(), "-g".to_owned(), npm_pkg.to_owned()],
            ));
        }
    }

    if target == AutoUpdateTarget::Codex
        && let Some(npm) = find_tool("npm")
    {
        return Some((
            npm,
            vec![
                "install".to_owned(),
                "-g".to_owned(),
                "@openai/codex@latest".to_owned(),
            ],
        ));
    }
    None
}

fn find_tool_in_path(name: &str) -> Option<PathBuf> {
    for dir in split_expanded_path_var() {
        #[cfg(windows)]
        {
            for ext in ["cmd", "exe", "bat"] {
                let candidate = dir.join(format!("{name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Runs a `ResolvedCommand` non-interactively with bounded stdout/stderr capture and timeout.
pub async fn run_supervised_resolved_command(
    resolved: &ResolvedCommand,
    extra_args: &[&str],
    max_duration: Duration,
    supervisor: &dyn ChildGroupSupervisor,
    stop_rx: &watch::Receiver<bool>,
) -> Result<String, String> {
    let mut cmd = Command::new(&resolved.program);
    cmd.args(&resolved.prefix_args)
        .args(extra_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("CI", "1")
        .env("NONINTERACTIVE", "1")
        .env("NPM_CONFIG_YES", "true")
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .env("NO_COLOR", "1");
    supervisor.configure_command(&mut cmd);

    let mut child = cmd
        .spawn()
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
    let combined = merge_captured_output(&out_bytes, &err_bytes);
    if status.success() {
        Ok(combined)
    } else {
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
