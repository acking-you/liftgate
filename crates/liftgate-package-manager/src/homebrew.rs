//! Homebrew (`brew`) Formula and Cask ownership detection across macOS and Linuxbrew.

use std::path::{Path, PathBuf};

use liftgate_executable_path::canonicalize_clean;

use crate::path_norm::{extract_segment_after_ci, normalize_path_for_match};
use crate::specs::{BrewPackageKind, HarnessPackageSpec};
use crate::{CommandInvocation, PackageManagerStep};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HomebrewKegMatch {
    /// Canonical executable lives directly inside `Caskroom/<token>/...` or
    /// a non-JS-runtime `Cellar/<formula>/...`.
    Owned {
        package: String,
        kind: BrewPackageKind,
    },
}

/// Checks whether `program` canonicalizes directly into a Homebrew `Caskroom/<cask>`
/// or a non-JS-runtime `Cellar/<formula>` directory.
///
/// Formulae that are JavaScript runtimes (`Cellar/node/.../lib/node_modules/...`) are
/// intentionally excluded so global `npm`/`pnpm`/`bun` packages installed under a
/// Homebrew-managed Node runtime route to their owning Node package manager instead of `brew`.
#[must_use]
pub(crate) fn detect_direct_homebrew_keg(program: &Path) -> Option<HomebrewKegMatch> {
    let canon = canonicalize_clean(program);
    let slash = canon.to_string_lossy().replace('\\', "/");

    if let Some((cask_token, _)) = extract_segment_after_ci(&slash, "/caskroom/") {
        return Some(HomebrewKegMatch::Owned {
            package: cask_token.to_owned(),
            kind: BrewPackageKind::Cask,
        });
    }

    if let Some((formula_name, after_formula)) = extract_segment_after_ci(&slash, "/cellar/") {
        if is_js_runtime_formula(formula_name)
            && after_formula.to_ascii_lowercase().contains("node_modules/")
        {
            return None;
        }
        return Some(HomebrewKegMatch::Owned {
            package: formula_name.to_owned(),
            kind: BrewPackageKind::Formula,
        });
    }

    None
}

/// Checks non-symlinked Homebrew prefix installations (such as Intel macOS `/usr/local/bin/<exe>`,
/// Apple Silicon `/opt/homebrew/bin/<exe>`, custom `$HOMEBREW_PREFIX/bin/<exe>`, and macOS Cask
/// `.pkg` binaries backed by an installed `<brew_prefix>/Caskroom/<pkg>` receipt).
#[must_use]
pub(crate) fn detect_prefix_or_macos_homebrew_step(
    spec: HarnessPackageSpec,
    invocation: CommandInvocation<'_>,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    is_macos: bool,
) -> Option<PackageManagerStep> {
    let &(default_pkg, _default_kind) = spec.brew_packages.last()?;
    let canon = canonicalize_clean(invocation.program);
    let canon_slash = canon.to_string_lossy().replace('\\', "/");
    let orig_slash = invocation.program.to_string_lossy().replace('\\', "/");
    let norm_prog = normalize_path_for_match(invocation.program);

    let explicit_brew_marker =
        has_homebrew_dir_marker(&canon_slash) || has_homebrew_dir_marker(&orig_slash);

    let brew_bin = find_tool("brew")?;
    let brew_prefix = infer_brew_prefix(&brew_bin);

    if let Some(ref prefix) = brew_prefix {
        let installed = probe_installed_brew_package(prefix, spec.brew_packages);
        let has_local_store = has_homebrew_store_on_disk(prefix);
        let norm_prefix = normalize_path_for_match(prefix);
        let in_brew_prefix = !norm_prefix.is_empty()
            && (norm_prog.starts_with(&format!("{norm_prefix}/"))
                || orig_slash
                    .to_ascii_lowercase()
                    .starts_with(&format!("{norm_prefix}/")));

        if in_brew_prefix {
            if let Some((pkg, kind)) = installed {
                return Some(brew_upgrade_step(brew_bin, pkg, kind));
            }
            // Only fall back to an unverified prefix match when no local Homebrew `Cellar` /
            // `Caskroom` store exists on disk (e.g. virtual paths); on Intel macOS where
            // `/usr/local/Cellar` exists, an absent receipt proves `/usr/local/bin/<exe>` was
            // NOT installed by Homebrew.
            if !has_local_store && (is_macos || explicit_brew_marker) {
                return Some(brew_upgrade_step(
                    brew_bin,
                    default_pkg,
                    BrewPackageKind::Auto,
                ));
            }
        }

        // On macOS, Homebrew Casks using `.pkg` or custom binary targets can place executables
        // in system/app destinations outside `<brew_prefix>/bin` (such as `/usr/local/bin` or
        // `/Applications/...` on Apple Silicon `/opt/homebrew`) while keeping their installed
        // receipt in `<brew_prefix>/Caskroom/<pkg>` or `Cellar/<pkg>`.
        if is_macos
            && is_macos_pkg_system_destination(&norm_prog)
            && let Some((pkg, kind)) = installed
        {
            return Some(brew_upgrade_step(brew_bin, pkg, kind));
        }
    }

    if explicit_brew_marker {
        return Some(brew_upgrade_step(
            brew_bin,
            default_pkg,
            BrewPackageKind::Auto,
        ));
    }

    None
}

