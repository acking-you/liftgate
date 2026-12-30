//! Bounded owner-only (`0600`) ledger of cleanly completed ACP sessions (`resumable-sessions.json`)
//! that can be rehydrated via `session/resume` across idle reaps, `agy` upgrades, and restarts.
//!
//! Pure synchronous data model and atomic state-file persistence (`liftgate-state-file`);
//! carries no async runtime or HTTP dependencies.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use liftgate_state_file::{StateFileError, read_json_bounded, write_compact_json_private};
use liftgate_types::{
    canonical::CanonicalToolSpec,
    config::{ModelId, SessionId},
    provider::ProviderId,
    session_key::{ConversationHash, SessionRoutingPlan, format_conversation_hash_hex},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

/// Maximum number of persisted ACP session snapshots kept on disk for `session/resume`.
pub const MAX_RESUMABLE_SESSIONS: usize = 128;

/// Maximum estimated in-memory / JSON payload size of a single persisted session record (`512 KiB`).
/// Outliers larger than this are not persisted so one pathological tool catalog cannot evict the pool.
pub const MAX_RECORD_BYTES: usize = 512 * 1024;

/// Maximum total estimated bytes retained across all persisted session records (`8 MiB`).
pub const MAX_RETAINED_BYTES: usize = 8 * 1024 * 1024;

/// Maximum on-disk file size accepted when restoring `resumable-sessions.json` (`16 MiB`).
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

const SCHEMA_VERSION: u32 = 1;

const _: () = assert!(
    MAX_RESUMABLE_SESSIONS > 0,
    "resumable session capacity must be positive"
);
const _: () = assert!(
    MAX_RETAINED_BYTES >= MAX_RECORD_BYTES * 4,
    "retained byte budget must hold multiple full-sized session records"
);
const _: () = assert!(
    MAX_FILE_BYTES > MAX_RETAINED_BYTES as u64,
    "bounded reader limit must accommodate JSON framing above the retained byte budget"
);

fn default_provider_id() -> String {
    ProviderId::AGY.to_owned()
}

const fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

const fn default_called_mcp_tools() -> bool {
    true
}

/// Errors encountered when reading or updating a persisted resumable-sessions file.
#[derive(Debug, Error)]
pub enum ResumableStoreError {
    #[error(transparent)]
    StateFile(#[from] StateFileError),

    #[error(
        "`{}` has unsupported resumable-sessions schema version {version} (expected {expected})",
        path.display()
    )]
    UnsupportedVersion {
        path: PathBuf,
        version: u32,
        expected: u32,
    },
}

/// Session-creation policy flags that determine `systemPrompt.append` and loopback MCP catalog
/// shape, checked before rehydrating a persisted ACP session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumableSessionConfig {
    /// A persisted conversation must resume under the same agy main agent.
    #[serde(default)]
    pub client_workspace: bool,
    /// Whether the main agent is surely one of the gateway's. Older conversations can have the one
    /// of `agy`, with tools that work on the gateway host, whatever agent they asked for.
    #[serde(default)]
    pub own_agent: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
    /// Older optimized MCP appends permanently bound the server name to `lg`.
    /// They cannot follow the new registration issued on session/resume.
    #[serde(default)]
    pub relative_mcp_prompt: bool,
    #[serde(default)]
    pub passthrough: bool,
    #[serde(default)]
    pub tool_virtualization: bool,
    #[serde(default)]
    pub code_mode_enhancements: bool,
    #[serde(default)]
    pub enable_context_spill_reader: bool,
    /// Whether the conversation holds calls to a server name that ends with its worker. Set by the
    /// first call, not at creation. Older records do not say, so they count as if it does.
    #[serde(default = "default_called_mcp_tools")]
    pub called_mcp_tools: bool,
}

impl ResumableSessionConfig {
    /// Whether a process with this main agent may go on with the conversation, which keeps the
    /// agent it began with.
    #[must_use]
    pub const fn fits_agent(self, client_workspace: bool) -> bool {
        self.own_agent && self.client_workspace == client_workspace
    }

