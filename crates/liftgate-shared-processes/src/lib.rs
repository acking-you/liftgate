//! CLI processes that run many conversations at once.
//!
//! A process does not take new sessions forever: what changed outside Liftgate has to reach the
//! next conversation, and a CLI does not give back all the memory of a closed one. [`Shift`] says
//! when another process takes over. The open sessions stay where they are, [`OpenSessions`] knows
//! in which process, and a process that takes no more of them ends with its last one.
//!
//! How a process starts and ends is the caller's business.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::hash::Hash;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

/// How long a process takes new sessions. A sign-in or setting that changed outside Liftgate
/// reaches the conversations that start after that.
pub const TAKES_SESSIONS_FOR: Duration = Duration::from_secs(30 * 60);
/// How long a process is kept when no other one could start in its place, or when it has only
/// just started and its sign-in is refused.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// Size and time of a program file: an updated CLI is another program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program(Option<(u64, SystemTime)>);

impl Program {
    #[must_use]
    pub fn at(path: &Path) -> Self {
        let seen = std::fs::metadata(path)
            .and_then(|file| Ok((file.len(), file.modified()?)))
            .ok();
        Self(seen)
    }
}

/// How urgently another process has to take over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// The account has changed. The next session may not open in this process, and the idle ones
    /// may not go on in it.
    Now,
    /// As soon as another process can start. Until then this one goes on.
    Soon,
}

/// The time in which a process takes new sessions.
#[derive(Debug)]
pub struct Shift {
    began: Instant,
    program: Program,
    account_changed: AtomicBool,
    refused: AtomicBool,
    kept_at: Mutex<Option<Instant>>,
}

impl Shift {
    #[must_use]
    pub fn of(program: &Path) -> Self {
        Self {
            began: Instant::now(),
            program: Program::at(program),
            account_changed: AtomicBool::new(false),
            refused: AtomicBool::new(false),
            kept_at: Mutex::default(),
        }
    }

    /// Another account signed in where the process got its own from.
    pub fn account_changed(&self) {
        self.account_changed.store(true, Ordering::Release);
    }

    /// The process was refused as signed out. Someone may have signed in again since it started.
    pub fn sign_in_refused(&self) {
        if self.began.elapsed() >= TRY_AGAIN_AFTER {
            self.refused.store(true, Ordering::Release);
        }
    }

    /// No other process could start, so this one goes on for a while.
    pub fn keep(&self) {
        *self.kept_at.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }

    /// Only whether the account has changed, for a process that the other reasons do not concern.
    #[must_use]
    pub fn account_due(&self) -> Option<Due> {
        self.account_changed
            .load(Ordering::Acquire)
            .then_some(Due::Now)
    }

    /// Whether the shift is over, given the program that is installed now. `is_full` is asked last:
    /// whether the process has grown too large.
    pub fn due(&self, program: Program, is_full: impl FnOnce() -> bool) -> Option<Due> {
        if let Some(now) = self.account_due() {
            return Some(now);
        }
        let kept_at = *self.kept_at.lock().unwrap_or_else(PoisonError::into_inner);
        let over = kept_at.is_none_or(|at| at.elapsed() >= TRY_AGAIN_AFTER)
            && (self.refused.load(Ordering::Acquire)
                || self.began.elapsed() >= TAKES_SESSIONS_FOR
                || self.program != program
                || is_full());
        over.then_some(Due::Soon)
    }
}

/// The process of each open session. It holds the process, so one that nothing else holds ends
/// with its last session.
#[derive(Debug)]
pub struct OpenSessions<Id, P> {
    /// Every process that may still run, in the order of their start.
    processes: Vec<Weak<P>>,
    sessions: HashMap<Id, Arc<P>>,
}

impl<Id, P> Default for OpenSessions<Id, P> {
    fn default() -> Self {
        Self {
            processes: Vec::new(),
            sessions: HashMap::new(),
        }
    }
}

impl<Id: Eq + Hash, P> OpenSessions<Id, P> {
    /// Another process takes the new sessions now. Forgets the sessions of those that `ended`.
    pub fn started(&mut self, process: &Arc<P>, ended: impl Fn(&P) -> bool) {
        self.sessions.retain(|_, process| !ended(process));
        self.processes.retain(|process| process.strong_count() > 0);
        self.processes.push(Arc::downgrade(process));
    }

    pub fn opened(&mut self, session: Id, process: &Arc<P>) {
        self.sessions.insert(session, Arc::clone(process));
    }

    /// Forgets a session and returns its process, for the caller to close it there.
    pub fn closed(&mut self, session: &Id) -> Option<Arc<P>> {
        self.sessions.remove(session)
    }

    #[must_use]
    pub fn process_of(&self, session: &Id) -> Option<&Arc<P>> {
        self.sessions.get(session)
    }

    /// The processes that something holds, in the order of their start.
    pub fn processes(&self) -> impl DoubleEndedIterator<Item = Arc<P>> {
        self.processes.iter().filter_map(Weak::upgrade)
    }

    /// Whether `process` has more than `newer` younger ones.
    #[must_use]
    pub fn is_behind(&self, process: &Arc<P>, newer: usize) -> bool {
        self.processes()
            .rev()
            .position(|other| Arc::ptr_eq(&other, process))
            .is_some_and(|younger| younger > newer)
    }

    /// Forgets everything and returns the processes that were left, for the caller to end them.
    pub fn take_all(&mut self) -> Vec<Arc<P>> {
        let left = self.processes().collect();
        self.sessions.clear();
        self.processes.clear();
        left
    }
}
