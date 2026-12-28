//! Ownership-verified Homebrew (`brew`) and Node (`npm`, `pnpm`, `bun`) package-manager
//! fallback chains for coding harnesses (`codex`, `claude`, `opencode`, `omp`, `pi`, `dsh`).

#![forbid(unsafe_code)]

mod shim;
mod tool_lookup;

use std::path::{Path, PathBuf};

use liftgate_executable_path::canonicalize_clean;
use liftgate_types::config::AutoUpdateTarget;

pub use tool_lookup::{augmented_command_path_env, find_package_manager_tools};

use shim::{
    collect_effective_paths, extract_segment_after_ci, has_win_drive, match_node_package,
    normalize_path, read_bounded_file,
};

/// Borrowed view of a resolved harness command (`program` plus optional launcher `prefix_args`).
#[derive(Clone, Copy, Debug)]
pub struct CommandInvocation<'a> {
    pub program: &'a Path,
    pub prefix_args: &'a [PathBuf],
}

impl<'a> CommandInvocation<'a> {
    #[must_use]
    pub const fn new(program: &'a Path, prefix_args: &'a [PathBuf]) -> Self {
        Self {
            program,
            prefix_args,
        }
    }
}

/// One non-interactive package-manager upgrade command in a harness fallback chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageManagerStep {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Supported Node ecosystem package managers for global harness upgrades.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodePackageManager {
    Npm,
    Pnpm,
    Bun,
}

impl NodePackageManager {
    #[must_use]
    pub const fn tool_name(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Bun => "bun",
        }
    }

    #[must_use]
    pub const fn probe_args(self) -> &'static [&'static str] {
        match self {
            Self::Npm | Self::Pnpm => &["root", "-g"],
            Self::Bun => &["pm", "ls", "-g"],
        }
    }

    #[must_use]
    pub fn install_args(self, package_at_latest: &str) -> Vec<String> {
        let verb = match self {
            Self::Pnpm => "add",
            Self::Npm | Self::Bun => "install",
        };
        vec![
            verb.to_owned(),
            "-g".to_owned(),
            package_at_latest.to_owned(),
        ]
    }

    #[must_use]
    pub fn parse_global_root_stdout(self, stdout: &str) -> Option<PathBuf> {
        match self {
            Self::Npm | Self::Pnpm => stdout
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .map(PathBuf::from),
            Self::Bun => parse_bun_global_root(stdout),
        }
    }

    const fn store_dir(self) -> Option<&'static str> {
        match self {
            Self::Npm => None,
            Self::Pnpm => Some(".pnpm"),
            Self::Bun => Some(".bun"),
        }
    }
}

