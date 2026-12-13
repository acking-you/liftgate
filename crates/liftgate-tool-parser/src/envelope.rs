use super::*;

pub(super) fn parse_tool_call_body<const FRAMED: bool>(raw_body: &str) -> Option<ParsedToolCall> {
    let cleaned = strip_optional_code_fence(raw_body);
    // A nonce already delimits the payload. For multi-line Code Mode calls
    // keep JavaScript literal, including embedded Markdown and JSON escapes.
    if FRAMED
        && let Some((header, source)) = cleaned.split_once('\n')
        && header.trim() == "exec"
    {
        let code = strip_optional_code_fence(source);
        return (!code.is_empty()).then(|| ParsedToolCall {
            name: "exec".to_owned(),
            arguments: code.to_owned(),
            is_raw_input: true,
        });
    }
    if let Some(call) = parse_strict_envelope(cleaned) {
        return Some(call);
    }
    let repaired = repair_llm_json(cleaned);
    if let Some(call) = parse_strict_envelope(&repaired) {
        return Some(call);
    }
    salvage_freeform_input_envelope::<FRAMED>(cleaned)
        .or_else(|| salvage_raw_custom_tool_body(cleaned))
}

fn parse_strict_envelope(candidate: &str) -> Option<ParsedToolCall> {
    let envelope: RawToolCallEnvelope<'_> = serde_json::from_str(candidate).ok()?;
    let name = envelope.name.trim().to_owned();
    if name.is_empty() {
        return None;
    }

    if let Some(arg_raw) = envelope.arguments {
        let raw_text = arg_raw.get().trim();
        if raw_text.starts_with('"') {
            let inner_str = serde_json::from_str::<String>(raw_text).ok()?;
            let inner_trimmed = inner_str.trim();
            if inner_trimmed.starts_with('{') {
                if serde_json::from_str::<serde::de::IgnoredAny>(inner_trimmed).is_ok() {
                    if name == "apply_patch"
                        && let Some(unwrapped_patch) = extract_patch_from_json_object(inner_trimmed)
                    {
                        return Some(ParsedToolCall {
                            name,
                            arguments: unwrapped_patch,
                            is_raw_input: true,
                        });
                    }
                    return Some(ParsedToolCall {
                        name,
                        arguments: inner_trimmed.to_owned(),
                        is_raw_input: false,
                    });
                }
                let repaired_inner = repair_llm_json(inner_trimmed);
                if serde_json::from_str::<serde::de::IgnoredAny>(&repaired_inner).is_ok() {
                    if name == "apply_patch"
                        && let Some(unwrapped_patch) =
                            extract_patch_from_json_object(&repaired_inner)
                    {
                        return Some(ParsedToolCall {
                            name,
                            arguments: unwrapped_patch,
                            is_raw_input: true,
                        });
                    }
                    return Some(ParsedToolCall {
                        name,
                        arguments: repaired_inner,
                        is_raw_input: false,
                    });
                }
            }
            let arguments = if name == "apply_patch" {
                normalize_apply_patch_text(&inner_str)
            } else {
                inner_str
            };
            return Some(ParsedToolCall {
                name,
                arguments,
                is_raw_input: true,
            });
        }
        if name == "apply_patch"
            && let Some(unwrapped_patch) = extract_patch_from_json_object(raw_text)
        {
            return Some(ParsedToolCall {
                name,
                arguments: unwrapped_patch,
                is_raw_input: true,
            });
        }
        return Some(ParsedToolCall {
            name,
            arguments: raw_text.to_owned(),
            is_raw_input: false,
        });
    }

    if let Some(input_raw) = envelope.input {
        let raw_text = input_raw.get().trim();
        if raw_text.starts_with('"') {
            let inner_str = serde_json::from_str::<String>(raw_text).ok()?;
            let arguments = if name == "apply_patch" {
                normalize_apply_patch_text(&inner_str)
            } else {
                inner_str
            };
            return Some(ParsedToolCall {
                name,
                arguments,
                is_raw_input: true,
            });
        }
        if name == "apply_patch"
            && let Some(unwrapped_patch) = extract_patch_from_json_object(raw_text)
        {
            return Some(ParsedToolCall {
                name,
                arguments: unwrapped_patch,
                is_raw_input: true,
            });
        }
        return Some(ParsedToolCall {
            name,
            arguments: raw_text.to_owned(),
            is_raw_input: false,
        });
    }

    Some(ParsedToolCall {
        name,
        arguments: "{}".to_owned(),
        is_raw_input: false,
    })
}

