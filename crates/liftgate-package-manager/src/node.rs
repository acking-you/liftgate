//! Global-root ownership verification across `npm`, `pnpm`, and `bun`.

use std::path::{Path, PathBuf};

use crate::PackageManagerStep;
use crate::path_norm::normalize_path_for_match;
use crate::shim::match_node_package_in_path;
use crate::specs::NodePackageRule;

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
        match self {
            Self::Pnpm => vec![
                "add".to_owned(),
                "-g".to_owned(),
                package_at_latest.to_owned(),
            ],
            Self::Npm | Self::Bun => vec![
                "install".to_owned(),
                "-g".to_owned(),
                package_at_latest.to_owned(),
            ],
        }
    }

    /// Parses the global `node_modules` directory from the stdout of `self.probe_args()`.
    #[must_use]
    pub fn parse_global_root_stdout(self, stdout: &str) -> Option<PathBuf> {
        match self {
            Self::Npm | Self::Pnpm => stdout
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .map(PathBuf::from),
            Self::Bun => parse_bun_global_root_from_pm_ls(stdout),
        }
    }

    const fn store_dir_name(self) -> Option<&'static str> {
        match self {
            Self::Npm => None,
            Self::Pnpm => Some(".pnpm"),
            Self::Bun => Some(".bun"),
        }
    }
}

/// Parses Bun's configured global `node_modules` directory from `bun pm ls -g` stdout.
#[must_use]
pub fn parse_bun_global_root_from_pm_ls(stdout: &str) -> Option<PathBuf> {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NodeInstallOrigin {
    /// Effective paths explicitly reference `installed_pkg` (upgraded via `upgrade_pkg`).
    PackagePath {
        installed_pkg: String,
        upgrade_pkg: &'static str,
        candidates: &'static [NodePackageManager],
    },
    /// Non-symlinked executable inside Bun's global bin (`/.bun/bin/<exe>`, `$BUN_INSTALL/bin/<exe>`,
    /// or paired with a Windows `<exe>.bunx` sidecar).
    BunGlobalBin { packages: &'static [&'static str] },
}

#[must_use]
pub(crate) fn classify_node_origin(
    program: &Path,
    effective_paths: &[PathBuf],
    node_rules: &[NodePackageRule],
    bun_global_packages: &'static [&'static str],
) -> Option<NodeInstallOrigin> {
    if node_rules.is_empty() && bun_global_packages.is_empty() {
        return None;
    }
    let normalized_paths: Vec<String> = effective_paths
        .iter()
        .map(|p| normalize_path_for_match(p))
        .collect();

    for &rule in node_rules {
        if let Some(matched_pkg) = normalized_paths
            .iter()
            .find_map(|norm| match_node_package_in_path(norm, rule))
        {
            let has_marker = |marker: &str| normalized_paths.iter().any(|p| p.contains(marker));
            let candidates: &'static [NodePackageManager] =
                if has_marker("/pnpm/") || has_marker("/.pnpm/") {
                    &[NodePackageManager::Pnpm]
                } else if has_marker("/.bun/") || has_marker("/bun/") {
                    &[NodePackageManager::Bun]
                } else {
                    &[
                        NodePackageManager::Npm,
                        NodePackageManager::Pnpm,
                        NodePackageManager::Bun,
                    ]
                };
            return Some(NodeInstallOrigin::PackagePath {
                installed_pkg: matched_pkg.to_owned(),
                upgrade_pkg: rule.upgrade_pkg,
                candidates,
            });
        }
    }

    let norm_prog = normalize_path_for_match(program);
    if !norm_prog.contains("/node_modules/")
        && !bun_global_packages.is_empty()
        && is_bun_global_bin_executable(program, &norm_prog)
    {
        return Some(NodeInstallOrigin::BunGlobalBin {
            packages: bun_global_packages,
        });
    }

    None
}

fn is_bun_global_bin_executable(program: &Path, norm_prog: &str) -> bool {
    if norm_prog.contains("/.bun/bin/") || program.with_extension("bunx").is_file() {
        return true;
    }
    if let Some(bun_install) = std::env::var_os("BUN_INSTALL")
        && !bun_install.is_empty()
    {
        let norm_bun = normalize_path_for_match(Path::new(&bun_install));
        if !norm_bun.is_empty() && norm_prog.starts_with(&format!("{norm_bun}/bin/")) {
            return true;
        }
    }
    false
}

#[must_use]
pub(crate) fn verify_node_origin_owned_by_root(
    origin: &NodeInstallOrigin,
    effective_paths: &[PathBuf],
    manager: NodePackageManager,
    global_root: &Path,
) -> Option<&'static str> {
    match origin {
        NodeInstallOrigin::PackagePath {
            installed_pkg,
            upgrade_pkg,
            ..
        } => paths_owned_by_global_root(effective_paths, installed_pkg, manager, global_root)
            .then_some(*upgrade_pkg),
        NodeInstallOrigin::BunGlobalBin { packages } => {
            if manager != NodePackageManager::Bun {
                return None;
            }
            packages
                .iter()
                .copied()
                .find(|pkg| global_root.join(pkg).is_dir())
        }
    }
}

#[must_use]
pub(crate) fn resolve_verified_node_step(
    origin: &NodeInstallOrigin,
    effective_paths: &[PathBuf],
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    node_global_root: &dyn Fn(NodePackageManager, &Path) -> Option<PathBuf>,
) -> Option<PackageManagerStep> {
    let candidates: &[NodePackageManager] = match origin {
        NodeInstallOrigin::PackagePath { candidates, .. } => candidates,
        NodeInstallOrigin::BunGlobalBin { .. } => &[NodePackageManager::Bun],
    };

    for &manager in candidates {
        let Some(tool) = find_tool(manager.tool_name()) else {
            continue;
        };
        let Some(root) = node_global_root(manager, &tool) else {
            continue;
        };
        if let Some(pkg) = verify_node_origin_owned_by_root(origin, effective_paths, manager, &root)
        {
            let pkg_spec = format!("{pkg}@latest");
            return Some(PackageManagerStep {
                program: tool,
                args: manager.install_args(&pkg_spec),
            });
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
    let normalized_root = normalize_path_for_match(global_root);
    if normalized_root.is_empty() {
        return false;
    }
    let lexical_pkg_root = format!("{normalized_root}/{package}");
    let canonical_pkg_root = normalize_path_for_match(&global_root.join(package));

    let mut store_prefixes = Vec::with_capacity(2);
    if let Some(store) = manager.store_dir_name() {
        store_prefixes.push(format!("{normalized_root}/{store}/"));
        // `pnpm` global layout v5 places `.pnpm/` alongside `node_modules/`
        // (`<global-dir>/5/.pnpm/...`) while `pnpm root -g` prints `<global-dir>/5/node_modules`.
        if manager == NodePackageManager::Pnpm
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
    let store_leaf_end = format!("/node_modules/{package}");
    let store_leaf_mid = format!("/node_modules/{package}/");

    effective_paths.iter().any(|path| {
        let normalized = normalize_path_for_match(path);
        if is_under_pkg_root(&normalized, &lexical_pkg_root)
            || is_under_pkg_root(&normalized, &canonical_pkg_root)
        {
            return true;
        }
        store_prefixes
            .iter()
            .any(|prefix| normalized.starts_with(prefix))
            && (normalized.ends_with(&store_leaf_end) || normalized.contains(&store_leaf_mid))
    })
}
