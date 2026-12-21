//! V4A patch normalization, repair and preflight.
mod diagnostics;
pub use diagnostics::{diagnose_after_edit, diagnose_apply_patch_failure, extract_patch_field};

use std::mem;
use thiserror::Error;
/// Normalizes an `apply_patch` payload across XML and native MCP channels:
/// 1. Strips accidental markdown code fences, JSON object/string wrappers, and CRLF line endings.
/// 2. Unescapes single-line double-escaped `\n` patches (`"*** Begin Patch\\n..."`).
/// 3. Translates standard unified git diffs (`--- a/p` + `+++ b/p`) into V4A patches when V4A
///    headers are absent, and restores omitted outer `*** Begin Patch` / `*** End Patch` markers.
/// 4. Repairs stripped blank context/add lines (`""` -> `" "` in `Update File`, `"+"` in `Add File`)
///    that would otherwise fail Codex's Lark grammar.
/// 5. Coalesces duplicate `*** Update File: <same_path>` blocks into a single file operation so
///    Codex never aborts with `invalid patch: multiple operations target <path>`.
#[must_use]
pub fn normalize_apply_patch_text(raw: &str) -> String {
    let mut text = strip_optional_code_fence(raw).trim().to_owned();
    if text.starts_with('{')
        && text.ends_with('}')
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text)
    {
        for key in ["patch", "input", "diff", "content"] {
            if let Some(s) = map.get(key).and_then(serde_json::Value::as_str) {
                text = strip_optional_code_fence(s).trim().to_owned();
                break;
            }
        }
    } else if text.starts_with('"')
        && text.ends_with('"')
        && let Ok(unquoted) = serde_json::from_str::<String>(&text)
    {
        text = strip_optional_code_fence(&unquoted).trim().to_owned();
    }

    if text.contains('\r') {
        text = text.replace("\r\n", "\n").replace('\r', "\n");
    }

    if !text.contains("*** Begin Patch\n") && text.contains("*** Begin Patch\\n") {
        text = unescape_lenient_json_string(&text);
        if text.contains('\r') {
            text = text.replace("\r\n", "\n").replace('\r', "\n");
        }
    }
    if !text.contains("\n*** End Patch")
        && let Some(stem) = text.strip_suffix("\\n*** End Patch")
    {
        text = format!("{stem}\n*** End Patch");
    }

    // Some clients mirror the leading stars on both outer markers. Match
    // the pair exactly, leaving file headers and hunk content untouched.
    if let Some(body) = text
        .strip_prefix("*** Begin Patch ***\n")
        .and_then(|s| s.strip_suffix("\n*** End Patch ***"))
        && starts_with_v4a_file_header(body)
    {
        text = format!("*** Begin Patch\n{body}\n*** End Patch");
    }

    if !text.contains("*** Begin Patch")
        && !starts_with_v4a_file_header(&text)
        && let Some(converted) = try_convert_unified_diff_to_v4a(&text)
    {
        return coalesce_and_repair_v4a_patch(&converted);
    }

    if !text.contains("*** Begin Patch") && starts_with_v4a_file_header(&text) {
        text = format!("*** Begin Patch\n{text}");
    }

    let framed = if let Some(begin_idx) = text.find("*** Begin Patch")
        && let Some(from_begin) = text.get(begin_idx..)
    {
        if let Some(end_rel) = from_begin.rfind("*** End Patch") {
            let end_marker_end = end_rel + "*** End Patch".len();
            if let Some(after_end) = from_begin.get(end_marker_end..)
                && after_end.chars().all(|c| c.is_whitespace() || c == '`')
                && let Some(clean_patch) = from_begin.get(..end_marker_end)
            {
                clean_patch.to_owned()
            } else {
                from_begin.trim_end().to_owned()
            }
        } else if contains_v4a_file_header(from_begin) {
            format!("{}\n*** End Patch", from_begin.trim_end())
        } else {
            from_begin.trim_end().to_owned()
        }
    } else {
        return text.trim().to_owned();
    };

    coalesce_and_repair_v4a_patch(&framed)
}

