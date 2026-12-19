use super::*;

/// Launch the Antigravity desktop application directly so it inherits the
/// selected agy home. A system opener might hand the request to another user
/// data directory. Never guess that an editor shim is the desktop app.
pub(crate) fn resolve_antigravity_app() -> Result<PathBuf, CliError> {
    if let Some(path) = std::env::var_os("AGY_APP_BIN")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
    {
        #[cfg(target_os = "macos")]
        if path.is_dir()
            && let Some(exe) = resolve_macos_app_bundle(&path, &["Antigravity"])
        {
            return Ok(exe);
        }
        return is_executable_file(&path)
            .then(|| canonicalize_clean(&path))
            .ok_or(CliError::NativeLaunch(
                "AGY_APP_BIN must point to the Antigravity App executable",
            ));
    }
    #[cfg(target_os = "macos")]
    for bundle in macos_bundle_candidates("Antigravity.app") {
        if let Some(exe) = resolve_macos_app_bundle(&bundle, &["Antigravity"]) {
            return Ok(exe);
        }
    }
    #[cfg(windows)]
    for root in ["LOCALAPPDATA", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        for dir in ["Programs/Antigravity", "Antigravity"] {
            let exe = PathBuf::from(&root).join(dir).join("Antigravity.exe");
            if is_executable_file(&exe) {
                return Ok(canonicalize_clean(&exe));
            }
        }
    }
    #[cfg(target_os = "linux")]
    for exe in [
        "/opt/Antigravity/antigravity",
        "/opt/antigravity/antigravity",
        "/usr/bin/antigravity-app",
    ]
    .map(PathBuf::from)
    {
        if is_executable_file(&exe) {
            return Ok(canonicalize_clean(&exe));
        }
    }
    Err(CliError::NativeLaunch(
        "install Antigravity App or set AGY_APP_BIN to its executable",
    ))
}

// ---------------------------------------------------------------------------
// Cross-Platform Claude Desktop Config Path Resolution
// ---------------------------------------------------------------------------

pub fn resolve_claude_desktop_path_sets() -> Result<Vec<ClaudeDesktopPathSet>, CliError> {
    let home = user_home_dir()?;

    #[cfg(target_os = "macos")]
    {
        Ok(vec![macos_claude_desktop_paths(&home)])
    }

    #[cfg(windows)]
    {
        let roaming = std::env::var_os("APPDATA")
            .filter(|s| !s.is_empty())
            .map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from);
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .map_or_else(|| home.join("AppData").join("Local"), PathBuf::from);
        Ok(windows_claude_desktop_path_sets(&roaming, &local))
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let in_flatpak = Path::new("/.flatpak-info").exists();
        let mut sets = vec![linux_claude_desktop_paths(
            &home,
            xdg.as_deref(),
            in_flatpak,
        )];
        if !in_flatpak {
            sets.extend(linux_flatpak_claude_desktop_path_sets(&home));
        }
        Ok(sets)
    }
}

#[cfg(any(target_os = "macos", test))]
#[must_use]
pub fn macos_claude_desktop_paths(home: &Path) -> ClaudeDesktopPathSet {
    let app_support = home.join("Library").join("Application Support");
    ClaudeDesktopPathSet::from_dirs(app_support.join("Claude"), app_support.join("Claude-3p"))
}

#[cfg(any(not(any(target_os = "macos", windows)), test))]
#[must_use]
pub fn linux_claude_desktop_paths(
    home: &Path,
    xdg_config_home: Option<&Path>,
    in_flatpak: bool,
) -> ClaudeDesktopPathSet {
    let base_config = match (in_flatpak, xdg_config_home) {
        (false, Some(xdg))
            if xdg.is_absolute() || xdg.to_str().is_some_and(|s| s.starts_with('/')) =>
        {
            xdg.to_path_buf()
        }
        _ => home.join(".config"),
    };
    ClaudeDesktopPathSet::from_dirs(base_config.join("Claude"), base_config.join("Claude-3p"))
}

