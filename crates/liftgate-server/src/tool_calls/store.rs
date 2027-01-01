use super::*;
use liftgate_provider_activity::{Activity, Report};
use liftgate_types::telemetry::ClientToolWait;
use std::sync::Arc;

pub(super) struct ToolCallEntry {
    pub(super) signal: Option<Arc<client_wait::Signal>>,
    pub(super) key: String,
    pub(super) record: ToolCallRecord,
    pub(super) wire_arguments: String,
    pub(super) client_arguments: Option<String>,
    pub(super) output_blocks: Vec<ToolOutputBlock>,
    pub(super) forwarded_output: Option<String>,
    pub(super) input_truncated: bool,
    pub(super) output_truncated: bool,
    pub(super) forwarded_output_truncated: bool,
    retained_bytes: usize,
}

/// Copy of `value` cut to [`MAX_LABEL_BYTES`] on a char boundary, marked with `…` when cut.
pub(super) fn capped_label(value: &str) -> String {
    if value.len() <= MAX_LABEL_BYTES {
        return value.to_owned();
    }
    let end = value.floor_char_boundary(MAX_LABEL_BYTES.saturating_sub('…'.len_utf8()));
    let mut out = String::with_capacity(MAX_LABEL_BYTES);
    out.push_str(value.get(..end).unwrap_or_default());
    out.push('…');
    out
}

/// [`capped_label`] for owned values, reusing the allocation when nothing is cut.
fn cap_label(value: String) -> String {
    if value.len() <= MAX_LABEL_BYTES {
        value
    } else {
        capped_label(&value)
    }
}

/// Lookup key for a call id: prefix-stripped and bounded exactly like stored keys.
pub(super) fn call_key(call_id: &str) -> &str {
    let key = strip_call_prefix(call_id);
    key.get(..key.floor_char_boundary(MAX_LABEL_BYTES))
        .unwrap_or(key)
}

/// Extract from the forwarded script, before preview clipping. Keep scanning
/// work and the space in each telemetry row bounded independently of user code.
fn nested_tool_sites(input: &str) -> std::collections::BTreeMap<String, u32> {
    let mut counts = std::collections::BTreeMap::<String, u32>::new();
    if input.len() > 256 * 1024 || !input.contains("tools") {
        return counts;
    }
    let object = input
        .trim_start()
        .starts_with('{')
        .then(|| serde_json::from_str::<serde_json::Value>(input).ok())
        .flatten();
    let script = object
        .as_ref()
        .and_then(|obj| {
            ["code", "input", "script"]
                .into_iter()
                .find_map(|key| obj.get(key)?.as_str())
        })
        .unwrap_or(input);
    liftgate_codemode_js::for_each_tool_call(script, |name| {
        if let Some(n) = counts.get_mut(name) {
            *n = n.saturating_add(1);
        } else if counts.len() < 24 {
            counts.insert(name.to_owned(), 1);
        }
    });
    counts
}

impl ToolCallEntry {
    fn measure(&mut self) {
        let record = &self.record;
        let labels = [
            self.key.as_str(),
            record.call_id.as_str(),
            record.task_id.as_str(),
            record.result_task_id.as_deref().unwrap_or_default(),
            record.session_id.as_deref().unwrap_or_default(),
            record.model_id.as_str(),
            record.harness_profile.as_str(),
            record.orchestrator_mode.as_deref().unwrap_or_default(),
            record.wire_tool_name.as_str(),
            record.client_tool_name.as_deref().unwrap_or_default(),
            record.code_language.as_deref().unwrap_or_default(),
        ]
        .iter()
        .map(|label| label.len())
        .fold(0_usize, usize::saturating_add);
        let blocks: usize = self
            .output_blocks
            .iter()
            .map(|b| match b {
                ToolOutputBlock::Text { text, .. } => text.len(),
                ToolOutputBlock::Image {
                    mime_type, data, ..
                } => mime_type
                    .len()
                    .saturating_add(16)
                    .saturating_add(data.as_deref().map_or(0, str::len)),
            })
            .sum();
        self.retained_bytes = RECORD_OVERHEAD_BYTES
            .saturating_add(self.wire_arguments.len())
            .saturating_add(self.client_arguments.as_deref().map_or(0, str::len))
            .saturating_add(self.forwarded_output.as_deref().map_or(0, str::len))
            .saturating_add(self.record.input_preview.len())
            .saturating_add(self.record.output_preview.len())
            .saturating_add(
                record
                    .nested_tool_sites
                    .keys()
                    .map(|name| name.len() + 48)
                    .sum::<usize>(),
            )
            .saturating_add(labels)
            .saturating_add(blocks);
    }
}

