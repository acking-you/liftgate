use std::hash::{DefaultHasher, Hash, Hasher};

use super::*;
use liftgate_provider_activity::{Activity, Report, project};
use liftgate_provider_stateful::adapters::HostedWebActivity;

// ============================================================================
// 3. Google Gemini API (/v1beta/models/{model}:streamGenerateContent?alt=sse)
// ============================================================================

/// Gemini `enum` only accepts strings on `STRING` schemas: keep string enums (dropping `null`
/// members as `nullable`), turn a string `const` into a one-member enum, and drop the rest
/// (`enum: [true]`, numeric enums) so the declaration is not rejected with `400`.
fn gemini_enum_values(v: &Value, declared_type: Option<&Value>) -> Option<(Vec<Value>, bool)> {
    // `type` may be a JSON Schema union such as `["integer", "null"]`; Gemini keeps its first
    // non-null member (see the `type` arm of `sanitize_gemini_schema`).
    let primary_type = match declared_type {
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null"),
        Some(t) => t.as_str(),
        None => None,
    };
    if primary_type.is_some_and(|t| t != "string") {
        return None;
    }
    let members: Vec<&Value> = match v {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    let nullable = members.iter().any(|m| m.is_null());
    let mut strings = Vec::with_capacity(members.len());
    for m in members {
        match m {
            Value::String(_) => strings.push(m.clone()),
            Value::Null => {}
            _ => return None,
        }
    }
    (!strings.is_empty()).then_some((strings, nullable))
}

fn sanitize_gemini_schema(raw: &Value) -> Value {
    match raw {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "$schema"
                        | "additionalProperties"
                        | "$defs"
                        | "definitions"
                        | "$id"
                        | "default"
                        | "examples"
                        | "strict"
                ) {
                    continue;
                }
                if matches!(k.as_str(), "enum" | "const") {
                    if k == "const" && map.contains_key("enum") {
                        continue;
                    }
                    if let Some((values, nullable)) = gemini_enum_values(v, map.get("type")) {
                        out.insert("enum".to_owned(), Value::Array(values));
                        if !map.contains_key("type") {
                            out.insert("type".to_owned(), Value::String("string".to_owned()));
                        }
                        if nullable {
                            out.insert("nullable".to_owned(), Value::Bool(true));
                        }
                    }
                    continue;
                }
                if k == "properties"
                    && let Value::Object(props) = v
                {
                    let mut clean_props = Map::new();
                    for (pk, pv) in props {
                        clean_props.insert(pk.clone(), sanitize_gemini_schema(pv));
                    }
                    out.insert(k.clone(), Value::Object(clean_props));
                    continue;
                }
                if k == "type"
                    && let Value::Array(types) = v
                {
                    let mut non_null: Option<&str> = None;
                    let mut nullable = false;
                    for item in types {
                        if let Some(s) = item.as_str() {
                            if s == "null" {
                                nullable = true;
                            } else if non_null.is_none() {
                                non_null = Some(s);
                            }
                        }
                    }
                    if let Some(primary) = non_null {
                        out.insert("type".to_owned(), Value::String(primary.to_owned()));
                    }
                    if nullable {
                        out.insert("nullable".to_owned(), Value::Bool(true));
                    }
                    continue;
                }
                out.insert(k.clone(), sanitize_gemini_schema(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

/// Whether a Gemini model accepts built-in tools (`googleSearch`) next to
/// `functionDeclarations` ("tool context circulation"), documented for Gemini 3 and 4 only.
pub fn gemini_supports_tool_combination(model: &str) -> bool {
    gemini_major_version(model).is_some_and(|major| major >= 3)
}

fn gemini_major_version(model: &str) -> Option<u32> {
    let clean = model.trim();
    let slug = clean
        .trim_start_matches("models/")
        .strip_prefix("gemini-")?;
    let digits = slug.len()
        - slug
            .trim_start_matches(|ch: char| ch.is_ascii_digit())
            .len();
    slug.get(..digits)?.parse().ok()
}

pub(super) fn build_google_gemini_request(
    input: &NativeDriverInput,
) -> Result<(HttpRequestSpec, PreparedWireMetrics), PlatformApiError> {
    let base = input
        .endpoint
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/v1beta")
        .trim_end_matches("/v1");
    let model_clean = input
        .model
        .trim()
        .strip_prefix("models/")
        .unwrap_or(input.model.trim());
    let url = format!("{base}/v1beta/models/{model_clean}:streamGenerateContent?alt=sse");

    let mut call_names_by_id: HashMap<&str, &str> = HashMap::new();
    for msg in &input.messages {
        for part in &msg.parts {
            if let CanonicalPart::ToolCall { call_id, name, .. } = part {
                call_names_by_id.insert(call_id.as_str(), name.as_str());
            }
        }
    }

    let mut contents: Vec<(&'static str, Vec<Value>)> = Vec::new();
    let push_part =
        |role: &'static str, part: Value, list: &mut Vec<(&'static str, Vec<Value>)>| {
            if let Some((last_role, last_parts)) = list.last_mut()
                && *last_role == role
                // A new user prompt after function results starts a new Gemini turn.
                && !(role == "user" && part.get("text").is_some()
                    && last_parts.first().is_some_and(|p| p.get("functionResponse").is_some()))
            {
                last_parts.push(part);
            } else {
                list.push((role, vec![part]));
            }
        };

    for (role, parts) in turns_with_results_first(&input.messages) {
        let role = match role {
            CanonicalRole::User => "user",
            CanonicalRole::Assistant => "model",
        };
        for part in parts {
            match part.as_ref() {
                CanonicalPart::Text(t) => {
                    if !t.is_empty() {
                        push_part(role, json!({ "text": t }), &mut contents);
                    }
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } => {
                    push_part(
                        "user",
                        json!({
                            "inlineData": {
                                "mimeType": media_type,
                                "data": data,
                            }
                        }),
                        &mut contents,
                    );
                }
                CanonicalPart::Reasoning(_)
                | CanonicalPart::SignedThinking { .. }
                | CanonicalPart::RedactedThinking { .. } => {}
                CanonicalPart::ToolCall {
                    call_id,
                    name,
                    arguments,
                    is_custom,
                } => {
                    let args_obj = if *is_custom {
                        resolve_custom_tool_history_args(name, arguments, &input.tools)
                    } else {
                        serde_json::from_str::<Value>(arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({ "input": arguments }))
                    };
                    let mut part_obj = json!({
                        "functionCall": {
                            "name": name,
                            "args": args_obj,
                        }
                    });
                    if let Some(sig) = input.thought_signatures.get(call_id)
                        && !sig.is_empty()
                        && let Some(m) = part_obj.as_object_mut()
                    {
                        m.insert("thoughtSignature".to_owned(), Value::String(sig.clone()));
                    }
                    push_part("model", part_obj, &mut contents);
                }
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    let fn_name = call_names_by_id
                        .get(call_id.as_str())
                        .copied()
                        .unwrap_or("tool");
                    push_part(
                        "user",
                        json!({
                            "functionResponse": {
                                "name": fn_name,
                                "response": {
                                    "result": output,
                                    "is_error": is_error,
                                }
                            }
                        }),
                        &mut contents,
                    );
                }
            }
        }
    }

    // A restarted gateway or an imported harness transcript may have no native signature.
    // Gemini documents a placeholder for reconstructed history. Only the first call of a
    // parallel batch requires it; real signatures stay on the exact parts that carried them.
    if gemini_major_version(model_clean).is_some_and(|major| major >= 3) {
        for (_, parts) in &mut contents {
            if let Some(first_call) = parts.iter_mut().find(|p| p.get("functionCall").is_some())
                && first_call.get("thoughtSignature").is_none()
            {
                first_call["thoughtSignature"] = json!("context_engineering_is_the_way_to_go");
            }
        }
    }
    let contents_json: Vec<Value> = contents
        .into_iter()
        .map(|(role, parts)| json!({ "role": role, "parts": parts }))
        .collect();

    let mut body = Map::new();
    body.insert("contents".to_owned(), Value::Array(contents_json));

    let joined_sys = input
        .system_blocks
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !joined_sys.is_empty() {
        body.insert(
            "systemInstruction".to_owned(),
            json!({
                "parts": [{ "text": joined_sys }]
            }),
        );
    }

    let mut tools = Vec::new();
    let combine = input.tools.is_empty() || gemini_supports_tool_combination(model_clean);
    if combine && input.enable_native_web_search {
        tools.push(json!({"googleSearch":{}}));
    }
    if combine && input.enable_native_web_fetch {
        tools.push(json!({"urlContext":{}}));
    }
    if !input.tools.is_empty() {
        let decls: Vec<Value> = input
            .tools
            .iter()
            .map(|t| {
                let mut d = json!({
                    "name": t.name,
                    "parameters": sanitize_gemini_schema(&t.input_schema),
                });
                if let Some(ref desc) = t.description
                    && let Some(m) = d.as_object_mut()
                {
                    m.insert("description".to_owned(), Value::String(desc.clone()));
                }
                d
            })
            .collect();
        if let Some(rules) = input
            .tool_constraints
            .as_deref()
            .filter(|r| r.requires_call())
        {
            let mut config = json!({"mode":"ANY"});
            if let Some(name) = rules.named() {
                config["allowedFunctionNames"] = json!([name]);
            }
            body.insert(
                "toolConfig".to_owned(),
                json!({"functionCallingConfig":config}),
            );
        } else if !tools.is_empty() {
            body.insert(
                "toolConfig".to_owned(),
                json!({"includeServerSideToolInvocations":true}),
            );
        }
        tools.push(json!({"functionDeclarations":decls}));
    }
    if !tools.is_empty() {
        body.insert("tools".to_owned(), Value::Array(tools));
    }

    let mut gen_cfg = Map::new();
    if let Some(max_tok) = input.max_output_tokens {
        gen_cfg.insert("maxOutputTokens".to_owned(), Value::Number(max_tok.into()));
    }
    if let Some(mut thinking_cfg) = build_gemini_thinking_config(model_clean, input.effort) {
        if input.thinking_disabled {
            thinking_cfg = json!({"includeThoughts":false});
            if model_clean
                .trim_start_matches("models/")
                .starts_with("gemini-2.5-flash")
            {
                thinking_cfg["thinkingBudget"] = json!(0);
            }
        }
        gen_cfg.insert("thinkingConfig".to_owned(), thinking_cfg);
    }
    if !gen_cfg.is_empty() {
        body.insert("generationConfig".to_owned(), Value::Object(gen_cfg));
    }

    let raw_bytes =
        serde_json::to_vec(&Value::Object(body)).map_err(|e| PlatformApiError::Protocol {
            message: format!("failed encoding Google Gemini payload: {e}"),
        })?;
    let wire_len = raw_bytes.len();

    let mut headers = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Accept".to_owned(), "text/event-stream".to_owned()),
    ];
    if let Some(ref key) = input.api_key
        && !key.trim().is_empty()
    {
        headers.push(("x-goog-api-key".to_owned(), key.trim().to_owned()));
    }

    Ok((
        HttpRequestSpec {
            method: "POST",
            url,
            headers,
            body: Some(Bytes::from(raw_bytes)),
            proxy: input.proxy.clone(),
            force_direct_proxy: input.force_direct_proxy,
            connect_timeout: input.connect_timeout,
            total_timeout: input.total_timeout,
        },
        PreparedWireMetrics {
            wire_body_bytes: wire_len,
            cache_breakpoints_aligned: 0,
            thinking_budget: None,
        },
    ))
}

fn single_non_summary_key<'a>(keys: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut filtered = keys.filter(|&k| k != "toolSummary");
    let first = filtered.next()?;
    filtered.next().is_none().then_some(first)
}

pub(super) fn resolve_custom_tool_history_args(
    name: &str,
    arguments: &str,
    wire_tools: &[NativeWireTool],
) -> Value {
    if let Some(wt) = wire_tools.iter().find(|t| t.name == name) {
        if let Some(req_arr) = wt.input_schema.get("required").and_then(Value::as_array)
            && let Some(single_key) =
                single_non_summary_key(req_arr.iter().filter_map(Value::as_str))
        {
            return json!({ single_key: arguments });
        }
        if let Some(props) = wt.input_schema.get("properties").and_then(Value::as_object) {
            if let Some(single_key) = single_non_summary_key(props.keys().map(String::as_str)) {
                return json!({ single_key: arguments });
            }
            if props.len() > 1
                && let Ok(parsed) = serde_json::from_str::<Value>(arguments)
                && parsed.is_object()
            {
                return parsed;
            }
        }
    }
    let fallback_key = if name == "apply_patch" {
        "patch"
    } else if matches!(name, "exec" | "execute" | "codemode") || name.ends_with(".exec") {
        "code"
    } else {
        "input"
    };
    json!({ fallback_key: arguments })
}

/// Keep the Codex selector in sync with the distinct budgets / levels below.
#[must_use]
pub fn gemini_reasoning_levels(model: &str) -> &'static [&'static str] {
    if build_gemini_thinking_config(model, None).is_none() {
        return &[];
    }
    let lower = model.trim().to_ascii_lowercase();
    if lower
        .trim_start_matches("models/")
        .starts_with("gemini-3-pro")
    {
        &["low", "high"]
    } else {
        &["low", "medium", "high"]
    }
}

