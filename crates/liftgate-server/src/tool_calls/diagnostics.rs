use super::*;

/// Removes billing noise and terminal control sequences, reporting whether anything changed.
#[must_use]
pub fn readable_output(raw: &str) -> (String, bool) {
    let billing_clean = strip_billing_noise(raw);
    let term_clean = scrub_terminal_control_noise(&billing_clean);
    let changed = term_clean.len() != raw.len() || term_clean.as_ref() != raw;
    (term_clean.into_owned(), changed)
}

/// Compacts a verification error using only the caller's patch and output. Paths in those
/// strings name the caller's workspace and must never be opened on the gateway.
#[must_use]
pub fn diagnose_apply_patch_failure(text: &str, patch_arguments: Option<&str>) -> Option<String> {
    let failure = text
        .trim_start()
        .strip_prefix("apply_patch verification failed:")?
        .trim_start();
    let (header, body) = failure.split_once('\n').unwrap_or((failure, ""));
    let header = header.trim();
    let mut out = if header.starts_with("Failed to find context '") {
        format!(
            "apply_patch verification failed: {} (atomic: no files were modified).\n",
            header.get(..header.floor_char_boundary(400))?
        )
    } else {
        let path = header
            .strip_prefix("Failed to find expected lines in ")?
            .strip_suffix(':')?;
        let expected = body
            .split_once("\n[Hint:")
            .map_or(body, |(expected, _)| expected)
            .trim_end();
        let count = expected.lines().count();
        if count == 0 {
            return None;
        }
        let path = path.get(..path.floor_char_boundary(200))?;
        let mut out = format!(
            "apply_patch verification failed: Failed to find expected lines in {path} (atomic: no files were modified; expected hunk had {count} line(s)).\n"
        );
        let mut append_lines = |lines: &mut dyn Iterator<Item = &str>| {
            for line in lines {
                out.push_str("  ");
                out.push_str(
                    line.get(..line.floor_char_boundary(200))
                        .unwrap_or_default(),
                );
                out.push('\n');
            }
        };
        if count <= 12 {
            append_lines(&mut expected.lines());
        } else {
            append_lines(&mut expected.lines().take(5));
            out.push_str(&format!(
                "  ... ({} expected line(s) omitted) ...\n",
                count - 10
            ));
            for line in expected.lines().skip(count - 5) {
                out.push_str("  ");
                out.push_str(
                    line.get(..line.floor_char_boundary(200))
                        .unwrap_or_default(),
                );
                out.push('\n');
            }
        }
        out
    };

    if let Some(arguments) = patch_arguments {
        let patch = extract_patch_field(arguments);
        let mut targets = Vec::new();
        for path in patch.lines().filter_map(|line| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                .into_iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .map(str::trim)
        }) {
            if !path.is_empty() && !targets.contains(&path) {
                targets.push(path);
                if targets.len() == 6 {
                    break;
                }
            }
        }
        if targets.len() > 1 {
            out.push_str("Atomic multi-file rollback: no patch targets were modified (");
            for (index, path) in targets.iter().take(5).enumerate() {
                if index != 0 {
                    out.push_str(", ");
                }
                out.push_str(
                    path.get(..path.floor_char_boundary(140))
                        .unwrap_or_default(),
                );
            }
            if targets.len() == 6 {
                out.push_str(", …");
            }
            out.push_str(").\n");
        }
    }
    out.push_str("[Hint: Re-read the target in the caller's workspace and use a small V4A hunk with exact unchanged context. V4A searches from the previous hunk's position.]");
    Some(out)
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

/// Patch body of a patch tool call, whether it arrived as raw V4A text or inside a JSON field.
fn extract_patch_field(arguments: &str) -> String {
    let trimmed = arguments.trim();
    if trimmed.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
    {
        for key in ["patch", "patchText", "patch_text", "input"] {
            if let Some(text) = map.get(key).and_then(serde_json::Value::as_str) {
                return text.replace("\r\n", "\n").trim().to_owned();
            }
        }
    }
    trimmed.replace("\r\n", "\n")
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
                CanonicalPart::ImageBase64 { media_type, data } => {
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

/// One selector shared by the count and detail passes. Matching only needs IDs, not
/// result text or image dimensions.
pub(crate) struct TurnCallSelection<'a> {
    task_key: String,
    result_keys: HashSet<&'a str>,
}

impl<'a> TurnCallSelection<'a> {
    pub(crate) fn new(task_id: &str, messages: &'a [CanonicalMessage]) -> Self {
        let result_keys = trailing_messages(messages)
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|part| match part {
                CanonicalPart::ToolResult { call_id, .. } => Some(call_key(call_id)),
                _ => None,
            })
            .collect();
        Self {
            task_key: capped_label(task_id),
            result_keys,
        }
    }

    pub(super) fn matches(&self, entry: &ToolCallEntry) -> bool {
        entry.record.task_id == self.task_key || self.result_keys.contains(entry.key.as_str())
    }
}
