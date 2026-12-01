use super::*;

pub(super) fn build_openai_client_tool_item(
    call_id: String,
    name: String,
    arguments: String,
    is_custom: bool,
    emit_tool_search_items: bool,
) -> ResponseOutputItem {
    if name == INTERNAL_CODEX_LOCAL_SHELL_TOOL {
        ResponseOutputItem::LocalShellCall {
            id: format!("lsh_{}", generate_short_nonce()),
            status: "completed".to_owned(),
            call_id,
            action: parse_local_shell_action(&arguments),
        }
    } else if emit_tool_search_items && name == INTERNAL_CODEX_TOOL_SEARCH_TOOL {
        ResponseOutputItem::ToolSearchCall {
            id: format!("tsc_{}", generate_short_nonce()),
            status: "completed".to_owned(),
            call_id,
            execution: "client".to_owned(),
            arguments: serde_json::from_str::<Value>(&arguments).unwrap_or_else(|_| json!({})),
        }
    } else if is_custom {
        let (namespace, bare_name) = split_namespaced_tool_name(&name);
        ResponseOutputItem::CustomToolCall {
            id: format!("ctc_{}", generate_short_nonce()),
            status: "completed".to_owned(),
            call_id,
            namespace,
            name: bare_name,
            input: arguments,
        }
    } else {
        let (namespace, bare_name) = split_namespaced_tool_name(&name);
        ResponseOutputItem::FunctionCall {
            id: format!("fc_{}", generate_short_nonce()),
            status: "completed".to_owned(),
            call_id,
            namespace,
            name: bare_name,
            arguments,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ShellCommandField {
    Argv(Vec<String>),
    Single(String),
}

#[derive(Deserialize)]
struct RawLocalShellArgs {
    command: ShellCommandField,
    #[serde(default)]
    working_directory: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    pub(super) env: BTreeMap<String, String>,
}

pub(super) fn parse_local_shell_action(raw: &str) -> LocalShellAction {
    if let Ok(parsed) = serde_json::from_str::<RawLocalShellArgs>(raw) {
        let command = match parsed.command {
            ShellCommandField::Argv(v) if !v.is_empty() => v,
            ShellCommandField::Argv(_) => default_shell_wrap(""),
            ShellCommandField::Single(s) => default_shell_wrap(&s),
        };
        return LocalShellAction {
            action_type: "exec".to_owned(),
            command,
            working_directory: parsed.working_directory,
            timeout_ms: parsed.timeout_ms,
            env: parsed.env,
        };
    }
    LocalShellAction {
        action_type: "exec".to_owned(),
        command: default_shell_wrap(raw.trim()),
        working_directory: None,
        timeout_ms: None,
        env: BTreeMap::new(),
    }
}

fn default_shell_wrap(cmd: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            "powershell.exe".to_owned(),
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            cmd.to_owned(),
        ]
    } else {
        vec!["sh".to_owned(), "-lc".to_owned(), cmd.to_owned()]
    }
}

pub(super) fn build_openai_web_sources(
    links: &[liftgate_types::canonical::MarkdownLinkSpan],
) -> Vec<WebSearchSource> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for link in links {
        if seen.insert(link.url.clone()) {
            out.push(WebSearchSource {
                source_type: "url".to_owned(),
                url: link.url.clone(),
            });
        }
    }
    out
}

pub(super) fn build_openai_web_fetch_action(
    url: String,
    pattern: Option<String>,
) -> WebSearchAction {
    if pattern.is_some() {
        WebSearchAction {
            action_type: "find_in_page".to_owned(),
            query: None,
            url: Some(url),
            pattern,
            sources: None,
        }
    } else {
        WebSearchAction {
            action_type: "open_page".to_owned(),
            query: None,
            url: Some(url),
            pattern: None,
            sources: None,
        }
    }
}

pub(super) fn build_openai_url_annotations(text: &str) -> Vec<Value> {
    extract_markdown_links(text)
        .into_iter()
        .map(|link| {
            json!({
                "type": "url_citation",
                "start_index": link.start_char,
                "end_index": link.end_char,
                "title": link.title,
                "url": link.url,
            })
        })
        .collect()
}

