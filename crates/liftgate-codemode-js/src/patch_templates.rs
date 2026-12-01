use super::*;

// ============================================================================
// Stage 2: Specialized V4A Patch Template Backtick Healer
// ============================================================================

fn skip_v4a_begin_patch_header(src: &str, open_tick_pos: usize) -> Option<usize> {
    let body_start = open_tick_pos.saturating_add(1);
    let after_open = src.get(body_start..)?;
    let mut trim_ws = after_open;
    loop {
        if let Some(rest) = trim_ws.strip_prefix("\\n") {
            trim_ws = rest;
        } else if let Some(rest) = trim_ws.strip_prefix("\\r") {
            trim_ws = rest;
        } else {
            let next = trim_ws.trim_start_matches([' ', '\t', '\r', '\n']);
            if next.len() == trim_ws.len() {
                break;
            }
            trim_ws = next;
        }
    }
    let after_begin = trim_ws.strip_prefix("*** Begin Patch")?;
    let rest = if let Some(r) = after_begin.strip_prefix("\r\n") {
        r
    } else if let Some(r) = after_begin.strip_prefix('\n') {
        r
    } else if let Some(r) = after_begin.strip_prefix("\\r\\n") {
        r
    } else {
        after_begin.strip_prefix("\\n")?
    };
    Some(src.len().saturating_sub(rest.len()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum V4aTemplateProbe {
    NotSingleV4a,
    NoEndPatchInRemainder,
    DepthExceeded,
    BrokenV4a(usize),
}

fn find_v4a_template_bounds(
    src: &str,
    open_tick_pos: usize,
    outer_delims: &[char],
) -> V4aTemplateProbe {
    let Some(content_after_header) = skip_v4a_begin_patch_header(src, open_tick_pos) else {
        return V4aTemplateProbe::NotSingleV4a;
    };

    let mut search_from = content_after_header;
    while let Some(rem) = src.get(search_from..) {
        let Some(rel) = rem.find("*** End Patch") else {
            return V4aTemplateProbe::NoEndPatchInRemainder;
        };
        let marker_pos = search_from.saturating_add(rel);
        let marker_end = marker_pos.saturating_add("*** End Patch".len());
        let line_leading = src
            .get(..marker_pos)
            .is_some_and(|prefix| prefix.ends_with('\n') || prefix.ends_with("\\n"));
        if line_leading && let Some(mut tail) = src.get(marker_end..) {
            let mut consumed = 0_usize;
            loop {
                if let Some(r) = tail.strip_prefix("\\n") {
                    tail = r;
                    consumed = consumed.saturating_add(2);
                } else if let Some(r) = tail.strip_prefix("\\r") {
                    tail = r;
                    consumed = consumed.saturating_add(2);
                } else if let Some(ch) = tail.chars().next()
                    && matches!(ch, ' ' | '\t' | '\r' | '\n')
                {
                    tail = tail.get(ch.len_utf8()..).unwrap_or_default();
                    consumed = consumed.saturating_add(ch.len_utf8());
                } else {
                    break;
                }
            }
            if tail.starts_with('`') {
                let close_tick_pos = marker_end.saturating_add(consumed);
                let Some(between) = src.get(content_after_header..marker_pos) else {
                    return V4aTemplateProbe::NotSingleV4a;
                };
                if !is_plausible_v4a_body(between) {
                    return V4aTemplateProbe::NotSingleV4a;
                }
                let Some(full_span) = src.get(open_tick_pos..=close_tick_pos) else {
                    return V4aTemplateProbe::NotSingleV4a;
                };
                return match is_valid_js_patch_expression(full_span, outer_delims) {
                    PatchExprValidity::Valid => V4aTemplateProbe::NotSingleV4a,
                    PatchExprValidity::DepthExceeded => V4aTemplateProbe::DepthExceeded,
                    PatchExprValidity::Invalid => V4aTemplateProbe::BrokenV4a(close_tick_pos),
                };
            }
        }
        search_from = marker_end;
    }
    V4aTemplateProbe::NoEndPatchInRemainder
}

fn is_plausible_v4a_body(body: &str) -> bool {
    let mut saw_file_op = false;
    for raw_line in body.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        for seg in line.split("\\n") {
            let seg = seg.strip_suffix("\\r").unwrap_or(seg);
            if seg.is_empty() {
                continue;
            }
            if seg.starts_with("*** Update File:")
                || seg.starts_with("*** Add File:")
                || seg.starts_with("*** Delete File:")
            {
                saw_file_op = true;
                continue;
            }
            if seg.starts_with("*** Move to:")
                || seg.starts_with("*** End of File")
                || seg.starts_with("@@")
                || seg.starts_with(['+', '-', ' '])
            {
                continue;
            }
            return false;
        }
    }
    saw_file_op
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatchSliceToken {
    Start,
    UntaggedTemplate,
    QuotedString,
    Ident {
        is_raw: bool,
        allows_regex: bool,
        can_precede_ident: bool,
    },
    Number,
    CloseGroup,
    Dot,
    Operator,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatchExprValidity {
    Valid,
    Invalid,
    DepthExceeded,
}

fn is_valid_js_patch_expression(slice: &str, outer_delims: &[char]) -> PatchExprValidity {
    let mut pos = 0_usize;
    let mut prev = PatchSliceToken::Start;
    let mut saw_newline = false;
    let mut delim_stack: Vec<char> = outer_delims.to_vec();
    let mut min_delim_depth = delim_stack.len();

    while let Some(tail) = src_tail(slice, pos)
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, ' ' | '\t') {
            pos = pos.saturating_add(1);
            continue;
        }
        if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            saw_newline = true;
            pos = pos.saturating_add(ch.len_utf8());
            continue;
        }
        if tail.starts_with("//") {
            pos = tail
                .find('\n')
                .map_or(slice.len(), |nl| pos.saturating_add(nl + 1));
            saw_newline = true;
            continue;
        }
        if tail.starts_with("/*") {
            let Some(rel_end) = slice
                .get(pos.saturating_add(2)..)
                .and_then(|r| r.find("*/"))
            else {
                return PatchExprValidity::Invalid;
            };
            let comment_body = slice
                .get(pos.saturating_add(2)..pos.saturating_add(2 + rel_end))
                .unwrap_or_default();
            if comment_body.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                saw_newline = true;
            }
            pos = pos.saturating_add(rel_end + 4);
            continue;
        }

        if prev == PatchSliceToken::UntaggedTemplate
            && !is_allowed_after_patch_template(tail, saw_newline)
        {
            return PatchExprValidity::Invalid;
        }

        match ch {
            '`' => {
                match prev {
                    PatchSliceToken::UntaggedTemplate
                    | PatchSliceToken::QuotedString
                    | PatchSliceToken::Number
                    | PatchSliceToken::CloseGroup
                    | PatchSliceToken::Dot => return PatchExprValidity::Invalid,
                    PatchSliceToken::Ident { is_raw: false, .. } => {
                        return PatchExprValidity::Invalid;
                    }
                    PatchSliceToken::Start
                    | PatchSliceToken::Operator
                    | PatchSliceToken::Ident { is_raw: true, .. } => {}
                }
                match skip_js_template_literal_checked(slice, pos) {
                    JsScanOutcome::Closed(end) => pos = end,
                    JsScanOutcome::Unclosed(_) => return PatchExprValidity::Invalid,
                    JsScanOutcome::DepthExceeded => return PatchExprValidity::DepthExceeded,
                }
                prev = PatchSliceToken::UntaggedTemplate;
                saw_newline = false;
            }
            '\'' | '"' => {
                if !saw_newline
                    && matches!(
                        prev,
                        PatchSliceToken::Ident {
                            can_precede_ident: false,
                            ..
                        } | PatchSliceToken::Number
                            | PatchSliceToken::QuotedString
                            | PatchSliceToken::CloseGroup
                    )
                {
                    return PatchExprValidity::Invalid;
                }
                let (end, closed) = skip_js_quoted_string_checked(slice, pos, ch);
                if !closed {
                    return PatchExprValidity::Invalid;
                }
                pos = end;
                prev = PatchSliceToken::QuotedString;
                saw_newline = false;
            }
            '/' => {
                let regex_allowed = matches!(
                    prev,
                    PatchSliceToken::Start
                        | PatchSliceToken::Operator
                        | PatchSliceToken::Ident {
                            allows_regex: true,
                            ..
                        }
                );
                if regex_allowed && let Some(end) = try_skip_js_regex_literal(slice, pos) {
                    pos = end;
                    prev = PatchSliceToken::CloseGroup;
                    saw_newline = false;
                } else if matches!(
                    prev,
                    PatchSliceToken::Start | PatchSliceToken::Operator | PatchSliceToken::Dot
                ) {
                    return PatchExprValidity::Invalid;
                } else {
                    pos = pos.saturating_add(if tail.starts_with("/=") { 2 } else { 1 });
                    prev = PatchSliceToken::Operator;
                    saw_newline = false;
                }
            }
            '(' | '[' | '{' => {
                delim_stack.push(ch);
                pos = pos.saturating_add(1);
                prev = PatchSliceToken::Operator;
                saw_newline = false;
            }
            ')' | ']' | '}' => {
                let expected = match ch {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if delim_stack.last() != Some(&expected) {
                    return PatchExprValidity::Invalid;
                }
                delim_stack.pop();
                if delim_stack.len() < min_delim_depth {
                    min_delim_depth = delim_stack.len();
                }
                pos = pos.saturating_add(1);
                prev = if ch == '}' {
                    PatchSliceToken::Operator
                } else {
                    PatchSliceToken::CloseGroup
                };
                saw_newline = false;
            }
            _ if is_js_ident_start(ch) => {
                if !saw_newline
                    && matches!(
                        prev,
                        PatchSliceToken::Ident {
                            can_precede_ident: false,
                            ..
                        } | PatchSliceToken::Number
                            | PatchSliceToken::QuotedString
                            | PatchSliceToken::CloseGroup
                    )
                {
                    return PatchExprValidity::Invalid;
                }
                let (word, end) = scan_js_ident(slice, pos);
                pos = end;
                prev = PatchSliceToken::Ident {
                    is_raw: word == "raw" && prev == PatchSliceToken::Dot,
                    allows_regex: js_keyword_allows_regex(word),
                    can_precede_ident: js_keyword_can_precede_ident(word),
                };
                saw_newline = false;
            }
            _ if ch.is_ascii_digit() => {
                if !saw_newline
                    && matches!(
                        prev,
                        PatchSliceToken::Ident {
                            can_precede_ident: false,
                            ..
                        } | PatchSliceToken::Number
                            | PatchSliceToken::QuotedString
                            | PatchSliceToken::CloseGroup
                    )
                {
                    return PatchExprValidity::Invalid;
                }
                pos = skip_js_number_literal(slice, pos);
                prev = PatchSliceToken::Number;
                saw_newline = false;
            }
            '?' if tail.starts_with("?.")
                && !tail
                    .get(2..)
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit())) =>
            {
                pos = pos.saturating_add(2);
                prev = PatchSliceToken::Dot;
                saw_newline = false;
            }
            '.' => {
                if tail.starts_with("...") {
                    pos = pos.saturating_add(3);
                    prev = PatchSliceToken::Operator;
                } else {
                    pos = pos.saturating_add(1);
                    prev = PatchSliceToken::Dot;
                }
                saw_newline = false;
            }
            '+' | '-' if tail.starts_with("++") || tail.starts_with("--") => {
                pos = pos.saturating_add(2);
                saw_newline = false;
            }
            _ => {
                let Some(op_len) = scan_js_operator_len(tail).or_else(|| {
                    (ch == ';' && !matches!(delim_stack.last(), Some('(' | '['))).then_some(1)
                }) else {
                    return PatchExprValidity::Invalid;
                };
                pos = pos.saturating_add(op_len);
                prev = PatchSliceToken::Operator;
                saw_newline = false;
            }
        }
    }

    if prev == PatchSliceToken::UntaggedTemplate
        && delim_stack
            .get(min_delim_depth..)
            .unwrap_or_default()
            .iter()
            .all(|&d| d == '(' || d == '[')
    {
        PatchExprValidity::Valid
    } else {
        PatchExprValidity::Invalid
    }
}