    /// Returns `true` when a persisted session created under `self` can safely serve a turn
    /// under the requested agent and bridge configuration.
    #[must_use]
    pub const fn is_compatible_with(
        self,
        client_workspace: bool,
        want_mcp: bool,
        passthrough: bool,
        tool_virtualization: bool,
        code_mode_enhancements: bool,
    ) -> bool {
        let Self {
            client_workspace: _,
            own_agent: _,
            mcp_enabled,
            relative_mcp_prompt,
            passthrough: recorded_passthrough,
            tool_virtualization: recorded_virtualization,
            code_mode_enhancements: recorded_code_mode,
            // Spill-reader availability is intersecting-gated with the turn's live `spill_store`
            // when rebuilding the session catalog, so it never invalidates the session.
            enable_context_spill_reader: _,
            called_mcp_tools: _,
        } = self;
        if !self.fits_agent(client_workspace)
            || mcp_enabled != want_mcp
            || recorded_passthrough != passthrough
        {
            return false;
        }
        if want_mcp && !passthrough {
            relative_mcp_prompt
                && recorded_virtualization == tool_virtualization
                && recorded_code_mode == code_mode_enhancements
        } else {
            true
        }
    }
}

/// Persisted snapshot of a cleanly completed ACP session that can be rehydrated via
/// `session/resume` after an idle reap, LRU eviction, `agy` binary upgrade, or gateway restart.
///
/// Heavy immutable payloads (`tool_nonce`, `system_append`, `declared_tools`) are reference-counted
/// so snapshots queued for background persistence clone in O(1) without duplicating tool schemas.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResumableSessionRecord {
    pub session_id: SessionId,
    #[serde(default = "default_provider_id")]
    pub provider_id: String,
    pub tool_nonce: Arc<str>,
    pub system_append: Arc<str>,
    pub model_id: ModelId,
    pub post_turn_hash_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_post_turn_hash_hex: Option<String>,
    pub post_turn_dialogue_hash_hex: String,
    #[serde(default)]
    pub declared_tools: Arc<[CanonicalToolSpec]>,
    #[serde(default)]
    pub config: ResumableSessionConfig,
    #[serde(default)]
    pub last_context_used: u64,
    #[serde(default)]
    pub total_prompt_tokens: u64,
    #[serde(default)]
    pub total_cached_read_tokens: u64,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub turn_count: u64,
    #[serde(default)]
    pub created_at_unix_ms: u64,
    #[serde(default)]
    pub last_active_unix_ms: u64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ResumableSessionRecord {
    /// Zero-allocation upper-bound estimate of this record's serialized byte footprint.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let tools_bytes = self.declared_tools.iter().fold(0usize, |acc, tool| {
            acc.saturating_add(32)
                .saturating_add(tool.estimated_heap_bytes())
        });
        let extra_bytes = self.extra.iter().fold(0usize, |acc, (k, v)| {
            acc.saturating_add(k.len())
                .saturating_add(estimate_json_bytes(v, 8))
        });
        256usize
            .saturating_add(self.session_id.as_str().len())
            .saturating_add(self.provider_id.len())
            .saturating_add(self.tool_nonce.len())
            .saturating_add(self.system_append.len())
            .saturating_add(self.model_id.as_str().len())
            .saturating_add(self.post_turn_hash_hex.len())
            .saturating_add(self.alt_post_turn_hash_hex.as_deref().map_or(0, str::len))
            .saturating_add(self.post_turn_dialogue_hash_hex.len())
            .saturating_add(tools_bytes)
            .saturating_add(extra_bytes)
    }
}

fn estimate_json_bytes(value: &Value, remaining_depth: usize) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(b) => {
            if *b {
                4
            } else {
                5
            }
        }
        Value::Number(_) => 16,
        Value::String(s) => s.len().saturating_add(2),
        Value::Array(items) => {
            if remaining_depth == 0 {
                return items.len().saturating_mul(16).saturating_add(2);
            }
            items.iter().fold(2usize, |acc, item| {
                acc.saturating_add(1)
                    .saturating_add(estimate_json_bytes(item, remaining_depth - 1))
            })
        }
        Value::Object(map) => {
            if remaining_depth == 0 {
                return map.len().saturating_mul(32).saturating_add(2);
            }
            map.iter().fold(2usize, |acc, (k, v)| {
                acc.saturating_add(k.len())
                    .saturating_add(4)
                    .saturating_add(estimate_json_bytes(v, remaining_depth - 1))
            })
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedResumableFile {
    #[serde(default = "default_schema_version")]
    version: u32,
    #[serde(default)]
    sessions: Vec<ResumableSessionRecord>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Serialize)]