#[cfg(any(not(any(target_os = "macos", windows)), test))]
#[must_use]
pub fn linux_flatpak_claude_desktop_path_sets(home: &Path) -> Vec<ClaudeDesktopPathSet> {
    let var_app = home.join(".var").join("app");
    let Ok(entries) = fs::read_dir(&var_app) else {
        return Vec::new();
    };
    let mut app_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.to_ascii_lowercase().contains("claude"))
        })
        .collect();
    app_dirs.sort();
    app_dirs
        .into_iter()
        .map(|app_dir| {
            let cfg = app_dir.join("config");
            ClaudeDesktopPathSet::from_dirs(cfg.join("Claude"), cfg.join("Claude-3p"))
        })
        .collect()
}

#[cfg(any(windows, test))]
#[must_use]
pub fn windows_claude_desktop_path_sets(
    roaming_app_data: &Path,
    local_app_data: &Path,
) -> Vec<ClaudeDesktopPathSet> {
    let mut sets = Vec::new();

    // 1. Standard Electron `userData` (`%APPDATA%\Claude` & `%APPDATA%\Claude-3p`).
    sets.push(ClaudeDesktopPathSet::from_dirs(
        roaming_app_data.join("Claude"),
        roaming_app_data.join("Claude-3p"),
    ));

    // 2. LocalAppData (`%LOCALAPPDATA%\Claude` & `%LOCALAPPDATA%\Claude-3p`) used by newer
    //    enterprise/3P desktop builds.
    if local_app_data != roaming_app_data {
        sets.push(ClaudeDesktopPathSet::from_dirs(
            local_app_data.join("Claude"),
            local_app_data.join("Claude-3p"),
        ));
    }

    // 3. Windows Store / MSIX virtualized `LocalCache` roots (`Packages\Claude_*\LocalCache\...`).
    let packages_dir = local_app_data.join("Packages");
    if let Ok(entries) = fs::read_dir(&packages_dir) {
        let mut pkg_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| name.starts_with("Claude_"))
            })
            .collect();
        pkg_dirs.sort();
        for pkg in pkg_dirs {
            let local_cache = pkg.join("LocalCache");
            if !local_cache.is_dir() {
                continue;
            }
            let msix_roaming = local_cache.join("Roaming");
            sets.push(ClaudeDesktopPathSet::from_dirs(
                msix_roaming.join("Claude"),
                msix_roaming.join("Claude-3p"),
            ));
            let msix_local = local_cache.join("Local");
            sets.push(ClaudeDesktopPathSet::from_dirs(
                msix_local.join("Claude"),
                msix_local.join("Claude-3p"),
            ));
        }
    }

    sets
}

// ---------------------------------------------------------------------------
// Cross-Platform Binary & Package Discovery
// ---------------------------------------------------------------------------

