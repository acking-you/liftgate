use super::*;

pub(super) fn heal_shell_interpolations_in_untagged_templates(src: &str) -> Cow<'_, str> {
    let mut escapes = Vec::new();
    collect_shell_interpolation_escapes(src, 0, &mut escapes, 0);
    apply_backslash_escapes(src, &escapes)
}

fn collect_shell_interpolation_escapes(
    src: &str,
    base_offset: usize,
    escape_positions: &mut Vec<usize>,
    depth: usize,
) {
    if depth > MAX_JS_TEMPLATE_NESTING {
        return;
    }
    let mut pos = 0_usize;
    let mut regex_allowed = true;
    let mut prev_can_tag = false;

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
                prev_can_tag = false;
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
                prev_can_tag = false;
            }
            '`' => {
                let untagged = !prev_can_tag;
                pos = scan_template_for_shell_interpolations(
                    src,
                    pos,
                    base_offset,
                    untagged,
                    escape_positions,
                    depth.saturating_add(1),
                );
                regex_allowed = false;
                prev_can_tag = false;
            }
            ')' | ']' => {
                pos = pos.saturating_add(1);
                regex_allowed = false;
                prev_can_tag = true;
            }
            _ if is_js_ident_start(ch) => {
                let (word, end) = scan_js_ident(src, pos);
                pos = end;
                regex_allowed = js_keyword_allows_regex(word);
                prev_can_tag = !js_keyword_cannot_tag_template(word);
            }
            _ if ch.is_ascii_digit() => {
                pos = skip_js_number_literal(src, pos);
                regex_allowed = false;
                prev_can_tag = false;
            }
            _ => {
                pos = pos.saturating_add(ch.len_utf8());
                regex_allowed = true;
                prev_can_tag = false;
            }
        }
    }
}

fn scan_template_for_shell_interpolations(
    src: &str,
    open_tick_pos: usize,
    base_offset: usize,
    untagged: bool,
    escape_positions: &mut Vec<usize>,
    depth: usize,
) -> usize {
    let mut pos = open_tick_pos + 1;
    while let Some(tail) = src.get(pos..)
        && let Some(ch) = tail.chars().next()
    {
        if ch == '`' {
            return pos + 1;
        }
        if ch == '\\' {
            pos += 1 + tail
                .get(1..)
                .and_then(|rest| rest.chars().next())
                .map_or(0, char::len_utf8);
            continue;
        }
        if tail.starts_with("${") {
            let expr_start = pos + 2;
            if untagged
                && let Some(expr) = single_line_braced_expression(src, expr_start)
                && is_unmistakable_shell_param_expansion(expr.trim())
            {
                escape_positions.push(base_offset + pos);
                pos = expr_start + expr.len() + 1;
                continue;
            }
            match skip_js_brace_expr_checked(src, expr_start) {
                JsScanOutcome::Closed(end) => {
                    if let Some(expr) = src.get(expr_start..end - 1) {
                        collect_shell_interpolation_escapes(
                            expr,
                            base_offset + expr_start,
                            escape_positions,
                            depth,
                        );
                    }
                    pos = end;
                    continue;
                }
                JsScanOutcome::Unclosed(end) => {
                    if untagged && let Some(after) = shell_slash_substitution_end(src, expr_start) {
                        escape_positions.push(base_offset + pos);
                        pos = after;
                        continue;
                    }
                    return end;
                }
                JsScanOutcome::DepthExceeded => return src.len(),
            }
        }
        pos += ch.len_utf8();
    }
    pos
}

// A Bash replacement needs both slashes and a same-line closing brace. A valid JS interpolation
// with a line comment followed by a closing brace has already been accepted by the lexer.
fn shell_slash_substitution_end(src: &str, start: usize) -> Option<usize> {
    let expression = single_line_braced_expression(src, start)?;
    let (name, name_end) = scan_js_ident(expression, 0);
    let (pattern, _) = expression
        .get(name_end..)?
        .strip_prefix("//")?
        .split_once('/')?;
    (!name.is_empty() && !pattern.is_empty() && !pattern.starts_with(char::is_whitespace))
        .then_some(start + expression.len() + 1)
}

fn single_line_braced_expression(src: &str, start: usize) -> Option<&str> {
    let expression = src.get(start..)?;
    let end = expression.find(['}', '\n', '\r', '`', '\'', '"', '{'])?;
    expression
        .get(end..)?
        .starts_with('}')
        .then_some(expression.get(..end)?)
}

fn is_unmistakable_shell_param_expansion(expr: &str) -> bool {
    let (parameter, rest) = match expr.as_bytes().first() {
        Some(b'#' | b'!') => {
            let Some(after_prefix) = expr.get(1..) else {
                return false;
            };
            let (name, end) = scan_js_ident(after_prefix, 0);
            if name.is_empty() {
                return false;
            }
            return match expr.as_bytes().first() {
                Some(b'#') => matches!(after_prefix.get(end..), Some("" | "[@]" | "[*]")),
                Some(b'!') => matches!(after_prefix.get(end..), Some("@" | "[@]" | "[*]")),
                _ => false,
            };
        }
        _ => scan_js_ident(expr, 0),
    };
    !parameter.is_empty()
        && expr.get(rest..).is_some_and(|tail| {
            tail.starts_with([':', '#'])
                || tail.starts_with("%%")
                || tail.starts_with("[@]")
                || tail.starts_with("[*]")
        })
}
