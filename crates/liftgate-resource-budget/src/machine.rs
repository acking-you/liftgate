use serde::{Deserialize, Serialize};

/// Hardware visible to the running process, including all cgroup v2 ancestors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub physical_mib: Option<u64>,
    pub cgroup_mib: Option<u64>,
    pub cpus: usize,
}

impl Machine {
    pub fn detect() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            physical_mib: crate::linux::total_mib(),
            #[cfg(any(target_os = "macos", windows))]
            physical_mib: physical_mib(),
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            physical_mib: None,
            #[cfg(target_os = "linux")]
            cgroup_mib: crate::linux::limit_mib(),
            #[cfg(not(target_os = "linux"))]
            cgroup_mib: None,
            cpus: std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
        }
    }

    pub fn memory_mib(self) -> Option<u64> {
        self.physical_mib.into_iter().chain(self.cgroup_mib).min()
    }
}

#[cfg(target_os = "macos")]
fn physical_mib() -> Option<u64> {
    let mut bytes = 0u64;
    let mut len = size_of_val(&bytes);
    // SAFETY: hw.memsize is a read-only uint64_t. Both output pointers are
    // valid for this call and newp is null, so no sysctl setting is changed.
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0 && len == size_of_val(&bytes) && bytes > 0).then_some(bytes / 1_048_576)
}

#[cfg(windows)]
fn physical_mib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: u32::try_from(size_of::<MEMORYSTATUSEX>()).ok()?,
        ..Default::default()
    };
    // SAFETY: a writable, correctly sized MEMORYSTATUSEX is live throughout the call.
    let ok = unsafe { GlobalMemoryStatusEx(&raw mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some(status.ullTotalPhys / 1_048_576)
}
