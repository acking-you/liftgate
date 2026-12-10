//! Ownership-verified Homebrew (`brew`) and Node (`npm`, `pnpm`, `bun`) package-manager
//! fallback chains for coding harnesses (`codex`, `claude`, `opencode`, `omp`, `pi`, `dsh`).
//!
//! Pure, synchronous planning crate with zero async runtime or HTTP dependencies:
//! - [`plan_node_root_probes`] inspects the resolved executable (including plain-text Unix/Windows
//!   `cmd-shim` scripts) and tells the caller which Node package managers (if any) need their
//!   global `node_modules` root probed.
//! - [`resolve_fallback_chain`] produces the ordered [`PackageManagerStep`] fallback chain,
//!   handling Homebrew Formulae and Casks across Apple Silicon, Intel macOS, custom prefixes,
//!   and Linuxbrew while verifying global-root ownership for `npm`, `pnpm` (including v5 sibling
//!   `.pnpm` virtual stores), and `bun`.

#![forbid(unsafe_code)]

mod homebrew;
mod node;
mod path_norm;
mod shim;
mod specs;
mod tool_lookup;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use liftgate_types::config::AutoUpdateTarget;

pub use node::{NodePackageManager, parse_bun_global_root_from_pm_ls};
pub use specs::BrewPackageKind;
pub use tool_lookup::{augmented_command_path_env, find_package_manager_tool};

use homebrew::{
    HomebrewKegMatch, brew_upgrade_step, detect_direct_homebrew_keg,
    detect_prefix_or_macos_homebrew_step,
};
use node::{
    NodeInstallOrigin, classify_node_origin, resolve_verified_node_step,
    verify_node_origin_owned_by_root,
};
use shim::collect_effective_paths;
use specs::harness_package_spec;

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

/// Pre-probe inspection plan identifying which Node package managers (if any) could own `invocation`.
#[derive(Clone, Debug)]
pub struct NodeProbePlan {
    effective_paths: Vec<PathBuf>,
    origin: Option<NodeInstallOrigin>,
}

impl NodeProbePlan {
    /// Candidate Node package managers whose global `node_modules` root should be probed.
    #[must_use]
    pub fn candidates(&self) -> &'static [NodePackageManager] {
        match &self.origin {
            Some(NodeInstallOrigin::PackagePath { candidates, .. }) => candidates,
            Some(NodeInstallOrigin::BunGlobalBin { .. }) => &[NodePackageManager::Bun],
            None => &[],
        }
    }

    /// Context paths (including unwrapped `cmd-shim` script targets) useful for locating
    /// sibling runtime binaries when the daemon's `PATH` is minimal.
    #[must_use]
    pub fn context_paths(&self) -> &[PathBuf] {
        &self.effective_paths
    }

    /// Checks whether `global_root` probed from `manager` owns this invocation, allowing
    /// the caller to stop probing further candidates early.
    #[must_use]
    pub fn is_owned_by(&self, manager: NodePackageManager, global_root: &Path) -> bool {
        self.origin.as_ref().is_some_and(|origin| {
            verify_node_origin_owned_by_root(origin, &self.effective_paths, manager, global_root)
                .is_some()
        })
    }
}

/// Computes which Node package managers (if any) need their global `node_modules` root probed
/// before calling [`resolve_fallback_chain`].
#[must_use]
pub fn plan_node_root_probes(
    target: AutoUpdateTarget,
    invocation: CommandInvocation<'_>,
) -> NodeProbePlan {
    let Some(spec) = harness_package_spec(target) else {
        return NodeProbePlan {
            effective_paths: vec![invocation.program.to_path_buf()],
            origin: None,
        };
    };

    let effective_paths = collect_effective_paths(invocation, spec.node_rules);
    if detect_direct_homebrew_keg(invocation.program).is_some() {
        return NodeProbePlan {
            effective_paths,
            origin: None,
        };
    }

    let origin = classify_node_origin(
        invocation.program,
        &effective_paths,
        spec.node_rules,
        spec.bun_global_packages,
    );
    NodeProbePlan {
        effective_paths,
        origin,
    }
}

/// Resolves the ordered package-manager fallback chain for `target` on the current host OS.
#[must_use]
pub fn resolve_fallback_chain(
    target: AutoUpdateTarget,
    invocation: CommandInvocation<'_>,
    find_tool: impl Fn(&str) -> Option<PathBuf>,
    node_global_root: impl Fn(NodePackageManager, &Path) -> Option<PathBuf>,
) -> Vec<PackageManagerStep> {
    resolve_fallback_chain_for_platform(
        target,
        invocation,
        cfg!(target_os = "macos"),
        find_tool,
        node_global_root,
    )
}

/// Platform-parameterized variant of [`resolve_fallback_chain`] allowing cross-platform unit tests.
#[must_use]
pub fn resolve_fallback_chain_for_platform(
    target: AutoUpdateTarget,
    invocation: CommandInvocation<'_>,
    is_macos: bool,
    find_tool: impl Fn(&str) -> Option<PathBuf>,
    node_global_root: impl Fn(NodePackageManager, &Path) -> Option<PathBuf>,
) -> Vec<PackageManagerStep> {
    let Some(spec) = harness_package_spec(target) else {
        return Vec::new();
    };

    // 1. Direct Homebrew `Caskroom/<cask>` or non-JS-runtime `Cellar/<formula>` ownership
    //    (including Node-backed Homebrew formulae using `Cellar/<formula>/<ver>/libexec/...`).
    if let Some(HomebrewKegMatch::Owned { package, kind }) =
        detect_direct_homebrew_keg(invocation.program)
    {
        return find_tool("brew")
            .map(|brew| vec![brew_upgrade_step(brew, &package, kind)])
            .unwrap_or_default();
    }

    // 2. Node global package ownership (`npm`, `pnpm`, `bun`), checked before `/homebrew/`
    //    prefix heuristics so global packages under a Homebrew-installed Node runtime
    //    (`/opt/homebrew/lib/node_modules/...` or `Cellar/node/...`) upgrade via their
    //    owning Node package manager rather than `brew`.
    let effective_paths = collect_effective_paths(invocation, spec.node_rules);
    if let Some(origin) = classify_node_origin(
        invocation.program,
        &effective_paths,
        spec.node_rules,
        spec.bun_global_packages,
    ) {
        if let Some(node_step) =
            resolve_verified_node_step(&origin, &effective_paths, &find_tool, &node_global_root)
        {
            return vec![node_step];
        }
        // Only `PackagePath` definitively proves a Node install (e.g. project-local or
        // mismatched prefix, which must never fall through to `brew`). `BunGlobalBin`
        // without a matching package in Bun's global root returns empty as well.
        return Vec::new();
    }

    // 3. Non-symlinked Homebrew prefix binaries (`/opt/homebrew/bin`, Intel `/usr/local/bin`,
    //    custom `$HOMEBREW_PREFIX/bin`, Linuxbrew) and macOS Cask `.pkg` installs backed by
    //    an installed `<brew_prefix>/Caskroom/<pkg>` or `Cellar/<pkg>` receipt.
    if let Some(brew_step) =
        detect_prefix_or_macos_homebrew_step(spec, invocation, &find_tool, is_macos)
    {
        return vec![brew_step];
    }

    Vec::new()
}
