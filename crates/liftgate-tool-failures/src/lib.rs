//! Client tool failure classification, privacy-safe error fingerprinting, and bounded durable
//! JSONL failure ledger (`~/.liftgate/tool-failures.jsonl`).
//!
//! Decouples long-lived tool-failure observability from both the volatile in-memory
//! `ToolCallStore` (which resets on daemon restarts) and full-context captures (which retain
//! multi-megabyte conversation histories under a tight record cap). Every non-`ok` tool call is
//! classified and summarized in an owner-only (`0600`) bounded JSONL ledger. Raw arguments and
//! command output stay in the existing capture paths.

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use liftgate_types::telemetry::{
    ToolCallErrorKind, ToolCallRoute, ToolCallStatus, ToolFailurePattern,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Default file name inside `~/.liftgate` storing bounded failed tool-call records.
pub const TOOL_FAILURES_FILE_NAME: &str = "tool-failures.jsonl";

/// Default cap on retained failure records in [`ToolFailureLedger`].
pub const DEFAULT_MAX_FAILURE_RECORDS: usize = 2_000;

/// Default cap on serialized bytes retained in `tool-failures.jsonl` (`8 MiB`).
pub const DEFAULT_MAX_FAILURE_FILE_BYTES: usize = 8 * 1024 * 1024;

/// Default number of top recurring failure patterns reported in telemetry summaries.
pub const DEFAULT_TOP_FAILURE_PATTERNS: usize = 10;

const MAX_LABEL_BYTES: usize = 128;
const LEDGER_ENTRY_SCHEMA_VERSION: u32 = 2;

/// Configurable bounds for [`ToolFailureLedger`]; `max_records == 0` disables retention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolFailureLedgerLimits {
    pub max_records: usize,
    pub max_file_bytes: usize,
    pub top_patterns_limit: usize,
}

impl Default for ToolFailureLedgerLimits {
    fn default() -> Self {
        Self {
            max_records: DEFAULT_MAX_FAILURE_RECORDS,
            max_file_bytes: DEFAULT_MAX_FAILURE_FILE_BYTES,
            top_patterns_limit: DEFAULT_TOP_FAILURE_PATTERNS,
        }
    }
}

/// Errors returned when reading, compacting, or clearing `tool-failures.jsonl`.
#[derive(Debug, Error)]
pub enum ToolFailureLedgerError {
    #[error("failed I/O on tool-failure ledger `{}`", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to serialize tool-failure ledger entry")]
    Serialize(#[from] serde_json::Error),
}

const fn legacy_schema_version() -> u32 {
    1
}

/// Single bounded, redacted row persisted as one line in `tool-failures.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ToolFailureEntry {
    #[serde(default = "legacy_schema_version")]
    pub version: u32,
    pub recorded_at_unix_ms: u64,
    pub call_id: String,
    pub task_id: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub harness_profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_mode: Option<String>,
    pub route: ToolCallRoute,
    pub wire_tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_tool_name: Option<String>,
    pub status: ToolCallStatus,
    #[serde(default)]
    pub error_kind: ToolCallErrorKind,
    #[serde(default)]
    pub v4a_auto_repaired: bool,
    pub fingerprint: String,
    pub signature: String,
}

/// Input fields used to construct a redacted [`ToolFailureEntry`].
#[derive(Clone, Copy, Debug)]
pub struct ToolFailureInput<'a> {
    pub recorded_at_unix_ms: u64,
    pub call_id: &'a str,
    pub task_id: &'a str,
    pub provider_id: &'a str,
    pub model_id: &'a str,
    pub harness_profile: &'a str,
    pub orchestrator_mode: Option<&'a str>,
    pub route: ToolCallRoute,
    pub wire_tool_name: &'a str,
    pub client_tool_name: Option<&'a str>,
    pub status: ToolCallStatus,
    pub error_kind: ToolCallErrorKind,
    pub v4a_auto_repaired: bool,
    pub output_text: &'a str,
}

/// Normalized signature pair produced by [`fingerprint_tool_failure`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolFailureSignature {
    pub fingerprint: String,
    pub signature: String,
}

// ============================================================================
// 1. Client Tool Failure Classification
// ============================================================================

/// `true` when a CodeMode result envelope reports a runtime script exception.
#[must_use]
pub fn reports_script_failure(text: &str) -> bool {
    let head = text.trim_start();
    head.starts_with("Script failed")
        || head.starts_with("Code execution error:")
        || clip_utf8(head, 400).contains("\nScript error:")
}