/// Builds Google Gemini `generationConfig.thinkingConfig` for thinking-capable models.
///
/// Always sets `"includeThoughts": true` on Gemini 2.5+ / 3+ / 4+ chat models even when `effort`
/// is `None` so `:streamGenerateContent?alt=sse` flushes `HTTP 200 OK` and streams thought chunks
/// immediately instead of buffering the entire reasoning chain silently before first byte.
#[must_use]
pub fn build_gemini_thinking_config(
    model_clean: &str,
    effort: Option<ReasoningEffort>,
) -> Option<Value> {
    let lower = model_clean.trim().to_ascii_lowercase();
    let slug = lower.strip_prefix("models/").unwrap_or(&lower);
    if slug.contains("-image")
        || slug.contains("-tts")
        || slug.contains("embedding")
        || slug.starts_with("imagen")
        || slug.starts_with("veo")
        || slug.starts_with("aqa")
    {
        return None;
    }
    let after_gemini = slug.strip_prefix("gemini-")?;
    if after_gemini.starts_with("2.5-") || after_gemini == "2.5" {
        let mut cfg = Map::new();
        cfg.insert("includeThoughts".to_owned(), Value::Bool(true));
        if let Some(eff) = effort {
            let budget: u64 = match eff {
                ReasoningEffort::Off | ReasoningEffort::Minimal | ReasoningEffort::Low => 2_048,
                ReasoningEffort::Medium => 8_192,
                ReasoningEffort::High
                | ReasoningEffort::XHigh
                | ReasoningEffort::Max
                | ReasoningEffort::Ultra
                | ReasoningEffort::Persistent => 24_576,
            };
            cfg.insert("thinkingBudget".to_owned(), Value::Number(budget.into()));
        }
        return Some(Value::Object(cfg));
    }
    let major = gemini_major_version(slug)?;
    if major < 3 {
        return None;
    }
    let mut cfg = Map::new();
    cfg.insert("includeThoughts".to_owned(), Value::Bool(true));
    if let Some(eff) = effort {
        let is_legacy_3_pro = after_gemini.starts_with("3-pro");
        let level = match eff {
            ReasoningEffort::Off | ReasoningEffort::Minimal | ReasoningEffort::Low => "LOW",
            ReasoningEffort::Medium if is_legacy_3_pro => "HIGH",
            ReasoningEffort::Medium => "MEDIUM",
            ReasoningEffort::High
            | ReasoningEffort::XHigh
            | ReasoningEffort::Max
            | ReasoningEffort::Ultra
            | ReasoningEffort::Persistent => "HIGH",
        };
        cfg.insert("thinkingLevel".to_owned(), Value::String(level.to_owned()));
    }
    Some(Value::Object(cfg))
}

