//! Cross-platform package-manager executable discovery (`brew`, `npm`, `pnpm`, `bun`),
//! including well-known macOS/Unix locations for background daemons with minimal `PATH`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(not(windows))]
use liftgate_executable_path::is_executable_file;
use liftgate_executable_path::{canonicalize_clean, split_expanded_path_var};

/// Locates all distinct candidate executables for a package manager (`brew`, `npm`, `pnpm`, `bun`),
/// deduplicated by canonical path and ordered so sibling runtime `bin/` directories inferred from
/// `context_paths` (such as `~/.nvm/versions/node/<ver>/bin/npm`) are probed before a system-wide
/// `/usr/bin/npm` on a daemon's `PATH`, followed by `PATH` and standard OS package-manager locations.
#[must_use]
pub fn find_package_manager_tools(name: &str, context_paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut found_tools = Vec::new();
    let mut seen_canonical = Vec::new();
    let mut consider = |dir: PathBuf| {
        if let Some(found) = check_tool_in_dir(&dir, name) {
            let canon = canonicalize_clean(&found);
            if !seen_canonical.iter().any(|existing| existing == &canon) {
                seen_canonical.push(canon);
                found_tools.push(found);
            }
        }
    };

    for dir in inferred_bin_dirs(context_paths, true) {
        consider(dir);
    }
    for dir in split_expanded_path_var() {
        consider(dir);
    }
    for dir in platform_fallback_dirs(Some(name)) {
        consider(dir);
    }
    found_tools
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
        for dir in inferred_bin_dirs(context_paths, false) {
            push_unique(dir);
        }
    }

    for dir in split_expanded_path_var() {
        push_unique(dir);
    }
    for dir in inferred_bin_dirs(context_paths, true) {
        push_unique(dir);
    }
    for dir in platform_fallback_dirs(None) {
        push_unique(dir);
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

fn inferred_bin_dirs(context_paths: &[PathBuf], include_parents: bool) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in context_paths {
        for candidate in [path.clone(), canonicalize_clean(path)] {
            let mut cursor = candidate.as_path();
            while let Some(parent) = cursor.parent() {
                if cursor
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("node_modules"))
                {
                    if parent
                        .file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("lib"))
                        && let Some(prefix) = parent.parent()
                    {
                        dirs.push(prefix.join("bin"));
                    }
                    dirs.push(parent.to_path_buf());
                    break;
                }
                cursor = parent;
            }
            if include_parents && let Some(parent) = candidate.parent() {
                dirs.push(parent.to_path_buf());
            }
        }
    }
    dirs
}

fn platform_fallback_dirs(filter_name: Option<&str>) -> Vec<PathBuf> {
    let wants = |tool: &str| filter_name.is_none_or(|n| n == tool);
    let mut out = Vec::new();

    #[cfg(windows)]
    {
        if wants("npm") {
            if let Some(appdata) = std::env::var_os("APPDATA") {
                out.push(PathBuf::from(appdata).join("npm"));
            }
            if let Some(pf) = std::env::var_os("ProgramFiles") {
                out.push(PathBuf::from(pf).join("nodejs"));
            }
        }
        if wants("pnpm")
            && let Some(local) = std::env::var_os("LOCALAPPDATA")
        {
            out.push(PathBuf::from(local).join("pnpm"));
        }
        if wants("bun")
            && let Some(profile) = std::env::var_os("USERPROFILE")
        {
            out.push(PathBuf::from(profile).join(".bun").join("bin"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home_os) = std::env::var_os("HOME") {
            let home = PathBuf::from(home_os);
            if wants("bun") {
                out.push(home.join(".bun").join("bin"));
            }
            if wants("pnpm") {
                out.push(home.join("Library").join("pnpm"));
                out.push(home.join(".local").join("share").join("pnpm"));
            }
            if wants("npm") {
                out.push(home.join(".npm-global").join("bin"));
                out.push(home.join(".local").join("bin"));
            }
        }
        out.push(PathBuf::from("/opt/homebrew/bin"));
        out.push(PathBuf::from("/usr/local/bin"));
        out.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
    }

    out
}