/// Repairs common non-RFC-8259 JSON defects emitted by LLMs inside `<agy_tool_call_{nonce}>`:
/// 1. Unescaped backslashes inside string literals (`\.`, `\s`, `\d`, `\$`, `\'`, `\users`, etc.)
/// 2. Raw unescaped ASCII control characters (`\n`, `\r`, `\t`, `0x00..=0x1F`) inside strings
/// 3. Trailing commas immediately preceding `}` or `]` outside strings
fn repair_llm_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let mut chars = input.char_indices().peekable();
    let mut in_string = false;

    while let Some((idx, ch)) = chars.next() {
        if in_string {
            match ch {
                '"' => {
                    in_string = false;
                    out.push('"');
                }
                '\\' => match chars.peek().copied() {
                    Some((_, esc @ ('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't'))) => {
                        let _ = chars.next();
                        out.push('\\');
                        out.push(esc);
                    }
                    Some((u_idx, 'u')) => {
                        let hex_valid = input
                            .as_bytes()
                            .get(u_idx + 1..u_idx + 5)
                            .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit));
                        if hex_valid {
                            let _ = chars.next();
                            out.push_str("\\u");
                        } else {
                            out.push_str("\\\\");
                        }
                    }
                    Some(_) | None => {
                        out.push_str("\\\\");
                    }
                },
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                other => out.push(other),
            }
        } else {
            match ch {
                '"' => {
                    in_string = true;
                    out.push('"');
                }
                ',' => {
                    let trailing = input
                        .get(idx + 1..)
                        .map(str::trim_start)
                        .is_some_and(|rest| rest.starts_with('}') || rest.starts_with(']'));
                    if !trailing {
                        out.push(',');
                    }
                }
                other => out.push(other),
            }
        }
    }

    out
}

/// Salvages freeform string envelopes (`{"name": "apply_patch", "input": "..."}`,
/// `{"name": "exec", "input": "..."}`, or Claude Code Mode `{"name": "REPL", "arguments": {"code": "..."}}`)
/// when the model left unescaped `"` characters inside a multi-line patch or JavaScript body.
fn salvage_freeform_input_envelope<const FRAMED: bool>(cleaned: &str) -> Option<ParsedToolCall> {
    let inner_obj = cleaned.trim().strip_prefix('{')?.strip_suffix('}')?.trim();
    let after_name_key = inner_obj
        .strip_prefix("\"name\"")?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let (raw_name, after_name_val) = take_quoted_json_string(after_name_key)?;
    let name = raw_name.trim().to_owned();
    if name.is_empty() {
        return None;
    }

    let after_comma = after_name_val.trim_start().strip_prefix(',')?.trim_start();
    let (is_arguments_key, after_val_key) =
        if let Some(rest) = after_comma.strip_prefix("\"input\"") {
            (false, rest.trim_start().strip_prefix(':')?.trim_start())
        } else {
            let rest = after_comma.strip_prefix("\"arguments\"")?;
            (true, rest.trim_start().strip_prefix(':')?.trim_start())
        };

    let without_trailing_comma = after_val_key
        .trim_end()
        .strip_suffix(',')
        .unwrap_or(after_val_key)
        .trim_end();

    if is_arguments_key
        // Grok Bot sometimes writes the body of a Code Mode exec directly into
        // the sole "code" value, including JS quotes, regexes and newlines.
        && (name == "REPL" || (FRAMED && name == "exec"))
        && let Some(inner_args) = without_trailing_comma
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
    {
        let inner_args = inner_args.trim();
        let (key, rest) = if let Some(rest) = inner_args.strip_prefix("\"code\"") {
            ("code", rest)
        } else if FRAMED && name == "exec" {
            ("input", inner_args.strip_prefix("\"input\"")?)
        } else {
            return None;
        };
        let code_val = rest.trim_start().strip_prefix(':')?.trim();
        let code_without_comma = code_val.strip_suffix(',').unwrap_or(code_val).trim_end();
        let raw_code = code_without_comma.strip_prefix('"')?.strip_suffix('"')?;
        let trailing_bs = raw_code.bytes().rev().take_while(|&b| b == b'\\').count();
        if trailing_bs % 2 != 0 {
            return None;
        }
        let decoded_code = unescape_lenient_json_string(raw_code);
        let serialized = serde_json::json!({ (key): decoded_code }).to_string();
        return Some(ParsedToolCall {
            name,
            arguments: serialized,
            is_raw_input: false,
        });
    }

    let raw_body = without_trailing_comma
        .strip_prefix('"')?
        .strip_suffix('"')?;
    let trailing_backslashes = raw_body.bytes().rev().take_while(|&b| b == b'\\').count();
    if trailing_backslashes % 2 != 0 {
        return None;
    }

    let decoded = unescape_lenient_json_string(raw_body);
    let arguments = if name == "apply_patch" {
        normalize_apply_patch_text(&decoded)
    } else {
        decoded
    };
    Some(ParsedToolCall {
        name,
        arguments,
        is_raw_input: true,
    })
}

