use std::borrow::Cow;

use super::*;

pub(super) async fn emit_parsed_items(
    req: &NormalizedTurnRequest,
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    let mut items = std::mem::take(&mut state.parsed_buf);
    let ok = emit_parsed_items_inner(&mut items, req, task_guard, state, events_tx, cancel).await;
    state.parsed_buf = items;
    ok
}

async fn emit_parsed_items_inner(
    items: &mut Vec<ParsedStreamItem>,
    req: &NormalizedTurnRequest,
    task_guard: &ActiveTaskGuard,
    state: &mut TurnStreamState,
    events_tx: &mpsc::Sender<TurnEvent>,
    cancel: &CancellationToken,
) -> bool {
    for item in items.drain(..) {
        if state.halted_post_tool_runaway {
            break;
        }
        match item {
            ParsedStreamItem::TextDelta(mut delta) => {
                // 1. After a client tool call or server-side web_fetch in the current step,
                //    suppress all trailing prose AND immediately halt the turn if the model
                //    starts simulating transcript/tool-result boundaries or writing prose
                //    beyond a short parallel-tool bridge.
                if state.emitted_client_tool {
                    state.post_tool_spill_buf.push_str(&delta);
                    let non_ws_chars = state
                        .post_tool_spill_buf
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .count();
                    if contains_runaway_marker(&state.post_tool_spill_buf)
                        || is_malformed_function_call_banner(&state.post_tool_spill_buf)
                        || classify_upstream_error_text(&state.post_tool_spill_buf).is_some()
                        || non_ws_chars > MAX_POST_TOOL_BRIDGE_NON_WS_CHARS
                    {
                        tracing::warn!(
                            non_ws_chars,
                            "detected post-tool hallucination / simulated transcript boundary; halting turn immediately"
                        );
                        if contains_runaway_marker(&state.post_tool_spill_buf)
                            || is_malformed_function_call_banner(&state.post_tool_spill_buf)
                            || classify_upstream_error_text(&state.post_tool_spill_buf).is_some()
                        {
                            state.tainted_session = true;
                        }
                        state.halted_post_tool_runaway = true;
                        break;
                    }
                    continue;
                }

                // 2. Even in a non-tool text turn, guard against mid-response simulated role
                //    switches (`</assistant>\n<user>` or `<client_tool_result`).
                if let Some(cut_idx) = find_inline_runaway_cut(&state.text_accumulator, &delta) {
                    delta.truncate(cut_idx);
                    if !delta.is_empty()
                        && !emit_visible_text_delta(
                            req, task_guard, state, events_tx, delta, cancel,
                        )
                        .await
                    {
                        return false;
                    }
                    if !flush_pending_grounding_text(req, task_guard, state, events_tx, cancel)
                        .await
                    {
                        return false;
                    }
                    tracing::warn!(
                        "detected simulated role/tool-result boundary in assistant text; halting turn immediately"
                    );
                    state.tainted_session = true;
                    state.halted_post_tool_runaway = true;
                    break;
                }

                if !emit_visible_text_delta(req, task_guard, state, events_tx, delta, cancel).await
                {
                    return false;
                }
            }
            ParsedStreamItem::ToolCallStart { name, is_raw_input } => {
                state.commentary_idle_deadline = None;
                state.post_tool_spill_buf.clear();

                let already_seen_name = state
                    .seen_client_tools
                    .iter()
                    .any(|(seen_name, _)| seen_name == &name);
                if already_seen_name {
                    state.active_streaming_tool = Some(StreamingClientToolState {
                        name,
                        call_id: String::new(),
                        is_custom: false,
                        emitted_start: false,
                    });
                    continue;
                }

                if !flush_pending_grounding_text(req, task_guard, state, events_tx, cancel).await {
                    return false;
                }
                state.flush_text_part();
                let matched_spec = req.client_tools.iter().find(|t| t.name == name);
                let is_custom = match matched_spec {
                    Some(spec) => matches!(spec.kind, CanonicalToolKind::Custom { .. }),
                    None => is_raw_input,
                };
                task_guard.record_client_tool(&name);
                let call_id = format!("call_{}", generate_short_nonce());
                state.active_streaming_tool = Some(StreamingClientToolState {
                    name: name.clone(),
                    call_id: call_id.clone(),
                    is_custom,
                    emitted_start: true,
                });
                if !send_cancel_safe(
                    events_tx,
                    TurnEvent::ClientToolCallStart {
                        call_id,
                        name,
                        is_custom,
                    },
                    cancel,
                )
                .await
                {
                    return false;
                }
            }
            ParsedStreamItem::ToolCallDelta(delta) => {
                if let Some(active) = state.active_streaming_tool.as_ref()
                    && active.emitted_start
                    && active.is_custom
                    && !delta.is_empty()
                {
                    task_guard.record_tool_delta(delta.chars().count());
                    if !send_cancel_safe(
                        events_tx,
                        TurnEvent::ClientToolCallDelta {
                            call_id: active.call_id.clone(),
                            delta,
                        },
                        cancel,
                    )
                    .await
                    {
                        return false;
                    }
                }
            }
            ParsedStreamItem::ToolCall(ParsedToolCall {
                name,
                arguments,
                is_raw_input,
            }) => {
                let active_stream = state.active_streaming_tool.take();
                // Valid parallel tool call arrived before any runaway marker -> clear bridge spill
                state.post_tool_spill_buf.clear();

                let matched_spec = req.client_tools.iter().find(|t| t.name == name);
                let wire_arguments = arguments.clone();
                let arguments =
                    apply_claude_edit_default(req.detected_harness, matched_spec, arguments);
                let canonical_args = canonicalize_tool_args(&arguments);
                if !state
                    .seen_client_tools
                    .insert((name.clone(), canonical_args))
                {
                    tracing::warn!(
                        tool = %name,
                        "suppressed duplicate client tool call emitted during internal ACP retry"
                    );
                    continue;
                }

                if !flush_pending_grounding_text(req, task_guard, state, events_tx, cancel).await {
                    return false;
                }
                state.flush_text_part();
                state.emitted_client_tool = true;

                let (call_id, is_custom) = if let Some(active) =
                    active_stream.filter(|a| a.emitted_start && a.name == name)
                {
                    (active.call_id, active.is_custom)
                } else {
                    task_guard.record_client_tool(&name);
                    let is_custom = match matched_spec {
                        Some(spec) => matches!(spec.kind, CanonicalToolKind::Custom { .. }),
                        None => is_raw_input,
                    };
                    (format!("call_{}", generate_short_nonce()), is_custom)
                };
                let arguments = normalize_emitted_tool_arguments(
                    arguments,
                    is_custom,
                    is_raw_input,
                    matched_spec,
                    &req.client_tools,
                );
                let is_orchestrator = matched_spec.is_some_and(is_code_mode_orchestrator_tool);
                task_guard.begin_tool_call(ToolCallStart {
                    call_id: call_id.clone(),
                    route: ToolCallRoute::ClientRoundtrip,
                    wire_tool_name: name.clone(),
                    client_tool_name: Some(name.clone()),
                    is_orchestrator,
                    code_language: if is_orchestrator {
                        script_language(is_custom, &arguments)
                    } else {
                        None
                    },
                    v4a_auto_repaired: patch_was_repaired(&name, &wire_arguments, &arguments),
                    client_arguments: (wire_arguments != arguments).then(|| arguments.clone()),
                    wire_arguments,
                });
                state.assistant_parts.push(CanonicalPart::ToolCall {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                    is_custom,
                });
                if !send_cancel_safe(
                    events_tx,
                    TurnEvent::ClientToolCall {
                        call_id,
                        name,
                        arguments,
                        is_custom,
                    },
                    cancel,
                )
                .await
                {
                    return false;
                }
            }
            ParsedStreamItem::ToolCallAborted { name } => {
                let exposed = state
                    .active_streaming_tool
                    .take()
                    .is_some_and(|active| active.emitted_start);
                state.record_truncated_tool_abort(name, exposed);
                break;
            }
        }
    }
    true
}