/// Structured 0-RTT structural preflight failure for V4A `apply_patch` payloads.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ApplyPatchPreflightError {
    #[error(
        "Empty `patch`: provide a non-empty V4A patch starting with '*** Begin Patch' and ending with '*** End Patch'."
    )]
    EmptyPatch,
    #[error(
        "Invalid `apply_patch` header: patch must start with '*** Begin Patch' followed by '*** Update File: <path>', '*** Add File: <path>', or '*** Delete File: <path>'."
    )]
    MissingBeginHeader,
    #[error(
        "Invalid `apply_patch` framing: patch must start with '*** Begin Patch\\n' and end with '*** End Patch'."
    )]
    InvalidFraming,
    #[error(
        "Invalid `apply_patch`: patch contains zero file operations; include at least one '*** Update File: <path>', '*** Add File: <path>', or '*** Delete File: <path>'."
    )]
    ZeroFileOperations,
    #[error("Invalid `apply_patch`: '*** Add File: {path}' has no '+<line>' content lines.")]
    EmptyAddFile { path: String },
    #[error("Invalid `apply_patch`: '*** Update File: {path}' contains no '+/-' change lines.")]
    EmptyUpdateFile { path: String },
    #[error("Invalid `apply_patch` at line {line_no}: empty path in '{header}'.")]
    EmptyFilePath {
        line_no: usize,
        header: &'static str,
    },
    #[error("Invalid `apply_patch` at line {line_no}: empty destination path in '*** Move to: '.")]
    EmptyMoveDestination { line_no: usize },
    #[error(
        "Invalid `apply_patch` syntax at line {line_no} ({preview}): expected '*** Update File: <path>', '*** Add File: <path>', '*** Delete File: <path>', or '*** End Patch'."
    )]
    UnexpectedRootLine { line_no: usize, preview: String },
    #[error(
        "Invalid `apply_patch` syntax at line {line_no} in '*** Add File: {path}' ({preview}): every added file line must start with '+'."
    )]
    InvalidAddLine {
        line_no: usize,
        path: String,
        preview: String,
    },
    #[error(
        "Invalid `apply_patch` syntax at line {line_no} in '*** Update File: {path}' ({preview}): every hunk line must start with ' ' (context), '-' (remove), '+' (add), or '@@'."
    )]
    InvalidUpdateHunkLine {
        line_no: usize,
        path: String,
        preview: String,
    },
    #[error(
        "Invalid `apply_patch` syntax at line {line_no} in '*** Update File: {path}' ({preview}): '*** End of File' may only appear at the end of the file's hunks."
    )]
    TrailingLinesAfterEof {
        line_no: usize,
        path: String,
        preview: String,
    },
}

