//! How much memory a process has to itself.

const MIB: u64 = 1024 * 1024;

/// The private memory of a process in MiB, without what its program file maps. `None` when the
/// system does not say.
#[must_use]
pub fn private_mib(pid: u32) -> Option<u64> {
    private_bytes(pid).map(|bytes| bytes / MIB)
}

#[cfg(target_os = "linux")]
fn private_bytes(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let mut pages = statm.split_ascii_whitespace().skip(1);
    let resident: u64 = pages.next()?.parse().ok()?;
    let shared: u64 = pages.next()?.parse().ok()?;
    // SAFETY: `sysconf` only reads a constant of the system.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    resident.saturating_sub(shared).checked_mul(page)
}

#[cfg(target_os = "macos")]
fn private_bytes(pid: u32) -> Option<u64> {
    let pid = i32::try_from(pid).ok()?;
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
    // SAFETY: the buffer has the size and alignment of the requested version, and is read only
    // after the call says that it filled it.
    unsafe {
        let filled = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, usage.as_mut_ptr().cast());
        (filled == 0).then(|| usage.assume_init().ri_phys_footprint)
    }
}

#[cfg(windows)]
fn private_bytes(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the handle is checked before use and closed once, and the buffer has the size that
    // the call is told.
    let filled = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let filled = K32GetProcessMemoryInfo(process, &raw mut counters, size);
        CloseHandle(process);
        filled
    };
    (filled != 0).then_some(counters.PagefileUsage as u64)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn private_bytes(_pid: u32) -> Option<u64> {
    None
}
