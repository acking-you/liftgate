use std::path::PathBuf;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::adapters::{
    DynamicToolDisposition, StatefulClientToolSpec, StatefulDialect, StatefulStreamEvent,
    StatefulTurnInput, run_turn_on_peer, run_turn_on_peer_with_handler,
};
use crate::stdio_rpc::StdioRpcPeer;

#[tokio::test]
async fn codex_token_usage_is_diffed_against_totals_and_grok_per_call_usage_is_parsed() {
    let (client_read, mut server_write) = tokio::io::duplex(16 * 1024);
    let (server_read, client_write) = tokio::io::duplex(16 * 1024);
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            if req["method"] != "turn/start" {
                continue;
            }
            let ack = json!({"jsonrpc": "2.0", "id": req["id"], "result": {}});
            server_write
                .write_all(format!("{ack}\n").as_bytes())
                .await
                .unwrap();
            // Two updates carry the same total (rate-limit refresh), then a new call raises it.
            for (input, cached, output) in [(1000u64, 0u64, 10u64), (1000, 0, 10), (2600, 900, 25)]
            {
                let line = json!({"jsonrpc": "2.0", "method": "thread/tokenUsage/updated", "params": {
                    "tokenUsage": {"total": {"inputTokens": input, "cachedInputTokens": cached, "outputTokens": output, "reasoningOutputTokens": 0},
                                   "last": {"inputTokens": 999, "cachedInputTokens": 0, "outputTokens": 1}}}});
                server_write
                    .write_all(format!("{line}\n").as_bytes())
                    .await
                    .unwrap();
            }
            let done = json!({"jsonrpc": "2.0", "method": "turn/completed", "params": {"turn": {"status": "completed"}}});
            server_write
                .write_all(format!("{done}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let mut handle = crate::adapters::DialectSessionHandle::Codex {
        thread_id: "t".to_owned(),
        active_model: "m".to_owned(),
        enable_native_web_search: false,
        usage_baseline: liftgate_types::acp::AcpUsage::default(),
    };
    let (tx, mut rx) = mpsc::channel(32);
    let mut on_call = |_n: String, _a: Value| async { DynamicToolDisposition::SuspendToClient };
    let (_ext_tx, mut ext_rx) = tokio::sync::watch::channel(false);
    let _ = crate::adapters::execute_session_turn_step(
        &peer,
        &mut handle,
        &std::collections::HashSet::new(),
        "m",
        None,
        None,
        "hi",
        &[],
        &tx,
        &mut ext_rx,
        &mut on_call,
    )
    .await;
    drop(tx);
    let mut usages = Vec::new();
    while let Some(Ok(ev)) = rx.recv().await {
        if let StatefulStreamEvent::Usage(u) = ev {
            usages.push(u);
        }
    }
    assert_eq!(
        usages.len(),
        2,
        "duplicate total must not be re-counted: {usages:?}"
    );
    let sum = usages
        .iter()
        .fold(liftgate_types::acp::AcpUsage::default(), |a, b| {
            a.saturating_add(*b)
        });
    assert_eq!(sum.input_tokens + sum.cached_read_tokens, 2600);
    assert_eq!(sum.cached_read_tokens, 900);
    assert_eq!(sum.output_tokens, 25);
}

#[test]
fn hosted_web_activity_is_parsed_for_codex_items_and_grok_tool_calls() {
    use crate::adapters::HostedWebActivity;
    let codex_search = json!({"type": "webSearch", "id": "ws_1", "query": "", "action": {"type": "search", "queries": ["rfc 2606"]}});
    assert_eq!(
        crate::adapters::test_codex_hosted_web_activity(&codex_search),
        Some(HostedWebActivity::Search {
            id: "ws_1".to_owned(),
            query: Some("rfc 2606".to_owned())
        })
    );
    let codex_multi_queries =
        json!({"type": "webSearch", "action": {"type": "search", "queries": ["", "rfc 9110"]}});
    assert_eq!(
        crate::adapters::test_codex_hosted_web_activity(&codex_multi_queries),
        Some(HostedWebActivity::Search {
            id: String::new(),
            query: Some("rfc 9110".to_owned())
        })
    );
    let codex_open = json!({"type": "webSearch", "id": "ws_2", "action": {"type": "openPage", "url": "https://example.com"}});
    assert!(matches!(
        crate::adapters::test_codex_hosted_web_activity(&codex_open),
        Some(HostedWebActivity::Fetch { ref url, .. }) if url == "https://example.com"
    ));
    assert_eq!(
        crate::adapters::test_codex_hosted_web_activity(&json!({"type": "agentMessage"})),
        None
    );
    let grok_search = json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "kind": "search", "title": "Web search: iana example", "rawInput": {}});
    assert_eq!(
        crate::adapters::test_grok_hosted_web_activity(&grok_search),
        Some(HostedWebActivity::Search {
            id: "t1".to_owned(),
            query: Some("iana example".to_owned())
        })
    );
    let grok_grep = json!({"toolCallId": "t2", "kind": "search", "title": "Grep TODO", "rawInput": {"pattern": "TODO"}});
    assert_eq!(
        crate::adapters::test_grok_hosted_web_activity(&grok_grep),
        None
    );
    let grok_fetch = json!({"toolCallId": "t3", "kind": "fetch", "title": "Fetch: https://example.com", "rawInput": {}});
    assert!(matches!(
        crate::adapters::test_grok_hosted_web_activity(&grok_fetch),
        Some(HostedWebActivity::Fetch { ref url, .. }) if url == "https://example.com"
    ));
    // Initial `tool_call` notifications without a populated query or URL wait for `tool_call_update`.
    let grok_pending_search = json!({"sessionUpdate": "tool_call", "toolCallId": "t4", "kind": "search", "title": "Web search: ", "rawInput": {"variant": "WebSearch"}});
    assert_eq!(
        crate::adapters::test_grok_hosted_web_activity(&grok_pending_search),
        None
    );
    let grok_updated_search = json!({"sessionUpdate": "tool_call_update", "toolCallId": "t4", "kind": "search", "title": "Web search: iana", "rawInput": {"variant": "WebSearch", "query": "iana"}});
    assert_eq!(
        crate::adapters::test_grok_hosted_web_activity(&grok_updated_search),
        Some(HostedWebActivity::Search {
            id: "t4".to_owned(),
            query: Some("iana".to_owned())
        })
    );
    let grok_pending_fetch = json!({"sessionUpdate": "tool_call", "toolCallId": "t5", "kind": "fetch", "title": "Fetch: ", "rawInput": {}});
    assert_eq!(
        crate::adapters::test_grok_hosted_web_activity(&grok_pending_fetch),
        None
    );
}