/// Bounded FIFO store of tool calls keyed by their prefix-stripped call id.
pub struct ToolCallStore {
    /// Random per buffer, so clients can tell a restarted gateway from a quiet one.
    pub(super) store_id: String,
    limits: ToolCallLimits,
    entries: VecDeque<ToolCallEntry>,
    by_key: HashMap<String, u64>,
    next_seq: u64,
    pub(super) revision: u64,
    pub(super) stored_bytes: usize,
    pub(super) pending: usize,
    total_recorded: u64,
    pub(super) total_evicted: u64,
    failure_ledger: ToolFailureLedger,
    failure_seq: u64,
    latest_failure_flush: Option<(u64, PendingLedgerFlush)>,
}

impl ToolCallStore {
    #[must_use]
    pub fn new(limits: ToolCallLimits) -> Self {
        Self::with_failure_ledger(limits, None, ToolFailureLedgerLimits::default())
    }

    /// Builds a [`ToolCallStore`] backed by an optional durable `tool-failures.jsonl` ledger.
    #[must_use]
    pub fn with_failure_ledger(
        limits: ToolCallLimits,
        failure_path: Option<PathBuf>,
        failure_limits: ToolFailureLedgerLimits,
    ) -> Self {
        Self {
            store_id: uuid::Uuid::new_v4().simple().to_string(),
            limits,
            entries: VecDeque::new(),
            by_key: HashMap::new(),
            next_seq: 1,
            revision: 0,
            stored_bytes: 0,
            pending: 0,
            total_recorded: 0,
            total_evicted: 0,
            failure_ledger: ToolFailureLedger::open(failure_path, failure_limits),
            failure_seq: 0,
            latest_failure_flush: None,
        }
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.limits.max_records > 0
    }

    #[must_use]
    pub const fn pending_count(&self) -> usize {
        self.pending
    }

    #[must_use]
    pub fn summary(&self) -> ToolCallTelemetrySummary {
        ToolCallTelemetrySummary {
            store_id: self.store_id.clone(),
            revision: self.revision,
            oldest_seq: self.entries.front().map_or(self.next_seq, |e| e.record.seq),
            max_records: self.limits.max_records,
            max_field_bytes: self.limits.max_field_bytes,
            max_total_bytes: self.limits.max_total_bytes,
            stored_records: self.entries.len(),
            stored_bytes: self.stored_bytes,
            total_recorded: self.total_recorded,
            total_evicted: self.total_evicted,
            persisted_failures: self.failure_ledger.len(),
            top_failure_patterns: self.failure_ledger.top_patterns(),
        }
    }

    /// Takes any queued failure-ledger disk flush produced by recent completions.
    pub fn take_pending_failure_flush(&mut self) -> Option<(u64, PendingLedgerFlush)> {
        self.latest_failure_flush.take()
    }

    /// Retained durable failure records, newest first.
    #[must_use]
    pub fn persisted_failures(&self, limit: usize) -> Vec<ToolFailureEntry> {
        self.failure_ledger.entries_newest_first(limit)
    }

    /// Clears the durable failure ledger and returns an atomic truncation flush if disk-backed.
    pub fn clear_persisted_failures(&mut self) -> Option<(u64, PendingLedgerFlush)> {
        self.revision = self.revision.saturating_add(1);
        self.latest_failure_flush = None;
        self.failure_ledger.clear().map(|flush| {
            self.failure_seq = self.failure_seq.saturating_add(1);
            (self.failure_seq, flush)
        })
    }

    /// Records changed after `since` (every retained record when `None`), oldest first.
    #[must_use]
    pub fn list(&self, since: Option<u64>) -> ToolCallsResponse {
        let floor = since.unwrap_or(0);
        ToolCallsResponse {
            summary: self.summary(),
            records: self
                .entries
                .iter()
                .filter(|e| e.record.revision > floor)
                .map(|e| e.record.clone())
                .collect(),
        }
    }

    #[must_use]
    pub fn detail(&self, call_id: &str) -> Option<ToolCallDetail> {
        let entry = self.entry(call_key(call_id))?;
        Some(Self::entry_detail(entry))
    }

