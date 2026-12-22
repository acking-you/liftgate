//! Live conversations: what the dashboard shows as a chat transcript of a running turn.
//!
//! Harnesses resend the whole conversation with every request, so a running turn already holds
//! everything a transcript needs. While a dashboard watches (it renews a short lease with each
//! read), [`LiveConversationStore`] keeps a bounded copy of each new turn's conversation and
//! appends the answer and reasoning as they stream. When no dashboard has asked within
//! [`WATCH_WINDOW_MS`] the gateway stops copying and drops everything; nothing is ever written
//! to disk.
//!
//! Every part of an entry is bounded: the newest messages are kept until
//! [`HISTORY_TEXT_BUDGET`] is spent (each part at most [`HISTORY_PART_BYTES`], with a fixed
//! cost per message and part and their copied names and IDs counted against it), at most
//! [`HISTORY_MAX_MESSAGES`] messages and [`HISTORY_MAX_PARTS`] parts, images within
//! [`HISTORY_IMAGE_BUDGET`], and the streamed answer and reasoning keep their latest
//! [`STREAM_TEXT_BYTES`]. At most [`MAX_KEPT`] turns are kept, [`MAX_FINISHED_KEPT`] of them
//! finished.
//!
//! No async runtime, locks or I/O: the gateway holds the store under its telemetry lock.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, is_ephemeral_harness_context_text,
};
use liftgate_types::session_key::truncate_head_tail_lines;
use liftgate_types::telemetry::{CapturedFullMessage, CapturedFullPart};
use serde::{Deserialize, Serialize};

/// How long one dashboard read keeps the gateway copying new turns.
pub const WATCH_WINDOW_MS: u64 = 30_000;
/// Most turns kept at once (running and finished).
pub const MAX_KEPT: usize = 12;
/// Most finished turns kept; the oldest finished go first.
pub const MAX_FINISHED_KEPT: usize = 6;
/// Text bytes of a turn's conversation kept, newest messages first.
pub const HISTORY_TEXT_BUDGET: usize = 512 * 1024;
/// Most bytes kept of one text, reasoning, tool call or tool result part.
pub const HISTORY_PART_BYTES: usize = 32 * 1024;
/// Base64 bytes of images kept per turn.
pub const HISTORY_IMAGE_BUDGET: usize = 768 * 1024;
/// Most base64 bytes kept of one image.
pub const HISTORY_IMAGE_BYTES: usize = 384 * 1024;
/// Most messages kept of a turn's conversation.
pub const HISTORY_MAX_MESSAGES: usize = 400;
/// Most parts kept of a turn's conversation (besides one omission marker per message).
pub const HISTORY_MAX_PARTS: usize = 1_000;
/// Text budget a kept message or part costs besides its body (its fields and vector slot).
const ENTRY_OVERHEAD_BYTES: usize = 128;
/// Most bytes kept of a copied tool name, call ID or media type.
const METADATA_BYTES: usize = 256;
/// Latest bytes kept of the streamed answer, and of the streamed reasoning.
pub const STREAM_TEXT_BYTES: usize = 128 * 1024;

const PREVIEWABLE_IMAGE_TYPES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/gif",
    "image/webp",
];
const OMITTED_PART: &str = "[...omitted: the live view keeps the newest messages first...]";

/// A turn's conversation as the dashboard reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveConversation {
    pub task_id: String,
    /// Changes each time the kept history is replaced, so a reader refetches it only then.
    pub history_revision: u32,
    /// The kept messages, oldest first; absent when the reader asked without history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<CapturedFullMessage>>,
    /// Messages the turn carried.
    pub total_messages: usize,
    /// Older messages left out to stay within the budget.
    pub omitted_messages: usize,
    /// Some kept part was shortened.
    pub history_truncated: bool,
    /// The answer streamed so far (its latest part).
    pub output: String,
    /// Bytes dropped from the front of `output`.
    pub output_dropped_bytes: usize,
    /// The reasoning streamed so far (its latest part).
    pub reasoning: String,
    /// Bytes dropped from the front of `reasoning`.
    pub reasoning_dropped_bytes: usize,
    pub finished: bool,
}

