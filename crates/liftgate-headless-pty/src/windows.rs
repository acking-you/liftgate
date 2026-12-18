//! ConPTY: the child runs on a pseudo console no window shows, in a Job Object that stops it
//! and everything it starts.
//!
//! Teardown order matters before Windows 11 24H2, where `ClosePseudoConsole` can wait until its
//! output is drained: stopping the child only terminates the Job Object, and the console is
//! closed once the child has exited, while the output reader still drains it (or after the reader
//! has dropped its end, on overflow).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Arc, Mutex, atomic::AtomicBool};

use tokio::sync::oneshot;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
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

use super::{HeadlessPtyConfig, HeadlessPtyError, HeadlessPtySession};

/// The pseudo console and the Job Object, until the child has exited.
struct Handles {
    console: HPCON,
    job: isize,
}

/// Stops the child's Job Object, and closes the console once the child has exited.
pub(super) struct ChildKiller {
    handles: Mutex<Option<Handles>>,
}

impl ChildKiller {
    pub(super) fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let handles = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let console = handles.as_ref().ok_or(io::ErrorKind::BrokenPipe)?.console;
        let size = COORD {
            X: i16::try_from(cols).map_err(|_| io::ErrorKind::InvalidInput)?,
            Y: i16::try_from(rows).map_err(|_| io::ErrorKind::InvalidInput)?,
        };
        // SAFETY: the lock prevents the live console handle from closing during resize.
        let hr = unsafe { ResizePseudoConsole(console, size) };
        if hr < 0 {
            return Err(io::Error::other(format!(
                "ResizePseudoConsole HRESULT {hr:#x}"
            )));
        }
        Ok(())
    }

    /// Terminates the Job Object: the child and everything it started. Never closes the console,
    /// so it never waits on the output pipe.
    pub(super) fn kill_now(&self) {
        let guard = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(handles) = guard.as_ref() {
            // SAFETY: `job` is an open Job Object handle owned by `ChildKiller` until `close`.
            unsafe {
                let _ = TerminateJobObject(handles.job as HANDLE, 1);
            }
        }
    }

    /// Closes the console (which flushes its last output and ends the reader's pipe) and the
    /// Job Object (which stops anything the child left running). Once, after the child exited.
    fn close(&self) {
        let taken = self
            .handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handles) = taken {
            // SAFETY: both handles are open and owned here; `take` makes this the only close.
            unsafe {
                ClosePseudoConsole(handles.console);
                let _ = TerminateJobObject(handles.job as HANDLE, 1);
                let _ = CloseHandle(handles.job as HANDLE);
            }
        }
    }
}

impl Drop for ChildKiller {
    fn drop(&mut self) {
        self.kill_now();
        self.close();
    }
}

fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// `arg` quoted for `CommandLineToArgvW`.
fn quote_arg(arg: &str) -> String {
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
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The command line: the program and its arguments, through `cmd.exe /d /s /c` for a batch
/// file (an npm shim, `pi.cmd`).
fn command_line(cfg: &HeadlessPtyConfig) -> String {
    let mut line = quote_arg(&cfg.program.display().to_string());
    for arg in &cfg.args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    let batch = cfg
        .program
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if batch {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_owned());
        format!("{} /d /s /c \"{line}\"", quote_arg(&comspec))
    } else {
        line
    }
}

