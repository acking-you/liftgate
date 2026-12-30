//! Limits on resident Claude PTYs. Checked-out turns are deliberately
//! outside the idle queue, including while a long response is streaming.
use super::{PooledDialectSession, StatefulSessionPool};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::task::AbortOnDropHandle;

#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub per_instance: usize,
    pub global: usize,
    idle: Option<Duration>,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            per_instance: 2,
            global: 4,
            idle: None,
        }
    }
}

impl StatefulSessionPool {
    /// Only explicit resource overrides opt in to different PTY residency.
    /// Worker and turn semaphores still apply independently.
    pub fn configure_claude(&self, slots: usize, idle_secs: u64) {
        let mut budget = Budget {
            idle: (idle_secs > 0).then(|| Duration::from_secs(idle_secs)),
            ..Budget::default()
        };
        if slots > 0 {
            budget.per_instance = slots.min(self.max_sessions);
            budget.global = budget.per_instance;
        }
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .claude_budget = budget;
    }
}

pub(super) struct Expiry {
    deadline: Instant,
    _timer: AbortOnDropHandle<()>,
}

impl Expiry {
    pub fn due(&self, now: Instant) -> bool {
        now >= self.deadline
    }
}

impl Budget {
    pub fn schedule(
        self,
        pool: &StatefulSessionPool,
        session: &PooledDialectSession,
    ) -> Option<Expiry> {
        let mut delay = self.idle?.min(pool.idle_ttl);
        if session.is_suspended() {
            delay = delay.min(liftgate_claude_tui::CLIENT_TOOL_TTL);
        }
        let deadline = Instant::now().checked_add(delay)?;
        let inner = Arc::downgrade(&pool.inner);
        let slot = session.slot_id;
        let timer = tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(inner) = inner.upgrade() {
                let mut guard = inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // A checkout removes the entry, and a new check-in has a later
                // deadline. An old timer can never cancel the new turn.
                if let Some(index) = guard.entries.iter().position(|e| {
                    e.slot_id == slot
                        && e.claude_expiry
                            .as_ref()
                            .is_some_and(|expiry| expiry.due(deadline))
                }) {
                    let retired = guard.entries.remove(index);
                    drop(guard);
                    drop(retired);
                }
            }
        });
        Some(Expiry {
            deadline,
            _timer: AbortOnDropHandle::new(timer),
        })
    }
}
