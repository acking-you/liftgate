//! Opt-in full-context capture (`/api/telemetry/context-captures`).
//!
//! When enabled, every completed turn writes its complete context (message history split into
//! resident prefix and delta, reasoning, the `session/prompt` blocks sent to `agy acp`, and the
//! model output) to `~/.liftgate/context-captures/ctx-<task_id>.json`. An index file keeps the
//! list cheap to serve, and both a record-count and a disk quota evict the oldest captures.
//!
//! Failed turns are captured by default even while full capture is off, together with their
//! error and tool calls. Both kinds roll off in turn-completion order.
//!
//! Payloads are written off the async workers. Each completed turn first takes a
//! [`CaptureTicket`]: its sequence keeps the index in turn order however the writers finish, and
//! its generation lets clearing (or switching capture off) reject writers that are still running.

#![forbid(unsafe_code)]

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use liftgate_types::{
    config::{ContextCaptureDiskMib, ContextCaptureRecordLimit},
    harness_prompt::{CODEX_DISTILLED_PROMPT, PREVIOUS_CODEX_DISTILLED_PROMPT},
    telemetry::{
        ContextCaptureDetailResponse, ContextCaptureRecord, ContextCaptureSummary,
        ContextCapturesResponse, FullContextPayload, PromptTemplateReference,
    },
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const INDEX_FILE_NAME: &str = "index.json";
const PAYLOAD_FILE_PREFIX: &str = "ctx-";
const INDEX_SCHEMA_VERSION: u32 = 1;

/// Default for [`ContextCaptureConfig::max_pending_writes`].
pub const DEFAULT_MAX_PENDING_CAPTURE_WRITES: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

/// Startup configuration for [`ContextCaptureStore`].
#[derive(Clone, Debug)]
pub struct ContextCaptureConfig {
    /// Capture every completed turn (`false` by default).
    pub enabled: bool,
    /// Capture failed turns, with their request and tool calls, even when `enabled` is off
    /// (`true` by default). Failures share the same FIFO quota as successful captures.
    pub capture_failures: bool,
    pub max_records: ContextCaptureRecordLimit,
    pub max_disk: ContextCaptureDiskMib,
    /// Directory holding payload files and the index (`None` disables capture entirely).
    pub dir: Option<PathBuf>,
    /// Captures that may wait for, or be in the middle of, their disk write at once. A turn that
    /// completes while all of them are taken is skipped and counted instead of holding its
    /// payload in memory.
    pub max_pending_writes: NonZeroUsize,
}

impl Default for ContextCaptureConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            capture_failures: true,
            max_records: ContextCaptureRecordLimit::default(),
            max_disk: ContextCaptureDiskMib::default(),
            dir: None,
            max_pending_writes: DEFAULT_MAX_PENDING_CAPTURE_WRITES,
        }
    }
}

/// Runtime capture settings; `None` fields keep their current value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextCaptureUpdate {
    pub enabled: Option<bool>,
    pub capture_failures: Option<bool>,
    pub max_records: Option<ContextCaptureRecordLimit>,
    pub max_disk: Option<ContextCaptureDiskMib>,
}

/// Reservation taken when a turn completes, before its payload is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureTicket {
    /// Turn-completion order.
    seq: u64,
    /// [`ContextCaptureStore`] generation the turn completed in.
    generation: u64,
}

/// Outcome of [`ContextCaptureStore::commit`].
#[derive(Debug, PartialEq, Eq)]
pub enum CaptureCommit {
    /// Indexed; carries the older captures evicted to stay within quota.
    Stored(Vec<ContextCaptureRecord>),
    /// Captures were cleared, or capture was switched off, after the turn completed.
    Stale,
}

