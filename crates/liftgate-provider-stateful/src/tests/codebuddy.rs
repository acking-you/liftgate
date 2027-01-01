use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::stdio_rpc::{StatefulRpcError, UpstreamFailure};

/// A scripted `codebuddy --acp`: records what it was sent, then answers the prompt with
/// `prompt_answer`, after a credit report.
fn spawn_codebuddy(
    server_read: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    mut server_write: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    prompt_answer: Value,
) -> Arc<Mutex<Vec<Value>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        let mut lg = false;
        let mut printed = false;
        let mut waiting = None;
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            log.lock().expect("log").push(req.clone());
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let mut out = Vec::new();
            let mut complete = None;
            match req.get("method").and_then(Value::as_str).unwrap_or("") {
                "initialize" => {
                    out.push(json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1}}));
                }
                "session/new" => {
                    lg = req
                        .pointer("/params/mcpServers/0/name")
                        .and_then(Value::as_str)
                        == Some("lg");
                    out.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "cb_1",
                            "update": {
                                "sessionUpdate": "config_option_update",
                                "configOptions": [
                                    {
                                        "type": "select",
                                        "id": "model",
                                        "currentValue": "glm-5",
                                        "options": [
                                            {
                                                "value": "glm-5",
                                                "name": "GLM-5",
                                                "_meta": {
                                                    "supportsImages": true,
                                                    "supportsReasoning": false,
                                                    "maxInputTokens": 300000
                                                }
                                            },
                                            {
                                                "value": "gpt-6.2-astra",
                                                "name": "GPT-6.2-Astra",
                                                "_meta": {
                                                    "supportsImages": true,
                                                    "supportsReasoning": true,
                                                    "maxInputTokens": 1000000,
                                                    "defaultContextWindow": 272000
                                                }
                                            }
                                        ]
                                    }
                                ]
                            }
                        }
                    }));
                    out.push(json!({"jsonrpc": "2.0", "id": id, "result": {
                        "sessionId": "cb_1",
                        "models": {
                            "availableModels": [
                                {
                                    "modelId": "glm-5",
                                    "name": "GLM-5",
                                    "_meta": {
                                        "supportsImages": true,
                                        "supportsReasoning": false,
                                        "maxInputTokens": 300000
                                    }
                                },
                                {
                                    "modelId": "gpt-6.2-astra",
                                    "name": "GPT-6.2-Astra",
                                    "_meta": {
                                        "effortOptions": [{"value":"low"},{"value":"high"},{"value":"max"}],
                                        "supportsImages": true,
                                        "supportsReasoning": true,
                                        "maxInputTokens": 1000000,
                                        "defaultContextWindow": 272000
                                    }
                                },
                                {
                                    "modelId": "fixed-thinking",
                                    "_meta": {"supportsReasoning": true, "supportsReasoningEffort": false}
                                }
                            ]
                        }
                    }}));
                }
                "session/set_model" => {
                    // Only the reasoning model advertises this setting, on switch.
                    out.push(json!({"jsonrpc":"2.0", "method":"session/update","params":{
                        "sessionId":"cb_1", "update": {
                            "sessionUpdate":"config_option_update",
                            "configOptions":[
                                {"id":"model","currentValue":req["params"]["modelId"]},
                                {"id":"thought_level", "currentValue":"low",
                                  "options":[{"value":"low"},{"value":"high"}]}
                            ]
                        }
                    }}));
                    out.push(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                }
                "session/set_config_option" => {
                    out.push(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                }
                "session/prompt" if lg && !printed => {
                    printed = true;
                    for text in [
                        "hello <too",
                        "l_calls:6124c78e>\n<tool_call:6124c78e>mcp__",
                        "lg__search_client_tools</tool_call:6124c78e></tool_calls:6124c78e>",
                    ] {
                        out.push(json!({"jsonrpc":"2.0","method":"session/update","params":{
                            "sessionId":"cb_1","update":{"sessionUpdate":"agent_message_chunk",
                                "content":{"type":"text","text":text}}
                        }}));
                    }
                    out.push(json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}));
                }
                "session/prompt" if lg => {
                    waiting = Some(id);
                    for (request, session, name) in [
                        ("allow-lg", "cb_1", "mcp__lg__search_client_tools"),
                        ("deny-session", "cb_2", "mcp__lg__search_client_tools"),
                        ("deny-local", "cb_1", "Bash"),
                    ] {
                        let mut call = json!({"_meta":{"codebuddy.ai/toolName":name}});
                        if request == "deny-local" {
                            call["title"] = json!("mcp__lg__search_client_tools");
                        }
                        out.push(json!({"jsonrpc":"2.0","method":"session/request_permission",
                            "id":request, "params":{"sessionId":session, "toolCall":call, "options":[
                                {"kind":"allow_always","optionId":"always"},
                                {"kind":"allow_once","optionId":"once"},
                                {"kind":"reject_once","optionId":"deny"}
                            ]}}));
                    }
                }
                "session/prompt" => complete = Some(id),
                _ if id == "deny-local" => complete = waiting.take(),
                _ => {}
            }
            if let Some(id) = complete {
                out.push(
                    json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": "cb_1",
                        "update": {"sessionUpdate": "agent_message_chunk",
                                   "content": {"type": "text", "text": "hi"}}
                    }}),
                );
                // CodeBuddy 2.191: one request, two model calls, usage under `_meta.usage`;
                // the first call reports twice.
                for (message, credit) in [("msg-1", 0.75), ("msg-2", 0.25), ("msg-1", 0.75)] {
                    out.push(
                        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                            "sessionId": "cb_1",
                            "update": {"sessionUpdate": "usage_update",
                                       "used": 100, "size": 960_000,
                                       "_meta": {
                                           "codebuddy.ai/requestId": "req-9",
                                           "codebuddy.ai/messageId": message,
                                           "usage": {
                                               "prompt_tokens": 30,
                                               "completion_tokens": 5,
                                               "prompt_tokens_details": {"cached_tokens": 10},
                                               "completion_tokens_details": {"reasoning_tokens": 2},
                                               "cache_read_input_tokens": 10,
                                               "credit": credit,
                                               "original_credit": credit
                                           }
                                       }}
                        }}),
                    );
                }
                let mut answer = prompt_answer.clone();
                answer["jsonrpc"] = json!("2.0");
                answer["id"] = id;
                out.push(answer);
            }
            for msg in out {
                if server_write
                    .write_all(format!("{msg}\n").as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    });
    seen
}