#[test]
fn codex_dynamic_tools_alias_reserved_shadowed_and_invalid_names_reversibly() {
    let spec = |name: &str| StatefulClientToolSpec {
        name: name.to_owned(),
        description: String::new(),
        input_schema: json!({"type": "object"}),
        is_custom_freeform: false,
    };
    let mut tools = vec![
        spec("Read"),
        spec("mcp__cua_repl__js"),
        spec("apply_patch"),
        spec("lg_apply_patch"),
        spec("mcp"),
        spec("ns.tool"),
    ];
    let aliases = crate::adapters::alias_reserved_codex_tool_names(&mut tools);
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "Read",
            "lg_mcp__cua_repl__js",
            "lg_apply_patch_2",
            "lg_apply_patch",
            "lg_mcp",
            "lg_ns_tool"
        ]
    );
    assert!(aliases.contains(&("lg_apply_patch_2".to_owned(), "apply_patch".to_owned())));
    assert_eq!(aliases.len(), 4);
    let note = crate::adapters::codex_tool_alias_note(&aliases).expect("note");
    assert!(note.contains("`lg_mcp__cua_repl__js` is the caller's `mcp__cua_repl__js`"));
    assert!(crate::adapters::codex_tool_alias_note(&[]).is_none());
}

#[tokio::test]
async fn codex_app_server_dialect_streams_reasoning_text_and_usage() {
    let (client_read, mut server_write) = tokio::io::duplex(16 * 1024);
    let (server_read, client_write) = tokio::io::duplex(16 * 1024);

    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let id = req.get("id").cloned();
            match method {
                "initialize" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"userAgent": "codex"}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "thread/start" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"thread": {"id": "thr_1"}}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "turn/start" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"turn": {"id": "t_1"}}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                    for note in [
                        json!({"jsonrpc": "2.0", "method": "item/reasoning/summaryTextDelta", "params": {"delta": "thinking..."}}),
                        json!({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"delta": "Hello from app-server"}}),
                        json!({"jsonrpc": "2.0", "method": "turn/tokenUsage/updated", "params": {"tokenUsage": {"last": {"inputTokens": 100, "outputTokens": 25, "cachedInputTokens": 80}}}}),
                        json!({"jsonrpc": "2.0", "method": "turn/completed", "params": {"turn": {"status": "completed"}}}),
                    ] {
                        server_write
                            .write_all(format!("{note}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    break;
                }
                _ => {}
            }
        }
    });

    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, mut rx) = mpsc::channel(32);
    let input = StatefulTurnInput {
        dialect: StatefulDialect::CodexAppServer,
        model: "gpt-5.3-codex".to_owned(),
        effort: None,
        system_instructions: Some("Be concise.".to_owned()),
        prompt_text: "hi".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: Vec::new(),
    };
    run_turn_on_peer(&peer, &input, &tx).await.expect("turn ok");
    drop(tx);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("ok event"));
    }
    assert!(events.contains(&StatefulStreamEvent::ReasoningDelta(
        "thinking...".to_owned()
    )));
    assert!(events.contains(&StatefulStreamEvent::TextDelta(
        "Hello from app-server".to_owned()
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        StatefulStreamEvent::Usage(u)
            if u.input_tokens == 20
                && u.cached_read_tokens == 80
                && u.total_prompt_tokens() == 100
    )));
    assert!(events.contains(&StatefulStreamEvent::Completed {
        stop_reason: "end_turn".to_owned()
    }));
}

