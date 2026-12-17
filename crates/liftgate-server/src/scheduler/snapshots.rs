//! Coalesce two cumulative JSON snapshots during bursts. Each owner still
//! orders its own writes, including invalidations which must bypass the timer.
use super::{Arc, Duration, Instant, Notify};
use crate::{session_pool::SessionPool, telemetry::TelemetryHub};
use tokio::{sync::oneshot, task::JoinHandle};

/// Stored inside the same lock as the data. Only a dirty bit crosses turns.
/// A single notification covers all changes before the worker takes the lock.
#[derive(Default)]
pub(crate) struct PendingSnapshot {
    wake: Option<Arc<Notify>>,
    dirty: bool,
}

impl PendingSnapshot {
    pub(crate) fn set_wake(&mut self, wake: Option<Arc<Notify>>) {
        self.wake = wake;
    }

    pub(crate) fn defer(&mut self) -> bool {
        let Some(wake) = &self.wake else {
            return false;
        };
        if !self.dirty {
            self.dirty = true;
            wake.notify_one();
        }
        true
    }

    pub(crate) fn take(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
}

/// One demand-driven writer per gateway. Idle gateways have no timer.
#[must_use]
pub struct SnapshotWorker {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl SnapshotWorker {
    /// Start before accepting requests. A zero interval retains direct writes.
    pub fn start(
        pool: Arc<SessionPool>,
        hub: Arc<TelemetryHub>,
        interval: Duration,
    ) -> Option<Self> {
        if interval.is_zero() {
            return None;
        }
        let wake = Arc::new(Notify::new());
        pool.set_snapshot_wake(Some(Arc::clone(&wake)));
        hub.set_snapshot_wake(Some(Arc::clone(&wake)));
        let (stop, mut stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut next = Instant::now();
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stopped => break,
                    () = async {
                        wake.notified().await;
                        if next > Instant::now() {
                            tokio::time::sleep_until(next).await;
                        }
                    } => {}
                }
                next = Instant::now() + interval;
                flush(Arc::clone(&pool), Arc::clone(&hub)).await;
            }
            pool.set_snapshot_wake(None);
            hub.set_snapshot_wake(None);
            flush(pool, hub).await;
        });
        Some(Self { stop, task })
    }

    /// Bypass the interval and finish pending work after HTTP drain.
    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        if let Err(error) = self.task.await {
            tracing::warn!(?error, "snapshot worker stopped unexpectedly");
        }
    }
}

async fn flush(pool: Arc<SessionPool>, hub: Arc<TelemetryHub>) {
    if let Err(error) = tokio::task::spawn_blocking(move || {
        pool.stage_pending_resumable();
        hub.flush_pending_cache();
    })
    .await
    {
        tracing::warn!(?error, "snapshot task failed");
    }
}
