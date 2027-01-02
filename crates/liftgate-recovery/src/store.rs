use crate::disk::Disk;
use crate::history::{Delivery, History};
use crate::model::*;
use liftgate_types::canonical::{CanonicalPart, ToolMatchFailure, normalize_tool_call_stem};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;

// Bound even a gateway that accepts arbitrary local traffic. Under pressure
// evict only the oldest inactive, file-free metadata.
const LIMIT: usize = 32_768;
struct Book {
    admissions: BTreeSet<String>,
    rows: BTreeMap<String, Record>,
    dirty: BTreeSet<String>,
    policy: Policy,
    last_scan_ms: u64,
    orphaned: usize,
    errors: usize,
}
struct Inner {
    book: Mutex<Book>,
    disk: Option<Disk>,
    /// Only blocking workers take this lock. Never do I/O with the book held.
    writer: Mutex<()>,
    write: Arc<Notify>,
    changed: Notify,
}

#[derive(Clone)]
pub struct Store(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A claim spans request parsing and the first receipt, closing the race
/// between two simultaneous requests carrying the same correlation ID.
pub struct Admission {
    store: Store,
    id: String,
}
impl Drop for Admission {
    fn drop(&mut self) {
        lock(&self.store.0.book).admissions.remove(&self.id);
    }
}

impl Store {
    pub fn admit(&self, id: &str) -> Option<Admission> {
        let mut book = lock(&self.0.book);
        if !valid_id(id)
            || book.rows.contains_key(id)
            || book.admissions.len() >= 1024
            || !book.admissions.insert(id.to_owned())
        {
            return None;
        }
        Some(Admission {
            store: self.clone(),
            id: id.to_owned(),
        })
    }

    pub(crate) async fn confirm(&self, id: &str) {
        let Some(row) = self.detail(id) else {
            return;
        };
        if row.status != Status::Loading {
            return;
        }
        let at = now();
        if row.files == Files::Present {
            let store = self.clone();
            let id = id.to_owned();
            let _ = blocking(move || {
                let _io = lock(&store.0.writer);
                store.erase(&id);
                Ok(())
            })
            .await;
        }
        self.edit(id, |r| {
            if r.status != Status::Loading {
                return;
            }
            r.acknowledged_ms = Some(at);
            r.elapsed_ms = Some(at.saturating_sub(r.created_ms));
            r.accessed_ms = at;
            r.status = Status::Running;
        });
    }

    /// Open once for a serving registry, never in a client-side status reader.
    pub fn open(root: Option<&Path>) -> Self {
        let mut book = Book {
            admissions: BTreeSet::new(),
            rows: BTreeMap::new(),
            dirty: BTreeSet::new(),
            policy: Policy::default(),
            last_scan_ms: now(),
            orphaned: 0,
            errors: 0,
        };
        let disk = root.and_then(|dir| {
            let disk = Disk::open(dir).ok()?;
            book.policy = disk.policy().ok()?;
            let (cleaned, issues) = disk.remove_orphans(LIMIT).ok()?;
            book.orphaned = cleaned;
            book.errors += issues;
            let at = now();
            let issues = disk
                .restore(
                    |mut row| {
                        let mut dirty = false;
                        if row.protected() {
                            row.failed(Failure::Interrupted, at);
                            dirty = true;
                        }
                        if row.disk_bytes() != 0 {
                            if disk.erase(&row.id).is_ok() {
                                row.deleted_ms = Some(at);
                                row.files = Files::Reclaimed;
                            } else {
                                row.files = Files::CleanupFailed;
                            }
                            dirty = true;
                        }
                        row.schedule(book.policy);
                        if dirty {
                            book.dirty.insert(row.id.clone());
                        }
                        book.rows.insert(row.id.clone(), row);
                    },
                    LIMIT,
                )
                .ok()?;
            book.errors += issues;
            Some(disk)
        });
        if root.is_some() && disk.is_none() {
            book.errors += 1;
        }
        let store = Self(Arc::new(Inner {
            book: Mutex::new(book),
            disk,
            writer: Mutex::new(()),
            write: Arc::new(Notify::new()),
            changed: Notify::new(),
        }));
        store.worker();
        store
    }

    fn worker(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak = Arc::downgrade(&self.0);
        let write = Arc::clone(&self.0.write);
        runtime.spawn(async move {
            loop {
                let Some(inner) = weak.upgrade() else { break };
                let remaining = {
                    let book = lock(&inner.book);
                    (book.last_scan_ms + book.policy.scan_seconds * 1000).saturating_sub(now())
                };
                drop(inner);
                let _ = tokio::time::timeout(
                    Duration::from_millis(remaining.min(60_000)),
                    write.notified(),
                )
                .await;
                let Some(inner) = weak.upgrade() else { break };
                let store = Store(inner);
                let _ = tokio::task::spawn_blocking(move || {
                    let _io = lock(&store.0.writer);
                    let due = {
                        let book = lock(&store.0.book);
                        now() >= book.last_scan_ms + book.policy.scan_seconds * 1000
                    };
                    if due {
                        store.sweep(None, 0);
                    }
                    store.flush();
                })
                .await;
            }
        });
        self.0.write.notify_one();
    }

    fn changed(&self) {
        self.0.changed.notify_waiters();
        self.0.write.notify_one();
    }

    pub(crate) fn edit(&self, id: &str, update: impl FnOnce(&mut Record)) {
        {
            let mut book = lock(&self.0.book);
            let policy = book.policy;
            let Some(row) = book.rows.get_mut(id) else {
                return;
            };
            update(row);
            row.schedule(policy);
            book.dirty.insert(id.to_owned());
        }
        self.changed();
    }

    fn flush(&self) {
        let dirty = std::mem::take(&mut lock(&self.0.book).dirty);
        let Some(disk) = &self.0.disk else { return };
        for id in dirty {
            let row = self.detail(&id);
            if disk.record(&id, row.as_ref()).is_err() {
                let mut book = lock(&self.0.book);
                book.errors += 1;
                book.dirty.insert(id);
            }
        }
    }

    pub fn begin(&self, turn: Turn<'_>) -> Result<Session, Failure> {
        let row = turn.record();
        let id = row.id.clone();
        {
            let mut book = lock(&self.0.book);
            if !valid_id(&id) || book.rows.contains_key(&id) {
                return Err(Failure::Replay);
            }
            if book.rows.len() >= LIMIT {
                let oldest = book
                    .rows
                    .values()
                    .filter(|r| !r.protected() && r.disk_bytes() == 0)
                    .min_by_key(|r| r.accessed_ms)
                    .map(|r| r.id.clone())
                    .ok_or(Failure::Capacity)?;
                book.rows.remove(&oldest);
                book.dirty.insert(oldest);
            }
            book.dirty.insert(id.clone());
            book.rows.insert(id.clone(), row);
        }
        self.changed();
        Ok(Session {
            completed: Mutex::default(),
            reader: crate::Reader::new(self.clone(), id.clone()),
            store: self.clone(),
            id,
            finished: false,
        })
    }

    pub fn detail(&self, id: &str) -> Option<Record> {
        lock(&self.0.book).rows.get(id).cloned()
    }

    /// A streaming gateway receives a receipt only after submission, an
    /// explicit failure, or a bounded wait. No model bytes are consumed here.
    pub async fn receipt(&self, id: &str, usage: &str, wait: Duration) -> Option<Record> {
        let ready = async {
            loop {
                let changed = self.0.changed.notified();
                if let Some(row) = self.detail(id)
                    && row.usage_id.as_deref() == Some(usage)
                    && row.status != Status::Loading
                {
                    return row;
                }
                changed.await;
            }
        };
        tokio::time::timeout(wait, ready).await.ok().or_else(|| {
            self.detail(id)
                .filter(|r| r.usage_id.as_deref() == Some(usage))
        })
    }

    pub fn page(&self, filter: &str, offset: usize, limit: usize) -> Page {
        let book = lock(&self.0.book);
        let mut stats = Stats::default();
        let mut matches = Vec::new();
        for row in book.rows.values() {
            let p2 = row.stage == Stage::P2 || row.failed_stage == Some(Stage::P2);
            stats.total += 1;
            stats.active += usize::from(row.protected());
            stats.imports += usize::from(p2);
            stats.successful += usize::from(p2 && row.acknowledged_ms.is_some());
            stats.failed += usize::from(row.failure.is_some());
            stats.waiting += usize::from(row.status == Status::Waiting);
            stats.disk_bytes = stats.disk_bytes.saturating_add(row.disk_bytes());
            stats.reclaimed += u64::from(row.files == Files::Reclaimed);
            *stats.sources.entry(row.source.clone()).or_default() += 1;
            *stats.stages.entry(format!("{:?}", row.stage)).or_default() += 1;
            if filter.is_empty()
                || row.id.contains(filter)
                || row
                    .usage_id
                    .as_deref()
                    .is_some_and(|id| id.contains(filter))
                || row.source == filter
                || row.model.contains(filter)
                || (filter == "P2" && p2)
                || row
                    .source_model
                    .as_deref()
                    .is_some_and(|m| m.contains(filter))
                || (filter == "active" && row.protected())
                || (filter == "failed" && row.failure.is_some())
                || (filter == "waiting" && row.status == Status::Waiting)
                || (filter == "P0" && row.stage == Stage::P0)
                || (filter == "P1" && row.stage == Stage::P1)
                || (filter == "P3" && row.stage == Stage::P3)
            {
                matches.push(row);
            }
        }
        matches.sort_unstable_by_key(|row| std::cmp::Reverse((row.created_ms, &row.id)));
        Page {
            policy: book.policy,
            stats,
            matched: matches.len(),
            records: matches
                .into_iter()
                .skip(offset)
                .take(limit.clamp(1, 100))
                .cloned()
                .collect(),
            last_scan_ms: book.last_scan_ms,
            orphaned: book.orphaned,
            storage_errors: book.errors,
            storage_ready: self.0.disk.is_some(),
        }
    }

    pub async fn set_policy(&self, policy: Policy) -> Result<(), Failure> {
        if !policy.valid() {
            return Err(Failure::Rejected);
        }
        let store = self.clone();
        blocking(move || {
            let _io = lock(&store.0.writer);
            store
                .0
                .disk
                .as_ref()
                .ok_or(Failure::StorageUnavailable)?
                .set_policy(policy)
                .map_err(|_| Failure::StorageUnavailable)?;
            {
                let mut book = lock(&store.0.book);
                book.policy = policy;
                for row in book.rows.values_mut() {
                    row.schedule(policy);
                }
            }
            store.sweep(None, 0);
            store.flush();
            store.changed();
            Ok(())
        })
        .await
    }

    pub async fn collect(&self, id: Option<String>) -> Result<Collection, Failure> {
        let store = self.clone();
        blocking(move || {
            let _io = lock(&store.0.writer);
            if let Some(id) = &id {
                let row = store.detail(id).ok_or(Failure::Rejected)?;
                if row.protected() {
                    return Err(Failure::Interrupted);
                }
            }
            let result = store.sweep(id.as_deref(), 0);
            store.flush();
            Ok(result)
        })
        .await
    }

    /// Serialized with staging and explicit deletion. A protected record
    /// never becomes a GC candidate, even above the high water mark.
    fn sweep(&self, one: Option<&str>, reserve: u64) -> Collection {
        let at = now();
        let mut report = Collection::default();
        let (mut bytes, policy, mut candidates) = {
            let mut book = lock(&self.0.book);
            if one.is_none() && reserve == 0 {
                book.last_scan_ms = at;
            }
            let mut candidates = Vec::new();
            let mut used = 0_u64;
            for row in book.rows.values() {
                used = used.saturating_add(row.disk_bytes());
                if one.is_some_and(|id| id != row.id) {
                    continue;
                }
                if row.protected() {
                    report.protected += 1;
                    continue;
                }
                candidates.push((row.accessed_ms, row.id.clone()));
            }
            (used, book.policy, candidates)
        };
        candidates.sort_unstable();
        let pressure = one.is_none()
            && bytes.saturating_add(reserve) >= policy.capacity_bytes * policy.high_percent / 100;
        let low = policy.capacity_bytes * policy.low_percent / 100;
        for (_, id) in candidates {
            let Some(row) = self.detail(&id) else {
                continue;
            };
            if row.protected() {
                continue;
            }
            let due = row.reclaim_ms.is_some_and(|t| t <= at);
            if row.retired_ms.is_some() {
                if due && one.is_none() {
                    let mut book = lock(&self.0.book);
                    book.rows.remove(&id);
                    book.dirty.insert(id);
                }
                continue;
            }
            if one.is_none()
                && !due
                && !(pressure && bytes.saturating_add(reserve) > low && row.disk_bytes() > 0)
            {
                continue;
            }
            if row.disk_bytes() > 0 {
                if !self.erase(&id) {
                    report.errors += 1;
                    continue;
                }
                report.freed_bytes = report.freed_bytes.saturating_add(row.disk_bytes());
                bytes = bytes.saturating_sub(row.disk_bytes());
            }
            self.edit(&id, |r| r.retired_ms = Some(at));
            report.reclaimed += 1;
        }
        report
    }

    fn erase(&self, id: &str) -> bool {
        let clean = self
            .0
            .disk
            .as_ref()
            .is_some_and(|disk| disk.erase(id).is_ok());
        if !clean {
            lock(&self.0.book).errors += 1;
        }
        self.edit(id, |row| {
            if clean {
                row.files = Files::Reclaimed;
                row.deleted_ms = Some(now());
            } else {
                row.files = Files::CleanupFailed;
            }
        });
        clean
    }

    fn stage(&self, id: &str, bytes: &[u8], fork: bool) -> Result<Vec<u8>, Failure> {
        let _io = lock(&self.0.writer);
        let disk = self.0.disk.as_ref().ok_or(Failure::StorageUnavailable)?;
        let size = bytes.len() as u64;
        let (policy, used) = {
            let book = lock(&self.0.book);
            (book.policy, used_bytes(&book))
        };
        if size > policy.history_bytes {
            return Err(Failure::HistoryTooLarge);
        }
        if size.saturating_add(used) >= policy.capacity_bytes * policy.high_percent / 100 {
            self.sweep(None, size);
        }
        {
            let mut book = lock(&self.0.book);
            if used_bytes(&book).saturating_add(size) > policy.capacity_bytes {
                return Err(Failure::Capacity);
            }
            let row = book.rows.get_mut(id).ok_or(Failure::Cancelled)?;
            if row.status != Status::Loading || row.files != Files::None {
                return Err(Failure::Cancelled);
            }
            row.file_bytes = size;
            row.files = Files::Staging;
            book.dirty.insert(id.to_owned());
        }
        self.flush();
        let loaded = disk
            .roundtrip(id, bytes, fork)
            .map_err(|_| Failure::Integrity)?;
        self.edit(id, |row| row.files = Files::Present);
        if !self
            .detail(id)
            .is_some_and(|row| row.status == Status::Loading)
        {
            self.erase(id);
            return Err(Failure::Cancelled);
        }
        Ok(loaded)
    }
}

fn used_bytes(book: &Book) -> u64 {
    book.rows
        .values()
        .fold(0_u64, |n, r| n.saturating_add(r.disk_bytes()))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Failure::StorageUnavailable)?
}

