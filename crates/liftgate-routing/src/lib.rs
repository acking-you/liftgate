//! The routing coordinator.
//!
//! For each request [`Routing::route`] picks the graph (an explicit instance or `route:<id>`,
//! else the session's tuned graph, the graph the session was moved to, its harness's binding or
//! the global default) and plans it; the gateway reports how each attempt went, and the session
//! keeps its place and a trace is kept. Rules change only through changesets: edits apply to a
//! draft, and only [`Routing::commit`] makes them live. A request already running keeps the
//! snapshot it started with; an existing session moves to a new commit at its next user turn
//! unless the commit asks otherwise. Synchronous, no HTTP: the gateway calls it, and has it write
//! the session file ([`Routing::flush_sessions`]) off its async workers.

#![forbid(unsafe_code)]

mod changeset;
mod events;
mod request;
mod views;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use liftgate_route_graph::{
    CompiledGraph, ErrorClass, InstanceDirectory, RouteGraph, RouteId, RouteTrace, RoutingConfig,
    TraceStep,
};
use liftgate_route_orchestrator::Health;
use liftgate_routing_store::RoutingStore;
use liftgate_session_registry::SessionRegistry;
use liftgate_types::provider::ProviderId;
use liftgate_types::telemetry::SpillEvent;

pub use changeset::{
    Apply, ChangesetSummary, ChangesetView, CommitOptions, CommitOutcome, Conflict, DraftDiff,
    ManageError, RevisionDiff, SaveAs, Scope, SessionDraftView, SimulateFailure, SimulateInput,
    Submission,
};
pub use events::{
    ChangesetChange, EventListener, MAX_SESSION_NOTES, NoteKind, RoutingEvent, SessionNote,
};
pub use liftgate_route_orchestrator::{
    Cooldown, Failure, NoRoute, OnlineLimit, OnlineMember, Pick,
};
pub use liftgate_routing_store::{
    AgentCommits, Author, AuthorKind, CommitRecord, FragmentError, MAX_FRAGMENTS, RoutingSettings,
    SavedFragment, StoreError, valid_fragment_name,
};
pub use liftgate_session_registry::{LastRoute, SessionId, StoredSessions};
pub use request::{Remember, RouteError, RouteRequest, Routed, SessionOutcome, Target};
pub use views::{
    BoundMember, CatalogModel, CatalogServe, FailureStats, GraphCatalog, GraphSummary, HarnessInfo,
    Overview, PendingView, SessionFilter, SessionView, TraceFilter,
};

/// Traces kept, the newest.
pub const MAX_TRACES: usize = 2_048;
/// The newest earlier configurations, always kept.
pub const MAX_SNAPSHOTS: usize = 8;
/// Earlier configurations kept at most: beyond the newest, the ones sessions that have not
/// reached their next user turn still route by.
pub const MAX_KEPT_SNAPSHOTS: usize = 64;
/// Config changesets open at once.
pub const MAX_CONFIG_CHANGESETS: usize = 32;
/// A draft untouched this long is dropped (7 days).
pub const CHANGESET_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
/// A session counts as active this long after its last request.
pub const ACTIVE_WINDOW_MS: u64 = 60_000;
/// Where sessions are kept, under the state root.
pub const SESSIONS_FILE: &str = "session-affinity.json";
/// Where the cooldowns that wait for a plan quota are kept, under the state root.
pub const QUOTA_COOLDOWNS_FILE: &str = "quota-cooldowns.json";
/// More than the most cooldowns kept at once take up.
const MAX_QUOTA_COOLDOWNS_BYTES: u64 = 4 * 1024 * 1024;

/// One configuration and its compiled graphs.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    pub(crate) config: Arc<RoutingConfig>,
    pub(crate) compiled: Arc<BTreeMap<RouteId, Arc<CompiledGraph>>>,
    /// Its commit asked sessions to switch at their next request.
    pub(crate) immediate: bool,
}

#[derive(Debug)]
pub(crate) struct Live {
    pub(crate) current: Snapshot,
    pub(crate) older: VecDeque<Snapshot>,
    pub(crate) history: Vec<CommitRecord>,
    /// The instances and preferred instance the graphs were compiled for.
    pub(crate) compiled_for: (Vec<ProviderId>, Option<ProviderId>),
}