#[tokio::test]
async fn standard_acp_dialect_streams_updates_and_usage() {
    let (client_read, mut server_write) = tokio::io::duplex(16 * 1024);
    let (server_read, client_write) = tokio::io::duplex(16 * 1024);

    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let id = req.get("id").cloned();
            match method {
                "initialize" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/new" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "grok_s1"}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/set_model" => {
                    let resp = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/prompt" => {
                    let note = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "grok_s1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "Hello from grok acp" }
                            }
                        }
                    });
                    server_write
                        .write_all(format!("{note}\n").as_bytes())
                        .await
                        .unwrap();
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "stopReason": "end_turn",
                            "usage": { "inputTokens": 40, "outputTokens": 10 }
                        }
                    });
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                    break;
                }
                _ => {}
            }
        }
    });

    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, mut rx) = mpsc::channel(32);
    let input = StatefulTurnInput {
        dialect: StatefulDialect::GrokAcp,
        model: "grok-4".to_owned(),
        effort: None,
        system_instructions: None,
        prompt_text: "ping".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: Vec::new(),
    };
    run_turn_on_peer(&peer, &input, &tx).await.expect("turn ok");
    drop(tx);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("ok event"));
    }
    assert!(events.contains(&StatefulStreamEvent::TextDelta(
        "Hello from grok acp".to_owned()
    )));
    assert!(events.contains(&StatefulStreamEvent::Completed {
        stop_reason: "end_turn".to_owned()
    }));
}

