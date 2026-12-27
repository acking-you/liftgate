//! `openpty`: the child leads a session of its own with the terminal's far end as its
//! controlling terminal. An interactive shell can manage several job groups.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use tokio::sync::oneshot;

use super::{HeadlessPtyConfig, HeadlessPtyError, HeadlessPtySession};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
#[path = "jobs.rs"]
mod jobs;

/// Stops the child's process group.
pub(super) struct ChildKiller {
    pgid: libc::pid_t,
    control: OwnedFd,
    finished: AtomicBool,
}

impl ChildKiller {
    pub(super) fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        resize(self.control.as_raw_fd(), cols, rows)
    }

    pub(super) fn kill_now(&self) {
        if self.pgid > 0 && !self.finished.load(Ordering::Acquire) {
            // An interactive shell gives the foreground job its own process group. It
            // still belongs to this private controlling terminal.
            // SAFETY: the master stays open while we read its foreground group.
            let foreground = unsafe { libc::tcgetpgrp(self.control.as_raw_fd()) };
            if foreground > 0 && foreground != self.pgid {
                // SAFETY: the kernel supplied a positive group ID for this terminal.
                unsafe {
                    let _ = libc::killpg(foreground, libc::SIGKILL);
                }
            }
            // SAFETY: `killpg` takes plain integers and has no memory-safety preconditions; the
            // group is the one the child leads (`setsid`).
            unsafe {
                let _ = libc::killpg(self.pgid, libc::SIGKILL);
            }
        }
    }
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open descriptor this process owns; `fcntl` with these commands only
    // reads and sets its flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    // SAFETY: as above.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A new pseudo-terminal: `(master, slave)`, both close-on-exec, so no other child this process
/// starts holds them (which would keep the terminal open after this child exits).
fn open_pty(cfg: &HeadlessPtyConfig) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;
    // SAFETY: `master` and `slave` are valid out-pointers; null name, termios and window size
    // ask for the defaults.
    let rc = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openpty` succeeded, so both are open descriptors that nothing else owns.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    set_cloexec(master.as_raw_fd())?;
    set_cloexec(slave.as_raw_fd())?;
    resize(master.as_raw_fd(), cfg.cols.max(1), cfg.rows.max(1))?;
    Ok((master, slave))
}

fn resize(master: RawFd, cols: u16, rows: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `master` is an open pseudo-terminal and `size` is valid for this ioctl.
    if unsafe { libc::ioctl(master, libc::TIOCSWINSZ, &raw const size) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn spawn_pty<O>(
    cfg: &HeadlessPtyConfig,
    inbox: O,
    deliver: impl FnMut(super::Cow<'_, str>) -> super::Delivery + Send + 'static,
) -> Result<HeadlessPtySession<O>, HeadlessPtyError> {
    let (master, slave) = open_pty(cfg).map_err(HeadlessPtyError::AllocatePty)?;
    let control = master.try_clone().map_err(HeadlessPtyError::AllocatePty)?;
    let master_write = master.try_clone().map_err(HeadlessPtyError::AllocatePty)?;
    let stdin = slave.try_clone().map_err(HeadlessPtyError::AllocatePty)?;
    let stdout = slave.try_clone().map_err(HeadlessPtyError::AllocatePty)?;

    let mut cmd = Command::new(&cfg.program);
    cmd.args(&cfg.args)
        .current_dir(&cfg.cwd)
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(slave))
        .env("TERM", "xterm-256color")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("NO_UPDATE_NOTIFIER", "1");
    if !cfg.inherit_env {
        cmd.env_clear();
    }
    for key in &cfg.env_remove {
        cmd.env_remove(key);
    }
    for (key, value) in &cfg.env_set {
        cmd.env(key, value);
    }
    // SAFETY: between fork and exec the closure only makes async-signal-safe calls (`setsid`,
    // `ioctl`, `prctl`) and allocates nothing.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            // Stdin (the terminal's far end) becomes the controlling terminal.
            let _ = libc::ioctl(0, libc::TIOCSCTTY as _, 0);
            #[cfg(target_os = "linux")]
            {
                let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            }
            Ok(())
        });
    }
    #[cfg(target_os = "macos")]
    let spawned = liftgate_process_group::spawn_std_group(cmd);
    #[cfg(not(target_os = "macos"))]
    let spawned = {
        let result = cmd.spawn();
        // Close our copies of the far end before starting the pumps.
        drop(cmd);
        result
    };
    let mut child = spawned.map_err(|source| HeadlessPtyError::Spawn {
        program: cfg.program.display().to_string(),
        source,
    })?;

    let killer = Arc::new(ChildKiller {
        control,
        pgid: libc::pid_t::try_from(child.id()).unwrap_or(0),
        finished: AtomicBool::new(false),
    });
    let (exit_tx, exit_rx) = oneshot::channel::<io::Result<i32>>();
    let overflow_killer = Arc::clone(&killer);
    let exit_killer = Arc::clone(&killer);
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
    let job_control = cfg.job_control;
    let started = super::spawn_output_reader(File::from(master), deliver, move || {
        overflow_killer.kill_now()
    })
    .and_then(|()| {
        std::thread::Builder::new()
            .name("pty-wait".to_owned())
            .spawn(move || {
                #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
                if job_control && jobs::wait_and_stop_jobs(exit_killer.pgid) {
                    exit_killer.finished.store(true, Ordering::Release);
                }
                let exited = child.wait().map(|status| status.code().unwrap_or(1));
                let _ = exit_tx.send(exited);
            })
            .map(drop)
    });
    if let Err(source) = started {
        // No wait thread was started. A thread limit must not leave a zombie
        // consuming another process slot. This runs on the blocking spawn path.
        killer.kill_now();
        if killer.pgid > 0 {
            loop {
                // SAFETY: the positive PID identifies our unreaped child. No
                // other waiter owns it and we do not need its exit status.
                let rc = unsafe { libc::waitpid(killer.pgid, std::ptr::null_mut(), 0) };
                if rc >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    break;
                }
            }
        }
        return Err(HeadlessPtyError::Spawn {
            program: cfg.program.display().to_string(),
            source,
        });
    }
    let input = match super::spawn_input_writer(File::from(master_write)) {
        Ok(input) => input,
        Err(source) => {
            killer.kill_now();
            return Err(HeadlessPtyError::Spawn {
                program: cfg.program.display().to_string(),
                source,
            });
        }
    };

    Ok(HeadlessPtySession {
        input: Mutex::new(Some(input)),
        output: inbox,
        exit_rx: Some(exit_rx),
        stopped: AtomicBool::new(false),
        killer,
    })
}