/// Failure while writing or reading a capture file.
#[derive(Debug, Error)]
pub enum ContextCaptureIoError {
    #[error("failed to serialize full-context capture `{task_id}`")]
    Serialize {
        task_id: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("full-context capture task id `{task_id}` cannot be used as a file name")]
    InvalidTaskId { task_id: String },
    #[error("failed to read full-context capture `{}`", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to decode full-context capture `{}`", path.display())]
    Decode {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct PersistedIndex {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    records: Vec<ContextCaptureRecord>,
}

/// File name for a captured payload; only `[A-Za-z0-9_-]` survive from the task id.
#[must_use]
pub fn payload_file_name(task_id: &str) -> Option<String> {
    let safe: String = task_id
        .chars()
        .take(96)
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!safe.is_empty()).then(|| format!("{PAYLOAD_FILE_PREFIX}{safe}.json"))
}

/// A committed capture and the order its turn completed in.
#[derive(Clone, Debug)]
struct StoredCapture {
    seq: u64,
    record: ContextCaptureRecord,
}

/// In-memory index of captured turns plus their quota bookkeeping.
pub struct ContextCaptureStore {
    enabled: bool,
    capture_failures: bool,
    max_records: ContextCaptureRecordLimit,
    max_disk: ContextCaptureDiskMib,
    dir: Option<PathBuf>,
    /// Oldest first, ordered by [`StoredCapture::seq`].
    records: VecDeque<StoredCapture>,
    stored_bytes: u64,
    revision: u64,
    persist_seq: u64,
    last_capture_seq: u64,
    /// Bumped by [`Self::clear`] and by switching capture off; older tickets become stale.
    generation: u64,
    skipped_records: u64,
}

impl ContextCaptureStore {
    /// Loads the persisted index, dropping entries whose payload file vanished, trimming to the
    /// configured quotas, and removing orphan payload files.
    #[must_use]
    pub fn load(config: ContextCaptureConfig) -> Self {
        let mut records: VecDeque<StoredCapture> = VecDeque::new();
        if let Some(dir) = config.dir.as_deref() {
            let index_path = dir.join(INDEX_FILE_NAME);
            match fs::read(&index_path) {
                Ok(bytes) => match serde_json::from_slice::<PersistedIndex>(&bytes) {
                    Ok(index) => {
                        records = index
                            .records
                            .into_iter()
                            .filter(|r| {
                                payload_file_name(&r.task_id)
                                    .is_some_and(|name| dir.join(name).is_file())
                            })
                            .zip(1_u64..)
                            .map(|(record, seq)| StoredCapture { seq, record })
                            .collect();
                    }
                    Err(err) => tracing::warn!(
                        path = %index_path.display(),
                        error = ?err,
                        "corrupt full-context capture index; starting empty"
                    ),
                },
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => tracing::warn!(
                    path = %index_path.display(),
                    error = ?err,
                    "failed to read full-context capture index; starting empty"
                ),
            }
        }
        let stored_bytes = records.iter().map(|c| c.record.payload_bytes).sum();
        let last_capture_seq = records.back().map_or(0, |c| c.seq);
        let mut store = Self {
            enabled: config.enabled,
            capture_failures: config.capture_failures,
            max_records: config.max_records,
            max_disk: config.max_disk,
            dir: config.dir,
            records,
            stored_bytes,
            revision: 1,
            persist_seq: 0,
            last_capture_seq,
            generation: 0,
            skipped_records: 0,
        };
        let evicted = store.trim_to_quota();
        store.remove_payload_files(&evicted);
        store.prune_orphans();
        store
    }

    /// `true` when new turns should be captured.
    #[must_use]
    pub const fn is_capturing(&self) -> bool {
        self.enabled && self.dir.is_some()
    }

    /// `true` when failed turns should be captured.
    #[must_use]
    pub const fn captures_failures(&self) -> bool {
        (self.enabled || self.capture_failures) && self.dir.is_some()
    }

    #[must_use]
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    #[must_use]
    pub fn summary(&self) -> ContextCaptureSummary {
        ContextCaptureSummary {
            revision: self.revision,
            enabled: self.enabled,
            capture_failures: self.capture_failures,
            max_records: self.max_records.get(),
            max_total_bytes: self.max_disk.bytes(),
            stored_records: self.records.len(),
            stored_bytes: self.stored_bytes,
            skipped_records: self.skipped_records,
            capture_dir: self.dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
        }
    }