fn parse_bun_global_root(stdout: &str) -> Option<PathBuf> {
    for line in stdout.lines().map(str::trim) {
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

/// Result of synchronous pre-probe fallback inspection.
#[derive(Clone, Debug)]
pub enum FallbackPlan {
    /// Ownership already settled without spawning any Node global-root probes.
    Ready {
        steps: Vec<PackageManagerStep>,
        context_paths: Vec<PathBuf>,
    },
    /// Candidate `(manager, executable)` probes required to verify global-root ownership.
    ProbeNode(NodeProbePlan),
}

impl FallbackPlan {
    #[must_use]
    pub fn context_paths(&self) -> &[PathBuf] {
        match self {
            Self::Ready { context_paths, .. } => context_paths,
            Self::ProbeNode(plan) => plan.context_paths(),
        }
    }
}

/// Ordered `(NodePackageManager, executable)` probes for a Node-packaged harness invocation.
#[derive(Clone, Debug)]
pub struct NodeProbePlan {
    effective_paths: Vec<PathBuf>,
    installed_pkg: String,
    upgrade_pkg: &'static str,
    probes: Vec<(NodePackageManager, PathBuf)>,
}

impl NodeProbePlan {
    #[must_use]
    pub fn probes(&self) -> &[(NodePackageManager, PathBuf)] {
        &self.probes
    }

    #[must_use]
    pub fn context_paths(&self) -> &[PathBuf] {
        &self.effective_paths
    }

    /// Verifies whether `global_root` reported by `tool` owns this invocation; when it does,
    /// returns the upgrade step bound to that exact `tool` executable.
    #[must_use]
    pub fn verify_root(
        &self,
        manager: NodePackageManager,
        tool: &Path,
        global_root: &Path,
    ) -> Option<PackageManagerStep> {
        paths_owned_by_global_root(
            &self.effective_paths,
            &self.installed_pkg,
            manager,
            global_root,
        )
        .then(|| PackageManagerStep {
            program: tool.to_path_buf(),
            args: manager.install_args(&format!("{}@latest", self.upgrade_pkg)),
        })
    }
}

/// Inspects `invocation` and either settles Homebrew/empty fallback immediately or produces the
/// ordered list of distinct `(NodePackageManager, executable)` probes to verify.
#[must_use]
pub fn plan_fallback(
    target: AutoUpdateTarget,
    invocation: CommandInvocation<'_>,
    find_tools: impl Fn(&str, &[PathBuf]) -> Vec<PathBuf>,
) -> FallbackPlan {
    let Some(spec) = harness_spec(target) else {
        return FallbackPlan::Ready {
            steps: Vec::new(),
            context_paths: vec![invocation.program.to_path_buf()],
        };
    };

    let effective_paths = collect_effective_paths(invocation, spec.node_packages);

    // 1. Direct Homebrew `Caskroom/<cask>` or non-JS-runtime `Cellar/<formula>` keg link.
    if let Some(steps) = plan_homebrew_keg(&effective_paths, &find_tools) {
        return FallbackPlan::Ready {
            steps,
            context_paths: effective_paths,
        };
    }

    // 2. Node global package path (`npm`, `pnpm`, `bun` via symlink, `node.exe <script>`,
    //    plain-text `cmd-shim`, or Windows `.bunx` sidecar).
    if let Some((installed_pkg, upgrade_pkg, managers)) =
        classify_node_package(&effective_paths, spec.node_packages)
    {
        let mut probes = Vec::new();
        for &manager in managers {
            for tool in find_tools(manager.tool_name(), &effective_paths) {
                probes.push((manager, tool));
            }
        }
        return if probes.is_empty() {
            FallbackPlan::Ready {
                steps: Vec::new(),
                context_paths: effective_paths,
            }
        } else {
            FallbackPlan::ProbeNode(NodeProbePlan {
                effective_paths,
                installed_pkg,
                upgrade_pkg,
                probes,
            })
        };
    }

    // 3. Non-symlinked Homebrew Cask executable explicitly recorded as an absolute artifact
    //    path inside `<brew_prefix>/Caskroom/<cask>/.metadata/INSTALL_RECEIPT.json`.
    let steps = detect_homebrew_receipt_step(
        spec.brew_casks,
        invocation.program,
        &effective_paths,
        &find_tools,
    )
    .into_iter()
    .collect();
    FallbackPlan::Ready {
        steps,
        context_paths: effective_paths,
    }
}

/// Synchronous convenience wrapper around [`plan_fallback`] probing candidate Node tools in order
/// until one reports a `global_root` that owns `invocation`.
#[must_use]
pub fn resolve_fallback_chain(
    target: AutoUpdateTarget,
    invocation: CommandInvocation<'_>,
    find_tools: impl Fn(&str, &[PathBuf]) -> Vec<PathBuf>,
    mut node_global_root: impl FnMut(NodePackageManager, &Path) -> Option<PathBuf>,
) -> Vec<PackageManagerStep> {
    match plan_fallback(target, invocation, find_tools) {
        FallbackPlan::Ready { steps, .. } => steps,
        FallbackPlan::ProbeNode(plan) => plan
            .probes()
            .iter()
            .find_map(|(mgr, tool)| {
                let root = node_global_root(*mgr, tool)?;
                plan.verify_root(*mgr, tool, &root)
            })
            .into_iter()
            .collect(),
    }
}

#[derive(Clone, Copy)]
struct HarnessSpec {
    brew_casks: &'static [&'static str],
    /// `(exact_pkg_or_companion_prefix_ending_with_dash, upgrade_pkg)`
    node_packages: &'static [(&'static str, &'static str)],
}

const fn harness_spec(target: AutoUpdateTarget) -> Option<HarnessSpec> {
    match target {
        AutoUpdateTarget::Claude => Some(HarnessSpec {
            brew_casks: &["claude-code"],
            node_packages: &[("@anthropic-ai/claude-code", "@anthropic-ai/claude-code")],
        }),
        AutoUpdateTarget::Codex => Some(HarnessSpec {
            brew_casks: &["codex"],
            node_packages: &[
                ("@openai/codex", "@openai/codex"),
                ("@openai/codex-", "@openai/codex"),
            ],
        }),
        AutoUpdateTarget::Opencode => Some(HarnessSpec {
            brew_casks: &["opencode"],
            node_packages: &[
                ("@opencode/cli", "@opencode/cli"),
                ("@opencode/cli-node", "@opencode/cli-node"),
                ("@opencode-ai/cli", "@opencode-ai/cli"),
                ("@opencode-ai/cli-node", "@opencode-ai/cli-node"),
                ("opencode-ai", "opencode-ai"),
                ("@opencode/cli-node-", "@opencode/cli-node"),
                ("@opencode/cli-", "@opencode/cli"),
                ("@opencode-ai/cli-node-", "@opencode-ai/cli-node"),
                ("@opencode-ai/cli-", "@opencode-ai/cli"),
                ("opencode-darwin-", "opencode-ai"),
                ("opencode-linux-", "opencode-ai"),
                ("opencode-windows-", "opencode-ai"),
            ],
        }),
        AutoUpdateTarget::Omp => Some(HarnessSpec {
            brew_casks: &["oh-my-pi"],
            node_packages: &[("@oh-my-pi/pi-coding-agent", "@oh-my-pi/pi-coding-agent")],
        }),
        AutoUpdateTarget::Pi => Some(HarnessSpec {
            brew_casks: &["pi-coding-agent"],
            node_packages: &[
                (
                    "@earendil-works/pi-coding-agent",
                    "@earendil-works/pi-coding-agent",
                ),
                (
                    "@mariozechner/pi-coding-agent",
                    "@mariozechner/pi-coding-agent",
                ),
            ],
        }),
        AutoUpdateTarget::Dsh => Some(HarnessSpec {
            brew_casks: &[],
            node_packages: &[("@deepseek-ai/dsh", "@deepseek-ai/dsh")],
        }),
        AutoUpdateTarget::Liftgate | AutoUpdateTarget::Agy | AutoUpdateTarget::Sidebar => None,
    }
}

// A recognized keg settles ownership even when its brew is unavailable. In that
// case return an empty plan rather than looking for Node or another brew receipt.
fn plan_homebrew_keg(
    effective_paths: &[PathBuf],
    find_tools: &dyn Fn(&str, &[PathBuf]) -> Vec<PathBuf>,
) -> Option<Vec<PackageManagerStep>> {
    for path in effective_paths {
        let canon = canonicalize_clean(path);
        let slash = canon.to_string_lossy().replace('\\', "/");
        let (prefix, flag, package) = if let Some((prefix, cask, _)) =
            extract_segment_after_ci(&slash, "/caskroom/")
        {
            (prefix, "--cask", cask)
        } else if let Some((prefix, formula, rest)) = extract_segment_after_ci(&slash, "/cellar/") {
            let lower = formula.to_ascii_lowercase();
            let is_js_runtime = matches!(
                lower.as_str(),
                "node" | "nodejs" | "iojs" | "npm" | "pnpm" | "bun" | "yarn"
            ) || lower.starts_with("node@");
            if is_js_runtime && rest.to_ascii_lowercase().contains("node_modules/") {
                continue;
            }
            (prefix, "--formula", formula)
        } else {
            continue;
        };
        return Some(
            select_brew_for_prefix(prefix, effective_paths, find_tools)
                .into_iter()
                .map(|brew| brew_step(brew, flag, package))
                .collect(),
        );
    }
    None
}

fn select_brew_for_prefix(
    keg_prefix: &str,
    effective_paths: &[PathBuf],
    find_tools: &dyn Fn(&str, &[PathBuf]) -> Vec<PathBuf>,
) -> Option<PathBuf> {
    let norm_keg = normalize_path(Path::new(keg_prefix));
    if norm_keg.is_empty() {
        return None;
    }
    find_tools("brew", effective_paths)
        .into_iter()
        .find(|brew| {
            infer_brew_prefix(brew).is_some_and(|prefix| normalize_path(&prefix) == norm_keg)
        })
}

fn detect_homebrew_receipt_step(
    brew_casks: &[&str],
    program: &Path,
    effective_paths: &[PathBuf],
    find_tools: &dyn Fn(&str, &[PathBuf]) -> Vec<PathBuf>,
) -> Option<PackageManagerStep> {
    if brew_casks.is_empty() {
        return None;
    }
    let target_norm = normalize_path(program);
    if target_norm.is_empty() {
        return None;
    }
    for brew_bin in find_tools("brew", effective_paths) {
        let Some(prefix) = infer_brew_prefix(&brew_bin) else {
            continue;
        };
        for &cask in brew_casks {
            let receipt = prefix
                .join("Caskroom")
                .join(cask)
                .join(".metadata")
                .join("INSTALL_RECEIPT.json");
            if receipt_names_exact_executable(&receipt, &target_norm) {
                return Some(brew_step(brew_bin, "--cask", cask));
            }
        }
    }
    None
}

fn receipt_names_exact_executable(receipt_path: &Path, target_norm: &str) -> bool {
    let Some(buf) = read_bounded_file(receipt_path) else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&buf) else {
        return false;
    };
    let mut rest = text;
    while let Some((_, after_open)) = rest.split_once('"') {
        let Some((raw, after_close)) = after_open.split_once('"') else {
            break;
        };
        rest = after_close;
        let unescaped = raw.replace("\\/", "/").replace("\\\\", "/");
        if (unescaped.starts_with('/') || has_win_drive(&unescaped))
            && normalize_path(Path::new(&unescaped)) == target_norm
        {
            return true;
        }
    }
    false
}

