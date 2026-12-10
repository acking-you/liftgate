//! Headless cross-platform pseudo-terminal runner.
//!
//! Spawns interactive CLI login helpers (`agy acp --login`, `codex login`, `grok login`,
//! `pi auth login`) attached to a real OS pseudo-terminal (`openpty` on Unix, ConPTY with
//! `conhost.exe --headless` on Windows) so `isatty` and `setRawMode` succeed while **zero visible
//! terminal windows** ever open on the user's desktop.

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

/// Default maximum cumulative PTY output bytes buffered from a login child (`256 KiB`).
pub const DEFAULT_MAX_PTY_OUTPUT_BYTES: usize = 256 * 1024;

/// Errors produced when spawning or communicating with a headless PTY child.
#[derive(Debug, Error)]
pub enum HeadlessPtyError {
    #[error("failed to allocate OS pseudo-terminal")]
    AllocatePty(#[source] io::Error),

    #[error("failed to spawn `{program}` in headless pseudo-terminal")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },

    #[error("failed to write input to headless pseudo-terminal")]
    WriteInput(#[source] io::Error),

    #[error("headless pseudo-terminal child output exceeded {limit} bytes")]
    OutputTooLarge { limit: usize },
}

/// Configuration for spawning one headless PTY process.
#[derive(Clone, Debug)]
pub struct HeadlessPtyConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    pub max_output_bytes: usize,
}

impl HeadlessPtyConfig {
    #[must_use]
    pub fn new(program: PathBuf, args: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            program,
            args,
            cwd,
            env_set: Vec::new(),
            env_remove: Vec::new(),
            cols: 160,
            rows: 40,
            max_output_bytes: DEFAULT_MAX_PTY_OUTPUT_BYTES,
        }
    }
}

/// Events emitted from a running headless PTY child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyEvent {
    /// Decoded UTF-8 chunk emitted by the child (raw bytes with lossy replacement).
    Output(String),
    /// Child output exceeded the configured byte cap and the process group was terminated.
    OutputOverflow { limit: usize },
}

/// Live handle to a supervised headless PTY child process.
///
/// Dropping [`HeadlessPtySession`] synchronously terminates the entire child process group /
/// Win32 Job Object without blocking or panicking.
pub struct HeadlessPtySession {
    writer: Arc<Mutex<Option<std::fs::File>>>,
    events_rx: mpsc::UnboundedReceiver<PtyEvent>,
    exit_rx: Option<oneshot::Receiver<io::Result<i32>>>,
    killed: Arc<AtomicBool>,
    killer: Arc<imp::ChildKiller>,
}

impl HeadlessPtySession {
    /// Spawns `cfg` inside a fresh invisible OS pseudo-terminal.
    pub fn spawn(cfg: &HeadlessPtyConfig) -> Result<Self, HeadlessPtyError> {
        imp::spawn_pty(cfg)
    }

    /// Receives the next output event from the child PTY, or `None` once stdout/stderr closes.
    pub async fn next_event(&mut self) -> Option<PtyEvent> {
        self.events_rx.recv().await
    }

    /// Writes raw bytes to the PTY master (for example keystrokes `"\x1b[B\r"` or `"answer\r"`).
    pub fn write_bytes(&self, bytes: &[u8]) -> Result<(), HeadlessPtyError> {
        let mut guard = match self.writer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let Some(file) = guard.as_mut() else {
            return Err(HeadlessPtyError::WriteInput(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "PTY master closed",
            )));
        };
        file.write_all(bytes)
            .and_then(|()| file.flush())
            .map_err(HeadlessPtyError::WriteInput)
    }

    /// Writes a line terminated by `\r` (standard terminal Enter keystroke in raw & cooked PTY modes).
    pub fn send_line(&self, line: &str) -> Result<(), HeadlessPtyError> {
        let mut buf = String::with_capacity(line.len() + 1);
        buf.push_str(line);
        buf.push('\r');
        self.write_bytes(buf.as_bytes())
    }

    /// Synchronously terminates the child process tree.
    pub fn terminate(&self) {
        if !self.killed.swap(true, Ordering::SeqCst) {
            self.killer.kill_now();
            if let Ok(mut guard) = self.writer.lock() {
                *guard = None;
            }
        }
    }

    /// Waits for the child process to exit and returns its exit code.
    pub async fn wait(&mut self) -> io::Result<i32> {
        let Some(rx) = self.exit_rx.take() else {
            return Ok(1);
        };
        match rx.await {
            Ok(res) => res,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "PTY wait task dropped",
            )),
        }
    }
}

