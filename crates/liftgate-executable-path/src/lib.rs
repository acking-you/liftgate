//! Locate executables across platforms, including Antigravity, Pi and Oh My Pi installations
//! outside `PATH`.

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

/// Locate Bun for embedded Web builds and for isolated benchmark workspaces.
/// Prefer a native executable to an npm command shim on Windows.
#[must_use]
pub fn resolve_bun_binary() -> Option<PathBuf> {
    #[cfg(not(windows))]
    {
        resolve_installed_cli(
            None,
            "bun",
            &["bun"],
            &[&[".bun", "bin", "bun"]],
            &["/opt/homebrew/bin/bun", "/usr/local/bin/bun"],
        )
    }
    #[cfg(windows)]
    {
        let dirs = split_expanded_path_var();
        let nested = "node_modules/bun/bin/bun.exe";
        let native = dirs
            .iter()
            .filter(|p| !p.as_os_str().is_empty())
            .flat_map(|p| [p.join("bun.exe"), p.join(nested)]);
        let installed = [
            std::env::home_dir().map(|p| p.join(".bun/bin/bun.exe")),
            std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("npm").join(nested)),
            std::env::var_os("LOCALAPPDATA")
                .map(|p| PathBuf::from(p).join("Microsoft/WinGet/Links/bun.exe")),
            Some(PathBuf::from(
                r"C:\nvm4w\nodejs\node_modules\bun\bin\bun.exe",
            )),
        ];
        native
            .chain(installed.into_iter().flatten())
            .find(|p| is_executable_file(p))
            .or_else(|| search_path_entries(dirs.iter().cloned(), &["bun.cmd", "bun.bat"]))
    }
}

/// Resolves the Pi coding agent CLI (`pi`): `explicit` when it names an executable file (or a
/// program on `PATH`), else `PATH`, else the directories Pi's installers use, so a gateway started
/// by `launchd`, `systemd` or a GUI launcher with a minimal `PATH` still finds it.
#[must_use]
pub fn resolve_pi_binary(explicit: Option<&Path>) -> Option<PathBuf> {
    resolve_installed_cli(explicit, "pi", PI_EXECUTABLE_NAMES, PI_HOME_CANDIDATES, &[])
}

/// Resolves the Oh My Pi coding agent CLI (`omp`) as [`resolve_pi_binary`] resolves `pi`, the
/// directories being the ones its standalone, Bun, npm, pnpm and Homebrew installs use.
#[must_use]
pub fn resolve_omp_binary(explicit: Option<&Path>) -> Option<PathBuf> {
    resolve_installed_cli(
        explicit,
        "omp",
        OMP_EXECUTABLE_NAMES,
        OMP_HOME_CANDIDATES,
        OMP_SYSTEM_CANDIDATES,
    )
}

/// The files Oh My Pi's installers put `omp` at, for a lookup of its own (one that searched
/// `PATH` and must not run on an async worker).
#[must_use]
pub fn omp_install_paths() -> Vec<PathBuf> {
    install_paths(OMP_HOME_CANDIDATES, OMP_SYSTEM_CANDIDATES).collect()
}

/// `explicit` when it names an executable file or a program on `PATH` (the CLI's own `name`
/// under any of its `executable_names`), else `PATH`, else the installers' directories under the
/// user's home (`home_candidates`) and the system's (`system_candidates`).
fn resolve_installed_cli(
    explicit: Option<&Path>,
    name: &str,
    executable_names: &[&str],
    home_candidates: &[&[&str]],
    system_candidates: &[&str],
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
        // A bare name (`pi`, `pi-dev`) is looked up on `PATH`; a path that is not there is not.
        let bare = path.components().count() == 1;
        let given = path.to_str().filter(|_| bare)?;
        return if given.eq_ignore_ascii_case(name) {
            find_on_path(executable_names)
        } else {
            find_on_path(&[given])
        };
    }
    if let Some(found) = find_on_path(executable_names) {
        return Some(found);
    }
    install_paths(home_candidates, system_candidates)
        .find(|candidate| is_executable_file(candidate))
}

/// The installers' files: `home_candidates` under the user's home, then `system_candidates`.
fn install_paths(
    home_candidates: &[&[&str]],
    system_candidates: &[&str],
) -> impl Iterator<Item = PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let in_home = home_candidates.iter().filter_map(move |parts| {
        let home = home.as_ref()?;
        Some(parts.iter().fold(home.clone(), |dir, part| dir.join(part)))
    });
    in_home.chain(system_candidates.iter().map(PathBuf::from))
}

/// The first of `names` an entry of `PATH` holds as an executable file.
#[must_use]
pub fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    search_path_entries(split_expanded_path_var(), names)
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

#[cfg(windows)]
const OMP_EXECUTABLE_NAMES: &[&str] = &["omp.exe", "omp.cmd", "omp.bat"];

#[cfg(not(windows))]
const OMP_EXECUTABLE_NAMES: &[&str] = &["omp"];

/// Where Oh My Pi's standalone installer (`~/.omp/bin`) and Bun, npm and pnpm global installs put
/// `omp`, under the user's home.
#[cfg(windows)]
const OMP_HOME_CANDIDATES: &[&[&str]] = &[
    &[".omp", "bin", "omp.exe"],
    &[".bun", "bin", "omp.exe"],
    &[".local", "bin", "omp.exe"],
    &["AppData", "Local", "Programs", "omp", "omp.exe"],
    &[
        "AppData",
        "Local",
        "Microsoft",
        "WinGet",
        "Links",
        "omp.exe",
    ],
    &["AppData", "Roaming", "npm", "omp.cmd"],
    &["scoop", "shims", "omp.exe"],
];

#[cfg(not(windows))]
const OMP_HOME_CANDIDATES: &[&[&str]] = &[
    &[".omp", "bin", "omp"],
    &[".bun", "bin", "omp"],
    &[".local", "bin", "omp"],
    &[".npm-global", "bin", "omp"],
    &[".local", "share", "pnpm", "omp"],
    &["Library", "pnpm", "omp"],
];

/// Where Homebrew puts `omp`, whatever `PATH` the gateway was started with.
#[cfg(windows)]
const OMP_SYSTEM_CANDIDATES: &[&str] = &[];

#[cfg(not(windows))]
const OMP_SYSTEM_CANDIDATES: &[&str] = &["/opt/homebrew/bin/omp", "/usr/local/bin/omp"];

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

/// The file of this program as it is installed now. An update can replace it while the program runs,
/// and Linux then adds ` (deleted)` to the path of the old one.
pub fn own_program() -> std::io::Result<PathBuf> {
    let running = std::env::current_exe()?;
    let replaced = running
        .to_str()
        .filter(|_| cfg!(target_os = "linux") && !running.exists())
        .and_then(|path| path.strip_suffix(" (deleted)"))
        .map(PathBuf::from);
    Ok(replaced.unwrap_or(running))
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
