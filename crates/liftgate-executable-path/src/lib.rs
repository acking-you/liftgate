//! Locate executables across platforms, including Antigravity, Pi, Oh My Pi (`omp`) and Node.js
//! installations outside `PATH`, and diagnose local runtime requirements.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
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
    resolve_named_cli(explicit, "pi", PI_EXECUTABLE_NAMES, PI_HOME_CANDIDATES)
}

/// Resolves the Oh My Pi coding agent CLI (`omp`): `explicit` when it names an executable file (or
/// a program on `PATH`), else `PATH`, else the directories `omp`'s standalone, Bun, npm and pnpm
/// installers use.
#[must_use]
pub fn resolve_omp_binary(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(found) =
        resolve_named_cli(explicit, "omp", OMP_EXECUTABLE_NAMES, OMP_HOME_CANDIDATES)
    {
        return Some(found);
    }
    if explicit.is_some() {
        return None;
    }
    omp_extra_candidates()
        .into_iter()
        .find(|candidate| is_executable_file(candidate))
}

fn resolve_named_cli(
    explicit: Option<&Path>,
    canonical_stem: &str,
    executable_names: &[&str],
    home_candidates: &[&[&str]],
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
        // A bare name (`pi`, `omp`) is looked up on `PATH`; an explicit path that does not exist is not.
        let bare = path.components().count() == 1;
        let name = path.to_str().filter(|_| bare)?;
        let dirs = split_expanded_path_var();
        if name.eq_ignore_ascii_case(canonical_stem) {
            return search_path_entries(dirs, executable_names);
        }
        return search_path_entries(dirs, &[name]);
    }
    if let Some(found) = search_path_entries(split_expanded_path_var(), executable_names) {
        return Some(found);
    }
    let home = user_home_dir()?;
    home_candidates
        .iter()
        .map(|parts| parts.iter().fold(home.clone(), |dir, part| dir.join(part)))
        .find(|candidate| is_executable_file(candidate))
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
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

fn omp_extra_candidates() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            out.push(base.join("Programs").join("omp").join("omp.exe"));
            out.push(
                base.join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join("omp.exe"),
            );
        }
        out
    }
    #[cfg(not(windows))]
    {
        vec![
            PathBuf::from("/opt/homebrew/bin/omp"),
            PathBuf::from("/usr/local/bin/omp"),
        ]
    }
}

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

/// Minimum Node.js version `@earendil-works/pi-coding-agent` (`pi`) requires (`engines.node`).
pub const PI_MIN_NODE_VERSION: (u32, u32, u32) = (22, 19, 0);
/// Human-readable minimum Node.js version string for Pi (`"22.19.0"`).
pub const PI_MIN_NODE_VERSION_STR: &str = "22.19.0";
/// Minimum `@earendil-works/pi-coding-agent` (`pi`) version required for `pi auth login` and
/// `pi --mode rpc` v1.9+ (`1.9.0`).
pub const PI_MIN_CLI_VERSION: (u32, u32, u32) = (1, 9, 0);
/// Human-readable minimum Pi CLI version string (`"1.9.0"`).
pub const PI_MIN_CLI_VERSION_STR: &str = "1.9.0";

/// Package install command for Pi (`@earendil-works/pi-coding-agent`) via npm.
pub const PI_NPM_INSTALL_COMMAND: &str = "npm install -g @earendil-works/pi-coding-agent@latest";
/// Package install command for Pi (`@earendil-works/pi-coding-agent`) via Bun.
pub const PI_BUN_INSTALL_COMMAND: &str = "bun install -g @earendil-works/pi-coding-agent@latest";
/// Package install command for Oh My Pi (`@oh-my-pi/pi-coding-agent`) via Bun.
pub const OMP_BUN_INSTALL_COMMAND: &str = "bun install -g @oh-my-pi/pi-coding-agent";
/// Package install command for Oh My Pi (`@oh-my-pi/pi-coding-agent`) via npm.
pub const OMP_NPM_INSTALL_COMMAND: &str = "npm install -g @oh-my-pi/pi-coding-agent";

/// Standalone shell/PowerShell install command for Oh My Pi (`omp`), which works without Node.js.
#[must_use]
pub const fn omp_standalone_install_command() -> &'static str {
    if cfg!(windows) {
        "irm https://omp.sh/install.ps1 | iex"
    } else {
        "curl -fsSL https://omp.sh/install | sh"
    }
}