struct BorrowedResumableFile<'a> {
    version: u32,
    sessions: &'a [Arc<ResumableSessionRecord>],
    #[serde(flatten)]
    extra: &'a Map<String, Value>,
}

/// Immutable, cheap-to-clone (`Arc`-backed) snapshot ready to be serialized and written to disk
/// outside any hot-path session lock.
#[derive(Clone, Debug)]
pub struct PreparedResumableSnapshot {
    path: Arc<Path>,
    records: Arc<[Arc<ResumableSessionRecord>]>,
    extra: Arc<Map<String, Value>>,
}

impl PreparedResumableSnapshot {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// Atomically serializes and persists this snapshot via `liftgate-state-file`
    /// (owner-only `0600` temp file, `sync_all`, and atomic `rename`).
    pub fn persist(&self) -> Result<(), StateFileError> {
        let doc = BorrowedResumableFile {
            version: SCHEMA_VERSION,
            sessions: &self.records,
            extra: &self.extra,
        };
        write_compact_json_private(&self.path, &doc)
    }
}

#[derive(Clone, Debug)]
struct SizedRecord {
    record: Arc<ResumableSessionRecord>,
    bytes: usize,
}

/// Bounded LRU ledger of resumable ACP sessions.
///
/// Mutations update in-memory state only and return a [`PreparedResumableSnapshot`] whenever the
/// persisted representation changed, allowing callers to coalesce and flush disk I/O off the
/// async worker threads.
#[derive(Debug, Default)]
pub struct ResumableSessionLedger {
    persist_path: Option<Arc<Path>>,
    entries: VecDeque<SizedRecord>,
    retained_bytes: usize,
    file_extra: Arc<Map<String, Value>>,
}

impl ResumableSessionLedger {
    /// Disabled ledger that keeps no records and never touches disk.
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Empty ledger bound to `path` (used when starting fresh or recovering from a corrupt cache).
    #[must_use]
    pub fn empty_at(path: impl Into<Arc<Path>>) -> Self {
        Self {
            persist_path: Some(path.into()),
            entries: VecDeque::new(),
            retained_bytes: 0,
            file_extra: Arc::new(Map::new()),
        }
    }

    /// Loads a persisted ledger from `path` with bounded file size (`MAX_FILE_BYTES`) and schema
    /// validation. A missing file yields an empty enabled ledger.
    pub fn open(path: impl Into<Arc<Path>>) -> Result<Self, ResumableStoreError> {
        let path: Arc<Path> = path.into();
        let Some(parsed) = read_json_bounded::<PersistedResumableFile>(&path, MAX_FILE_BYTES)?
        else {
            return Ok(Self::empty_at(path));
        };
        if parsed.version != SCHEMA_VERSION {
            return Err(ResumableStoreError::UnsupportedVersion {
                path: path.to_path_buf(),
                version: parsed.version,
                expected: SCHEMA_VERSION,
            });
        }
        let mut ledger = Self {
            persist_path: Some(path),
            entries: VecDeque::with_capacity(parsed.sessions.len().min(MAX_RESUMABLE_SESSIONS)),
            retained_bytes: 0,
            file_extra: Arc::new(parsed.extra),
        };
        for record in parsed.sessions {
            let bytes = record.estimated_bytes();
            if bytes > MAX_RECORD_BYTES {
                continue;
            }
            ledger.remove_session_in_memory(record.session_id.as_str());
            ledger.retained_bytes = ledger.retained_bytes.saturating_add(bytes);
            ledger.entries.push_back(SizedRecord {
                record: Arc::new(record),
                bytes,
            });
            ledger.trim_to_bounds();
        }
        Ok(ledger)
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.persist_path.is_some()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub const fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    /// Records or refreshes a completed session snapshot, evicting oldest entries to stay within
    /// [`MAX_RESUMABLE_SESSIONS`] and [`MAX_RETAINED_BYTES`].
    pub fn upsert(&mut self, record: ResumableSessionRecord) -> Option<PreparedResumableSnapshot> {
        if self.record_completion(record) {
            self.snapshot()
        } else {
            None
        }
    }

    /// Updates the bounded in-memory ledger without cloning a snapshot. Callers
    /// batching multiple completions must persist [`Self::snapshot`] when changed.
    pub fn record_completion(&mut self, record: ResumableSessionRecord) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let bytes = record.estimated_bytes();
        if bytes > MAX_RECORD_BYTES {
            return self.remove_session_in_memory(record.session_id.as_str());
        }
        let _ = self.remove_session_in_memory(record.session_id.as_str());
        self.retained_bytes = self.retained_bytes.saturating_add(bytes);
        self.entries.push_back(SizedRecord {
            record: Arc::new(record),
            bytes,
        });
        self.trim_to_bounds();
        true
    }

