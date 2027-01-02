//! Limits on resident Claude PTYs. Checked-out turns are deliberately
//! outside the idle queue, including while a long response is streaming.
use super::{DialectSessionHandle, PooledDialectSession, StatefulSessionPool};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::task::AbortOnDropHandle;

#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub per_instance: usize,
    pub global: usize,
    idle: Option<Duration>,
    wait: Option<Duration>,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            per_instance: 2,
            global: 4,
            idle: None,
            wait: None,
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
        self.configure_claude_timeouts(slots, idle_secs, 0);
    }

    /// Separate a parked MCP call from an ordinary idle shell. A zero
    /// wait preserves the idle override used by earlier configurations.
    pub fn configure_claude_timeouts(&self, slots: usize, idle_secs: u64, wait_secs: u64) {
        let mut budget = Budget {
            idle: (idle_secs > 0).then(|| Duration::from_secs(idle_secs)),
            wait: (wait_secs > 0).then(|| Duration::from_secs(wait_secs)),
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

    /// The same bound used by the PTY timer, including per-deployment overrides.
    #[must_use]
    pub fn claude_tool_wait(&self) -> Duration {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .claude_budget
            .tool_wait(self.idle_ttl)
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
    fn tool_wait(self, idle_ttl: Duration) -> Duration {
        self.wait
            .or(self.idle)
            .unwrap_or(idle_ttl)
            .min(idle_ttl)
            .min(liftgate_claude_tui::CLIENT_TOOL_TTL)
    }

    pub fn schedule(
        self,
        pool: &StatefulSessionPool,
        session: &PooledDialectSession,
    ) -> Option<Expiry> {
        // A suspended channel has a hard MCP deadline even when there is no
        // idle override. Release it on time without relying on another checkout.
        let delay = if session.is_suspended() {
            self.tool_wait(pool.idle_ttl)
        } else {
            self.idle?.min(pool.idle_ttl)
        };
        let deadline = Instant::now().checked_add(delay)?;
        let DialectSessionHandle::ClaudeCode { bridge_closed, .. } = &session.handle else {
            return None;
        };
        let closed = bridge_closed.clone();
        let inner = Arc::downgrade(&pool.inner);
        let slot = session.slot_id;
        let timer = tokio::spawn(async move {
            // End a parked wait when the bridge dies even with no traffic.
            // A disconnect must never mint an expired-tool recovery proof.
            tokio::select! {
                () = tokio::time::sleep_until(deadline) => {},
                () = closed.cancelled() => {},
            }
            if let Some(inner) = inner.upgrade() {
                let mut guard = inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // A checkout removes the entry. A later check-in may use a
                // shorter idle override. Match this exact parking deadline.
                if let Some(index) = guard.entries.iter().position(|e| {
                    e.slot_id == slot
                        && e.claude_expiry
                            .as_ref()
                            .is_some_and(|expiry| expiry.deadline == deadline)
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
        assert_eq!(pool.claude_tool_wait(), Duration::from_secs(60));
        pool.configure_claude_timeouts(2, 60, 150);
        assert_eq!(pool.claude_tool_wait(), Duration::from_secs(150));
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
