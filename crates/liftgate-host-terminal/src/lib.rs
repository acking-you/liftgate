//! Operator-granted service account terminals.
#![forbid(unsafe_code)]

mod grant;
mod output;
mod worker;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub use grant::{HEADER, Proof, grant, revoke};
use liftgate_headless_pty::HeadlessPtyError;
use output::Output;
pub use output::{End, Page};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Semaphore, mpsc, oneshot, watch},
    time::Instant,
};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("use a local interactive terminal to issue a grant")]
    NeedTerminal,
    #[error("key lifetime must be 1..60 minutes")]
    Lifetime,
    #[error("failed to print terminal key")]
    Output(#[source] std::io::Error),
    #[error("random generator unavailable")]
    Random,
    #[error(transparent)]
    State(#[from] liftgate_state_file::StateFileError),
    #[error("terminal authorization required or expired")]
    Denied,
    #[error("terminal session unavailable")]
    Missing,
    #[error("terminal session limit reached")]
    Busy,
    #[error("terminal input queue full")]
    Backpressure,
    #[error("columns must be 2..500 and rows 2..300")]
    Size,
    #[error("terminal input must be 1..8192 bytes")]
    Input,
    #[error("terminal cursor out of range")]
    Cursor,
    #[error("only one reader can wait on a terminal at a time")]
    Reading,
    #[error("terminal worker stopped")]
    Stopped(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Pty(#[from] HeadlessPtyError),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSize {
    cols: u16,
    rows: u16,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "RawSize")]
pub struct Size {
    cols: u16,
    rows: u16,
}

impl TryFrom<RawSize> for Size {
    type Error = TerminalError;

    fn try_from(raw: RawSize) -> Result<Self, Self::Error> {
        Self::new(raw.cols, raw.rows)
    }
}

impl Size {
    pub fn new(cols: u16, rows: u16) -> Result<Self, TerminalError> {
        if !(2..=500).contains(&cols) || !(2..=300).contains(&rows) {
            return Err(TerminalError::Size);
        }
        Ok(Self { cols, rows })
    }
}

#[derive(Serialize)]
pub struct Opened {
    pub id: String,
    pub expires_at: u64,
}

enum Action {
    Input(String),
    Resize(Size),
    Close,
}

struct Command {
    action: Action,
    ack: oneshot::Sender<Result<(), TerminalError>>,
}

struct Session {
    proof: Proof,
    expires: u64,
    started: Instant,
    last_seen: AtomicU64,
    reader: Semaphore,
    output: watch::Receiver<Output>,
    commands: mpsc::Sender<Command>,
}

impl Session {
    fn check(&self, proof: Proof) -> Result<(), TerminalError> {
        if !self.proof.matches(proof) || grant::now() >= self.expires {
            return Err(TerminalError::Missing);
        }
        self.last_seen
            .store(self.started.elapsed().as_secs(), Ordering::Relaxed);
        Ok(())
    }

    fn inactive(&self) -> Duration {
        self.started
            .elapsed()
            .saturating_sub(Duration::from_secs(self.last_seen.load(Ordering::Relaxed)))
    }

    async fn send(&self, action: Action) -> Result<(), TerminalError> {
        let (ack, result) = oneshot::channel();
        self.commands
            .try_send(Command { action, ack })
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => TerminalError::Backpressure,
                mpsc::error::TrySendError::Closed(_) => TerminalError::Missing,
            })?;
        result.await.map_err(|_| TerminalError::Missing)?
    }
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<Uuid, Arc<Session>>,
    workers: tokio::task::JoinSet<()>,
}

/// One registry per gateway, shared by both listeners. No shell exists until a grant is verified.
#[derive(Clone)]
pub struct Terminals {
    root: Arc<PathBuf>,
    registry: Arc<Mutex<Registry>>,
    slots: Arc<Semaphore>,
    limit: usize,
    idle: Duration,
}

impl Terminals {
    #[must_use]
    pub fn new(root: PathBuf, count: usize, scrollback_kib: usize, idle: Duration) -> Self {
        Self {
            root: Arc::new(root),
            registry: Arc::default(),
            slots: Arc::new(Semaphore::new(count.min(8))),
            limit: scrollback_kib.clamp(16, 1024) * 1024,
            idle: idle.clamp(Duration::from_secs(30), Duration::from_secs(3600)),
        }
    }