fn infer_brew_prefix(brew_bin: &Path) -> Option<PathBuf> {
    for cand in [brew_bin.to_path_buf(), canonicalize_clean(brew_bin)] {
        let bin_dir = cand.parent()?;
        if bin_dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            return bin_dir.parent().map(Path::to_path_buf);
        }
    }
    None
}

fn brew_step(brew_bin: PathBuf, flag: &str, package: &str) -> PackageManagerStep {
    PackageManagerStep {
        program: brew_bin,
        args: vec!["upgrade".to_owned(), flag.to_owned(), package.to_owned()],
    }
}

fn classify_node_package(
    effective_paths: &[PathBuf],
    node_packages: &[(&'static str, &'static str)],
) -> Option<(String, &'static str, &'static [NodePackageManager])> {
    let normalized: Vec<String> = effective_paths.iter().map(|p| normalize_path(p)).collect();
    for &(pattern, upgrade_pkg) in node_packages {
        if let Some(matched) = normalized
            .iter()
            .find_map(|norm| match_node_package(norm, pattern))
        {
            let has = |m: &str| normalized.iter().any(|p| p.contains(m));
            let managers: &'static [NodePackageManager] = if has("/pnpm/") || has("/.pnpm/") {
                &[NodePackageManager::Pnpm]
            } else if has("/.bun/") || has("/bun/") {
                &[NodePackageManager::Bun]
            } else {
                &[
                    NodePackageManager::Npm,
                    NodePackageManager::Pnpm,
                    NodePackageManager::Bun,
                ]
            };
            return Some((matched.to_owned(), upgrade_pkg, managers));
        }
    }
    None
}