/// The turns kept now and how long the gateway keeps copying.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveConversationList {
    pub watching_until_unix_ms: u64,
    pub conversations: Vec<LiveConversationSummary>,
}

/// One kept turn, without its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveConversationSummary {
    pub task_id: String,
    pub history_revision: u32,
    pub kept_messages: usize,
    pub total_messages: usize,
    pub finished: bool,
}

/// A bounded copy of a turn's conversation, built outside the telemetry lock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveHistory {
    messages: Vec<CapturedFullMessage>,
    total_messages: usize,
    omitted_messages: usize,
    truncated: bool,
}

/// What one copy may still take: text bytes (bodies, copied metadata and a fixed cost per kept
/// message and part), image bytes, and a count of parts.
struct Budget {
    text: usize,
    image: usize,
    parts: usize,
    truncated: bool,
}

impl Budget {
    /// Takes `bytes` of the text budget when they fit.
    fn take(&mut self, bytes: usize) -> bool {
        if bytes > self.text {
            return false;
        }
        self.text -= bytes;
        true
    }
}

impl LiveHistory {
    /// Copies the newest messages of `earlier` followed by `request` (the history a pooled
    /// session holds, then what the request sent) within the budgets.
    #[must_use]
    pub fn from_messages(earlier: &[CanonicalMessage], request: &[CanonicalMessage]) -> Self {
        let total_messages = earlier.len().saturating_add(request.len());
        let mut budget = Budget {
            text: HISTORY_TEXT_BUDGET,
            image: HISTORY_IMAGE_BUDGET,
            parts: HISTORY_MAX_PARTS,
            truncated: false,
        };
        let mut kept = Vec::new();
        let all: Vec<&CanonicalMessage> = earlier.iter().chain(request).collect();
        for (index, msg) in all.into_iter().enumerate().rev() {
            if kept.len() >= HISTORY_MAX_MESSAGES || budget.parts == 0 {
                break;
            }
            // The newest message is always kept, at least as its omission marker.
            if !kept.is_empty() && !budget.take(ENTRY_OVERHEAD_BYTES) {
                break;
            }
            kept.push(convert_message(index, msg, &mut budget));
        }
        kept.reverse();
        let omitted_messages = total_messages.saturating_sub(kept.len());
        Self {
            messages: kept,
            total_messages,
            omitted_messages,
            truncated: budget.truncated,
        }
    }
}

/// `raw` cut to at most `max` bytes at a char boundary.
fn clip(raw: &str, max: usize) -> String {
    if raw.len() <= max {
        return raw.to_owned();
    }
    let mut end = max;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw.get(..end).unwrap_or_default().to_owned()
}

fn convert_message(
    index: usize,
    msg: &CanonicalMessage,
    budget: &mut Budget,
) -> CapturedFullMessage {
    let role = match msg.role {
        CanonicalRole::User => "user",
        CanonicalRole::Assistant => "assistant",
    };
    let mut total_bytes = 0usize;
    let mut parts = Vec::new();
    let mut dropped_parts = false;
    for part in &msg.parts {
        total_bytes = total_bytes.saturating_add(part.estimated_heap_bytes());
        if dropped_parts {
            continue;
        }
        // A part's fixed cost and its copied metadata are paid before anything is copied.
        let metadata = match part {
            CanonicalPart::ImageBase64 {
                media_type,
                declared_media_type,
                ..
            } => media_type
                .len()
                .saturating_add(declared_media_type.as_deref().map_or(0, str::len)),
            CanonicalPart::ToolCall { call_id, name, .. } => {
                call_id.len().saturating_add(name.len())
            }
            CanonicalPart::ToolResult { call_id, .. } => call_id.len(),
            _ => 0,
        }
        .min(METADATA_BYTES.saturating_mul(2));
        if budget.parts == 0 || !budget.take(ENTRY_OVERHEAD_BYTES.saturating_add(metadata)) {
            dropped_parts = true;
            continue;
        }
        budget.parts -= 1;
        parts.push(convert_part(part, budget));
    }
    if dropped_parts {
        // One fixed marker per message; messages are capped, so markers are too.
        budget.truncated = true;
        parts.push(CapturedFullPart::Text {
            is_developer_instructions: false,
            bytes: 0,
            text: OMITTED_PART.to_owned(),
        });
    }
    CapturedFullMessage {
        index,
        role: role.to_owned(),
        in_delta: false,
        total_bytes,
        parts,
    }
}

