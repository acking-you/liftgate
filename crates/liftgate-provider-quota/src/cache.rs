//! Single-flight TTL cache so dashboard polls never spawn one CLI per viewer.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_resource_budget::{self as budget, Permit, WorkerPermit};
use liftgate_types::quota::{QuotaFailure, QuotaFailureKind, QuotaSnapshot};
use tokio::sync::{Semaphore, watch};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use crate::{
    error::QuotaError,
    probe::{LoginSeen, ProbeLogin, QuotaDriver, QuotaProbe, QuotaSource, read_quota_until},
};

/// Good answers and lasting failures (not installed, signed out, unsupported) stay fresh this
/// long.
const TTL: Duration = Duration::from_secs(60);
/// Transient failures (timeouts, upstream errors) are retried sooner.
const ERROR_TTL: Duration = Duration::from_secs(15);
/// A forced refresh still takes an answer, or joins a read, younger than this, so repeated
/// clicks (or a page hammering `?refresh=1`) cannot spawn a CLI per request.
const MIN_REFRESH: Duration = Duration::from_secs(5);
/// How long past its deadline a caller still waits, so a read ending at that same deadline
/// answers it (with the last good answer, when it has one) rather than a bare timeout.
const ANSWER_GRACE: Duration = Duration::from_secs(1);
/// Answers kept per provider, one per probe (a profile edited back and forth).
const MAX_ENTRIES: usize = 4;
const _: () = assert!(
    MIN_REFRESH.as_secs() < ERROR_TTL.as_secs() && ERROR_TTL.as_secs() <= TTL.as_secs(),
    "forced refreshes must be throttled below the shortest TTL, and a transient failure must not outlive a good answer"
);

/// True when a failure should be retried sooner than a good answer is refreshed, and does not
/// invalidate the last good answer.
const fn is_transient(kind: QuotaFailureKind) -> bool {
    match kind {
        QuotaFailureKind::Timeout | QuotaFailureKind::Upstream | QuotaFailureKind::Unknown => true,
        QuotaFailureKind::NotInstalled
        | QuotaFailureKind::SignedOut
        | QuotaFailureKind::Unsupported
        | QuotaFailureKind::Malformed => false,
    }
}

/// A probe's last good answer.
#[derive(Clone, Debug)]
pub struct LastGood {
    pub snapshot: QuotaSnapshot,
    pub fetched_at_unix_ms: u64,
}

/// A failed read.
#[derive(Clone, Debug)]
pub struct QuotaFailed {
    pub failure: QuotaFailure,
    /// After a passing failure (timeout, upstream error), the last good answer of the same
    /// probe, so a hiccup does not blank what is known. Never another probe's answer, and
    /// never after a lasting failure (signed out, not installed, unsupported, malformed).
    pub last_good: Option<LastGood>,
}

/// One provider's quota answer.
#[derive(Clone, Debug)]
pub struct QuotaReading {
    pub outcome: Result<QuotaSnapshot, QuotaFailed>,
    /// When `outcome` was read.
    pub fetched_at_unix_ms: u64,
    /// Served from the cache rather than read for this request.
    pub cached: bool,
}

struct Entry {
    /// Hash of the source and probe that produced the answer.
    fingerprint: u64,
    /// When the read behind the answer started its CLI: the answer is at least this fresh.
    fetched_at: Instant,
    reading: QuotaReading,
}

impl Entry {
    fn last_good(&self) -> Option<LastGood> {
        match &self.reading.outcome {
            Ok(snapshot) => Some(LastGood {
                snapshot: snapshot.clone(),
                fetched_at_unix_ms: self.reading.fetched_at_unix_ms,
            }),
            Err(failed) => failed.last_good.clone(),
        }
    }
}

/// What one read produced: its answer, and what its CLI said about the login on the way.
struct Fetched {
    result: Result<QuotaSnapshot, QuotaFailure>,
    login: LoginSeen,
}