/// `true` when a Code Mode script failed to call a nested tool by its `mcp_lg_` wire name, which
/// exists only outside the script (inside it, tools go by their unprefixed client names).
#[must_use]
pub fn reports_wire_prefixed_nested_call(text: &str) -> bool {
    text.contains("mcp_lg_")
        && [
            "is not a function",
            "not found",
            "Unknown tool",
            "ToolCallError",
            "AttributeError",
        ]
        .iter()
        .any(|failure| text.contains(failure))
}

/// `true` when an `apply_patch` result payload reports verification or parse failure even if the
/// wire protocol omitted `is_error`.
#[must_use]
pub fn reports_apply_patch_failure(text: &str) -> bool {
    let head = text.trim_start();
    if head.starts_with("apply_patch verification failed:")
        || head.starts_with("apply_patch failed:")
        || head.starts_with("Failed to parse patch")
        || head.starts_with("Invalid patch")
    {
        return true;
    }
    if let Some(rest) = head.strip_prefix("Exit code:") {
        let code_tok = rest.lines().next().unwrap_or_default().trim();
        if !code_tok.is_empty() && code_tok != "0" {
            return true;
        }
    }
    false
}

/// `true` when a client command tool failed before spawning or was rejected by policy
/// (for example `exec_command failed: CreateProcess { message: "Rejected(...)" }`).
#[must_use]
pub fn reports_command_launch_or_rejection(text: &str) -> Option<ToolCallErrorKind> {
    let head = text.trim_start();
    let prefix = clip_utf8(head, 600);
    if prefix.starts_with("exec_command failed:")
        || prefix.starts_with("shell_command failed:")
        || prefix.starts_with("local_shell failed:")
        || prefix.starts_with("write_stdin failed:")
    {
        if prefix.contains("Rejected(")
            || prefix.contains("rejected:")
            || prefix.contains("not permitted")
        {
            return Some(ToolCallErrorKind::SandboxRejected);
        }
        return Some(ToolCallErrorKind::ToolError);
    }
    if reports_script_failure(head)
        && (prefix.contains("CreateProcess { message: \"Rejected(")
            || prefix.contains("rejected: rm -f style commands are not permitted"))
    {
        return Some(ToolCallErrorKind::SandboxRejected);
    }
    if prefix.contains("[sandbox: file access denied") {
        return Some(ToolCallErrorKind::SandboxRejected);
    }
    None
}

/// `true` when a CodeMode `exec` call returned `Script completed`, yet its entire captured
/// `Output:` block is an unhandled child Python/Shell syntax error or traceback (`< 4 KiB`).
#[must_use]
pub fn reports_silent_orchestrator_subprocess_error(text: &str) -> bool {
    let head = text.trim_start();
    if !head.starts_with("Script completed") {
        return false;
    }
    let Some((_, after_output)) = head.split_once("\nOutput:\n") else {
        return false;
    };
    let body = after_output.trim();
    if body.is_empty() || body.len() > 4_096 {
        return false;
    }
    let python_crash = (body.starts_with("Traceback (most recent call last):")
        || body.starts_with("File \"<stdin>\", line ")
        || body.starts_with("File \"<string>\", line "))
        && body.lines().any(|ln| {
            let t = ln.trim_start();
            t.starts_with("SyntaxError:")
                || t.starts_with("IndentationError:")
                || t.starts_with("TabError:")
                || t.starts_with("NameError:")
                || t.starts_with("TypeError:")
                || t.starts_with("ValueError:")
        });
    if python_crash {
        return true;
    }
    let first_two = body
        .lines()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    (body.starts_with("/bin/zsh:")
        || body.starts_with("/bin/sh:")
        || body.starts_with("zsh:")
        || body.starts_with("bash:"))
        && (first_two.contains("syntax error") || first_two.contains("parse error"))
}

/// `true` when output text begins with an unhandled exception header.
#[must_use]
pub fn looks_like_exception(text: &str) -> bool {
    let head = clip_utf8(text, 2_000);
    head.contains("Traceback (most recent call last)")
        || head.contains("ToolCallError:")
        || head.lines().take(6).any(|line| {
            let line = line.trim_start();
            line.contains("Error:")
                || line.contains("Exception:")
                || line.starts_with("Uncaught ")
                || line.starts_with("ToolCallError")
        })
}

