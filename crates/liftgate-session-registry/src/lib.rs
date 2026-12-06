//! Sessions: one conversation as the gateway sees it.
//!
//! A session gets a stable `ses_…` id; the keys callers send (session headers, Codex thread ids,
//! Claude Code `metadata.user_id`, `resp:…` response ids, `conv:…` first-exchange anchors) are
//! its aliases. It remembers its place in every graph it ran on (pool bindings, chain stages,
//! pins), the launch it came from, and in memory only its tuned graph and changes waiting for
//! its next user turn. Bounded (2,048 sessions, 64 aliases each) and expired after 7 days.
//! No async runtime or HTTP: the gateway writes the snapshot this crate hands out.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use liftgate_route_graph::{
    CompiledGraph, NodeId, Op, RouteGraph, RouteId, RouteSource, SessionRoute,
};
use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use serde::{Deserialize, Serialize};

/// Most sessions kept; the least recently active goes first.
pub const MAX_SESSIONS: usize = 2_048;
/// Most aliases one session keeps; the oldest go first.
pub const MAX_ALIASES: usize = 64;
/// Most graphs a session remembers its place in.
pub const MAX_ROUTES_PER_SESSION: usize = 8;
/// A session expires this long after its last activity (7 days).
pub const SESSION_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_ALIAS_BYTES: usize = 320;
/// The key of a session's tuned graph in [`SessionRecord::routes`]. A route id starts with a
/// letter or digit, so no graph shares it; a tuned graph ends with the gateway, so loading drops
/// the session's place in it.
pub const OVERLAY_ROUTE: &str = "@overlay";

/// A session's stable id: `ses_` and 12 hex digits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SessionId(Arc<str>);

impl SessionId {
    #[must_use]
    pub fn generate() -> Self {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        Self(Arc::from(format!("ses_{}", hex.get(..12).unwrap_or(&hex))))
    }

    /// `ses_` then 6 to 32 lowercase letters or digits.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let rest = raw.trim().strip_prefix("ses_")?;
        let ok = (6..=32).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        ok.then(|| Self(Arc::from(raw.trim())))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for SessionId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).ok_or("not a session id")
    }
}

impl From<SessionId> for String {
    fn from(value: SessionId) -> Self {
        value.0.as_ref().to_owned()
    }
}

/// Where the session's latest request went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRoute {
    pub graph: String,
    pub revision: u64,
    pub source: RouteSource,
    pub instance: ProviderId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
}

/// The session's own tuned graph. Memory only: gone when the session ends or the gateway
/// restarts. Only ever replaced whole, so copies of a session share it behind an `Arc`.
#[derive(Clone, Debug)]
pub struct Overlay {
    pub graph: RouteGraph,
    pub compiled: Arc<CompiledGraph>,
    /// The graph it was copied from, and that graph's revision then.
    pub base: String,
    pub base_revision: u64,
    pub committed_ms: u64,
    /// The edits that made it from the base graph, to make it again on a newer version.
    pub ops: Vec<Op>,
}

/// Committed changes that take effect at the session's next user turn (or next request).
#[derive(Clone, Debug, Default)]
pub struct Pending {
    /// `Some(None)` drops the tuned graph.
    pub overlay: Option<Option<Arc<Overlay>>>,
    /// `Some(None)` lets the bindings choose the graph again.
    pub graph: Option<Option<RouteId>>,
    /// Places in graphs to replace (graph key → place).
    pub routes: BTreeMap<String, SessionRoute>,
    /// Wait for the next user turn rather than the next request.
    pub on_user_turn: bool,
    pub committed_ms: u64,
}

/// One session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: SessionId,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    pub created_ms: u64,
    pub last_active_ms: u64,
    #[serde(default)]
    pub turns: u64,
    /// A graph the session was moved to (by "use this graph" or "save as"), below its tuned
    /// graph and above its harness's binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<RouteId>,
    /// Graph key (`default`, a graph id, `instance:<id>`, [`OVERLAY_ROUTE`]) → the session's place.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routes: BTreeMap<String, SessionRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<LastRoute>,
    /// The routing configuration revision the session runs on.
    #[serde(default)]
    pub config_revision: u64,
    #[serde(skip)]
    pub overlay: Option<Arc<Overlay>>,
    #[serde(skip)]
    pub pending: Option<Pending>,
}

