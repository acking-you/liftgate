use super::*;

pub(super) async fn terminate_specific_pids(pids: &[u32]) {
    let self_pid = std::process::id();
    let live: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|&pid| pid != 0 && pid != self_pid && is_pid_alive(pid))
        .collect();
    if live.is_empty() {
        return;
    }

    #[cfg(unix)]
    {
        for &pid in &live {
            if let Ok(raw) = i32::try_from(pid)
                && raw > 0
            {
                // SAFETY: Sends polite `SIGTERM` to a Liftgate-tracked session PID.
                unsafe {
                    let _ = libc::kill(raw, libc::SIGTERM);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        for &pid in &live {
            let _ = std::process::Command::new("taskkill.exe")
                .args(["/PID", &pid.to_string(), "/T"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }

    for _ in 0..12u8 {
        if !live.iter().copied().any(is_pid_alive) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[cfg(unix)]
    {
        for &pid in &live {
            if is_pid_alive(pid)
                && let Ok(raw) = i32::try_from(pid)
                && raw > 0
            {
                // SAFETY: Escalates to `SIGKILL` on unresponsive Liftgate-tracked session PID.
                unsafe {
                    let _ = libc::kill(raw, libc::SIGKILL);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        for &pid in &live {
            if is_pid_alive(pid) {
                let _ = std::process::Command::new("taskkill.exe")
                    .args(["/F", "/PID", &pid.to_string(), "/T"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
}

pub(super) async fn stop_running_desktop_app(kind: DesktopKind, explicit_bin: Option<&Path>) {
    let initial_pids = find_running_desktop_pids(kind, explicit_bin);
    if initial_pids.is_empty() {
        return;
    }

    #[cfg(target_os = "macos")]
    {
        let application = match kind {
            DesktopKind::CodexApp => "application \"Codex\"".to_owned(),
            DesktopKind::ClaudeDesktop => "application \"Claude\"".to_owned(),
            DesktopKind::WorkBuddy => format!(
                "application id \"{}\"",
                liftgate_workbuddy_home::Build::China.bundle_id()
            ),
            DesktopKind::WorkBuddyAi => format!(
                "application id \"{}\"",
                liftgate_workbuddy_home::Build::International.bundle_id()
            ),
        };
        let _ = tokio::process::Command::new("/usr/bin/osascript")
            .args(["-e", &format!("tell {application} to quit")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }

    #[cfg(unix)]
    {
        for &pid in &initial_pids {
            if let Ok(raw) = i32::try_from(pid)
                && raw > 0
            {
                // SAFETY: Sends polite `SIGTERM` to verified desktop application PID.
                unsafe {
                    let _ = libc::kill(raw, libc::SIGTERM);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        for &pid in &initial_pids {
            let _ = std::process::Command::new("taskkill.exe")
                .args(["/PID", &pid.to_string(), "/T"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }

    for _ in 0..25u8 {
        if find_running_desktop_pids(kind, explicit_bin).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(160)).await;
    }

    let stubborn = find_running_desktop_pids(kind, explicit_bin);
    #[cfg(unix)]
    {
        for pid in stubborn {
            if let Ok(raw) = i32::try_from(pid)
                && raw > 0
            {
                // SAFETY: Force-terminates unresponsive desktop app PID requested via `--restart-app`.
                unsafe {
                    let _ = libc::kill(raw, libc::SIGKILL);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        for pid in stubborn {
            let _ = std::process::Command::new("taskkill.exe")
                .args(["/F", "/PID", &pid.to_string(), "/T"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
}

/// Enumerates running desktop GUI process IDs for `kind`, carefully excluding CLI binaries
/// (`claude` Code CLI, `codex` CLI, bundled `resources/codex.exe` app-server) so terminal
/// agent sessions are never misidentified as desktop GUI windows.
#[must_use]
pub fn find_running_desktop_pids(kind: DesktopKind, explicit_bin: Option<&Path>) -> Vec<u32> {
    let self_pid = std::process::id();
    let explicit_norm = explicit_bin.map(|p| normalize_match_path(&canonicalize_clean(p)));

    #[cfg(windows)]
    {
        find_running_desktop_pids_windows(kind, self_pid, explicit_norm.as_deref())
    }

    #[cfg(target_os = "linux")]
    {
        find_running_desktop_pids_linux(kind, self_pid, explicit_norm.as_deref())
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    {
        find_running_desktop_pids_ps(kind, self_pid, explicit_norm.as_deref())
    }
}

pub(super) fn normalize_match_path(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

pub(super) fn is_matching_desktop_exe_path(
    kind: DesktopKind,
    raw_exe_path: &str,
    explicit_norm: Option<&str>,
) -> bool {
    let norm = raw_exe_path.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();

    if let Some(exp) = explicit_norm {
        let cmp_target = if cfg!(windows) { &lower } else { &norm };
        if cmp_target == exp || cmp_target.starts_with(&format!("{exp}/")) {
            return true;
        }
    }

    // Never match Electron helper bundles on macOS (`... Helper.app/Contents/MacOS/...`)
    // or bundled CLI sidecars (`.../resources/codex`, `claude-ssh-proxy`, etc.).
    if lower.contains("helper.app/") || lower.contains("helper (") || lower.contains("/resources/")
    {
        return false;
    }

    let file_name = lower.rsplit('/').next().unwrap_or("");
    match kind {
        DesktopKind::CodexApp => {
            if lower.ends_with("/codex.app/contents/macos/codex")
                || lower.ends_with("/chatgpt.app/contents/macos/chatgpt")
            {
                return true;
            }
            if lower.contains("/windowsapps/openai.codex_")
                && (file_name == "chatgpt.exe" || file_name == "codex.exe")
            {
                return true;
            }
            if (lower.contains("/programs/codex/") || lower.contains("/appdata/local/codex/"))
                && file_name == "codex.exe"
            {
                return true;
            }
            file_name == "codex-desktop"
                || file_name == "codex-desktop.exe"
                || file_name == "codex-app"
                || file_name == "codex-app.exe"
                || (file_name.starts_with("codex") && file_name.ends_with(".appimage"))
                || lower.ends_with("/opt/codex/codex")
        }
        DesktopKind::ClaudeDesktop => {
            if lower.ends_with("/claude.app/contents/macos/claude") {
                return true;
            }
            if (lower.contains("/windowsapps/claude_")
                || lower.contains("/anthropicclaude/")
                || lower.contains("/programs/claude/")
                || lower.contains("/programs/claude-desktop/")
                || lower.contains("/program files/claude/"))
                && file_name == "claude.exe"
            {
                return true;
            }
            file_name == "claude-desktop"
                || file_name == "claude-desktop.exe"
                || (file_name.starts_with("claude") && file_name.ends_with(".appimage"))
                || lower.ends_with("/opt/claude/claude")
        }
        // The main executable also runs WorkBuddy's daemon and CLI workers as Node
        // (`ELECTRON_RUN_AS_NODE`); they belong to the same app and quit with it.
        DesktopKind::WorkBuddy => {
            lower.contains("/workbuddy.app/contents/macos/")
                || matches!(file_name, "workbuddy.exe" | "workbuddy")
        }
        DesktopKind::WorkBuddyAi => {
            lower.contains("/workbuddy ai.app/contents/macos/")
                || matches!(
                    file_name,
                    "workbuddy ai.exe" | "workbuddy-ai.exe" | "workbuddy-ai"
                )
        }
    }
}

#[cfg(windows)]
fn find_running_desktop_pids_windows(
    kind: DesktopKind,
    self_pid: u32,
    explicit_norm: Option<&str>,
) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    let mut matches = Vec::new();
    // SAFETY: `CreateToolhelp32Snapshot` returns a kernel snapshot handle closed before return;
    // `PROCESSENTRY32W` has `dwSize` initialized to `size_of::<PROCESSENTRY32W>()`.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return matches;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(0);

        let mut has_item = Process32FirstW(snapshot, &raw mut entry) != 0;
        while has_item {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != self_pid {
                let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !proc_handle.is_null() {
                    let mut buf = [0u16; 1024];
                    let mut len = u32::try_from(buf.len()).unwrap_or(1024);
                    let ok =
                        QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &raw mut len);
                    let _ = CloseHandle(proc_handle);
                    if ok != 0 {
                        let full_path =
                            String::from_utf16_lossy(buf.get(..len as usize).unwrap_or(&[]));
                        if is_matching_desktop_exe_path(kind, &full_path, explicit_norm) {
                            matches.push(pid);
                        }
                    }
                }
            }
            has_item = Process32NextW(snapshot, &raw mut entry) != 0;
        }
        let _ = CloseHandle(snapshot);
    }
    matches
}

#[cfg(target_os = "linux")]
fn find_running_desktop_pids_linux(
    kind: DesktopKind,
    self_pid: u32,
    explicit_norm: Option<&str>,
) -> Vec<u32> {
    let mut matches = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return matches;
    };
    for entry in entries.flatten() {
        let Some(pid_str) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == 0 || pid == self_pid {
            continue;
        }
        let proc_dir = entry.path();
        let cmdline = read_bounded_bytes(&proc_dir.join("cmdline"), 8192).unwrap_or_default();
        let cmdline_str = String::from_utf8_lossy(&cmdline);
        // Ignore Electron renderer/GPU/utility sub-processes.
        if cmdline_str.contains("--type=") {
            continue;
        }
        if let Ok(exe_target) = fs::read_link(proc_dir.join("exe")) {
            let exe_str = exe_target.to_string_lossy();
            let cleaned = exe_str.strip_suffix(" (deleted)").unwrap_or(&exe_str);
            if is_matching_desktop_exe_path(kind, cleaned, explicit_norm) {
                matches.push(pid);
                continue;
            }
            if is_linux_electron_or_appimage_main(kind, cleaned, &cmdline_str) {
                matches.push(pid);
                continue;
            }
        }
        if let Some(arg0) = cmdline_str.split('\0').next()
            && !arg0.is_empty()
            && is_matching_desktop_exe_path(kind, arg0, explicit_norm)
        {
            matches.push(pid);
        }
    }
    matches
}

#[cfg(target_os = "linux")]
#[must_use]
pub(super) fn is_linux_electron_or_appimage_main(
    kind: DesktopKind,
    exe_path: &str,
    cmdline: &str,
) -> bool {
    let exe_lower = exe_path.replace('\\', "/").to_ascii_lowercase();
    if exe_lower.contains("/tmp/.mount_") {
        return match kind {
            DesktopKind::CodexApp => exe_lower.contains("/.mount_codex"),
            DesktopKind::ClaudeDesktop => exe_lower.contains("/.mount_claude"),
            DesktopKind::WorkBuddy | DesktopKind::WorkBuddyAi => false,
        };
    }
    let exe_name = exe_lower.rsplit('/').next().unwrap_or("");
    let is_electron_host = exe_name == "electron"
        || exe_name
            .strip_prefix("electron")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
    if !is_electron_host {
        return false;
    }
    let cmd_lower = cmdline.replace('\\', "/").to_ascii_lowercase();
    match kind {
        DesktopKind::CodexApp => {
            cmd_lower.contains("/codex-desktop/") || cmd_lower.contains("/codex-app/")
        }
        DesktopKind::ClaudeDesktop => cmd_lower.contains("/claude-desktop/"),
        DesktopKind::WorkBuddy | DesktopKind::WorkBuddyAi => false,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn find_running_desktop_pids_ps(
    kind: DesktopKind,
    self_pid: u32,
    explicit_norm: Option<&str>,
) -> Vec<u32> {
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-axww", "-o", "pid=,comm="])
        .stdin(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut matches = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some((pid_part, comm_part)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid_part.trim().parse::<u32>() else {
            continue;
        };
        if pid == 0 || pid == self_pid {
            continue;
        }
        let comm = comm_part.trim();
        if is_matching_desktop_exe_path(kind, comm, explicit_norm) {
            matches.push(pid);
        }
    }
    matches
}
