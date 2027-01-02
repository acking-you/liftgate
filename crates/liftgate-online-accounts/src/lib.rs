//! How many accounts of a pool have their local CLI running at once.
//!
//! A pool's `max_online` limits them. Before a turn starts the CLI of another account,
//! [`next_step`] says whether there is room, which idle account goes offline to make some, or
//! that the turn has to wait. An account whose quota is used up goes first. One that is still
//! finishing its last turns does not count, because nothing new starts there.
//!
//! [`OnlineAccounts`] knows the turns in progress. What runs, and how to end it, is the
//! gateway's business.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use liftgate_route_graph::Presence;
use liftgate_types::provider::ProviderId;
use tokio::sync::watch;

/// An account as the decision sees it.
#[derive(Clone, Debug)]
pub struct Account {
    pub id: ProviderId,
    pub presence: Presence,
    /// It is out of quota for the request at hand, or signed out.
    pub spent: bool,
    /// When a turn last started or ended on it.
    pub last_used: Option<Instant>,
}

/// What comes next for a turn that goes to an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// There is room for the account, or it runs already.
    Start,
    /// This one goes offline first.
    TakeOffline(ProviderId),
    /// Every account online is busy.
    Wait,
}

/// What comes next for a turn on `target`, when at most `max` of `accounts` may run.
#[must_use]
pub fn next_step(target: &ProviderId, max: u8, accounts: &[Account]) -> Step {
    let others = || {
        accounts
            .iter()
            .filter(|a| &a.id != target && a.presence != Presence::Offline)
    };
    let counted = others().filter(|a| !(a.spent && a.presence == Presence::Busy));
    if counted.count() < usize::from(max) {
        return Step::Start;
    }
    // Requests that name an account themselves can have brought more online than `max`.
    let idle = others().filter(|a| a.presence == Presence::Idle);
    let running = accounts
        .iter()
        .any(|a| &a.id == target && a.presence != Presence::Offline);
    match idle.min_by_key(|a| (!a.spent, a.last_used)) {
        Some(account) => Step::TakeOffline(account.id.clone()),
        None if running => Step::Start,
        None => Step::Wait,
    }
}

#[derive(Debug, Default)]
struct Use {
    turns: usize,
    last: Option<Instant>,
}

#[derive(Debug)]
struct Shared {
    uses: Mutex<HashMap<ProviderId, Use>>,
    retiring: Mutex<HashSet<ProviderId>>,
    changed: watch::Sender<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The turns in progress on each account.
#[derive(Debug)]
pub struct OnlineAccounts {
    shared: Arc<Shared>,
    deciding: tokio::sync::Mutex<()>,
}

impl Default for OnlineAccounts {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared {
                uses: Mutex::default(),
                retiring: Mutex::default(),
                changed: watch::channel(()).0,
            }),
            deciding: tokio::sync::Mutex::new(()),
        }
    }
}

/// A turn in progress. Its account stays busy until this is dropped.
#[derive(Debug)]
#[must_use]
pub struct Turn {
    shared: Arc<Shared>,
    id: ProviderId,
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(entry) = lock(&self.shared.uses).get_mut(&self.id) {
            entry.turns = entry.turns.saturating_sub(1);
            entry.last = Some(Instant::now());
        }
        self.shared.changed.send_replace(());
    }
}

/// The one task that takes an account offline once it is free.
#[derive(Debug)]
#[must_use]
pub struct Retirement {
    shared: Arc<Shared>,
    id: ProviderId,
}

impl Drop for Retirement {
    fn drop(&mut self) {
        lock(&self.shared.retiring).remove(&self.id);
    }
}

impl OnlineAccounts {
    /// A turn starts on `id`.
    pub fn begin(&self, id: &ProviderId) -> Turn {
        let mut uses = lock(&self.shared.uses);
        let entry = uses.entry(id.clone()).or_default();
        entry.turns = entry.turns.saturating_add(1);
        entry.last = Some(Instant::now());
        Turn {
            shared: Arc::clone(&self.shared),
            id: id.clone(),
        }
    }

    /// Whether a turn is in progress on `id`.
    #[must_use]
    pub fn in_turn(&self, id: &ProviderId) -> bool {
        lock(&self.shared.uses).get(id).is_some_and(|u| u.turns > 0)
    }

    #[must_use]
    pub fn last_used(&self, id: &ProviderId) -> Option<Instant> {
        lock(&self.shared.uses).get(id).and_then(|u| u.last)
    }

    /// One decision at a time: an account that just got its room must count for the next turn.
    pub async fn deciding(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.deciding.lock().await
    }

    /// Changes whenever a turn ends.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<()> {
        self.shared.changed.subscribe()
    }

    /// The right to take `id` offline once it is free; `None` while someone holds it.
    #[must_use]
    pub fn retire(&self, id: &ProviderId) -> Option<Retirement> {
        lock(&self.shared.retiring)
            .insert(id.clone())
            .then(|| Retirement {
                shared: Arc::clone(&self.shared),
                id: id.clone(),
            })
    }
}