/// A request holds the only active lease. Cancellation and early returns
/// cannot strand a permanently protected record.
pub struct Session {
    reader: crate::Reader,
    completed: Mutex<Completed>,
    store: Store,
    id: String,
    finished: bool,
}

#[derive(Default)]
struct Completed {
    ids: BTreeSet<String>,
    current: BTreeSet<[u8; 32]>,
    earlier: BTreeSet<[u8; 32]>,
}

fn call_fingerprint(name: &str, arguments: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.update([0]);
    if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(arguments) {
        json.sort_all_objects();
        h.update(json.to_string());
    } else {
        h.update(arguments.as_bytes());
    }
    h.finalize().into()
}
/// Write-only capability for one physical turn. The PTY takes it once at
/// submission and cannot look up another owner or a later turn.
pub struct Reporter {
    store: Store,
    id: String,
}

impl Reporter {
    /// Late native MCP readings are shared with a metered sibling. Do not
    /// refresh the lease, GC deadlines, status, or replace existing usage.
    pub fn shared_usage(&self, usage: liftgate_types::acp::AcpUsage) {
        if usage.total_tokens == 0 {
            return;
        }
        self.store.edit(&self.id, |r| {
            if matches!(r.status, Status::Completed | Status::Waiting)
                && r.transfer.native_usage.is_none()
            {
                r.transfer.native_usage = Some(usage);
                r.transfer.usage_shared = true;
            }
        });
    }