    /// Number of errored or preflight-rejected calls among those emitted by `task_id` plus the
    /// calls answered by `result_call_ids` (no payload copies).
    #[must_use]
    pub(crate) fn error_count_for_task(&self, task_id: &str) -> usize {
        self.entries
            .iter()
            .filter(|e| e.record.status.is_error() && e.belongs_to(task_id))
            .count()
    }

    /// Calls emitted by `task_id` plus the calls answered by `result_call_ids`, oldest first,
    /// bounded to `max_entries` and `byte_budget` retained bytes. The flag is `true` when calls
    /// were left out to stay within the bounds.
    #[must_use]
    pub(crate) fn details_for_task(
        &self,
        task_id: &str,
        max_entries: usize,
        byte_budget: usize,
        hosted_only: bool,
    ) -> (Vec<ToolCallDetail>, bool) {
        let mut out = Vec::new();
        let mut used = 0_usize;
        let mut truncated = false;
        for entry in self.entries.iter().filter(|e| {
            (!hosted_only || e.record.route == ToolCallRoute::ProviderHosted)
                && e.belongs_to(task_id)
        }) {
            let next = used.saturating_add(entry.retained_bytes);
            if out.len() >= max_entries || next > byte_budget {
                truncated = true;
                continue;
            }
            used = next;
            out.push(Self::entry_detail(entry));
        }
        (out, truncated)
    }

    fn entry_detail(entry: &ToolCallEntry) -> ToolCallDetail {
        ToolCallDetail {
            record: entry.record.clone(),
            wire_arguments: entry.wire_arguments.clone(),
            client_arguments: entry.client_arguments.clone(),
            output_blocks: entry.output_blocks.clone(),
            forwarded_output: entry.forwarded_output.clone(),
            input_truncated: entry.input_truncated,
            output_truncated: entry.output_truncated,
            forwarded_output_truncated: entry.forwarded_output_truncated,
        }
    }

    fn position_of(&self, seq: u64) -> Option<usize> {
        let front = self.entries.front()?.record.seq;
        let offset = seq.checked_sub(front)?;
        usize::try_from(offset).ok()
    }

    pub(super) fn entry(&self, key: &str) -> Option<&ToolCallEntry> {
        let seq = *self.by_key.get(key)?;
        self.entries.get(self.position_of(seq)?)
    }

    fn entry_mut(&mut self, key: &str) -> Option<&mut ToolCallEntry> {
        let seq = *self.by_key.get(key)?;
        let pos = self.position_of(seq)?;
        self.entries.get_mut(pos)
    }

    pub(super) fn bump(&mut self) -> u64 {
        self.revision = self.revision.saturating_add(1);
        self.revision
    }

    fn clip(&self, raw: &str, label: &str) -> (String, bool) {
        if raw.len() <= self.limits.max_field_bytes {
            (raw.to_owned(), false)
        } else {
            (
                truncate_head_tail_lines(raw, self.limits.max_field_bytes, label),
                true,
            )
        }
    }

    fn clip_forwarded(
        max_field: usize,
        readable_text: &str,
        forwarded: Option<&str>,
        spilled: bool,
    ) -> (Option<String>, Option<usize>, bool) {
        let Some(fwd) = forwarded else {
            return (None, None, false);
        };
        if !spilled && fwd == readable_text {
            return (None, None, false);
        }
        let bytes = fwd.len();
        if bytes <= max_field {
            (Some(fwd.to_owned()), Some(bytes), false)
        } else {
            (
                Some(truncate_head_tail_lines(
                    fwd,
                    max_field,
                    "forwarded tool call output",
                )),
                Some(bytes),
                true,
            )
        }
    }

    /// Records a call the model just emitted; it stays `pending` until [`Self::complete`].
    pub fn begin(
        &mut self,
        ctx: &ToolCallTaskContext,
        step_index: u32,
        start: ToolCallStart,
        now_ms: u64,
    ) {
        self.begin_with_wait(ctx, step_index, start, now_ms, None);
    }