impl From<Result<QuotaSnapshot, QuotaFailure>> for Fetched {
    fn from(result: Result<QuotaSnapshot, QuotaFailure>) -> Self {
        Self {
            result,
            login: LoginSeen::Unseen,
        }
    }
}

impl From<Result<QuotaSnapshot, QuotaError>> for Fetched {
    fn from(result: Result<QuotaSnapshot, QuotaError>) -> Self {
        result.map_err(cli_failure).into()
    }
}

/// What the dashboard shows of a CLI read's error; the cause goes to the log.
fn cli_failure(err: QuotaError) -> QuotaFailure {
    let failure = err.to_failure();
    tracing::warn!(kind = ?failure.kind, error = ?err, "provider quota read failed");
    failure
}

/// A read queued or in progress, shared by the callers of its probe.
struct Inflight {
    id: u64,
    fingerprint: u64,
    /// When it started its CLI; `None` while it waits for the permit.
    started: Option<Instant>,
    done: watch::Receiver<Option<QuotaReading>>,
}

struct Slot {
    /// Bumped when a provider signs in or is removed: reads for the previous account
    /// answer their own callers but store nothing for one added back under the same id.
    generation: u64,
    /// The newest answer of each probe read lately, oldest first.
    entries: VecDeque<Entry>,
    /// Reads queued or in progress, each answering the callers of its own probe.
    reads: Vec<Inflight>,
    /// One CLI per provider: a read holds it from before its CLI starts until after the CLI
    /// was killed, so a read for a changed profile queues behind the running one. Reads of one
    /// probe therefore store in the order they started.
    permit: Arc<Semaphore>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            generation: 0,
            entries: VecDeque::new(),
            reads: Vec::new(),
            permit: Arc::new(Semaphore::new(1)),
        }
    }
}

impl Slot {
    fn invalidate(&mut self) {
        self.entries.clear();
        self.reads.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    fn entry(&self, fingerprint: u64) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.fingerprint == fingerprint)
    }

    fn put(&mut self, entry: Entry) {
        self.entries
            .retain(|old| old.fingerprint != entry.fingerprint);
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// The probe's answer while it is fresh: a forced read takes only one younger than
    /// [`MIN_REFRESH`].
    fn fresh(&self, fingerprint: u64, force: bool) -> Option<QuotaReading> {
        let entry = self.entry(fingerprint)?;
        let max_age = match &entry.reading.outcome {
            _ if force => MIN_REFRESH,
            Err(failed) if is_transient(failed.failure.kind) => ERROR_TTL,
            Ok(_) | Err(_) => TTL,
        };
        (entry.fetched_at.elapsed() < max_age).then(|| QuotaReading {
            cached: true,
            ..entry.reading.clone()
        })
    }
}

/// How long a reported quota whose refusal named no end still counts for routing.
pub const OBSERVED_UNTIMED_MS: u64 = 10 * 60 * 1_000;

/// Per-provider slots. A plain mutex: it is never held across an `.await`.
type Slots = Arc<Mutex<HashMap<String, Slot>>>;

fn lock(slots: &Slots) -> MutexGuard<'_, HashMap<String, Slot>> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Per-provider cache; concurrent readers of one probe share a single read.
///
/// Reads run on the cache's own tasks rather than the caller's, so a caller that goes away (a
/// closed tab, a dropped request) neither kills the CLI halfway nor lets the next caller start a
/// second one. A provider never runs two CLIs at once: a read for a changed profile queues
/// behind the running one, and its deadline counts the time in the queue. Each probe keeps its
/// own newest answer, which ages from when its read started the CLI. Dropping the cache stops
/// every read.
pub struct QuotaCache {
    slots: Slots,
    /// Quota providers reported on their own ([`crate::observed`]), newest per provider.
    observed: Mutex<HashMap<String, LastGood>>,
    next_read: AtomicU64,
    reads: TaskTracker,
    stop: CancellationToken,
    _stop_on_drop: DropGuard,
}

