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
    if FRAMED {
        if let Some(patch) = cleaned
            .strip_prefix("apply_patch")
            .or_else(|| cleaned.starts_with("*** Begin Patch").then_some(cleaned))
        {
            return framed_patch(patch);
        }
        if let Some(end) = cleaned.find('}')
            && let Some((header, patch)) = cleaned.split_at_checked(end + 1)
            && !patch.trim().is_empty()
            && let Ok(fields) = framed_fields(header)
            && fields.len() == 1
            && let Some(name) = fields.get("name")
            && serde_json::from_str::<String>(name.get()).is_ok_and(|s| s.trim() == "apply_patch")
        {
            return framed_patch(patch);
        }
    }
    if let Ok(call) = parse_candidate::<FRAMED>(cleaned) {
        return call;
    }
    // Literal file contents can include JSON escapes as source text. Avoid
    // decoding them once more just because the model used literal newlines.
    if FRAMED
        && cleaned.contains('\n')
        && cleaned.contains("*** Begin Patch\n")
        && let Some(call) = salvage_freeform_input_envelope::<true>(cleaned)
        && call.name == "apply_patch"
    {
        return Some(call);
    }
    let repaired = repair_llm_json(cleaned);
    if let Ok(call) = parse_candidate::<FRAMED>(&repaired) {
        return call;
    }
    salvage_freeform_input_envelope::<FRAMED>(cleaned).or_else(|| {
        if FRAMED && cleaned.starts_with('{') {
            None
        } else {
            salvage_raw_custom_tool_body(cleaned)
        }
    })
}

/// Walk argument objects and arrays without building another JSON tree.
/// Serde JSON's deserializer bounds recursion. Each set lives for one map.
struct Distinct;

impl<'de> Deserialize<'de> for Distinct {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(Self)
    }
}

impl<'de> serde::de::Visitor<'de> for Distinct {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tool arguments with distinct fields")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self, M::Error> {
        let mut keys = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if keys.len() >= 4096 || !keys.insert(key) {
                return Err(serde::de::Error::custom(
                    "too many or duplicate tool fields",
                ));
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }

    fn visit_seq<S: serde::de::SeqAccess<'de>>(self, mut seq: S) -> Result<Self, S::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
}

/// Read a framed call or its arguments without losing duplicate keys to
/// JSON's last-value-wins object conversion. The transport bounds the bytes.
fn framed_fields(input: &str) -> serde_json::Result<std::collections::BTreeMap<String, &RawValue>> {
    use serde::de::{Error as _, MapAccess, Visitor};
    struct Fields;
    impl<'de> Visitor<'de> for Fields {
        type Value = std::collections::BTreeMap<String, &'de RawValue>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with distinct fields")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut fields = Self::Value::new();
            while let Some((key, value)) = map.next_entry()? {
                if fields.len() >= 4096 || fields.insert(key, value).is_some() {
                    return Err(M::Error::custom("too many or duplicate tool fields"));
                }
            }
            Ok(fields)
        }
    }
    let mut de = serde_json::Deserializer::from_str(input);
    let fields = serde::Deserializer::deserialize_map(&mut de, Fields)?;
    de.end()?;
    Ok(fields)
}

/// Only syntax errors can fall back to literal source recovery. Reject an
/// ambiguous but well-formed call as a unit, including after JSON repair.
fn parse_candidate<const FRAMED: bool>(
    candidate: &str,
) -> serde_json::Result<Option<ParsedToolCall>> {
    // Serde can deserialize a positional array into a struct. Only objects
    // name a tool here. Never salvage the array as raw JavaScript either.
    if FRAMED && candidate.starts_with('[') {
        return Ok(None);
    }
    if !FRAMED || !candidate.starts_with('{') {
        return Ok(decode_envelope::<false>(serde_json::from_str(candidate)?));
    }
    let fields = match framed_fields(candidate) {
        Ok(fields) => fields,
        Err(error) if error.is_data() => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(name) = fields
        .get("name")
        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
    else {
        return Ok(None);
    };
    let arguments = fields.get("arguments").copied();
    let input = fields.get("input").copied();
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "name" | "arguments" | "input" | "id" | "call_id" | "tool_call_id"
        )
    }) || (arguments.is_some() && input.is_some())
        || arguments.or(input).is_some_and(|raw| raw.get() == "null")
    {
        return Ok(None);
    }
    // Validate after decoding so a JSON object inside a string and an
    // ordinary object have exactly the same duplicate-key policy.
    let call = decode_envelope::<true>(RawToolCallEnvelope {
        name,
        arguments,
        input,
    });
    Ok(call.filter(|call| {
        call.is_raw_input
            || (call.arguments.starts_with('{')
                && serde_json::from_str::<Distinct>(&call.arguments).is_ok())
    }))
}

