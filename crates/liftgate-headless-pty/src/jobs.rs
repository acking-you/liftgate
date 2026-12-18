//! Interactive Bash puts each pipeline in a separate process group. A hangup
//! of the foreground group alone leaves ordinary background jobs alive.
use std::io;

use libc::pid_t;

/// Run only on the PTY waiter thread. Leave the leader waitable until cleanup
/// finishes, so its numeric session ID cannot be reused by another session.
pub(super) fn wait_and_stop_jobs(session: pid_t) -> bool {
    if session <= 1 {
        return false;
    }
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
    loop {
        // SAFETY: the ID is our own child, with storage for one siginfo_t.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                session as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 {
            break;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return false;
        }
    }
    visit(session, |pid| {
        if pid <= 1 || pid == session {
            return;
        }
        // SAFETY: query only positive PIDs. Signal only a job group verified
        // in this private session. A descendant that called setsid is outside it.
        unsafe {
            if libc::getsid(pid) == session {
                let group = libc::getpgid(pid);
                if group > 1 && libc::getsid(pid) == session {
                    let _ = libc::killpg(group, libc::SIGKILL);
                }
            }
        }
    });
    true
}

#[cfg(target_os = "linux")]
fn visit(_: pid_t, mut f: impl FnMut(pid_t)) {
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse().ok()) {
                f(pid);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn visit(_: pid_t, mut f: impl FnMut(pid_t)) {
    // Cap this one-off PID snapshot at 128 KiB on the waiter thread.
    let mut pids = vec![0; 32768];
    // SAFETY: the buffer is writable and sized in bytes for proc_listallpids.
    let count = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(pids.as_slice()) as libc::c_int,
        )
    };
    for pid in pids.into_iter().take(count.max(0) as usize) {
        f(pid);
    }
}

#[cfg(target_os = "freebsd")]
fn visit(session: pid_t, mut f: impl FnMut(pid_t)) {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_SESSION,
        session,
    ];
    let mut size = 0;
    // SAFETY: a null output requests the size of this session's process list.
    let rc = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            4,
            std::ptr::null_mut(),
            &raw mut size,
            std::ptr::null(),
            0,
        )
    };
    let stride = std::mem::size_of::<libc::kinfo_proc>();
    if rc != 0 || size == 0 || size > 4 * 1024 * 1024 {
        return;
    }
    let mut procs = Box::<[libc::kinfo_proc]>::new_uninit_slice(size.div_ceil(stride));
    // SAFETY: the allocated slice holds at least size bytes. Read only complete
    // records returned by a successful sysctl, after checking the kernel ABI.
    unsafe {
        let rc = libc::sysctl(
            mib.as_ptr(),
            4,
            procs.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null(),
            0,
        );
        if rc == 0 {
            for entry in procs.iter().take(size / stride) {
                let record = entry.as_ptr();
                if (*record).ki_structsize != stride as libc::c_int {
                    break;
                }
                f((*record).ki_pid);
            }
        }
    }
}