pub(super) fn normalize_emitted_tool_arguments(
    arguments: String,
    is_custom: bool,
    is_raw_input: bool,
    matched_spec: Option<&liftgate_types::canonical::CanonicalToolSpec>,
    active_tools: &[liftgate_types::canonical::CanonicalToolSpec],
) -> String {
    if is_custom {
        let unwrapped = (!is_raw_input)
            .then(|| {
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&arguments).ok()
            })
            .flatten()
            .and_then(|mut map| {
                ["code", "input", "patch", "diff"]
                    .into_iter()
                    .find_map(|key| match map.remove(key) {
                        Some(serde_json::Value::String(inner)) => Some(inner),
                        _ => None,
                    })
            })
            .unwrap_or(arguments);
        if matched_spec.is_some_and(|s| s.name == "apply_patch") {
            return liftgate_types::parser::normalize_apply_patch_text(&unwrapped);
        }
        if matched_spec.is_some_and(|s| {
            liftgate_types::session_key::is_codex_exec_orchestrator_tool(s)
                || liftgate_types::session_key::is_opencode_execute_orchestrator_tool(s)
        }) {
            let options =
                liftgate_tool_virtualizer::schema::code_mode_js_options_for_tools(active_tools);
            return liftgate_types::parser::normalize_code_mode_exec_js_with_options(
                &unwrapped, options,
            )
            .into_owned();
        }
        return unwrapped;
    }

    if !is_raw_input {
        let trimmed = arguments.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return "{}".to_owned();
        }
        if let Ok(serde_json::Value::Object(mut map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
        {
            if let Some(spec) = matched_spec
                && let CanonicalToolKind::Function { parameters_json } = &spec.kind
                && coerce_stringified_container_fields(&mut map, parameters_json)
                && let Ok(reserialized) = serde_json::to_string(&serde_json::Value::Object(map))
            {
                return reserialized;
            }
            return arguments;
        }
    }

    let fallback_key = matched_spec
        .and_then(|spec| match &spec.kind {
            CanonicalToolKind::Function { parameters_json } => {
                single_required_string_param(parameters_json)
            }
            CanonicalToolKind::Custom { .. } => None,
        })
        .unwrap_or_else(|| "input".to_owned());

    let mut map = serde_json::Map::with_capacity(1);
    map.insert(fallback_key, serde_json::Value::String(arguments));
    serde_json::to_string(&serde_json::Value::Object(map)).unwrap_or_else(|_| "{}".to_owned())
}