// Google can report search evidence only in its final grounding metadata. A required
// search helper must withhold its answer until that evidence is available.
#[derive(Default)]
struct PendingSearchAnswer {
    parts: Vec<(bool, String)>,
    bytes: usize,
    sources: Vec<(String, String)>,
}

impl PendingSearchAnswer {
    fn push(&mut self, thought: bool, text: &str) -> Result<(), PlatformApiError> {
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > crate::sse::MAX_SSE_FRAME_BYTES || self.parts.len() >= 4096 {
            return Err(PlatformApiError::Protocol {
                message:
                    "Gemini answer exceeded its buffer while awaiting required search evidence"
                        .to_owned(),
            });
        }
        if let Some((prev, chunk)) = self.parts.last_mut()
            && *prev == thought
        {
            chunk.push_str(text);
        } else {
            self.parts.push((thought, text.to_owned()));
        }
        Ok(())
    }

    fn record_sources(&mut self, chunks: &[Value]) {
        for chunk in chunks {
            if self.sources.len() >= 32 {
                break;
            }
            let Some(uri) = chunk.pointer("/web/uri").and_then(Value::as_str) else {
                continue;
            };
            if uri.len() > 4096
                || !(uri.starts_with("https://") || uri.starts_with("http://"))
                || uri.chars().any(|c| c.is_control() || c.is_whitespace())
                || self.sources.iter().any(|(_, old)| old == uri)
            {
                continue;
            }
            let title: String = chunk
                .pointer("/web/title")
                .and_then(Value::as_str)
                .unwrap_or("Source")
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '[' | ']' | '\\'))
                .take(256)
                .collect();
            self.sources.push((title, uri.to_owned()));
        }
    }

    async fn emit(self, tx: &mpsc::Sender<Result<NativeStreamEvent, PlatformApiError>>) {
        use std::fmt::Write as _;
        let cited: std::collections::HashSet<_> = self
            .parts
            .iter()
            .filter(|(thought, _)| !thought)
            .flat_map(|(_, text)| liftgate_types::canonical::extract_markdown_links(text))
            .map(|link| link.url)
            .collect();
        let mut sources = String::new();
        for (title, url) in &self.sources {
            if cited.contains(url) {
                continue;
            }
            if sources.is_empty() {
                sources.push_str("\n\nSources:\n");
            }
            let url = url.replace('(', "%28").replace(')', "%29");
            let _ = writeln!(sources, "- [{title}]({url})");
        }
        for (thought, text) in self.parts {
            let _ = tx.send(Ok(gemini_text_event(thought, text))).await;
        }
        if !sources.is_empty() {
            let _ = tx.send(Ok(NativeStreamEvent::TextDelta(sources))).await;
        }
    }
}