impl Drop for HeadlessPtySession {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Strips ANSI CSI/OSC escape sequences and terminal cursor-rewrite controls into clean UTF-8 text.
#[must_use]
pub fn strip_ansi_and_controls(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        let Some(&b) = bytes.get(i) else {
            break;
        };
        if b == 0x1b {
            i += 1;
            let Some(&next) = bytes.get(i) else {
                break;
            };
            match next {
                b'[' => {
                    // CSI sequence: parameters 0x30..=0x3F, intermediates 0x20..=0x2F, final 0x40..=0x7E.
                    i += 1;
                    while let Some(&c) = bytes.get(i) {
                        i += 1;
                        if (0x40..=0x7e).contains(&c) {
                            // Cursor-up / previous-line redraws start a fresh logical block.
                            if matches!(c, b'A' | b'F') && !out.ends_with('\n') {
                                out.push('\n');
                            }
                            break;
                        }
                    }
                }
                b']' => {
                    // OSC sequence: terminated by BEL (0x07) or ST (ESC \).
                    i += 1;
                    while let Some(&c) = bytes.get(i) {
                        if c == 0x07 {
                            i += 1;
                            break;
                        }
                        if c == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                out.push('\n');
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if b < 0x20 && b != b'\n' && b != b'\t' {
            i += 1;
            continue;
        }
        let Some(rest) = raw.get(i..) else {
            break;
        };
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use tokio::sync::{mpsc, oneshot};

    use super::{HeadlessPtyConfig, HeadlessPtyError, HeadlessPtySession, PtyEvent};

    pub(super) struct ChildKiller {
        pgid: i32,
    }

    impl ChildKiller {
        pub(super) fn kill_now(&self) {
            if self.pgid > 0 {
                // SAFETY: `pgid` is the session/process-group leader PID created via `setsid()` in
                // the spawned child; sending SIGKILL to the group is async-signal-safe and non-blocking.
                unsafe {
                    let _ = libc::killpg(self.pgid, libc::SIGKILL);
                }
            }
        }
    }

    fn set_cloexec(fd: RawFd) -> io::Result<()> {
        // SAFETY: `fd` is a valid open file descriptor returned by `openpty` / `dup`.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn dup_fd(fd: RawFd) -> io::Result<RawFd> {
        // SAFETY: `fd` is a valid open file descriptor.
        let duped = unsafe { libc::dup(fd) };
        if duped < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(duped)
        }
    }

    pub(super) fn spawn_pty(
        cfg: &HeadlessPtyConfig,
    ) -> Result<HeadlessPtySession, HeadlessPtyError> {
        let mut master: RawFd = -1;
        let mut slave: RawFd = -1;
        let ws = libc::winsize {
            ws_row: cfg.rows.max(24),
            ws_col: cfg.cols.max(80),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `master` and `slave` point to valid stack locations; null name, termios, and
        // winsize select default kernel PTY configuration, followed by portable `TIOCSWINSZ`.
        let rc = unsafe {
            libc::openpty(
                &raw mut master,
                &raw mut slave,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(HeadlessPtyError::AllocatePty(io::Error::last_os_error()));
        }
        // SAFETY: `master` is a valid PTY master fd and `ws` is a valid stack `libc::winsize`.
        unsafe {
            let _ = libc::ioctl(master, libc::TIOCSWINSZ, &raw const ws);
        }

        // SAFETY: `master` is a fresh owned file descriptor from `openpty`.
        let master_read = unsafe { File::from_raw_fd(master) };
        if let Err(err) = set_cloexec(master) {
            // SAFETY: `slave` is still open and unowned here.
            unsafe {
                let _ = libc::close(slave);
            }
            return Err(HeadlessPtyError::AllocatePty(err));
        }

        let master_write_fd = match dup_fd(master).and_then(|fd| {
            set_cloexec(fd)?;
            Ok(fd)
        }) {
            Ok(fd) => fd,
            Err(err) => {
                // SAFETY: `slave` is still open and unowned here.
                unsafe {
                    let _ = libc::close(slave);
                }
                return Err(HeadlessPtyError::AllocatePty(err));
            }
        };
        // SAFETY: `master_write_fd` is a fresh owned duplicate of `master`.
        let master_write = unsafe { File::from_raw_fd(master_write_fd) };

        let slave_out = match dup_fd(slave) {
            Ok(fd) => fd,
            Err(err) => {
                // SAFETY: `slave` is still open.
                unsafe {
                    let _ = libc::close(slave);
                }
                return Err(HeadlessPtyError::AllocatePty(err));
            }
        };
        let slave_err = match dup_fd(slave) {
            Ok(fd) => fd,
            Err(err) => {
                // SAFETY: `slave` and `slave_out` are still open.
                unsafe {
                    let _ = libc::close(slave_out);
                    let _ = libc::close(slave);
                }
                return Err(HeadlessPtyError::AllocatePty(err));
            }
        };

        // SAFETY: `slave`, `slave_out`, `slave_err` are three distinct owned fds transferred to `Stdio`.
        let (stdin_io, stdout_io, stderr_io) = unsafe {
            (
                Stdio::from_raw_fd(slave),
                Stdio::from_raw_fd(slave_out),
                Stdio::from_raw_fd(slave_err),
            )
        };

        let mut cmd = Command::new(&cfg.program);
        cmd.args(&cfg.args)
            .current_dir(&cfg.cwd)
            .stdin(stdin_io)
            .stdout(stdout_io)
            .stderr(stderr_io)
            .env("TERM", "xterm-256color")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("NO_UPDATE_NOTIFIER", "1");
        for key in &cfg.env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in &cfg.env_set {
            cmd.env(k, v);
        }

        // SAFETY: `setsid` and `ioctl(0, TIOCSCTTY, 0)` are async-signal-safe POSIX syscalls with
        // zero allocations; fd 0 is the PTY slave attached by `Command::stdin`.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                {
                    let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                }
                let _ = libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|source| HeadlessPtyError::Spawn {
            program: cfg.program.display().to_string(),
            source,
        })?;
        drop(cmd);

        let pgid = i32::try_from(child.id()).unwrap_or(0);
        let killed = Arc::new(AtomicBool::new(false));
        let killer = Arc::new(ChildKiller { pgid });
        let writer = Arc::new(Mutex::new(Some(master_write)));
        // Byte-bounded in the reader thread (`total <= max_bytes`), so `send` never blocks PTY drain.
        let (events_tx, events_rx) = mpsc::unbounded_channel::<PtyEvent>();
        let (exit_tx, exit_rx) = oneshot::channel::<io::Result<i32>>();

        let max_bytes = cfg.max_output_bytes.max(4096);
        let overflow_killed = Arc::clone(&killed);
        let overflow_killer = Arc::clone(&killer);
        std::thread::spawn(move || {
            let mut reader = master_read;
            let mut buf = [0u8; 4096];
            let mut total = 0usize;
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        total = total.saturating_add(n);
                        if total > max_bytes {
                            if !overflow_killed.swap(true, Ordering::SeqCst) {
                                overflow_killer.kill_now();
                            }
                            let _ = events_tx.send(PtyEvent::OutputOverflow { limit: max_bytes });
                            break;
                        }
                        if let Some(slice) = buf.get(..n) {
                            let text = String::from_utf8_lossy(slice).into_owned();
                            if events_tx.send(PtyEvent::Output(text)).is_err() {
                                break;
                            }
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });

        std::thread::spawn(move || {
            let res = child.wait().map(|status| status.code().unwrap_or(1));
            let _ = exit_tx.send(res);
        });

        Ok(HeadlessPtySession {
            writer,
            events_rx,
            exit_rx: Some(exit_rx),
            killed,
            killer,
        })
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use tokio::sync::{mpsc, oneshot};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::{
            Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON},
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject,
            },
            Pipes::CreatePipe,
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
                InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    };

    use super::{HeadlessPtyConfig, HeadlessPtyError, HeadlessPtySession, PtyEvent};

    pub(super) struct ChildKiller {
        state: Mutex<Option<WinHandles>>,
    }

    struct WinHandles {
        hpc: HPCON,
        job: isize,
    }

    impl ChildKiller {
        pub(super) fn kill_now(&self) {
            self.teardown(true);
        }

        pub(super) fn close_on_exit(&self) {
            self.teardown(false);
        }

        fn teardown(&self, terminate_first: bool) {
            let handles = match self.state.lock() {
                Ok(mut g) => g.take(),
                Err(p) => p.into_inner().take(),
            };
            if let Some(h) = handles {
                // SAFETY: `job` and `hpc` are owned exclusively by `ChildKiller` and closed once;
                // `pi.hProcess` is owned exclusively by the wait thread so no handle can ever be double-closed.
                unsafe {
                    if terminate_first {
                        if h.job != 0 {
                            let _ = TerminateJobObject(h.job as HANDLE, 1);
                            let _ = CloseHandle(h.job as HANDLE);
                        }
                        if h.hpc != 0 {
                            ClosePseudoConsole(h.hpc);
                        }
                    } else {
                        if h.hpc != 0 {
                            ClosePseudoConsole(h.hpc);
                        }
                        if h.job != 0 {
                            let _ = TerminateJobObject(h.job as HANDLE, 1);
                            let _ = CloseHandle(h.job as HANDLE);
                        }
                    }
                }
            }
        }
    }

    impl Drop for ChildKiller {
        fn drop(&mut self) {
            self.kill_now();
        }
    }

    fn to_wide_nul(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn quote_windows_arg(arg: &str) -> String {
        if !arg.is_empty()
            && !arg
                .chars()
                .any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"'))
        {
            return arg.to_owned();
        }
        let mut out = String::with_capacity(arg.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
        out
    }

    fn build_env_block(cfg: &HeadlessPtyConfig) -> Vec<u16> {
        let mut map: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (k, v) in std::env::vars() {
            map.insert(k.to_ascii_uppercase(), (k, v));
        }
        for rm in &cfg.env_remove {
            map.remove(&rm.to_ascii_uppercase());
        }
        for (k, v) in [
            ("TERM", "xterm-256color"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_PAGER", "cat"),
            ("NO_UPDATE_NOTIFIER", "1"),
        ] {
            map.insert(k.to_ascii_uppercase(), (k.to_owned(), v.to_owned()));
        }
        for (k, v) in &cfg.env_set {
            map.insert(k.to_ascii_uppercase(), (k.clone(), v.clone()));
        }
        let mut block = Vec::new();
        for (_, (k, v)) in map {
            if k.contains('=') || k.contains('\0') || v.contains('\0') {
                continue;
            }
            let entry = format!("{k}={v}");
            block.extend(OsStr::new(&entry).encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn attach_kill_job(proc_handle: HANDLE) -> isize {
        // SAFETY: Creates an unnamed Win32 Job Object with `KILL_ON_JOB_CLOSE`.
        unsafe {
            let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_info = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                u32::try_from(core::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                    .unwrap_or(0),
            );
            if ok_info == 0 || AssignProcessToJobObject(job, proc_handle) == 0 {
                let _ = CloseHandle(job);
                return 0;
            }
            job as isize
        }
    }

    pub(super) fn spawn_pty(
        cfg: &HeadlessPtyConfig,
    ) -> Result<HeadlessPtySession, HeadlessPtyError> {
        let mut pty_in_read: HANDLE = core::ptr::null_mut();
        let mut host_write: HANDLE = core::ptr::null_mut();
        let mut host_read: HANDLE = core::ptr::null_mut();
        let mut pty_out_write: HANDLE = core::ptr::null_mut();

        // SAFETY: Anonymous uninherited pipes for ConPTY input/output.
        let pipes_ok = unsafe {
            CreatePipe(
                &raw mut pty_in_read,
                &raw mut host_write,
                core::ptr::null(),
                0,
            ) != 0
                && CreatePipe(
                    &raw mut host_read,
                    &raw mut pty_out_write,
                    core::ptr::null(),
                    0,
                ) != 0
        };
        if !pipes_ok {
            // SAFETY: Close any pipe handle that succeeded before returning.
            unsafe {
                for h in [pty_in_read, host_write, host_read, pty_out_write] {
                    if !h.is_null() {
                        let _ = CloseHandle(h);
                    }
                }
            }
            return Err(HeadlessPtyError::AllocatePty(io::Error::last_os_error()));
        }

        let size = COORD {
            X: i16::try_from(cfg.cols.max(80)).unwrap_or(160),
            Y: i16::try_from(cfg.rows.max(24)).unwrap_or(40),
        };
        let mut hpc: HPCON = 0;
        // SAFETY: `pty_in_read` and `pty_out_write` are valid pipe handles.
        let hr = unsafe { CreatePseudoConsole(size, pty_in_read, pty_out_write, 0, &raw mut hpc) };
        // SAFETY: ConPTY duplicates the device-side pipe handles internally; close our copies now.
        unsafe {
            let _ = CloseHandle(pty_in_read);
            let _ = CloseHandle(pty_out_write);
        }
        if hr < 0 {
            // SAFETY: `host_read` and `host_write` are valid open handles.
            unsafe {
                let _ = CloseHandle(host_read);
                let _ = CloseHandle(host_write);
            }
            return Err(HeadlessPtyError::AllocatePty(io::Error::from_raw_os_error(
                hr,
            )));
        }

        // SAFETY: `host_read` and `host_write` are owned by `File` from this point on.
        let reader_file = unsafe { File::from_raw_handle(host_read.cast()) };
        let writer_file = unsafe { File::from_raw_handle(host_write.cast()) };

        let mut attr_size: usize = 0;
        // SAFETY: First call queries required attribute-list byte length.
        unsafe {
            let _ =
                InitializeProcThreadAttributeList(core::ptr::null_mut(), 1, 0, &raw mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size.max(64)];
        let attr_list: LPPROC_THREAD_ATTRIBUTE_LIST = attr_buf.as_mut_ptr().cast();
        // SAFETY: `attr_buf` has `attr_size` bytes as requested by `InitializeProcThreadAttributeList`.
        let init_ok =
            unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &raw mut attr_size) };
        if init_ok == 0 {
            // SAFETY: `hpc` is open.
            unsafe {
                ClosePseudoConsole(hpc);
            }
            return Err(HeadlessPtyError::AllocatePty(io::Error::last_os_error()));
        }

        // SAFETY: Per Win32 ConPTY specification, `lpValue` for `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`
        // receives the `HPCON` value cast directly to `PVOID`, NOT a pointer to `HPCON`.
        let update_ok = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const core::ffi::c_void,
                core::mem::size_of::<HPCON>(),
                core::ptr::null_mut(),
                core::ptr::null(),
            )
        };
        if update_ok == 0 {
            // SAFETY: `attr_list` was initialized and `hpc` is open.
            unsafe {
                DeleteProcThreadAttributeList(attr_list);
                ClosePseudoConsole(hpc);
            }
            return Err(HeadlessPtyError::AllocatePty(io::Error::last_os_error()));
        }

        let is_batch = cfg
            .program
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        let cmd_str = if is_batch {
            let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_owned());
            let mut inner = quote_windows_arg(&cfg.program.display().to_string());
            for arg in &cfg.args {
                inner.push(' ');
                inner.push_str(&quote_windows_arg(arg));
            }
            format!("{} /d /s /c \"{inner}\"", quote_windows_arg(&comspec))
        } else {
            let mut direct = quote_windows_arg(&cfg.program.display().to_string());
            for arg in &cfg.args {
                direct.push(' ');
                direct.push_str(&quote_windows_arg(arg));
            }
            direct
        };
        let mut cmd_wide = to_wide_nul(OsStr::new(&cmd_str));
        let cwd_wide = to_wide_nul(cfg.cwd.as_os_str());
        let env_block = build_env_block(cfg);

        let mut si: STARTUPINFOEXW = STARTUPINFOEXW::default();
        si.StartupInfo.cb = u32::try_from(core::mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0);
        // When the parent process (background daemon or test harness) has redirected stdio handles,
        // `STARTF_USESTDHANDLES` with null handles prevents `CreateProcessW` from copying the
        // parent's redirected stdin/stdout/stderr and binds all three handles to `HPCON`.
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = core::ptr::null_mut();
        si.StartupInfo.hStdOutput = core::ptr::null_mut();
        si.StartupInfo.hStdError = core::ptr::null_mut();
        si.lpAttributeList = attr_list;
        let mut pi: PROCESS_INFORMATION = unsafe { core::mem::zeroed() };

        // SAFETY: Spawns child attached to `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` (`conhost.exe --headless`).
        // Do NOT combine `CREATE_NO_WINDOW` with `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` on Windows:
        // Win32 detaches the child from the pseudoconsole if `CREATE_NO_WINDOW` is set, whereas
        // `CreatePseudoConsole` is already windowless (`conhost.exe --headless`).
        let spawned = unsafe {
            CreateProcessW(
                core::ptr::null(),
                cmd_wide.as_mut_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr().cast(),
                cwd_wide.as_ptr(),
                (&raw const si).cast(),
                &raw mut pi,
            )
        };
        // SAFETY: `attr_list` is no longer needed once `CreateProcessW` returns.
        unsafe {
            DeleteProcThreadAttributeList(attr_list);
        }
        if spawned == 0 {
            let err = io::Error::last_os_error();
            // SAFETY: `hpc` is open.
            unsafe {
                ClosePseudoConsole(hpc);
            }
            return Err(HeadlessPtyError::Spawn {
                program: cfg.program.display().to_string(),
                source: err,
            });
        }
        // SAFETY: Thread handle is unused; process handle stays open for wait/termination.
        unsafe {
            let _ = CloseHandle(pi.hThread);
        }

        let job = attach_kill_job(pi.hProcess);
        if job == 0 {
            let err = io::Error::last_os_error();
            // SAFETY: Terminate and close the unattached child process + ConPTY before returning error.
            unsafe {
                let _ = TerminateProcess(pi.hProcess, 1);
                let _ = CloseHandle(pi.hProcess);
                ClosePseudoConsole(hpc);
            }
            return Err(HeadlessPtyError::AllocatePty(err));
        }
        let proc_raw = pi.hProcess as isize;
        let killer = Arc::new(ChildKiller {
            state: Mutex::new(Some(WinHandles { hpc, job })),
        });

        let killed = Arc::new(AtomicBool::new(false));
        let writer = Arc::new(Mutex::new(Some(writer_file)));
        // Byte-bounded in the reader thread (`total <= max_bytes`), so `send` never blocks ConPTY drain
        // while `ClosePseudoConsole` flushes remaining buffered VT output.
        let (events_tx, events_rx) = mpsc::unbounded_channel::<PtyEvent>();
        let (exit_tx, exit_rx) = oneshot::channel::<io::Result<i32>>();
        let max_bytes = cfg.max_output_bytes.max(4096);
        let overflow_killed = Arc::clone(&killed);
        let overflow_killer = Arc::clone(&killer);

        std::thread::spawn(move || {
            let mut reader = reader_file;
            let mut buf = [0u8; 4096];
            let mut total = 0usize;
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        total = total.saturating_add(n);
                        if total > max_bytes {
                            if !overflow_killed.swap(true, Ordering::SeqCst) {
                                overflow_killer.kill_now();
                            }
                            let _ = events_tx.send(PtyEvent::OutputOverflow { limit: max_bytes });
                            break;
                        }
                        if let Some(slice) = buf.get(..n) {
                            let text = String::from_utf8_lossy(slice).into_owned();
                            if events_tx.send(PtyEvent::Output(text)).is_err() {
                                break;
                            }
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });

        let wait_killer = Arc::clone(&killer);
        std::thread::spawn(move || {
            // SAFETY: `proc_raw` is a valid Win32 process handle owned until this wait finishes.
            let res = unsafe {
                let h = proc_raw as HANDLE;
                let waited = WaitForSingleObject(h, INFINITE);
                let mut code: u32 = 1;
                let ok = waited == WAIT_OBJECT_0 && GetExitCodeProcess(h, &raw mut code) != 0;
                let _ = CloseHandle(h);
                if ok {
                    Ok(i32::try_from(code).unwrap_or(1))
                } else {
                    Err(io::Error::last_os_error())
                }
            };
            // Close `HPCON` first so `conhost.exe --headless` flushes any buffered VT bytes and
            // delivers EOF to `reader_file`, then reap any stray grandchildren in the Job Object.
            wait_killer.close_on_exit();
            let _ = exit_tx.send(res);
        });

        Ok(HeadlessPtySession {
            writer,
            events_rx,
            exit_rx: Some(exit_rx),
            killed,
            killer,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_csi_osc_and_conpty_cursor_rewrites_cleanly() {
        let raw = "\x1b[?25l\x1b[1G\x1b[J\x1b[38;5;8mChoose a sign-in method\x1b[39m\r\n▶ \x1b[1mSign in with Cursor\x1b[0m\r\n  Sign in with Grok\r\n\x1b]0;Window Title\x07\x1b[1G\x1b[0JPaste code: \x1b[40G";
        let plain = strip_ansi_and_controls(raw);
        assert!(plain.contains("Choose a sign-in method\n"));
        assert!(plain.contains("▶ Sign in with Cursor\n"));
        assert!(plain.contains("  Sign in with Grok\n"));
        assert!(plain.contains("Paste code: "));
        assert!(!plain.contains('\x1b'));
        assert!(!plain.contains("Window Title"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn headless_pty_satisfies_isatty_round_trips_input_and_reaps_cleanly() {
        let cfg = HeadlessPtyConfig::new(
            PathBuf::from("/bin/sh"),
            vec![
                "-c".to_owned(),
                "[ -t 0 ] && [ -t 1 ] && printf 'READY_PROMPT: ' && IFS= read -r ans && printf 'GOT:%s\\n' \"$ans\"".to_owned(),
            ],
            std::env::temp_dir(),
        );
        let mut pty = HeadlessPtySession::spawn(&cfg).unwrap();
        let mut collected = String::new();
        while let Some(PtyEvent::Output(chunk)) = pty.next_event().await {
            collected.push_str(&strip_ansi_and_controls(&chunk));
            if collected.contains("READY_PROMPT:") {
                break;
            }
        }
        assert!(collected.contains("READY_PROMPT:"), "{collected}");
        pty.send_line("oauth_code_123").unwrap();
        while let Some(PtyEvent::Output(chunk)) = pty.next_event().await {
            collected.push_str(&strip_ansi_and_controls(&chunk));
            if collected.contains("GOT:oauth_code_123") {
                break;
            }
        }
        assert!(collected.contains("GOT:oauth_code_123"), "{collected}");
        assert_eq!(pty.wait().await.unwrap(), 0);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn headless_conpty_round_trips_input_and_reaps_cleanly() {
        use std::time::Duration;

        let script_path =
            std::env::temp_dir().join(format!("lg-conpty-test-{}.cmd", std::process::id()));
        std::fs::write(
            &script_path,
            "@echo off\r\nsetlocal EnableDelayedExpansion\r\necho READY_PROMPT:\r\nset /p ans=\r\necho GOT:!ans!\r\nexit /b 0\r\n",
        )
        .unwrap();

        let cfg = HeadlessPtyConfig::new(script_path.clone(), Vec::new(), std::env::temp_dir());
        let mut pty = HeadlessPtySession::spawn(&cfg).unwrap();
        let mut collected = String::new();

        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(PtyEvent::Output(chunk)) = pty.next_event().await {
                collected.push_str(&strip_ansi_and_controls(&chunk));
                if collected.contains("READY_PROMPT:") {
                    break;
                }
            }
            assert!(collected.contains("READY_PROMPT:"), "{collected}");
            pty.send_line("oauth_code_123").unwrap();
            // Drain all events until natural ConPTY EOF (`None`) to verify `ClosePseudoConsole` flushes and closes.
            while let Some(PtyEvent::Output(chunk)) = pty.next_event().await {
                collected.push_str(&strip_ansi_and_controls(&chunk));
            }
            assert!(
                collected.contains("GOT:oauth_code_123"),
                "collected={collected:?}"
            );
            assert_eq!(pty.wait().await.unwrap(), 0);
        })
        .await
        .expect("Windows ConPTY round-trip timed out");

        let _ = std::fs::remove_file(script_path);
    }
}