/// Classifies the outcome of a client tool round-trip from its scrubbed text and wire `is_error`.
#[must_use]
pub fn classify_client_tool_output(
    cleaned_text: &str,
    wire_is_error: bool,
    is_orchestrator: bool,
) -> (ToolCallStatus, Option<ToolCallErrorKind>) {
    if let Some(cmd_kind) = reports_command_launch_or_rejection(cleaned_text) {
        return (ToolCallStatus::Error, Some(cmd_kind));
    }
    if reports_script_failure(cleaned_text) {
        return (
            ToolCallStatus::Error,
            Some(ToolCallErrorKind::ScriptException),
        );
    }
    if reports_apply_patch_failure(cleaned_text) {
        return (ToolCallStatus::Error, Some(ToolCallErrorKind::ToolError));
    }
    if is_orchestrator && reports_silent_orchestrator_subprocess_error(cleaned_text) {
        return (
            ToolCallStatus::Error,
            Some(ToolCallErrorKind::SubprocessError),
        );
    }
    if wire_is_error {
        let kind = if is_orchestrator && looks_like_exception(cleaned_text) {
            ToolCallErrorKind::ScriptException
        } else {
            ToolCallErrorKind::ToolError
        };
        return (ToolCallStatus::Error, Some(kind));
    }
    (ToolCallStatus::Ok, None)
}

// ============================================================================
// 2. Deterministic Error Fingerprinting & Secret Redaction
// ============================================================================

/// Computes a stable diagnostic category without retaining the error text.
#[must_use]
pub fn fingerprint_tool_failure(
    tool_name: &str,
    error_kind: ToolCallErrorKind,
    v4a_auto_repaired: bool,
    output_text: &str,
) -> ToolFailureSignature {
    let clean_tool = sanitize_slug(tool_name);
    let kind_slug = error_kind_slug(error_kind);
    let signature = classify_signature(output_text, error_kind, v4a_auto_repaired).to_owned();
    let fingerprint = format!("{clean_tool}:{kind_slug}:{signature}");
    ToolFailureSignature {
        fingerprint,
        signature,
    }
}

const fn error_kind_slug(kind: ToolCallErrorKind) -> &'static str {
    match kind {
        ToolCallErrorKind::ToolError => "tool_error",
        ToolCallErrorKind::ScriptException => "script_exception",
        ToolCallErrorKind::SubprocessError => "subprocess_error",
        ToolCallErrorKind::SandboxRejected => "sandbox_rejected",
        ToolCallErrorKind::PreflightRejected => "preflight_rejected",
        ToolCallErrorKind::DisabledTool => "disabled_tool",
        ToolCallErrorKind::Unknown => "unknown",
    }
}

// Persist only known diagnostics. Arbitrary exception text can include keys, stdout and paths.
fn classify_signature(
    text: &str,
    kind: ToolCallErrorKind,
    v4a_auto_repaired: bool,
) -> &'static str {
    let text = text.trim_start();
    if let Some(patch) = text.strip_prefix("apply_patch verification failed:") {
        return match (patch.trim_start(), v4a_auto_repaired) {
            (details, true) if details.starts_with("Failed to find context") => {
                "patch_anchor_missing_after_repair"
            }
            (details, _) if details.starts_with("Failed to find context") => "patch_anchor_missing",
            (_, true) => "patch_context_mismatch_after_repair",
            (_, false) => "patch_context_mismatch",
        };
    }
    if kind == ToolCallErrorKind::SandboxRejected {
        return "command_policy_rejection";
    }
    let sample = clip_utf8(text, 4096);
    if reports_command_launch_or_rejection(sample).is_some() {
        return "command_launch_failed";
    }
    if reports_wire_prefixed_nested_call(sample) {
        return "wire_prefix_in_codemode";
    }
    for (pattern, signature) in [
        ("unknown field `toolSummary`", "unknown_tool_summary"),
        ("Buffer is not defined", "node_buffer_undefined"),
        ("ToolCallError", "dsh_tool_call_error"),
        ("Could not find the exact text", "edit_target_mismatch"),
        ("oldText not found", "edit_target_mismatch"),
        ("old_string not found", "edit_target_mismatch"),
        (
            "Found multiple matches for old_string",
            "edit_ambiguous_target",
        ),
        ("matches multiple locations", "edit_ambiguous_target"),
        ("unseen_lines", "omp_unseen_lines"),
        ("ReferenceError:", "reference_error"),
        ("SyntaxError:", "syntax_error"),
        ("IndentationError:", "indentation_error"),
        ("TabError:", "indentation_error"),
        ("TypeError:", "type_error"),
        ("NameError:", "name_error"),
        ("ValueError:", "value_error"),
        ("syntax error", "syntax_error"),
        ("parse error", "syntax_error"),
        ("Traceback (most recent call last)", "subprocess_traceback"),
    ] {
        if sample.contains(pattern) {
            return signature;
        }
    }
    error_kind_slug(kind)
}