#[tokio::test]
async fn codex_app_server_forwards_dynamic_tools_handles_zero_rtt_and_suspends_client_calls() {
    let (client_read, mut server_write) = tokio::io::duplex(16 * 1024);
    let (server_read, client_write) = tokio::io::duplex(16 * 1024);

    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let id = req.get("id").cloned();
            match method {
                "initialize" => {
                    assert_eq!(req["params"]["capabilities"]["experimentalApi"], true);
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"userAgent": "codex"}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "thread/start" => {
                    assert_eq!(
                        req["params"]["dynamicTools"][0]["name"],
                        "search_client_tools"
                    );
                    assert_eq!(req["params"]["dynamicTools"][1]["name"], "read_file");
                    let resp = json!({"jsonrpc": "2.0", "id": id, "result": {"thread": {"id": "thr_tools"}}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "turn/start" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"turn": {"id": "t_tools"}}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                    let call1 = json!({
                        "jsonrpc": "2.0",
                        "id": 9001,
                        "method": "item/tool/call",
                        "params": {
                            "callId": "call_s1",
                            "threadId": "thr_tools",
                            "turnId": "t_tools",
                            "tool": "search_client_tools",
                            "arguments": {"query": "read"}
                        }
                    });
                    server_write
                        .write_all(format!("{call1}\n").as_bytes())
                        .await
                        .unwrap();
                    let reply_line = lines.next_line().await.unwrap().unwrap();
                    let reply: Value = serde_json::from_str(&reply_line).unwrap();
                    assert_eq!(reply["id"], 9001);
                    assert_eq!(reply["result"]["success"], true);
                    assert!(
                        reply["result"]["contentItems"][0]["text"]
                            .as_str()
                            .unwrap_or("")
                            .contains("read_file")
                    );

                    let call2 = json!({
                        "jsonrpc": "2.0",
                        "id": 9002,
                        "method": "item/tool/call",
                        "params": {
                            "callId": "call_rf_1",
                            "threadId": "thr_tools",
                            "turnId": "t_tools",
                            "tool": "read_file",
                            "arguments": {"path": "Cargo.toml"}
                        }
                    });
                    server_write
                        .write_all(format!("{call2}\n").as_bytes())
                        .await
                        .unwrap();
                    break;
                }
                _ => {}
            }
        }
    });

    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, mut rx) = mpsc::channel(32);
    let input = StatefulTurnInput {
        dialect: StatefulDialect::CodexAppServer,
        model: "gpt-5.4".to_owned(),
        effort: None,
        system_instructions: None,
        prompt_text: "read Cargo.toml".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: vec![
            StatefulClientToolSpec {
                name: "search_client_tools".to_owned(),
                description: "Search".to_owned(),
                input_schema: json!({"type":"object"}),
                is_custom_freeform: false,
            },
            StatefulClientToolSpec {
                name: "read_file".to_owned(),
                description: "Read".to_owned(),
                input_schema: json!({"type":"object"}),
                is_custom_freeform: false,
            },
        ],
    };

    run_turn_on_peer_with_handler(&peer, &input, &tx, |tool, _args| async move {
        if tool == "search_client_tools" {
            DynamicToolDisposition::LocalReply {
                text: "found read_file".to_owned(),
                is_error: false,
            }
        } else {
            DynamicToolDisposition::SuspendToClient
        }
    })
    .await
    .expect("turn ok");
    drop(tx);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("ok event"));
    }
    assert!(events.contains(&StatefulStreamEvent::ToolCall {
        id: "call_rf_1".to_owned(),
        name: "read_file".to_owned(),
        arguments_json: "{\"path\":\"Cargo.toml\"}".to_owned(),
        is_custom: false,
    }));
    assert!(events.contains(&StatefulStreamEvent::Completed {
        stop_reason: "tool_use".to_owned()
    }));
}

#[tokio::test]
async fn grok_acp_set_model_failure_propagates_without_running_prompt() {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, mut server_write) = tokio::io::split(server_stream);
    let saw_prompt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_prompt_srv = std::sync::Arc::clone(&saw_prompt);

    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            match req.get("method").and_then(Value::as_str).unwrap_or("") {
                "initialize" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/new" => {
                    let resp =
                        json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "grok_rl"}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/set_model" => {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": 429, "message": "429 Too Many Requests: model capacity exhausted" }
                    });
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                    break;
                }
                "session/prompt" => {
                    saw_prompt_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
    });

    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, _rx) = mpsc::channel(16);
    let res = run_turn_on_peer(
        &peer,
        &StatefulTurnInput {
            dialect: StatefulDialect::GrokAcp,
            model: "grok-4.20".to_owned(),
            effort: None,
            cwd: PathBuf::from("."),
            system_instructions: None,
            prompt_text: "Hello".to_owned(),
            images: Vec::new(),
            mcp_servers: Vec::new(),
            dynamic_tools: Vec::new(),
        },
        &tx,
    )
    .await;
    assert!(
        matches!(
            res,
            Err(crate::stdio_rpc::StatefulRpcError::RateLimited { .. })
        ),
        "expected RateLimited from session/set_model, got {res:?}"
    );
    assert!(
        !saw_prompt.load(std::sync::atomic::Ordering::SeqCst),
        "must never dispatch session/prompt after session/set_model fails"
    );
}