/// The routing coordinator; one per gateway.
#[derive(Debug)]
pub struct Routing {
    pub(crate) store: RoutingStore,
    pub(crate) live: RwLock<Live>,
    pub(crate) sessions: SessionRegistry,
    pub(crate) health: Health,
    /// Where the quota cooldowns go, and what was last written there.
    quota_cooldowns: Option<Mutex<SavedCooldowns>>,
    traces: Mutex<TraceLog>,
    pub(crate) changesets: Mutex<BTreeMap<String, changeset::Entry>>,
    pub(crate) singles: Mutex<HashMap<ProviderId, Arc<CompiledGraph>>>,
    pub(crate) load_error: Option<String>,
    pub(crate) settings: RwLock<RoutingSettings>,
    /// Why `settings.json` could not be read; settings are not written until it is fixed.
    pub(crate) settings_error: Option<String>,
    pub(crate) fragments: Mutex<Vec<SavedFragment>>,
    /// Why `fragments.json` could not be read; the library is not written until it is fixed.
    pub(crate) fragments_error: Option<String>,
    pub(crate) events: Mutex<events::EventSink>,
    pub(crate) notes:
        Mutex<HashMap<liftgate_session_registry::SessionId, VecDeque<events::SessionNote>>>,
    /// When each instance last proved its sign-in, as last seen: a newer proof lifts its
    /// `auth_failed` cooldown.
    verified: Mutex<HashMap<ProviderId, u64>>,
    /// Serializes config commits, so a commit writes its files without blocking requests.
    pub(crate) commit_lock: Mutex<()>,
    listener: Mutex<Listener>,
    seq: AtomicU64,
}

/// A spill can precede the first byte (route still open) or happen on a
/// later tool round. Protect the handoff with the same lock as the ring.
#[derive(Debug, Default)]
struct TraceLog {
    kept: VecDeque<RetainedTrace>,
    pending: VecDeque<(String, Vec<TraceStep>)>,
}

/// Keep individual decisions first. Beyond that, bound the number of extra
/// rows by the finite kind, reason and storage enums, even across failover.
fn append_spill(steps: &mut Vec<TraceStep>, instance: &str, event: SpillEvent) {
    const DETAIL_LIMIT: usize = 256;
    let mut details = 0;
    for step in steps.iter_mut().rev() {
        let TraceStep::Spill {
            instance: source,
            event: total,
            occurrences,
        } = step
        else {
            continue;
        };
        let Some(count) = occurrences else {
            details += 1;
            if details >= DETAIL_LIMIT {
                break;
            }
            continue;
        };
        if total.kind != event.kind
            || total.reason != event.reason
            || total.storage != event.storage
        {
            continue;
        }
        *count = count.saturating_add(1);
        if source != instance {
            "*".clone_into(source);
        }
        total.original_bytes = total.original_bytes.saturating_add(event.original_bytes);
        total.inline_bytes = total
            .inline_bytes
            .zip(event.inline_bytes)
            .map(|(a, b)| a.saturating_add(b));
        if total.budget_bytes != event.budget_bytes {
            total.budget_bytes = None;
        }
        if total.history != event.history {
            total.history = None;
        }
        return;
    }
    steps.push(TraceStep::Spill {
        instance: instance.to_owned(),
        event,
        occurrences: (details >= DETAIL_LIMIT).then_some(1),
    });
}

#[derive(Debug)]
struct SavedCooldowns {
    path: PathBuf,
    written: Vec<Cooldown>,
}

/// Kept only in the bounded in-memory ring. The launch scope is never
/// serialized or included in the trace event stream.
#[derive(Debug)]
struct RetainedTrace {
    launch: Option<String>,
    trace: RouteTrace,
}

/// Called with every trace as it is kept.
pub type TraceListener = Arc<dyn Fn(&RouteTrace) + Send + Sync>;

#[derive(Default)]
struct Listener(Option<TraceListener>);

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Listener(set)"
        } else {
            "Listener(none)"
        })
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn write<T>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(PoisonError::into_inner)
}