    pub fn terminal(&self, sample: crate::Terminal) {
        self.store.edit(&self.id, |r| {
            r.transfer.terminal = Some(sample);
        });
    }
}

impl Session {
    pub fn can_export(&self) -> bool {
        self.store.0.disk.is_some()
    }

    pub fn paste_limit(&self) -> usize {
        lock(&self.store.0.book).policy.paste_bytes
    }

    pub fn reporter(&self) -> Reporter {
        Reporter {
            store: self.store.clone(),
            id: self.id.clone(),
        }
    }

    /// Applies to this imported turn only, never an unrelated user request.
    /// The lookup happens after tool alias resolution and schema validation.
    pub fn already_completed(&self, name: &str, arguments: &str, native_id: Option<&str>) -> bool {
        let completed = lock(&self.completed);
        if completed.ids.is_empty() {
            return false;
        }
        if native_id.is_some_and(|id| completed.ids.contains(normalize_tool_call_stem(id))) {
            return true;
        }
        let key = call_fingerprint(name, arguments);
        completed.current.contains(&key)
            || (native_id.is_none() && completed.earlier.contains(&key))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn target(
        &self,
        model: &str,
        auxiliary: Option<liftgate_types::canonical::AuxiliaryTaskKind>,
    ) {
        use liftgate_types::canonical::AuxiliaryTaskKind;
        self.store.edit(&self.id, |r| {
            if auxiliary == Some(AuxiliaryTaskKind::AwayRecapOrSuggestion) && r.model != model {
                r.recap_for_model = Some(std::mem::replace(&mut r.model, model.to_owned()));
            } else {
                r.model = model.to_owned();
            }
        });
    }

    pub fn first_tool(&self) {
        self.store.edit(&self.id, |r| {
            r.transfer
                .first_tool_ms
                .get_or_insert(now().saturating_sub(r.created_ms));
        });
    }

    /// First forwarded event per kind. Never persist a summary or response.
    pub fn first_output(&self, body: Option<crate::BodySource>) {
        self.store.edit(&self.id, |r| {
            let ms = now().saturating_sub(r.created_ms);
            if let Some(source) = body {
                r.transfer.first_text_ms.get_or_insert(ms);
                r.transfer.text_source.get_or_insert(source);
            } else {
                r.transfer.first_summary_ms.get_or_insert(ms);
                r.transfer
                    .summary_source
                    .get_or_insert(crate::SummarySource::Transcript);
            }
        });
    }

    pub fn bind(&self, reference: String) {
        if reference.len() == 24 && reference.bytes().all(|b| b.is_ascii_hexdigit()) {
            self.store
                .edit(&self.id, |r| r.session_ref = Some(reference));
        }
    }

    pub fn classify(&self, stage: Stage) {
        self.store.edit(&self.id, |r| {
            if r.status == Status::Loading {
                r.stage = stage;
            }
        });
    }

    fn remember_tools(&self, history: &History<'_>) {
        // Only a completed assistant reply followed by a new user turn
        // separates operations. A note appended to a result does not.
        let boundary = crate::reply_boundary(history.messages).unwrap_or(0);
        let mut completed = Completed::default();
        for (index, message) in history.messages.iter().enumerate() {
            for part in &message.parts {
                if let CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                } = part
                {
                    completed
                        .ids
                        .insert(normalize_tool_call_stem(call_id).to_owned());
                    let calls = if index < boundary {
                        &mut completed.earlier
                    } else {
                        &mut completed.current
                    };
                    calls.insert(call_fingerprint(name, arguments));
                }
            }
        }
        *lock(&self.completed) = completed;
    }