    /// Captured turns, newest first.
    #[must_use]
    pub fn list(&self) -> ContextCapturesResponse {
        ContextCapturesResponse {
            summary: self.summary(),
            records: self
                .records
                .iter()
                .rev()
                .map(|c| c.record.clone())
                .collect(),
        }
    }

    /// Index row and payload path of a captured turn.
    #[must_use]
    pub fn locate(&self, task_id: &str) -> Option<(ContextCaptureRecord, PathBuf)> {
        let stored = self
            .records
            .iter()
            .rev()
            .find(|c| c.record.task_id == task_id)?;
        let path = self.dir.as_deref()?.join(payload_file_name(task_id)?);
        Some((stored.record.clone(), path))
    }

    /// Applies new settings and returns records evicted by a smaller quota.
    pub fn update_config(&mut self, update: ContextCaptureUpdate) -> Vec<ContextCaptureRecord> {
        let ContextCaptureUpdate {
            enabled,
            capture_failures,
            max_records,
            max_disk,
        } = update;
        let was_capturing = (self.enabled, self.captures_failures());
        if let Some(flag) = enabled {
            self.enabled = flag;
        }
        if let Some(flag) = capture_failures {
            self.capture_failures = flag;
        }
        if (was_capturing.0 && !self.enabled) || (was_capturing.1 && !self.captures_failures()) {
            // Writers still finishing turns from before the switch must not land after it.
            self.generation = self.generation.saturating_add(1);
        }
        if let Some(limit) = max_records {
            self.max_records = limit;
        }
        if let Some(quota) = max_disk {
            self.max_disk = quota;
        }
        self.revision = self.revision.saturating_add(1);
        self.trim_to_quota()
    }

    #[must_use]
    pub const fn settings(&self) -> ContextCaptureUpdate {
        ContextCaptureUpdate {
            enabled: Some(self.enabled),
            capture_failures: Some(self.capture_failures),
            max_records: Some(self.max_records),
            max_disk: Some(self.max_disk),
        }
    }

    /// Reserves the index position of a completed turn's capture before its payload is written.
    pub const fn reserve(&mut self) -> CaptureTicket {
        self.last_capture_seq = self.last_capture_seq.saturating_add(1);
        CaptureTicket {
            seq: self.last_capture_seq,
            generation: self.generation,
        }
    }

    /// `false` once captures were cleared, or capture was switched off, after `ticket` was taken.
    #[must_use]
    pub const fn accepts(&self, ticket: CaptureTicket) -> bool {
        ticket.generation == self.generation
    }

    /// A single payload larger than the entire budget must not displace the window.
    #[must_use]
    pub fn fits(&self, bytes: u64) -> bool {
        bytes <= self.max_disk.bytes()
    }

    /// Counts turns skipped because the write queue was full or one payload exceeded the quota.
    pub const fn note_skipped(&mut self) {
        self.skipped_records = self.skipped_records.saturating_add(1);
        self.revision = self.revision.saturating_add(1);
    }

    /// Adds a freshly written capture at its reserved position (writers finish out of order),
    /// replacing an older capture of the same task. Rejects tickets taken before the latest
    /// clear or switch-off.
    pub fn commit(&mut self, ticket: CaptureTicket, record: ContextCaptureRecord) -> CaptureCommit {
        if !self.accepts(ticket) {
            return CaptureCommit::Stale;
        }
        // The budget can shrink while the file is being written.
        if !self.fits(record.payload_bytes) {
            self.note_skipped();
            return CaptureCommit::Stored(vec![record]);
        }
        let seq = ticket.seq;
        if let Some(pos) = self
            .records
            .iter()
            .position(|c| c.record.task_id == record.task_id)
            && let Some(old) = self.records.remove(pos)
        {
            self.stored_bytes = self.stored_bytes.saturating_sub(old.record.payload_bytes);
        }
        self.stored_bytes = self.stored_bytes.saturating_add(record.payload_bytes);
        let at = self
            .records
            .iter()
            .rposition(|c| c.seq < seq)
            .map_or(0, |pos| pos.saturating_add(1));
        self.records.insert(at, StoredCapture { seq, record });
        self.revision = self.revision.saturating_add(1);
        CaptureCommit::Stored(self.trim_to_quota())
    }

