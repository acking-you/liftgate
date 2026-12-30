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
    /// A short release race need not send the request down the next route.
    /// Admit one cold waiter at most. Hot checkouts don't join this queue,
    /// and protected tool sessions are never evicted to service it.
    pub async fn reserve_claude_until(
        &self,
        id: &str,
        grace: Duration,
    ) -> Option<Arc<super::ClaudeLease>> {
        let mut released = self.claude_release.subscribe();
        let deadline = Instant::now() + grace;
        let first = self.reserve_claude(id).await;
        if first.is_some() || grace.is_zero() {
            return first;
        }
        let _one = self.claude_wait.try_acquire().ok()?;
        {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let parked = guard
                .entries
                .iter()
                .filter(|s| {
                    s.dialect == super::StatefulDialect::ClaudeCode
                        && s.is_suspended()
                        && s.claude_expiry.as_ref().is_none_or(|e| !e.due(deadline))
                })
                .count();
            if parked >= guard.claude_budget.global.min(self.max_sessions) {
                return None;
            }
        }
        tokio::time::timeout_at(deadline, async {
            loop {
                released.changed().await.ok()?;
                if let Some(lease) = self.reserve_claude(id).await {
                    return Some(lease);
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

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
                    if let Some(session) = &retired {
                        guard.retired.expire(session);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_one_cold_waiter_and_cancellation_releases_its_place() {
        let pool = StatefulSessionPool::default();
        pool.configure_claude(2, 60);
        let running = pool.reserve_claude("cc").await.unwrap();
        let finishing = pool.reserve_claude("cc").await.unwrap();
        {
            let first = pool.reserve_claude_until("cc", Duration::from_secs(5));
            tokio::pin!(first);
            tokio::select! {
                biased;
                _=&mut first=>panic!("full pool granted another lease"),
                ()=tokio::task::yield_now()=>{}
            }
            assert!(
                pool.reserve_claude_until("cc", Duration::from_secs(1))
                    .await
                    .is_none()
            );
        }
        let next = pool.reserve_claude_until("cc", Duration::from_secs(2));
        let (granted, ()) = tokio::join!(next, async {
            tokio::task::yield_now().await;
            drop(finishing);
        });
        assert!(granted.is_some());
        assert!(
            pool.reserve_claude_until("cc", Duration::from_millis(2))
                .await
                .is_none()
        );
        drop(running);
        assert!(pool.reserve_claude("cc").await.is_some());
    }
}
