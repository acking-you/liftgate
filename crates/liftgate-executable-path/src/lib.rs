//! Locate executables across platforms, including Antigravity and Pi installations outside PATH.

use std::fs;
use std::path::{Path, PathBuf};

/// Resolves the `agy` CLI executable across Windows, Linux, and macOS.
///
/// Discovery priority:
/// 1. Explicit `--agy-bin` / `AGY_BIN` path (if provided; returns `None` if invalid rather than
///    silently falling back to a different binary).
/// 2. Standard `PATH` lookup (`;` on Windows, `:` on Linux/macOS), checking executable bits on Unix
///    and standard executable extensions on Windows.
/// 3. Well-known per-OS installation directories (so `systemd` on Linux, `launchd` on macOS, and
///    GUI/service launchers on Windows work even with a minimal `PATH`).
#[must_use]
pub fn resolve_agy_binary(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return is_executable_file(&path).then(|| canonicalize_clean(&path));
    }

    if let Some(found) = search_path_entries(split_expanded_path_var(), executable_names()) {
        return Some(found);
    }

    for candidate in platform_default_candidates() {
        if is_executable_file(&candidate) {
            return Some(canonicalize_clean(&candidate));
        }
    }

    None
}

/// Resolves the Pi coding agent CLI (`pi`): `explicit` when it names an executable file (or a
/// program on `PATH`), else `PATH`, else the directories Pi's installers use, so a gateway started
/// by `launchd`, `systemd` or a GUI launcher with a minimal `PATH` still finds it.
#[must_use]
pub fn resolve_pi_binary(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
        // A bare name (`pi`, `pi-dev`) is looked up on `PATH`; a path that is not there is not.
        let bare = path.components().count() == 1;
        let name = path.to_str().filter(|_| bare)?;
        return search_path_entries(split_expanded_path_var(), &[name]);
    }
    if let Some(found) = search_path_entries(split_expanded_path_var(), PI_EXECUTABLE_NAMES) {
        return Some(found);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    PI_HOME_CANDIDATES
        .iter()
        .map(|parts| parts.iter().fold(home.clone(), |dir, part| dir.join(part)))
        .find(|candidate| is_executable_file(candidate))
}

#[cfg(windows)]
const PI_EXECUTABLE_NAMES: &[&str] = &["pi.exe", "pi.cmd", "pi.bat"];

#[cfg(not(windows))]
const PI_EXECUTABLE_NAMES: &[&str] = &["pi"];

/// Where Pi's managed installer and the npm, Bun and pnpm global installs put `pi`, under the
/// user's home.
#[cfg(windows)]
const PI_HOME_CANDIDATES: &[&[&str]] = &[
    &[".pi", "agent", "bin", "pi.exe"],
    &[".pi", "agent", "bin", "pi.cmd"],
    &[".bun", "bin", "pi.exe"],
    &[".local", "bin", "pi.exe"],
    &["AppData", "Roaming", "npm", "pi.cmd"],
];

#[cfg(not(windows))]
const PI_HOME_CANDIDATES: &[&[&str]] = &[
    &[".pi", "agent", "bin", "pi"],
    &[".local", "bin", "pi"],
    &[".bun", "bin", "pi"],
    &[".npm-global", "bin", "pi"],
    &[".local", "share", "pnpm", "pi"],
    &["Library", "pnpm", "pi"],
];

/// Splits the current `PATH` environment variable into directories, expanding `%VAR%` placeholders
/// on Windows when unexpanded user/system registry entries are present.
#[must_use]
pub fn split_expanded_path_var() -> Vec<PathBuf> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    #[cfg(windows)]
    {
        std::env::split_paths(&path_var)
            .map(|entry| {
                if let Some(raw) = entry.to_str()
                    && raw.contains('%')
                {
                    return PathBuf::from(expand_percent_env_vars(raw));
                }
                entry
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        std::env::split_paths(&path_var).collect()
    }
}

/// Expands `%VAR%` tokens using process environment variables, preserving unknown or malformed
/// tokens unchanged.
#[must_use]
pub fn expand_percent_env_vars(input: &str) -> String {
    if !input.contains('%') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some((before, after_first)) = rest.split_once('%') {
        out.push_str(before);
        if let Some((var_name, after_second)) = after_first.split_once('%') {
            if var_name.is_empty() {
                out.push_str("%%");
                rest = after_second;
                continue;
            }
            if !var_name.contains([' ', '\t', '/', '\\'])
                && let Ok(val) = std::env::var(var_name)
            {
                out.push_str(&val);
                rest = after_second;
                continue;
            }
            out.push('%');
            rest = after_first;
        } else {
            out.push('%');
            out.push_str(after_first);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn search_path_entries(dirs: impl IntoIterator<Item = PathBuf>, names: &[&str]) -> Option<PathBuf> {
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for bin_name in names {
            let candidate = dir.join(bin_name);
            if is_executable_file(&candidate) {
                return Some(canonicalize_clean(&candidate));
            }
        }
    }
    None
}

#[cfg(windows)]
fn executable_names() -> &'static [&'static str] {
    &["agy.exe", "agy.cmd", "agy.bat"]
}

#[cfg(not(windows))]
fn executable_names() -> &'static [&'static str] {
    &["agy"]
}

/// Checks whether `path` is a regular file (or symlink to one) that is executable by the OS.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
    }

    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn platform_default_candidates() -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(8);

    #[cfg(windows)]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data);
            out.push(base.join("agy").join("bin").join("agy.exe"));
            out.push(
                base.join("Programs")
                    .join("Antigravity")
                    .join("bin")
                    .join("agy.exe"),
            );
            out.push(
                base.join("Programs")
                    .join("Antigravity")
                    .join("bin")
                    .join("agy.cmd"),
            );
        }
        if let Some(user_profile) = std::env::var_os("USERPROFILE") {
            let home = PathBuf::from(user_profile);
            out.push(home.join(".antigravity").join("bin").join("agy.exe"));
            out.push(home.join(".local").join("bin").join("agy.exe"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home_os) = std::env::var_os("HOME") {
            let home = PathBuf::from(home_os);
            out.push(home.join(".local/bin/agy"));
            out.push(home.join(".antigravity/bin/agy"));
            out.push(home.join("Applications/Antigravity.app/Contents/Resources/app/bin/agy"));
        }
        out.push(PathBuf::from("/opt/homebrew/bin/agy"));
        out.push(PathBuf::from("/usr/local/bin/agy"));
        out.push(PathBuf::from(
            "/Applications/Antigravity.app/Contents/Resources/app/bin/agy",
        ));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(home_os) = std::env::var_os("HOME") {
            let home = PathBuf::from(home_os);
            out.push(home.join(".local/bin/agy"));
            out.push(home.join(".antigravity/bin/agy"));
        }
        out.push(PathBuf::from("/usr/local/bin/agy"));
        out.push(PathBuf::from("/usr/bin/agy"));
        out.push(PathBuf::from("/opt/antigravity/bin/agy"));
        out.push(PathBuf::from("/usr/share/antigravity/bin/agy"));
        out.push(PathBuf::from("/snap/bin/agy"));
    }

    out
}

/// Canonicalizes `path` while avoiding Windows `\\?\` verbatim prefixes that some child CLIs mishandle.
#[must_use]
pub fn canonicalize_clean(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}