    pub async fn fork(
        &self,
        plan: crate::ForkPlan<'_>,
        model: &str,
        cwd: &std::path::Path,
    ) -> Result<crate::Replay, Failure> {
        let limit = lock(&self.store.0.book).policy.history_bytes;
        // Match the CLI's real work directory, including /var -> /private/var.
        let workspace = tokio::fs::canonicalize(cwd)
            .await
            .map_err(|_| Failure::Integrity)?;
        let history = plan.history;
        let crate::replay::Export {
            bytes,
            answer_id,
            prefix,
            images,
            tokens,
        } = plan.export(model, &workspace, limit)?;
        let store = self.store.clone();
        let id = self.id.clone();
        let export_bytes = bytes.len() as u64;
        let file = blocking(move || {
            store.stage(&id, &bytes, true)?;
            store
                .0
                .disk
                .as_ref()
                .ok_or(Failure::StorageUnavailable)?
                .export_path(&id)
                .map_err(|_| Failure::Integrity)
        })
        .await?;
        self.remember_tools(&history);
        self.store
            .edit(&self.id, |row| row.estimated_tokens = tokens);
        Ok(crate::Replay {
            file,
            answer_id,
            export_bytes,
            prefix,
            images,
        })
    }

    pub async fn import(&self, history: History<'_>) -> Result<Delivery, Failure> {
        let limit = lock(&self.store.0.book).policy.history_bytes;
        let encoded = history.encode(limit)?;
        let store = self.store.clone();
        let id = self.id.clone();
        let restored = blocking(move || store.stage(&id, &encoded, false)).await?;
        let delivery = history.restore(&restored)?;
        self.remember_tools(&history);
        self.store
            .edit(&self.id, |r| r.estimated_tokens = delivery.estimated_tokens);
        Ok(delivery)
    }