/// A Grok Bot transcript can be partial. Require complete V4A framing
/// before normalization, which can otherwise supply a missing end marker.
#[must_use]
pub fn normalize_framed_apply_patch(text: &str) -> Option<String> {
    let text = strip_optional_code_fence(text);
    let decoded;
    let text = if !text.contains('\n') && text.starts_with("*** Begin Patch\\n") {
        decoded = unescape_lenient_json_string(text);
        decoded.as_str()
    } else {
        text
    };
    // A marker in an added line is file content. A second unprefixed
    // marker is a second frame, which normalization would otherwise join.
    let mut lines = text.lines().map(str::trim_end);
    if lines.next() != Some("*** Begin Patch")
        || lines.next_back() != Some("*** End Patch")
        || lines.any(|line| matches!(line, "*** Begin Patch" | "*** End Patch"))
    {
        return None;
    }
    let arguments = normalize_apply_patch_text(text);
    validate_apply_patch_preflight(&arguments).ok()?;
    Some(arguments)
}

fn framed_patch(text: &str) -> Option<ParsedToolCall> {
    Some(ParsedToolCall {
        name: "apply_patch".to_owned(),
        arguments: normalize_framed_apply_patch(text)?,
        is_raw_input: true,
    })
}

/// The JSON object belongs to the function's schema. Only the driver
/// knows whether to extract a literal patch from it for a custom tool.
fn framed_patch_envelope(raw: &RawValue) -> Option<ParsedToolCall> {
    let arguments = if raw.get().starts_with('"') {
        let decoded = serde_json::from_str::<String>(raw.get()).ok()?;
        let text = decoded.trim();
        if !text.starts_with('{') {
            return framed_patch(text);
        }
        text.to_owned()
    } else {
        raw.get().to_owned()
    };
    Some(ParsedToolCall {
        name: "apply_patch".to_owned(),
        arguments,
        is_raw_input: false,
    })
}

fn decode_envelope<const FRAMED: bool>(
    envelope: RawToolCallEnvelope<'_>,
) -> Option<ParsedToolCall> {
    let name = envelope.name.trim().to_owned();
    if FRAMED
        && name == "apply_patch"
        && let Some(raw) = envelope.arguments.or(envelope.input)
    {
        return framed_patch_envelope(raw);
    }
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

    // A private Grok Bot can put a *literal* multiline patch (including quotes
    // and backslashes from the file) inside a single JSON string field. The
    // nonce, sole field and complete V4A framing must all agree. Never repair
    // a missing end marker or decode the source code as JSON a second time.
    if FRAMED && name == "apply_patch" && without_trailing_comma.starts_with('{') {
        let object = without_trailing_comma
            .strip_prefix('{')?
            .strip_suffix('}')?
            .trim();
        let (key, value) = object.split_once(':')?;
        if !matches!(
            key.trim(),
            "\"patch\"" | "\"input\"" | "\"diff\"" | "\"content\""
        ) {
            return None;
        }
        let raw = value.trim().strip_prefix('"')?.strip_suffix('"')?.trim();
        let patch = if raw.contains('\n') {
            raw.replace("\r\n", "\n")
        } else {
            unescape_lenient_json_string(raw)
        };
        return framed_patch(&patch);
    }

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

    if FRAMED && name == "apply_patch" {
        return if raw_body.contains('\n') {
            framed_patch(raw_body)
        } else {
            framed_patch(&unescape_lenient_json_string(raw_body))
        };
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

/// Closes the outer envelope of a buffered call when the stream stopped right after the
/// arguments value had already closed on the wire.
///
/// Anything cut deeper than the envelope (inside a string, a number, or the arguments
/// object itself) returns `None`. Appending delimiters there would change the value the
/// model wrote — `"limit": 1` cut from `10` parses fine and dispatches the wrong call —
/// so those bodies keep aborting.
fn close_truncated_envelope(input: &str) -> Option<String> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for ch in input.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    if in_string || depth != 1 {
        return None;
    }
    let mut closed = String::with_capacity(input.len() + 1);
    closed.push_str(input);
    closed.push('}');
    Some(closed)
}

/// Recovers a buffered call whose envelope lost its closing brace when the upstream stream
/// ended, but whose arguments object had already closed on the wire.
///
/// The envelope must carry an `arguments` or `input` value: a body cut before the model
/// wrote any arguments is not a call. Truncated raw bodies (`exec` JavaScript,
/// `apply_patch`) are never recovered here: half a script or half a patch must not
/// execute, so those keep aborting the turn.
pub(super) fn salvage_truncated_buffered_call(
    raw_body: &str,
    expected_name: &str,
) -> Option<ParsedToolCall> {
    let cleaned = strip_optional_code_fence(raw_body);
    if !cleaned.trim_start().starts_with('{') {
        return None;
    }
    let closed = close_truncated_envelope(cleaned)?;
    let repaired = repair_llm_json(&closed);
    for candidate in [closed.as_str(), repaired.as_str()] {
        let Ok(fields) = framed_fields(candidate) else {
            continue;
        };
        if !fields.contains_key("arguments") && !fields.contains_key("input") {
            continue;
        }
        let Ok(Some(call)) = parse_candidate::<false>(candidate) else {
            continue;
        };
        if call.name != expected_name || call.is_raw_input {
            continue;
        }
        if call.arguments.starts_with('{')
            && serde_json::from_str::<Distinct>(&call.arguments).is_ok()
        {
            return Some(call);
        }
    }
    None
}
