use super::*;

#[derive(Debug, Error)]
pub(super) enum CachePersistError {
    #[error("failed to create cache telemetry directory `{}`", path.display())]
    CreateDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("failed to serialize cache telemetry state `{}`", path.display())]
    Serialize {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("failed to write temporary cache telemetry file `{}`", path.display())]
    WriteTemp {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("failed to atomically persist cache telemetry file `{}`", path.display())]
    Rename {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

struct TempUnlinkGuard {
    pub(super) path: Option<PathBuf>,
}

impl TempUnlinkGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempUnlinkGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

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
    pub(super) low_cache_records: VecDeque<LowCacheHitRecord>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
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
    records: &mut VecDeque<LowCacheHitRecord>,
    max_records: usize,
) -> Vec<LowCacheHitRecord> {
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

pub(super) fn write_bytes_atomic_private(
    target: &Path,
    bytes: &[u8],
) -> Result<(), CachePersistError> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CachePersistError::CreateDir {
            path: parent.to_path_buf(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache-telemetry.json");
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4().simple()));
    let mut temp_guard = TempUnlinkGuard::new(tmp_path.clone());

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts
        .open(&tmp_path)
        .map_err(|source| CachePersistError::WriteTemp {
            path: tmp_path.clone(),
            source,
        })?;
    file.write_all(bytes)
        .map_err(|source| CachePersistError::WriteTemp {
            path: tmp_path.clone(),
            source,
        })?;
    file.sync_all()
        .map_err(|source| CachePersistError::WriteTemp {
            path: tmp_path.clone(),
            source,
        })?;
    drop(file);

    fs::rename(&tmp_path, target).map_err(|source| CachePersistError::Rename {
        path: target.to_path_buf(),
        source,
    })?;
    temp_guard.disarm();
    Ok(())
}

pub(super) fn persist_cache_file_atomic(
    target: &Path,
    payload: &PersistedCacheTelemetryFile,
) -> Result<(), CachePersistError> {
    let mut json =
        serde_json::to_vec_pretty(payload).map_err(|source| CachePersistError::Serialize {
            path: target.to_path_buf(),
            source,
        })?;
    json.push(b'\n');
    write_bytes_atomic_private(target, &json)
}

/// Atomically updates a single boolean field inside `settings.json` (creating the file if absent)
/// while preserving all existing settings keys, and synchronizes any active sibling `daemon.json`
/// owned by the current process (`pid == std::process::id()`).
pub fn sync_settings_json_bool_field(settings_path: &Path, key: &str, value: bool) {
    sync_settings_json_fields(settings_path, &[(key, serde_json::Value::from(value))]);
}

/// Atomically sets `fields` inside `settings.json` (creating the file if absent) while preserving
/// all other keys, and mirrors them into a sibling `daemon.json` owned by this process.
pub fn sync_settings_json_fields(settings_path: &Path, fields: &[(&str, serde_json::Value)]) {
    let mut map: serde_json::Map<String, serde_json::Value> = match fs::read(settings_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(err) => {
            tracing::warn!(
                path = %settings_path.display(),
                error = ?err,
                "failed to read settings.json while syncing runtime settings"
            );
            return;
        }
    };
    for (key, value) in fields {
        map.insert((*key).to_owned(), value.clone());
    }
    match serde_json::to_vec_pretty(&map) {
        Ok(mut json) => {
            json.push(b'\n');
            if let Err(err) = write_bytes_atomic_private(settings_path, &json) {
                tracing::warn!(
                    path = %settings_path.display(),
                    error = ?err,
                    "failed to persist updated runtime settings to settings.json"
                );
            }
        }
        Err(err) => {
            tracing::warn!(
                path = %settings_path.display(),
                error = ?err,
                "failed to serialize updated settings.json"
            );
        }
    }

    if let Some(parent) = settings_path.parent() {
        let daemon_path = parent.join("daemon.json");
        if let Ok(daemon_bytes) = fs::read(&daemon_path)
            && let Ok(mut daemon_map) =
                serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&daemon_bytes)
            && daemon_map.get("pid").and_then(serde_json::Value::as_u64)
                == Some(u64::from(std::process::id()))
        {
            for (key, value) in fields {
                daemon_map.insert((*key).to_owned(), value.clone());
            }
            if let Ok(mut daemon_json) = serde_json::to_vec_pretty(&daemon_map) {
                daemon_json.push(b'\n');
                if let Err(err) = write_bytes_atomic_private(&daemon_path, &daemon_json) {
                    tracing::warn!(
                        path = %daemon_path.display(),
                        error = ?err,
                        "failed to persist updated runtime settings to daemon.json"
                    );
                }
            }
        }
    }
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

