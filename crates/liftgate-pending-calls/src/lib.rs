//! The calls one RPC connection waits for.
//!
//! A caller can go away at any moment: its client disconnects, or a deadline passes. Most replies
//! then mean nothing. Some hand over a resource that only the caller would have released, such as
//! a new session with a process of its own. [`PendingCalls`] keeps such a reply for
//! [`next_untaken`](PendingCalls::next_untaken), whether it comes later or was delivered and never
//! read.
//!
//! A call whose caller has gone is not [`waiting`](PendingCalls::waiting), so a peer that never
//! answers it does not keep the connection busy.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::{oneshot, watch};

/// What happens to a reply that its caller does not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Untaken {
    Discard,
    Keep,
}

struct State<T> {
    waiting: HashMap<u64, oneshot::Sender<T>>,
    /// Calls whose reply to keep and whose caller has gone. Their ids rise, so the first is the
    /// oldest.
    abandoned: BTreeSet<u64>,
}

pub struct PendingCalls<T> {
    state: Mutex<State<T>>,
    untaken: watch::Sender<VecDeque<T>>,
    max: NonZeroUsize,
}

impl<T> PendingCalls<T> {
    /// Remembers up to `max` calls whose caller has gone. Past that it forgets the oldest, whose
    /// reply is then discarded, rather than make new calls wait for a silent peer. `max` is also
    /// where [`room`](Self::room) stops new calls.
    #[must_use]
    pub fn new(max: NonZeroUsize) -> Self {
        Self {
            state: Mutex::new(State {
                waiting: HashMap::new(),
                abandoned: BTreeSet::new(),
            }),
            untaken: watch::Sender::new(VecDeque::new()),
            max,
        }
    }

    /// Registers a call just before its request is sent. Ids must be unique and rise. Reserve
    /// the place to send first: a call dropped unsent would be remembered in place of a sent one.
    pub fn register(&self, id: u64, untaken: Untaken) -> PendingCall<'_, T> {
        let (tx, rx) = oneshot::channel();
        self.lock().waiting.insert(id, tx);
        PendingCall {
            calls: self,
            id,
            untaken,
            rx,
        }
    }

    /// Hands a reply to its caller, or keeps it when that caller has gone.
    pub fn resolve(&self, id: u64, reply: T) {
        let mut state = self.lock();
        if let Some(caller) = state.waiting.remove(&id) {
            // Sent under the lock: a `PendingCall` that no longer finds its entry has the reply.
            let _ = caller.send(reply);
        } else if state.abandoned.remove(&id) {
            drop(state);
            self.keep(reply);
        }
    }

    /// The number of calls that someone still waits for.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.lock().waiting.len()
    }

    /// Waits while `max` replies are left for [`next_untaken`](Self::next_untaken). None of them is
    /// ever dropped, so a caller of [`Untaken::Keep`] awaits this first. That bounds their number to
    /// `max` and the calls already under way. The wait does not depend on the peer, only on whoever
    /// takes the replies.
    pub async fn room(&self) {
        let max = self.max.get();
        let _ = self
            .untaken
            .subscribe()
            .wait_for(|left| left.len() < max)
            .await;
    }

    /// The next reply that its caller did not take. Cancel safe.
    pub async fn next_untaken(&self) -> T {
        loop {
            let mut next = None;
            self.untaken.send_if_modified(|left| {
                next = left.pop_front();
                next.is_some()
            });
            if let Some(reply) = next {
                return reply;
            }
            let _ = self
                .untaken
                .subscribe()
                .wait_for(|left| !left.is_empty())
                .await;
        }
    }

    /// Ends every call without a reply, once the connection has closed.
    pub fn close(&self) {
        let mut state = self.lock();
        state.waiting.clear();
        state.abandoned.clear();
    }

    fn keep(&self, reply: T) {
        self.untaken.send_modify(|left| left.push_back(reply));
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One caller's claim on the reply to its call. Dropping it gives the claim up.
pub struct PendingCall<'a, T> {
    calls: &'a PendingCalls<T>,
    id: u64,
    untaken: Untaken,
    rx: oneshot::Receiver<T>,
}

impl<T> PendingCall<'_, T> {
    /// The reply, or `None` once the connection has closed. Await it once.
    pub async fn reply(&mut self) -> Option<T> {
        (&mut self.rx).await.ok()
    }

    /// Gives back a reply that the caller took but cannot use.
    pub fn give_back(&self, reply: T) {
        if self.untaken == Untaken::Keep {
            self.calls.keep(reply);
        }
    }
}

impl<T> Drop for PendingCall<'_, T> {
    fn drop(&mut self) {
        let mut state = self.calls.lock();
        if state.waiting.remove(&self.id).is_some() {
            if self.untaken == Untaken::Keep {
                state.abandoned.insert(self.id);
                if state.abandoned.len() > self.calls.max.get() {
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
