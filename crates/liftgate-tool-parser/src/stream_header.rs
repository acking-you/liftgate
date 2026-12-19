use super::*;

fn skip_ascii_ws(buf: &str, mut pos: usize) -> usize {
    if let Some(rest) = buf.get(pos..) {
        pos += rest
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            .count();
    }
    pos
}

fn skip_optional_opening_fence(buf: &str) -> Option<usize> {
    let pos = skip_ascii_ws(buf, 0);
    let rest = buf.get(pos..)?;
    if rest.is_empty() || rest == "`" || rest == "``" {
        return None;
    }
    if let Some(after_ticks) = rest.strip_prefix("```") {
        let nl_rel = after_ticks.find('\n')?;
        return Some(skip_ascii_ws(buf, pos + 3 + nl_rel + 1));
    }
    Some(pos)
}

pub(super) fn probe_in_tag_header(buf: &str) -> HeaderProbe {
    let Some(start) = skip_optional_opening_fence(buf) else {
        return if buf.len() > 512 {
            HeaderProbe::WaitUntilClose
        } else {
            HeaderProbe::NeedMoreBytes
        };
    };
    let Some(body) = buf.get(start..) else {
        return HeaderProbe::NeedMoreBytes;
    };
    if body.is_empty() {
        return HeaderProbe::NeedMoreBytes;
    }

    if body.starts_with('{') {
        let key1_pos = skip_ascii_ws(buf, start + 1);
        let Some(key1_rest) = buf.get(key1_pos..) else {
            return HeaderProbe::NeedMoreBytes;
        };
        if key1_rest.is_empty()
            || ("\"name\"".starts_with(key1_rest) && key1_rest.len() < "\"name\"".len())
        {
            return HeaderProbe::NeedMoreBytes;
        }
        if !key1_rest.starts_with("\"name\"") {
            return HeaderProbe::WaitUntilClose;
        }

        let colon1_pos = skip_ascii_ws(buf, key1_pos + "\"name\"".len());
        let Some(colon1_rest) = buf.get(colon1_pos..) else {
            return HeaderProbe::NeedMoreBytes;
        };
        if colon1_rest.is_empty() {
            return HeaderProbe::NeedMoreBytes;
        }
        if !colon1_rest.starts_with(':') {
            return HeaderProbe::WaitUntilClose;
        }

        let name_val_pos = skip_ascii_ws(buf, colon1_pos + 1);
        let Some(name_val_rest) = buf.get(name_val_pos..) else {
            return HeaderProbe::NeedMoreBytes;
        };
        if name_val_rest.is_empty() {
            return HeaderProbe::NeedMoreBytes;
        }
        if !name_val_rest.starts_with('"') {
            return HeaderProbe::WaitUntilClose;
        }

        let Some((raw_name, after_name_slice)) = take_quoted_json_string(name_val_rest) else {
            return if name_val_rest.len() > 256 {
                HeaderProbe::WaitUntilClose
            } else {
                HeaderProbe::NeedMoreBytes
            };
        };
        let name = raw_name.trim().to_owned();
        if name.is_empty() {
            return HeaderProbe::WaitUntilClose;
        }

        let after_name_pos = buf.len() - after_name_slice.len();
        let sep_pos = skip_ascii_ws(buf, after_name_pos);
        let Some(sep_rest) = buf.get(sep_pos..) else {
            return HeaderProbe::NeedMoreBytes;
        };
        if sep_rest.is_empty() {
            return HeaderProbe::NeedMoreBytes;
        }
        if sep_rest.starts_with('}') {
            if name == "apply_patch" {
                let after_brace_pos = skip_ascii_ws(buf, sep_pos + 1);
                if let Some(after_brace) = buf.get(after_brace_pos..) {
                    if after_brace.is_empty()
                        || ("*** Begin Patch".starts_with(after_brace)
                            && after_brace.len() < "*** Begin Patch".len())
                    {
                        return HeaderProbe::NeedMoreBytes;
                    }
                    if let Some(after_hdr) = after_brace.strip_prefix("*** Begin Patch") {
                        if after_hdr.is_empty() {
                            return HeaderProbe::NeedMoreBytes;
                        }
                        if after_hdr.starts_with('\n') || after_hdr.starts_with("\r\n") {
                            return HeaderProbe::StartStreamingBareBody {
                                name,
                                raw_cursor: after_brace_pos,
                            };
                        }
                    }
                }
            }
            return HeaderProbe::StartBuffered { name };
        }
        if !sep_rest.starts_with(',') {
            return HeaderProbe::WaitUntilClose;
        }

        let key2_pos = skip_ascii_ws(buf, sep_pos + 1);
        let Some(key2_rest) = buf.get(key2_pos..) else {
            return HeaderProbe::NeedMoreBytes;
        };
        if key2_rest.is_empty()
            || ("\"input\"".starts_with(key2_rest) && key2_rest.len() < "\"input\"".len())
            || ("\"arguments\"".starts_with(key2_rest) && key2_rest.len() < "\"arguments\"".len())
        {
            return HeaderProbe::NeedMoreBytes;
        }

        if key2_rest.starts_with("\"input\"") {
            let colon2_pos = skip_ascii_ws(buf, key2_pos + "\"input\"".len());
            let Some(colon2_rest) = buf.get(colon2_pos..) else {
                return HeaderProbe::NeedMoreBytes;
            };
            if colon2_rest.is_empty() {
                return HeaderProbe::NeedMoreBytes;
            };
            if !colon2_rest.starts_with(':') {
                return HeaderProbe::WaitUntilClose;
            }
            let val2_pos = skip_ascii_ws(buf, colon2_pos + 1);
            let Some(val2_rest) = buf.get(val2_pos..) else {
                return HeaderProbe::NeedMoreBytes;
            };
            if val2_rest.is_empty() {
                return HeaderProbe::NeedMoreBytes;
            }
            if val2_rest.starts_with('"') {
                return HeaderProbe::StartStreamingQuotedInput {
                    name,
                    raw_cursor: val2_pos + 1,
                };
            }
            return HeaderProbe::StartBuffered { name };
        }

        if key2_rest.starts_with("\"arguments\"") {
            let colon2_pos = skip_ascii_ws(buf, key2_pos + "\"arguments\"".len());
            let Some(colon2_rest) = buf.get(colon2_pos..) else {
                return HeaderProbe::NeedMoreBytes;
            };
            if colon2_rest.is_empty() {
                return HeaderProbe::NeedMoreBytes;
            }
            if !colon2_rest.starts_with(':') {
                return HeaderProbe::WaitUntilClose;
            }
            let val2_pos = skip_ascii_ws(buf, colon2_pos + 1);
            let Some(val2_rest) = buf.get(val2_pos..) else {
                return HeaderProbe::NeedMoreBytes;
            };
            if val2_rest.is_empty() {
                return HeaderProbe::NeedMoreBytes;
            }
            return HeaderProbe::StartBuffered { name };
        }

        return HeaderProbe::WaitUntilClose;
    }

    if "*** Begin Patch".starts_with(body) && body.len() < "*** Begin Patch".len() {
        return HeaderProbe::NeedMoreBytes;
    }
    if let Some(after_patch_hdr) = body.strip_prefix("*** Begin Patch") {
        if after_patch_hdr.is_empty() {
            return HeaderProbe::NeedMoreBytes;
        }
        if after_patch_hdr.starts_with('\n') || after_patch_hdr.starts_with("\r\n") {
            return HeaderProbe::StartStreamingBareBody {
                name: "apply_patch".to_owned(),
                raw_cursor: start,
            };
        }
        return HeaderProbe::WaitUntilClose;
    }

    if "apply_patch".starts_with(body) && body.len() < "apply_patch".len() {
        return HeaderProbe::NeedMoreBytes;
    }
    if let Some(after_tool_label) = body.strip_prefix("apply_patch")
        && (after_tool_label.is_empty()
            || after_tool_label.starts_with('\n')
            || after_tool_label.starts_with("\r\n"))
    {
        let patch_pos = skip_ascii_ws(buf, start + "apply_patch".len());
        let Some(patch_rest) = buf.get(patch_pos..) else {
            return HeaderProbe::NeedMoreBytes;
        };
        if patch_rest.is_empty()
            || ("*** Begin Patch".starts_with(patch_rest)
                && patch_rest.len() < "*** Begin Patch".len())
        {
            return HeaderProbe::NeedMoreBytes;
        }
        if let Some(after_hdr) = patch_rest.strip_prefix("*** Begin Patch") {
            if after_hdr.is_empty() {
                return HeaderProbe::NeedMoreBytes;
            }
            if after_hdr.starts_with('\n') || after_hdr.starts_with("\r\n") {
                return HeaderProbe::StartStreamingBareBody {
                    name: "apply_patch".to_owned(),
                    raw_cursor: patch_pos,
                };
            }
        }
        return HeaderProbe::WaitUntilClose;
    }

    if "exec".starts_with(body) || body == "exec\r" {
        return HeaderProbe::NeedMoreBytes;
    }
    if let Some(source) = body
        .strip_prefix("exec\n")
        .or_else(|| body.strip_prefix("exec\r\n"))
    {
        let source = source.trim_start();
        if source.is_empty() {
            return HeaderProbe::NeedMoreBytes;
        }
        if source.starts_with('\x60') {
            // The decoder may strip a language fence once the body is complete.
            return HeaderProbe::WaitUntilClose;
        }
        return HeaderProbe::StartStreamingBareBody {
            name: "exec".to_owned(),
            raw_cursor: buf.len() - source.len(),
        };
    }

    if "// @exec:".starts_with(body) && body.len() < "// @exec:".len() {
        return HeaderProbe::NeedMoreBytes;
    }
    if body.starts_with("// @exec:") {
        if body.contains('\n') {
            return HeaderProbe::StartStreamingBareBody {
                name: "exec".to_owned(),
                raw_cursor: start,
            };
        }
        return if body.len() > 256 {
            HeaderProbe::WaitUntilClose
        } else {
            HeaderProbe::NeedMoreBytes
        };
    }

    HeaderProbe::WaitUntilClose
}

