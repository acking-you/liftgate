use std::collections::BTreeMap;

/// Losslessly compacts DeepSeek Harness's generated TypeScript SDK (`ToolArgsMap`, `ToolOutputMap`,
/// `ToolCallError`, `declare const tools`) by stripping verbose field JSDoc (retaining `workflow`'s
/// `Script-body hooks:` summary), removing redundant `& Record<string, JsonValue>` intersections,
/// collapsing each member declaration to one line, and hoisting repeated inline `{ ... }` object
/// literals into local `type _T*` aliases.
#[must_use]
pub fn compact_dsh_ptc_ts_sdk(ts_inner: &str) -> String {
    let collapsed = strip_ts_comments_and_collapse_lines(ts_inner);
    let without_record = strip_ts_outside_strings(&collapsed, " & Record<string, JsonValue>");
    hoist_repeated_ts_object_types(&without_record)
}

fn strip_ts_comments_and_collapse_lines(src: &str) -> String {
    let mut out = String::with_capacity(src.len() / 2);
    let mut pos = 0usize;
    let mut brace_depth = 0usize;
    let mut pending_space = false;
    let mut pending_newline = false;

    let push_space_if_needed = |buf: &mut String, next_ch: char| {
        if buf.is_empty() {
            return;
        }
        let prev = buf.chars().next_back().unwrap_or(' ');
        if matches!(prev, ' ' | '\n' | '(' | '[' | '<')
            || matches!(next_ch, ';' | ',' | ':' | '?' | ')' | ']')
        {
            return;
        }
        buf.push(' ');
    };

    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, '"' | '\'' | '`') {
            if pending_newline && brace_depth <= 1 {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                if brace_depth == 1 {
                    out.push_str("  ");
                }
            } else if pending_space {
                push_space_if_needed(&mut out, ch);
            }
            pending_space = false;
            pending_newline = false;

            let end = skip_ts_string_literal(src, pos, ch);
            if let Some(lit) = src.get(pos..end) {
                out.push_str(lit);
            }
            pos = end;
            continue;
        }
        if tail.starts_with("//") {
            pos = tail
                .find('\n')
                .map_or(src.len(), |nl| pos.saturating_add(nl));
            continue;
        }
        if tail.starts_with("/*")
            && let Some(rel_end) = src.get(pos.saturating_add(2)..).and_then(|r| r.find("*/"))
        {
            let comment = src
                .get(pos..pos.saturating_add(rel_end + 4))
                .unwrap_or_default();
            if comment.contains("Script-body hooks:") {
                if brace_depth == 1 && !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                if brace_depth == 1 {
                    out.push_str("  ");
                }
                let compact_comment = comment.split_whitespace().collect::<Vec<_>>().join(" ");
                out.push_str(&compact_comment);
                pending_newline = brace_depth <= 1;
                pending_space = brace_depth > 1;
            }
            pos = pos.saturating_add(rel_end + 4);
            continue;
        }
        if ch == '\n' || ch == '\r' {
            if brace_depth <= 1 {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            pos = pos.saturating_add(1);
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            pos = pos.saturating_add(ch.len_utf8());
            continue;
        }

        if ch == '{' {
            if pending_newline && brace_depth == 0 && !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            } else if pending_space {
                push_space_if_needed(&mut out, ch);
            }
            pending_space = false;
            pending_newline = false;
            out.push('{');
            brace_depth = brace_depth.saturating_add(1);
            if brace_depth == 1 {
                pending_newline = true;
            } else {
                pending_space = true;
            }
            pos = pos.saturating_add(1);
            continue;
        }
        if ch == '}' {
            let prev_depth = brace_depth;
            brace_depth = brace_depth.saturating_sub(1);
            if prev_depth == 1 {
                while out.ends_with(' ') {
                    let _ = out.pop();
                }
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                out.push('}');
                pending_newline = true;
                pending_space = false;
            } else {
                if out
                    .chars()
                    .next_back()
                    .is_some_and(|p| p != '{' && p != ' ')
                {
                    out.push(' ');
                }
                out.push('}');
                pending_space = false;
                pending_newline = false;
            }
            pos = pos.saturating_add(1);
            continue;
        }

        if pending_newline && brace_depth <= 1 {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            if brace_depth == 1 {
                out.push_str("  ");
            }
        } else if pending_space {
            push_space_if_needed(&mut out, ch);
        }
        pending_space = false;
        pending_newline = false;

        out.push(ch);
        if ch == ';' && brace_depth <= 1 {
            pending_newline = true;
        }
        pos = pos.saturating_add(ch.len_utf8());
    }

    out.trim().to_owned()
}