/// A cumulative, immutable ledger snapshot. A single-line append is safe only when
/// the writer has already saved the immediately preceding sequence.
#[derive(Clone, Debug)]
pub struct PendingLedgerFlush {
    path: PathBuf,
    rows: Vec<Arc<[u8]>>,
    append_last: bool,
}

impl PendingLedgerFlush {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the snapshot, with an append fast path when its exact predecessor is durable.
    pub fn flush(&self, predecessor_written: bool) -> Result<(), ToolFailureLedgerError> {
        if predecessor_written
            && self.append_last
            && let Some(last) = self.rows.last()
            && append_private_line(&self.path, last).is_ok()
        {
            return Ok(());
        }
        write_private_rows_atomic(&self.path, &self.rows)
    }
}

#[derive(Clone)]
struct StoredFailureRow {
    entry: ToolFailureEntry,
    serialized_line: Arc<[u8]>,
}

/// Bounded, owner-only JSONL ledger retaining failed tool-call diagnostics across restarts.
pub struct ToolFailureLedger {
    path: Option<PathBuf>,
    limits: ToolFailureLedgerLimits,
    rows: VecDeque<StoredFailureRow>,
    total_bytes: usize,
}

impl ToolFailureLedger {
    /// Loads an existing `tool-failures.jsonl` (if `path` is `Some` and exists), skipping any
    /// malformed lines and compacting in memory to `limits`.
    #[must_use]
    pub fn open(path: Option<PathBuf>, limits: ToolFailureLedgerLimits) -> Self {
        let mut ledger = Self {
            path,
            limits,
            rows: VecDeque::new(),
            total_bytes: 0,
        };
        if limits.max_records == 0 {
            return ledger;
        }
        let Some(ref file_path) = ledger.path else {
            return ledger;
        };
        let Ok(file) = fs::File::open(file_path) else {
            return ledger;
        };
        let max_read = u64::try_from(limits.max_file_bytes)
            .unwrap_or(u64::MAX)
            .saturating_mul(2);
        let reader = BufReader::new(file.take(max_read));
        for line_res in reader.lines() {
            let Ok(line) = line_res else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(mut entry) = serde_json::from_str::<ToolFailureEntry>(trimmed) else {
                continue;
            };
            if entry.version < LEDGER_ENTRY_SCHEMA_VERSION {
                let sig = fingerprint_tool_failure(
                    entry
                        .client_tool_name
                        .as_deref()
                        .unwrap_or(&entry.wire_tool_name),
                    entry.error_kind,
                    entry.v4a_auto_repaired,
                    &entry.signature,
                );
                entry.version = LEDGER_ENTRY_SCHEMA_VERSION;
                entry.signature = sig.signature;
                entry.fingerprint = sig.fingerprint;
            }
            if let Some(row) = serialize_failure(entry) {
                ledger.push_row(row);
                ledger.evict_over_budget();
            }
        }
        ledger
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.limits.max_records > 0
    }

    /// Number of failed calls currently retained in the ledger.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Retained failure entries, newest first.
    #[must_use]
    pub fn entries_newest_first(&self, limit: usize) -> Vec<ToolFailureEntry> {
        self.rows
            .iter()
            .rev()
            .take(limit)
            .map(|r| r.entry.clone())
            .collect()
    }