/// The child's environment block: the gateway's (as the OS holds it, Unicode or not), less
/// `env_remove`, plus `env_set`.
fn environment_block(cfg: &HeadlessPtyConfig) -> Vec<u16> {
    let upper = |key: &OsStr| key.to_string_lossy().to_ascii_uppercase();
    let mut vars: BTreeMap<String, (OsString, OsString)> = if cfg.inherit_env {
        std::env::vars_os()
            .map(|(k, v)| (upper(&k), (k, v)))
            .collect()
    } else {
        BTreeMap::new()
    };
    for key in &cfg.env_remove {
        vars.remove(&key.to_ascii_uppercase());
    }
    let fixed = [
        ("TERM", "xterm-256color"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_PAGER", "cat"),
        ("NO_UPDATE_NOTIFIER", "1"),
    ];
    for (k, v) in fixed.into_iter().filter(|_| cfg.inherit_env) {
        vars.insert(k.to_owned(), (k.into(), v.into()));
    }
    for (k, v) in &cfg.env_set {
        vars.insert(k.to_ascii_uppercase(), (k.into(), v.into()));
    }
    let mut block = Vec::new();
    for (k, v) in vars.into_values() {
        let key: Vec<u16> = k.encode_wide().collect();
        let value: Vec<u16> = v.encode_wide().collect();
        if key.is_empty()
            || key.contains(&u16::from(b'='))
            || key.contains(&0)
            || value.contains(&0)
        {
            continue;
        }
        block.extend(key);
        block.push(u16::from(b'='));
        block.extend(value);
        block.push(0);
    }
    block.push(0);
    block
}

/// A Job Object that kills its processes when closed, with `process` in it; 0 on failure.
fn job_for(process: HANDLE) -> isize {
    // SAFETY: creates an unnamed Job Object; `info` is a zeroed, then filled, plain C struct;
    // the handle is closed again on any failure.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
        );
        if set == 0 || AssignProcessToJobObject(job, process) == 0 {
            let _ = CloseHandle(job);
            return 0;
        }
        job as isize
    }
}