fn codebuddy_input() -> StatefulTurnInput {
    StatefulTurnInput {
        dialect: StatefulDialect::CodeBuddyAcp,
        model: liftgate_types::provider::CODEBUDDY_DEFAULT_MODEL.to_owned(),
        effort: None,
        system_instructions: Some("Be brief.".to_owned()),
        prompt_text: "ping".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: Vec::new(),
        base_url: None,
    }
}

#[tokio::test]
async fn codebuddy_turn_uses_native_mcp_keeps_the_cli_model_and_reports_credits()
-> Result<(), StatefulRpcError> {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let seen = spawn_codebuddy(
        server_read,
        server_write,
        json!({"result": {"stopReason": "end_turn"}}),
    );
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, mut rx) = mpsc::channel(32);
    let mut input = codebuddy_input();
    input
        .mcp_servers
        .push(liftgate_types::acp::McpServerConfig {
            name: "lg".to_owned(),
            transport_type: Some("http".to_owned()),
            url: Some("http://127.0.0.1:8787/mcp/test".to_owned()),
            headers: Some(Vec::new()),
            command: None,
            args: Vec::new(),
        });
    run_turn_on_peer(&peer, &input, &tx).await?;
    drop(tx);
    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev?);
    }
    let text: String = events
        .iter()
        .filter_map(|ev| match ev {
            StatefulStreamEvent::TextDelta(chunk) => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "hello hi");
    assert!(events.contains(&StatefulStreamEvent::Credits {
        request_id: Some("msg-1".to_owned()),
        credits_milli: 750,
    }));
    assert!(events.contains(&StatefulStreamEvent::Credits {
        request_id: Some("msg-2".to_owned()),
        credits_milli: 250,
    }));
    // Each call counts once, however often it reports.
    let mut turn_usage = crate::adapters::TurnUsage::default();
    for ev in &events {
        turn_usage.record(ev);
    }
    assert_eq!(
        turn_usage.total(),
        liftgate_types::acp::AcpUsage {
            total_tokens: 70,
            input_tokens: 40,
            output_tokens: 10,
            thought_tokens: 4,
            cached_read_tokens: 20,
            cached_write_tokens: 0,
            cache_creation: Default::default(),
        }
    );
    assert!(
        !events
            .iter()
            .any(|ev| matches!(ev, StatefulStreamEvent::Usage { .. }))
    );

    let first_seen = seen.lock().expect("log").clone();
    let prompts: Vec<_> = first_seen
        .iter()
        .filter(|r| r["method"] == "session/prompt")
        .collect();
    assert_eq!(prompts.len(), 2);
    assert!(prompts.last().is_some_and(|p| {
        let correction = p.to_string();
        p["params"]["sessionId"] == "cb_1"
            && !correction.contains("ping")
            && !correction.contains("6124c78e")
    }));
    for (request, option) in [
        ("allow-lg", "once"),
        ("deny-session", "deny"),
        ("deny-local", "deny"),
    ] {
        assert!(
            first_seen
                .iter()
                .any(|r| r["id"] == request && r["result"]["outcome"]["optionId"] == option)
        );
    }
    let method = |m: &str| first_seen.iter().find(|r| r["method"] == m).cloned();
    let init = method("initialize").expect("initialize");
    assert!(
        init["params"].get("_meta").is_none(),
        "no Grok _meta: {init}"
    );
    let new = method("session/new").expect("session/new");
    assert!(new["params"].get("_meta").is_none(), "no Grok _meta: {new}");
    assert!(
        new["params"].get("tools").is_none(),
        "no Grok tool list: {new}"
    );
    // The stand-in model keeps the CLI's own selection.
    assert!(method("session/set_model").is_none());
    // The system prompt rides in the first prompt, never on argv or in `_meta`.
    let prompt = method("session/prompt").expect("session/prompt");
    assert!(prompt.to_string().contains("Be brief."), "{prompt}");

    let initial =
        crate::adapters::start_dialect_session(&peer, &codebuddy_input(), false, false).await?;
    let (entries, _) = initial.codebuddy_catalog();
    use liftgate_types::canonical::ReasoningEffort::{High, Low, Max};
    assert_eq!(
        entries[1].efforts.as_deref(),
        Some([High, Low, Max].as_slice())
    );
    let handle = crate::adapters::start_dialect_session(
        &peer,
        &StatefulTurnInput {
            model: "gpt-6.2-astra".to_owned(),
            effort: Some(liftgate_types::canonical::ReasoningEffort::High),
            ..codebuddy_input()
        },
        false,
        false,
    )
    .await?;
    let (catalog, cli_model) = handle.codebuddy_catalog();
    assert_eq!(cli_model, Some("glm-5"));
    assert_eq!(catalog.len(), 3);
    assert_eq!(catalog[0].max_input_tokens, Some(300_000));
    assert_eq!(catalog[1].default_context_window, Some(272_000));
    // The post-switch option narrows the initial list on this CLI.
    assert_eq!(catalog[1].efforts.as_ref().map(Vec::len), Some(2));
    // A fixed model may receive the same session-wide setting but must
    // never be sent an unsupported effort command.
    for id in ["glm-5", "fixed-thinking"] {
        let _fixed = crate::adapters::start_dialect_session(
            &peer,
            &StatefulTurnInput {
                model: id.to_owned(),
                effort: Some(liftgate_types::canonical::ReasoningEffort::Low),
                ..codebuddy_input()
            },
            false,
            false,
        )
        .await?;
    }
    let seen2 = seen.lock().expect("log");
    let cfg_call = seen2
        .iter()
        .rfind(|r| r["method"] == "session/set_config_option")
        .expect("thought_level set");
    assert_eq!(cfg_call["params"]["configId"], "thought_level");
    assert_eq!(cfg_call["params"]["value"], "high");
    Ok(())
}

#[tokio::test]
async fn codebuddy_quota_refusal_on_the_prompt_is_a_typed_upstream_failure() {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let _seen = spawn_codebuddy(
        server_read,
        server_write,
        json!({"error": {"code": 6004, "message": "quota", "data": {
            "quota": {"status": "exhausted", "resetAt": 1_790_000_000u64}
        }}}),
    );
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, _rx) = mpsc::channel(32);
    let res = run_turn_on_peer(&peer, &codebuddy_input(), &tx).await;
    match res {
        Err(StatefulRpcError::Upstream {
            kind: UpstreamFailure::QuotaExhausted,
            refusal: Some(refusal),
            ..
        }) => assert_eq!(refusal.resets_at_unix_ms, Some(1_790_000_000_000)),
        other => panic!("expected an exhausted quota, got {other:?}"),
    }
}