/// Decodes a prefix of a JSON `"input": "..."` string body up to (but excluding) the first
/// unescaped `"` or any incomplete trailing `\` escape sequence, returning `(decoded, raw_bytes_consumed)`.
pub(super) fn decode_json_string_prefix(available: &str) -> (String, usize) {
    let mut out = String::with_capacity(available.len());
    let mut pos = 0usize;

    while let Some(rem) = available.get(pos..) {
        let Some(ch) = rem.chars().next() else {
            break;
        };
        if ch == '"' {
            // Stop at the first unescaped quote: either it closes `"input"` or (if unescaped inner
            // quote) will be resolved once `</agy_tool_call_{nonce}>` arrives.
            break;
        }
        if ch != '\\' {
            out.push(ch);
            pos += ch.len_utf8();
            continue;
        }

        let Some(after_bs) = rem.get(1..) else {
            break;
        };
        let Some(esc) = after_bs.chars().next() else {
            // Incomplete `\` at chunk boundary — wait for next chunk.
            break;
        };
        match esc {
            '"' => {
                out.push('"');
                pos += 2;
            }
            '\\' => {
                out.push('\\');
                pos += 2;
            }
            '/' => {
                out.push('/');
                pos += 2;
            }
            'b' => {
                out.push('\u{0008}');
                pos += 2;
            }
            'f' => {
                out.push('\u{000C}');
                pos += 2;
            }
            'n' => {
                out.push('\n');
                pos += 2;
            }
            'r' => {
                out.push('\r');
                pos += 2;
            }
            't' => {
                out.push('\t');
                pos += 2;
            }
            'u' => {
                if after_bs.len() < 5 {
                    break;
                }
                if let Some(hex4) = after_bs.get(1..5)
                    && let Ok(code) = u16::from_str_radix(hex4, 16)
                {
                    if let Some(decoded) = char::from_u32(u32::from(code)) {
                        out.push(decoded);
                        pos += 6;
                    } else if (0xD800..=0xDBFF).contains(&code) {
                        if after_bs.len() < 11 {
                            break;
                        }
                        if after_bs.get(5..7) == Some("\\u")
                            && let Some(lo_hex) = after_bs.get(7..11)
                            && let Ok(lo) = u16::from_str_radix(lo_hex, 16)
                            && (0xDC00..=0xDFFF).contains(&lo)
                            && let Some(pair_ch) = char::from_u32(
                                0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(lo) - 0xDC00)),
                            )
                        {
                            out.push(pair_ch);
                            pos += 12;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                } else {
                    out.push_str("\\u");
                    pos += 2;
                }
            }
            other => {
                out.push('\\');
                out.push(other);
                pos += 1 + other.len_utf8();
            }
        }
    }

    (out, pos)
}