/// Claude Code applies this default before saving an Edit to its transcript. Emit and
/// retain the same arguments so the replay still matches after the tool catalog changes.
pub(super) fn apply_claude_edit_default(
    harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
    spec: Option<&CanonicalToolSpec>,
    arguments: String,
) -> String {
    use serde_json::Value;

    let Some(CanonicalToolSpec {
        name,
        kind: CanonicalToolKind::Function { parameters_json },
        ..
    }) = spec
    else {
        return arguments;
    };
    if name != "Edit"
        || harness != Some(liftgate_types::harness_prompt::DetectedHarness::ClaudeCode)
    {
        return arguments;
    }
    let Ok(schema) = serde_json::from_str::<Value>(parameters_json) else {
        return arguments;
    };
    let Some(required) = schema["required"].as_array() else {
        return arguments;
    };
    let replace_all = &schema["properties"]["replace_all"];
    let has_edit_inputs = ["file_path", "old_string", "new_string"]
        .iter()
        .all(|field| required.iter().any(|value| value == field));
    if !has_edit_inputs
        || required.iter().any(|value| value == "replace_all")
        || replace_all["type"] != "boolean"
        || replace_all["default"] != false
    {
        return arguments;
    }
    let Ok(mut input) = serde_json::from_str::<serde_json::Map<String, Value>>(&arguments) else {
        return arguments;
    };
    if input.contains_key("replace_all") {
        return arguments;
    }
    input.insert("replace_all".to_owned(), Value::Bool(false));
    Value::Object(input).to_string()
}

fn coerce_stringified_container_fields(
    map: &mut serde_json::Map<String, serde_json::Value>,
    parameters_json: &str,
) -> bool {
    liftgate_tool_virtualizer::coerce_stringified_container_fields(map, parameters_json)
}

