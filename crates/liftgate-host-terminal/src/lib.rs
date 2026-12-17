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

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    fn check(self) -> Result<(), TerminalError> {
        if !(2..=500).contains(&self.cols) || !(2..=300).contains(&self.rows) {
            return Err(TerminalError::Size);
        }
        Ok(())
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

type Registry = Mutex<HashMap<Uuid, Arc<Session>>>;

/// One registry per gateway, shared by both listeners. No shell exists until a grant is verified.
#[derive(Clone)]
pub struct Terminals {
    root: Arc<PathBuf>,
    sessions: Arc<Registry>,
    slots: Arc<Semaphore>,
    limit: usize,
    idle: Duration,
}

impl Terminals {
    #[must_use]
    pub fn new(root: PathBuf, count: usize, scrollback_kib: usize, idle: Duration) -> Self {
        Self {
            root: Arc::new(root),
            sessions: Arc::default(),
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
        size.check()?;
        if !active() {
            return Err(TerminalError::Denied);
        }
        let permit = Arc::clone(&self.slots)
            .try_acquire_owned()
            .map_err(|_| TerminalError::Busy)?;
        let root = Arc::clone(&self.root);
        let limit = self.limit;
        // A cancelled open still holds the reservation until spawn finishes and the PTY drops.
        let (child, expires, permit) = tokio::task::spawn_blocking(move || {
            let expires = proof.expires(&root)?;
            let child = worker::spawn(size, limit)?;
            Ok::<_, TerminalError>((child, expires, permit))
        })
        .await??;
        if !active() || grant::now() >= expires {
            return Err(TerminalError::Denied);
        }
        let id = Uuid::new_v4();
        let (tx, output) = watch::channel(Output::new(limit));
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
        {
            let mut map = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.retain(|_, s| s.output.borrow().end.is_none());
            map.insert(id, Arc::clone(&session));
        }
        let worker = worker::Worker {
            root: Arc::clone(&self.root),
            idle: self.idle,
            output: tx,
            commands: rx,
            sessions: Arc::downgrade(&self.sessions),
            session: Arc::downgrade(&session),
            id,
            proof,
            expires,
        };
        tokio::spawn(worker.run(child, permit, active));
        tracing::info!("operator terminal opened");
        Ok(Opened {
            id: id.to_string(),
            expires_at: expires,
        })
    }

    fn find(&self, proof: Proof, id: &str) -> Result<Arc<Session>, TerminalError> {
        let id = Uuid::try_parse(id).map_err(|_| TerminalError::Missing)?;
        let session = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        let page = rx.borrow_and_update().page(after)?;
        if page.end.is_some() || !page.data.is_empty() || wait.is_zero() {
            return Ok(page);
        }
        let _ = tokio::time::timeout(wait.min(Duration::from_secs(15)), rx.changed()).await;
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
        size.check()?;
        self.find(proof, id)?.send(Action::Resize(size)).await
    }

    pub async fn close(&self, proof: Proof, id: &str) -> Result<(), TerminalError> {
        self.find(proof, id)?.send(Action::Close).await
    }
}