pub fn resolve_codex_app(explicit: Option<&Path>) -> Result<DesktopAppBinary, CliError> {
    if let Some(path) = explicit {
        return resolve_explicit_desktop_binary(DesktopKind::CodexApp, path);
    }

    #[cfg(target_os = "macos")]
    {
        // The unified desktop build is named ChatGPT.app. Older ChatGPT-only
        // releases cannot run Codex and must never receive a gateway credential.
        for bundle in ["ChatGPT.app", "Codex.app"]
            .into_iter()
            .flat_map(macos_bundle_candidates)
        {
            if bundle.ends_with("ChatGPT.app")
                && !bundle
                    .join("Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex")
                    .is_file()
            {
                continue;
            }
            if let Some(exe) = resolve_macos_app_bundle(&bundle, &["Codex", "ChatGPT"]) {
                return Ok(DesktopAppBinary::Direct {
                    display_label: format!("{} ({})", bundle.display(), exe.display()),
                    executable: exe,
                });
            }
        }
    }

    #[cfg(windows)]
    {
        for candidate in windows_codex_standalone_candidates() {
            if is_executable_file(&candidate) {
                let clean = canonicalize_clean(&candidate);
                return Ok(DesktopAppBinary::Direct {
                    display_label: clean.display().to_string(),
                    executable: clean,
                });
            }
        }
        if let Some(msix) = resolve_windows_msix_app(
            "OpenAI.Codex",
            &["App"],
            &[
                "app\\Codex.exe",
                "app\\ChatGPT.exe",
                "Codex.exe",
                "ChatGPT.exe",
            ],
        ) {
            return Ok(msix);
        }
    }

    for candidate in path_and_linux_candidates(&["codex-desktop", "codex-app"], "Codex") {
        if is_usable_direct_desktop_binary(&candidate) {
            let clean = canonicalize_clean(&candidate);
            return Ok(DesktopAppBinary::Direct {
                display_label: clean.display().to_string(),
                executable: clean,
            });
        }
    }

    Err(CliError::DesktopAppNotFound {
        app: "Codex App",
        hint: "install Codex desktop app or pass `--codex-app-bin <PATH>` (or set `CODEX_APP_BIN`)",
    })
}

pub fn resolve_claude_desktop(explicit: Option<&Path>) -> Result<DesktopAppBinary, CliError> {
    if let Some(path) = explicit {
        return resolve_explicit_desktop_binary(DesktopKind::ClaudeDesktop, path);
    }

    #[cfg(target_os = "macos")]
    {
        for bundle in macos_bundle_candidates("Claude.app") {
            if let Some(exe) = resolve_macos_app_bundle(&bundle, &["Claude"]) {
                return Ok(DesktopAppBinary::Direct {
                    display_label: format!("{} ({})", bundle.display(), exe.display()),
                    executable: exe,
                });
            }
        }
    }

    #[cfg(windows)]
    {
        for candidate in windows_claude_standalone_candidates() {
            if is_executable_file(&candidate) {
                let clean = canonicalize_clean(&candidate);
                return Ok(DesktopAppBinary::Direct {
                    display_label: clean.display().to_string(),
                    executable: clean,
                });
            }
        }
        if let Some(msix) = resolve_windows_msix_app(
            "Claude",
            &["Claude", "App"],
            &["app\\Claude.exe", "Claude.exe"],
        ) {
            return Ok(msix);
        }
    }

    for candidate in path_and_linux_candidates(&["claude-desktop"], "Claude") {
        if is_usable_direct_desktop_binary(&candidate) {
            let clean = canonicalize_clean(&candidate);
            return Ok(DesktopAppBinary::Direct {
                display_label: clean.display().to_string(),
                executable: clean,
            });
        }
    }

    Err(CliError::DesktopAppNotFound {
        app: "Claude Desktop",
        hint: "install Claude Desktop or pass `--claude-desktop-bin <PATH>` (or set `CLAUDE_DESKTOP_BIN`)",
    })
}

