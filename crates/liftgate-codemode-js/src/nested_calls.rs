use super::*;

pub(super) fn apply_backslash_escapes<'a>(src: &'a str, positions: &[usize]) -> Cow<'a, str> {
    if positions.is_empty() {
        return Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len() + positions.len());
    let mut last = 0_usize;
    for &idx in positions {
        if let Some(chunk) = src.get(last..idx) {
            out.push_str(chunk);
            out.push('\\');
            last = idx;
        }
    }
    if let Some(tail) = src.get(last..) {
        out.push_str(tail);
    }
    Cow::Owned(out)
}

fn is_gateway_virtual_mcp_name(prefixed: &str) -> bool {
    prefixed.starts_with("mcp_lg_ns__")
        || matches!(
            prefixed,
            "mcp_lg_call_client_tool" | "mcp_lg_search_client_tools" | "mcp_lg_read_context_spill"
        )
}

fn is_preceded_by_member_dot_except_globalthis(src: &str, ident_pos: usize) -> bool {
    let Some(before) = src.get(..ident_pos) else {
        return false;
    };
    let trimmed = before.trim_end();
    let Some(before_dot) = trimmed
        .strip_suffix("?.")
        .or_else(|| trimmed.strip_suffix('.'))
    else {
        return false;
    };
    let receiver = before_dot.trim_end();
    if let Some(before_gt) = receiver.strip_suffix("globalThis") {
        return before_gt
            .chars()
            .next_back()
            .is_some_and(is_js_ident_continue);
    }
    true
}

fn collect_prefixed_nested_tool_spans(
    src: &str,
    base_offset: usize,
    depth: usize,
    spans: &mut Vec<(usize, usize)>,
) {
    if depth > MAX_JS_TEMPLATE_NESTING {
        return;
    }
    let mut pos = 0_usize;
    let mut regex_allowed = true;
    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        match ch {
            ' ' | '\t' | '\r' | '\n' | '\u{2028}' | '\u{2029}' => {
                pos = pos.saturating_add(ch.len_utf8());
            }
            '\'' | '"' => {
                let (end, _) = skip_js_quoted_string_checked(src, pos, ch);
                pos = end;
                regex_allowed = false;
            }
            '/' if tail.starts_with("//") => {
                pos = tail
                    .find('\n')
                    .map_or(src.len(), |nl| pos.saturating_add(nl + 1));
            }
            '/' if tail.starts_with("/*") => {
                pos = src
                    .get(pos.saturating_add(2)..)
                    .and_then(|r| r.find("*/").map(|end| pos.saturating_add(end + 4)))
                    .unwrap_or(src.len());
            }
            '/' if regex_allowed => {
                if let Some(end) = try_skip_js_regex_literal(src, pos) {
                    pos = end;
                    regex_allowed = false;
                } else {
                    pos = pos.saturating_add(1);
                    regex_allowed = true;
                }
            }
            '`' => {
                collect_prefixed_nested_tool_spans_in_template(
                    src,
                    pos,
                    base_offset,
                    depth.saturating_add(1),
                    spans,
                );
                match skip_js_template_literal_checked(src, pos) {
                    JsScanOutcome::Closed(end) | JsScanOutcome::Unclosed(end) => pos = end,
                    JsScanOutcome::DepthExceeded => return,
                }
                regex_allowed = false;
            }
            ')' | ']' => {
                pos = pos.saturating_add(1);
                regex_allowed = false;
            }
            _ if is_js_ident_start(ch) => {
                let (word, end) = scan_js_ident(src, pos);
                if word == "tools" && !is_preceded_by_member_dot_except_globalthis(src, pos) {
                    let after = src.get(end..).unwrap_or_default();
                    let ws1 = after.len().saturating_sub(after.trim_start().len());
                    let after_ws1 = after.get(ws1..).unwrap_or_default();
                    if let Some((op_len, is_bracket)) = after_ws1
                        .strip_prefix("?.[")
                        .map(|_| (3_usize, true))
                        .or_else(|| after_ws1.strip_prefix("?.").map(|_| (2_usize, false)))
                        .or_else(|| after_ws1.strip_prefix('[').map(|_| (1_usize, true)))
                        .or_else(|| after_ws1.strip_prefix('.').map(|_| (1_usize, false)))
                    {
                        let member_tail = after_ws1.get(op_len..).unwrap_or_default();
                        let ws2 = member_tail
                            .len()
                            .saturating_sub(member_tail.trim_start().len());
                        let target_pos = end
                            .saturating_add(ws1)
                            .saturating_add(op_len)
                            .saturating_add(ws2);
                        if is_bracket {
                            if let Some(qtail) = src.get(target_pos..)
                                && let Some(qch) = qtail.chars().next()
                                && matches!(qch, '\'' | '"')
                            {
                                let (qend, closed) =
                                    skip_js_quoted_string_checked(src, target_pos, qch);
                                if closed
                                    && let Some(inner) = src
                                        .get(target_pos.saturating_add(1)..qend.saturating_sub(1))
                                    && inner.starts_with("mcp_lg_")
                                    && inner.len() > 7
                                    && !is_gateway_virtual_mcp_name(inner)
                                {
                                    let abs_start = base_offset.saturating_add(target_pos + 1);
                                    spans.push((abs_start, abs_start + 7));
                                    pos = qend;
                                    regex_allowed = false;
                                    continue;
                                }
                            }
                        } else if let Some(mtail) = src.get(target_pos..)
                            && let Some(mch) = mtail.chars().next()
                            && is_js_ident_start(mch)
                        {
                            let (member_word, mend) = scan_js_ident(src, target_pos);
                            if member_word.starts_with("mcp_lg_")
                                && member_word.len() > 7
                                && !is_gateway_virtual_mcp_name(member_word)
                            {
                                let abs_start = base_offset.saturating_add(target_pos);
                                spans.push((abs_start, abs_start + 7));
                                pos = mend;
                                regex_allowed = false;
                                continue;
                            }
                        }
                    }
                }
                pos = end;
                regex_allowed = js_keyword_allows_regex(word);
            }
            _ if ch.is_ascii_digit() => {
                pos = skip_js_number_literal(src, pos);
                regex_allowed = false;
            }
            _ => {
                pos = pos.saturating_add(ch.len_utf8());
                regex_allowed = true;
            }
        }
    }
}

