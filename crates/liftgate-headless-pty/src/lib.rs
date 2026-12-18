//! A CLI run on a pseudo-terminal of its own that no window shows: `openpty` on Unix, a ConPTY
//! on Windows. The dashboard's sign-ins run the CLIs' own logins (`agy acp --login`,
//! `codex login`, `grok login`, `pi auth login`) this way, so their prompts see a terminal while
//! the person answers them on the page.

use std::borrow::Cow;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

/// How much output may wait unread before the child is stopped (`256 KiB`). A child may print
/// any amount over its life (a spinner, a redrawn screen): only output nobody reads piles up.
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

    #[error("failed to resize the pseudo-terminal")]
    Resize(#[source] io::Error),

    #[error("failed to write to the pseudo-terminal")]
    WriteInput(#[source] io::Error),
}

/// One child to run.
#[derive(Clone, Debug)]
pub struct HeadlessPtyConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Login tools need the caller's environment. A service shell must opt out and
    /// explicitly supply its own environment.
    pub inherit_env: bool,
    /// The program is an interactive shell that creates process groups for jobs.
    /// Reap jobs still in its private session even on normal shell exit.
    pub job_control: bool,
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
            inherit_env: true,
            job_control: false,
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
    /// Unread output passed the configured cap, so the child was stopped.
    OutputOverflow { limit: usize },
}

/// How many inputs may wait to be typed (`8`): a prompt is answered once.
const INPUT_QUEUE: usize = 8;

/// Login parsers must see every prompt in order, or fail closed on overflow.
pub struct QueuedOutput {
    events: mpsc::Receiver<PtyEvent>,
    unread: Arc<AtomicUsize>,
}

/// An interactive terminal supplies its own bounded scrollback on the reader thread.
pub struct StreamedOutput(Option<oneshot::Receiver<()>>);

enum Delivery {
    Continue,
    Closed,
    Overflow,
}

/// A running child. Dropping it stops the child and everything it started (its process group,
/// or its Job Object), without blocking.
pub struct HeadlessPtySession<O = QueuedOutput> {
    /// What [`spawn_input_writer`] types; `None` once the session stopped.
    input: Mutex<Option<std::sync::mpsc::SyncSender<Vec<u8>>>>,
    output: O,
    exit_rx: Option<oneshot::Receiver<io::Result<i32>>>,
    stopped: AtomicBool,
    killer: Arc<imp::ChildKiller>,
}

impl HeadlessPtySession {
    /// Starts `cfg` on a pseudo-terminal of its own.
    pub fn spawn(cfg: &HeadlessPtyConfig) -> Result<Self, HeadlessPtyError> {
        let limit = cfg.max_output_bytes.max(4096);
        // A tiny read still owns a String and a channel entry. Leave the last
        // slot for the sole producer to signal overflow even on a full queue.
        let frames = limit.div_ceil(64).clamp(128, 4096);
        let (tx, events) = mpsc::channel(frames + 1);
        let unread = Arc::new(AtomicUsize::new(0));
        let queue = QueuedOutput {
            events,
            unread: Arc::clone(&unread),
        };
        imp::spawn_pty(cfg, queue, move |text| {
            let waiting = unread
                .fetch_add(text.len(), Ordering::Relaxed)
                .saturating_add(text.len());
            if waiting > limit || tx.capacity() <= 1 {
                let _ = tx.try_send(PtyEvent::OutputOverflow { limit });
                return Delivery::Overflow;
            }
            if tx.try_send(PtyEvent::Output(text.into_owned())).is_err() {
                return Delivery::Closed;
            }
            Delivery::Continue
        })
    }

    /// The next output, or `None` once the terminal is closed. Cancel-safe.
    pub async fn next_event(&mut self) -> Option<PtyEvent> {
        let event = self.output.events.recv().await;
        if let Some(PtyEvent::Output(text)) = &event {
            self.output.unread.fetch_sub(text.len(), Ordering::Relaxed);
        }
        event
    }

    /// Send decoded chunks directly to a bounded, synchronous sink. The sink runs
    /// on the PTY reader thread and must never wait for the remote consumer.
    pub fn spawn_streaming(
        cfg: &HeadlessPtyConfig,
        mut sink: impl FnMut(&str) + Send + 'static,
    ) -> Result<HeadlessPtySession<StreamedOutput>, HeadlessPtyError> {
        let (done, closed) = oneshot::channel();
        imp::spawn_pty(cfg, StreamedOutput(Some(closed)), move |text| {
            if done.is_closed() {
                return Delivery::Closed;
            }
            sink(&text);
            Delivery::Continue
        })
    }
}

