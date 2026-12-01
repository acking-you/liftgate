use super::*;

/// Advances past a quoted JS string (`'` or `"`), returning the byte index right after the
/// closing quote along with whether the string closed cleanly without an unescaped line break.
pub(super) fn skip_js_quoted_string_checked(
    src: &str,
    open_quote_pos: usize,
    quote: char,
) -> (usize, bool) {
    let mut pos = open_quote_pos.saturating_add(quote.len_utf8());
    let mut escaped = false;
    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        if escaped {
            if ch == '\r'
                && src
                    .get(pos.saturating_add(1)..)
                    .is_some_and(|r| r.starts_with('\n'))
            {
                pos = pos.saturating_add(2);
            } else {
                pos = pos.saturating_add(ch.len_utf8());
            }
            escaped = false;
            continue;
        }
        if matches!(ch, '\n' | '\r') {
            return (pos, false);
        }
        pos = pos.saturating_add(ch.len_utf8());
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return (pos, true);
        }
    }
    (pos, false)
}

pub(super) fn is_js_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || ch == '$' || (!ch.is_ascii() && ch.is_alphabetic())
}

pub(super) fn is_js_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' || (!ch.is_ascii() && ch.is_alphanumeric())
}

pub(super) fn scan_js_ident(src: &str, start: usize) -> (&str, usize) {
    let mut end = start;
    while let Some(tail) = src.get(end..)
        && let Some(ch) = tail.chars().next()
        && is_js_ident_continue(ch)
    {
        end = end.saturating_add(ch.len_utf8());
    }
    (src.get(start..end).unwrap_or_default(), end)
}

pub(super) fn js_keyword_allows_regex(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "throw"
            | "case"
            | "in"
            | "of"
            | "typeof"
            | "void"
            | "delete"
            | "new"
            | "do"
            | "else"
            | "default"
            | "yield"
            | "await"
            | "instanceof"
    )
}

pub(super) fn js_keyword_can_precede_ident(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "let"
            | "var"
            | "function"
            | "class"
            | "async"
            | "import"
            | "export"
            | "default"
            | "from"
            | "as"
            | "of"
            | "in"
            | "instanceof"
            | "typeof"
            | "void"
            | "delete"
            | "new"
            | "return"
            | "throw"
            | "case"
            | "yield"
            | "await"
            | "else"
            | "do"
            | "get"
            | "set"
            | "static"
    )
}

pub(super) fn js_keyword_cannot_tag_template(word: &str) -> bool {
    js_keyword_can_precede_ident(word)
        || matches!(
            word,
            "if" | "for" | "while" | "switch" | "try" | "catch" | "finally" | "break" | "continue"
        )
}