/// The WorkBuddy build's application: an explicit path, else its macOS bundle (by name in
/// `/Applications` or `~/Applications`), else its Windows install, else `workbuddy` on `PATH`.
pub fn resolve_workbuddy(
    build: liftgate_workbuddy_home::Build,
    explicit: Option<&Path>,
) -> Result<DesktopAppBinary, CliError> {
    use liftgate_workbuddy_home::Build;

    let kind = workbuddy_kind(build);
    if let Some(path) = explicit {
        return resolve_explicit_desktop_binary(kind, path);
    }

    #[cfg(target_os = "macos")]
    {
        let (bundle_name, exe_names): (&str, &[&str]) = match build {
            Build::China => ("WorkBuddy.app", &["WorkBuddy"]),
            Build::International => ("WorkBuddy AI.app", &["WorkBuddy AI", "WorkBuddy"]),
        };
        for bundle in macos_bundle_candidates(bundle_name) {
            if let Some(exe) = resolve_macos_app_bundle(&bundle, exe_names) {
                return Ok(DesktopAppBinary::Direct {
                    display_label: format!("{} ({})", bundle.display(), exe.display()),
                    executable: exe,
                });
            }
        }
    }

    #[cfg(windows)]
    {
        for candidate in windows_workbuddy_candidates(build) {
            if is_executable_file(&candidate) {
                let clean = canonicalize_clean(&candidate);
                return Ok(DesktopAppBinary::Direct {
                    display_label: clean.display().to_string(),
                    executable: clean,
                });
            }
        }
    }

    let bin_names: &[&str] = match build {
        Build::China => &["workbuddy"],
        Build::International => &["workbuddy-ai"],
    };
    let mut candidates = Vec::new();
    for dir in split_expanded_path_var() {
        for name in bin_names {
            if cfg!(windows) {
                candidates.push(dir.join(format!("{name}.exe")));
            }
            candidates.push(dir.join(name));
        }
    }
    for candidate in candidates {
        if is_usable_direct_desktop_binary(&candidate) {
            let clean = canonicalize_clean(&candidate);
            return Ok(DesktopAppBinary::Direct {
                display_label: clean.display().to_string(),
                executable: clean,
            });
        }
    }

    Err(CliError::DesktopAppNotFound {
        app: build.display_name(),
        hint: match build {
            Build::China => {
                "install WorkBuddy or pass `--workbuddy-bin <PATH>` (or set `WORKBUDDY_BIN`)"
            }
            Build::International => {
                "install WorkBuddy AI or pass `--workbuddy-bin <PATH>` (or set `WORKBUDDY_AI_BIN`)"
            }
        },
    })
}

/// Where the Windows installer puts each build: `Program Files` for every user, `Programs` in
/// the user's local app data for one. The international build's folder is assumed to follow
/// the China build's.
#[cfg(windows)]
fn windows_workbuddy_candidates(build: liftgate_workbuddy_home::Build) -> Vec<PathBuf> {
    use liftgate_workbuddy_home::Build;

    let (dir, exe) = match build {
        Build::China => ("WorkBuddy", "WorkBuddy.exe"),
        Build::International => ("WorkBuddy AI", "WorkBuddy AI.exe"),
    };
    let mut out = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432"] {
        if let Some(pf) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            out.push(PathBuf::from(pf).join(dir).join(exe));
        }
    }
    out.push(PathBuf::from("C:\\Program Files").join(dir).join(exe));
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(local).join("Programs").join(dir).join(exe));
    }
    out
}

fn resolve_explicit_desktop_binary(
    kind: DesktopKind,
    explicit: &Path,
) -> Result<DesktopAppBinary, CliError> {
    let preferred_names: &[&str] = match kind {
        DesktopKind::CodexApp => &["Codex", "ChatGPT", "codex-desktop", "codex-app"],
        DesktopKind::ClaudeDesktop => &["Claude", "claude-desktop"],
        DesktopKind::WorkBuddy => &["WorkBuddy"],
        DesktopKind::WorkBuddyAi => &["WorkBuddy AI", "WorkBuddy"],
    };
    if explicit.is_dir()
        && explicit
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && let Some(exe) = resolve_macos_app_bundle(explicit, preferred_names)
    {
        return Ok(DesktopAppBinary::Direct {
            display_label: format!("{} ({})", explicit.display(), exe.display()),
            executable: exe,
        });
    }

    #[cfg(windows)]
    {
        let path_lower = explicit.to_string_lossy().to_ascii_lowercase();
        if path_lower.contains("\\windowsapps\\") {
            let package: Option<(&str, &[&str], &[&str])> = match kind {
                DesktopKind::CodexApp => Some((
                    "OpenAI.Codex",
                    &["App"],
                    &[
                        "app\\Codex.exe",
                        "app\\ChatGPT.exe",
                        "Codex.exe",
                        "ChatGPT.exe",
                    ],
                )),
                DesktopKind::ClaudeDesktop => Some((
                    "Claude",
                    &["Claude", "App"],
                    &["app\\Claude.exe", "Claude.exe"],
                )),
                // Not packaged as MSIX: the explicit path is checked below.
                DesktopKind::WorkBuddy | DesktopKind::WorkBuddyAi => None,
            };
            if let Some((pkg_name, ids, rels)) = package
                && let Some(msix) = resolve_windows_msix_app(pkg_name, ids, rels)
            {
                return Ok(msix);
            }
        }
    }

    if is_executable_file(explicit) {
        let clean = canonicalize_clean(explicit);
        return Ok(DesktopAppBinary::Direct {
            display_label: clean.display().to_string(),
            executable: clean,
        });
    }

    let (app, hint) = match kind {
        DesktopKind::CodexApp => (
            "Codex App",
            "explicit `--codex-app-bin` path does not exist or is not an executable / `.app` bundle",
        ),
        DesktopKind::ClaudeDesktop => (
            "Claude Desktop",
            "explicit `--claude-desktop-bin` path does not exist or is not an executable / `.app` bundle",
        ),
        DesktopKind::WorkBuddy | DesktopKind::WorkBuddyAi => (
            kind.display_name(),
            "explicit `--workbuddy-bin` path does not exist or is not an executable / `.app` bundle",
        ),
    };
    Err(CliError::DesktopAppNotFound { app, hint })
}

