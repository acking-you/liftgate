//! Cross-platform package-manager executable discovery (`brew`, `npm`, `pnpm`, `bun`),
//! including well-known macOS/Unix locations for background daemons with minimal `PATH`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(not(windows))]
use liftgate_executable_path::is_executable_file;
use liftgate_executable_path::{canonicalize_clean, split_expanded_path_var};

/// Locates a package-manager executable (`brew`, `npm`, `pnpm`, `bun`) by checking:
/// 1. Process `PATH` (`split_expanded_path_var`),
/// 2. Sibling runtime `bin/` directories inferred from `context_paths` (e.g. `~/.nvm/.../bin/npm`
///    for `~/.nvm/.../lib/node_modules/...`, or `/opt/homebrew/bin/brew`),
/// 3. Well-known per-OS package-manager directories so `launchd`/`systemd`/service daemons
///    with a minimal `PATH` still discover Homebrew and user-installed Node managers.
#[must_use]
pub fn find_package_manager_tool(name: &str, context_paths: &[PathBuf]) -> Option<PathBuf> {
    for dir in split_expanded_path_var() {
        if let Some(found) = check_tool_in_dir(&dir, name) {
            return Some(found);
        }
    }

    for dir in inferred_context_bin_dirs(context_paths) {
        if let Some(found) = check_tool_in_dir(&dir, name) {
            return Some(found);
        }
    }

    for dir in platform_fallback_tool_dirs(name) {
        if let Some(found) = check_tool_in_dir(&dir, name) {
            return Some(found);
        }
    }

    None
}

/// Builds an augmented `PATH` value for supervised harness or package-manager execution so
/// background daemons (`launchd`, `systemd`, Windows services) with a minimal `PATH` still
/// find the matching `node` runtime, `brew`, and user package-manager binaries.
///
/// When `prioritize_program_dir` is `true` (used for package-manager probes and upgrades such
/// as `~/.nvm/.../bin/npm` or `/opt/homebrew/bin/brew`), `program`'s sibling `bin/` directory
/// and any Node runtime `bin/` inferred from `context_paths` are prepended ahead of `PATH` so
/// `#!/usr/bin/env node` and package `postinstall` scripts execute against the owning runtime.
/// When `false` (used for primary harness `--version` and built-in self-updaters), existing
/// `PATH` order is preserved first while inferred runtime and OS fallback directories are
/// appended as fallbacks.
#[must_use]
pub fn augmented_command_path_env(
    program: &Path,
    context_paths: &[PathBuf],
    prioritize_program_dir: bool,
) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &dir) {
            dirs.push(dir);
        }
    };

    if prioritize_program_dir {
        if let Some(parent) = program.parent() {
            push_unique(parent.to_path_buf());
        }
        if let Some(canon_parent) = canonicalize_clean(program).parent() {
            push_unique(canon_parent.to_path_buf());
        }
        for dir in inferred_node_runtime_bin_dirs(context_paths) {
            push_unique(dir);
        }
    }

    for dir in split_expanded_path_var() {
        push_unique(dir);
    }

    for dir in inferred_context_bin_dirs(context_paths) {
        push_unique(dir);
    }

    for name in ["brew", "npm", "pnpm", "bun"] {
        for dir in platform_fallback_tool_dirs(name) {
            push_unique(dir);
        }
    }

    (!dirs.is_empty()).then(|| std::env::join_paths(dirs).ok())?
}

fn check_tool_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    #[cfg(windows)]
    {
        for ext in ["cmd", "exe", "bat"] {
            let candidate = dir.join(format!("{name}.{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        let candidate = dir.join(name);
        is_executable_file(&candidate).then_some(candidate)
    }
}

fn inferred_context_bin_dirs(context_paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in context_paths {
        for candidate in [path.clone(), canonicalize_clean(path)] {
            if let Some(parent) = candidate.parent() {
                dirs.push(parent.to_path_buf());
            }
        }
    }
    dirs.extend(inferred_node_runtime_bin_dirs(context_paths));
    dirs
}

fn inferred_node_runtime_bin_dirs(context_paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in context_paths {
        for candidate in [path.clone(), canonicalize_clean(path)] {
            let mut cursor = candidate.as_path();
            while let Some(parent) = cursor.parent() {
                if cursor
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("node_modules"))
                {
                    // Unix `<prefix>/lib/node_modules/...` -> `<prefix>/bin`
                    if parent
                        .file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("lib"))
                        && let Some(prefix) = parent.parent()
                    {
                        dirs.push(prefix.join("bin"));
                    }
                    // Windows `<prefix>\node_modules\...` -> `<prefix>`
                    dirs.push(parent.to_path_buf());
                    break;
                }
                cursor = parent;
            }
        }
    }
    dirs
}

fn platform_fallback_tool_dirs(name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();

    #[cfg(windows)]
    {
        if matches!(name, "npm") {
            if let Some(appdata) = std::env::var_os("APPDATA") {
                out.push(PathBuf::from(appdata).join("npm"));
            }
            if let Some(pf) = std::env::var_os("ProgramFiles") {
                out.push(PathBuf::from(pf).join("nodejs"));
            }
        }
        if matches!(name, "pnpm")
            && let Some(local) = std::env::var_os("LOCALAPPDATA")
        {
            out.push(PathBuf::from(local).join("pnpm"));
        }
        if matches!(name, "bun")
            && let Some(profile) = std::env::var_os("USERPROFILE")
        {
            out.push(PathBuf::from(profile).join(".bun").join("bin"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home_os) = std::env::var_os("HOME") {
            let home = PathBuf::from(home_os);
            match name {
                "bun" => out.push(home.join(".bun").join("bin")),
                "pnpm" => {
                    out.push(home.join("Library").join("pnpm"));
                    out.push(home.join(".local").join("share").join("pnpm"));
                }
                "npm" => {
                    out.push(home.join(".npm-global").join("bin"));
                    out.push(home.join(".local").join("bin"));
                }
                _ => {}
            }
        }
        out.push(PathBuf::from("/opt/homebrew/bin"));
        out.push(PathBuf::from("/usr/local/bin"));
        out.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
    }

    out
}