#[tokio::test]
async fn stateful_dialects_serialize_multimodal_images() {
    // 1. Codex app-server image serialization (`data:<mime>;base64,<data>`)
    let (c_read, mut s_write) = tokio::io::duplex(16 * 1024);
    let (s_read, c_write) = tokio::io::duplex(16 * 1024);
    let seen_codex_input = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
    let seen_codex_clone = std::sync::Arc::clone(&seen_codex_input);
    tokio::spawn(async move {
        let mut lines = BufReader::new(s_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req.get("id").cloned();
            match req.get("method").and_then(Value::as_str).unwrap_or("") {
                "initialize" => {
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{"userAgent":"codex"}});
                    s_write
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "thread/start" => {
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{"thread":{"id":"t1"}}});
                    s_write
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "turn/start" => {
                    *seen_codex_clone.lock().unwrap() = req["params"]["input"].clone();
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{"turn":{"id":"u1"}}});
                    s_write
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                    let done = json!({"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"status":"completed"}}});
                    s_write
                        .write_all(format!("{done}\n").as_bytes())
                        .await
                        .unwrap();
                    break;
                }
                _ => {}
            }
        }
    });
    let peer = StdioRpcPeer::from_io(c_read, c_write, 1024 * 1024, None);
    let (tx, _rx) = mpsc::channel(16);
    run_turn_on_peer(
        &peer,
        &StatefulTurnInput {
            dialect: StatefulDialect::CodexAppServer,
            model: "gpt-5.4".to_owned(),
            effort: None,
            system_instructions: None,
            prompt_text: "Describe image".to_owned(),
            images: vec![crate::adapters::StatefulInputImage {
                media_type: "image/png".to_owned(),
                data: "iVBORw0KGgo=".to_owned(),
            }],
            cwd: PathBuf::from("."),
            mcp_servers: Vec::new(),
            dynamic_tools: Vec::new(),
        },
        &tx,
    )
    .await
    .expect("codex multimodal turn");
    let codex_items = seen_codex_input.lock().unwrap().clone();
    assert_eq!(codex_items[1]["type"], "image");
    assert_eq!(codex_items[1]["url"], "data:image/png;base64,iVBORw0KGgo=");

    // 2. Grok ACP image serialization (`{"type":"image","data":...,"mimeType":...}`)
    let (c_read2, mut s_write2) = tokio::io::duplex(16 * 1024);
    let (s_read2, c_write2) = tokio::io::duplex(16 * 1024);
    let seen_acp_prompt = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
    let seen_acp_clone = std::sync::Arc::clone(&seen_acp_prompt);
    tokio::spawn(async move {
        let mut lines = BufReader::new(s_read2).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req.get("id").cloned();
            match req.get("method").and_then(Value::as_str).unwrap_or("") {
                "initialize" => {
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":1}});
                    s_write2
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/new" => {
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":"s1"}});
                    s_write2
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/set_model" => {
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{}});
                    s_write2
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/prompt" => {
                    *seen_acp_clone.lock().unwrap() = req["params"]["prompt"].clone();
                    let r = json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}});
                    s_write2
                        .write_all(format!("{r}\n").as_bytes())
                        .await
                        .unwrap();
                    break;
                }
                _ => {}
            }
        }
    });
    let peer2 = StdioRpcPeer::from_io(c_read2, c_write2, 1024 * 1024, None);
    let (tx2, _rx2) = mpsc::channel(16);
    run_turn_on_peer(
        &peer2,
        &StatefulTurnInput {
            dialect: StatefulDialect::GrokAcp,
            model: "grok-4".to_owned(),
            effort: None,
            system_instructions: None,
            prompt_text: "Describe image".to_owned(),
            images: vec![crate::adapters::StatefulInputImage {
                media_type: "image/png".to_owned(),
                data: "iVBORw0KGgo=".to_owned(),
            }],
            cwd: PathBuf::from("."),
            mcp_servers: Vec::new(),
            dynamic_tools: Vec::new(),
        },
        &tx2,
    )
    .await
    .expect("grok acp multimodal turn");
    let acp_blocks = seen_acp_prompt.lock().unwrap().clone();
    assert_eq!(acp_blocks[1]["type"], "image");
    assert_eq!(acp_blocks[1]["mimeType"], "image/png");
    assert_eq!(acp_blocks[1]["data"], "iVBORw0KGgo=");
}