/// Parsed `node --version` tuple (`vMAJOR.MINOR.PATCH`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// Display tag with leading `v` (e.g. `"v20.20.1"`).
    pub raw: String,
}

impl NodeVersion {
    /// Parses output such as `"v20.20.1\n"` or `"22.19.0-nightly.1"`.
    #[must_use]
    pub fn parse(output: &str) -> Option<Self> {
        let token = output.split_whitespace().next()?.trim();
        let stripped = token
            .strip_prefix('v')
            .or_else(|| token.strip_prefix('V'))
            .unwrap_or(token);
        let core = stripped.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next().unwrap_or("0").parse().ok()?;
        let patch: u32 = parts.next().unwrap_or("0").parse().ok()?;
        Some(Self {
            major,
            minor,
            patch,
            raw: format!("v{major}.{minor}.{patch}"),
        })
    }

    /// Whether this version is at least `(req_maj, req_min, req_pat)`.
    #[must_use]
    pub const fn meets_minimum(&self, required: (u32, u32, u32)) -> bool {
        let (req_maj, req_min, req_pat) = required;
        if self.major != req_maj {
            return self.major > req_maj;
        }
        if self.minor != req_min {
            return self.minor > req_min;
        }
        self.patch >= req_pat
    }

    /// Whether this Node.js version satisfies Pi's `>= 22.19.0` requirement.
    #[must_use]
    pub const fn meets_pi_minimum(&self) -> bool {
        self.meets_minimum(PI_MIN_NODE_VERSION)
    }
}

/// Local installation and runtime snapshot for the `pi` and `omp` coding agent providers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiOmpRuntimeDiagnostics {
    pub pi_binary: Option<PathBuf>,
    /// Detected `pi --version` when `pi` is installed and answers `--version`.
    pub pi_version: Option<NodeVersion>,
    pub omp_binary: Option<PathBuf>,
    pub bun_binary: Option<PathBuf>,
    pub node_binary: Option<PathBuf>,
    pub node_version: Option<NodeVersion>,
    /// Actionable command to install or upgrade Node.js to `>= 22.19.0` on this host.
    pub node_upgrade_command: String,
    /// Primary command to install `pi`.
    pub pi_install_command: &'static str,
    /// Secondary command to install `pi` (when Bun or npm is also available).
    pub pi_alt_install_command: Option<&'static str>,
    /// Primary command to install `omp` (works without upgrading Node.js).
    pub omp_install_command: &'static str,
    /// Secondary command to install `omp`.
    pub omp_alt_install_command: &'static str,
}

impl PiOmpRuntimeDiagnostics {
    /// Probes `pi`, `omp`, `bun`, `node --version`, and local Node version managers synchronously.
    #[must_use]
    pub fn detect(pi_explicit: Option<&Path>, omp_explicit: Option<&Path>) -> Self {
        let pi_binary = resolve_pi_binary(pi_explicit);
        let pi_version = pi_binary.as_deref().and_then(detect_pi_cli_version);
        let omp_binary = resolve_omp_binary(omp_explicit);
        let bun_binary = resolve_bun_binary();
        let node_binary = resolve_node_binary();
        let node_version = node_binary
            .as_deref()
            .and_then(|n| probe_cli_version(n, NODE_VERSION_TIMEOUT));
        let node_upgrade_command = detect_node_upgrade_command();

        let (pi_install_command, pi_alt_install_command) = if bun_binary.is_some() {
            (PI_NPM_INSTALL_COMMAND, Some(PI_BUN_INSTALL_COMMAND))
        } else {
            (PI_NPM_INSTALL_COMMAND, None)
        };

        let (omp_install_command, omp_alt_install_command) = if bun_binary.is_some() {
            (OMP_BUN_INSTALL_COMMAND, omp_standalone_install_command())
        } else {
            (omp_standalone_install_command(), OMP_BUN_INSTALL_COMMAND)
        };

        Self {
            pi_binary,
            pi_version,
            omp_binary,
            bun_binary,
            node_binary,
            node_version,
            node_upgrade_command,
            pi_install_command,
            pi_alt_install_command,
            omp_install_command,
            omp_alt_install_command,
        }
    }

