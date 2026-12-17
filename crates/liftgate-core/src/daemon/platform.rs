use super::*;

pub fn build_authenticated_dashboard_url(
    dashboard_base_url: &str,
    gateway_base_url: &str,
    api_key: Option<&str>,
) -> String {
    let clean_dash = dashboard_base_url.trim_end_matches('/');
    // A protected HTTPS dashboard uses only its own short-lived cookie.
    if clean_dash.starts_with("https://") {
        return format!("{clean_dash}/");
    }
    let clean_gw = gateway_base_url.trim_end_matches('/');
    let mut fragment_parts: Vec<String> = Vec::new();
    if !clean_dash.eq_ignore_ascii_case(clean_gw) {
        fragment_parts.push(format!(
            "base_url={}",
            percent_encode_query_component(clean_gw)
        ));
    }
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        fragment_parts.push(format!("api_key={}", percent_encode_query_component(key)));
    }
    if fragment_parts.is_empty() {
        format!("{clean_dash}/")
    } else {
        format!("{clean_dash}/#{}", fragment_parts.join("&"))
    }
}

pub fn open_browser(url: &str) -> Result<(), CliError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        const OPEN_VERB: &[u16] = &[b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];
        let mut wide_url: Vec<u16> = url.encode_utf16().collect();
        wide_url.push(0);
        // SAFETY: `OPEN_VERB` and `wide_url` are valid null-terminated UTF-16 buffers outliving the call.
        let rc = unsafe {
            ShellExecuteW(
                core::ptr::null_mut(),
                OPEN_VERB.as_ptr(),
                wide_url.as_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (rc as isize) <= 32 {
            return Err(CliError::BrowserOpen {
                url: url.to_owned(),
                source: io::Error::last_os_error(),
            });
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| CliError::BrowserOpen {
                url: url.to_owned(),
                source,
            })?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| CliError::BrowserOpen {
                url: url.to_owned(),
                source,
            })?;
        Ok(())
    }
}

pub fn open_path_in_file_manager(path: &Path) -> Result<(), CliError> {
    let target = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent().unwrap_or(path).to_path_buf()
    };
    #[cfg(windows)]
    {
        Command::new("explorer.exe")
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| CliError::BrowserOpen {
                url: target.display().to_string(),
                source,
            })?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| CliError::BrowserOpen {
                url: target.display().to_string(),
                source,
            })?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| CliError::BrowserOpen {
                url: target.display().to_string(),
                source,
            })?;
        Ok(())
    }
}

pub(crate) fn tail_file_lines(path: &Path, max_lines: usize) -> Result<String, CliError> {
    if max_lines == 0 {
        return Ok(String::new());
    }
    let mut file = File::open(path).map_err(|source| CliError::StateIo {
        path: path.to_path_buf(),
        source,
    })?;
    let len = file
        .metadata()
        .map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?
        .len();
    let start = len.saturating_sub(MAX_LOG_TAIL_READ_BYTES);
    file.seek(SeekFrom::Start(start))
        .map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?;
    let mut raw = Vec::new();
    file.take(MAX_LOG_TAIL_READ_BYTES)
        .read_to_end(&mut raw)
        .map_err(|source| CliError::StateIo {
            path: path.to_path_buf(),
            source,
        })?;
    let text = String::from_utf8_lossy(&raw);
    let all_lines: Vec<&str> = text.lines().collect();
    let skip = all_lines.len().saturating_sub(max_lines);
    let slice = all_lines.get(skip..).unwrap_or(&all_lines);
    Ok(slice.join("\n"))
}