/// Validates a normalized V4A `apply_patch` payload before forwarding an MCP call to the client,
/// returning a typed [`ApplyPatchPreflightError`] with 1-based line diagnostics so models self-heal in 0-RTT.
pub fn validate_apply_patch_preflight(patch: &str) -> Result<(), ApplyPatchPreflightError> {
    let trimmed = patch.trim();
    if trimmed.is_empty() {
        return Err(ApplyPatchPreflightError::EmptyPatch);
    }
    let Some(after_begin) = trimmed.strip_prefix("*** Begin Patch") else {
        return Err(ApplyPatchPreflightError::MissingBeginHeader);
    };
    if !after_begin.starts_with('\n') || !trimmed.ends_with("*** End Patch") {
        return Err(ApplyPatchPreflightError::InvalidFraming);
    }

    enum Section<'a> {
        Root,
        Add {
            path: &'a str,
            count: usize,
        },
        Delete,
        Update {
            path: &'a str,
            has_move: bool,
            hunk_lines: usize,
            change_lines: usize,
            saw_eof: bool,
        },
    }

    let finalize_section = |sec: &Section<'_>| -> Result<(), ApplyPatchPreflightError> {
        match *sec {
            Section::Root | Section::Delete => Ok(()),
            Section::Add { path, count } => {
                if count == 0 {
                    Err(ApplyPatchPreflightError::EmptyAddFile {
                        path: path.to_owned(),
                    })
                } else {
                    Ok(())
                }
            }
            Section::Update {
                path,
                has_move,
                change_lines,
                ..
            } => {
                if !has_move && change_lines == 0 {
                    Err(ApplyPatchPreflightError::EmptyUpdateFile {
                        path: path.to_owned(),
                    })
                } else {
                    Ok(())
                }
            }
        }
    };

    let lines: Vec<&str> = trimmed.split('\n').collect();
    let last_idx = lines.len().saturating_sub(1);
    let mut section = Section::Root;
    let mut op_count = 0usize;

    for (idx, &line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if idx == 0 {
            continue;
        }
        let right_trimmed = line.trim_end();
        if idx == last_idx && right_trimmed == "*** End Patch" {
            finalize_section(&section)?;
            break;
        }
        if let Some(p) = line.strip_prefix("*** Add File: ") {
            finalize_section(&section)?;
            let path = p.trim();
            if path.is_empty() {
                return Err(ApplyPatchPreflightError::EmptyFilePath {
                    line_no,
                    header: "*** Add File: ",
                });
            }
            op_count += 1;
            section = Section::Add { path, count: 0 };
            continue;
        }
        if let Some(p) = line.strip_prefix("*** Delete File: ") {
            finalize_section(&section)?;
            let path = p.trim();
            if path.is_empty() {
                return Err(ApplyPatchPreflightError::EmptyFilePath {
                    line_no,
                    header: "*** Delete File: ",
                });
            }
            op_count += 1;
            section = Section::Delete;
            continue;
        }
        if let Some(p) = line.strip_prefix("*** Update File: ") {
            finalize_section(&section)?;
            let path = p.trim();
            if path.is_empty() {
                return Err(ApplyPatchPreflightError::EmptyFilePath {
                    line_no,
                    header: "*** Update File: ",
                });
            }
            op_count += 1;
            section = Section::Update {
                path,
                has_move: false,
                hunk_lines: 0,
                change_lines: 0,
                saw_eof: false,
            };
            continue;
        }

        match &mut section {
            Section::Root | Section::Delete => {
                return Err(ApplyPatchPreflightError::UnexpectedRootLine {
                    line_no,
                    preview: preview_patch_line(line),
                });
            }
            Section::Add { path, count } => {
                if !line.starts_with('+') {
                    return Err(ApplyPatchPreflightError::InvalidAddLine {
                        line_no,
                        path: (*path).to_owned(),
                        preview: preview_patch_line(line),
                    });
                }
                *count += 1;
            }
            Section::Update {
                path,
                has_move,
                hunk_lines,
                change_lines,
                saw_eof,
            } => {
                if *saw_eof {
                    return Err(ApplyPatchPreflightError::TrailingLinesAfterEof {
                        line_no,
                        path: (*path).to_owned(),
                        preview: preview_patch_line(line),
                    });
                }
                if *hunk_lines == 0
                    && !*has_move
                    && let Some(dst) = line.strip_prefix("*** Move to: ")
                {
                    if dst.trim().is_empty() {
                        return Err(ApplyPatchPreflightError::EmptyMoveDestination { line_no });
                    }
                    *has_move = true;
                    continue;
                }
                if right_trimmed == "*** End of File" {
                    if *hunk_lines == 0 {
                        return Err(ApplyPatchPreflightError::EmptyUpdateFile {
                            path: (*path).to_owned(),
                        });
                    }
                    *saw_eof = true;
                    continue;
                }
                let valid_hunk_line = right_trimmed == "@@"
                    || line.starts_with("@@ ")
                    || line.starts_with('+')
                    || line.starts_with('-')
                    || line.starts_with(' ')
                    || line.is_empty();
                if !valid_hunk_line {
                    return Err(ApplyPatchPreflightError::InvalidUpdateHunkLine {
                        line_no,
                        path: (*path).to_owned(),
                        preview: preview_patch_line(line),
                    });
                }
                *hunk_lines += 1;
                if line.starts_with('+') || line.starts_with('-') {
                    *change_lines += 1;
                }
            }
        }
    }

    if op_count == 0 {
        return Err(ApplyPatchPreflightError::ZeroFileOperations);
    }
    Ok(())
}