fn skip_ts_string_literal(src: &str, open_pos: usize, quote: char) -> usize {
    let mut pos = open_pos.saturating_add(quote.len_utf8());
    let mut escaped = false;
    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        pos = pos.saturating_add(ch.len_utf8());
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            break;
        }
    }
    pos
}

fn strip_ts_outside_strings(src: &str, needle: &str) -> String {
    if !src.contains(needle) {
        return src.to_owned();
    }
    let mut out = String::with_capacity(src.len());
    let mut pos = 0usize;
    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, '"' | '\'' | '`') {
            let end = skip_ts_string_literal(src, pos, ch);
            if let Some(lit) = src.get(pos..end) {
                out.push_str(lit);
            }
            pos = end;
            continue;
        }
        if tail.starts_with(needle) {
            pos = pos.saturating_add(needle.len());
            continue;
        }
        out.push(ch);
        pos = pos.saturating_add(ch.len_utf8());
    }
    out
}

fn collect_ts_nested_object_spans(src: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut open_stack: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    let mut brace_depth = 0usize;
    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, '"' | '\'' | '`') {
            pos = skip_ts_string_literal(src, pos, ch);
            continue;
        }
        if tail.starts_with("/*") {
            pos = src
                .get(pos.saturating_add(2)..)
                .and_then(|r| r.find("*/").map(|end| pos.saturating_add(end + 4)))
                .unwrap_or(src.len());
            continue;
        }
        if ch == '{' {
            brace_depth = brace_depth.saturating_add(1);
            if brace_depth >= 2 {
                open_stack.push((brace_depth, pos));
            }
            pos = pos.saturating_add(1);
            continue;
        }
        if ch == '}' {
            if let Some(&(open_depth, start_pos)) = open_stack.last()
                && open_depth == brace_depth
            {
                let _ = open_stack.pop();
                let end_pos = pos.saturating_add(1);
                let len = end_pos.saturating_sub(start_pos);
                if (64..=2_048).contains(&len) {
                    spans.push((start_pos, end_pos));
                }
            }
            brace_depth = brace_depth.saturating_sub(1);
            pos = pos.saturating_add(1);
            continue;
        }
        pos = pos.saturating_add(ch.len_utf8());
    }
    spans
}

fn hoist_repeated_ts_object_types(src: &str) -> String {
    let initial_spans = collect_ts_nested_object_spans(src);
    if initial_spans.is_empty() {
        return src.to_owned();
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for &(start, end) in &initial_spans {
        if let Some(sub) = src.get(start..end) {
            *counts.entry(sub).or_insert(0) += 1;
        }
    }
    let mut candidates: Vec<(usize, String)> = counts
        .into_iter()
        .filter(|&(_, count)| count >= 3)
        .map(|(sub, count)| {
            (
                sub.len().saturating_mul(count.saturating_sub(1)),
                sub.to_owned(),
            )
        })
        .collect();
    if candidates.is_empty() {
        return src.to_owned();
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.len().cmp(&a.1.len()))
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut current = src.to_owned();
    let mut alias_defs: Vec<String> = Vec::new();

    for (_, candidate) in candidates {
        if alias_defs.len() >= 24 {
            break;
        }
        let spans = collect_ts_nested_object_spans(&current);
        let mut non_overlapping: Vec<(usize, usize)> = Vec::new();
        let mut last_end = 0usize;
        for (s, e) in spans {
            if s >= last_end && current.get(s..e) == Some(candidate.as_str()) {
                non_overlapping.push((s, e));
                last_end = e;
            }
        }
        if non_overlapping.len() < 3 {
            continue;
        }
        let alias_name = format!("_T{}", alias_defs.len());
        let mut next_body = String::with_capacity(current.len());
        let mut cursor = 0usize;
        for (s, e) in non_overlapping {
            if let Some(prefix) = current.get(cursor..s) {
                next_body.push_str(prefix);
                next_body.push_str(&alias_name);
                cursor = e;
            }
        }
        if let Some(tail) = current.get(cursor..) {
            next_body.push_str(tail);
        }
        alias_defs.push(format!("type {alias_name} = {candidate};"));
        current = next_body;
    }

    if alias_defs.is_empty() {
        return current;
    }
    let alias_block = alias_defs.join("\n");
    if let Some(idx) = current.find("interface ToolArgsMap")
        && let Some((head, tail)) = current.split_at_checked(idx)
    {
        format!("{head}{alias_block}\n{tail}")
    } else {
        format!("{alias_block}\n{current}")
    }
}