fn gemini_text_event(thought: bool, text: String) -> NativeStreamEvent {
    if thought {
        NativeStreamEvent::ReasoningDelta(text)
    } else {
        NativeStreamEvent::TextDelta(text)
    }
}

/// Keep query text readable without retaining the whole upstream array.
fn search_queries(queries: &[Value]) -> Option<String> {
    let mut joined = String::new();
    for query in queries
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        if !joined.is_empty() {
            joined.push_str(" | ");
        }
        joined.push_str(&liftgate_provider_activity::bounded(query));
        if joined.len() >= 16 * 1024 {
            return Some(liftgate_provider_activity::bounded(&joined));
        }
    }
    (!joined.is_empty()).then_some(joined)
}

pub(super) async fn decode_gemini_sse(
    rx: &mut mpsc::Receiver<Result<SseFrame, PlatformApiError>>,
    tx: &mpsc::Sender<Result<NativeStreamEvent, PlatformApiError>>,
    require_search: bool,
) -> Result<(), PlatformApiError> {
    let mut pending_answer = require_search.then(PendingSearchAnswer::default);
    let mut call_seq: u32 = 0;
    let mut saw_tool_call = false;
    let mut terminal_stop_reason: Option<String> = None;
    let mut latest_usage: Option<AcpUsage> = None;
    // Without tool context circulation, Google reports search only in grounding metadata.
    // Hold its latest summary until completion so a streamed toolCall is never counted twice.
    let mut grounding_queries = None;
    let mut saw_search = false;
    let mut searches = Vec::<u64>::new();
    let mut sources = None;
    let mut code_seq = 0_u64;
    // Gemini may restart call numbering on each HTTP step of the same turn.
    let step = NEXT_GEMINI_CALL_SEQ.fetch_add(1, Ordering::Relaxed);
    // URL Context metadata likewise describes the whole answer: `(url, retrieved)`.
    let mut url_reads: Vec<(String, bool)> = Vec::new();
    const MAX_URL_READS: usize = 64;

    while let Some(frame_res) = rx.recv().await {
        let frame = frame_res?;
        let data = frame.data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            if terminal_stop_reason.is_none() && (saw_tool_call || latest_usage.is_some()) {
                terminal_stop_reason = Some(
                    if saw_tool_call {
                        "tool_use"
                    } else {
                        "end_turn"
                    }
                    .to_owned(),
                );
            }
            continue;
        }
        let val = serde_json::from_str::<Value>(data).map_err(|e| PlatformApiError::Protocol {
            message: format!("malformed Gemini SSE JSON frame: {e}"),
        })?;
        if let Some(err_obj) = val.get("error") {
            let code = err_obj.get("code").and_then(Value::as_u64).unwrap_or(500);
            let msg = err_obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Gemini stream error")
                .to_owned();
            if code == 429 {
                return Err(PlatformApiError::RateLimited {
                    status: 429,
                    retry_after_ms: None,
                    message: msg,
                });
            }
            return Err(PlatformApiError::UpstreamServer {
                status: u16::try_from(code).unwrap_or(500),
                message: msg,
            });
        }

        if let Some(cand) = val
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if !saw_search
                && let Some(queries) = cand
                    .pointer("/groundingMetadata/webSearchQueries")
                    .and_then(Value::as_array)
                    .and_then(|q| search_queries(q))
            {
                grounding_queries = Some(queries);
            }
            if let Some(chunks) = cand.pointer("/groundingMetadata/groundingChunks") {
                if let Some(answer) = pending_answer.as_mut()
                    && let Some(chunks) = chunks.as_array()
                {
                    answer.record_sources(chunks);
                }
                if let Some(projected) = project(chunks) {
                    sources = Some(projected);
                }
            }
            if let Some(metadata) = cand
                .pointer("/urlContextMetadata/urlMetadata")
                .and_then(Value::as_array)
            {
                for entry in metadata {
                    let Some(url) = entry.get("retrievedUrl").and_then(Value::as_str) else {
                        continue;
                    };
                    let retrieved = match entry.get("urlRetrievalStatus").and_then(Value::as_str) {
                        Some("URL_RETRIEVAL_STATUS_SUCCESS") => true,
                        Some(
                            "URL_RETRIEVAL_STATUS_ERROR"
                            | "URL_RETRIEVAL_STATUS_UNSAFE"
                            | "URL_RETRIEVAL_STATUS_PAYWALL",
                        ) => false,
                        _ => continue,
                    };
                    if let Some(read) = url_reads.iter_mut().find(|(u, _)| u == url) {
                        read.1 = retrieved;
                    } else if url_reads.len() < MAX_URL_READS {
                        url_reads.push((url.to_owned(), retrieved));
                    }
                }
            }
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    let is_thought = part
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(text) = part.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        if let Some(waiting) = pending_answer.as_mut() {
                            waiting.push(is_thought, text)?;
                        } else {
                            let _ = tx
                                .send(Ok(gemini_text_event(is_thought, text.to_owned())))
                                .await;
                        }
                    }
                    // Server-side built-in tool invocations (`includeServerSideToolInvocations`):
                    // surface hosted Google Search queries; the gateway never executes them.
                    if let Some(tc) = part.get("toolCall")
                        && tc
                            .get("toolType")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t.starts_with("GOOGLE_SEARCH"))
                    {
                        // Search evidence is independent of the optional activity budget.
                        // Keep only hashes of upstream ids. Identical anonymous notifications
                        // have no distinct identity beyond their query list.
                        saw_search = true;
                        if searches.len() < 128 {
                            let query = tc
                                .pointer("/args/queries")
                                .and_then(Value::as_array)
                                .and_then(|q| search_queries(q));
                            let mut key = DefaultHasher::new();
                            let id = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            id.hash(&mut key);
                            if id.is_none() {
                                query.hash(&mut key);
                            }
                            let key = key.finish();
                            if !searches.contains(&key) {
                                let id = format!("gemini-{step}-search-{}", searches.len());
                                searches.push(key);
                                let event = NativeStreamEvent::HostedWeb(
                                    HostedWebActivity::Search { id, query },
                                    Report::Pending,
                                );
                                let _ = tx.send(Ok(event)).await;
                            }
                        }
                    }
                    if let Some(code) = part.get("executableCode") {
                        code_seq = code_seq.saturating_add(1);
                        let tool = Activity::new(
                            &format!("gemini-{step}-code-{code_seq}"),
                            "code_execution",
                            project(code),
                            Report::Pending,
                        );
                        let _ = tx.send(Ok(NativeStreamEvent::ProviderTool(tool))).await;
                    }
                    if let Some(result) = part.get("codeExecutionResult") {
                        let failed = result
                            .get("outcome")
                            .and_then(Value::as_str)
                            .is_some_and(|v| v != "OUTCOME_OK");
                        let report = Report::finished(failed, project(result));
                        let tool =
                            Activity::update(&format!("gemini-{step}-code-{code_seq}"), report);
                        let _ = tx.send(Ok(NativeStreamEvent::ProviderTool(tool))).await;
                    }
                    if let Some(fc) = part.get("functionCall") {
                        if require_search {
                            return Err(PlatformApiError::Protocol {
                                message:
                                    "Gemini requested a client tool in a hosted-only search turn"
                                        .to_owned(),
                            });
                        }
                        call_seq += 1;
                        saw_tool_call = true;
                        let call_id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                let global_seq =
                                    NEXT_GEMINI_CALL_SEQ.fetch_add(1, Ordering::Relaxed);
                                format!("call_gem_{global_seq}_{call_seq}")
                            });
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let args_json = fc
                            .get("args")
                            .map(Value::to_string)
                            .unwrap_or_else(|| "{}".to_owned());
                        let sig = part
                            .get("thoughtSignature")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let _ = tx
                            .send(Ok(NativeStreamEvent::ToolCall {
                                id: call_id,
                                name,
                                arguments_json: args_json,
                                is_custom: false,
                                thought_signature: sig,
                            }))
                            .await;
                    }
                }
            }
            if let Some(fr) = cand.get("finishReason").and_then(Value::as_str)
                && !fr.is_empty()
            {
                // An early stop keeps its reason even after a function call, as on the OpenAI codec.
                let mapped = match fr {
                    "MAX_TOKENS" => "max_tokens",
                    "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII"
                    | "IMAGE_SAFETY" => CONTENT_FILTER_STOP_REASON,
                    _ if saw_tool_call => "tool_use",
                    _ => "end_turn",
                };
                terminal_stop_reason = Some(mapped.to_owned());
            }
        }

        if let Some(um) = val.get("usageMetadata") {
            let prompt = um
                .get("promptTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let candidates = um
                .get("candidatesTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let thoughts = um
                .get("thoughtsTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cached = um
                .get("cachedContentTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let uncached_prompt = prompt.saturating_sub(cached);
            let combined_output = candidates.saturating_add(thoughts);
            let total = um
                .get("totalTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| prompt.saturating_add(combined_output));
            latest_usage = Some(AcpUsage {
                total_tokens: total,
                input_tokens: uncached_prompt,
                output_tokens: combined_output,
                thought_tokens: thoughts,
                cached_read_tokens: cached,
                cached_write_tokens: 0,
            });
        }
    }

    let Some(stop_reason) = terminal_stop_reason else {
        return Err(PlatformApiError::Protocol {
            message: "Gemini SSE stream ended before terminal finishReason".to_owned(),
        });
    };
    // Grounding sources describe the whole answer. Do not attribute all of them to
    // every search when Gemini made several separate calls.
    for index in 0..searches.len() {
        let id = format!("gemini-{step}-search-{index}");
        let output = if searches.len() == 1 {
            sources.take()
        } else {
            None
        };
        let event = Activity::update(&id, Report::Completed(output));
        let _ = tx.send(Ok(NativeStreamEvent::ProviderTool(event))).await;
    }
    let search_event = |query: String, sources| {
        NativeStreamEvent::HostedWeb(
            HostedWebActivity::Search {
                id: String::new(),
                query: (!query.is_empty()).then_some(query),
            },
            Report::Completed(sources),
        )
    };
    if let Some(answer) = pending_answer {
        if !saw_search && grounding_queries.is_none() && answer.sources.is_empty() {
            return Err(PlatformApiError::Protocol {
                message: "Gemini completed without evidence of the required Google Search"
                    .to_owned(),
            });
        }
        if !saw_search {
            let query = grounding_queries.take().unwrap_or_default();
            let _ = tx.send(Ok(search_event(query, sources.take()))).await;
        }
        answer.emit(tx).await;
    }
    let grounding_query = grounding_queries.filter(|_| !saw_search);
    if !saw_tool_call && (grounding_query.is_some() || !url_reads.is_empty()) {
        let _ = tx.send(Ok(NativeStreamEvent::AnswerComplete)).await;
    }
    if let Some(query) = grounding_query {
        let _ = tx.send(Ok(search_event(query, sources.take()))).await;
    }
    for (url, retrieved) in url_reads {
        let event = if retrieved {
            NativeStreamEvent::HostedWeb(
                HostedWebActivity::Fetch {
                    id: String::new(),
                    url,
                    pattern: None,
                },
                Report::Completed(None),
            )
        } else {
            NativeStreamEvent::HostedFetchResult {
                id: String::new(),
                url,
                content: json!({"type": "web_fetch_tool_result_error", "error_code": "url_not_accessible"}),
            }
        };
        let _ = tx.send(Ok(event)).await;
    }

    if let Some(u) = latest_usage {
        let _ = tx.send(Ok(NativeStreamEvent::Usage(u))).await;
    }
    let _ = tx
        .send(Ok(NativeStreamEvent::Completed { stop_reason }))
        .await;
    Ok(())
}