fn starts_with_v4a_file_header(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with("*** Update File: ")
        || t.starts_with("*** Add File: ")
        || t.starts_with("*** Delete File: ")
}

fn contains_v4a_file_header(s: &str) -> bool {
    s.contains("\n*** Update File: ")
        || s.contains("\n*** Add File: ")
        || s.contains("\n*** Delete File: ")
}

fn preview_patch_line(line: &str) -> String {
    let mut end = line.len().min(64);
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{:?}", line.get(..end).unwrap_or_default())
}

fn coalesce_and_repair_v4a_patch(framed: &str) -> String {
    if framed == "*** Begin Patch\n*** End Patch" {
        return framed.to_owned();
    }
    let Some(after_begin) = framed.strip_prefix("*** Begin Patch\n") else {
        return framed.to_owned();
    };
    let Some(inner) = after_begin.strip_suffix("\n*** End Patch") else {
        return framed.to_owned();
    };

    enum V4aOp {
        Add {
            path: String,
            lines: Vec<String>,
        },
        Delete {
            path: String,
        },
        Update {
            path: String,
            move_to: Option<String>,
            lines: Vec<String>,
        },
    }

    let mut ops: Vec<V4aOp> = Vec::new();
    let mut in_root_gap = false;
    for line in inner.split('\n') {
        let right_trimmed = line.trim_end();
        if right_trimmed == "*** End Patch" || right_trimmed == "*** Begin Patch" {
            in_root_gap = true;
            continue;
        }
        if let Some(p) = line.strip_prefix("*** Add File: ") {
            in_root_gap = false;
            ops.push(V4aOp::Add {
                path: p.trim().to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        if let Some(p) = line.strip_prefix("*** Delete File: ") {
            in_root_gap = false;
            ops.push(V4aOp::Delete {
                path: p.trim().to_owned(),
            });
            continue;
        }
        if let Some(p) = line.strip_prefix("*** Update File: ") {
            in_root_gap = false;
            ops.push(V4aOp::Update {
                path: p.trim().to_owned(),
                move_to: None,
                lines: Vec::new(),
            });
            continue;
        }
        if in_root_gap {
            if right_trimmed.trim().is_empty() || right_trimmed.starts_with("```") {
                continue;
            }
            return framed.to_owned();
        }

        match ops.last_mut() {
            None | Some(V4aOp::Delete { .. }) => {
                if line.trim().is_empty() {
                    continue;
                }
                return framed.to_owned();
            }
            Some(V4aOp::Add { lines, .. }) => {
                lines.push(line.to_owned());
            }
            Some(V4aOp::Update { move_to, lines, .. }) => {
                if lines.is_empty()
                    && move_to.is_none()
                    && let Some(dst) = line.strip_prefix("*** Move to: ")
                {
                    *move_to = Some(dst.trim().to_owned());
                } else {
                    lines.push(line.to_owned());
                }
            }
        }
    }

    for op in &mut ops {
        match op {
            V4aOp::Delete { .. } => {}
            V4aOp::Add { lines, .. } => {
                while lines.last().is_some_and(String::is_empty) {
                    let _ = lines.pop();
                }
                for ln in lines {
                    if ln.is_empty() {
                        ln.push('+');
                    }
                }
            }
            V4aOp::Update { lines, .. } => {
                while lines.last().is_some_and(String::is_empty) {
                    let _ = lines.pop();
                }
                for ln in lines {
                    if ln.is_empty() {
                        ln.push(' ');
                    }
                }
            }
        }
    }

    let mut coalesced: Vec<V4aOp> = Vec::with_capacity(ops.len());
    for op in ops {
        match op {
            V4aOp::Update {
                path,
                move_to: None,
                lines: mut extra,
            } => {
                let mut merged = false;
                for prev in coalesced.iter_mut().rev() {
                    match prev {
                        V4aOp::Delete { path: p } | V4aOp::Add { path: p, .. } if *p == path => {
                            break;
                        }
                        V4aOp::Update {
                            path: p,
                            move_to: Some(dst),
                            ..
                        } if *p == path || *dst == path => {
                            break;
                        }
                        V4aOp::Update {
                            path: p,
                            move_to: None,
                            lines: existing,
                        } if *p == path => {
                            if !extra.is_empty() {
                                merge_v4a_update_lines(existing, &mut extra);
                            }
                            merged = true;
                            break;
                        }
                        V4aOp::Delete { .. } | V4aOp::Add { .. } | V4aOp::Update { .. } => {}
                    }
                }
                if !merged {
                    coalesced.push(V4aOp::Update {
                        path,
                        move_to: None,
                        lines: extra,
                    });
                }
            }
            other => coalesced.push(other),
        }
    }

    for op in &mut coalesced {
        if let V4aOp::Update { lines, .. } = op {
            normalize_update_hunk_headers(lines);
        }
    }

    let mut out = String::with_capacity(framed.len() + 16);
    out.push_str("*** Begin Patch\n");
    for op in coalesced {
        match op {
            V4aOp::Add { path, lines } => {
                out.push_str("*** Add File: ");
                out.push_str(&path);
                out.push('\n');
                for ln in lines {
                    out.push_str(&ln);
                    out.push('\n');
                }
            }
            V4aOp::Delete { path } => {
                out.push_str("*** Delete File: ");
                out.push_str(&path);
                out.push('\n');
            }
            V4aOp::Update {
                path,
                move_to,
                lines,
            } => {
                out.push_str("*** Update File: ");
                out.push_str(&path);
                out.push('\n');
                if let Some(dst) = move_to {
                    out.push_str("*** Move to: ");
                    out.push_str(&dst);
                    out.push('\n');
                }
                for ln in lines {
                    out.push_str(&ln);
                    out.push('\n');
                }
            }
        }
    }
    out.push_str("*** End Patch");
    out
}

/// Parses a unified-diff hunk header (`@@ -old +new @@ <trailing>`) or whitespace-padded `@@ `,
/// returning `Some(trailing_trimmed)`. Returns `None` on native V4A `@@ <context>` headers.
fn parse_unified_hunk_header_trailing(line: &str) -> Option<&str> {
    let after_at = line.strip_prefix("@@ ")?;
    if after_at.trim().is_empty() {
        return Some("");
    }
    let after_minus = after_at.strip_prefix('-')?;
    let (old_range, rest) = after_minus.split_once(' ')?;
    if old_range.is_empty() || !old_range.bytes().all(|b| b.is_ascii_digit() || b == b',') {
        return None;
    }
    let after_plus = rest.strip_prefix('+')?;
    let (new_range, after_ranges) = after_plus.split_once(' ')?;
    if new_range.is_empty() || !new_range.bytes().all(|b| b.is_ascii_digit() || b == b',') {
        return None;
    }
    Some(after_ranges.strip_prefix("@@")?.trim())
}

/// Normalizes unified-diff `@@ -L,C +L,C @@ <xfuncname>` headers across an `Update` file's hunks
/// after coalescing and EOF reordering.
///
/// `git diff` computes `<xfuncname>` by scanning backwards *before* the hunk start line, so a
/// subsequent hunk often carries an enclosing or previous function header that an earlier hunk
/// (or its trailing context) already consumed, or repeats the hunk's own first context line.
/// Because V4A's file cursor advances monotonically, emitting `@@ <xfuncname>` again would fail
/// with `Failed to find context '<xfuncname>'`. Whenever `<xfuncname>` was already seen in this
/// file's earlier anchors/old-lines or matches the hunk's own first old-line, we collapse the
/// unified header to bare `@@` and rely on the hunk's explicit context lines.
fn normalize_update_hunk_headers(lines: &mut [String]) {
    if !lines
        .iter()
        .any(|line| parse_unified_hunk_header_trailing(line).is_some())
    {
        return;
    }
    let mut seen_old_or_anchors = std::collections::HashSet::new();
    for idx in 0..lines.len() {
        let Some((line, following)) = lines.get_mut(idx..).and_then(<[String]>::split_first_mut)
        else {
            break;
        };
        if let Some(trailing) = parse_unified_hunk_header_trailing(line) {
            let drop_anchor = trailing.is_empty()
                || seen_old_or_anchors.contains(trailing)
                || following
                    .iter()
                    .take_while(|line| {
                        *line != "@@" && !line.starts_with("@@ ") && !line.starts_with("*** ")
                    })
                    .find_map(|line| line.strip_prefix([' ', '-']))
                    .is_some_and(|old| old.trim() == trailing);
            if drop_anchor {
                *line = "@@".to_owned();
            } else {
                seen_old_or_anchors.insert(trailing.to_owned());
                *line = format!("@@ {trailing}");
            }
        } else if let Some(anchor) = line
            .strip_prefix("@@ ")
            .or_else(|| line.strip_prefix([' ', '-']))
        {
            let anchor = anchor.trim();
            if !anchor.is_empty() {
                seen_old_or_anchors.insert(anchor.to_owned());
            }
        }
    }
}

fn merge_v4a_update_lines(existing: &mut Vec<String>, extra: &mut Vec<String>) {
    let existing_ends_eof = existing.last().is_some_and(|l| l == "*** End of File");
    let extra_ends_eof = extra.last().is_some_and(|l| l == "*** End of File");
    if existing_ends_eof && !extra_ends_eof {
        let existing_starts_hunk = existing
            .first()
            .is_some_and(|l| l == "@@" || l.starts_with("@@ "));
        if !existing_starts_hunk {
            extra.push("@@".to_owned());
        }
        extra.append(existing);
        *existing = mem::take(extra);
        return;
    }
    if existing_ends_eof && extra_ends_eof {
        let _ = existing.pop();
    }
    let starts_with_hunk = extra
        .first()
        .is_some_and(|l| l == "@@" || l.starts_with("@@ "));
    if !existing.is_empty() && !starts_with_hunk {
        existing.push("@@".to_owned());
    }
    existing.append(extra);
}

fn try_convert_unified_diff_to_v4a(text: &str) -> Option<String> {
    if !(text.starts_with("diff --git ") || text.starts_with("--- ") || text.contains("\n--- "))
        || !text.contains("\n+++ ")
    {
        return None;
    }

    let strip_diff_path = |raw: &str, prefix: &str| -> Option<String> {
        let token = raw.split('\t').next().unwrap_or(raw).trim();
        if token == "/dev/null" {
            return None;
        }
        Some(token.strip_prefix(prefix).unwrap_or(token).to_owned())
    };

    let mut out = String::from("*** Begin Patch\n");
    let mut pending_old: Option<Option<String>> = None;
    let mut current_mode: Option<&'static str> = None;
    let mut emitted_ops = 0usize;

    let mut iter = text.split('\n').peekable();
    while let Some(line) = iter.next() {
        if line.starts_with("diff --git ") {
            current_mode = None;
            pending_old = None;
            continue;
        }
        if line.starts_with("index ")
            || line.starts_with("new file mode ")
            || line.starts_with("deleted file mode ")
            || line.starts_with("similarity index ")
            || line.starts_with("rename from ")
            || line.starts_with("rename to ")
            || line.starts_with("\\ No newline at end of file")
        {
            continue;
        }
        if let Some(old_raw) = line.strip_prefix("--- ")
            && iter.peek().is_some_and(|next| next.starts_with("+++ "))
        {
            pending_old = Some(strip_diff_path(old_raw, "a/"));
            current_mode = None;
            continue;
        }
        if let Some(old_opt) = pending_old.take()
            && let Some(new_raw) = line.strip_prefix("+++ ")
        {
            let new_opt = strip_diff_path(new_raw, "b/");
            match (old_opt, new_opt) {
                (None, Some(new_p)) => {
                    out.push_str("*** Add File: ");
                    out.push_str(&new_p);
                    out.push('\n');
                    current_mode = Some("add");
                    emitted_ops += 1;
                }
                (Some(old_p), None) => {
                    out.push_str("*** Delete File: ");
                    out.push_str(&old_p);
                    out.push('\n');
                    current_mode = Some("delete");
                    emitted_ops += 1;
                }
                (Some(old_p), Some(new_p)) => {
                    out.push_str("*** Update File: ");
                    out.push_str(&old_p);
                    out.push('\n');
                    if old_p != new_p {
                        out.push_str("*** Move to: ");
                        out.push_str(&new_p);
                        out.push('\n');
                    }
                    current_mode = Some("update");
                    emitted_ops += 1;
                }
                (None, None) => return None,
            }
            continue;
        }
        if let Some(after_at) = line.strip_prefix("@@ ") {
            if current_mode == Some("update") {
                if parse_unified_hunk_header_trailing(line).is_some() {
                    // Preserve unified range header so `coalesce_and_repair_v4a_patch` can
                    // deduplicate stale or repeated `xfuncname` anchors across hunks.
                    out.push_str(line);
                    out.push('\n');
                } else if let Some((_, ctx)) = after_at.split_once("@@") {
                    let ctx_trimmed = ctx.trim();
                    if ctx_trimmed.is_empty() {
                        out.push_str("@@\n");
                    } else {
                        out.push_str("@@ ");
                        out.push_str(ctx_trimmed);
                        out.push('\n');
                    }
                } else {
                    out.push_str("@@\n");
                }
            }
            continue;
        }
        match current_mode {
            Some("add") => {
                if line.starts_with('+') {
                    out.push_str(line);
                    out.push('\n');
                }
            }
            Some("update") => {
                if line.starts_with('+')
                    || line.starts_with('-')
                    || line.starts_with(' ')
                    || line.is_empty()
                {
                    if line.is_empty() {
                        out.push_str(" \n");
                    } else {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
            }
            Some("delete" | _) | None => {}
        }
    }

    if emitted_ops == 0 {
        return None;
    }
    out.push_str("*** End Patch");
    Some(out)
}

pub fn strip_optional_code_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let body = if let Some((_, after_lang_line)) = after_open.split_once('\n') {
            after_lang_line
        } else {
            after_open
        };
        if let Some(stripped) = body.trim_end().strip_suffix("```") {
            return stripped.trim();
        }
    }
    trimmed
}

pub fn unescape_lenient_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some((_, '"')) => out.push('"'),
            Some((_, '\\')) => out.push('\\'),
            Some((_, '/')) => out.push('/'),
            Some((_, 'b')) => out.push('\u{0008}'),
            Some((_, 'f')) => out.push('\u{000C}'),
            Some((_, 'n')) => out.push('\n'),
            Some((_, 'r')) => out.push('\r'),
            Some((_, 't')) => out.push('\t'),
            Some((u_idx, 'u')) => {
                if let Some(hex4) = raw.get(u_idx + 1..u_idx + 5)
                    && let Ok(code) = u16::from_str_radix(hex4, 16)
                {
                    if let Some(decoded) = char::from_u32(u32::from(code)) {
                        for _ in 0..4 {
                            let _ = chars.next();
                        }
                        out.push(decoded);
                    } else if (0xD800..=0xDBFF).contains(&code)
                        && raw.get(u_idx + 5..u_idx + 7) == Some("\\u")
                        && let Some(lo_hex) = raw.get(u_idx + 7..u_idx + 11)
                        && let Ok(lo) = u16::from_str_radix(lo_hex, 16)
                        && (0xDC00..=0xDFFF).contains(&lo)
                        && let Some(pair_ch) = char::from_u32(
                            0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(lo) - 0xDC00)),
                        )
                    {
                        for _ in 0..10 {
                            let _ = chars.next();
                        }
                        out.push(pair_ch);
                    } else {
                        out.push_str("\\u");
                    }
                } else {
                    out.push_str("\\u");
                }
            }
            Some((_, other)) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
