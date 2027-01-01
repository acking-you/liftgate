//! The calls one RPC connection waits for.
//!
//! A caller can go away at any moment: its client disconnects, or a deadline passes. Most replies
//! then mean nothing. Some hand over a resource that only the caller would have released, such as
//! a new session with a process of its own. [`PendingCalls`] gives such a reply to [`Reclaim`],
//! whether it comes later or was delivered and never read.
//!
//! A call whose caller has gone is not [`waiting`](PendingCalls::waiting), so a peer that never
//! answers it does not keep the connection busy.

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroUsize;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

/// Releases what a reply handed over when no caller took it. Runs in `Drop`, so it must not block.
pub trait Reclaim {
    type Reply;

    fn reclaim(&self, reply: Self::Reply);
}

/// What happens to a reply that its caller does not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Untaken {
    Discard,
    Reclaim,
}

struct State<T> {
    waiting: HashMap<u64, oneshot::Sender<T>>,
    /// Calls to reclaim whose caller has gone. Their ids rise, so the first is the oldest.
    abandoned: BTreeSet<u64>,
}

pub struct PendingCalls<R: Reclaim> {
    state: Mutex<State<R::Reply>>,
    max_abandoned: NonZeroUsize,
    reclaim: R,
}

impl<R: Reclaim> PendingCalls<R> {
    /// Remembers up to `max_abandoned` calls whose caller has gone. Past that it forgets the
    /// oldest, whose reply is then discarded, rather than make new calls wait for a silent peer.
    pub fn new(max_abandoned: NonZeroUsize, reclaim: R) -> Self {
        Self {
            state: Mutex::new(State {
                waiting: HashMap::new(),
                abandoned: BTreeSet::new(),
            }),
            max_abandoned,
            reclaim,
        }
    }

    /// Registers a call just before its request is sent. Ids must be unique and rise. Wait for room
    /// to send first: a call dropped unsent would be remembered in place of one that was sent.
    pub fn register(&self, id: u64, untaken: Untaken) -> PendingCall<'_, R> {
        let (tx, rx) = oneshot::channel();
        self.lock().waiting.insert(id, tx);
        PendingCall {
            calls: self,
            id,
            untaken,
            rx,
        }
    }

    /// Hands a reply to its caller, or reclaims it when that caller has gone.
    pub fn resolve(&self, id: u64, reply: R::Reply) {
        let mut state = self.lock();
        if let Some(caller) = state.waiting.remove(&id) {
            // Sent under the lock: a `PendingCall` that no longer finds its entry has the reply.
            let _ = caller.send(reply);
        } else if state.abandoned.remove(&id) {
            drop(state);
            self.reclaim.reclaim(reply);
        }
    }

    /// The number of calls that someone still waits for.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.lock().waiting.len()
    }

    /// Ends every call without a reply, once the connection has closed.
    pub fn close(&self) {
        let mut state = self.lock();
        state.waiting.clear();
        state.abandoned.clear();
    }

    fn lock(&self) -> MutexGuard<'_, State<R::Reply>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One caller's claim on the reply to its call. Dropping it gives the claim up.
pub struct PendingCall<'a, R: Reclaim> {
    calls: &'a PendingCalls<R>,
    id: u64,
    untaken: Untaken,
    rx: oneshot::Receiver<R::Reply>,
}

impl<R: Reclaim> PendingCall<'_, R> {
    /// The reply, or `None` once the connection has closed. Await it once.
    pub async fn reply(&mut self) -> Option<R::Reply> {
        (&mut self.rx).await.ok()
    }

    /// Gives back a reply that the caller took but cannot use.
    pub fn give_back(&self, reply: R::Reply) {
        if self.untaken == Untaken::Reclaim {
            self.calls.reclaim.reclaim(reply);
        }
    }
}

impl<R: Reclaim> Drop for PendingCall<'_, R> {
    fn drop(&mut self) {
        let mut state = self.calls.lock();
        if state.waiting.remove(&self.id).is_some() {
            if self.untaken == Untaken::Reclaim {
                state.abandoned.insert(self.id);
                if state.abandoned.len() > self.calls.max_abandoned.get() {
                    state.abandoned.pop_first();
                }
            }
            return;
        }
        drop(state);
        // Delivered, but dropped before the caller polled it. Empty after a normal reply.
        if let Ok(reply) = self.rx.try_recv() {
            self.give_back(reply);
        }
    }
}