impl Routing {
    /// Opens the routing state under `state_root` (`routing/` and the session file); without
    /// one, everything stays in memory. A configuration that cannot be read leaves the built-in
    /// default graph in charge and refuses commits until it is fixed.
    #[must_use]
    pub fn open(state_root: Option<&Path>, dir: &impl InstanceDirectory, now_ms: u64) -> Self {
        let store = state_root.map_or_else(RoutingStore::default, RoutingStore::under_state_root);
        let sessions = state_root.map_or_else(SessionRegistry::in_memory, |root| {
            SessionRegistry::load(root.join(SESSIONS_FILE), now_ms)
        });
        let (loaded, load_error) = match store.load() {
            Ok(loaded) => (loaded, None),
            Err(err) => (
                liftgate_routing_store::Loaded {
                    config: RoutingConfig::builtin(),
                    ..Default::default()
                },
                Some(error_chain(&err)),
            ),
        };
        let (settings, settings_error) = match store.settings() {
            Ok(settings) => (settings, None),
            Err(err) => (RoutingSettings::default(), Some(error_chain(&err))),
        };
        let (fragments, fragments_error) = match store.fragments() {
            Ok(fragments) => (fragments, None),
            Err(err) => (Vec::new(), Some(error_chain(&err))),
        };
        let compiled_for = (dir.automatic(), dir.default_preferred());
        let current = Snapshot {
            revision: loaded.revision,
            compiled: Arc::new(compile_all(
                &loaded.config,
                &compiled_for.0,
                compiled_for.1.as_ref(),
            )),
            config: Arc::new(loaded.config),
            immediate: false,
        };
        let health = Health::new();
        let quota_cooldowns = state_root.map(|root| {
            let path = root.join(QUOTA_COOLDOWNS_FILE);
            // Unreadable, they are gone: a used-up instance is tried once more, then cools again.
            let saved = liftgate_state_file::read_json_bounded(&path, MAX_QUOTA_COOLDOWNS_BYTES)
                .ok()
                .flatten()
                .unwrap_or_default();
            health.restore(saved, now_ms);
            Mutex::new(SavedCooldowns {
                path,
                written: health.waiting_for_quota(now_ms),
            })
        });
        let routing = Self {
            store,
            live: RwLock::new(Live {
                current,
                older: VecDeque::new(),
                history: loaded.history,
                compiled_for,
            }),
            sessions,
            health,
            quota_cooldowns,
            traces: Mutex::default(),
            changesets: Mutex::new(BTreeMap::new()),
            singles: Mutex::new(HashMap::new()),
            load_error,
            settings: RwLock::new(settings),
            settings_error,
            fragments: Mutex::new(fragments),
            fragments_error,
            events: Mutex::new(events::EventSink::default()),
            notes: Mutex::new(HashMap::new()),
            verified: Mutex::new(HashMap::new()),
            commit_lock: Mutex::new(()),
            listener: Mutex::new(Listener::default()),
            seq: AtomicU64::new(0),
        };
        routing.load_drafts(now_ms);
        routing
    }

    /// Routing kept in memory only.
    #[must_use]
    pub fn in_memory(dir: &impl InstanceDirectory, now_ms: u64) -> Self {
        Self::open(None, dir, now_ms)
    }