impl Default for QuotaCache {
    fn default() -> Self {
        let stop = CancellationToken::new();
        Self {
            slots: Slots::default(),
            observed: Mutex::default(),
            next_read: AtomicU64::new(0),
            reads: TaskTracker::new(),
            _stop_on_drop: stop.clone().drop_guard(),
            stop,
        }
    }
}

impl QuotaCache {
    /// Forgets providers `keep` rejects (removed from `providers.json`): their answers, and
    /// their reads, which still answer their own callers but can no longer be joined or store
    /// anything. A provider with a read still running or queued keeps only its permit until the
    /// read is over, so one removed and added back still never runs two CLIs.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|provider_id, _| keep(provider_id));
        lock(&self.slots).retain(|provider_id, slot| {
            if keep(provider_id) {
                return true;
            }
            slot.invalidate();
            // Every read task holds a clone of its slot's permit until it ends; a slot dropped
            // here has no read left that could store into a new one.
            Arc::strong_count(&slot.permit) > 1
        });
    }

    /// A successful CLI sign-in may change the account without changing any
    /// launch options. Keep the pending reader's permit but retire its answer.
    /// Call this only for configured instances.
    pub fn signed_in(&self, provider_id: &str) {
        self.observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(provider_id);
        lock(&self.slots)
            .entry(provider_id.to_owned())
            .or_default()
            .invalidate();
    }

    /// Match a result to the account that started the read. Zero is the
    /// process's initial sign-in, including providers with no quota reads.
    #[must_use]
    pub fn generation(&self, provider_id: &str) -> u64 {
        lock(&self.slots)
            .get(provider_id)
            .map_or(0, |slot| slot.generation)
    }

    /// The newest good answer of any of `provider_id`'s probes, without starting or waiting
    /// for a read: what routing ranks instances by plan quota with.
    /// A quota the provider reported on its own counts until the refusal it came with ends, or
    /// for ten minutes when the refusal named no end, and only for what it says of the whole
    /// instance ([`crate::observed::account_wide`]).
    #[must_use]
    pub fn latest(&self, provider_id: &str) -> Option<LastGood> {
        let now = unix_now_ms();
        // Projected first, so a model's later reset never keeps an ended account-wide one alive.
        let observed = self
            .observed(provider_id)
            .and_then(|good| {
                crate::observed::account_wide(&good.snapshot).map(|snapshot| LastGood {
                    snapshot,
                    fetched_at_unix_ms: good.fetched_at_unix_ms,
                })
            })
            .filter(|good| {
                crate::observed::refusal_ends_at(&good.snapshot)
                    .unwrap_or_else(|| good.fetched_at_unix_ms.saturating_add(OBSERVED_UNTIMED_MS))
                    > now
            });
        let slots = lock(&self.slots);
        slots
            .get(provider_id)
            .into_iter()
            .flat_map(|slot| slot.entries.iter().filter_map(Entry::last_good))
            .chain(observed)
            .max_by_key(|good| good.fetched_at_unix_ms)
    }

    /// Keeps a quota `provider_id` reported on its own at `at_unix_ms` (a refused request),
    /// replacing the one before.
    pub fn observe(&self, provider_id: &str, snapshot: QuotaSnapshot, at_unix_ms: u64) {
        self.observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                provider_id.to_owned(),
                LastGood {
                    snapshot,
                    fetched_at_unix_ms: at_unix_ms,
                },
            );
    }

    /// A CLI status line can report either window independently. Merge
    /// under the same lock as account invalidation and other PTY updates.
    pub fn observe_claude(&self, provider_id: &str, mut snapshot: QuotaSnapshot, at: u64) {
        use liftgate_types::quota::MeterStatus::Exhausted;
        let mut seen = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        let now = unix_now_ms();
        let mut fetched = at;
        if let Some(previous) = seen.get(provider_id)
            && let [old] = previous.snapshot.groups.as_slice()
            && let [new] = snapshot.groups.as_mut_slice()
            && old.id == new.id
        {
            fetched = fetched.max(previous.fetched_at_unix_ms);
            for m in old
                .meters
                .iter()
                .filter(|m| m.resets_at_unix_ms.is_some_and(|t| t > now))
            {
                match new.meters.iter_mut().find(|n| n.id == m.id) {
                    None => new.meters.push(m.clone()),
                    Some(n)
                        if (m.status == Exhausted
                            && (n.status != Exhausted
                                || m.resets_at_unix_ms > n.resets_at_unix_ms))
                            || (n.status != Exhausted && at < previous.fetched_at_unix_ms) =>
                    {
                        *n = m.clone()
                    }
                    Some(_) => {}
                }
            }
            snapshot.blocked = new.meters.iter().any(|m| m.status == Exhausted);
        }
        seen.insert(
            provider_id.to_owned(),
            LastGood {
                snapshot,
                fetched_at_unix_ms: fetched,
            },
        );
    }

    /// The last quota `provider_id` reported on its own, at any age.
    #[must_use]
    pub fn observed(&self, provider_id: &str) -> Option<LastGood> {
        let mut seen = self
            .observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(provider_id)
            .cloned()?;
        if let [group] = seen.snapshot.groups.as_mut_slice()
            && group.id == "claude-subscription"
        {
            let now = unix_now_ms();
            // The dashboard keeps each dated status-line reading up to
            // its own reset. Routing still projects only live refusals.
            group
                .meters
                .retain(|m| m.resets_at_unix_ms.is_some_and(|t| t > now));
            if group.meters.is_empty() {
                return None;
            }
            seen.snapshot.blocked = group
                .meters
                .iter()
                .any(|m| m.status == liftgate_types::quota::MeterStatus::Exhausted);
        }
        Some(seen)
    }

    /// Last completed answer for exactly this probe, even while a replacement is running.
    /// A cache-only dashboard poll never starts a CLI or waits for one.
    pub fn cached<S: Hash>(
        &self,
        id: &str,
        source: &S,
        probe: &QuotaProbe,
    ) -> Option<PendingQuota> {
        self.cached_by_fingerprint(id, fingerprint(source, probe))
    }

    /// Last completed answer for an external quota probe keyed by `key`, even while a
    /// replacement is running. Pairs with [`QuotaCache::begin_external`].
    pub fn cached_for<K: Hash>(&self, id: &str, key: &K) -> Option<PendingQuota> {
        self.cached_by_fingerprint(id, fingerprint_key(key))
    }

    fn cached_by_fingerprint(&self, id: &str, key: u64) -> Option<PendingQuota> {
        let slots = lock(&self.slots);
        let entry = slots.get(id)?.entry(key)?;
        Some(PendingQuota {
            answer: Answer::Ready(QuotaReading {
                cached: true,
                ..entry.reading.clone()
            }),
        })
    }

    /// Hands `provider_id`'s quota read to the cache now, without waiting: a fresh cached answer
    /// while the source and probe are unchanged, a queued or running read of the same probe to
    /// join, or a new read. `force` skips the TTL: it takes only an answer, or joins only a
    /// read, that started less than 5 s ago. `deadline` bounds the read, time in the queue
    /// included, and nothing starts past it.
    pub fn begin<S>(
        &self,
        provider_id: &str,
        source: S,
        probe: QuotaProbe,
        force: bool,
        deadline: Instant,
    ) -> PendingQuota
    where
        S: QuotaSource + Hash + Send + Sync + 'static,
    {
        let fingerprint = fingerprint(&source, &probe);
        self.begin_with(
            provider_id,
            fingerprint,
            force,
            deadline,
            move || async move {
                let mut login = LoginSeen::Unseen;
                let result = read_quota_until(&source, &probe, deadline, &mut login)
                    .await
                    .map_err(cli_failure);
                Fetched { result, login }
            },
        )
    }

    /// Reserve shared resources only on a cache miss. A gateway may hand
    /// off an idle worker to a CLI probe, within the original deadline.
    pub fn begin_cli(
        &self,
        provider_id: &str,
        driver: QuotaDriver,
        probe: QuotaProbe,
        force: bool,
        deadline: Instant,
        reclaim: impl Future<Output = ()> + Send + 'static,
    ) -> PendingQuota {
        if !budget::limits().quota_guard || probe.login != ProbeLogin::Cli {
            return self.begin(provider_id, driver, probe, force, deadline);
        }
        let fingerprint = fingerprint(&driver, &probe);
        self.begin_with(
            provider_id,
            fingerprint,
            force,
            deadline,
            move || async move {
                let mut login = LoginSeen::Unseen;
                let read = async {
                    let _serial = budget::worker_probe().await;
                    let _turn = Permit::try_turn().ok_or(QuotaError::ResourceBusy)?;
                    // Standalone agy usage reserves its own worker. For other
                    // providers, never retire an idle worker for a missing CLI.
                    let _slot = match driver {
                        QuotaDriver::Agy(_) => None,
                        QuotaDriver::Codex(_) | QuotaDriver::Grok(_) | QuotaDriver::Omp(_) => {
                            let slot = match WorkerPermit::try_acquire() {
                                Ok(Some(slot)) => Ok(slot),
                                Ok(None) => {
                                    crate::transport::locate(&probe, deadline).await?;
                                    reclaim.await;
                                    WorkerPermit::acquire()
                                }
                                Err(error) => Err(error),
                            };
                            Some(slot.map_err(|err| match err.kind() {
                                std::io::ErrorKind::WouldBlock => QuotaError::ResourceBusy,
                                _ => QuotaError::Io(err),
                            })?)
                        }
                    };
                    read_quota_until(&driver, &probe, deadline, &mut login).await
                };
                let result = timeout_at(deadline, read)
                    .await
                    .unwrap_or(Err(QuotaError::Timeout {
                        after: probe.limits.timeout,
                    }))
                    .map_err(cli_failure);
                Fetched { result, login }
            },
        )
    }

    /// Hands an external (non-CLI, e.g. Connect RPC) quota read for `provider_id` to the cache
    /// under the same single-flight coalescing, TTL, `last_good` retention, [`QuotaCache::latest`],
    /// and [`QuotaCache::retain`] rules as [`QuotaCache::begin`].
    ///
    /// `fetch` is invoked only when starting a new read (never on a fresh cache hit or when
    /// joining an in-flight read of the same `key`), and the returned future is bounded by
    /// `deadline`.
    pub fn begin_external<K, F, Fut>(
        &self,
        provider_id: &str,
        key: &K,
        force: bool,
        deadline: Instant,
        fetch: F,
    ) -> PendingQuota
    where
        K: Hash,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<QuotaSnapshot, QuotaFailure>> + Send + 'static,
    {
        let queued_at = Instant::now();
        self.begin_with(
            provider_id,
            fingerprint_key(key),
            force,
            deadline,
            move || {
                let fut = fetch();
                async move {
                    let after = || deadline.saturating_duration_since(queued_at);
                    match timeout_at(deadline, fut).await {
                        Ok(result) => Fetched::from(result),
                        Err(_elapsed) => Fetched::from(Err(QuotaError::Timeout { after: after() })),
                    }
                }
            },
        )
    }

    fn begin_with<F, Fut>(
        &self,
        provider_id: &str,
        fingerprint: u64,
        force: bool,
        deadline: Instant,
        fetch: F,
    ) -> PendingQuota
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output: Into<Fetched>> + Send + 'static,
    {
        let mut slots = lock(&self.slots);
        let slot = slots.entry(provider_id.to_owned()).or_default();
        if let Some(reading) = slot.fresh(fingerprint, force) {
            return PendingQuota {
                answer: Answer::Ready(reading),
            };
        }
        // A forced read never settles for one that started before its throttle window.
        let joinable = slot.reads.iter().find(|read| {
            read.fingerprint == fingerprint
                && (!force || read.started.is_none_or(|at| at.elapsed() < MIN_REFRESH))
        });
        let done = match joinable {
            Some(read) => read.done.clone(),
            None => self.start(slot, provider_id, fingerprint, deadline, fetch()),
        };
        PendingQuota {
            answer: Answer::Waiting {
                done,
                deadline,
                since: Instant::now(),
            },
        }
    }

    /// Queues a read on the cache's own task.
    fn start<Fut>(
        &self,
        slot: &mut Slot,
        provider_id: &str,
        fingerprint: u64,
        deadline: Instant,
        fetch: Fut,
    ) -> watch::Receiver<Option<QuotaReading>>
    where
        Fut: Future<Output: Into<Fetched>> + Send + 'static,
    {
        let id = self.next_read.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(None);
        slot.reads.push(Inflight {
            id,
            fingerprint,
            started: None,
            done: rx.clone(),
        });
        let permit = Arc::clone(&slot.permit);
        let finish = Finish {
            slots: Arc::clone(&self.slots),
            provider_id: provider_id.to_owned(),
            generation: slot.generation,
            id,
            fingerprint,
        };
        let stop = self.stop.clone();
        let queued_at = Instant::now();
        self.reads.spawn(async move {
            // The permit is released when this task ends, after `fetch` (and with it the CLI's
            // process group) was dropped. When `stop` fires (the cache is gone: gateway
            // shutdown), dropping `fetch` kills the CLI and `finish` clears the slot.
            let queued = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                permit = timeout_at(deadline, permit.acquire_owned()) => permit,
            };
            let permit = match queued {
                // `timeout_at` hands out a permit that turned free at the deadline too.
                Ok(Ok(permit)) if Instant::now() < deadline => Some(permit),
                Ok(Ok(_)) | Err(_) => None,
                // The slot owns the semaphore and never closes it.
                Ok(Err(_closed)) => return,
            };
            let (_permit, started, fetched) = match permit {
                Some(permit) => {
                    let started = finish.started();
                    let fetched: Fetched = tokio::select! {
                        biased;
                        () = stop.cancelled() => return,
                        fetched = fetch => fetched.into(),
                    };
                    (Some(permit), Some(started), fetched)
                }
                // Still queued at the deadline: the read times out without starting its CLI.
                None => {
                    let after = deadline.saturating_duration_since(queued_at);
                    (
                        None,
                        None,
                        Fetched::from(Err(QuotaError::Timeout { after })),
                    )
                }
            };
            let result = fetched.result;
            // Stored before callers wake, so one that refreshes right away finds it.
            tx.send_replace(Some(finish.store(result, fetched.login, started)));
        });
        rx
    }
}