    /// Whether Node.js is present and satisfies Pi's `>= 22.19.0` engine requirement.
    #[must_use]
    pub fn node_meets_pi_minimum(&self) -> bool {
        self.node_version
            .as_ref()
            .is_some_and(NodeVersion::meets_pi_minimum)
    }

    /// Whether an installed `pi` CLI answered `--version` with a version older than `1.9.0`
    /// (for example `0.74.2` installed under Node 20, which lacks `pi auth login`).
    #[must_use]
    pub fn pi_outdated(&self) -> bool {
        self.pi_version
            .as_ref()
            .is_some_and(|v| !v.meets_minimum(PI_MIN_CLI_VERSION))
    }

    /// Whether `pi` is present and not known to be older than `1.9.0`.
    #[must_use]
    pub fn pi_usable(&self) -> bool {
        self.pi_binary.is_some() && !self.pi_outdated()
    }

    /// Whether Oh My Pi (`omp`) should be recommended over `pi` because `pi` is missing or older
    /// than `1.9.0` and the host's Node.js is older than `22.19.0` (or missing).
    #[must_use]
    pub fn recommend_omp_for_pi(&self) -> bool {
        !self.pi_usable() && !self.node_meets_pi_minimum()
    }

    /// Actionable, copy-pasteable guidance when `pi` is missing or older than `1.9.0`
    /// (`bin` is the CLI name, e.g. `lg`).
    #[must_use]
    pub fn format_missing_pi_guidance(&self, bin: &str, provider_id: &str) -> String {
        let pi_state = match &self.pi_version {
            Some(ver) if !ver.meets_minimum(PI_MIN_CLI_VERSION) => format!(
                "installed `pi` is {} (Liftgate requires `@earendil-works/pi-coding-agent` >= {PI_MIN_CLI_VERSION_STR} for `pi auth login` and `pi --mode rpc`)",
                ver.raw
            ),
            _ => "`pi` (`@earendil-works/pi-coding-agent`) is not installed".to_owned(),
        };
        match &self.node_version {
            Some(ver) if !ver.meets_pi_minimum() => {
                let omp_step = if self.omp_binary.is_some() {
                    format!(
                        "Recommended: Oh My Pi (`omp`) is already installed on this machine and works without upgrading Node.js — sign in directly with `{bin} provider login omp` (or choose Oh My Pi in the dashboard)."
                    )
                } else {
                    format!(
                        "Recommended: install and use Oh My Pi (`omp`) instead (`{}`), which needs no Node.js upgrade, then run `{bin} provider login omp`.",
                        self.omp_install_command
                    )
                };
                format!(
                    "{pi_state}, and local Node.js is {} (Pi >= {PI_MIN_CLI_VERSION_STR} requires Node.js >= {PI_MIN_NODE_VERSION_STR}). {omp_step} Or upgrade Node.js to >= {PI_MIN_NODE_VERSION_STR} and install Pi: `{} && {}`, then run `{bin} provider login {provider_id}`.",
                    ver.raw, self.node_upgrade_command, PI_NPM_INSTALL_COMMAND
                )
            }
            None => {
                let omp_step = if self.omp_binary.is_some() {
                    format!(
                        "Recommended: Oh My Pi (`omp`) is already installed on this machine — sign in directly with `{bin} provider login omp`."
                    )
                } else {
                    format!(
                        "Recommended: install Oh My Pi (`omp`) (`{}`), which runs without Node.js, then run `{bin} provider login omp`.",
                        self.omp_install_command
                    )
                };
                format!(
                    "{pi_state}, and Node.js was not detected (Pi >= {PI_MIN_CLI_VERSION_STR} requires Node.js >= {PI_MIN_NODE_VERSION_STR}). {omp_step} Or install Node.js >= {PI_MIN_NODE_VERSION_STR} and Pi: `{} && {}`, then run `{bin} provider login {provider_id}`.",
                    self.node_upgrade_command, PI_NPM_INSTALL_COMMAND
                )
            }
            Some(_) => {
                let install = match self.pi_alt_install_command {
                    Some(alt) => format!("`{}` (or `{alt}`)", self.pi_install_command),
                    None => format!("`{}`", self.pi_install_command),
                };
                format!(
                    "{pi_state}. Install or upgrade Pi with {install}, then run `{bin} provider login {provider_id}`."
                )
            }
        }
    }