    pub(crate) fn read_live(&self) -> RwLockReadGuard<'_, Live> {
        read(&self.live)
    }

    pub(crate) fn write_live(&self) -> RwLockWriteGuard<'_, Live> {
        write(&self.live)
    }

    /// A new id: `prefix` and 12 hex digits.
    pub(crate) fn next_id(&self, prefix: &str) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let random = uuid::Uuid::new_v4().as_u128();
        let mixed = (random as u64) ^ n.rotate_left(17);
        format!("{prefix}{:012x}", mixed & 0xffff_ffff_ffff)
    }

    /// The revision of the routing configuration.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.read_live().current.revision
    }

    /// The routing configuration in effect.
    #[must_use]
    pub fn config(&self) -> Arc<RoutingConfig> {
        Arc::clone(&self.read_live().current.config)
    }

    /// A graph in effect.
    #[must_use]
    pub fn graph(&self, id: &RouteId) -> Option<RouteGraph> {
        self.read_live().current.config.graphs.get(id).cloned()
    }

    /// The compiled form of a graph in effect.
    #[must_use]
    pub fn compiled(&self, id: &RouteId) -> Option<Arc<CompiledGraph>> {
        self.read_live().current.compiled.get(id).cloned()
    }

    pub(crate) fn single(&self, instance: &ProviderId) -> Arc<CompiledGraph> {
        Arc::clone(
            lock(&self.singles)
                .entry(instance.clone())
                .or_insert_with(|| Arc::new(CompiledGraph::single(instance))),
        )
    }

    /// Instances came, went or changed: recompiles the graphs (automatic members, the default
    /// graph's preferred instance) when they did, and lifts the `auth_failed` cooldown of an
    /// instance that proved its sign-in again. Called for every request: only a change takes
    /// the write lock.
    pub fn instances_changed(&self, dir: &impl InstanceDirectory) {
        self.note_verifications(dir);
        let now = (dir.automatic(), dir.default_preferred());
        if self.read_live().compiled_for == now {
            return;
        }
        let mut live = self.write_live();
        if live.compiled_for == now {
            return;
        }
        let recompile = |snapshot: &mut Snapshot| {
            snapshot.compiled = Arc::new(compile_all(&snapshot.config, &now.0, now.1.as_ref()));
        };
        recompile(&mut live.current);
        for older in &mut live.older {
            recompile(older);
        }
        live.compiled_for = now;
        drop(live);
        lock(&self.singles).clear();
    }

    /// An instance that signed in or passed a test since its sign-in failed is no longer held
    /// back by that failure.
    fn note_verifications(&self, dir: &impl InstanceDirectory) {
        let ids = dir.instances();
        let mut seen = lock(&self.verified);
        seen.retain(|id, _| ids.contains(id));
        for id in ids {
            let Some(at) = dir.verified_ms(&id) else {
                continue;
            };
            if seen
                .insert(id.clone(), at)
                .is_some_and(|before| before < at)
            {
                self.health.clear_class(&id, ErrorClass::AuthFailed);
            }
        }
    }

    /// Writes the sessions when they changed (atomically, owner-only); whether it wrote. Blocks:
    /// call it off the async workers.
    pub fn flush_sessions(&self) -> Result<bool, liftgate_state_file::StateFileError> {
        match self.sessions.take_dirty() {
            Some((path, stored)) => {
                liftgate_state_file::write_json_private(&path, &stored)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Writes the cooldowns that wait for a plan quota when they changed (atomically,
    /// owner-only), so a restart does not try used-up accounts again; whether it wrote. Blocks:
    /// call it off the async workers.
    pub fn flush_quota_cooldowns(
        &self,
        now_ms: u64,
    ) -> Result<bool, liftgate_state_file::StateFileError> {
        let Some(saved) = &self.quota_cooldowns else {
            return Ok(false);
        };
        let mut saved = lock(saved);
        let now = self.health.waiting_for_quota(now_ms);
        if saved.written == now {
            return Ok(false);
        }
        liftgate_state_file::write_json_private(&saved.path, &now)?;
        saved.written = now;
        Ok(true)
    }

    /// `instance` signed in, maybe to another account: its used-up quota holds it back no more.
    pub fn signed_in(&self, instance: &ProviderId) {
        self.health
            .clear_class(instance, ErrorClass::QuotaExhausted);
    }

    /// Calls `listener` with every trace kept from now on.
    pub fn set_trace_listener(&self, listener: TraceListener) {
        lock(&self.listener).0 = Some(listener);
    }

    /// Drops expired sessions and drafts.
    pub fn sweep(&self, now_ms: u64) {
        self.sessions.sweep(now_ms);
        self.forget_notes(|id| self.sessions.contains(id));
        // One pass under one lock; a draft whose commit runs is not idle.
        let mut expired = Vec::new();
        lock(&self.changesets).retain(|id, entry| {
            let keep =
                entry.committing || now_ms.saturating_sub(entry.cs.updated_ms) <= CHANGESET_TTL_MS;
            if !keep {
                expired.push(id.clone());
            }
            keep
        });
        for id in expired {
            let _ = self.store.delete_draft(&id);
        }
    }

    /// Attach a bounded context diagnostic to the exact request, across failover.
    pub fn record_spill(&self, task: &str, instance: &str, event: SpillEvent) {
        if task.is_empty() || task.len() > 256 || instance.len() > 256 {
            return;
        }
        let mut log = lock(&self.traces);
        if let Some(entry) = log
            .kept
            .iter_mut()
            .rev()
            .find(|e| e.trace.task.as_deref() == Some(task))
        {
            append_spill(&mut entry.trace.steps, instance, event);
            let updated = entry.trace.clone();
            drop(log);
            self.notify_trace(&updated);
        } else if let Some((_, events)) = log.pending.iter_mut().find(|(id, _)| id == task) {
            append_spill(events, instance, event);
        } else {
            if log.pending.len() >= MAX_TRACES {
                log.pending.pop_front();
            }
            let mut steps = Vec::new();
            append_spill(&mut steps, instance, event);
            log.pending.push_back((task.to_owned(), steps));
        }
    }

    fn notify_trace(&self, trace: &RouteTrace) {
        let listener = lock(&self.listener).0.clone();
        if let Some(listener) = listener {
            listener(trace);
        }
    }

    pub(crate) fn push_trace(&self, launch: Option<String>, mut trace: RouteTrace) {
        let mut log = lock(&self.traces);
        if let Some(task) = trace.task.as_ref()
            && let Some(i) = log.pending.iter().position(|(id, _)| id == task)
            && let Some((_, events)) = log.pending.remove(i)
        {
            trace.steps.extend(events);
        }
        if log.kept.len() >= MAX_TRACES {
            log.kept.pop_front();
        }
        log.kept.push_back(RetainedTrace {
            launch,
            trace: trace.clone(),
        });
        drop(log);
        self.notify_trace(&trace);
    }
}

pub(crate) fn compile_all(
    config: &RoutingConfig,
    instances: &[ProviderId],
    preferred: Option<&ProviderId>,
) -> BTreeMap<RouteId, Arc<CompiledGraph>> {
    config
        .graphs
        .iter()
        .map(|(id, graph)| {
            // Only the default graph falls back to the active provider.
            let fallback = (id == &config.bindings.default)
                .then(|| preferred.cloned())
                .flatten();
            (
                id.clone(),
                Arc::new(CompiledGraph::compile_in(
                    graph,
                    &config.graphs,
                    instances,
                    fallback,
                )),
            )
        })
        .collect()
}

pub(crate) fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}

#[cfg(test)]
mod tests;
