use super::*;

/// Borrow only the submitted operations. Code and generic dispatchers
/// retain their existing script diagnostics and preview.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodexCellInput<'a> {
    #[serde(borrow)]
    pub patch: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow)]
    pub commands: Option<&'a serde_json::value::RawValue>,
    #[serde(rename = "toolSummary")]
    _summary: Option<serde::de::IgnoredAny>,
}

/// Removes billing noise and terminal control sequences, reporting whether anything changed.
#[must_use]
pub fn readable_output(raw: &str) -> (String, bool) {
    let billing_clean = strip_billing_noise(raw);
    let term_clean = scrub_terminal_control_noise(&billing_clean);
    let changed = term_clean.len() != raw.len() || term_clean.as_ref() != raw;
    (term_clean.into_owned(), changed)
}

pub use liftgate_v4a::diagnose_apply_patch_failure;
use liftgate_v4a::extract_patch_field;

/// Only a structured edit starts with one patch and runs checks strictly
/// after it succeeds. Never infer rollback for a user-supplied script.
pub(crate) fn diagnose_cell_patch(text: &str, patch: &str, limit: usize) -> Option<String> {
    if text.len() > limit || !text.starts_with("Script failed\n") {
        return None;
    }
    let (header, error) = text.split_once("\nScript error:\n")?;
    let diag = diagnose_apply_patch_failure(error, Some(patch))?;
    let report = format!("{header}\nScript error:\n{diag}\nNo shell checks ran.");
    (report.len() <= limit).then_some(report)
}

/// Script language of a CodeMode call when the arguments or tool kind reveal it.
#[must_use]
pub fn script_language(is_custom: bool, arguments: &str) -> Option<String> {
    if is_custom {
        return Some("js".to_owned());
    }
    let parsed = serde_json::from_str::<serde_json::Value>(arguments).ok()?;
    let obj = parsed.as_object()?;
    let declared = ["language", "lang", "runtime"]
        .iter()
        .find_map(|key| obj.get(*key).and_then(serde_json::Value::as_str));
    match declared.map(str::to_ascii_lowercase).as_deref() {
        Some("py" | "python" | "python3") => Some("py".to_owned()),
        Some("js" | "javascript" | "ts" | "typescript" | "node" | "bun") => Some("js".to_owned()),
        Some("sh" | "bash" | "shell") => Some("sh".to_owned()),
        Some(_) | None => obj.contains_key("code").then(|| "js".to_owned()),
    }
}

/// `true` when the gateway rewrote a V4A patch (fences, missing envelope, merged hunks) before
/// forwarding it to the client.
#[must_use]
pub fn patch_was_repaired(client_tool: &str, wire_arguments: &str, client_arguments: &str) -> bool {
    let name = client_tool.trim();
    let is_patch_tool =
        name.eq_ignore_ascii_case("apply_patch") || name.eq_ignore_ascii_case("patch");
    is_patch_tool && extract_patch_field(wire_arguments) != extract_patch_field(client_arguments)
}

/// A tool result observed in an incoming request.
#[derive(Clone, Debug)]
pub struct ObservedToolResult<'a> {
    pub call_id: &'a str,
    pub output: &'a str,
    pub is_error: bool,
    pub images: Vec<ToolOutputImage>,
}

/// Tool results in the trailing user messages of a request (after the last assistant message),
/// with the image blocks that follow each result attributed to it.
#[must_use]
pub fn trailing_tool_results(messages: &[CanonicalMessage]) -> Vec<ObservedToolResult<'_>> {
    let mut out: Vec<ObservedToolResult<'_>> = Vec::new();
    for msg in trailing_messages(messages) {
        let mut attach_to: Option<usize> = None;
        for part in &msg.parts {
            match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    attach_to = Some(out.len());
                    out.push(ObservedToolResult {
                        call_id,
                        output,
                        is_error: *is_error,
                        images: Vec::new(),
                    });
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    if let Some(result) = attach_to.and_then(|idx| out.get_mut(idx)) {
                        result.images.push(ToolOutputImage::probe(media_type, data));
                    }
                }
                CanonicalPart::Text(_)
                | CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. }
                | CanonicalPart::ToolCall { .. } => {
                    attach_to = None;
                }
            }
        }
    }
    out
}

fn trailing_messages(messages: &[CanonicalMessage]) -> &[CanonicalMessage] {
    let start = messages
        .iter()
        .rposition(|m| m.role == CanonicalRole::Assistant)
        .map_or(0, |idx| idx.saturating_add(1));
    messages.get(start..).unwrap_or_default()
}

impl ToolCallEntry {
    /// Only the emitting and receiving requests own this detail, not later replays of its ID.
    pub(super) fn belongs_to(&self, task_id: &str) -> bool {
        self.record.task_id == task_id || self.record.result_task_id.as_deref() == Some(task_id)
    }
}
