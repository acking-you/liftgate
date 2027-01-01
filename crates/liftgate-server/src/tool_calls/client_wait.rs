//! A single release signal per Claude MCP batch. Stored rows never keep the
//! PTY, its channels, the conversation or the telemetry hub alive.
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use super::{ToolCallRoute, ToolCallStatus, store::ToolCallEntry};

/// Moves from the streaming turn into its suspended session. A cancelled
/// turn, failed check-in or eviction all release the same lease.
pub(crate) struct ClientWaitLease(pub(super) Arc<Signal>);

pub(super) struct Signal {
    released_ms: AtomicU64,
    usage: Option<Box<str>>,
}

impl ClientWaitLease {
    pub(crate) fn new(usage: Option<&str>) -> Self {
        Self(Arc::new(Signal {
            released_ms: AtomicU64::new(0),
            usage: usage
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .map(Into::into),
        }))
    }

    pub(super) fn owns(&self, entry: &ToolCallEntry) -> bool {
        entry
            .signal
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &self.0))
    }
}

impl Drop for ClientWaitLease {
    fn drop(&mut self) {
        // Eviction may run while the pool is locked. Never acquire the
        // telemetry lock, do I/O or schedule a second timer here.
        self.0.released_ms.store(
            crate::telemetry::unix_timestamp_ms().max(1),
            Ordering::Relaxed,
        );
    }
}

impl Signal {
    pub(super) fn released_ms(&self) -> Option<u64> {
        let at = self.released_ms.load(Ordering::Relaxed);
        (at != 0).then_some(at)
    }
}

/// Created only after the pool has accepted a complete, unique batch.
pub(crate) enum VerifiedWait<'a> {
    Live(&'a ClientWaitLease),
    Retired(&'a str),
}

impl VerifiedWait<'_> {
    pub(super) fn matches(&self, entry: &ToolCallEntry) -> bool {
        if entry.record.route != ToolCallRoute::ClientRoundtrip
            || entry.record.result_task_id.is_some()
        {
            return false;
        }
        match self {
            Self::Live(lease) => {
                entry.record.status == ToolCallStatus::Pending && lease.owns(entry)
            }
            Self::Retired(parent) => {
                entry.record.status == ToolCallStatus::Abandoned
                    && entry.signal.as_ref().is_some_and(|s| {
                        s.usage.as_deref() == Some(*parent) && s.released_ms().is_some()
                    })
            }
        }
    }
}