fn resolve_macos_app_bundle(bundle_dir: &Path, preferred_names: &[&str]) -> Option<PathBuf> {
    let macos_dir = bundle_dir.join("Contents").join("MacOS");
    if !macos_dir.is_dir() {
        return None;
    }
    for name in preferred_names {
        let candidate = macos_dir.join(name);
        if is_executable_file(&candidate) {
            return Some(canonicalize_clean(&candidate));
        }
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(&macos_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_executable_file(p))
        .collect();
    entries.sort();
    entries.into_iter().next().map(|p| canonicalize_clean(&p))
}

#[cfg(target_os = "macos")]
fn macos_bundle_candidates(bundle_name: &str) -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("/Applications").join(bundle_name)];
    if let Ok(home) = user_home_dir() {
        out.push(home.join("Applications").join(bundle_name));
    }
    out
}

fn path_and_linux_candidates(bin_names: &[&str], app_prefix: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in split_expanded_path_var() {
        for name in bin_names {
            #[cfg(windows)]
            {
                out.push(dir.join(format!("{name}.exe")));
            }
            out.push(dir.join(name));
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        for name in bin_names {
            out.push(PathBuf::from("/usr/bin").join(name));
            out.push(PathBuf::from("/usr/local/bin").join(name));
            out.push(PathBuf::from("/usr/lib").join(name).join(name));
            out.push(PathBuf::from("/opt").join(app_prefix).join(name));
            out.push(PathBuf::from("/opt").join(name).join(name));
            out.push(PathBuf::from("/snap/bin").join(name));
        }
        let flatpak_ids: &[&str] = if app_prefix.eq_ignore_ascii_case("Claude") {
            &[
                "com.anthropic.Claude",
                "io.github.aaddrick.claude-desktop-debian",
            ]
        } else {
            &["com.openai.Codex", "com.openai.codex"]
        };
        if let Ok(home) = user_home_dir() {
            for name in bin_names {
                out.push(home.join(".local").join("bin").join(name));
            }
            for fp_id in flatpak_ids {
                out.push(
                    home.join(".local")
                        .join("share")
                        .join("flatpak")
                        .join("exports")
                        .join("bin")
                        .join(fp_id),
                );
            }
            for appimage_dir in [home.join("Applications"), home.join(".local").join("bin")] {
                if let Ok(entries) = fs::read_dir(&appimage_dir) {
                    let prefix_lower = app_prefix.to_ascii_lowercase();
                    let mut appimages: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                                let lower = n.to_ascii_lowercase();
                                lower.starts_with(&prefix_lower) && lower.ends_with(".appimage")
                            })
                        })
                        .collect();
                    appimages.sort();
                    appimages.reverse();
                    out.extend(appimages);
                }
            }
        }
        for fp_id in flatpak_ids {
            out.push(PathBuf::from("/var/lib/flatpak/exports/bin").join(fp_id));
        }
    }
    #[cfg(any(target_os = "macos", windows))]
    let _ = app_prefix;

    out
}