    /// The original PTY must report an exact UserPromptSubmit before this
    /// method is called. Writing the file or queuing a paste is insufficient.
    pub async fn accepted(&self) {
        self.store.edit(&self.id, |r| {
            r.transfer.submitted_ms.get_or_insert_with(now);
        });
        if !self.reader.required() {
            self.store.confirm(&self.id).await;
        }
    }

    pub fn reader(&self) -> crate::Reader {
        self.reader.clone()
    }

    pub fn activate_reader(&self, text: String) -> Result<String, Failure> {
        let raw = text
            .strip_prefix(crate::history::NOTE)
            .ok_or(Failure::Integrity)?;
        self.reader.arm(raw.to_owned())
    }

    pub fn transfer(&self, transfer: Transfer) {
        self.store.edit(&self.id, |r| {
            r.transfer = Transfer {
                terminal: r.transfer.terminal,
                reader_parts: r.transfer.reader_parts,
                reader_bytes: r.transfer.reader_bytes,
                reader_calls: r.transfer.reader_calls,
                confirmed_parts: r.transfer.confirmed_parts,
                submitted_ms: r.transfer.submitted_ms,
                ..transfer
            };
        });
    }
    pub fn pending_read(&self) -> bool {
        self.reader.required()
    }

    pub fn fail(&self, why: Failure) {
        self.fail_with_reset(why, None);
    }