impl HeadlessPtySession<StreamedOutput> {
    /// Wait until the reader has delivered the last chunk. Cancel-safe.
    pub async fn output_closed(&mut self) {
        if let Some(closed) = &mut self.output.0 {
            let _ = closed.await;
            self.output.0 = None;
        }
    }
}

impl<O> HeadlessPtySession<O> {
    /// Notify the foreground program that the visible terminal size has changed.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), HeadlessPtyError> {
        if cols == 0 || rows == 0 || cols > i16::MAX as u16 || rows > i16::MAX as u16 {
            return Err(HeadlessPtyError::Resize(io::ErrorKind::InvalidInput.into()));
        }
        self.killer
            .resize(cols, rows)
            .map_err(HeadlessPtyError::Resize)
    }

    /// Types `bytes` (for example `"\x1b[B\r"`, Down then Enter), on the input thread: a child
    /// that does not read its input never blocks the caller.
    pub fn write_bytes(&self, bytes: &[u8]) -> Result<(), HeadlessPtyError> {
        use std::sync::mpsc::TrySendError;
        let guard = self
            .input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(input) = guard.as_ref() else {
            return Err(HeadlessPtyError::WriteInput(
                io::ErrorKind::BrokenPipe.into(),
            ));
        };
        input.try_send(bytes.to_vec()).map_err(|err| {
            HeadlessPtyError::WriteInput(match err {
                TrySendError::Full(_) => io::ErrorKind::WouldBlock.into(),
                TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe.into(),
            })
        })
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
            if let Ok(mut input) = self.input.lock() {
                *input = None;
            }
        }
    }

    /// The child's exit, to wait on beside the output reader. A child can exit while its
    /// terminal stays open (a process it left behind still holds it).
    pub fn take_exit(&mut self) -> ChildExit {
        ChildExit(self.exit_rx.take())
    }
}

/// A child's exit ([`HeadlessPtySession::take_exit`]).
pub struct ChildExit(Option<oneshot::Receiver<io::Result<i32>>>);

impl ChildExit {
    /// The child's exit code, once it has exited; after that, never again. Cancel-safe.
    pub async fn code(&mut self) -> io::Result<i32> {
        let Some(rx) = self.0.as_mut() else {
            return std::future::pending().await;
        };
        let exited = rx
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::BrokenPipe.into()));
        self.0 = None;
        exited
    }
}

impl<O> Drop for HeadlessPtySession<O> {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Types what the session is given into the child's terminal, on a thread of its own, until the
/// session stops (or a write fails: the child is gone).
fn spawn_input_writer<W>(mut writer: W) -> io::Result<std::sync::mpsc::SyncSender<Vec<u8>>>
where
    W: io::Write + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
    std::thread::Builder::new()
        .name("pty-input".to_owned())
        .spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        })?;
    Ok(tx)
}

/// Drop the reader before stopping the child on overflow so closing a ConPTY
/// never waits on the reader.
fn spawn_output_reader<R>(
    mut reader: R,
    mut deliver: impl FnMut(Cow<'_, str>) -> Delivery + Send + 'static,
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
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let text = decode_utf8(&mut pending, buf.get(..n).unwrap_or_default());
                if text.is_empty() {
                    continue;
                }
                match deliver(text) {
                    Delivery::Continue => {}
                    Delivery::Closed => break,
                    Delivery::Overflow => {
                        drop(reader);
                        on_overflow();
                        return;
                    }
                }
            }
        })
        .map(drop)
}

/// `chunk` appended to `pending` and decoded: invalid bytes become U+FFFD, and an incomplete
/// character at the end stays in `pending` for the next chunk.
fn decode_utf8<'a>(pending: &mut Vec<u8>, chunk: &'a [u8]) -> Cow<'a, str> {
    if pending.is_empty()
        && let Ok(text) = std::str::from_utf8(chunk)
    {
        return Cow::Borrowed(text);
    }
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
    let consumed = pending.len() - rest.len();
    pending.drain(..consumed);
    Cow::Owned(out)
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
