use super::*;

use liftgate_state_file::{
    create_private_dir_all, read_json_lenient, update_json_private, write_compact_json_private,
    write_private,
};

type JsonObject = serde_json::Map<String, serde_json::Value>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct PersistedCacheTelemetryFile {
    #[serde(default = "default_persisted_schema_version")]
    version: u32,
    #[serde(default)]
    updated_at_unix_ms: u64,
    #[serde(default)]
    pub(super) max_low_cache_records: usize,
    #[serde(default)]
    pub(super) low_cache_threshold_bps: u16,
    #[serde(default = "default_true")]
    pub(super) capture_request_details: bool,
    #[serde(default)]
    pub(super) total_prompt_tokens: u64,
    #[serde(default)]
    pub(super) total_uncached_input_tokens: u64,
    #[serde(default)]
    pub(super) total_cached_read_tokens: u64,
    #[serde(default)]
    pub(super) total_cached_write_tokens: u64,
    #[serde(default)]
    pub(super) total_cache_creation: liftgate_types::acp::CacheCreation,
    #[serde(default)]
    pub(super) warm_prompt_tokens: u64,
    #[serde(default)]
    pub(super) warm_cached_read_tokens: u64,
    #[serde(default)]
    pub(super) evaluated_turns: u64,
    #[serde(default)]
    pub(super) warm_evaluated_turns: u64,
    #[serde(default)]
    pub(super) total_low_cache_turns: u64,
    #[serde(default)]
    pub(super) auxiliary_turns: u64,
    #[serde(default)]
    pub(super) auxiliary_prompt_tokens: u64,
    #[serde(default)]
    pub(super) low_cache_records: VecDeque<Arc<LowCacheHitRecord>>,
    #[serde(flatten)]
    extra: JsonObject,
}

pub(super) struct CacheTelemetryStore {
    pub(super) persist_path: Option<PathBuf>,
    pub(super) payload_dir: Option<PathBuf>,
    pub(super) settings_path: Option<PathBuf>,
    pub(super) max_low_cache_records: LowCacheRecordLimit,
    pub(super) low_cache_threshold_bps: CacheHitThresholdBps,
    pub(super) capture_request_details: bool,
    pub(super) revision: u64,
    persist_seq: u64,
    pub(super) pending_snapshot: crate::scheduler::PendingSnapshot,
    pub(super) file_state: PersistedCacheTelemetryFile,
}

impl CacheTelemetryStore {
    pub(super) fn from_config(config: CacheTelemetryConfig) -> Self {
        let payload_dir = config
            .persist_path
            .as_deref()
            .and_then(Path::parent)
            .map(|parent| parent.join("low-cache-payloads"));
        let mut file_state = config
            .persist_path
            .as_deref()
            .and_then(load_persisted_cache_file)
            .unwrap_or_default();

        file_state.version = PERSISTED_CACHE_SCHEMA_VERSION;
        file_state.max_low_cache_records = config.max_low_cache_records.get();
        file_state.low_cache_threshold_bps = config.low_cache_threshold_bps.get();
        file_state.capture_request_details = config.capture_request_details;
        let evicted = trim_records_to_cap(
            &mut file_state.low_cache_records,
            config.max_low_cache_records.get(),
        );
        remove_payload_files(payload_dir.as_deref(), &evicted);
        prune_orphan_payload_files(payload_dir.as_deref(), &file_state.low_cache_records);

        Self {
            persist_path: config.persist_path,
            payload_dir,
            settings_path: config.settings_path,
            max_low_cache_records: config.max_low_cache_records,
            low_cache_threshold_bps: config.low_cache_threshold_bps,
            capture_request_details: config.capture_request_details,
            revision: 1,
            persist_seq: 0,
            pending_snapshot: Default::default(),
            file_state,
        }
    }

    pub(super) fn summary(&self) -> CacheTelemetrySummary {
        let f = &self.file_state;
        CacheTelemetrySummary {
            revision: self.revision,
            max_low_cache_records: self.max_low_cache_records.get(),
            low_cache_threshold_bps: self.low_cache_threshold_bps.get(),
            capture_request_details: self.capture_request_details,
            persisted_path: self
                .persist_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            payload_dir: self
                .payload_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            total_prompt_tokens: f.total_prompt_tokens,
            total_uncached_input_tokens: f.total_uncached_input_tokens,
            total_cached_read_tokens: f.total_cached_read_tokens,
            total_cached_write_tokens: f.total_cached_write_tokens,
            total_cache_creation: f.total_cache_creation,
            total_cache_hit_rate_bps: compute_cache_hit_bps(
                f.total_cached_read_tokens,
                f.total_prompt_tokens,
            ),
            warm_prompt_tokens: f.warm_prompt_tokens,
            warm_cached_read_tokens: f.warm_cached_read_tokens,
            warm_cache_hit_rate_bps: compute_cache_hit_bps(
                f.warm_cached_read_tokens,
                f.warm_prompt_tokens,
            ),
            evaluated_turns: f.evaluated_turns,
            warm_evaluated_turns: f.warm_evaluated_turns,
            total_low_cache_turns: f.total_low_cache_turns,
            stored_low_cache_count: f.low_cache_records.len(),
            auxiliary_turns: f.auxiliary_turns,
            auxiliary_prompt_tokens: f.auxiliary_prompt_tokens,
        }
    }

