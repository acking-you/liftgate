//! Which session of a shared CLI process each message is for.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::stdio_rpc::{RpcInboundMessage, StatefulRpcError, lock};

/// Bytes of messages a session may leave unread. A long answer to a client that has stopped
/// reading fits.
pub(crate) const MAX_UNREAD_BYTES: usize = 8 * 1024 * 1024;
/// A CLI that has not opened a session for so long is not asked for others meanwhile.
const SLOW_TO_OPEN: Duration = Duration::from_secs(10);

/// How a CLI names its sessions, and how one of them ends while the process goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionKind {
    /// The threads of `codex app-server`.
    CodexThread,
    /// The sessions of an ACP agent.
    Acp,
}

/// Requests for the CLI whose answers nobody needs.
pub(crate) type Requests = Vec<(&'static str, Value)>;

impl SessionKind {
    /// Whether a CLI that started with `init` can end one session and go on with the others.
    pub(crate) fn can_share(self, init: &Value) -> bool {
        match self {
            Self::CodexThread => true,
            Self::Acp => init
                .pointer("/agentCapabilities/sessionCapabilities/close")
                .is_some_and(|close| !close.is_null()),
        }
    }

    /// The session a message belongs to.
    fn of(self, params: &Value) -> Option<&str> {
        let name = match self {
            Self::CodexThread => "threadId",
            Self::Acp => "sessionId",
        };
        params.get(name)?.as_str()
    }

    /// The session that the answer to an opening request names.
    fn opened(self, result: &Value) -> Option<&str> {
        let name = match self {
            Self::CodexThread => "/thread/id",
            Self::Acp => "/sessionId",
        };
        result.pointer(name)?.as_str()
    }

    /// Ends `session` with whatever it is doing.
    fn end(self, session: &str) -> Requests {
        match self {
            // A thread goes on with its turn when nobody listens anymore, so the turn is stopped
            // first. An empty id stands for the turn that is running.
            Self::CodexThread => vec![
                (
                    "turn/interrupt",
                    json!({ "threadId": session, "turnId": "" }),
                ),
                ("thread/unsubscribe", json!({ "threadId": session })),
            ],
            Self::Acp => vec![("session/close", json!({ "sessionId": session }))],
        }
    }
}

pub(crate) type Outcome = Result<Value, StatefulRpcError>;

/// A message and its size on the wire.
type Queued = (usize, RpcInboundMessage);

/// What a peer has not read yet.
pub(crate) struct Inbox {
    messages: Mutex<mpsc::Receiver<Queued>>,
    bytes: AtomicUsize,
    was_cut: AtomicBool,
}

impl Inbox {
    pub(crate) fn new(capacity: usize) -> (mpsc::Sender<Queued>, Arc<Self>) {
        let (sender, messages) = mpsc::channel(capacity);
        let inbox = Self {
            messages: Mutex::new(messages),
            bytes: AtomicUsize::new(0),
            was_cut: AtomicBool::new(false),
        };
        (sender, Arc::new(inbox))
    }

    pub(crate) async fn next(&self) -> Option<RpcInboundMessage> {
        // A peer that waits here does not keep the lock, so that its messages can be freed.
        let next = std::future::poll_fn(|cx| lock(&self.messages).poll_recv(cx));
        let (bytes, message) = next.await?;
        self.bytes.fetch_sub(bytes, Ordering::Relaxed);
        Some(message)
    }

    pub(crate) fn try_next(&self) -> Option<RpcInboundMessage> {
        let (bytes, message) = lock(&self.messages).try_recv().ok()?;
        self.bytes.fetch_sub(bytes, Ordering::Relaxed);
        Some(message)
    }

    /// Whether nothing more will come.
    pub(crate) fn has_ended(&self) -> bool {
        lock(&self.messages).is_closed()
    }

    /// Frees what was not read.
    fn cut(&self) {
        self.was_cut.store(true, Ordering::Relaxed);
        let mut messages = lock(&self.messages);
        while messages.try_recv().is_ok() {}
    }

    /// Whether the peer missed messages.
    pub(crate) fn was_cut(&self) -> bool {
        self.was_cut.load(Ordering::Relaxed)
    }
}

/// Who gets the messages of a session.
pub(crate) struct Listener {
    /// The id of its peer.
    pub(crate) peer: u64,
    pub(crate) sender: mpsc::Sender<Queued>,
    pub(crate) inbox: Arc<Inbox>,
}

impl Listener {
    /// Passes a message on, unless more than `max_unread` bytes would then be waiting. One
    /// message alone is never too long.
    fn send(&self, message: RpcInboundMessage, bytes: usize, max_unread: usize) -> bool {
        let unread = self.inbox.bytes.load(Ordering::Relaxed);
        if unread > 0 && unread.saturating_add(bytes) > max_unread {
            return false;
        }
        self.inbox.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.sender.try_send((bytes, message)).is_ok()
    }
}

/// What a request has to do with a session that opens.
pub(crate) enum Opening {
    /// Nothing.
    No,
    /// Its answer is needed first.
    Prepares,
    /// It opens the session, whose messages go to this listener.
    For(Listener),
}

/// Someone waiting for the answer to a request.
struct Waiter {
    reply: oneshot::Sender<Outcome>,
    opening: Opening,
    since: Instant,
}

/// Where a message goes.
pub(crate) enum Delivery {
    /// It reached its session, or nobody needs it.
    Done,
    /// To the one peer of a connection that is not shared.
    Peer(RpcInboundMessage),
    /// The CLI asks something for a session that nobody has.
    Unanswered(Value),
    /// The session has too much unread and is over.
    Overrun(Requests),
}

/// The requests waiting for an answer and the sessions that share the connection. Once the
/// reader has stopped, no answer will come, so a new request fails at once.
#[derive(Default)]
pub(crate) struct Routes {
    pub(crate) reader_gone: bool,
    waiters: HashMap<u64, Waiter>,
    /// Set when sessions share the connection.
    kind: Option<SessionKind>,
    max_unread: usize,
    sessions: HashMap<String, Listener>,
}

impl Routes {
    /// Sorts the messages by session from now on. Each may leave `max_unread` bytes unread.
    pub(crate) fn share(&mut self, kind: SessionKind, max_unread: usize) {
        self.kind = Some(kind);
        self.max_unread = max_unread;
    }

    /// Registers request `id`, or returns `None` when no answer can come.
    pub(crate) fn wait(&mut self, id: u64, opening: Opening) -> Option<oneshot::Receiver<Outcome>> {
        if self.reader_gone {
            return None;
        }
        let (reply, answer) = oneshot::channel();
        let waiter = Waiter {
            reply,
            opening,
            since: Instant::now(),
        };
        self.waiters.insert(id, waiter);
        Some(answer)
    }

    /// Whether a session should have opened by now, also when nobody waits for it anymore.
    pub(crate) fn is_slow_to_open(&self) -> bool {
        self.waiters.values().any(|waiter| {
            !matches!(waiter.opening, Opening::No) && waiter.since.elapsed() >= SLOW_TO_OPEN
        })
    }

    /// Hands out the answer to request `id`. Returns what ends a session nobody waits for anymore.
    pub(crate) fn answer(&mut self, id: u64, mut outcome: Outcome) -> Requests {
        let mut unwanted = Requests::new();
        let Some(waiter) = self.waiters.remove(&id) else {
            return unwanted;
        };
        let Waiter { reply, opening, .. } = waiter;
        if let (Opening::For(listener), Some(kind)) = (opening, self.kind) {
            match outcome.as_ref().map(|result| kind.opened(result)) {
                Ok(Some(session)) if listener.sender.is_closed() => unwanted = kind.end(session),
                Ok(Some(session)) => {
                    self.sessions.insert(session.to_owned(), listener);
                }
                Ok(None) => {
                    outcome = Err(StatefulRpcError::Rpc {
                        code: -32603,
                        message: "the provider CLI opened a session without naming it".to_owned(),
                    });
                }
                Err(_) => {}
            }
        }
        let _ = reply.send(outcome);
        unwanted
    }

    /// Passes a message of so many `bytes` on to the session it names.
    pub(crate) fn deliver(&mut self, message: RpcInboundMessage, bytes: usize) -> Delivery {
        let Some(kind) = self.kind else {
            return Delivery::Peer(message);
        };
        let session = kind.of(&message.params);
        let Some(listener) = session.and_then(|name| self.sessions.get(name)) else {
            return message.id.map_or(Delivery::Done, Delivery::Unanswered);
        };
        if listener.send(message, bytes, self.max_unread) {
            return Delivery::Done;
        }
        // A peer that far behind loses its session, so that it does not hold up the others.
        listener.inbox.cut();
        let peer = listener.peer;
        Delivery::Overrun(self.leave(peer))
    }

    /// Lets `peer` go. Returns what ends the session it had.
    pub(crate) fn leave(&mut self, peer: u64) -> Requests {
        for waiter in self.waiters.values_mut() {
            if let Opening::For(listener) = &mut waiter.opening
                && listener.peer == peer
            {
                // Nobody receives from this one: the session ends as soon as it is open.
                (listener.sender, _) = mpsc::channel(1);
            }
        }
        let mut sessions = self.sessions.iter();
        let session = sessions.find(|(_, listener)| listener.peer == peer);
        let (Some((session, _)), Some(kind)) = (session, self.kind) else {
            return Requests::new();
        };
        let session = session.clone();
        self.sessions.remove(&session);
        kind.end(&session)
    }

    /// The reader has stopped: fails every waiter and closes every inbox.
    pub(crate) fn close(&mut self, error: impl Fn() -> StatefulRpcError) {
        self.reader_gone = true;
        self.sessions.clear();
        for (_, waiter) in self.waiters.drain() {
            let _ = waiter.reply.send(Err(error()));
        }
    }
}