    /// Actionable, copy-pasteable guidance when `omp` is missing (`bin` is the CLI name, e.g. `lg`).
    #[must_use]
    pub fn format_missing_omp_guidance(&self, bin: &str, provider_id: &str) -> String {
        format!(
            "`omp` (Oh My Pi) is not installed on this host. Install it with `{}` (or `{}`), then run `{bin} provider login {provider_id}`.",
            self.omp_install_command, self.omp_alt_install_command
        )
    }
}

#[cfg(windows)]
const NODE_EXECUTABLE_NAMES: &[&str] = &["node.exe", "node.cmd"];
#[cfg(not(windows))]
const NODE_EXECUTABLE_NAMES: &[&str] = &["node"];

#[cfg(windows)]
const BUN_EXECUTABLE_NAMES: &[&str] = &["bun.exe", "bun.cmd"];
#[cfg(not(windows))]
const BUN_EXECUTABLE_NAMES: &[&str] = &["bun"];

/// Resolves `bun` from `PATH` or `~/.bun/bin`.
#[must_use]
pub fn resolve_bun_binary() -> Option<PathBuf> {
    if let Some(found) = search_path_entries(split_expanded_path_var(), BUN_EXECUTABLE_NAMES) {
        return Some(found);
    }
    let home = user_home_dir()?;
    let bin_dir = home.join(".bun").join("bin");
    BUN_EXECUTABLE_NAMES
        .iter()
        .map(|name| bin_dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// Resolves `node` from `PATH` or common version-manager / package-manager locations.
#[must_use]
pub fn resolve_node_binary() -> Option<PathBuf> {
    if let Some(found) = search_path_entries(split_expanded_path_var(), NODE_EXECUTABLE_NAMES) {
        return Some(found);
    }
    if let Some(nvm_bin) = std::env::var_os("NVM_BIN") {
        let dir = PathBuf::from(nvm_bin);
        if let Some(found) = search_path_entries(std::iter::once(dir), NODE_EXECUTABLE_NAMES) {
            return Some(found);
        }
    }
    let mut dirs = Vec::new();
    if let Some(home) = user_home_dir() {
        dirs.push(home.join(".volta").join("bin"));
        dirs.push(home.join(".fnm").join("current").join("bin"));
        dirs.push(
            home.join(".local")
                .join("share")
                .join("fnm")
                .join("aliases")
                .join("default")
                .join("bin"),
        );
        dirs.push(home.join(".local").join("share").join("mise").join("shims"));
        dirs.push(home.join(".asdf").join("shims"));
        dirs.push(home.join(".nvm").join("current").join("bin"));
        let nvm_versions = home.join(".nvm").join("versions").join("node");
        if let Ok(entries) = fs::read_dir(&nvm_versions) {
            let mut versioned: Vec<(NodeVersion, PathBuf)> = entries
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let ver = NodeVersion::parse(&name.to_string_lossy())?;
                    Some((ver, entry.path().join("bin")))
                })
                .collect();
            versioned.sort_by(|(a, _), (b, _)| {
                (b.major, b.minor, b.patch).cmp(&(a.major, a.minor, a.patch))
            });
            for (_, bin_dir) in versioned {
                dirs.push(bin_dir);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(symlink) = std::env::var_os("NVM_SYMLINK") {
            dirs.push(PathBuf::from(symlink));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            dirs.push(PathBuf::from(pf).join("nodejs"));
        }
    }
    #[cfg(not(windows))]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }
    search_path_entries(dirs, NODE_EXECUTABLE_NAMES)
}

const NODE_VERSION_TIMEOUT: Duration = Duration::from_millis(1500);
const PI_VERSION_TIMEOUT: Duration = Duration::from_millis(4000);
const NODE_VERSION_POLL: Duration = Duration::from_millis(15);
const NODE_VERSION_MAX_BYTES: u64 = 64;
const PACKAGE_JSON_MAX_BYTES: u64 = 16 * 1024;

fn detect_pi_cli_version(pi_bin: &Path) -> Option<NodeVersion> {
    read_pi_package_json_version(pi_bin).or_else(|| probe_cli_version(pi_bin, PI_VERSION_TIMEOUT))
}

/// Reads `@earendil-works/pi-coding-agent` / `@mariozechner/pi-coding-agent` `package.json`
/// adjacent to a symlinked JS entrypoint or Windows `.cmd` shim without spawning Node.js.
fn read_pi_package_json_version(pi_bin: &Path) -> Option<NodeVersion> {
    let mut candidates = Vec::with_capacity(5);
    let resolved = canonicalize_clean(pi_bin);
    let mut dir = resolved.parent();
    for _ in 0..3 {
        let Some(current) = dir else {
            break;
        };
        candidates.push(current.join("package.json"));
        dir = current.parent();
    }
    if let Some(bin_dir) = pi_bin.parent() {
        candidates.push(
            bin_dir
                .join("node_modules")
                .join("@earendil-works")
                .join("pi-coding-agent")
                .join("package.json"),
        );
        candidates.push(
            bin_dir
                .join("node_modules")
                .join("@mariozechner")
                .join("pi-coding-agent")
                .join("package.json"),
        );
    }
    for pkg_path in candidates {
        let Ok(file) = fs::File::open(&pkg_path) else {
            continue;
        };
        let mut raw = String::new();
        if file
            .take(PACKAGE_JSON_MAX_BYTES)
            .read_to_string(&mut raw)
            .is_err()
        {
            continue;
        }
        if raw.contains("\"@mariozechner/pi-coding-agent\"") {
            return NodeVersion::parse("0.0.0");
        }
        if !raw.contains("\"@earendil-works/pi-coding-agent\"") {
            continue;
        }
        if let Some(ver) = extract_json_string_field(&raw, "version").and_then(NodeVersion::parse) {
            return Some(ver);
        }
    }
    None
}

fn extract_json_string_field<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    let pattern = format!("\"{key}\"");
    let mut rest = raw;
    while let Some(idx) = rest.find(&pattern) {
        let after_key = rest.get(idx + pattern.len()..)?.trim_start();
        rest = after_key;
        let Some(after_colon) = after_key.strip_prefix(':') else {
            continue;
        };
        let quoted = after_colon.trim_start().strip_prefix('"')?;
        let end = quoted.find('"')?;
        return quoted.get(..end);
    }
    None
}

fn probe_cli_version(program: &Path, timeout: Duration) -> Option<NodeVersion> {
    let mut child = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(NODE_VERSION_POLL);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut stdout = child.stdout.take()?;
    let mut raw = String::new();
    stdout
        .by_ref()
        .take(NODE_VERSION_MAX_BYTES)
        .read_to_string(&mut raw)
        .ok()?;
    NodeVersion::parse(&raw)
}

fn detect_node_upgrade_command() -> String {
    let path_dirs = split_expanded_path_var();
    let has_tool = |stem: &str| -> bool {
        #[cfg(windows)]
        let names = [format!("{stem}.exe"), format!("{stem}.cmd")];
        #[cfg(not(windows))]
        let names = [stem.to_owned()];
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        search_path_entries(path_dirs.clone(), &refs).is_some()
    };
    let home = user_home_dir();
    let has_nvm = std::env::var_os("NVM_DIR").is_some()
        || std::env::var_os("NVM_HOME").is_some()
        || home.as_ref().is_some_and(|h| h.join(".nvm").is_dir());
    if has_nvm {
        return if cfg!(windows) {
            format!("nvm install {PI_MIN_NODE_VERSION_STR} && nvm use {PI_MIN_NODE_VERSION_STR}")
        } else {
            "nvm install 22 && nvm alias default 22".to_owned()
        };
    }
    if std::env::var_os("FNM_DIR").is_some() || has_tool("fnm") {
        return "fnm install 22 && fnm default 22".to_owned();
    }
    if std::env::var_os("VOLTA_HOME").is_some() || has_tool("volta") {
        return "volta install node@22".to_owned();
    }
    if has_tool("mise") {
        return "mise use -g node@22".to_owned();
    }
    if cfg!(target_os = "macos") && has_tool("brew") {
        return "brew install node@22".to_owned();
    }
    if cfg!(windows) {
        return "winget install OpenJS.NodeJS.LTS".to_owned();
    }
    if cfg!(target_os = "macos") {
        return "curl -o- https://raw.githubusercontent.com/nvm-sh/nvm/v0.40.3/install.sh | bash && nvm install 22".to_owned();
    }
    "curl -fsSL https://fnm.vercel.app/install | bash && fnm install 22".to_owned()
}