pub(super) async fn close_active_reasoning(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    seq: &mut u64,
    active_reasoning: &mut Option<(usize, String, String)>,
    include_encrypted_reasoning: bool,
    finalized_items: &mut Vec<ResponseOutputItem>,
) {
    if let Some((idx, item_id, full_text)) = active_reasoning.take() {
        let _ = send_sse_frame(
            sse_tx,
            "response.reasoning_summary_text.done",
            &json!({
                "type": "response.reasoning_summary_text.done",
                "sequence_number": next_seq(seq),
                "item_id": item_id,
                "output_index": idx,
                "summary_index": 0,
                "text": full_text,
            }),
        )
        .await;
        let _ = send_sse_frame(
            sse_tx,
            "response.reasoning_summary_part.done",
            &json!({
                "type": "response.reasoning_summary_part.done",
                "sequence_number": next_seq(seq),
                "item_id": item_id,
                "output_index": idx,
                "summary_index": 0,
                "part": { "type": "summary_text", "text": full_text }
            }),
        )
        .await;
        let done_item = ResponseOutputItem::Reasoning {
            id: item_id,
            summary: vec![ReasoningSummaryPart {
                part_type: "summary_text".to_owned(),
                text: full_text,
            }],
            encrypted_content: include_encrypted_reasoning.then(|| "agy_reasoning_v1".to_owned()),
        };
        let _ = send_sse_frame(
            sse_tx,
            "response.output_item.done",
            &json!({
                "type": "response.output_item.done",
                "sequence_number": next_seq(seq),
                "output_index": idx,
                "item": &done_item,
            }),
        )
        .await;
        finalized_items.push(done_item);
    }
}

pub(super) async fn close_active_message(
    sse_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    seq: &mut u64,
    active_message: &mut Option<(usize, String, String)>,
    emit_citations: bool,
    phase: Option<&str>,
    finalized_items: &mut Vec<ResponseOutputItem>,
) {
    if let Some((idx, msg_id, full_text)) = active_message.take() {
        let annotations = if emit_citations {
            build_openai_url_annotations(&full_text)
        } else {
            Vec::new()
        };
        for (ann_idx, ann) in annotations.iter().enumerate() {
            let _ = send_sse_frame(
                sse_tx,
                "response.output_text.annotation.added",
                &json!({
                    "type": "response.output_text.annotation.added",
                    "sequence_number": next_seq(seq),
                    "item_id": msg_id,
                    "output_index": idx,
                    "content_index": 0,
                    "annotation_index": ann_idx,
                    "annotation": ann,
                }),
            )
            .await;
        }
        let _ = send_sse_frame(
            sse_tx,
            "response.output_text.done",
            &json!({
                "type": "response.output_text.done",
                "sequence_number": next_seq(seq),
                "item_id": msg_id,
                "output_index": idx,
                "content_index": 0,
                "text": full_text,
                "logprobs": []
            }),
        )
        .await;
        let _ = send_sse_frame(
            sse_tx,
            "response.content_part.done",
            &json!({
                "type": "response.content_part.done",
                "sequence_number": next_seq(seq),
                "item_id": msg_id,
                "output_index": idx,
                "content_index": 0,
                "part": {
                    "type": "output_text",
                    "text": full_text,
                    "annotations": &annotations
                }
            }),
        )
        .await;
        let done_item = ResponseOutputItem::Message {
            id: msg_id,
            status: "completed".to_owned(),
            role: "assistant".to_owned(),
            phase: phase.map(str::to_owned),
            content: vec![OutputMessageContentPart {
                part_type: "output_text".to_owned(),
                text: full_text,
                annotations,
            }],
        };
        let _ = send_sse_frame(
            sse_tx,
            "response.output_item.done",
            &json!({
                "type": "response.output_item.done",
                "sequence_number": next_seq(seq),
                "output_index": idx,
                "item": &done_item,
            }),
        )
        .await;
        finalized_items.push(done_item);
    }
}