#[must_use]
pub(crate) fn brew_upgrade_step(
    brew_bin: PathBuf,
    package: &str,
    kind: BrewPackageKind,
) -> PackageManagerStep {
    let args = match kind {
        BrewPackageKind::Formula => {
            vec![
                "upgrade".to_owned(),
                "--formula".to_owned(),
                package.to_owned(),
            ]
        }
        BrewPackageKind::Cask => {
            vec![
                "upgrade".to_owned(),
                "--cask".to_owned(),
                package.to_owned(),
            ]
        }
        BrewPackageKind::Auto => vec!["upgrade".to_owned(), package.to_owned()],
    };
    PackageManagerStep {
        program: brew_bin,
        args,
    }
}

fn is_js_runtime_formula(formula_name: &str) -> bool {
    let lower = formula_name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "node" | "nodejs" | "iojs" | "npm" | "pnpm" | "bun" | "yarn"
    ) || lower.starts_with("node@")
}

fn has_homebrew_dir_marker(slash_path: &str) -> bool {
    let lower = slash_path.to_ascii_lowercase();
    lower.contains("/homebrew/") || lower.contains("/linuxbrew/")
}

fn has_homebrew_store_on_disk(brew_prefix: &Path) -> bool {
    brew_prefix.join("Cellar").is_dir()
        || brew_prefix.join("Caskroom").is_dir()
        || brew_prefix.join("Homebrew").is_dir()
}

fn is_macos_pkg_system_destination(normalized_prog: &str) -> bool {
    ["/usr/local/", "/applications/", "/library/"]
        .iter()
        .any(|prefix| normalized_prog.starts_with(prefix))
}

fn infer_brew_prefix(brew_bin: &Path) -> Option<PathBuf> {
    let bin_dir = brew_bin.parent()?;
    if bin_dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        return bin_dir.parent().map(Path::to_path_buf);
    }
    let canon = canonicalize_clean(brew_bin);
    let canon_bin = canon.parent()?;
    if canon_bin
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        return canon_bin.parent().map(Path::to_path_buf);
    }
    None
}

fn probe_installed_brew_package(
    brew_prefix: &Path,
    candidates: &[(&'static str, BrewPackageKind)],
) -> Option<(&'static str, BrewPackageKind)> {
    for &(package, _) in candidates {
        if brew_prefix.join("Caskroom").join(package).is_dir() {
            return Some((package, BrewPackageKind::Cask));
        }
        if brew_prefix.join("Cellar").join(package).is_dir() {
            return Some((package, BrewPackageKind::Formula));
        }
    }
    None
}