    /// Aggregates the top recurring failure patterns across all retained entries.
    #[must_use]
    pub fn top_patterns(&self) -> Vec<ToolFailurePattern> {
        if self.limits.top_patterns_limit == 0 || self.rows.is_empty() {
            return Vec::new();
        }
        let mut by_fp: HashMap<&str, ToolFailurePattern> = HashMap::new();
        for row in &self.rows {
            let e = &row.entry;
            let tool_name = e
                .client_tool_name
                .as_deref()
                .unwrap_or(e.wire_tool_name.as_str());
            by_fp
                .entry(e.fingerprint.as_str())
                .and_modify(|pat| {
                    pat.count = pat.count.saturating_add(1);
                    if e.recorded_at_unix_ms >= pat.last_seen_unix_ms {
                        pat.last_seen_unix_ms = e.recorded_at_unix_ms;
                        pat.sample_call_id = Some(e.call_id.clone());
                    }
                })
                .or_insert_with(|| ToolFailurePattern {
                    fingerprint: e.fingerprint.clone(),
                    tool_name: tool_name.to_owned(),
                    error_kind: e.error_kind,
                    signature: e.signature.clone(),
                    count: 1,
                    last_seen_unix_ms: e.recorded_at_unix_ms,
                    sample_call_id: Some(e.call_id.clone()),
                });
        }
        let mut patterns: Vec<ToolFailurePattern> = by_fp.into_values().collect();
        patterns.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| b.last_seen_unix_ms.cmp(&a.last_seen_unix_ms))
                .then_with(|| a.fingerprint.cmp(&b.fingerprint))
        });
        patterns.truncate(self.limits.top_patterns_limit);
        patterns
    }

    /// Builds a redacted [`ToolFailureEntry`], inserts it (deduplicating updates to the same
    /// `call_id`), and returns the disk flush operation when a backing file is configured.
    pub fn record(
        &mut self,
        input: ToolFailureInput<'_>,
    ) -> (ToolFailureSignature, Option<PendingLedgerFlush>) {
        let effective_tool = input.client_tool_name.unwrap_or(input.wire_tool_name);
        let sig = fingerprint_tool_failure(
            effective_tool,
            input.error_kind,
            input.v4a_auto_repaired,
            input.output_text,
        );
        if !self.is_enabled() {
            return (sig, None);
        }

        let entry = ToolFailureEntry {
            version: LEDGER_ENTRY_SCHEMA_VERSION,
            recorded_at_unix_ms: input.recorded_at_unix_ms,
            call_id: clip_utf8(input.call_id, MAX_LABEL_BYTES).to_owned(),
            task_id: clip_utf8(input.task_id, MAX_LABEL_BYTES).to_owned(),
            provider_id: clip_utf8(input.provider_id, MAX_LABEL_BYTES).to_owned(),
            model_id: clip_utf8(input.model_id, MAX_LABEL_BYTES).to_owned(),
            harness_profile: clip_utf8(input.harness_profile, MAX_LABEL_BYTES).to_owned(),
            orchestrator_mode: input
                .orchestrator_mode
                .map(|m| clip_utf8(m, MAX_LABEL_BYTES).to_owned()),
            route: input.route,
            wire_tool_name: clip_utf8(input.wire_tool_name, MAX_LABEL_BYTES).to_owned(),
            client_tool_name: input
                .client_tool_name
                .map(|n| clip_utf8(n, MAX_LABEL_BYTES).to_owned()),
            status: input.status,
            error_kind: input.error_kind,
            v4a_auto_repaired: input.v4a_auto_repaired,
            fingerprint: sig.fingerprint.clone(),
            signature: sig.signature.clone(),
        };

        let Some(row) = serialize_failure(entry) else {
            return (sig, None);
        };
        if row.serialized_line.len() > self.limits.max_file_bytes {
            return (sig, None);
        }

        let mut replaced_existing = false;
        if let Some(pos) = self.rows.iter().rposition(|r| {
            r.entry.call_id == row.entry.call_id && r.entry.task_id == row.entry.task_id
        }) && let Some(removed) = self.rows.remove(pos)
        {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(removed.serialized_line.len());
            replaced_existing = true;
        }

        self.push_row(row);
        let evicted = self.evict_over_budget();
        (sig, self.snapshot(!replaced_existing && !evicted))
    }

    /// Clears all retained records and returns a snapshot when backed by disk.
    pub fn clear(&mut self) -> Option<PendingLedgerFlush> {
        self.rows.clear();
        self.total_bytes = 0;
        self.snapshot(false)
    }

    fn push_row(&mut self, row: StoredFailureRow) {
        self.total_bytes = self.total_bytes.saturating_add(row.serialized_line.len());
        self.rows.push_back(row);
    }

    fn snapshot(&self, append_last: bool) -> Option<PendingLedgerFlush> {
        Some(PendingLedgerFlush {
            path: self.path.clone()?,
            rows: self
                .rows
                .iter()
                .map(|row| Arc::clone(&row.serialized_line))
                .collect(),
            append_last,
        })
    }

    fn evict_over_budget(&mut self) -> bool {
        let mut evicted = false;
        while self.rows.len() > self.limits.max_records
            || self.total_bytes > self.limits.max_file_bytes
        {
            let Some(old) = self.rows.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(old.serialized_line.len());
            evicted = true;
        }
        evicted
    }
}