    /// The caller proves transport authentication for each request and supplies a live
    /// revocation check so logging out can also close an unattended interactive shell.
    pub async fn open(
        &self,
        proof: Proof,
        size: Size,
        active: impl Fn() -> bool + Send + 'static,
    ) -> Result<Opened, TerminalError> {
        if !active() {
            return Err(TerminalError::Denied);
        }
        let permit = match Arc::clone(&self.slots).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                // A revoked session can still be reaping jobs. Only a currently
                // authorized operator should learn whether the host is busy.
                if proof.valid_until(Arc::clone(&self.root)).await.is_none() || !active() {
                    return Err(TerminalError::Denied);
                }
                return Err(TerminalError::Busy);
            }
        };
        let root = Arc::clone(&self.root);
        let limit = self.limit;
        // A cancelled open still holds the reservation until spawn finishes and the PTY drops.
        let (child, expires, permit, tx, output) = tokio::task::spawn_blocking(move || {
            let expires = proof.expires(&root)?;
            let (tx, output) = watch::channel(Output::new(limit));
            let child = worker::spawn(size, tx.clone())?;
            // Rotation can race a slow process start. Never hand out that session.
            if proof.expires(&root)? != expires {
                return Err(TerminalError::Denied);
            }
            Ok::<_, TerminalError>((child, expires, permit, tx, output))
        })
        .await??;
        if !active() || grant::now() >= expires {
            return Err(TerminalError::Denied);
        }
        let id = Uuid::new_v4();
        let (commands, rx) = mpsc::channel(8);
        let session = Arc::new(Session {
            proof,
            expires,
            started: Instant::now(),
            last_seen: AtomicU64::new(0),
            reader: Semaphore::new(1),
            output,
            commands,
        });
        let worker = worker::Worker {
            root: Arc::clone(&self.root),
            idle: self.idle,
            output: tx,
            commands: rx,
            registry: Arc::downgrade(&self.registry),
            session: Arc::downgrade(&session),
            id,
            proof,
            expires,
        };
        {
            // Dropping the last gateway owner aborts all PTYs, including workers
            // with a pending long poll. Workers hold only weak references back.
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while let Some(result) = registry.workers.try_join_next() {
                if let Err(err) = result {
                    tracing::warn!(error = %err, "terminal worker stopped unexpectedly");
                }
            }
            registry.sessions.retain(|_, s| !s.commands.is_closed());
            registry.sessions.insert(id, session);
            registry.workers.spawn(worker.run(child, permit, active));
        }
        tracing::info!("operator terminal opened");
        Ok(Opened {
            id: id.to_string(),
            expires_at: expires,
        })
    }

    fn find(&self, proof: Proof, id: &str) -> Result<Arc<Session>, TerminalError> {
        let id = Uuid::try_parse(id).map_err(|_| TerminalError::Missing)?;
        let session = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get(&id)
            .cloned()
            .ok_or(TerminalError::Missing)?;
        session.check(proof)?;
        Ok(session)
    }

    /// Read without consuming data. Retrying a GET at the same cursor is safe.
    pub async fn read(
        &self,
        proof: Proof,
        id: &str,
        after: u64,
        wait: Duration,
    ) -> Result<Page, TerminalError> {
        let session = self.find(proof, id)?;
        let _reader = session
            .reader
            .try_acquire()
            .map_err(|_| TerminalError::Reading)?;
        let mut rx = session.output.clone();
        if !wait.is_zero() && rx.borrow_and_update().caught_up(after) {
            let _ = tokio::time::timeout(wait.min(Duration::from_secs(15)), rx.changed()).await;
        }
        // A completed terminal can still have output to read. The periodic cleanup
        // alone must never authorize a page, including one from a pending read.
        if proof.valid_until(Arc::clone(&self.root)).await != Some(session.expires) {
            return Err(TerminalError::Denied);
        }
        let session = self.find(proof, id)?;
        session.output.borrow().page(after)
    }

    pub async fn input(&self, proof: Proof, id: &str, data: String) -> Result<(), TerminalError> {
        if data.is_empty() || data.len() > 8192 {
            return Err(TerminalError::Input);
        }
        self.find(proof, id)?.send(Action::Input(data)).await
    }

    pub async fn resize(&self, proof: Proof, id: &str, size: Size) -> Result<(), TerminalError> {
        self.find(proof, id)?.send(Action::Resize(size)).await
    }

    pub async fn close(&self, proof: Proof, id: &str) -> Result<(), TerminalError> {
        let session = self.find(proof, id)?;
        match session.send(Action::Close).await {
            // Exit can win the race with DELETE. The input channel is then
            // closed, but the final screen may still be available to readers.
            Err(TerminalError::Missing) if session.commands.is_closed() => {
                if proof.valid_until(Arc::clone(&self.root)).await != Some(session.expires) {
                    return Err(TerminalError::Denied);
                }
                self.registry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .sessions
                    .retain(|_, other| !Arc::ptr_eq(other, &session));
                Ok(())
            }
            result => result,
        }
    }
}
