//! Outbound multimodal retention.
//!
//! Harnesses resend the whole conversation on every turn, so screenshots and other attachments
//! accumulate until the request or the model's context overflows. When
//! [`OptimizationPolicy::media_retention`] is on, only the [`DEFAULT_RETAINED_MEDIA`] most recent
//! media parts are forwarded; each older one is replaced in place by a short text note.
//!
//! The transform is applied to the outbound copy of the history only. Messages, their order,
//! roles, tool calls and tool-result ids stay unchanged, so session prefix hashes and stored
//! `previous_response_id` history (computed from the unpruned request) are not affected.
//!
//! Every media kind is classified by [`media_kind`], whose exhaustive match makes a new
//! multimodal [`CanonicalPart`] variant (audio, documents, video) a compile error until it is
//! classified here.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use liftgate_types::canonical::{CanonicalMessage, CanonicalPart};
use liftgate_types::provider::OptimizationPolicy;

/// Number of most recent media parts forwarded when retention is on.
pub const DEFAULT_RETAINED_MEDIA: usize = 10;

/// Kind of multimodal content part subject to retention.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Image,
}

impl MediaKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Image => "image",
        }
    }
}

/// Classifies `part` as media, or `None` for text, reasoning and tool parts.
#[must_use]
pub const fn media_kind(part: &CanonicalPart) -> Option<MediaKind> {
    match part {
        CanonicalPart::ImageBase64 { .. } => Some(MediaKind::Image),
        CanonicalPart::Text(_)
        | CanonicalPart::Reasoning(_)
        | CanonicalPart::SignedThinking { .. }
        | CanonicalPart::RedactedThinking { .. }
        | CanonicalPart::ToolCall { .. }
        | CanonicalPart::ToolResult { .. } => None,
    }
}

/// Outcome of one retention pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaRetentionReport {
    /// Media parts in the input.
    pub input: usize,
    /// Media parts replaced by a note.
    pub removed: usize,
    /// Payload bytes (media type plus encoded data) no longer forwarded.
    pub removed_bytes: usize,
}

impl MediaRetentionReport {
    #[must_use]
    pub const fn retained(&self) -> usize {
        self.input.saturating_sub(self.removed)
    }

    #[must_use]
    pub const fn changed(&self) -> bool {
        self.removed > 0
    }
}

/// Counts media parts across `messages`.
#[must_use]
pub fn count_media(messages: &[CanonicalMessage]) -> usize {
    messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter(|p| media_kind(p).is_some())
        .count()
}

fn omitted_note(kind: MediaKind, keep: usize) -> CanonicalPart {
    CanonicalPart::Text(format!(
        "[Earlier {} omitted by the gateway: only the {keep} most recent attachments are forwarded.]",
        kind.label()
    ))
}

/// Applies `policy.media_retention` with the default limit.
#[must_use]
pub fn apply_policy<'a>(
    messages: Cow<'a, [CanonicalMessage]>,
    policy: &OptimizationPolicy,
) -> (Cow<'a, [CanonicalMessage]>, MediaRetentionReport) {
    if policy.media_retention {
        retain_recent_media(messages, DEFAULT_RETAINED_MEDIA)
    } else {
        (messages, MediaRetentionReport::default())
    }
}

/// Keeps the `keep` most recent media parts and replaces older ones with a text note.
///
/// Returns `messages` untouched (no copy) when it holds at most `keep` media parts.
#[must_use]
pub fn retain_recent_media(
    messages: Cow<'_, [CanonicalMessage]>,
    keep: usize,
) -> (Cow<'_, [CanonicalMessage]>, MediaRetentionReport) {
    let input = count_media(&messages);
    let mut remaining = input.saturating_sub(keep);
    let mut report = MediaRetentionReport {
        input,
        removed: remaining,
        removed_bytes: 0,
    };
    if remaining == 0 {
        return (messages, report);
    }
    let mut omit = |part: &CanonicalPart| -> Option<CanonicalPart> {
        let kind = media_kind(part)?;
        if remaining == 0 {
            return None;
        }
        remaining -= 1;
        report.removed_bytes = report
            .removed_bytes
            .saturating_add(part.estimated_heap_bytes());
        Some(omitted_note(kind, keep))
    };
    let out = match messages {
        Cow::Owned(mut owned) => {
            for part in owned.iter_mut().flat_map(|m| m.parts.iter_mut()) {
                if let Some(note) = omit(part) {
                    *part = note;
                }
            }
            owned
        }
        // Clone only what is forwarded: omitted media payloads are never copied.
        Cow::Borrowed(borrowed) => borrowed
            .iter()
            .map(|m| CanonicalMessage {
                role: m.role,
                parts: m
                    .parts
                    .iter()
                    .map(|p| omit(p).unwrap_or_else(|| p.clone()))
                    .collect(),
            })
            .collect(),
    };
    (Cow::Owned(out), report)
}