#[tokio::test]
async fn stderr_ring_buffer_caps_lines_and_strips_control_chars() {
    use std::time::Duration;

    let (client_read, _server_write) = tokio::io::duplex(1024);
    let (_server_read, client_write) = tokio::io::duplex(1024);
    let (stderr_read, mut stderr_write) = tokio::io::duplex(64 * 1024);
    let peer = StdioRpcPeer::from_io_with_stderr(
        client_read,
        client_write,
        stderr_read,
        1024 * 1024,
        None,
    );

    for i in 0..80 {
        let msg = format!("line-{i:02}\x1b[31m-warn\n");
        stderr_write.write_all(msg.as_bytes()).await.unwrap();
    }
    let long_utf8 = format!("{}\n", "é".repeat(700));
    stderr_write.write_all(long_utf8.as_bytes()).await.unwrap();
    drop(stderr_write);

    let summary = peer
        .flush_diagnostic_summary(Duration::from_secs(2))
        .await
        .expect("stderr summary present");
    let recent = peer.recent_stderr();
    assert_eq!(recent.len(), 64);
    assert!(recent.first().unwrap().starts_with("line-17"));
    let last = recent.last().unwrap();
    assert!(last.len() <= 1024);
    assert!(std::str::from_utf8(last.as_bytes()).is_ok());
    assert!(!summary.contains('\x1b'));
    assert!(summary.len() <= 2048);
}

#[tokio::test]
async fn spawn_captures_nonzero_exit_and_stderr_tail() {
    use crate::stdio_rpc::StdioSpawnConfig;
    use std::time::Duration;

    #[cfg(windows)]
    let (program, args) = (
        PathBuf::from("cmd"),
        vec![
            "/C".to_owned(),
            "echo codex-auth-missing 1>&2 & exit /B 7".to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        PathBuf::from("sh"),
        vec![
            "-c".to_owned(),
            "echo codex-auth-missing 1>&2; exit 7".to_owned(),
        ],
    );

    let cfg = StdioSpawnConfig {
        program,
        args,
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        max_line_bytes: 1024 * 1024,
    };
    let peer = StdioRpcPeer::spawn(&cfg).expect("spawn diagnostic test child");
    let summary = peer
        .flush_diagnostic_summary(Duration::from_secs(3))
        .await
        .expect("child diagnostic summary");
    assert!(summary.contains("exit code 7"), "{summary}");
    assert!(summary.contains("codex-auth-missing"), "{summary}");
}

#[tokio::test]
async fn oversized_stderr_line_does_not_close_pipe_and_secret_env_is_redacted() {
    use crate::stdio_rpc::StdioSpawnConfig;
    use std::time::Duration;

    let (client_read, _server_write) = tokio::io::duplex(1024);
    let (_server_read, client_write) = tokio::io::duplex(1024);
    let (stderr_read, mut stderr_write) = tokio::io::duplex(128 * 1024);
    let peer = StdioRpcPeer::from_io_with_stderr(
        client_read,
        client_write,
        stderr_read,
        1024 * 1024,
        None,
    );

    let mut huge = "X".repeat(70 * 1024);
    huge.push('\n');
    stderr_write.write_all(huge.as_bytes()).await.unwrap();
    stderr_write
        .write_all(b"recovered-after-huge-line\n")
        .await
        .unwrap();
    drop(stderr_write);

    let summary = peer
        .flush_diagnostic_summary(Duration::from_secs(2))
        .await
        .expect("summary present after huge stderr line");
    let recent = peer.recent_stderr();
    assert_eq!(
        recent,
        vec![
            "[stderr line exceeded 64 KiB limit]".to_owned(),
            "recovered-after-huge-line".to_owned()
        ]
    );
    assert!(summary.contains("recovered-after-huge-line"), "{summary}");

    // Also verify key-bearing env vars are redacted in child stderr.
    #[cfg(windows)]
    let (program, args) = (
        PathBuf::from("cmd"),
        vec![
            "/C".to_owned(),
            "echo failed with token sk-super-secret-value-1234 1>&2 & exit /B 2".to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        PathBuf::from("sh"),
        vec![
            "-c".to_owned(),
            "echo failed with token sk-super-secret-value-1234 1>&2; exit 2".to_owned(),
        ],
    );
    let cfg = StdioSpawnConfig {
        program,
        args,
        cwd: std::env::temp_dir(),
        env: vec![(
            "CODEX_API_KEY".to_owned(),
            "sk-super-secret-value-1234".to_owned(),
        )],
        max_line_bytes: 1024 * 1024,
    };
    let secret_peer = StdioRpcPeer::spawn(&cfg).expect("spawn redaction test child");
    let secret_summary = secret_peer
        .flush_diagnostic_summary(Duration::from_secs(3))
        .await
        .expect("secret child summary");
    assert!(!secret_summary.contains("sk-super-secret-value-1234"));
    assert!(secret_summary.contains("[REDACTED]"), "{secret_summary}");
}

mod continuations;