fn src_tail(src: &str, pos: usize) -> Option<&str> {
    src.get(pos..).filter(|s| !s.is_empty())
}

fn is_allowed_after_patch_template(tail: &str, saw_newline: bool) -> bool {
    if (tail.starts_with('+') && !tail.starts_with("++") && !tail.starts_with("+-"))
        || tail.starts_with([',', ';', ')', ']', '}', '.', '?', ':'])
        || tail.starts_with("||")
        || tail.starts_with("&&")
        || tail.starts_with("==")
        || tail.starts_with("!=")
    {
        return true;
    }
    if saw_newline && let Some(ch) = tail.chars().next() {
        return is_js_ident_start(ch);
    }
    false
}

pub(super) fn heal_v4a_template_backticks(src: &str) -> Cow<'_, str> {
    let mut out: Option<String> = None;
    let mut copied_until = 0_usize;
    let mut pos = 0_usize;
    let mut regex_allowed = true;
    let mut prev_can_tag_template = false;
    let mut outer_delims: Vec<char> = Vec::new();
    let mut end_patch_exhausted = false;

    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        match ch {
            ' ' | '\t' | '\r' | '\n' | '\u{2028}' | '\u{2029}' => {
                pos = pos.saturating_add(ch.len_utf8());
            }
            '\'' | '"' => {
                pos = skip_js_quoted_string_checked(src, pos, ch).0;
                regex_allowed = false;
                prev_can_tag_template = false;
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
                    prev_can_tag_template = false;
                } else {
                    pos = pos.saturating_add(1);
                    regex_allowed = true;
                    prev_can_tag_template = false;
                }
            }
            '`' => {
                let probe = if !prev_can_tag_template && !end_patch_exhausted {
                    find_v4a_template_bounds(src, pos, &outer_delims)
                } else {
                    V4aTemplateProbe::NotSingleV4a
                };
                match probe {
                    V4aTemplateProbe::DepthExceeded => return Cow::Borrowed(src),
                    V4aTemplateProbe::BrokenV4a(close_tick_pos) => {
                        let body_start = pos.saturating_add(1);
                        if let Some(body) = src.get(body_start..close_tick_pos) {
                            match escape_unescaped_template_backticks(body) {
                                TemplateHealOutcome::DepthExceeded => {
                                    return Cow::Borrowed(src);
                                }
                                TemplateHealOutcome::Healed(healed_body) => {
                                    let buf = out.get_or_insert_with(|| {
                                        String::with_capacity(src.len() + 16)
                                    });
                                    if let Some(prefix) = src.get(copied_until..body_start) {
                                        buf.push_str(prefix);
                                    }
                                    buf.push_str(&healed_body);
                                    buf.push('`');
                                    copied_until = close_tick_pos.saturating_add(1);
                                }
                                TemplateHealOutcome::Unchanged => {}
                            }
                        }
                        pos = close_tick_pos.saturating_add(1);
                    }
                    V4aTemplateProbe::NoEndPatchInRemainder | V4aTemplateProbe::NotSingleV4a => {
                        if probe == V4aTemplateProbe::NoEndPatchInRemainder {
                            end_patch_exhausted = true;
                            if out.is_none() {
                                break;
                            }
                        }
                        match skip_js_template_literal_checked(src, pos) {
                            JsScanOutcome::Closed(end) | JsScanOutcome::Unclosed(end) => pos = end,
                            JsScanOutcome::DepthExceeded => {
                                return Cow::Borrowed(src);
                            }
                        }
                    }
                }
                regex_allowed = false;
                prev_can_tag_template = false;
            }
            '(' | '[' | '{' => {
                outer_delims.push(ch);
                pos = pos.saturating_add(1);
                regex_allowed = true;
                prev_can_tag_template = false;
            }
            '}' => {
                if outer_delims.last() == Some(&'{') {
                    outer_delims.pop();
                }
                pos = pos.saturating_add(1);
                regex_allowed = true;
                prev_can_tag_template = false;
            }
            ')' | ']' => {
                let expected = if ch == ')' { '(' } else { '[' };
                if outer_delims.last() == Some(&expected) {
                    outer_delims.pop();
                }
                pos = pos.saturating_add(1);
                regex_allowed = false;
                prev_can_tag_template = true;
            }
            '+' | '-' if tail.starts_with("++") || tail.starts_with("--") => {
                pos = pos.saturating_add(2);
                prev_can_tag_template = false;
            }
            _ if is_js_ident_start(ch) => {
                let (word, end) = scan_js_ident(src, pos);
                pos = end;
                regex_allowed = js_keyword_allows_regex(word);
                prev_can_tag_template = !js_keyword_allows_regex(word);
            }
            _ if ch.is_ascii_digit() => {
                pos = skip_js_number_literal(src, pos);
                regex_allowed = false;
                prev_can_tag_template = false;
            }
            _ => {
                pos = pos.saturating_add(ch.len_utf8());
                regex_allowed = true;
                prev_can_tag_template = false;
            }
        }
    }

    if let Some(mut buf) = out {
        if let Some(rest) = src.get(copied_until..) {
            buf.push_str(rest);
        }
        Cow::Owned(buf)
    } else {
        Cow::Borrowed(src)
    }
}

