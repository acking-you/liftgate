use super::*;

// ============================================================================
// Stage 4: Bare-V8 `btoa` / `atob` Identifier Detection & Shim Injection
// ============================================================================

pub(super) fn script_references_btoa_or_atob(src: &str) -> bool {
    if (!src.contains("btoa") && !src.contains("atob")) || src.contains("globalThis.btoa ??=") {
        return false;
    }
    code_slice_mentions_btoa_or_atob(src)
}

fn code_slice_mentions_btoa_or_atob(src: &str) -> bool {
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
                pos = skip_js_quoted_string_checked(src, pos, ch).0;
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
                if template_interpolations_mention_btoa_or_atob(src, pos) {
                    return true;
                }
                match skip_js_template_literal_checked(src, pos) {
                    JsScanOutcome::Closed(end) | JsScanOutcome::Unclosed(end) => pos = end,
                    JsScanOutcome::DepthExceeded => return false,
                }
                regex_allowed = false;
            }
            ')' | ']' => {
                pos = pos.saturating_add(1);
                regex_allowed = false;
            }
            _ if is_js_ident_start(ch) => {
                let (word, end) = scan_js_ident(src, pos);
                if matches!(word, "btoa" | "atob") {
                    return true;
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
    false
}

fn template_interpolations_mention_btoa_or_atob(src: &str, open_tick_pos: usize) -> bool {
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
            return false;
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
                        && code_slice_mentions_btoa_or_atob(expr_slice)
                    {
                        return true;
                    }
                    pos = after_brace;
                    continue;
                }
                JsScanOutcome::Unclosed(_) | JsScanOutcome::DepthExceeded => return false,
            }
        }
        pos = pos.saturating_add(ch.len_utf8());
    }
    false
}

/// Prepends `shim` while keeping any first-line `// @exec:` or `// @options:` pragma on line 1.
pub(super) fn prepend_shim_preserving_pragma(src: &str, shim: &str) -> String {
    let leading_trimmed = src.trim_start_matches([' ', '\t']);
    if leading_trimmed.starts_with("// @exec:") || leading_trimmed.starts_with("// @options:") {
        if let Some(nl_idx) = src.find('\n') {
            let first_line = src.get(..=nl_idx).unwrap_or_default();
            let rest = src.get(nl_idx.saturating_add(1)..).unwrap_or_default();
            let mut out = String::with_capacity(src.len() + shim.len() + 2);
            out.push_str(first_line);
            out.push_str(shim);
            out.push('\n');
            out.push_str(rest);
            return out;
        }
        let mut out = String::with_capacity(src.len() + shim.len() + 2);
        out.push_str(src);
        out.push('\n');
        out.push_str(shim);
        return out;
    }

    let mut out = String::with_capacity(src.len() + shim.len() + 1);
    out.push_str(shim);
    out.push('\n');
    out.push_str(src);
    out
}

// ============================================================================
// Stage 5: `toolSummary` Detection & Shell `${...}` Template Interpolation Healer
// ============================================================================

pub(super) fn script_mentions_tool_summary(src: &str) -> bool {
    if !src.contains("toolSummary") || src.contains("__lgToolSummaryProxy") {
        return false;
    }
    slice_mentions_tool_summary(src)
}

fn slice_mentions_tool_summary(src: &str) -> bool {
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
                let (end, closed) = skip_js_quoted_string_checked(src, pos, ch);
                if closed
                    && let Some(inner) = src.get(pos.saturating_add(1)..end.saturating_sub(1))
                    && inner == "toolSummary"
                    && src
                        .get(end..)
                        .is_some_and(|after| after.trim_start().starts_with(':'))
                {
                    return true;
                }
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
                if template_interpolations_mention_tool_summary(src, pos) {
                    return true;
                }
                match skip_js_template_literal_checked(src, pos) {
                    JsScanOutcome::Closed(end) | JsScanOutcome::Unclosed(end) => pos = end,
                    JsScanOutcome::DepthExceeded => return false,
                }
                regex_allowed = false;
            }
            ')' | ']' => {
                pos = pos.saturating_add(1);
                regex_allowed = false;
            }
            _ if is_js_ident_start(ch) => {
                let (word, end) = scan_js_ident(src, pos);
                if word == "toolSummary" {
                    return true;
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
    false
}

fn template_interpolations_mention_tool_summary(src: &str, open_tick_pos: usize) -> bool {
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
            return false;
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
                        && slice_mentions_tool_summary(expr_slice)
                    {
                        return true;
                    }
                    pos = after_brace;
                    continue;
                }
                JsScanOutcome::Unclosed(_) | JsScanOutcome::DepthExceeded => return false,
            }
        }
        pos = pos.saturating_add(ch.len_utf8());
    }
    false
}