    pub(crate) fn begin_with_wait(
        &mut self,
        ctx: &ToolCallTaskContext,
        step_index: u32,
        start: ToolCallStart,
        now_ms: u64,
        wait: Option<&ClientWaitLease>,
    ) {
        if !self.is_enabled() {
            return;
        }
        let ToolCallStart {
            call_id,
            route,
            wire_tool_name,
            client_tool_name,
            is_orchestrator,
            code_language,
            wire_arguments,
            client_arguments,
            v4a_auto_repaired,
        } = start;
        let key = call_key(&call_id).to_owned();
        let client = client_arguments.as_deref().unwrap_or(&wire_arguments);
        let input_bytes = client.len();
        // A generated cell begins with the same JavaScript for every
        // request. Make rows searchable by the submitted command or patch.
        let input_preview = if is_orchestrator
            && ctx.orchestrator_mode == Some("codex_exec")
            && client_arguments.is_some()
            && let Ok(cell) = serde_json::from_str::<CodexCellInput<'_>>(&wire_arguments)
            && let Some(operation) = cell.patch.or(cell.commands)
        {
            preview(operation.get())
        } else {
            preview(client)
        };
        let (wire_stored, wire_cut) = self.clip(&wire_arguments, "tool call arguments");
        let (client_stored, client_cut) = match client_arguments.as_deref() {
            Some(args) => {
                let (stored, cut) = self.clip(args, "forwarded tool call arguments");
                (Some(stored), cut)
            }
            None => (None, false),
        };
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let revision = self.bump();
        let mut entry = ToolCallEntry {
            signal: wait.map(|lease| Arc::clone(&lease.0)),
            key: key.clone(),
            record: ToolCallRecord {
                call_id: cap_label(call_id),
                seq,
                revision,
                task_id: capped_label(&ctx.task_id),
                result_task_id: None,
                provider_id: if ctx.provider_id.is_empty() {
                    "agy".to_owned()
                } else {
                    capped_label(&ctx.provider_id)
                },
                session_id: ctx.session_id.as_deref().map(capped_label),
                turn_index: ctx.turn_index,
                step_index,
                harness_profile: ctx.harness_profile.to_owned(),
                tool_transport: ctx.tool_transport,
                orchestrator_mode: ctx.orchestrator_mode.map(str::to_owned),
                model_id: capped_label(&ctx.model_id),
                route,
                wire_tool_name: cap_label(wire_tool_name),
                client_tool_name: client_tool_name.map(cap_label),
                is_orchestrator,
                nested_tool_sites: if is_orchestrator
                    && !matches!(code_language.as_deref(), Some("py" | "sh"))
                {
                    nested_tool_sites(client)
                } else {
                    Default::default()
                },
                code_language: code_language.map(cap_label),
                status: ToolCallStatus::Pending,
                error_kind: None,
                error_fingerprint: None,
                v4a_auto_repaired,
                output_sanitized: false,
                output_spilled: false,
                started_at_unix_ms: now_ms,
                client_wait: None,
                duration_ms: None,
                input_bytes,
                output_bytes: 0,
                forwarded_output_bytes: None,
                input_tokens_est: estimate_tokens(input_bytes),
                output_tokens_est: 0,
                input_preview,
                output_preview: String::new(),
            },
            wire_arguments: wire_stored,
            client_arguments: client_stored,
            output_blocks: Vec::new(),
            forwarded_output: None,
            input_truncated: wire_cut || client_cut,
            output_truncated: false,
            forwarded_output_truncated: false,
            retained_bytes: 0,
        };
        entry.measure();
        self.stored_bytes = self.stored_bytes.saturating_add(entry.retained_bytes);
        self.pending = self.pending.saturating_add(1);
        self.total_recorded = self.total_recorded.saturating_add(1);
        if let Some(old_seq) = self.by_key.insert(key, seq)
            && let Some(pos) = self.position_of(old_seq)
            && let Some(old) = self.entries.get_mut(pos)
            && old.record.status == ToolCallStatus::Pending
        {
            // A reused call id supersedes the earlier pending record.
            old.record.status = ToolCallStatus::Abandoned;
            old.record.revision = revision;
            self.pending = self.pending.saturating_sub(1);
        }
        self.entries.push_back(entry);
        self.evict_over_budget();
    }

    /// Replace the provisional, model-wide label with the actual session
    /// identity once the turn returns its PTY to the pool.
    pub(crate) fn park(
        &mut self,
        lease: &ClientWaitLease,
        ids: &[String],
        session: &str,
        turn: u64,
        wait: ClientToolWait,
    ) {
        for id in ids {
            let revision = self.revision.saturating_add(1);
            let Some(entry) = self.entry_mut(call_key(id)) else {
                continue;
            };
            if !lease.owns(entry) || entry.record.status != ToolCallStatus::Pending {
                continue;
            }
            let before = entry.retained_bytes;
            entry.record.session_id = Some(capped_label(session));
            entry.record.turn_index = turn;
            entry.record.client_wait = Some(wait);
            entry.record.revision = revision;
            entry.measure();
            let after = entry.retained_bytes;
            self.stored_bytes = self
                .stored_bytes
                .saturating_sub(before)
                .saturating_add(after);
            self.revision = revision;
        }
        self.evict_over_budget();
    }