    /// Captures all changes to the ledger, preserving the existing on-disk schema.
    #[must_use]
    pub fn snapshot(&self) -> Option<PreparedResumableSnapshot> {
        self.persist_path
            .as_ref()
            .map(|path| self.snapshot_with_path(Arc::clone(path)))
    }

    /// Removes `session_id` if present, returning a snapshot only when an entry was removed.
    pub fn forget_session(&mut self, session_id: &str) -> Option<PreparedResumableSnapshot> {
        let path = self.persist_path.as_ref().map(Arc::clone)?;
        self.remove_session_in_memory(session_id)
            .then(|| self.snapshot_with_path(path))
    }

    /// Removes every entry owned by `provider_id`, returning a snapshot only when at least one
    /// entry was removed.
    pub fn forget_provider(&mut self, provider_id: &str) -> Option<PreparedResumableSnapshot> {
        self.retain_providers(|pid| pid != provider_id)
    }

    /// Retains only entries whose `provider_id` satisfies `keep`, returning a snapshot when any
    /// entry was dropped.
    pub fn retain_providers<F>(&mut self, mut keep: F) -> Option<PreparedResumableSnapshot>
    where
        F: FnMut(&str) -> bool,
    {
        let path = self.persist_path.as_ref().map(Arc::clone)?;
        let before = self.entries.len();
        let mut next_bytes = 0usize;
        self.entries.retain(|entry| {
            if keep(entry.record.provider_id.as_str()) {
                next_bytes = next_bytes.saturating_add(entry.bytes);
                true
            } else {
                false
            }
        });
        self.retained_bytes = next_bytes;
        (self.entries.len() != before).then(|| self.snapshot_with_path(path))
    }

    /// Pops the newest persisted record for `provider_id` matching primary `hash` and satisfying
    /// `can_take` (checked before removal so incompatible entries are left untouched).
    pub fn take_by_hash<F>(
        &mut self,
        provider_id: &str,
        hash: &ConversationHash,
        mut can_take: F,
    ) -> Option<(ResumableSessionRecord, PreparedResumableSnapshot)>
    where
        F: FnMut(&ResumableSessionRecord) -> bool,
    {
        let target_hex = format_conversation_hash_hex(hash);
        self.take_where(|rec| {
            rec.provider_id == provider_id && rec.post_turn_hash_hex == target_hex && can_take(rec)
        })
    }

    /// Select the owning main agent before a turn acquires a worker. The actual
    /// resume still checks every compatibility flag before removing a record.
    #[must_use]
    pub fn client_workspace_for(&self, provider: &str, plan: &SessionRoutingPlan) -> Option<bool> {
        if self.entries.is_empty() {
            return None;
        }
        let records = || {
            self.entries
                .iter()
                .rev()
                .map(|e| &e.record)
                .filter(|r| r.provider_id == provider)
        };
        let post = |hash: &str| records().find(|r| r.post_turn_hash_hex == hash);
        let prefix = plan
            .prefix_lookup
            .map(|(h, _)| format_conversation_hash_hex(&h));
        prefix
            .as_deref()
            .and_then(post)
            .or_else(|| {
                post(&format_conversation_hash_hex(
                    &plan.cancelled_turn_lookup?.0,
                ))
            })
            .or_else(|| {
                let hash = prefix.as_deref()?;
                records().find(|r| r.alt_post_turn_hash_hex.as_deref() == Some(hash))
            })
            .or_else(|| {
                let hash = format_conversation_hash_hex(&plan.compaction_lookup?.0);
                records().find(|r| r.post_turn_dialogue_hash_hex == hash)
            })
            .map(|r| r.config.client_workspace)
    }