pub(super) enum TemplateHealOutcome {
    Unchanged,
    Healed(String),
    DepthExceeded,
}

pub(super) fn escape_unescaped_template_backticks(body: &str) -> TemplateHealOutcome {
    let mut out: Option<String> = None;
    let mut copied_until = 0_usize;
    let mut pos = 0_usize;
    let mut escaped = false;

    while let Some(tail) = body.get(pos..)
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
        if ch == '$'
            && body
                .get(pos.saturating_add(1)..)
                .is_some_and(|r| r.starts_with('{'))
        {
            match skip_js_brace_expr_checked(body, pos.saturating_add(2)) {
                JsScanOutcome::Closed(after_brace) | JsScanOutcome::Unclosed(after_brace) => {
                    pos = after_brace;
                }
                JsScanOutcome::DepthExceeded => return TemplateHealOutcome::DepthExceeded,
            }
            continue;
        }
        if ch == '`' {
            let buf = out.get_or_insert_with(|| String::with_capacity(body.len() + 8));
            if let Some(prefix) = body.get(copied_until..pos) {
                buf.push_str(prefix);
            }
            buf.push_str("\\`");
            pos = pos.saturating_add(1);
            copied_until = pos;
            continue;
        }
        pos = pos.saturating_add(ch.len_utf8());
    }

    if let Some(mut buf) = out {
        if let Some(rest) = body.get(copied_until..) {
            buf.push_str(rest);
        }
        TemplateHealOutcome::Healed(buf)
    } else {
        TemplateHealOutcome::Unchanged
    }
}