fn single_required_string_param(parameters_json: &str) -> Option<String> {
    let schema: serde_json::Value = serde_json::from_str(parameters_json).ok()?;
    let req_arr = schema.get("required")?.as_array()?;
    if req_arr.len() != 1 {
        return None;
    }
    let key = req_arr.first()?.as_str()?;
    let prop_type = schema
        .get("properties")
        .and_then(|p| p.get(key))
        .and_then(|prop| prop.get("type"))
        .and_then(serde_json::Value::as_str);
    if matches!(prop_type, Some("string") | None) {
        Some(key.to_owned())
    } else {
        None
    }
}

fn contains_runaway_marker(buf: &str) -> bool {
    TRANSCRIPT_RUNAWAY_MARKERS.iter().any(|m| buf.contains(m))
}

/// Checks if appending `delta` to `prev` introduces a simulated multi-turn role boundary
/// (`\n</assistant>`, `\n<client_tool_result`, `\n[Client Tool Result id=`), returning the byte
/// index inside `delta` where the cut should occur (`0` if the boundary started across `prev`+`delta`).
fn find_inline_runaway_cut(prev: &str, delta: &str) -> Option<usize> {
    const INLINE_MARKERS: [&str; 3] = [
        "\n</assistant>",
        "\n<client_tool_result",
        "\n[Client Tool Result id=",
    ];
    for marker in INLINE_MARKERS {
        if let Some(pos) = delta.find(marker) {
            return Some(pos);
        }
    }
    let tail_start = prev.len().saturating_sub(32);
    let prev_tail = prev
        .char_indices()
        .find(|(idx, _)| *idx >= tail_start)
        .and_then(|(idx, _)| prev.get(idx..))
        .unwrap_or(prev);
    let mut seam = String::with_capacity(prev_tail.len() + delta.len().min(64));
    seam.push_str(prev_tail);
    let delta_head: String = delta.chars().take(48).collect();
    seam.push_str(&delta_head);
    if INLINE_MARKERS.iter().any(|m| seam.contains(m)) {
        return Some(0);
    }
    None
}

fn canonicalize_tool_args(raw: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw)
        && let Ok(compact) = serde_json::to_string(&val)
    {
        return compact;
    }
    raw.trim().to_owned()
}

#[derive(Deserialize)]
struct WebFetchArgsExtract {
    #[serde(default, alias = "Url", alias = "URL", alias = "href")]
    pub(super) url: Option<String>,
    #[serde(default, alias = "Pattern", alias = "prompt")]
    pub(super) pattern: Option<String>,
    #[serde(default, alias = "Query")]
    pub(super) query: Option<String>,
}

fn extract_web_fetch_target(arguments: &str) -> Option<(String, Option<String>)> {
    if let Ok(parsed) = serde_json::from_str::<WebFetchArgsExtract>(arguments)
        && let Some(u) = parsed.url.map(|s| s.trim().to_owned())
        && !u.is_empty()
    {
        let pat = parsed
            .pattern
            .or(parsed.query)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        return Some((u, pat));
    }
    let trimmed = arguments.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return Some((trimmed.to_owned(), None));
    }
    None
}

pub(super) fn is_acp_web_search(kind: &str, name: &str, title: &str) -> bool {
    if matches!(
        name,
        "grep_search" | "find_by_name" | "code_search" | "file_search" | "ripgrep" | "glob"
    ) {
        return false;
    }
    kind == "search"
        || name == "search_web"
        || name == "web_search"
        || name == "google_search"
        || title.ends_with(" on Web")
}

pub(super) fn is_acp_web_fetch(kind: &str, name: &str) -> bool {
    kind == "fetch"
        || matches!(
            name,
            "web_fetch" | "fetch_url" | "read_url_content" | "open_page" | "browse_url"
        )
}

/// The server and tool a lazy [`ACP_LAZY_MCP_CALL_TOOL`] notification names; either can be absent
/// from one field, or from both while the arguments still stream in.
#[derive(Deserialize)]
struct LazyMcpCall<'a> {
    #[serde(
        borrow,
        default,
        rename = "ServerName",
        alias = "server_name",
        alias = "serverName"
    )]
    server_name: Option<Cow<'a, str>>,
    #[serde(
        borrow,
        default,
        rename = "ToolName",
        alias = "tool_name",
        alias = "toolName"
    )]
    tool_name: Option<Cow<'a, str>>,
}