fn serialize_failure(entry: ToolFailureEntry) -> Option<StoredFailureRow> {
    let mut line = serde_json::to_vec(&entry).ok()?;
    line.push(b'\n');
    Some(StoredFailureRow {
        entry,
        serialized_line: line.into(),
    })
}

fn sanitize_slug(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unknown".to_owned();
    }
    let mut out = String::with_capacity(trimmed.len().min(64));
    for ch in trimmed.chars().take(64) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

fn clip_utf8(s: &str, max_bytes: usize) -> &str {
    s.get(..s.floor_char_boundary(max_bytes))
        .unwrap_or_default()
}

struct TempFileCleanup<'a> {
    path: &'a Path,
    armed: bool,
}

impl Drop for TempFileCleanup<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(self.path);
        }
    }
}

fn ensure_parent_dir(target: &Path) -> Result<(), ToolFailureLedgerError> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| ToolFailureLedgerError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    Ok(())
}

fn append_private_line(target: &Path, line: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(target)?;
    file.write_all(line)?;
    file.sync_data()
}

fn write_private_rows_atomic(
    target: &Path,
    rows: &[Arc<[u8]>],
) -> Result<(), ToolFailureLedgerError> {
    ensure_parent_dir(target)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(TOOL_FAILURES_FILE_NAME);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4().simple()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }

    let mut guard = TempFileCleanup {
        path: &tmp_path,
        armed: true,
    };
    let mut file = opts
        .open(&tmp_path)
        .map_err(|source| ToolFailureLedgerError::Io {
            path: tmp_path.clone(),
            source,
        })?;
    {
        let mut writer = io::BufWriter::new(&mut file);
        rows.iter()
            .try_for_each(|row| writer.write_all(row))
            .and_then(|()| writer.flush())
            .map_err(|source| ToolFailureLedgerError::Io {
                path: tmp_path.clone(),
                source,
            })?;
    }
    file.sync_all()
        .map_err(|source| ToolFailureLedgerError::Io {
            path: tmp_path.clone(),
            source,
        })?;
    drop(file);

    fs::rename(&tmp_path, target).map_err(|source| ToolFailureLedgerError::Io {
        path: target.to_path_buf(),
        source,
    })?;
    guard.armed = false;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_historical_failure_corpus_without_false_positives_on_file_reads() {
        // 1. Sandbox rejection on direct `exec_command` (`call_27334e2d2592`)
        let cmd_rej = "exec_command failed: CreateProcess { message: \"Rejected(\\\"`/bin/zsh -lc 'rm -f /tmp/test'` rejected: rm -f style commands are not permitted. Use a safer approach\\\")\" }";
        assert_eq!(
            classify_client_tool_output(cmd_rej, false, false),
            (
                ToolCallStatus::Error,
                Some(ToolCallErrorKind::SandboxRejected)
            )
        );

        // 2. Sandbox rejection thrown inside CodeMode `exec` (`call_fd8b7d11ba73`)
        let exec_rej = "Script failed\nWall time 0.0 seconds\nOutput:\n\nScript error:\nexec_command failed: CreateProcess { message: \"Rejected(\\\"`/bin/zsh -lc 'rm -rf target'` rejected: rm -f style commands are not permitted. Use a safer approach\\\")\" }";
        assert_eq!(
            classify_client_tool_output(exec_rej, false, true),
            (
                ToolCallStatus::Error,
                Some(ToolCallErrorKind::SandboxRejected)
            )
        );

        // 3. Silent Python syntax crash inside `Script completed` (`call_524192ca2d16` / `call_5874bccce253`)
        let silent_py = "Script completed\nWall time 0.1 seconds\nOutput:\n\n  File \"<stdin>\", line 13\n    print(\"\n          ^\nSyntaxError: unterminated string literal (detected at line 13)\n";
        assert_eq!(
            classify_client_tool_output(silent_py, false, true),
            (
                ToolCallStatus::Error,
                Some(ToolCallErrorKind::SubprocessError)
            )
        );

        // 4. Normal `Script completed` reading source code mentioning `SyntaxError:` stays `Ok`
        let normal_read = "Script completed\nWall time 0.1 seconds\nOutput:\n\n=== parser.rs ===\n// Handles SyntaxError: Unexpected identifier in V8\nfn main() {}\n";
        assert_eq!(
            classify_client_tool_output(normal_read, false, true),
            (ToolCallStatus::Ok, None)
        );
    }

    #[test]
    fn fingerprints_group_diagnostics_without_retaining_input() {
        for secret in ["bare-password", "unrecognized-token"] {
            let code = format!("Script error:\nReferenceError: {secret} is not defined");
            let signature =
                fingerprint_tool_failure("exec", ToolCallErrorKind::ScriptException, false, &code);
            assert_eq!(
                signature.fingerprint,
                "exec:script_exception:reference_error"
            );
        }
    }

    #[test]
    fn ledger_compacts_to_budget_without_retaining_command_output()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("lg-failure-ledger-{}", Uuid::new_v4().simple()));
        let path = dir.join(TOOL_FAILURES_FILE_NAME);
        let limits = ToolFailureLedgerLimits {
            max_records: 3,
            max_file_bytes: 64 * 1024,
            top_patterns_limit: 5,
        };

        let mut ledger = ToolFailureLedger::open(Some(path.clone()), limits);
        for idx in 0..4_u64 {
            let cid = format!("call_{idx}");
            let (_, flush) = ledger.record(ToolFailureInput {
                recorded_at_unix_ms: 1_000 + idx,
                call_id: &cid,
                task_id: "resp_test",
                provider_id: "agy",
                model_id: "gemini-4-carbon-high",
                harness_profile: "codex",
                orchestrator_mode: Some("codex_exec"),
                route: ToolCallRoute::ClientRoundtrip,
                wire_tool_name: "mcp_lg_exec",
                client_tool_name: Some("exec"),
                status: ToolCallStatus::Error,
                error_kind: ToolCallErrorKind::ScriptException,
                v4a_auto_repaired: false,
                output_text: "Script failed\nOutput:\nScript error:\nfailed to parse function arguments: unknown field `toolSummary` containing test-password",
            });
            if let Some(f) = flush {
                f.flush(idx != 0)?;
            }
        }
        assert_eq!(ledger.len(), 3);

        let reopened = ToolFailureLedger::open(Some(path.clone()), limits);
        assert_eq!(reopened.len(), 3);
        let patterns = reopened.top_patterns();
        assert_eq!(patterns.len(), 1);
        assert_eq!(patterns.first().map(|p| p.count), Some(3));
        let entries = reopened.entries_newest_first(10);
        assert_eq!(entries.first().map(|e| e.call_id.as_str()), Some("call_3"));
        assert!(!fs::read_to_string(&path)?.contains("test-password"));
        fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn classifies_dsh_sandbox_denial_tool_call_error_and_edit_mismatch() {
        let (status, kind) = classify_client_tool_output(
            "[sandbox: file access denied under workspace-write mode]\n[exit code: 1]",
            false,
            false,
        );
        assert_eq!(status, ToolCallStatus::Error);
        assert_eq!(kind, Some(ToolCallErrorKind::SandboxRejected));

        let dsh_sig = fingerprint_tool_failure(
            "run_code",
            ToolCallErrorKind::ScriptException,
            false,
            "ToolCallError: bash failed with exit code 1",
        );
        assert_eq!(dsh_sig.signature, "dsh_tool_call_error");

        let edit_sig = fingerprint_tool_failure(
            "edit",
            ToolCallErrorKind::ToolError,
            false,
            "Could not find the exact text in src/main.rs.",
        );
        assert_eq!(edit_sig.signature, "edit_target_mismatch");
    }

    #[test]
    fn wire_prefix_signature_needs_a_failed_nested_call() {
        let prefixed = fingerprint_tool_failure(
            "exec",
            ToolCallErrorKind::ScriptException,
            false,
            "Script error:\nTypeError: tools.mcp_lg_exec_command is not a function",
        );
        assert_eq!(prefixed.signature, "wire_prefix_in_codemode");
        // A script that only mentions a wire name keeps its own diagnosis.
        let mentioned = fingerprint_tool_failure(
            "exec",
            ToolCallErrorKind::ScriptException,
            false,
            "Script error:\nSyntaxError: Unexpected token in `grep mcp_lg_ src/`",
        );
        assert_eq!(mentioned.signature, "syntax_error");
    }
}