fn convert_part(part: &CanonicalPart, budget: &mut Budget) -> CapturedFullPart {
    let mut bound = |raw: &str| bound_text(raw, &mut budget.text, &mut budget.truncated);
    match part {
        CanonicalPart::Text(text) => CapturedFullPart::Text {
            is_developer_instructions: is_ephemeral_harness_context_text(text),
            bytes: text.len(),
            text: bound(text),
        },
        CanonicalPart::Reasoning(text) => CapturedFullPart::Reasoning {
            bytes: text.len(),
            text: bound(text),
        },
        CanonicalPart::SignedThinking { thinking, .. } => CapturedFullPart::Reasoning {
            bytes: thinking.len(),
            text: bound(thinking),
        },
        CanonicalPart::RedactedThinking { data } => CapturedFullPart::Reasoning {
            bytes: data.len(),
            text: "[redacted_thinking]".to_owned(),
        },
        CanonicalPart::ImageBase64 {
            media_type,
            data,
            declared_media_type,
            in_tool_result: _,
        } => CapturedFullPart::Image {
            media_type: clip(media_type, METADATA_BYTES),
            declared_media_type: declared_media_type.clone(),
            base64_bytes: data.len(),
            data: bound_image(media_type, data, &mut budget.image),
        },
        CanonicalPart::ToolCall {
            call_id,
            name,
            arguments,
            is_custom,
        } => CapturedFullPart::ToolCall {
            call_id: clip(call_id, METADATA_BYTES),
            name: clip(name, METADATA_BYTES),
            is_custom: *is_custom,
            bytes: arguments.len(),
            arguments: bound(arguments),
        },
        CanonicalPart::ToolResult {
            call_id,
            output,
            is_error,
        } => CapturedFullPart::ToolResult {
            call_id: clip(call_id, METADATA_BYTES),
            is_error: *is_error,
            bytes: output.len(),
            output: bound(output),
        },
    }
}

fn bound_text(raw: &str, budget: &mut usize, truncated: &mut bool) -> String {
    let cap = (*budget).min(HISTORY_PART_BYTES);
    if raw.len() <= cap {
        *budget = budget.saturating_sub(raw.len());
        return raw.to_owned();
    }
    *truncated = true;
    if cap < 1024 {
        // The marker is fixed and paid for by the part's overhead.
        *budget = 0;
        return OMITTED_PART.to_owned();
    }
    let kept = truncate_head_tail_lines(raw, cap, "message part");
    *budget = budget.saturating_sub(kept.len());
    kept
}

/// Keeps a raster image's base64 data while it fits; the dashboard embeds it in a `data:` URL.
fn bound_image(media_type: &str, data: &str, budget: &mut usize) -> Option<String> {
    let media_type = media_type.trim();
    let raster = PREVIEWABLE_IMAGE_TYPES
        .iter()
        .any(|known| media_type.eq_ignore_ascii_case(known));
    if !raster || data.is_empty() || data.len() > HISTORY_IMAGE_BYTES.min(*budget) {
        return None;
    }
    let base64 = data
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'\r' | b'\n'));
    if !base64 {
        return None;
    }
    *budget = budget.saturating_sub(data.len());
    Some(data.to_owned())
}

/// Streamed text that keeps only its latest [`STREAM_TEXT_BYTES`].
#[derive(Clone, Debug, Default)]
struct StreamText {
    text: String,
    dropped: usize,
}

impl StreamText {
    fn push(&mut self, delta: &str) {
        self.text.push_str(delta);
        // Trim in steps so a long answer is not copied on every chunk.
        if self.text.len() > STREAM_TEXT_BYTES.saturating_add(STREAM_TEXT_BYTES / 4) {
            let mut cut = self.text.len().saturating_sub(STREAM_TEXT_BYTES);
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut = cut.saturating_add(1);
            }
            self.text.drain(..cut);
            self.dropped = self.dropped.saturating_add(cut);
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    started_seq: u64,
    finished_seq: Option<u64>,
    history: LiveHistory,
    history_revision: u32,
    output: StreamText,
    reasoning: StreamText,
}

/// The kept turns, keyed by task id.
#[derive(Debug, Default)]
pub struct LiveConversationStore {
    entries: BTreeMap<String, Entry>,
    next_seq: u64,
}

impl LiveConversationStore {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_seq: 0,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops every kept turn (the dashboard stopped watching).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn bump(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }

    /// Starts keeping `task_id` with `history`, replacing an earlier attempt of the same turn.
    pub fn begin(&mut self, task_id: &str, history: LiveHistory) {
        if !self.entries.contains_key(task_id) {
            while self.entries.len() >= MAX_KEPT {
                if !self.evict_oldest() {
                    break;
                }
            }
        }
        let started_seq = self.bump();
        let history_revision = self
            .entries
            .get(task_id)
            .map_or(1, |prev| prev.history_revision.wrapping_add(1));
        self.entries.insert(
            task_id.to_owned(),
            Entry {
                started_seq,
                finished_seq: None,
                history,
                history_revision,
                output: StreamText::default(),
                reasoning: StreamText::default(),
            },
        );
    }

    /// Replaces the kept history of a running turn (its session's earlier messages became
    /// known). Returns `false` when the turn is not kept.
    pub fn replace_history(&mut self, task_id: &str, history: LiveHistory) -> bool {
        let Some(entry) = self.entries.get_mut(task_id) else {
            return false;
        };
        entry.history = history;
        entry.history_revision = entry.history_revision.wrapping_add(1);
        true
    }

    #[must_use]
    pub fn is_kept(&self, task_id: &str) -> bool {
        self.entries.contains_key(task_id)
    }

    pub fn append_output(&mut self, task_id: &str, delta: &str) {
        if let Some(entry) = self.entries.get_mut(task_id) {
            entry.output.push(delta);
        }
    }

    pub fn append_reasoning(&mut self, task_id: &str, delta: &str) {
        if let Some(entry) = self.entries.get_mut(task_id) {
            entry.reasoning.push(delta);
        }
    }

    /// Marks the turn finished; finished turns beyond [`MAX_FINISHED_KEPT`] go, oldest first.
    pub fn finish(&mut self, task_id: &str) {
        let seq = self.bump();
        let Some(entry) = self.entries.get_mut(task_id) else {
            return;
        };
        if entry.finished_seq.is_none() {
            entry.finished_seq = Some(seq);
        }
        loop {
            let finished = self
                .entries
                .values()
                .filter(|e| e.finished_seq.is_some())
                .count();
            if finished <= MAX_FINISHED_KEPT || !self.evict_oldest_finished() {
                break;
            }
        }
    }

    fn evict_oldest_finished(&mut self) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter_map(|(id, e)| e.finished_seq.map(|seq| (seq, id)))
            .min()
            .map(|(_, id)| id.clone());
        oldest.is_some_and(|id| self.entries.remove(&id).is_some())
    }

    /// Evicts the oldest finished turn, else the oldest running one.
    fn evict_oldest(&mut self) -> bool {
        if self.evict_oldest_finished() {
            return true;
        }
        let oldest = self
            .entries
            .iter()
            .min_by_key(|(_, e)| e.started_seq)
            .map(|(id, _)| id.clone());
        oldest.is_some_and(|id| self.entries.remove(&id).is_some())
    }

    /// The kept turn `task_id`, with its messages when `with_history`.
    #[must_use]
    pub fn conversation(&self, task_id: &str, with_history: bool) -> Option<LiveConversation> {
        let entry = self.entries.get(task_id)?;
        Some(LiveConversation {
            task_id: task_id.to_owned(),
            history_revision: entry.history_revision,
            messages: with_history.then(|| entry.history.messages.clone()),
            total_messages: entry.history.total_messages,
            omitted_messages: entry.history.omitted_messages,
            history_truncated: entry.history.truncated,
            output: entry.output.text.clone(),
            output_dropped_bytes: entry.output.dropped,
            reasoning: entry.reasoning.text.clone(),
            reasoning_dropped_bytes: entry.reasoning.dropped,
            finished: entry.finished_seq.is_some(),
        })
    }

