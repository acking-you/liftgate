//! Bounded owner-only (`0600`) ledger of cleanly completed ACP sessions (`resumable-sessions.json`)
//! that can be rehydrated via `session/resume` across idle reaps, `agy` upgrades, and restarts.
//!
//! Pure synchronous data model and atomic state-file persistence (`liftgate-state-file`);
//! carries no async runtime or HTTP dependencies.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use liftgate_state_file::{StateFileError, read_json_bounded, write_private};
use liftgate_types::{
    canonical::CanonicalToolSpec,
    config::{ModelId, SessionId},
    provider::ProviderId,
    session_key::{ConversationHash, format_conversation_hash_hex},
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
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default)]
    pub passthrough: bool,
    #[serde(default)]
    pub tool_virtualization: bool,
    #[serde(default)]
    pub code_mode_enhancements: bool,
    #[serde(default)]
    pub enable_context_spill_reader: bool,
}

impl ResumableSessionConfig {
    /// Returns `true` when a persisted session created under `self` can safely serve a turn
    /// requesting `(want_mcp, passthrough, tool_virtualization, code_mode_enhancements)`.
    #[must_use]
    pub const fn is_compatible_with(
        self,
        want_mcp: bool,
        passthrough: bool,
        tool_virtualization: bool,
        code_mode_enhancements: bool,
    ) -> bool {
        let Self {
            mcp_enabled,
            passthrough: recorded_passthrough,
            tool_virtualization: recorded_virtualization,
            code_mode_enhancements: recorded_code_mode,
            // Spill-reader availability is intersecting-gated with the turn's live `spill_store`
            // when rebuilding the session catalog, so it never invalidates the session.
            enable_context_spill_reader: _,
        } = self;
        if mcp_enabled != want_mcp || recorded_passthrough != passthrough {
            return false;
        }
        if want_mcp && !passthrough {
            recorded_virtualization == tool_virtualization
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
    sessions: &'a [ResumableSessionRecord],
    #[serde(flatten)]
    extra: &'a Map<String, Value>,
}

/// Immutable, cheap-to-clone (`Arc`-backed) snapshot ready to be serialized and written to disk
/// outside any hot-path session lock.
#[derive(Clone, Debug)]
pub struct PreparedResumableSnapshot {
    path: Arc<Path>,
    records: Arc<[ResumableSessionRecord]>,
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
        let mut bytes = serde_json::to_vec(&doc).map_err(|source| StateFileError::Serialize {
            path: self.path.to_path_buf(),
            source,
        })?;
        bytes.push(b'\n');
        write_private(&self.path, &bytes)
    }
}

#[derive(Clone, Debug)]
struct SizedRecord {
    record: ResumableSessionRecord,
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
            ledger.entries.push_back(SizedRecord { record, bytes });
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
        let path = self.persist_path.as_ref().map(Arc::clone)?;
        let bytes = record.estimated_bytes();
        if bytes > MAX_RECORD_BYTES {
            let removed = self.remove_session_in_memory(record.session_id.as_str());
            return removed.then(|| self.snapshot_with_path(path));
        }
        let _ = self.remove_session_in_memory(record.session_id.as_str());
        self.retained_bytes = self.retained_bytes.saturating_add(bytes);
        self.entries.push_back(SizedRecord { record, bytes });
        self.trim_to_bounds();
        Some(self.snapshot_with_path(path))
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
        Some((removed.record, snapshot))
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
        let records: Arc<[ResumableSessionRecord]> = self
            .entries
            .iter()
            .map(|entry| entry.record.clone())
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

#[cfg(test)]
mod tests {
    use super::*;
    use liftgate_types::canonical::CanonicalToolKind;
    use serde_json::json;