impl SessionRecord {
    fn new(id: SessionId, now_ms: u64) -> Self {
        Self {
            id,
            aliases: Vec::new(),
            harness: None,
            launch: None,
            created_ms: now_ms,
            last_active_ms: now_ms,
            turns: 0,
            graph: None,
            routes: BTreeMap::new(),
            last: None,
            config_revision: 0,
            overlay: None,
            pending: None,
        }
    }

    /// Records the session's place in the graph `key`, keeping at most
    /// [`MAX_ROUTES_PER_SESSION`] graphs (the place used longest ago goes).
    pub fn set_route(&mut self, key: &str, route: SessionRoute) {
        if !self.routes.contains_key(key) && self.routes.len() >= MAX_ROUTES_PER_SESSION {
            let keep = self.last.as_ref().map(|l| l.graph.clone());
            if let Some(victim) = self
                .routes
                .keys()
                .find(|k| Some(*k) != keep.as_ref())
                .cloned()
            {
                self.routes.remove(&victim);
            }
        }
        self.routes.insert(key.to_owned(), route);
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LegacyEntry {
    key: String,
    provider_id: Option<ProviderId>,
    optimization: Option<OptimizationPolicy>,
    #[serde(default)]
    updated_at_secs: u64,
}

/// `session-affinity.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct StoredSessions {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
    /// The pins of earlier versions (key → provider).
    #[serde(default, skip_serializing)]
    entries: Vec<LegacyEntry>,
}

#[derive(Debug, Default)]
struct Inner {
    sessions: HashMap<SessionId, SessionRecord>,
    aliases: HashMap<String, SessionId>,
    path: Option<PathBuf>,
    dirty: bool,
}

impl Inner {
    fn insert(&mut self, record: SessionRecord) {
        for alias in &record.aliases {
            self.aliases.insert(alias.clone(), record.id.clone());
        }
        self.sessions.insert(record.id.clone(), record);
    }

    fn remove(&mut self, id: &SessionId) -> Option<SessionRecord> {
        let record = self.sessions.remove(id)?;
        for alias in &record.aliases {
            if self.aliases.get(alias) == Some(id) {
                self.aliases.remove(alias);
            }
        }
        Some(record)
    }