    /// The kept turns, newest first.
    #[must_use]
    pub fn list(&self, watching_until_unix_ms: u64) -> LiveConversationList {
        let mut kept: Vec<(&String, &Entry)> = self.entries.iter().collect();
        kept.sort_by_key(|(_, e)| std::cmp::Reverse(e.started_seq));
        LiveConversationList {
            watching_until_unix_ms,
            conversations: kept
                .into_iter()
                .map(|(id, e)| LiveConversationSummary {
                    task_id: id.clone(),
                    history_revision: e.history_revision,
                    kept_messages: e.history.messages.len(),
                    total_messages: e.history.total_messages,
                    finished: e.finished_seq.is_some(),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(role: CanonicalRole, text: &str) -> CanonicalMessage {
        CanonicalMessage {
            role,
            parts: vec![CanonicalPart::Text(text.to_owned())],
        }
    }

    #[test]
    fn keeps_newest_messages_within_budget_and_bounds_streams() {
        let big = "x".repeat(HISTORY_PART_BYTES);
        let earlier: Vec<CanonicalMessage> = (0..40)
            .map(|_| text(CanonicalRole::Assistant, &big))
            .collect();
        let request = [text(CanonicalRole::User, "latest question")];
        let history = LiveHistory::from_messages(&earlier, &request);
        assert_eq!(history.total_messages, 41);
        assert!(history.omitted_messages > 0);
        let kept_bytes: usize = history
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .map(|p| match p {
                CapturedFullPart::Text { text, .. } => text.len(),
                _ => 0,
            })
            .sum();
        assert!(kept_bytes <= HISTORY_TEXT_BUDGET);
        assert_eq!(history.messages.last().map(|m| m.index), Some(40));

        let mut store = LiveConversationStore::new();
        store.begin("t1", history);
        let chunk = "é".repeat(1024);
        for _ in 0..200 {
            store.append_output("t1", &chunk);
        }
        let conv = store.conversation("t1", false);
        assert!(conv.as_ref().is_some_and(|c| c.messages.is_none()
            && c.output.len() <= STREAM_TEXT_BYTES + STREAM_TEXT_BYTES / 4
            && c.output_dropped_bytes > 0));
    }

    #[test]
    fn bounds_parts_and_metadata_not_only_bodies() {
        let long_id = "c".repeat(10_000);
        let calls: Vec<CanonicalMessage> = (0..50)
            .map(|_| CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: (0..500)
                    .map(|_| CanonicalPart::ToolCall {
                        call_id: long_id.clone(),
                        name: long_id.clone(),
                        arguments: String::new(),
                        is_custom: false,
                    })
                    .collect(),
            })
            .collect();
        let history = LiveHistory::from_messages(&calls, &[]);
        let parts: usize = history.messages.iter().map(|m| m.parts.len()).sum();
        assert!(parts <= HISTORY_MAX_PARTS + history.messages.len());
        assert!(history.messages.len() <= HISTORY_MAX_MESSAGES);
        assert!(history.truncated && history.omitted_messages > 0);
        let copied: usize = history
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .map(|p| match p {
                CapturedFullPart::ToolCall { call_id, name, .. } => call_id.len() + name.len(),
                CapturedFullPart::Text { text, .. } => text.len(),
                _ => 0,
            })
            .sum();
        assert!(copied <= HISTORY_TEXT_BUDGET);
    }

    #[test]
    fn evicts_finished_turns_first_and_caps_them() {
        let mut store = LiveConversationStore::new();
        for i in 0..(MAX_KEPT + 3) {
            let id = format!("t{i}");
            store.begin(&id, LiveHistory::default());
            if i % 2 == 0 {
                store.finish(&id);
            }
        }
        let list = store.list(0);
        assert!(list.conversations.len() <= MAX_KEPT);
        let finished = list.conversations.iter().filter(|c| c.finished).count();
        assert!(finished <= MAX_FINISHED_KEPT);
        // The running turns survive eviction while finished ones remain to evict.
        assert!(store.is_kept("t1") && store.is_kept(&format!("t{}", MAX_KEPT + 2)));
    }
}