fn collect_prefixed_nested_tool_spans_in_template(
    src: &str,
    open_tick_pos: usize,
    base_offset: usize,
    depth: usize,
    spans: &mut Vec<(usize, usize)>,
) {
    if depth > MAX_JS_TEMPLATE_NESTING {
        return;
    }
    let mut pos = open_tick_pos.saturating_add(1);
    let mut escaped = false;
    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        if escaped {
            escaped = false;
            pos = pos.saturating_add(ch.len_utf8());
            continue;
        }
        if ch == '\\' {
            escaped = true;
            pos = pos.saturating_add(1);
            continue;
        }
        if ch == '`' {
            return;
        }
        if ch == '$'
            && src
                .get(pos.saturating_add(1)..)
                .is_some_and(|r| r.starts_with('{'))
        {
            let expr_start = pos.saturating_add(2);
            match skip_js_brace_expr_checked(src, expr_start) {
                JsScanOutcome::Closed(after_brace) => {
                    let expr_end = after_brace.saturating_sub(1);
                    if let Some(expr_slice) = src.get(expr_start..expr_end)
                        && expr_slice.contains("mcp_lg_")
                    {
                        collect_prefixed_nested_tool_spans(
                            expr_slice,
                            base_offset.saturating_add(expr_start),
                            depth,
                            spans,
                        );
                    }
                    pos = after_brace;
                    continue;
                }
                JsScanOutcome::Unclosed(_) | JsScanOutcome::DepthExceeded => return,
            }
        }
        pos = pos.saturating_add(ch.len_utf8());
    }
}

pub(super) fn rewrite_prefixed_nested_tool_calls(src: &str) -> Cow<'_, str> {
    if !src.contains("mcp_lg_") {
        return Cow::Borrowed(src);
    }
    let mut spans = Vec::new();
    collect_prefixed_nested_tool_spans(src, 0, 0, &mut spans);
    if spans.is_empty() {
        return Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    let mut last = 0_usize;
    for (start, end) in spans {
        if let Some(chunk) = src.get(last..start) {
            out.push_str(chunk);
            last = end;
        }
    }
    if let Some(tail) = src.get(last..) {
        out.push_str(tail);
    }
    Cow::Owned(out)
}