fn paths_owned_by_global_root(
    effective_paths: &[PathBuf],
    package: &str,
    manager: NodePackageManager,
    global_root: &Path,
) -> bool {
    let root = normalize_path(global_root);
    if root.is_empty() {
        return false;
    }
    let pkg_roots = [
        format!("{root}/{package}"),
        normalize_path(&global_root.join(package)),
    ];
    let mut store_prefixes = Vec::with_capacity(2);
    if let Some(store) = manager.store_dir() {
        store_prefixes.push(format!("{root}/{store}/"));
        if manager == NodePackageManager::Pnpm
            && let Some(parent) = root.strip_suffix("/node_modules")
            && !parent.is_empty()
            && !parent.ends_with(':')
        {
            store_prefixes.push(format!("{parent}/{store}/"));
        }
    }
    let store_end = format!("/node_modules/{package}");
    let store_mid = format!("/node_modules/{package}/");

    effective_paths.iter().any(|path| {
        let norm = normalize_path(path);
        pkg_roots.iter().any(|pr| {
            !pr.is_empty()
                && (norm == *pr || norm.strip_prefix(pr).is_some_and(|r| r.starts_with('/')))
        }) || (store_prefixes.iter().any(|sp| norm.starts_with(sp))
            && (norm.ends_with(&store_end) || norm.contains(&store_mid)))
    })
}
