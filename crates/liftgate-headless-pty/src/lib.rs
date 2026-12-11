//! A CLI run on a pseudo-terminal of its own that no window shows: `openpty` on Unix, a ConPTY
//! on Windows. The dashboard's sign-ins run the CLIs' own logins (`agy acp --login`,
//! `codex login`, `grok login`, `pi auth login`) this way, so their prompts see a terminal while
//! the person answers them on the page.

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

/// How much a child may print before it is stopped (`256 KiB`).
pub const DEFAULT_MAX_PTY_OUTPUT_BYTES: usize = 256 * 1024;

/// Why a child could not be started or spoken to.
#[derive(Debug, Error)]
pub enum HeadlessPtyError {
    #[error("failed to allocate a pseudo-terminal")]
    AllocatePty(#[source] io::Error),

    #[error("failed to start `{program}` on a pseudo-terminal")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },

    #[error("failed to write to the pseudo-terminal")]
    WriteInput(#[source] io::Error),
}

/// One child to run.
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

/// What the child's terminal shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyEvent {
    /// Output, decoded as UTF-8 (a character split across reads waits for its rest).
    Output(String),
    /// The output passed the configured cap, so the child was stopped.
    OutputOverflow { limit: usize },
}

/// A running child. Dropping it stops the child and everything it started (its process group,
/// or its Job Object), without blocking.
pub struct HeadlessPtySession {
    writer: Mutex<Option<std::fs::File>>,
    events_rx: mpsc::UnboundedReceiver<PtyEvent>,
    exit_rx: Option<oneshot::Receiver<io::Result<i32>>>,
    stopped: AtomicBool,
    killer: Arc<imp::ChildKiller>,
}

impl HeadlessPtySession {
    /// Starts `cfg` on a pseudo-terminal of its own.
    pub fn spawn(cfg: &HeadlessPtyConfig) -> Result<Self, HeadlessPtyError> {
        imp::spawn_pty(cfg)
    }

    /// The next output, or `None` once the terminal is closed. Cancel-safe.
    pub async fn next_event(&mut self) -> Option<PtyEvent> {
        self.events_rx.recv().await
    }

    /// Types `bytes` (for example `"\x1b[B\r"`, Down then Enter).
    pub fn write_bytes(&self, bytes: &[u8]) -> Result<(), HeadlessPtyError> {
        use std::io::Write as _;
        let mut guard = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(file) = guard.as_mut() else {
            return Err(HeadlessPtyError::WriteInput(
                io::ErrorKind::BrokenPipe.into(),
            ));
        };
        file.write_all(bytes)
            .and_then(|()| file.flush())
            .map_err(HeadlessPtyError::WriteInput)
    }

    /// Types `line` and Enter (`\r`, as a terminal sends it).
    pub fn send_line(&self, line: &str) -> Result<(), HeadlessPtyError> {
        let mut typed = String::with_capacity(line.len() + 1);
        typed.push_str(line);
        typed.push('\r');
        self.write_bytes(typed.as_bytes())
    }

    /// Stops the child and everything it started. Synchronous and non-blocking.
    pub fn terminate(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.killer.kill_now();
            if let Ok(mut writer) = self.writer.lock() {
                *writer = None;
            }
        }
    }

    /// The child's exit code, once it has exited. Cancel-safe.
    pub async fn wait(&mut self) -> io::Result<i32> {
        let Some(rx) = self.exit_rx.as_mut() else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let exited = rx
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::BrokenPipe.into()));
        self.exit_rx = None;
        exited
    }
}

impl Drop for HeadlessPtySession {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Reads the child's terminal on a thread of its own until it closes, or until the output
/// passes `max_bytes`: then the reader is dropped first (so closing a ConPTY never waits on it)
/// and `on_overflow` stops the child. The channel holds at most `max_bytes` of output.
fn spawn_output_reader<R>(
    mut reader: R,
    events: mpsc::UnboundedSender<PtyEvent>,
    max_bytes: usize,
    on_overflow: impl FnOnce() + Send + 'static,
) -> io::Result<()>
where
    R: Read + Send + 'static,
{
    std::thread::Builder::new()
        .name("pty-output".to_owned())
        .spawn(move || {
            let mut buf = [0u8; 4096];
            let mut pending = Vec::new();
            let mut total = 0usize;
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                total = total.saturating_add(n);
                if total > max_bytes {
                    drop(reader);
                    on_overflow();
                    let _ = events.send(PtyEvent::OutputOverflow { limit: max_bytes });
                    return;
                }
                let text = decode_utf8(&mut pending, buf.get(..n).unwrap_or_default());
                if !text.is_empty() && events.send(PtyEvent::Output(text)).is_err() {
                    break;
                }
            }
        })
        .map(drop)
}

/// `chunk` appended to `pending` and decoded: invalid bytes become U+FFFD, and an incomplete
/// character at the end stays in `pending` for the next chunk.
fn decode_utf8(pending: &mut Vec<u8>, chunk: &[u8]) -> String {
    pending.extend_from_slice(chunk);
    let mut out = String::with_capacity(pending.len());
    let mut rest: &[u8] = pending;
    loop {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.push_str(valid);
                rest = &[];
                break;
            }
            Err(err) => {
                let (valid, after) = rest
                    .split_at_checked(err.valid_up_to())
                    .unwrap_or((rest, &[]));
                out.push_str(std::str::from_utf8(valid).unwrap_or_default());
                match err.error_len() {
                    // Incomplete at the end: wait for the rest.
                    None => {
                        rest = after;
                        break;
                    }
                    Some(len) => {
                        out.push(char::REPLACEMENT_CHARACTER);
                        rest = after.get(len..).unwrap_or_default();
                    }
                }
            }
        }
    }
    let keep = rest.to_vec();
    *pending = keep;
    out
}

/// `raw` terminal output as plain text: escape sequences (CSI, OSC) and other control characters
/// removed, `\r\n` as `\n`, and a cursor moving up (a redrawn menu) starting a new line.
#[must_use]
pub fn strip_ansi_and_controls(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    // CSI: parameters and intermediates, then a final byte in `@`..=`~`.
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            if matches!(c, 'A' | 'F') && !out.ends_with('\n') {
                                out.push('\n');
                            }
                            break;
                        }
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ST (`ESC \`).
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    out.push('\n');
                }
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}