    /// Pops the newest persisted record for `provider_id` matching secondary `alt_post_turn_hash`
    /// and satisfying `can_take`.
    pub fn take_by_alt_hash<F>(
        &mut self,
        provider_id: &str,
        hash: &ConversationHash,
        mut can_take: F,
    ) -> Option<(ResumableSessionRecord, PreparedResumableSnapshot)>
    where
        F: FnMut(&ResumableSessionRecord) -> bool,
    {
        let target_hex = format_conversation_hash_hex(hash);
        self.take_where(|rec| {
            rec.provider_id == provider_id
                && rec.alt_post_turn_hash_hex.as_deref() == Some(target_hex.as_str())
                && can_take(rec)
        })
    }

    /// Pops the newest persisted record for `provider_id` matching pure dialogue `hash`
    /// (pre-compaction `/compact` lookup) and satisfying `can_take`.
    pub fn take_by_dialogue_hash<F>(
        &mut self,
        provider_id: &str,
        hash: &ConversationHash,
        mut can_take: F,
    ) -> Option<(ResumableSessionRecord, PreparedResumableSnapshot)>
    where
        F: FnMut(&ResumableSessionRecord) -> bool,
    {
        let target_hex = format_conversation_hash_hex(hash);
        self.take_where(|rec| {
            rec.provider_id == provider_id
                && rec.post_turn_dialogue_hash_hex == target_hex
                && can_take(rec)
        })
    }

    fn take_where<P>(
        &mut self,
        mut predicate: P,
    ) -> Option<(ResumableSessionRecord, PreparedResumableSnapshot)>
    where
        P: FnMut(&ResumableSessionRecord) -> bool,
    {
        let path = self.persist_path.as_ref().map(Arc::clone)?;
        let pos = self
            .entries
            .iter()
            .rposition(|entry| predicate(&entry.record))?;
        let removed = self.entries.remove(pos)?;
        self.retained_bytes = self.retained_bytes.saturating_sub(removed.bytes);
        let snapshot = self.snapshot_with_path(path);
        Some((Arc::unwrap_or_clone(removed.record), snapshot))
    }

    fn remove_session_in_memory(&mut self, session_id: &str) -> bool {
        let before = self.entries.len();
        let mut next_bytes = 0usize;
        self.entries.retain(|entry| {
            if entry.record.session_id.as_str() == session_id {
                false
            } else {
                next_bytes = next_bytes.saturating_add(entry.bytes);
                true
            }
        });
        self.retained_bytes = next_bytes;
        self.entries.len() != before
    }

    fn trim_to_bounds(&mut self) {
        while self.entries.len() > MAX_RESUMABLE_SESSIONS
            || (self.entries.len() > 1 && self.retained_bytes > MAX_RETAINED_BYTES)
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.retained_bytes = self.retained_bytes.saturating_sub(evicted.bytes);
        }
    }

    fn snapshot_with_path(&self, path: Arc<Path>) -> PreparedResumableSnapshot {
        let records: Arc<[Arc<ResumableSessionRecord>]> = self
            .entries
            .iter()
            .map(|entry| Arc::clone(&entry.record))
            .collect();
        PreparedResumableSnapshot {
            path,
            records,
            extra: Arc::clone(&self.file_extra),
        }
    }
}

/// Purges any persisted records owned by `provider_id` directly from `path` on disk.
///
/// Used by offline CLI operations (`lg provider remove`, `lg provider login`, `lg agy login`) when
/// no local gateway daemon is running to sweep its in-memory ledger. Missing files return
/// `Ok(false)`.
pub fn forget_provider_in_file(
    path: &Path,
    provider_id: &str,
) -> Result<bool, ResumableStoreError> {
    if !path.exists() {
        return Ok(false);
    }
    let mut ledger = ResumableSessionLedger::open(path)?;
    let Some(snapshot) = ledger.forget_provider(provider_id) else {
        return Ok(false);
    };
    snapshot.persist()?;
    Ok(true)
}