pub(super) fn sync_settings_json_cache_fields(
    settings_path: &Path,
    max_low_cache_records: LowCacheRecordLimit,
    low_cache_threshold_bps: CacheHitThresholdBps,
    capture_request_details: bool,
) {
    let mut map: serde_json::Map<String, serde_json::Value> = match fs::read(settings_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(err) => {
            tracing::warn!(
                path = %settings_path.display(),
                error = ?err,
                "failed to read settings.json while syncing cache telemetry config"
            );
            return;
        }
    };
    map.insert(
        "max_low_cache_records".to_owned(),
        serde_json::Value::from(max_low_cache_records.get()),
    );
    map.insert(
        "low_cache_threshold_bps".to_owned(),
        serde_json::Value::from(low_cache_threshold_bps.get()),
    );
    map.insert(
        "capture_low_cache_request_details".to_owned(),
        serde_json::Value::from(capture_request_details),
    );
    match serde_json::to_vec_pretty(&map) {
        Ok(mut json) => {
            json.push(b'\n');
            if let Err(err) = write_bytes_atomic_private(settings_path, &json) {
                tracing::warn!(
                    path = %settings_path.display(),
                    error = ?err,
                    "failed to persist updated cache config to settings.json"
                );
            }
        }
        Err(err) => {
            tracing::warn!(
                path = %settings_path.display(),
                error = ?err,
                "failed to serialize updated settings.json"
            );
        }
    }
}

/// Serializes cumulative ledger snapshots off the async runtime, holding one pending snapshot.
pub(crate) struct SnapshotWriter<T> {
    state: Mutex<SnapshotWriterState<T>>,
    idle_tx: tokio::sync::watch::Sender<bool>,
    _idle_rx: tokio::sync::watch::Receiver<bool>,
    pub(crate) write: fn(T, bool) -> bool,
}

struct SnapshotWriterState<T> {
    pub(super) waiting: Option<(u64, T)>,
    running: bool,
    newest_seq: u64,
    durable_seq: Option<u64>,
}

impl<T: Send + 'static> SnapshotWriter<T> {
    pub(crate) fn new(write: fn(T, bool) -> bool) -> Self {
        let (idle_tx, _idle_rx) = tokio::sync::watch::channel(true);
        Self {
            state: Mutex::new(SnapshotWriterState {
                waiting: None,
                running: false,
                newest_seq: 0,
                durable_seq: None,
            }),
            idle_tx,
            _idle_rx,
            write,
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, SnapshotWriterState<T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn submit(self: &Arc<Self>, seq: u64, snapshot: T) {
        {
            let mut state = self.lock_state();
            if seq <= state.newest_seq {
                return;
            }
            state.newest_seq = seq;
            state.waiting = Some((seq, snapshot));
            let _ = self.idle_tx.send(false);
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

    pub(crate) async fn wait_idle(&self) {
        let mut rx = self.idle_tx.subscribe();
        if !*rx.borrow() {
            let _ = rx.wait_for(|&idle| idle).await;
        }
    }

    pub(super) fn drain(&self) {
        loop {
            let (seq, next, predecessor_written) = {
                let mut state = self.lock_state();
                let Some((seq, next)) = state.waiting.take() else {
                    state.running = false;
                    let _ = self.idle_tx.send(true);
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
    match next.to_bytes() {
        Ok(bytes) => match write_bytes_atomic_private(&next.path, &bytes) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(path = %next.path.display(), error = ?err, "failed to persist usage ledger");
                false
            }
        },
        Err(err) => {
            tracing::warn!(error = ?err, "failed to serialize usage ledger");
            false
        }
    }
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