fn is_usable_direct_desktop_binary(path: &Path) -> bool {
    #[cfg(windows)]
    {
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.len() == 0
        {
            return false;
        }
    }
    is_executable_file(path)
}

#[cfg(windows)]
fn windows_codex_standalone_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        out.push(local.join("Programs").join("Codex").join("Codex.exe"));
        out.push(local.join("Codex").join("Codex.exe"));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
        out.push(pf.join("Codex").join("Codex.exe"));
    }
    out
}

#[cfg(windows)]
fn windows_claude_standalone_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        // Prefer the versioned `AnthropicClaude\app-*\claude.exe` binary directly over the
        // Squirrel launcher stub (`AnthropicClaude\claude.exe`) so PID tracking follows the GUI.
        let squirrel_root = local.join("AnthropicClaude");
        if let Ok(entries) = fs::read_dir(&squirrel_root) {
            let mut app_dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("app-"))
                })
                .collect();
            app_dirs.sort();
            app_dirs.reverse();
            for dir in app_dirs {
                out.push(dir.join("claude.exe"));
                out.push(dir.join("Claude.exe"));
            }
        }
        out.push(squirrel_root.join("claude.exe"));
        out.push(local.join("Programs").join("Claude").join("Claude.exe"));
        out.push(
            local
                .join("Programs")
                .join("claude-desktop")
                .join("Claude.exe"),
        );
    }
    if let Some(pf) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
        out.push(pf.join("Claude").join("Claude.exe"));
    }
    out
}

#[cfg(windows)]
#[derive(Clone, Debug, Deserialize)]
struct AppxPackageInfo {
    #[serde(rename = "Name")]
    pub(super) name: String,
    #[serde(rename = "PackageFamilyName")]
    pub(super) package_family_name: String,
    #[serde(rename = "InstallLocation")]
    install_location: String,
}

#[cfg(windows)]
fn query_installed_msix_packages() -> &'static [AppxPackageInfo] {
    static CACHE: std::sync::OnceLock<Vec<AppxPackageInfo>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let ps_exe = windows_powershell_exe();
        let script = "@(foreach ($n in @('OpenAI.Codex', 'Claude')) { \
            Get-AppxPackage -Name $n -ErrorAction SilentlyContinue | \
            Select-Object -First 1 Name, PackageFamilyName, InstallLocation \
        }) | ConvertTo-Json -Compress";
        let output = std::process::Command::new(ps_exe)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let Ok(out) = output else {
            return Vec::new();
        };
        let raw = String::from_utf8_lossy(&out.stdout);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return Vec::new();
        }
        if let Ok(list) = serde_json::from_str::<Vec<AppxPackageInfo>>(trimmed) {
            list
        } else if let Ok(single) = serde_json::from_str::<AppxPackageInfo>(trimmed) {
            vec![single]
        } else {
            Vec::new()
        }
    })
}