/// Attempts to scan a single-line JS regex literal (`/pattern/flags`) starting at `slash_pos`.
pub(super) fn try_skip_js_regex_literal(src: &str, slash_pos: usize) -> Option<usize> {
    let tail = src.get(slash_pos..)?;
    if !tail.starts_with('/') || tail.starts_with("//") || tail.starts_with("/*") {
        return None;
    }
    let mut pos = slash_pos.saturating_add(1);
    let mut escaped = false;
    let mut in_class = false;
    while let Some(rem) = src.get(pos..)
        && let Some(ch) = rem.chars().next()
    {
        if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            return None;
        }
        pos = pos.saturating_add(ch.len_utf8());
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if in_class {
            if ch == ']' {
                in_class = false;
            }
            continue;
        }
        if ch == '[' {
            in_class = true;
        } else if ch == '/' {
            while let Some(flag_tail) = src.get(pos..)
                && let Some(flag) = flag_tail.chars().next()
                && flag.is_ascii_alphabetic()
            {
                pos = pos.saturating_add(1);
            }
            return Some(pos);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsTemplateFrame {
    TemplateBody,
    BraceExpr {
        brace_depth: usize,
        regex_allowed: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum JsScanOutcome {
    Closed(usize),
    Unclosed(usize),
    DepthExceeded,
}

/// Iteratively scans nested JS template literals and `${ ... }` interpolation expressions without
/// call-stack recursion, enforcing [`MAX_JS_TEMPLATE_NESTING`].
fn run_js_template_scanner(
    src: &str,
    start_pos: usize,
    initial_frame: JsTemplateFrame,
) -> JsScanOutcome {
    let mut frames = Vec::with_capacity(4);
    frames.push(initial_frame);
    let mut pos = start_pos;
    let mut escaped = false;

    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        let Some(top) = frames.last_mut() else {
            return JsScanOutcome::Closed(pos);
        };
        match top {
            JsTemplateFrame::TemplateBody => {
                pos = pos.saturating_add(ch.len_utf8());
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' {
                    escaped = true;
                } else if ch == '`' {
                    frames.pop();
                    if frames.is_empty() {
                        return JsScanOutcome::Closed(pos);
                    }
                } else if ch == '$' && src.get(pos..).is_some_and(|r| r.starts_with('{')) {
                    if frames.len() >= MAX_JS_TEMPLATE_NESTING {
                        return JsScanOutcome::DepthExceeded;
                    }
                    pos = pos.saturating_add(1);
                    frames.push(JsTemplateFrame::BraceExpr {
                        brace_depth: 1,
                        regex_allowed: true,
                    });
                }
            }
            JsTemplateFrame::BraceExpr {
                brace_depth,
                regex_allowed,
            } => match ch {
                ' ' | '\t' | '\r' | '\n' | '\u{2028}' | '\u{2029}' => {
                    pos = pos.saturating_add(ch.len_utf8());
                }
                '\'' | '"' => {
                    let (end, closed) = skip_js_quoted_string_checked(src, pos, ch);
                    if !closed {
                        return JsScanOutcome::Unclosed(end);
                    }
                    pos = end;
                    *regex_allowed = false;
                }
                '`' => {
                    *regex_allowed = false;
                    if frames.len() >= MAX_JS_TEMPLATE_NESTING {
                        return JsScanOutcome::DepthExceeded;
                    }
                    pos = pos.saturating_add(1);
                    escaped = false;
                    frames.push(JsTemplateFrame::TemplateBody);
                }
                '/' if tail.starts_with("//") => {
                    pos = tail
                        .find('\n')
                        .map_or(src.len(), |nl| pos.saturating_add(nl + 1));
                }
                '/' if tail.starts_with("/*") => {
                    let Some(end) = src
                        .get(pos.saturating_add(2)..)
                        .and_then(|r| r.find("*/").map(|rel| pos.saturating_add(rel + 4)))
                    else {
                        return JsScanOutcome::Unclosed(src.len());
                    };
                    pos = end;
                }
                '/' if *regex_allowed => {
                    if let Some(end) = try_skip_js_regex_literal(src, pos) {
                        pos = end;
                        *regex_allowed = false;
                    } else {
                        pos = pos.saturating_add(1);
                        *regex_allowed = true;
                    }
                }
                '{' => {
                    *brace_depth = brace_depth.saturating_add(1);
                    pos = pos.saturating_add(1);
                    *regex_allowed = true;
                }
                '}' => {
                    *brace_depth = brace_depth.saturating_sub(1);
                    pos = pos.saturating_add(1);
                    if *brace_depth == 0 {
                        frames.pop();
                        escaped = false;
                        if frames.is_empty() {
                            return JsScanOutcome::Closed(pos);
                        }
                    } else {
                        *regex_allowed = false;
                    }
                }
                ')' | ']' => {
                    pos = pos.saturating_add(1);
                    *regex_allowed = false;
                }
                '+' | '-' if tail.starts_with("++") || tail.starts_with("--") => {
                    pos = pos.saturating_add(2);
                }
                _ if is_js_ident_start(ch) => {
                    let (word, end) = scan_js_ident(src, pos);
                    pos = end;
                    *regex_allowed = js_keyword_allows_regex(word);
                }
                _ if ch.is_ascii_digit() => {
                    pos = skip_js_number_literal(src, pos);
                    *regex_allowed = false;
                }
                _ => {
                    pos = pos.saturating_add(ch.len_utf8());
                    *regex_allowed = true;
                }
            },
        }
    }
    JsScanOutcome::Unclosed(pos)
}

pub(super) fn skip_js_number_literal(src: &str, start: usize) -> usize {
    let mut pos = start.saturating_add(1);
    while let Some(num_tail) = src.get(pos..)
        && let Some(nc) = num_tail.chars().next()
        && (nc.is_ascii_alphanumeric() || nc == '_' || nc == '.')
    {
        if matches!(nc, 'e' | 'E')
            && src
                .get(pos.saturating_add(1)..)
                .is_some_and(|r| r.starts_with(['+', '-']))
        {
            pos = pos.saturating_add(2);
        } else {
            pos = pos.saturating_add(1);
        }
    }
    pos
}

pub(super) fn skip_js_brace_expr_checked(src: &str, after_open_brace: usize) -> JsScanOutcome {
    run_js_template_scanner(
        src,
        after_open_brace,
        JsTemplateFrame::BraceExpr {
            brace_depth: 1,
            regex_allowed: true,
        },
    )
}

pub(super) fn skip_js_template_literal_checked(src: &str, open_tick_pos: usize) -> JsScanOutcome {
    run_js_template_scanner(
        src,
        open_tick_pos.saturating_add(1),
        JsTemplateFrame::TemplateBody,
    )
}

// ============================================================================
// Stage 3: General JS Lexical Validator & Broken Template Backtick Healer
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum JsLexPrev {
    StmtStart,
    Operator,
    Ident { can_tag: bool, allows_regex: bool },
    QuotedString,
    Atom,
    UntaggedTemplate { orphan_stmt: bool },
    Dot,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct JsLexState {
    pub(super) prev: JsLexPrev,
    pub(super) saw_newline: bool,
    pub(super) saw_space: bool,
    pub(super) delim_stack: Vec<char>,
}

impl Default for JsLexState {
    fn default() -> Self {
        Self {
            prev: JsLexPrev::StmtStart,
            saw_newline: false,
            saw_space: false,
            delim_stack: Vec::new(),
        }
    }
}

/// Checks whether `tail` can legally follow a closed untagged template literal or quoted string
/// when `saw_newline` indicates whether a line terminator intervened.
pub(super) fn is_legal_after_string_or_template(
    tail: &str,
    saw_newline: bool,
    orphan_stmt: bool,
    strict_heal_mode: bool,
) -> bool {
    if strict_heal_mode
        && orphan_stmt
        && !tail.starts_with(['.', '[', '+', '?'])
        && !tail.starts_with("?.")
    {
        return false;
    }
    if strict_heal_mode {
        if (tail.starts_with('+') && !tail.starts_with("++") && !tail.starts_with("+-"))
            || tail.starts_with([',', ';', ')', ']', '}', '.', '?', ':'])
            || tail.starts_with("||")
            || tail.starts_with("&&")
            || tail.starts_with("??")
            || tail.starts_with("==")
            || tail.starts_with("!=")
        {
            return true;
        }
        if let Some(ch) = tail.chars().next()
            && is_js_ident_start(ch)
        {
            let (word, _) = scan_js_ident(tail, 0);
            if matches!(word, "in" | "instanceof" | "as" | "satisfies") {
                return true;
            }
        }
        return saw_newline;
    }
    if (tail.starts_with('+') && !tail.starts_with("++"))
        || (tail.starts_with('-') && !tail.starts_with("--"))
        || tail.starts_with([
            ',', ';', ')', ']', '}', '.', '?', ':', '*', '/', '%', '=', '<', '>', '&', '|', '^',
        ])
    {
        return true;
    }
    if let Some(ch) = tail.chars().next()
        && is_js_ident_start(ch)
    {
        let (word, _) = scan_js_ident(tail, 0);
        if matches!(word, "in" | "instanceof" | "as" | "satisfies") {
            return true;
        }
    }
    saw_newline
}

/// Scans `src` from `start_pos` with `state`, returning `Ok(final_state)` if every template,
/// string, comment, delimiter, and token adjacency is lexically valid JS, or `Err(bad_tick_pos)`
/// identifying the first untagged template literal opening position if scanning fails.
pub(super) fn scan_js_lexical_from(
    src: &str,
    start_pos: usize,
    mut state: JsLexState,
    reject_orphan_stmt_template: bool,
) -> Result<JsLexState, Option<usize>> {
    let mut pos = start_pos;
    let mut first_untagged_tick: Option<usize> = None;

    while let Some(tail) = src.get(pos..).filter(|s| !s.is_empty())
        && let Some(ch) = tail.chars().next()
    {
        if matches!(ch, ' ' | '\t') {
            state.saw_space = true;
            pos = pos.saturating_add(1);
            continue;
        }
        if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            state.saw_newline = true;
            state.saw_space = true;
            pos = pos.saturating_add(ch.len_utf8());
            continue;
        }
        if tail.starts_with("//") {
            pos = tail
                .find('\n')
                .map_or(src.len(), |nl| pos.saturating_add(nl + 1));
            state.saw_newline = true;
            state.saw_space = true;
            continue;
        }
        if tail.starts_with("/*") {
            let Some(rel_end) = src.get(pos.saturating_add(2)..).and_then(|r| r.find("*/")) else {
                return Err(first_untagged_tick);
            };
            let comment_body = src
                .get(pos.saturating_add(2)..pos.saturating_add(2 + rel_end))
                .unwrap_or_default();
            if comment_body.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                state.saw_newline = true;
            }
            state.saw_space = true;
            pos = pos.saturating_add(rel_end + 4);
            continue;
        }

        match state.prev {
            JsLexPrev::UntaggedTemplate { orphan_stmt }
                if !is_legal_after_string_or_template(
                    tail,
                    state.saw_newline,
                    orphan_stmt,
                    reject_orphan_stmt_template,
                ) =>
            {
                return Err(first_untagged_tick);
            }
            JsLexPrev::QuotedString
                if !is_legal_after_string_or_template(tail, state.saw_newline, false, false) =>
            {
                return Err(first_untagged_tick);
            }
            _ => {}
        }

        match ch {
            '`' => {
                if matches!(
                    state.prev,
                    JsLexPrev::QuotedString | JsLexPrev::UntaggedTemplate { .. } | JsLexPrev::Dot
                ) && !state.saw_newline
                {
                    return Err(first_untagged_tick);
                }
                let is_tagged = !state.saw_newline
                    && (!reject_orphan_stmt_template || !state.saw_space)
                    && matches!(
                        state.prev,
                        JsLexPrev::Ident { can_tag: true, .. } | JsLexPrev::Atom
                    );
                if !is_tagged && first_untagged_tick.is_none() {
                    first_untagged_tick = Some(pos);
                }
                let orphan_stmt = !is_tagged
                    && (state.prev == JsLexPrev::StmtStart
                        || (state.saw_newline
                            && matches!(
                                state.prev,
                                JsLexPrev::Atom
                                    | JsLexPrev::QuotedString
                                    | JsLexPrev::Ident { can_tag: true, .. }
                                    | JsLexPrev::UntaggedTemplate { .. }
                            )));
                if !validate_template_literal_and_interpolations(
                    src,
                    pos,
                    reject_orphan_stmt_template,
                ) {
                    return Err(first_untagged_tick.or(Some(pos)));
                }
                match skip_js_template_literal_checked(src, pos) {
                    JsScanOutcome::Closed(end) => pos = end,
                    JsScanOutcome::Unclosed(_) | JsScanOutcome::DepthExceeded => {
                        return Err(first_untagged_tick.or(Some(pos)));
                    }
                }
                state.prev = if is_tagged {
                    JsLexPrev::Atom
                } else {
                    JsLexPrev::UntaggedTemplate { orphan_stmt }
                };
                state.saw_newline = false;
                state.saw_space = false;
            }
            '\'' | '"' => {
                let (end, closed) = skip_js_quoted_string_checked(src, pos, ch);
                if !closed {
                    return Err(first_untagged_tick);
                }
                pos = end;
                state.prev = JsLexPrev::QuotedString;
                state.saw_newline = false;
                state.saw_space = false;
            }
            '/' => {
                let regex_allowed = matches!(
                    state.prev,
                    JsLexPrev::StmtStart
                        | JsLexPrev::Operator
                        | JsLexPrev::Ident {
                            allows_regex: true,
                            ..
                        }
                ) || state.saw_newline;
                if regex_allowed && let Some(end) = try_skip_js_regex_literal(src, pos) {
                    pos = end;
                    state.prev = JsLexPrev::Atom;
                    state.saw_newline = false;
                    state.saw_space = false;
                } else {
                    pos = pos.saturating_add(if tail.starts_with("/=") { 2 } else { 1 });
                    state.prev = JsLexPrev::Operator;
                    state.saw_newline = false;
                    state.saw_space = false;
                }
            }
            '(' | '[' | '{' => {
                state.delim_stack.push(ch);
                pos = pos.saturating_add(1);
                state.prev = if ch == '{' {
                    JsLexPrev::StmtStart
                } else {
                    JsLexPrev::Operator
                };
                state.saw_newline = false;
                state.saw_space = false;
            }
            ')' | ']' | '}' => {
                let expected = match ch {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if state.delim_stack.pop() != Some(expected) {
                    return Err(first_untagged_tick);
                }
                pos = pos.saturating_add(1);
                state.prev = if ch == '}' {
                    JsLexPrev::StmtStart
                } else {
                    JsLexPrev::Atom
                };
                state.saw_newline = false;
                state.saw_space = false;
            }
            ';' => {
                pos = pos.saturating_add(1);
                state.prev = JsLexPrev::StmtStart;
                state.saw_newline = false;
                state.saw_space = false;
            }
            '?' if tail.starts_with("?.")
                && !tail
                    .get(2..)
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit())) =>
            {
                pos = pos.saturating_add(2);
                state.prev = JsLexPrev::Dot;
                state.saw_newline = false;
                state.saw_space = false;
            }
            '.' => {
                if tail.starts_with("...") {
                    pos = pos.saturating_add(3);
                    state.prev = JsLexPrev::Operator;
                } else if tail
                    .get(1..)
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
                {
                    pos = skip_js_number_literal(src, pos);
                    state.prev = JsLexPrev::Atom;
                } else {
                    pos = pos.saturating_add(1);
                    state.prev = JsLexPrev::Dot;
                }
                state.saw_newline = false;
                state.saw_space = false;
            }
            '#' => {
                // Private identifier `#field` is valid only when immediately followed by an identifier start.
                let Some(after_hash) = src.get(pos.saturating_add(1)..) else {
                    return Err(first_untagged_tick);
                };
                let Some(next_ch) = after_hash.chars().next() else {
                    return Err(first_untagged_tick);
                };
                if !is_js_ident_start(next_ch) {
                    return Err(first_untagged_tick);
                }
                let (_, end) = scan_js_ident(src, pos.saturating_add(1));
                pos = end;
                state.prev = JsLexPrev::Ident {
                    can_tag: true,
                    allows_regex: false,
                };
                state.saw_newline = false;
                state.saw_space = false;
            }
            '+' | '-' if tail.starts_with("++") || tail.starts_with("--") => {
                pos = pos.saturating_add(2);
                if matches!(state.prev, JsLexPrev::StmtStart | JsLexPrev::Operator) {
                    state.prev = JsLexPrev::Operator;
                } else {
                    state.prev = JsLexPrev::Atom;
                }
                state.saw_newline = false;
                state.saw_space = false;
            }
            _ if is_js_ident_start(ch) => {
                let (word, end) = scan_js_ident(src, pos);
                pos = end;
                state.prev = JsLexPrev::Ident {
                    can_tag: !js_keyword_cannot_tag_template(word),
                    allows_regex: js_keyword_allows_regex(word),
                };
                state.saw_newline = false;
                state.saw_space = false;
            }
            _ if ch.is_ascii_digit() => {
                pos = skip_js_number_literal(src, pos);
                state.prev = JsLexPrev::Atom;
                state.saw_newline = false;
                state.saw_space = false;
            }
            _ => {
                let Some(op_len) = scan_js_operator_len(tail) else {
                    return Err(first_untagged_tick);
                };
                pos = pos.saturating_add(op_len);
                state.prev = JsLexPrev::Operator;
                state.saw_newline = false;
                state.saw_space = false;
            }
        }
    }

    if reject_orphan_stmt_template
        && matches!(
            state.prev,
            JsLexPrev::UntaggedTemplate { orphan_stmt: true }
        )
    {
        return Err(first_untagged_tick);
    }
    if !state.delim_stack.is_empty() {
        return Err(first_untagged_tick);
    }
    Ok(state)
}

