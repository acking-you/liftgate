//! A single helper for the macOS gateway. Its socket closes even on SIGKILL.
//! Register *before* exec, once the child leads its private group. A CLI
//! never inherits the socket, and no PID comes from arguments or a file.
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const HELPER: &str = "__watch-provider-groups";
static WATCH: OnceLock<Mutex<Option<Watch>>> = OnceLock::new();

/// Call only from the executable that can run the helper. Embedded users
/// and test binaries must never accidentally launch another copy of themselves.
pub fn entry() -> Option<ExitCode> {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == HELPER) {
        return Some(if watch().is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    WATCH.get_or_init(Mutex::default);
    None
}

pub(super) struct Watch {
    helper: Child,
    socket: UnixStream,
}

impl Watch {
    fn start() -> io::Result<Self> {
        let (socket, peer) = UnixStream::pair()?;
        let timeout = Some(Duration::from_secs(3));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let helper = Command::new(std::env::current_exe()?)
            .arg(HELPER)
            .current_dir("/")
            .env_clear()
            .process_group(0)
            .stdin(Stdio::from(OwnedFd::from(peer)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self { helper, socket })
    }
}

/// The caller consumes the command and holds the guard only through spawn,
/// serializing requests and their matching PID acknowledgements.
pub(super) fn register(
    cmd: &mut Command,
) -> io::Result<Option<MutexGuard<'static, Option<Watch>>>> {
    let Some(lock) = WATCH.get() else {
        return Ok(None);
    };
    let mut slot = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(watch) = slot.as_mut()
        && watch.helper.try_wait()?.is_some()
    {
        *slot = None;
    }
    if slot.is_none() {
        *slot = Some(Watch::start()?);
    }
    let fd = slot
        .as_ref()
        .ok_or(io::ErrorKind::NotConnected)?
        .socket
        .as_raw_fd();
    let owner = std::process::id();
    // SAFETY: the guard owns the socket until spawn returns. The fork child
    // uses only async-signal-safe syscalls and stack storage, then exec closes fd.
    unsafe {
        cmd.pre_exec(move || announce(fd, owner));
    }
    Ok(Some(slot))
}

fn announce(fd: RawFd, owner: u32) -> io::Result<()> {
    // SAFETY: both buffers live through their respective calls. Only the
    // child that is about to exec can announce its own group.
    unsafe {
        let pid = libc::getpid();
        if pid <= 1
            || libc::getpgrp() != pid
            || libc::getppid() as u32 != owner
            || libc::send(
                fd,
                (&raw const pid).cast(),
                size_of_val(&pid),
                libc::MSG_NOSIGNAL,
            ) != size_of_val(&pid) as isize
        {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        // A child killed between send and recv may have left a reply. Never
        // start a new CLI on the strength of another child's registration.
        loop {
            let mut ack: libc::pid_t = 0;
            if libc::recv(
                fd,
                (&raw mut ack).cast(),
                size_of_val(&ack),
                libc::MSG_WAITALL,
            ) != size_of_val(&ack) as isize
                || ack == -pid
                || libc::getppid() as u32 != owner
            {
                return Err(io::Error::from_raw_os_error(libc::EPIPE));
            }
            if ack == pid {
                break;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Birth(u64, u64);

/// Never act on a recycled PID or on a process outside its original group.
fn leader(pid: libc::pid_t) -> Option<(Birth, u32)> {
    if pid <= 1 || pid as u32 == std::process::id() {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: PROC_PIDTBSDINFO fills this exact structure. Inspect it only
    // after the kernel has reported a complete write.
    let info = unsafe {
        if libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        ) != size
        {
            return None;
        }
        info.assume_init()
    };
    (info.pbi_pgid == pid as u32).then_some((
        Birth(info.pbi_start_tvsec, info.pbi_start_tvusec),
        info.pbi_ppid,
    ))
}

fn watch() -> io::Result<()> {
    // SAFETY: getppid has no preconditions.
    let owner = unsafe { libc::getppid() } as u32;
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    socket.peer_addr()?;
    let mut groups = HashMap::new();
    let mut message = [0; 4];
    while socket.read_exact(&mut message).is_ok() {
        let pid = i32::from_ne_bytes(message);
        let ack = if let Some((birth, _)) = leader(pid).filter(|(_, p)| *p == owner && owner > 1) {
            // Reparenting can race the final registration. Keep a previously
            // verified group while its leader still has the same birth time.
            groups.retain(|&id, seen| leader(id).is_some_and(|(now, _)| now == *seen));
            groups.insert(pid, birth);
            pid
        } else {
            pid.wrapping_neg()
        };
        if socket.write_all(&ack.to_ne_bytes()).is_err() {
            break;
        }
    }
    for (pid, birth) in groups {
        if leader(pid).is_some_and(|(now, _)| now == birth) {
            // SAFETY: this is still the private group leader registered as
            // our parent's child before exec, with the same kernel birth time.
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    }
    Ok(())
}