#[cfg(windows)]
fn resolve_windows_msix_app(
    package_name: &str,
    preferred_app_ids: &[&str],
    fallback_rel_exes: &[&str],
) -> Option<DesktopAppBinary> {
    let pkg = query_installed_msix_packages()
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(package_name))?;
    let install_dir = PathBuf::from(&pkg.install_location);
    if !install_dir.is_dir() {
        return None;
    }

    let manifest_xml = read_bounded_utf8(
        &install_dir.join("AppxManifest.xml"),
        MAX_DESKTOP_CONFIG_BYTES,
    )
    .unwrap_or_default();
    if let Some((app_id, exe_rel)) =
        parse_appx_manifest_primary_app(&manifest_xml, preferred_app_ids)
    {
        let exe_rel = exe_rel.replace('/', "\\");
        let exe_full = install_dir.join(&exe_rel);
        return Some(DesktopAppBinary::WindowsMsix {
            display_label: format!("{} [MSIX {}]", exe_full.display(), pkg.package_family_name),
            package_family_name: pkg.package_family_name.clone(),
            app_id,
            executable_rel: exe_rel,
            executable_full: exe_full,
        });
    }

    let app_id = preferred_app_ids
        .first()
        .copied()
        .unwrap_or("App")
        .to_owned();
    for rel in fallback_rel_exes {
        let full = install_dir.join(rel);
        if full.is_file() {
            return Some(DesktopAppBinary::WindowsMsix {
                display_label: format!("{} [MSIX {}]", full.display(), pkg.package_family_name),
                package_family_name: pkg.package_family_name.clone(),
                app_id,
                executable_rel: (*rel).to_owned(),
                executable_full: full,
            });
        }
    }
    None
}

#[cfg(any(windows, test))]
#[must_use]
pub fn parse_appx_manifest_primary_app(
    manifest_xml: &str,
    preferred_app_ids: &[&str],
) -> Option<(String, String)> {
    let mut discovered: Vec<(String, String)> = Vec::new();
    let mut rest = manifest_xml;
    while let Some(pos) = rest.find("<Application") {
        let after_tag = rest.get(pos + "<Application".len()..)?;
        let valid_boundary = after_tag
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_whitespace() || c == '>');
        if !valid_boundary {
            rest = after_tag;
            continue;
        }
        let Some(end_pos) = after_tag.find('>') else {
            break;
        };
        let attrs = after_tag.get(..end_pos).unwrap_or("");
        if let (Some(id), Some(exe)) = (
            extract_xml_attr(attrs, "Id"),
            extract_xml_attr(attrs, "Executable"),
        ) {
            discovered.push((id, exe));
        }
        rest = after_tag.get(end_pos + 1..).unwrap_or("");
    }

    for preferred in preferred_app_ids {
        if let Some(found) = discovered
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(preferred))
        {
            return Some(found.clone());
        }
    }
    discovered
        .iter()
        .find(|(_, exe)| !exe.to_ascii_lowercase().contains("resources"))
        .or_else(|| discovered.first())
        .cloned()
}

#[cfg(any(windows, test))]
fn extract_xml_attr(tag_attrs: &str, attr_name: &str) -> Option<String> {
    let pattern = format!("{attr_name}=\"");
    let mut search = tag_attrs;
    while let Some(idx) = search.find(&pattern) {
        let valid_prefix = idx == 0
            || search
                .get(..idx)
                .and_then(|before| before.chars().next_back())
                .is_some_and(|ch| ch.is_ascii_whitespace());
        let after = search.get(idx + pattern.len()..)?;
        if valid_prefix {
            let end_quote = after.find('"')?;
            return after.get(..end_quote).map(str::to_owned);
        }
        search = after;
    }
    None
}

#[cfg(windows)]
pub(super) fn windows_powershell_exe() -> PathBuf {
    if let Some(sys_root) = std::env::var_os("SystemRoot").filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("powershell.exe")
}

#[cfg(windows)]
pub(super) fn windows_conhost_exe() -> Option<PathBuf> {
    let sys_root = std::env::var_os("SystemRoot").filter(|s| !s.is_empty())?;
    let candidate = PathBuf::from(sys_root).join("System32").join("conhost.exe");
    candidate.is_file().then_some(candidate)
}

#[cfg(windows)]
pub(super) struct MsixTempFilesGuard {
    pub(super) spec_path: PathBuf,
    pub(super) result_path: PathBuf,
}

#[cfg(windows)]
impl Drop for MsixTempFilesGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.spec_path);
        let _ = fs::remove_file(&self.result_path);
    }
}