/// A quota read handed to the cache ([`QuotaCache::begin`]): answered already, or waiting for a
/// read. Dropping it leaves the read running for its other callers.
pub struct PendingQuota {
    answer: Answer,
}

enum Answer {
    Ready(QuotaReading),
    /// A read of this caller's probe: started for it, or another caller's that it joined.
    Waiting {
        done: watch::Receiver<Option<QuotaReading>>,
        /// This caller's own deadline.
        deadline: Instant,
        since: Instant,
    },
}

impl PendingQuota {
    /// The answer. Every caller gives up a second past its own deadline, even if the read it
    /// waits for is stuck; the read goes on for the rest.
    pub async fn wait(self) -> QuotaReading {
        match self.answer {
            Answer::Ready(reading) => reading,
            Answer::Waiting {
                done,
                deadline,
                since,
            } => timeout_at(deadline + ANSWER_GRACE, finished(done))
                .await
                .unwrap_or_else(|_elapsed| {
                    failed(QuotaError::Timeout {
                        after: deadline.saturating_duration_since(since),
                    })
                }),
        }
    }
}

/// The answer of a read. Cancel-safe: a caller dropped here leaves the read running.
async fn finished(mut done: watch::Receiver<Option<QuotaReading>>) -> QuotaReading {
    let answer = done
        .wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|value| (*value).clone());
    // Only a dropped cache (gateway shutdown) ends a read without an answer.
    answer.unwrap_or_else(|| failed(QuotaError::Stopped))
}