pub(super) fn spawn_pty<O>(
    cfg: &HeadlessPtyConfig,
    inbox: O,
    deliver: impl FnMut(super::Cow<'_, str>) -> super::Delivery + Send + 'static,
) -> Result<HeadlessPtySession<O>, HeadlessPtyError> {
    let mut console_in: HANDLE = std::ptr::null_mut();
    let mut input: HANDLE = std::ptr::null_mut();
    let mut output: HANDLE = std::ptr::null_mut();
    let mut console_out: HANDLE = std::ptr::null_mut();
    // SAFETY: four valid out-pointers; the pipes are not inheritable.
    let piped = unsafe {
        CreatePipe(&raw mut console_in, &raw mut input, std::ptr::null(), 0) != 0
            && CreatePipe(&raw mut output, &raw mut console_out, std::ptr::null(), 0) != 0
    };
    if !piped {
        let err = io::Error::last_os_error();
        // SAFETY: closes only the handles a successful `CreatePipe` returned.
        unsafe {
            for h in [console_in, input, output, console_out] {
                if !h.is_null() {
                    let _ = CloseHandle(h);
                }
            }
        }
        return Err(HeadlessPtyError::AllocatePty(err));
    }

    let size = COORD {
        X: i16::try_from(cfg.cols.max(1)).unwrap_or(160),
        Y: i16::try_from(cfg.rows.max(1)).unwrap_or(40),
    };
    let mut console: HPCON = 0;
    // SAFETY: valid pipe handles and out-pointer.
    let created =
        unsafe { CreatePseudoConsole(size, console_in, console_out, 0, &raw mut console) };
    // SAFETY: the console holds its own duplicates of its ends of the pipes.
    unsafe {
        let _ = CloseHandle(console_in);
        let _ = CloseHandle(console_out);
    }
    if created < 0 {
        // SAFETY: our ends of the pipes, still open.
        unsafe {
            let _ = CloseHandle(input);
            let _ = CloseHandle(output);
        }
        return Err(HeadlessPtyError::AllocatePty(io::Error::from_raw_os_error(
            created,
        )));
    }
    // SAFETY: our ends of the pipes, owned by these files from here on.
    let (reader, writer) = unsafe {
        (
            File::from_raw_handle(output.cast()),
            File::from_raw_handle(input.cast()),
        )
    };
    let close_console = || {
        // SAFETY: `console` is open and not yet handed to a `ChildKiller`.
        unsafe { ClosePseudoConsole(console) }
    };

    let mut attr_size: usize = 0;
    // SAFETY: the first call only reports the size the attribute list needs.
    unsafe {
        let _ = InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &raw mut attr_size);
    }
    // `u64` words, so the list is pointer-aligned.
    let mut attr_buf = vec![0u64; attr_size.div_ceil(8).max(8)];
    let attrs: LPPROC_THREAD_ATTRIBUTE_LIST = attr_buf.as_mut_ptr().cast();
    // SAFETY: `attr_buf` holds at least `attr_size` aligned bytes.
    if unsafe { InitializeProcThreadAttributeList(attrs, 1, 0, &raw mut attr_size) } == 0 {
        let err = io::Error::last_os_error();
        close_console();
        return Err(HeadlessPtyError::AllocatePty(err));
    }
    // SAFETY: the pseudo console attribute takes the `HPCON` value itself as `lpValue`.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attrs,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console as *const std::ffi::c_void,
            std::mem::size_of::<HPCON>(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if updated == 0 {
        let err = io::Error::last_os_error();
        // SAFETY: the list was initialized above.
        unsafe { DeleteProcThreadAttributeList(attrs) };
        close_console();
        return Err(HeadlessPtyError::AllocatePty(err));
    }

    let mut command = to_wide_nul(OsStr::new(&command_line(cfg)));
    let cwd = to_wide_nul(cfg.cwd.as_os_str());
    let env = environment_block(cfg);
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = u32::try_from(std::mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0);
    // Null standard handles with `STARTF_USESTDHANDLES`: the child takes the console's, never the
    // gateway's (redirected) ones.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = attrs;
    // SAFETY: a zeroed plain C struct for `CreateProcessW` to fill.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is valid for the call. No `CREATE_NO_WINDOW`: it would detach the
    // child from the pseudo console, which shows no window anyway.
    let spawned = unsafe {
        CreateProcessW(
            std::ptr::null(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            (&raw const startup).cast(),
            &raw mut process,
        )
    };
    // SAFETY: the list is no longer needed once `CreateProcessW` returned.
    unsafe { DeleteProcThreadAttributeList(attrs) };
    if spawned == 0 {
        let source = io::Error::last_os_error();
        close_console();
        return Err(HeadlessPtyError::Spawn {
            program: cfg.program.display().to_string(),
            source,
        });
    }
    // SAFETY: CreateProcessW transferred both handles. The process handle must
    // also be closed if the reader or waiter thread cannot start.
    let process_handle = unsafe { OwnedHandle::from_raw_handle(process.hProcess) };
    // SAFETY: the thread handle is not used.
    unsafe { drop(OwnedHandle::from_raw_handle(process.hThread)) };
    let job = job_for(process_handle.as_raw_handle());
    if job == 0 {
        let err = io::Error::last_os_error();
        // SAFETY: the process handle is open; the child is stopped before the console closes.
        unsafe {
            let _ = TerminateProcess(process_handle.as_raw_handle(), 1);
        }
        close_console();
        return Err(HeadlessPtyError::AllocatePty(err));
    }

    let killer = Arc::new(ChildKiller {
        handles: Mutex::new(Some(Handles { console, job })),
    });
    let (exit_tx, exit_rx) = oneshot::channel::<io::Result<i32>>();
    let overflow_killer = Arc::clone(&killer);
    let exit_killer = Arc::clone(&killer);
    let started = super::spawn_output_reader(reader, deliver, move || overflow_killer.kill_now())
        .and_then(|()| {
            std::thread::Builder::new()
                .name("pty-wait".to_owned())
                .spawn(move || {
                    // SAFETY: this thread owns the handle throughout both calls.
                    let exited = unsafe {
                        let handle = process_handle.as_raw_handle();
                        let mut code: u32 = 1;
                        let ok = WaitForSingleObject(handle, INFINITE) == WAIT_OBJECT_0
                            && GetExitCodeProcess(handle, &raw mut code) != 0;
                        if ok {
                            Ok(i32::try_from(code).unwrap_or(1))
                        } else {
                            Err(io::Error::last_os_error())
                        }
                    };
                    exit_killer.close();
                    let _ = exit_tx.send(exited);
                })
                .map(drop)
        });
    let started = started.and_then(|()| super::spawn_input_writer(writer));
    let input = match started {
        Ok(input) => input,
        Err(source) => {
            killer.kill_now();
            killer.close();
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