    fn temp_store_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "liftgate-resumable-crate-{label}-{}.json",
            uuid::Uuid::new_v4()
        ))
    }

    fn sample_record(
        sid: &str,
        provider: &str,
        hash: ConversationHash,
        payload_len: usize,
    ) -> ResumableSessionRecord {
        let hex = format_conversation_hash_hex(&hash);
        ResumableSessionRecord {
            session_id: SessionId::try_new(sid).unwrap(),
            provider_id: provider.to_owned(),
            tool_nonce: Arc::from("nonce_1"),
            system_append: Arc::from("x".repeat(payload_len)),
            model_id: ModelId::try_new("gemini-4-carbon-high").unwrap(),
            post_turn_hash_hex: hex.clone(),
            alt_post_turn_hash_hex: None,
            post_turn_dialogue_hash_hex: hex,
            declared_tools: Arc::from(vec![CanonicalToolSpec {
                name: "Bash".to_owned(),
                description: Some("Execute command".to_owned()),
                kind: CanonicalToolKind::Function {
                    parameters_json: r#"{"type":"object","properties":{"cmd":{"type":"string"}}}"#
                        .to_owned(),
                },
            }]),
            config: ResumableSessionConfig {
                mcp_enabled: true,
                passthrough: false,
                tool_virtualization: true,
                code_mode_enhancements: true,
                enable_context_spill_reader: true,
            },
            last_context_used: 4_096,
            total_prompt_tokens: 4_096,
            total_cached_read_tokens: 2_048,
            message_count: 4,
            turn_count: 2,
            created_at_unix_ms: 1_000,
            last_active_unix_ms: 2_000,
            extra: Map::new(),
        }
    }

    #[test]
    fn persists_atomically_preserves_unknown_fields_and_validates_schema() {
        let path = temp_store_path("roundtrip");
        let mut ledger = ResumableSessionLedger::open(path.as_path()).unwrap();
        assert!(ledger.is_enabled() && ledger.is_empty());

        let h1 = [1u8; 32];
        let mut rec = sample_record("sess_1", "agy", h1, 32);
        rec.extra
            .insert("future_record_field".to_owned(), json!("kept"));
        ledger.upsert(rec).unwrap().persist().unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "resumable-sessions.json must be owner-only");
        }

        // Inject a top-level unknown field to verify rewrite tolerance.
        let mut raw_val: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        raw_val
            .as_object_mut()
            .unwrap()
            .insert("future_top_level".to_owned(), json!(42));
        std::fs::write(&path, serde_json::to_vec(&raw_val).unwrap()).unwrap();

        let mut reopened = ResumableSessionLedger::open(path.as_path()).unwrap();
        assert_eq!(reopened.len(), 1);
        let h2 = [2u8; 32];
        reopened
            .upsert(sample_record("sess_2", "agy-2", h2, 16))
            .unwrap()
            .persist()
            .unwrap();

        let rewritten: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(rewritten["future_top_level"], json!(42));
        assert_eq!(
            rewritten["sessions"][0]["future_record_field"],
            json!("kept")
        );

        // Unsupported schema version returns a typed error.
        std::fs::write(&path, br#"{"version":99,"sessions":[]}"#).unwrap();
        assert!(matches!(
            ResumableSessionLedger::open(path.as_path()),
            Err(ResumableStoreError::UnsupportedVersion { version: 99, .. })
        ));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn enforces_record_cap_retained_byte_budget_and_session_count_cap() {
        let path = temp_store_path("bounds");
        let mut ledger = ResumableSessionLedger::empty_at(path.as_path());

        // Single record exceeding MAX_RECORD_BYTES is rejected without evicting existing entries.
        let keep_hash = [7u8; 32];
        assert!(
            ledger
                .upsert(sample_record("sess_keep", "agy", keep_hash, 64))
                .is_some()
        );
        assert!(
            ledger
                .upsert(sample_record(
                    "sess_oversized",
                    "agy",
                    [8u8; 32],
                    MAX_RECORD_BYTES + 1024,
                ))
                .is_none()
        );
        assert_eq!(ledger.len(), 1);

        // Filling with 256 KiB entries evicts older ones to stay <= MAX_RETAINED_BYTES (8 MiB),
        // well below the 128-entry count ceiling.
        for i in 0..45u8 {
            let _ = ledger.upsert(sample_record(
                &format!("sess_big_{i}"),
                "agy",
                [i; 32],
                256 * 1024,
            ));
        }
        assert!(ledger.retained_bytes() <= MAX_RETAINED_BYTES);
        assert!(ledger.len() < MAX_RESUMABLE_SESSIONS);

        // Small records cap at MAX_RESUMABLE_SESSIONS.
        let mut count_ledger = ResumableSessionLedger::empty_at(path.as_path());
        for i in 0..(MAX_RESUMABLE_SESSIONS + 10) {
            let mut h = [0u8; 32];
            h[..8].copy_from_slice(&(i as u64).to_le_bytes());
            let _ = count_ledger.upsert(sample_record(&format!("sess_s_{i}"), "agy", h, 16));
        }
        assert_eq!(count_ledger.len(), MAX_RESUMABLE_SESSIONS);
    }

    #[test]
    fn non_destructive_config_predicate_and_offline_provider_purge_work() {
        let path = temp_store_path("compat-and-purge");
        let mut ledger = ResumableSessionLedger::empty_at(path.as_path());
        let hash = [55u8; 32];
        let rec_agy = sample_record("sess_agy", "agy", hash, 32);
        let rec_agy2 = sample_record("sess_agy2", "agy-2", hash, 32);
        let _ = ledger.upsert(rec_agy);
        ledger.upsert(rec_agy2).unwrap().persist().unwrap();

        // Passthrough mismatch leaves the record untouched in the ledger.
        assert!(
            ledger
                .take_by_hash("agy", &hash, |r| {
                    r.config.is_compatible_with(true, true, false, false)
                })
                .is_none()
        );
        assert_eq!(ledger.len(), 2);

        // Compatible request takes `agy` while leaving `agy-2` on disk.
        let (taken, snap) = ledger
            .take_by_hash("agy", &hash, |r| {
                r.config.is_compatible_with(true, false, true, true)
            })
            .expect("matching compatible record");
        assert_eq!(taken.session_id.as_str(), "sess_agy");
        snap.persist().unwrap();

        // Offline CLI purge removes `agy-2` from the persisted file.
        assert!(forget_provider_in_file(&path, "agy-2").unwrap());
        assert!(!forget_provider_in_file(&path, "agy-2").unwrap());

        let reopened = ResumableSessionLedger::open(path.as_path()).unwrap();
        assert!(reopened.is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