/// A failure of this caller's own, with no earlier answer standing in.
fn failed(err: QuotaError) -> QuotaReading {
    QuotaReading {
        outcome: Err(QuotaFailed {
            failure: err.to_failure(),
            last_good: None,
        }),
        fetched_at_unix_ms: unix_now_ms(),
        cached: false,
    }
}

/// Owned by a read task: stores its answer, and clears the in-flight mark however the task
/// ends (finished, cancelled or panicked), so a dead read never blocks its provider.
struct Finish {
    slots: Slots,
    provider_id: String,
    /// The provider's generation when the read was queued.
    generation: u64,
    id: u64,
    fingerprint: u64,
}

impl Finish {
    /// Marks the read as started (its CLI is about to run) and returns when.
    fn started(&self) -> Instant {
        let now = Instant::now();
        if let Some(read) = lock(&self.slots)
            .get_mut(&self.provider_id)
            .and_then(|slot| slot.reads.iter_mut().find(|read| read.id == self.id))
        {
            read.started = Some(now);
        }
        now
    }

    /// Builds the reading for this read's callers, dated when its CLI started, and stores it as
    /// its probe's answer. A passing failure keeps the probe's last good answer. Any other
    /// failure (a lasting one, or one after the CLI named a login it could not pin to that
    /// answer) replaces it, so neither a cache hit nor a later failure brings it back. A read
    /// that never started its CLI (it timed out in the queue) stores nothing, and neither does
    /// a read of a provider removed since it was queued.
    fn store(
        &self,
        result: Result<QuotaSnapshot, QuotaFailure>,
        login: LoginSeen,
        started: Option<Instant>,
    ) -> QuotaReading {
        let mut slots = lock(&self.slots);
        let slot = slots
            .get_mut(&self.provider_id)
            .filter(|slot| slot.generation == self.generation);
        let outcome = result.map_err(|failure| {
            let keeps_last_good = is_transient(failure.kind) && login == LoginSeen::Unseen;
            let last_good = slot
                .as_deref()
                .filter(|_| keeps_last_good)
                .and_then(|slot| slot.entry(self.fingerprint))
                .and_then(Entry::last_good);
            QuotaFailed { failure, last_good }
        });
        let fetched_at = started.unwrap_or_else(Instant::now);
        let reading = QuotaReading {
            outcome,
            fetched_at_unix_ms: unix_ms_at(fetched_at),
            cached: false,
        };
        if let (Some(slot), Some(_)) = (slot, started) {
            slot.put(Entry {
                fingerprint: self.fingerprint,
                fetched_at,
                reading: reading.clone(),
            });
        }
        reading
    }
}

impl Drop for Finish {
    fn drop(&mut self) {
        if let Some(slot) = lock(&self.slots).get_mut(&self.provider_id) {
            slot.reads.retain(|read| read.id != self.id);
        }
    }
}

fn fingerprint<S: Hash>(source: &S, probe: &QuotaProbe) -> u64 {
    let mut hasher = DefaultHasher::new();
    0u8.hash(&mut hasher);
    source.hash(&mut hasher);
    probe.hash(&mut hasher);
    hasher.finish()
}

fn fingerprint_key<K: Hash>(key: &K) -> u64 {
    let mut hasher = DefaultHasher::new();
    1u8.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// `instant` (in the past) as unix ms.
fn unix_ms_at(instant: Instant) -> u64 {
    let ago = u64::try_from(instant.elapsed().as_millis()).unwrap_or(u64::MAX);
    unix_now_ms().saturating_sub(ago)
}