/// Only an explicit match on the current endpoint can claim an ACP activity
/// for the loopback driver. Sparse updates can still finish a provider call.
#[derive(Clone, Copy)]
pub(super) enum McpActivity {
    Gateway,
    Client,
    PendingServer,
    Provider,
}

impl McpActivity {
    fn local(tool: &str) -> Self {
        match tool {
            READ_CONTEXT_SPILL_MCP_NAME | SEARCH_CLIENT_TOOLS_MCP_NAME => Self::Gateway,
            _ => Self::Client,
        }
    }

    pub(super) fn classify(
        handle: &McpSessionHandle,
        name: &str,
        raw_input: Option<&RawValue>,
        args: Option<&RawValue>,
    ) -> Self {
        if let Some(bare) = handle.strip_tool_prefix(name) {
            return Self::local(bare);
        }
        if name != ACP_LAZY_MCP_CALL_TOOL {
            return Self::Provider;
        }

        // agy can split ToolName and ServerName across rawInput and args.
        // Inspect both fields even after a match. A conflicting server wins.
        let mut matched = false;
        let mut tool = None;
        for raw in [raw_input, args].into_iter().flatten() {
            let Ok(call) = serde_json::from_str::<LazyMcpCall<'_>>(raw.get()) else {
                continue;
            };
            if let Some(server) = call.server_name {
                if server != handle.server_config().name {
                    return Self::Provider;
                }
                matched = true;
            }
            if let Some(name) = call.tool_name {
                tool.get_or_insert_with(|| Self::local(handle.bare_tool_name(&name)));
            }
        }
        if matched {
            tool.unwrap_or(Self::Client)
        } else {
            Self::PendingServer
        }
    }
}

#[derive(Deserialize)]
struct SearchQueryExtract {
    #[serde(default, alias = "Query")]
    pub(super) query: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default, alias = "searchQuery", alias = "SearchQuery")]
    search_query: Option<String>,
    #[serde(default, alias = "Queries")]
    queries: Vec<String>,
}

pub(super) fn extract_acp_search_query(
    raw_input: Option<&RawValue>,
    args: Option<&RawValue>,
    title: &str,
) -> Option<String> {
    for candidate in [raw_input, args].into_iter().flatten() {
        if let Ok(parsed) = serde_json::from_str::<SearchQueryExtract>(candidate.get()) {
            let resolved = parsed
                .query
                .or(parsed.q)
                .or(parsed.search_query)
                .or_else(|| {
                    let queries = parsed
                        .queries
                        .into_iter()
                        .filter(|q| !q.trim().is_empty())
                        .take(24)
                        .collect::<Vec<_>>()
                        .join(" | ");
                    (!queries.is_empty()).then_some(queries)
                })
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            if resolved.is_some() {
                return resolved;
            }
        }
    }
    if let Some(prefix) = title.strip_suffix(" on Web") {
        let cleaned = prefix.trim().trim_matches('"').trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_owned());
        }
    }
    None
}

pub(super) fn extract_acp_fetch_target(
    raw_input: Option<&RawValue>,
    args: Option<&RawValue>,
    title: &str,
) -> (Option<String>, Option<String>) {
    for candidate in [raw_input, args].into_iter().flatten() {
        if let Some((url, pat)) = extract_web_fetch_target(candidate.get()) {
            return (Some(url), pat);
        }
    }
    for token in title.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | '<' | '>'));
        if cleaned.starts_with("https://") || cleaned.starts_with("http://") {
            return (Some(cleaned.to_owned()), None);
        }
    }
    (None, None)
}

pub(super) async fn send_cancel_safe(
    tx: &mpsc::Sender<TurnEvent>,
    ev: TurnEvent,
    cancel: &CancellationToken,
) -> bool {
    tokio::select! {
        biased;
        () = cancel.cancelled() => false,
        res = tx.send(ev) => res.is_ok(),
    }
}