/// Salvages raw custom-tool bodies emitted directly inside `<agy_tool_call_{nonce}>` without a
/// JSON envelope (for example when a model obeys Codex Code Mode `exec`'s upstream prompt hint
/// `"Accepts raw JavaScript source text, not JSON"` literally, or writes a bare `*** Begin Patch`).
fn salvage_raw_custom_tool_body(cleaned: &str) -> Option<ParsedToolCall> {
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        // Handle `{"name": "apply_patch"}\n*** Begin Patch...` hybrid header + bare body.
        if let Some((header_obj, rest)) = trimmed.split_once('}') {
            let candidate_obj = format!("{header_obj}}}");
            if let Ok(env) = serde_json::from_str::<RawToolCallEnvelope<'_>>(&candidate_obj)
                && env.name.trim() == "apply_patch"
                && env.arguments.is_none()
                && env.input.is_none()
            {
                let normalized = normalize_apply_patch_text(rest);
                if normalized.starts_with("*** Begin Patch") {
                    return Some(ParsedToolCall {
                        name: "apply_patch".to_owned(),
                        arguments: normalized,
                        is_raw_input: true,
                    });
                }
            }
        }
        return None;
    }
    if trimmed.starts_with("*** Begin Patch") {
        return Some(ParsedToolCall {
            name: "apply_patch".to_owned(),
            arguments: normalize_apply_patch_text(trimmed),
            is_raw_input: true,
        });
    }
    if let Some(after_label) = trimmed.strip_prefix("apply_patch") {
        let normalized = normalize_apply_patch_text(after_label);
        if normalized.starts_with("*** Begin Patch") {
            return Some(ParsedToolCall {
                name: "apply_patch".to_owned(),
                arguments: normalized,
                is_raw_input: true,
            });
        }
    }
    if looks_like_code_mode_js(trimmed) {
        return Some(ParsedToolCall {
            name: "exec".to_owned(),
            arguments: trimmed.to_owned(),
            is_raw_input: true,
        });
    }
    None
}

fn extract_patch_from_json_object(raw_json_obj: &str) -> Option<String> {
    let val = serde_json::from_str::<serde_json::Value>(raw_json_obj).ok()?;
    let map = val.as_object()?;
    for key in ["input", "patch", "diff", "content"] {
        if let Some(s) = map.get(key).and_then(serde_json::Value::as_str) {
            let normalized = normalize_apply_patch_text(s);
            if normalized.starts_with("*** Begin Patch") {
                return Some(normalized);
            }
        }
    }
    None
}

fn looks_like_code_mode_js(src: &str) -> bool {
    src.starts_with("// @exec:")
        || src.contains("tools.")
        || src.contains("globalThis.tools")
        || src.contains("ALL_TOOLS")
        || src.contains("yield_control(")
        || ((src.contains("await ") || src.starts_with("const ") || src.starts_with("let "))
            && (src.contains("text(")
                || src.contains("store(")
                || src.contains("load(")
                || src.contains("exit(")
                || src.contains("notify(")))
}

pub(super) fn take_quoted_json_string(input: &str) -> Option<(String, &str)> {
    let body = input.strip_prefix('"')?;
    let mut escaped = false;
    for (idx, ch) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            let (raw_inner, with_quote) = body.split_at_checked(idx)?;
            let (_, rest) = with_quote.split_at_checked(1)?;
            return Some((unescape_lenient_json_string(raw_inner), rest));
        }
    }
    None
}