pub(super) fn advance_line_backtick_state(open: &mut bool, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\n' {
            *open = false;
        } else if ch == '`' {
            let mut run = 1usize;
            while chars.peek() == Some(&'`') {
                let _ = chars.next();
                run += 1;
            }
            if run == 1 {
                *open = !*open;
            }
        }
    }
}

pub(super) fn classify_closing_wrapper(open_wrapper: &str) -> Option<ClosingWrapper> {
    if open_wrapper.starts_with("```") {
        Some(ClosingWrapper::CodeFence)
    } else if open_wrapper == "`" {
        Some(ClosingWrapper::InlineBacktick)
    } else {
        None
    }
}

/// Detects if `before` ends with an unclosed markdown inline backtick (`` ` ``) or fenced code
/// block opener (```` ```xml\n ````) intended to wrap an `<agy_tool_call_{nonce}>` block.
pub(super) fn split_trailing_code_wrapper(
    before: &str,
    prior_line_open: bool,
) -> Option<(&str, &str)> {
    // 1. Check fenced code block opener on the trailing line(s): ```` ```[lang]\n ```` or ```` ``` ````
    let fence_scan_start = before.len().saturating_sub(32);
    let mut search_from = fence_scan_start;
    while search_from < before.len() && !before.is_char_boundary(search_from) {
        search_from += 1;
    }
    if let Some(tail) = before.get(search_from..)
        && let Some(rel_fence) = tail.rfind("```")
    {
        let abs_fence = search_from + rel_fence;
        let at_line_start = before
            .get(..abs_fence)
            .is_none_or(|prefix| prefix.ends_with('\n') || prefix.trim().is_empty());
        if at_line_start
            && let Some((head, fence_part)) = before.split_at_checked(abs_fence)
            && let Some(after_ticks) = fence_part.strip_prefix("```")
        {
            let valid_fence_header = if let Some((lang, ws)) = after_ticks.split_once('\n') {
                let lang_trimmed = lang.trim_end_matches('\r').trim();
                lang_trimmed.len() <= 16
                    && lang_trimmed
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    && ws
                        .bytes()
                        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            } else {
                after_ticks.len() <= 16
                    && after_ticks
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' '))
            };
            if valid_fence_header {
                return Some((head, fence_part));
            }
        }
    }

    // 2. Check single opening inline backtick right at the end (`...测试。`<agy_tool_call_...`)
    if before.ends_with('`') && !before.ends_with("``") {
        let prefix_len = before.len().saturating_sub(1);
        if let Some((head, tick)) = before.split_at_checked(prefix_len) {
            let mut open = prior_line_open;
            advance_line_backtick_state(&mut open, head);
            if !open {
                return Some((head, tick));
            }
        }
    }

    None
}

pub(super) fn longest_tag_prefix_at_end(haystack: &str, tag: &str) -> usize {
    let max_len = haystack.len().min(tag.len().saturating_sub(1));
    for candidate_len in (1..=max_len).rev() {
        if let Some((prefix, _)) = tag.split_at_checked(candidate_len)
            && haystack.ends_with(prefix)
        {
            return candidate_len;
        }
    }
    0
}