pub(super) fn scan_js_operator_len(tail: &str) -> Option<usize> {
    if tail.starts_with(">>>=") {
        return Some(4);
    }
    if tail.starts_with("===")
        || tail.starts_with("!==")
        || tail.starts_with(">>>")
        || tail.starts_with("<<=")
        || tail.starts_with(">>=")
        || tail.starts_with("**=")
        || tail.starts_with("&&=")
        || tail.starts_with("||=")
        || tail.starts_with("??=")
    {
        return Some(3);
    }
    if tail.starts_with("==")
        || tail.starts_with("!=")
        || tail.starts_with("<=")
        || tail.starts_with(">=")
        || tail.starts_with("=>")
        || tail.starts_with("&&")
        || tail.starts_with("||")
        || tail.starts_with("??")
        || tail.starts_with("**")
        || tail.starts_with("<<")
        || tail.starts_with(">>")
        || tail.starts_with("+=")
        || tail.starts_with("-=")
        || tail.starts_with("*=")
        || tail.starts_with("%=")
        || tail.starts_with("&=")
        || tail.starts_with("|=")
        || tail.starts_with("^=")
    {
        return Some(2);
    }
    let ch = tail.chars().next()?;
    if matches!(
        ch,
        '+' | '-' | '*' | '%' | '=' | '!' | '<' | '>' | '&' | '|' | '^' | '~' | '?' | ':' | ','
    ) {
        Some(1)
    } else {
        None
    }
}

