use std::{
    io,
    sync::{Arc, Mutex, Weak},
};

use tokio::sync::{OwnedRwLockReadGuard, RwLock, RwLockWriteGuard};

#[cfg(target_os = "linux")]
use super::linux;
use super::{Permit, available_mib, runtime};

/// Reserve the process slot before spawning and hold it until the child exits.
#[derive(Debug)]
pub struct WorkerPermit {
    #[cfg(target_os = "linux")]
    _host: Option<std::os::unix::net::UnixDatagram>,
    _slot: Permit,
}

impl WorkerPermit {
    /// Local pressure hint for reclaiming a cached process. Only `acquire`
    /// reserves a slot and checks host-wide limits.
    #[must_use]
    pub fn at_capacity() -> bool {
        let runtime = runtime();
        runtime.report.effective.max_workers != 0 && runtime.workers.available_permits() == 0
    }

    pub fn acquire() -> io::Result<Self> {
        let busy = || {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Antigravity worker limit reached or insufficient memory to start another worker",
            )
        };
        let runtime = runtime();
        let policy = &runtime.report.effective;
        let slot = Permit::take(&runtime.workers, policy.max_workers).ok_or_else(busy)?;
        #[cfg(target_os = "linux")]
        let host = if policy.max_workers > 0 {
            Some(linux::worker_lock(policy.max_workers).map_err(|err| {
                if err.kind() == io::ErrorKind::AddrInUse {
                    busy()
                } else {
                    err
                }
            })?)
        } else {
            None
        };
        if policy.min_start_mib > 0 && available_mib().is_some_and(|mib| mib < policy.min_start_mib)
        {
            return Err(busy());
        }
        Ok(Self {
            #[cfg(target_os = "linux")]
            _host: host,
            _slot: slot,
        })
    }
}

/// Per-instance gate for capped workers. A weak reference lets the last
/// cancelled checkout release a slot that no subprocess took.
#[derive(Default)]
pub struct WorkerGate {
    pins: Arc<RwLock<()>>,
    pending: Mutex<Weak<WorkerStart>>,
}

#[derive(Debug)]
struct WorkerStart {
    slot: Mutex<Option<io::Result<WorkerPermit>>>,
}

impl WorkerGate {
    fn pending(&self) -> std::sync::MutexGuard<'_, Weak<WorkerStart>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Exclude checkouts while retiring an idle instance. Never wait on a
    /// running turn, which may itself be starting a different instance.
    pub fn try_park(&self) -> Option<RwLockWriteGuard<'_, ()>> {
        self.pins.try_write().ok()
    }

    /// Transfer the reservation to the child reaper. An independent restart
    /// or a retry after a failed launch must acquire its own slot.
    pub fn take_slot(&self) -> io::Result<WorkerPermit> {
        let start = self.pending().upgrade();
        start
            .and_then(|start| {
                start
                    .slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
            .unwrap_or_else(WorkerPermit::acquire)
    }

    fn reserve(&self) -> Arc<WorkerStart> {
        let start = Arc::new(WorkerStart {
            slot: Mutex::new(Some(WorkerPermit::acquire())),
        });
        *self.pending() = Arc::downgrade(&start);
        start
    }
}

/// Hold through the whole turn or background read. Release the instance pin
/// before admitting a new turn into the process-wide budget.
#[derive(Debug)]
#[must_use]
pub struct WorkerTurn {
    _start: Option<Arc<WorkerStart>>,
    _pin: Option<OwnedRwLockReadGuard<()>>,
    permit: Permit,
}

impl WorkerTurn {
    /// Pin before checking for idle workers. Serialize only the handoff and
    /// reservation, so different instances can handshake concurrently.
    pub async fn prepare(
        permit: Permit,
        gate: Option<&WorkerGate>,
        needs_worker: impl Fn() -> bool,
        reclaim: impl Future<Output = ()>,
    ) -> Self {
        let mut turn = Self {
            _start: None,
            _pin: None,
            permit,
        };
        let Some(gate) = gate else { return turn };
        turn._pin = Some(Arc::clone(&gate.pins).read_owned().await);
        if needs_worker() {
            let _handoff = runtime().worker_starts.lock().await;
            if needs_worker() {
                let shared = gate.pending().upgrade();
                turn._start = Some(match shared {
                    Some(start) => start,
                    None => {
                        if WorkerPermit::at_capacity() {
                            reclaim.await;
                        }
                        gate.reserve()
                    }
                });
            }
        }
        turn
    }

    #[must_use]
    pub fn permit(&self) -> &Permit {
        &self.permit
    }
}