    pub(super) fn prepare_persist_payload(
        &mut self,
        now_ms: u64,
    ) -> Option<(PathBuf, u64, PersistedCacheTelemetryFile)> {
        self.pending_snapshot.take();
        let path = self.persist_path.clone()?;
        self.persist_seq = self.persist_seq.saturating_add(1);
        self.file_state.version = PERSISTED_CACHE_SCHEMA_VERSION;
        self.file_state.updated_at_unix_ms = now_ms;
        self.file_state.max_low_cache_records = self.max_low_cache_records.get();
        self.file_state.low_cache_threshold_bps = self.low_cache_threshold_bps.get();
        self.file_state.capture_request_details = self.capture_request_details;
        Some((path, self.persist_seq, self.file_state.clone()))
    }
}

pub(super) fn trim_records_to_cap(
    records: &mut VecDeque<Arc<LowCacheHitRecord>>,
    max_records: usize,
) -> Vec<Arc<LowCacheHitRecord>> {
    let mut evicted = Vec::new();
    while records.len() > max_records {
        if let Some(old) = records.pop_front() {
            evicted.push(old);
        } else {
            break;
        }
    }
    evicted
}

fn load_persisted_cache_file(path: &Path) -> Option<PersistedCacheTelemetryFile> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = ?err,
                "failed to read persisted cache telemetry file; starting with empty store"
            );
            return None;
        }
    };
    match serde_json::from_slice::<PersistedCacheTelemetryFile>(&bytes) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = ?err,
                "corrupt persisted cache telemetry JSON; starting with empty store"
            );
            None
        }
    }
}

fn prepare_telemetry_dir(target: &Path) -> Result<(), StateFileError> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

pub(super) fn write_bytes_atomic_private(
    target: &Path,
    bytes: &[u8],
) -> Result<(), StateFileError> {
    prepare_telemetry_dir(target)?;
    write_private(target, bytes)
}

pub(super) fn persist_cache_file_atomic(
    target: &Path,
    payload: &PersistedCacheTelemetryFile,
) -> Result<(), StateFileError> {
    prepare_telemetry_dir(target)?;
    write_compact_json_private(target, payload)
}

