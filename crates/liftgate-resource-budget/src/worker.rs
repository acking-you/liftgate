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
    /// A missing slot is the only recoverable contention signal. A memory
    /// refusal or an OS error must never cause an idle account to be evicted.
    pub fn try_acquire() -> io::Result<Option<Self>> {
        let runtime = runtime();
        let policy = &runtime.report.effective;
        let Some(slot) = Permit::take(&runtime.workers, policy.max_workers) else {
            return Ok(None);
        };
        #[cfg(target_os = "linux")]
        let host = if policy.max_workers > 0 {
            match linux::worker_lock(policy.max_workers) {
                Ok(lock) => Some(lock),
                Err(err) if err.kind() == io::ErrorKind::AddrInUse => return Ok(None),
                Err(err) => return Err(err),
            }
        } else {
            None
        };
        if policy.min_start_mib > 0 && available_mib().is_some_and(|mib| mib < policy.min_start_mib)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "insufficient memory to start another Antigravity worker",
            ));
        }
        Ok(Some(Self {
            #[cfg(target_os = "linux")]
            _host: host,
            _slot: slot,
        }))
    }

    pub fn acquire() -> io::Result<Self> {
        Self::try_acquire()?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Antigravity worker limit reached",
            )
        })
    }

    /// The local semaphore can have space while another gateway holds the
    /// last shared Linux slot. Try the actual reservation before reclaiming,
    /// and retry just once even if a competing process wins the freed slot.
    pub async fn acquire_or_reclaim(reclaim: impl Future<Output = ()>) -> io::Result<Self> {
        if let Some(slot) = Self::try_acquire()? {
            return Ok(slot);
        }
        reclaim.await;
        Self::acquire()
    }
}

/// Per-instance gate between turns and the end of an idle worker. A weak reference
/// lets the last cancelled checkout release a slot that no subprocess took.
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

    fn reserve(&self, slot: io::Result<WorkerPermit>) -> Arc<WorkerStart> {
        let start = Arc::new(WorkerStart {
            slot: Mutex::new(Some(slot)),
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
                    None => gate.reserve(WorkerPermit::acquire_or_reclaim(reclaim).await),
                });
            }
        }
        turn
    }

    #[must_use]
    pub fn permit(&self) -> &Permit {
        &self.permit
    }

    /// Release this worker's pin and startup reservation while retaining
    /// admission for the same turn on a different worker.
    #[must_use]
    pub fn into_permit(self) -> Permit {
        self.permit
    }
}