    /// Upserts one provider call. Sparse result frames cannot create a call (e.g. a trailing
    /// MCP reply after resuming ACP). A repeated terminal frame never counts as another error.
    pub(crate) fn observe_provider(
        &mut self,
        ctx: &ToolCallTaskContext,
        next_step: impl FnOnce() -> u32,
        call_id: String,
        activity: Activity,
        now_ms: u64,
    ) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let Activity {
            name,
            arguments,
            report,
            ..
        } = activity;
        let fresh = self.entry(&call_id).is_none();
        let before = self.revision;
        if fresh {
            if name.is_empty() {
                return false;
            }
            self.begin(
                ctx,
                next_step(),
                ToolCallStart {
                    call_id: call_id.clone(),
                    route: ToolCallRoute::ProviderHosted,
                    wire_tool_name: name,
                    client_tool_name: None,
                    is_orchestrator: false,
                    code_language: None,
                    wire_arguments: arguments.unwrap_or_else(|| "{}".into()),
                    client_arguments: None,
                    v4a_auto_repaired: false,
                },
                now_ms,
            );
        } else if let Some(entry) = self.entry(&call_id) {
            if entry.record.route != ToolCallRoute::ProviderHosted
                || entry.record.task_id != ctx.task_id
                || entry.record.status == ToolCallStatus::Abandoned
            {
                return false;
            }
            // A Responses added item may still be called a search before its action
            // reveals an open_page. A sparse update must not erase richer arguments.
            let pending = entry.record.status == ToolCallStatus::Pending;
            let rename = pending && !name.is_empty() && name != entry.record.wire_tool_name;
            let input = arguments.filter(|input| {
                !input.is_empty()
                    && input != "{}"
                    && input != &entry.wire_arguments
                    && (pending || entry.wire_arguments == "{}")
            });
            if rename || input.is_some() {
                let replacement = input
                    .as_deref()
                    .map(|v| self.clip(v, "provider tool arguments"));
                let revision = self.bump();
                if let Some(entry) = self.entry_mut(&call_id) {
                    let old_bytes = entry.retained_bytes;
                    if rename {
                        entry.record.wire_tool_name = cap_label(name);
                    }
                    if let Some((input, (stored, cut))) = input.zip(replacement) {
                        entry.record.input_preview = preview(&input);
                        entry.record.input_bytes = input.len();
                        entry.record.input_tokens_est = estimate_tokens(input.len());
                        entry.wire_arguments = stored;
                        entry.input_truncated = cut;
                    }
                    entry.record.revision = revision;
                    entry.measure();
                    let new_bytes = entry.retained_bytes;
                    self.stored_bytes = self
                        .stored_bytes
                        .saturating_sub(old_bytes)
                        .saturating_add(new_bytes);
                    self.evict_over_budget();
                }
            }
        }
        let Some(entry) = self.entry(&call_id) else {
            return self.revision != before;
        };
        let (status, text) = match report {
            Report::Pending => return self.revision != before,
            Report::Progress(text) => (ToolCallStatus::Pending, Some(text)),
            Report::Completed(text) => (ToolCallStatus::Ok, text),
            Report::Failed(text) => (ToolCallStatus::Error, text),
        };
        // A replay can add previously absent results. Never complete or report a
        // failure twice, or revert a terminal status to pending.
        if entry.record.status != ToolCallStatus::Pending
            && !(entry.record.status == ToolCallStatus::Ok
                && status == ToolCallStatus::Ok
                && text
                    .as_ref()
                    .is_some_and(|s| s.len() > entry.record.output_bytes))
        {
            return self.revision != before;
        }
        let error = (status == ToolCallStatus::Error).then_some(ToolCallErrorKind::ToolError);
        let outcome = ToolCallOutcome::local(text.unwrap_or_default(), status, error);
        self.complete(&call_id, &ctx.task_id, outcome, now_ms);
        // Completion-only notifications carry no start time. Do not invent a 0 ms latency.
        if fresh && let Some(entry) = self.entry_mut(&call_id) {
            entry.record.duration_ms = None;
        }
        self.revision != before
    }

    /// Provider tools never wait for a result on another turn.
    pub(crate) fn finish_provider_calls(&mut self, task_id: &str) {
        if self.pending == 0 {
            return;
        }
        for entry in &mut self.entries {
            if entry.record.route == ToolCallRoute::ProviderHosted
                && entry.record.status == ToolCallStatus::Pending
                && entry.record.task_id == task_id
            {
                self.revision = self.revision.saturating_add(1);
                entry.record.revision = self.revision;
                entry.record.status = ToolCallStatus::Abandoned;
                self.pending = self.pending.saturating_sub(1);
            }
        }
    }

    /// Completes the call identified by `call_id` (any `call_` / `toolu_` prefix). Completing an
    /// already finished call replaces its output, so a richer completion can refine a raw one.
    pub fn complete(
        &mut self,
        call_id: &str,
        result_task_id: &str,
        outcome: ToolCallOutcome,
        now_ms: u64,
    ) -> bool {
        let key = call_key(call_id).to_owned();
        let max_field = self.limits.max_field_bytes;
        let revision = self.revision.saturating_add(1);
        let Some(pos) = self.by_key.get(&key).and_then(|seq| self.position_of(*seq)) else {
            return false;
        };
        let Some(entry) = self.entries.get_mut(pos) else {
            return false;
        };
        let was_pending = entry.record.status == ToolCallStatus::Pending;
        let hosted = entry.record.route == ToolCallRoute::ProviderHosted;
        let terminal = outcome.status != ToolCallStatus::Pending;
        if terminal {
            entry.record.result_task_id = Some(capped_label(result_task_id));
        }
        let ToolCallOutcome {
            mut status,
            mut error_kind,
            text,
            raw_bytes,
            sanitized,
            spilled,
            forwarded_output,
            images,
        } = outcome;
        let (fwd_stored, fwd_bytes, fwd_cut) =
            Self::clip_forwarded(max_field, &text, forwarded_output.as_deref(), spilled);
        // ACP may send content and its final status in two separate notifications.
        let (stored_text, cut, raw_bytes) = if hosted
            && text.is_empty()
            && let [ToolOutputBlock::Text { text: prior, bytes }] =
                entry.output_blocks.as_mut_slice()
        {
            (std::mem::take(prior), entry.output_truncated, *bytes)
        } else if text.len() <= max_field {
            (text, false, raw_bytes)
        } else {
            (
                truncate_head_tail_lines(&text, max_field, "tool call output"),
                true,
                raw_bytes,
            )
        };
        if status == ToolCallStatus::Ok
            && entry.record.is_orchestrator
            && reports_silent_orchestrator_subprocess_error(&stored_text)
        {
            status = ToolCallStatus::Error;
            error_kind = Some(ToolCallErrorKind::SubprocessError);
        }
        if error_kind == Some(ToolCallErrorKind::ToolError)
            && entry.record.is_orchestrator
            && looks_like_exception(&stored_text)
        {
            error_kind = Some(ToolCallErrorKind::ScriptException);
        }
        let image_bytes: usize = images.iter().map(|img| img.base64_bytes).sum();
        let output_bytes = raw_bytes.saturating_add(image_bytes);
        entry.record.status = status;
        entry.record.error_kind = error_kind;
        entry.record.output_sanitized = sanitized;
        entry.record.output_spilled |= spilled;
        if terminal && (was_pending || (!hosted && entry.record.duration_ms.is_none())) {
            entry.record.duration_ms = Some(now_ms.saturating_sub(entry.record.started_at_unix_ms));
        }
        entry.record.output_bytes = output_bytes;
        entry.record.output_tokens_est = estimate_tokens(output_bytes);
        entry.record.output_preview = preview(&stored_text);
        entry.record.revision = revision;
        entry.output_truncated = cut;
        if fwd_stored.is_some() {
            entry.forwarded_output = fwd_stored;
            entry.record.forwarded_output_bytes = fwd_bytes;
            entry.forwarded_output_truncated = fwd_cut;
        }
        let flush = if status.is_error() {
            let record = &entry.record;
            let (signature, flush) = self.failure_ledger.record(ToolFailureInput {
                recorded_at_unix_ms: now_ms,
                call_id: &record.call_id,
                task_id: &record.task_id,
                provider_id: &record.provider_id,
                model_id: &record.model_id,
                harness_profile: &record.harness_profile,
                orchestrator_mode: record.orchestrator_mode.as_deref(),
                route: record.route,
                wire_tool_name: &record.wire_tool_name,
                client_tool_name: record.client_tool_name.as_deref(),
                status,
                error_kind: error_kind.unwrap_or(ToolCallErrorKind::ToolError),
                v4a_auto_repaired: record.v4a_auto_repaired,
                output_text: &stored_text,
            });
            entry.record.error_fingerprint = Some(signature.fingerprint);
            flush
        } else {
            entry.record.error_fingerprint = None;
            None
        };
        let mut blocks = Vec::with_capacity(1 + images.len());
        if !stored_text.is_empty() || images.is_empty() {
            blocks.push(ToolOutputBlock::Text {
                bytes: raw_bytes,
                text: stored_text,
            });
        }
        blocks.extend(images.into_iter().map(|img| ToolOutputBlock::Image {
            mime_type: img.mime_type,
            base64_bytes: img.base64_bytes,
            width: img.width,
            height: img.height,
            data: img.data,
        }));
        entry.output_blocks = blocks;
        let before = entry.retained_bytes;
        entry.measure();
        let after = entry.retained_bytes;
        self.revision = revision;
        self.stored_bytes = self
            .stored_bytes
            .saturating_sub(before)
            .saturating_add(after);
        if terminal && was_pending {
            self.pending = self.pending.saturating_sub(1);
        }
        if let Some(flush) = flush {
            self.failure_seq = self.failure_seq.saturating_add(1);
            self.latest_failure_flush = Some((self.failure_seq, flush));
        }
        self.evict_over_budget();
        true
    }

    /// Only unbound calls can be finished by ID alone. Bound MCP replies
    /// are observed by the checkout path, never by an unrelated runner.
    #[must_use]
    pub fn is_pending(&self, call_id: &str) -> Option<bool> {
        self.entry(call_key(call_id))
            .filter(|e| e.signal.is_none() && e.record.route != ToolCallRoute::ProviderHosted)
            .map(|e| e.record.status == ToolCallStatus::Pending)
    }

    /// Attaches the exact reply text the gateway sent the model (and its spill state) to a call
    /// that `result_task_id` answered. Returns whether the record changed.
    pub fn record_forwarded_output(
        &mut self,
        call_id: &str,
        result_task_id: &str,
        forwarded: Option<&str>,
        spilled: bool,
    ) -> bool {
        self.attach_forwarded(call_id, result_task_id, forwarded, spilled, true)
            .changed
    }

    /// Records a spill seen while `result_task_id` built its prompt. A replay of the same call
    /// (a cold retry of that request) never replaces the text already recorded, and the call is
    /// counted as spilled only once.
    pub fn record_observed_spill(
        &mut self,
        call_id: &str,
        result_task_id: &str,
        forwarded: &str,
    ) -> ForwardedOutputChange {
        self.record_observed_output(call_id, result_task_id, forwarded, true)
    }

    pub(crate) fn record_observed_output(
        &mut self,
        call_id: &str,
        result_task_id: &str,
        forwarded: &str,
        spilled: bool,
    ) -> ForwardedOutputChange {
        self.attach_forwarded(call_id, result_task_id, Some(forwarded), spilled, false)
    }

    fn attach_forwarded(
        &mut self,
        call_id: &str,
        result_task_id: &str,
        forwarded: Option<&str>,
        spilled: bool,
        replace: bool,
    ) -> ForwardedOutputChange {
        let key = call_key(call_id).to_owned();
        let max_field = self.limits.max_field_bytes;
        let revision = self.revision.saturating_add(1);
        let Some(entry) = self.entry_mut(&key) else {
            return ForwardedOutputChange::default();
        };
        if entry.record.result_task_id.as_deref() != Some(result_task_id) {
            return ForwardedOutputChange::default();
        }
        let newly_spilled = spilled && !entry.record.output_spilled;
        let fwd = if replace || entry.forwarded_output.is_none() {
            let primary_text = entry
                .output_blocks
                .iter()
                .find_map(|b| match b {
                    ToolOutputBlock::Text { text, .. } => Some(text.as_str()),
                    ToolOutputBlock::Image { .. } => None,
                })
                .unwrap_or_default();
            Self::clip_forwarded(max_field, primary_text, forwarded, spilled)
        } else {
            (None, None, false)
        };
        let (fwd_stored, fwd_bytes, fwd_cut) = fwd;
        let fwd_changed = fwd_stored.is_some() && entry.forwarded_output != fwd_stored;
        if !newly_spilled && !fwd_changed {
            return ForwardedOutputChange::default();
        }
        entry.record.output_spilled |= spilled;
        if fwd_changed {
            entry.forwarded_output = fwd_stored;
            entry.record.forwarded_output_bytes = fwd_bytes;
            entry.forwarded_output_truncated = fwd_cut;
        }
        entry.record.revision = revision;
        let before = entry.retained_bytes;
        entry.measure();
        let after = entry.retained_bytes;
        self.revision = revision;
        self.stored_bytes = self
            .stored_bytes
            .saturating_sub(before)
            .saturating_add(after);
        self.evict_over_budget();
        ForwardedOutputChange {
            changed: true,
            newly_spilled,
        }
    }

    /// Records a call that started and finished inside the gateway.
    pub fn record_local(
        &mut self,
        ctx: &ToolCallTaskContext,
        step_index: u32,
        start: ToolCallStart,
        outcome: ToolCallOutcome,
        started_ms: u64,
        now_ms: u64,
    ) {
        let call_id = start.call_id.clone();
        self.begin(ctx, step_index, start, started_ms);
        let _ = self.complete(&call_id, &ctx.task_id, outcome, now_ms);
    }

    /// Marks still-pending calls as abandoned (their result will never arrive).
    pub fn abandon(&mut self, call_ids: &[String]) {
        for call_id in call_ids {
            let key = call_key(call_id).to_owned();
            let revision = self.revision.saturating_add(1);
            let Some(entry) = self.entry_mut(&key) else {
                continue;
            };
            if entry.record.status != ToolCallStatus::Pending {
                continue;
            }
            entry.record.status = ToolCallStatus::Abandoned;
            entry.record.revision = revision;
            self.revision = revision;
            self.pending = self.pending.saturating_sub(1);
        }
    }

    /// Project actual releases before every read, including incremental
    /// reads. Only unbound calls use the generic telemetry safety timeout.
    pub fn sweep_stale(&mut self, now_ms: u64) {
        if self.pending == 0 {
            return;
        }
        let cutoff = now_ms.saturating_sub(PENDING_TOOL_CALL_TTL_MS);
        for entry in &mut self.entries {
            let record = &mut entry.record;
            if record.status != ToolCallStatus::Pending {
                continue;
            }
            if let Some(signal) = &entry.signal {
                let Some(at) = signal.released_ms() else {
                    continue;
                };
                if let Some(wait) = &mut record.client_wait {
                    wait.released_at_unix_ms = Some(at.max(wait.parked_at_unix_ms));
                }
            } else if record.started_at_unix_ms >= cutoff {
                continue;
            }
            self.revision = self.revision.saturating_add(1);
            record.revision = self.revision;
            record.status = ToolCallStatus::Abandoned;
            self.pending = self.pending.saturating_sub(1);
        }
    }

    /// Completes pending calls whose results arrived in `messages`.
    pub fn complete_from_messages(
        &mut self,
        result_task_id: &str,
        messages: &[CanonicalMessage],
        now_ms: u64,
    ) -> usize {
        if self.pending == 0 {
            return 0;
        }
        self.complete_batch(result_task_id, messages, now_ms, None)
    }

    pub(crate) fn complete_batch(
        &mut self,
        result_task_id: &str,
        messages: &[CanonicalMessage],
        now_ms: u64,
        verified: Option<VerifiedWait<'_>>,
    ) -> usize {
        let mut completed = 0usize;
        for observed in trailing_tool_results(messages) {
            let Some(entry) = self.entry(call_key(observed.call_id)) else {
                continue;
            };
            let matched = match &verified {
                Some(batch) => batch.matches(entry),
                None => {
                    entry.signal.is_none()
                        && entry.record.route != ToolCallRoute::ProviderHosted
                        && entry.record.status == ToolCallStatus::Pending
                }
            };
            if !matched {
                continue;
            }
            let mut outcome = ToolCallOutcome::from_client(observed.output, observed.is_error);
            outcome.images = observed.images;
            if self.complete(observed.call_id, result_task_id, outcome, now_ms) {
                completed = completed.saturating_add(1);
            }
        }
        completed
    }

    fn evict_over_budget(&mut self) {
        while self.entries.len() > self.limits.max_records
            || (self.stored_bytes > self.limits.max_total_bytes && self.entries.len() > 1)
        {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.stored_bytes = self.stored_bytes.saturating_sub(old.retained_bytes);
            if old.record.status == ToolCallStatus::Pending {
                self.pending = self.pending.saturating_sub(1);
            }
            if self.by_key.get(&old.key) == Some(&old.record.seq) {
                let _ = self.by_key.remove(&old.key);
            }
            self.total_evicted = self.total_evicted.saturating_add(1);
            self.revision = self.revision.saturating_add(1);
        }
    }
}