/// Validates that the template literal opening at `open_tick_pos` closes cleanly and that every
/// `${ ... }` interpolation inside it is also lexically valid JS.
fn validate_template_literal_and_interpolations(
    src: &str,
    open_tick_pos: usize,
    reject_orphan_stmt_template: bool,
) -> bool {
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
            return true;
        }
        if ch == '$'
            && src
                .get(pos.saturating_add(1)..)
                .is_some_and(|r| r.starts_with('{'))
        {
            let expr_start = pos.saturating_add(2);
            let JsScanOutcome::Closed(after_brace) = skip_js_brace_expr_checked(src, expr_start)
            else {
                return false;
            };
            let expr_end = after_brace.saturating_sub(1);
            let Some(expr_slice) = src.get(expr_start..expr_end) else {
                return false;
            };
            if scan_js_lexical_from(
                expr_slice,
                0,
                JsLexState::default(),
                reject_orphan_stmt_template,
            )
            .is_err()
            {
                return false;
            }
            pos = after_brace;
            continue;
        }
        pos = pos.saturating_add(ch.len_utf8());
    }
    false
}

pub(super) fn scan_js_lexical_validity(src: &str, reject_orphan_stmt_template: bool) -> bool {
    scan_js_lexical_from(src, 0, JsLexState::default(), reject_orphan_stmt_template).is_ok()
}