    fn evict_for_one_more(&mut self) {
        while self.sessions.len() >= MAX_SESSIONS {
            let Some(oldest) = self
                .sessions
                .values()
                .min_by_key(|s| s.last_active_ms)
                .map(|s| s.id.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
    }

    fn expired(record: &SessionRecord, now_ms: u64) -> bool {
        now_ms.saturating_sub(record.last_active_ms) > SESSION_TTL_MS
    }

    fn lookup(&self, keys: &[String], now_ms: u64) -> Option<SessionId> {
        keys.iter().find_map(|key| {
            let id = self.aliases.get(key)?;
            let record = self.sessions.get(id)?;
            (!Self::expired(record, now_ms)).then(|| id.clone())
        })
    }

    /// Makes `keys` aliases of `id`, taking them from any other session.
    fn adopt(&mut self, id: &SessionId, keys: &[String]) {
        for key in keys {
            if key.is_empty() || key.len() > MAX_ALIAS_BYTES {
                continue;
            }
            match self.aliases.get(key) {
                Some(owner) if owner == id => {
                    // A key still in use stays the newest, so the keys a session gains with
                    // every request (response ids) never push it out.
                    if let Some(record) = self.sessions.get_mut(id)
                        && let Some(at) = record.aliases.iter().position(|a| a == key)
                    {
                        let used = record.aliases.remove(at);
                        record.aliases.push(used);
                    }
                    continue;
                }
                Some(owner) => {
                    let owner = owner.clone();
                    if let Some(other) = self.sessions.get_mut(&owner) {
                        other.aliases.retain(|a| a != key);
                    }
                }
                None => {}
            }
            self.aliases.insert(key.clone(), id.clone());
            let mut dropped = Vec::new();
            if let Some(record) = self.sessions.get_mut(id) {
                record.aliases.push(key.clone());
                while record.aliases.len() > MAX_ALIASES {
                    dropped.push(record.aliases.remove(0));
                }
            }
            for old in dropped {
                if self.aliases.get(&old) == Some(id) {
                    self.aliases.remove(&old);
                }
            }
        }
    }
}

/// Every session; thread-safe.
#[derive(Debug, Default)]
pub struct SessionRegistry {
    inner: Mutex<Inner>,
}

impl SessionRegistry {
    /// Sessions that are never written anywhere.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Loads `path` (this version's sessions, or an earlier version's pins); an unreadable file
    /// starts empty.
    #[must_use]
    pub fn load(path: PathBuf, now_ms: u64) -> Self {
        let mut inner = Inner {
            path: Some(path.clone()),
            ..Inner::default()
        };
        if let Some(stored) = liftgate_state_file::read_json_lenient::<StoredSessions>(&path) {
            for mut record in stored.sessions {
                if !Inner::expired(&record, now_ms) {
                    record.routes.remove(OVERLAY_ROUTE);
                    inner.insert(record);
                }
            }
            if !stored.entries.is_empty() {
                import_legacy(&mut inner, stored.entries, now_ms);
                inner.dirty = true;
            }
        }
        while inner.sessions.len() > MAX_SESSIONS {
            inner.evict_for_one_more();
        }
        Self {
            inner: Mutex::new(inner),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live session one of `keys` belongs to.
    #[must_use]
    pub fn find(&self, keys: &[String], now_ms: u64) -> Option<SessionRecord> {
        let inner = self.lock();
        let id = inner.lookup(keys, now_ms)?;
        inner.sessions.get(&id).cloned()
    }

    #[must_use]
    pub fn get(&self, id: &SessionId) -> Option<SessionRecord> {
        self.lock().sessions.get(id).cloned()
    }

    /// Whether session `id` exists (expired or not, as [`Self::get`] sees it).
    #[must_use]
    pub fn contains(&self, id: &SessionId) -> bool {
        self.lock().sessions.contains_key(id)
    }

    /// Reads session `id` without copying it; `None` when it does not exist. `f` runs under the
    /// registry's lock, so it must not call back into the registry.
    pub fn read<R>(&self, id: &SessionId, f: impl FnOnce(&SessionRecord) -> R) -> Option<R> {
        self.lock().sessions.get(id).map(f)
    }

    /// How many live sessions `pred` holds for. `pred` runs under the registry's lock, so it
    /// must not call back into the registry.
    #[must_use]
    pub fn count(&self, now_ms: u64, mut pred: impl FnMut(&SessionRecord) -> bool) -> usize {
        self.lock()
            .sessions
            .values()
            .filter(|s| !Inner::expired(s, now_ms) && pred(s))
            .count()
    }

    /// Calls `f` with every live session, in no particular order, without copying them. `f`
    /// runs under the registry's lock, so it must not call back into the registry.
    pub fn for_each(&self, now_ms: u64, mut f: impl FnMut(&SessionRecord)) {
        let inner = self.lock();
        for session in inner.sessions.values() {
            if !Inner::expired(session, now_ms) {
                f(session);
            }
        }
    }

    /// Changes a session; `None` when it does not exist.
    pub fn update<R>(&self, id: &SessionId, f: impl FnOnce(&mut SessionRecord) -> R) -> Option<R> {
        let mut inner = self.lock();
        let out = f(inner.sessions.get_mut(id)?);
        inner.dirty = true;
        Some(out)
    }

    /// Records activity of the session `existing` (or the one `keys` name, or a new one when
    /// there are keys): adds `keys` as aliases, marks it active and applies `f`.
    pub fn remember(
        &self,
        existing: Option<&SessionId>,
        keys: &[String],
        now_ms: u64,
        f: impl FnOnce(&mut SessionRecord),
    ) -> Option<SessionId> {
        let mut inner = self.lock();
        let id = match existing
            .filter(|id| inner.sessions.contains_key(*id))
            .cloned()
            .or_else(|| inner.lookup(keys, now_ms))
        {
            Some(id) => id,
            None => {
                if !keys
                    .iter()
                    .any(|k| !k.is_empty() && k.len() <= MAX_ALIAS_BYTES)
                {
                    return None;
                }
                inner.evict_for_one_more();
                let id = SessionId::generate();
                inner.insert(SessionRecord::new(id.clone(), now_ms));
                id
            }
        };
        inner.adopt(&id, keys);
        if let Some(record) = inner.sessions.get_mut(&id) {
            record.last_active_ms = now_ms;
            f(record);
        }
        inner.dirty = true;
        Some(id)
    }

    /// Every session, most recently active first.
    #[must_use]
    pub fn list(&self, now_ms: u64) -> Vec<SessionRecord> {
        let inner = self.lock();
        let mut out: Vec<SessionRecord> = inner
            .sessions
            .values()
            .filter(|s| !Inner::expired(s, now_ms))
            .cloned()
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.last_active_ms));
        out
    }

    /// Ends a session; whether it existed.
    pub fn end(&self, id: &SessionId) -> bool {
        let mut inner = self.lock();
        let removed = inner.remove(id).is_some();
        inner.dirty |= removed;
        removed
    }

    /// Drops expired sessions; how many.
    pub fn sweep(&self, now_ms: u64) -> usize {
        let mut inner = self.lock();
        let expired: Vec<SessionId> = inner
            .sessions
            .values()
            .filter(|s| Inner::expired(s, now_ms))
            .map(|s| s.id.clone())
            .collect();
        for id in &expired {
            inner.remove(id);
        }
        inner.dirty |= !expired.is_empty();
        expired.len()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().sessions.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The file to write and what to write when anything changed since the last call.
    #[must_use]
    pub fn take_dirty(&self) -> Option<(PathBuf, StoredSessions)> {
        let mut inner = self.lock();
        if !inner.dirty {
            return None;
        }
        inner.dirty = false;
        let path = inner.path.clone()?;
        let mut sessions: Vec<SessionRecord> = inner.sessions.values().cloned().collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_active_ms));
        Some((
            path,
            StoredSessions {
                version: 2,
                sessions,
                entries: Vec::new(),
            },
        ))
    }
}

/// Earlier versions pinned each key to a provider on its own. Each pin becomes a session of its
/// own on the default graph, bound to that provider, so no conversation moves and no change to
/// one session reaches another.
fn import_legacy(inner: &mut Inner, entries: Vec<LegacyEntry>, now_ms: u64) {
    for entry in entries {
        let Some(provider) = entry.provider_id else {
            continue;
        };
        let last_ms = entry.updated_at_secs.saturating_mul(1_000);
        if entry.key.is_empty() || now_ms.saturating_sub(last_ms) > SESSION_TTL_MS {
            continue;
        }
        let mut record = SessionRecord::new(SessionId::generate(), last_ms);
        let mut route = SessionRoute {
            optimization: entry.optimization,
            ..SessionRoute::default()
        };
        if let Ok(member) = NodeId::try_new(format!("root.{provider}")) {
            route.bindings.insert(NodeId::root(), member);
        }
        record.set_route(RouteId::default_route().as_str(), route);
        record.last = Some(LastRoute {
            graph: RouteId::default_route().as_str().to_owned(),
            revision: 0,
            source: RouteSource::Default,
            instance: provider,
            model: None,
            at_ms: last_ms,
            trace: None,
        });
        record.aliases = vec![entry.key];
        inner.evict_for_one_more();
        inner.insert(record);
    }
}

#[cfg(test)]
mod tests;