pub(crate) fn configure_detached_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        // Avoid combining `DETACHED_PROCESS` with `CREATE_NO_WINDOW`, which conflicts in Win32
        // `CreateProcessW` and prevents stdio pipe handle isolation when `lg start` is piped.
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid()` is an async-signal-safe POSIX syscall with zero heap allocations
        // that detaches the child daemon into a new session and process group without a TTY.
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }
    }
}

/// Temporarily clears `HANDLE_FLAG_INHERIT` on the parent CLI's stdio handles around Windows
/// background daemon spawning (`CreateProcessW` passes `bInheritHandles = TRUE` without a narrow
/// handle list), preventing piped callers (`lg start | Out-Null`, `$out = lg start`, CI runners)
/// from hanging on inherited stdout/stderr pipe ends.
#[cfg(windows)]
pub(crate) struct StdioInheritGuard {
    saved: Vec<(isize, u32)>,
}

#[cfg(windows)]
impl StdioInheritGuard {
    pub(crate) fn suspend_current() -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{
            GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
            SetHandleInformation,
        };

        let raw_handles = [
            std::io::stdin().as_raw_handle() as isize,
            std::io::stdout().as_raw_handle() as isize,
            std::io::stderr().as_raw_handle() as isize,
        ];
        let mut saved = Vec::with_capacity(3);
        for raw in raw_handles {
            if raw == 0 || (raw as HANDLE) == INVALID_HANDLE_VALUE {
                continue;
            }
            let mut flags: u32 = 0;
            // SAFETY: `raw` is a live process stdio handle obtained via `AsRawHandle`;
            // `flags` points to stack storage and we only toggle `HANDLE_FLAG_INHERIT`.
            unsafe {
                if GetHandleInformation(raw as HANDLE, &raw mut flags) != 0
                    && (flags & HANDLE_FLAG_INHERIT) != 0
                    && SetHandleInformation(raw as HANDLE, HANDLE_FLAG_INHERIT, 0) != 0
                {
                    saved.push((raw, flags));
                }
            }
        }
        Self { saved }
    }
}

#[cfg(windows)]
impl Drop for StdioInheritGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};
        for &(raw, flags) in &self.saved {
            // SAFETY: Restores the original `HANDLE_FLAG_INHERIT` bit recorded in `suspend_current`.
            unsafe {
                let _ = SetHandleInformation(
                    raw as HANDLE,
                    HANDLE_FLAG_INHERIT,
                    flags & HANDLE_FLAG_INHERIT,
                );
            }
        }
    }
}

#[must_use]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_TIMEOUT},
            System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                WaitForSingleObject,
            },
        };
        // SAFETY: Read-only Win32 kernel handle probe; handle is closed immediately before return.
        unsafe {
            let handle = OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            );
            if handle.is_null() {
                return false;
            }
            let wait_rc = WaitForSingleObject(handle, 0);
            let _ = CloseHandle(handle);
            wait_rc == WAIT_TIMEOUT
        }
    }

    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        if raw_pid <= 0 {
            return false;
        }
        // SAFETY: `kill(pid, 0)` sends no signal and checks process existence in the kernel.
        let rc = unsafe { libc::kill(raw_pid, 0) };
        rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

pub(super) fn is_liftgate_process(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        };
        // SAFETY: Queries executable path into stack UTF-16 buffer and closes handle immediately.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut buf = [0u16; 1024];
            let mut size = u32::try_from(buf.len()).unwrap_or(1024);
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &raw mut size);
            let _ = CloseHandle(handle);
            if ok == 0 {
                return false;
            }
            let slice = buf.get(..size as usize).unwrap_or(&[]);
            let path_str = String::from_utf16_lossy(slice);
            is_recognized_gateway_exe_path(&path_str)
        }
    }

    #[cfg(unix)]
    {
        #[cfg(target_os = "linux")]
        if let Ok(exe) = fs::read_link(format!("/proc/{pid}/exe")) {
            return is_recognized_gateway_exe_path(&exe.to_string_lossy());
        }
        Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .stdin(Stdio::null())
            .output()
            .ok()
            .is_some_and(|out| {
                is_recognized_gateway_exe_path(&String::from_utf8_lossy(&out.stdout))
            })
    }
}

pub(super) fn is_recognized_gateway_exe_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let normalized = trimmed.replace('\\', "/");
    let file_name = normalized
        .rsplit('/')
        .next()
        .unwrap_or(normalized.as_str())
        .to_ascii_lowercase();
    let stem = file_name.strip_suffix(".exe").unwrap_or(&file_name);
    matches!(stem, "liftgate" | "lg") || stem.starts_with("liftgate-") || stem.starts_with("lg-")
}

pub(super) fn terminate_pid_fallback(pid: u32) -> Result<(), CliError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
        };
        // SAFETY: Opens `pid` with `PROCESS_TERMINATE`, requests termination, and closes handle.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                return Err(CliError::DaemonStopFailed {
                    pid,
                    source: DaemonStopError::Os(io::Error::last_os_error()),
                });
            }
            let ok = TerminateProcess(handle, 1);
            let err = io::Error::last_os_error();
            let _ = CloseHandle(handle);
            if ok == 0 && is_pid_alive(pid) {
                return Err(CliError::DaemonStopFailed {
                    pid,
                    source: DaemonStopError::Os(err),
                });
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    {
        let raw_pid = i32::try_from(pid).map_err(|_| CliError::DaemonStopFailed {
            pid,
            source: DaemonStopError::PidOutOfRange { pid },
        })?;
        // SAFETY: Sends SIGTERM to verified `liftgate` process.
        let rc = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ESRCH) {
                return Err(CliError::DaemonStopFailed {
                    pid,
                    source: DaemonStopError::Os(err),
                });
            }
        }
        Ok(())
    }
}

pub(super) fn force_kill_pid_if_needed(pid: u32) -> Result<(), CliError> {
    #[cfg(windows)]
    {
        terminate_pid_fallback(pid)
    }

    #[cfg(unix)]
    {
        if let Ok(raw_pid) = i32::try_from(pid)
            && raw_pid > 0
        {
            // SAFETY: Escalates to SIGKILL on verified `liftgate` PID after async grace period.
            unsafe {
                let _ = libc::kill(raw_pid, libc::SIGKILL);
            }
        }
        Ok(())
    }
}