/// Settings by their names in `settings.json`.
pub type SettingValues = Vec<(&'static str, serde_json::Value)>;

/// Changes settings of the running gateway with `apply`, and saves the values that it returns.
/// The next change waits until this one is saved, so the files end up with what came last. The
/// gateway uses the new values even if they cannot be saved.
pub fn change_settings<T>(
    settings_path: Option<&Path>,
    apply: impl FnOnce() -> (T, SettingValues),
) -> (T, Result<(), StateFileError>) {
    static CHANGE: Mutex<()> = Mutex::new(());
    let _change = CHANGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (result, fields) = apply();
    let saved = settings_path
        .filter(|_| !fields.is_empty())
        .map_or(Ok(()), |path| save_settings(path, fields));
    if let Err(error) = &saved {
        tracing::warn!(?error, "failed to persist runtime settings");
    }
    (result, saved)
}

/// Atomically sets `fields` inside `settings.json` (creating the file if absent) while preserving
/// all other keys, and mirrors them into a sibling `daemon.json` owned by this process. There they
/// no longer count as given by the command line, so a restart keeps the new values.
fn save_settings(settings_path: &Path, fields: SettingValues) -> Result<(), StateFileError> {
    let named = || {
        let fields = fields.iter();
        fields.map(|(name, value)| ((*name).to_owned(), value.clone()))
    };
    update_json_private::<JsonObject, StateFileError>(settings_path, |file| {
        file.extend(named());
        Ok(())
    })?;
    let state_path = settings_path.with_file_name("daemon.json");
    let mirrored =
        update_json_private::<JsonObject, Option<StateFileError>>(&state_path, |state| {
            let owner = state.get("pid").and_then(serde_json::Value::as_u64);
            if owner != Some(u64::from(std::process::id())) {
                return Err(None);
            }
            state.extend(named());
            if let Some(given) = state
                .get_mut("command_line")
                .and_then(serde_json::Value::as_object_mut)
            {
                given.retain(|name, _| fields.iter().all(|(key, _)| name != key));
            }
            Ok(())
        });
    match mirrored {
        Err(Some(error)) if is_option(&state_path, &fields) => Err(error),
        Err(Some(error)) => {
            tracing::warn!(?error, "failed to update the state of the gateway");
            Ok(())
        }
        // Without a state of this gateway there is nothing to mirror.
        Ok(_) | Err(None) => Ok(()),
    }
}

/// Whether a restart would use what the command line gave for one of `fields`, not the file.
fn is_option(state_path: &Path, fields: &[(&str, serde_json::Value)]) -> bool {
    let state = read_json_lenient::<JsonObject>(state_path).unwrap_or_default();
    let given = state
        .get("command_line")
        .and_then(serde_json::Value::as_object);
    given.is_some_and(|given| fields.iter().any(|(name, _)| given.contains_key(*name)))
}

pub(super) fn remove_capture_files(dir: Option<&Path>, records: &[ContextCaptureRecord]) {
    let Some(dir) = dir else {
        return;
    };
    for record in records {
        if let Some(name) = payload_file_name(&record.task_id) {
            let _ = fs::remove_file(dir.join(name));
        }
    }
}

/// Serializes cumulative ledger snapshots off the async runtime, holding one pending snapshot.
pub(super) struct SnapshotWriter<T> {
    state: Mutex<SnapshotWriterState<T>>,
    pub(super) write: fn(T, bool) -> bool,
}

struct SnapshotWriterState<T> {
    pub(super) waiting: Option<(u64, T)>,
    running: bool,
    newest_seq: u64,
    durable_seq: Option<u64>,
}

impl<T: Send + 'static> SnapshotWriter<T> {
    pub(super) fn new(write: fn(T, bool) -> bool) -> Self {
        Self {
            state: Mutex::new(SnapshotWriterState {
                waiting: None,
                running: false,
                newest_seq: 0,
                durable_seq: None,
            }),
            write,
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, SnapshotWriterState<T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn submit(self: &Arc<Self>, seq: u64, snapshot: T) {
        {
            let mut state = self.lock_state();
            if seq <= state.newest_seq {
                return;
            }
            state.newest_seq = seq;
            state.waiting = Some((seq, snapshot));
            if state.running {
                return;
            }
            state.running = true;
        }
        let writer = Arc::clone(self);
        let job = move || writer.drain();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => drop(handle.spawn_blocking(job)),
            Err(_) => job(),
        }
    }

    pub(super) fn drain(&self) {
        loop {
            let (seq, next, predecessor_written) = {
                let mut state = self.lock_state();
                let Some((seq, next)) = state.waiting.take() else {
                    state.running = false;
                    return;
                };
                (
                    seq,
                    next,
                    state
                        .durable_seq
                        .is_some_and(|last| last.checked_add(1) == Some(seq)),
                )
            };
            let written = (self.write)(next, predecessor_written);
            // A failed append may leave a partial line. The next write must replace the file.
            self.lock_state().durable_seq = written.then_some(seq);
        }
    }
}

pub(super) fn write_usage_snapshot(next: PreparedLedger, _: bool) -> bool {
    write_serialized(&next.path, next.to_bytes(), "usage ledger")
}

/// Writes a ledger snapshot serialized outside the hub lock; whether `what` reached `path`.
fn write_serialized(path: &Path, bytes: serde_json::Result<Vec<u8>>, what: &str) -> bool {
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(error = ?err, "failed to serialize {what}");
            return false;
        }
    };
    match write_bytes_atomic_private(path, &bytes) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = ?err, "failed to persist {what}");
            false
        }
    }
}

pub(super) fn write_quota_samples_snapshot(next: PreparedQuotaLedger, _: bool) -> bool {
    write_serialized(&next.path, next.to_bytes(), "quota samples")
}

pub(super) fn write_tool_failure_snapshot(
    next: PendingLedgerFlush,
    predecessor_written: bool,
) -> bool {
    match next.flush(predecessor_written) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(path = %next.path().display(), error = ?err, "failed to persist tool-failures.jsonl ledger");
            false
        }
    }
}

/// Response served by `GET /api/telemetry/tool-failures`.
#[derive(Clone, Debug, Serialize)]
pub struct PersistedToolFailuresResponse {
    pub summary: ToolCallTelemetrySummary,
    pub entries: Vec<ToolFailureEntry>,
}