    /// Drops every record and returns them so their files can be removed; captures still being
    /// written are rejected when they try to commit.
    pub fn clear(&mut self) -> Vec<ContextCaptureRecord> {
        self.stored_bytes = 0;
        self.skipped_records = 0;
        self.generation = self.generation.saturating_add(1);
        self.revision = self.revision.saturating_add(1);
        self.records.drain(..).map(|c| c.record).collect()
    }

    fn trim_to_quota(&mut self) -> Vec<ContextCaptureRecord> {
        let mut evicted = Vec::new();
        while self.records.len() > self.max_records.get()
            || (self.stored_bytes > self.max_disk.bytes() && !self.records.is_empty())
        {
            // Reserve establishes FIFO order even if payload writes finish out of order.
            let Some(old) = self.records.pop_front() else {
                break;
            };
            self.stored_bytes = self.stored_bytes.saturating_sub(old.record.payload_bytes);
            evicted.push(old.record);
        }
        if !evicted.is_empty() {
            self.revision = self.revision.saturating_add(1);
        }
        evicted
    }

    /// Serializes the index for an atomic write; `seq` orders concurrent writers.
    #[must_use]
    pub fn prepare_index(&mut self) -> Option<(PathBuf, u64, Vec<u8>)> {
        let path = self.dir.as_deref()?.join(INDEX_FILE_NAME);
        self.persist_seq = self.persist_seq.saturating_add(1);
        let index = PersistedIndex {
            version: INDEX_SCHEMA_VERSION,
            records: self.records.iter().map(|c| c.record.clone()).collect(),
        };
        match serde_json::to_vec_pretty(&index) {
            Ok(mut bytes) => {
                bytes.push(b'\n');
                Some((path, self.persist_seq, bytes))
            }
            Err(err) => {
                tracing::warn!(error = ?err, "failed to serialize full-context capture index");
                None
            }
        }
    }

    /// Best-effort removal of payload files belonging to `records`.
    pub fn remove_payload_files(&self, records: &[ContextCaptureRecord]) {
        let Some(dir) = self.dir.as_deref() else {
            return;
        };
        for record in records {
            if let Some(name) = payload_file_name(&record.task_id) {
                let _ = fs::remove_file(dir.join(name));
            }
        }
    }

    fn prune_orphans(&self) {
        let Some(dir) = self.dir.as_deref() else {
            return;
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let live: HashSet<String> = self
            .records
            .iter()
            .filter_map(|c| payload_file_name(&c.record.task_id))
            .collect();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with(PAYLOAD_FILE_PREFIX)
                && name.ends_with(".json")
                && !live.contains(&name)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Serializes a capture payload.
pub fn encode_payload(
    task_id: &str,
    payload: &FullContextPayload,
) -> Result<Vec<u8>, ContextCaptureIoError> {
    serde_json::to_vec(payload).map_err(|source| ContextCaptureIoError::Serialize {
        task_id: task_id.to_owned(),
        source,
    })
}

/// Reads a captured payload from disk.
pub fn read_payload(
    record: ContextCaptureRecord,
    path: &Path,
) -> Result<ContextCaptureDetailResponse, ContextCaptureIoError> {
    let bytes = fs::read(path).map_err(|source| ContextCaptureIoError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let payload =
        serde_json::from_slice(&bytes).map_err(|source| ContextCaptureIoError::Decode {
            path: path.to_path_buf(),
            source,
        })?;
    let prompt_reference =
        (record.harness_profile.as_deref() == Some("codex")).then_some(PromptTemplateReference {
            previous: PREVIOUS_CODEX_DISTILLED_PROMPT.into(),
            current: CODEX_DISTILLED_PROMPT.into(),
        });
    Ok(ContextCaptureDetailResponse {
        record,
        payload,
        prompt_reference,
    })
}