    pub fn fail_with_reset(&self, why: Failure, quota_reset_ms: Option<u64>) {
        self.fail_with_details(why, quota_reset_ms, None);
    }

    pub fn reject_tool_turn(&self, why: ToolMatchFailure) {
        self.fail_with_details(Failure::InvalidBatch, None, Some(why));
    }

    fn fail_with_details(
        &self,
        why: Failure,
        quota_reset_ms: Option<u64>,
        tool_match_failure: Option<ToolMatchFailure>,
    ) {
        self.reader.revoke();
        self.store.edit(&self.id, |r| {
            if r.protected() {
                r.transfer.tool_match_failure = tool_match_failure;
                r.transfer.quota_reset_ms = quota_reset_ms;
                r.failed(why, now());
            }
        });
    }

    pub fn acknowledged(&self) -> bool {
        self.store
            .detail(&self.id)
            .is_some_and(|r| r.acknowledged_ms.is_some())
    }

    pub fn finish(self, waiting: bool) -> Option<Waiting> {
        self.finish_accounted(waiting, None, None)
    }

    pub fn finish_accounted(
        mut self,
        waiting: bool,
        measured: Option<liftgate_types::acp::AcpUsage>,
        shared: Option<liftgate_types::acp::AcpUsage>,
    ) -> Option<Waiting> {
        if self.pending_read() {
            self.fail(Failure::IncompleteRead);
            return None;
        }
        let mut retain = false;
        self.store.edit(&self.id, |r| {
            if !r.protected() {
                return;
            }
            if r.stage == Stage::P2 && r.acknowledged_ms.is_none() {
                r.failed(Failure::NotAcknowledged, now());
                return;
            }
            r.accessed_ms = now();
            r.elapsed_ms
                .get_or_insert(r.accessed_ms.saturating_sub(r.created_ms));
            r.transfer.native_usage = measured.or(shared);
            r.transfer.usage_shared = measured.is_none() && shared.is_some();
            r.status = if waiting {
                Status::Waiting
            } else {
                Status::Completed
            };
            retain = waiting;
        });
        self.finished = true;
        retain.then(|| Waiting {
            store: self.store.clone(),
            id: self.id.clone(),
            resumed: false,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.finished {
            self.fail(Failure::Cancelled);
        }
    }
}

/// Owned by the actual suspended session. Eviction closes the lease,
/// including login changes, cancellation, expiry and a provider reload.
pub struct Waiting {
    store: Store,
    id: String,
    resumed: bool,
}

impl Waiting {
    pub fn resumed(&mut self) {
        self.resumed = true;
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.store.edit(&self.id, |r| {
            if r.status != Status::Waiting {
                return;
            }
            let at = now();
            if self.resumed {
                r.status = Status::Completed;
                r.accessed_ms = at;
            } else {
                r.failed(Failure::Expired, at);
            }
        });
    }
}
