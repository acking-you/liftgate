use std::path::PathBuf;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::adapters::{StatefulDialect, StatefulStreamEvent, StatefulTurnInput, run_turn_on_peer};
use crate::stdio_rpc::StdioRpcPeer;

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
        base_url: None,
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
    let (effort_tx, effort_rx) = tokio::sync::oneshot::channel();
    let mut effort_tx = Some(effort_tx);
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
                    assert_eq!(req["params"]["_meta"]["yoloMode"], false);
                    let resp = json!({"jsonrpc": "2.0", "id": id, "result": {
                        "sessionId": "grok_s1",
                        "models": {"currentModelId":"grok-4", "availableModels":[
                            {"modelId":"grok-4"},
                            {"modelId":"model-high","_meta":{"supportsReasoningEffort":true,
                                "reasoningEfforts":[{"value":"low"},{"value":"max","default":true}]}}
                        ]},
                        "configOptions":[{"id":"reasoning_effort","currentValue":"high",
                            "options":[{"value":"low"},{"value":"high"}]}]
                    }});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/set_config_option" => {
                    let _ = effort_tx
                        .take()
                        .expect("set once")
                        .send(req["params"].clone());
                    let resp = json!({"jsonrpc":"2.0","id":id,"result":{"configOptions":[
                        {"id":"model","currentValue":"model-high"},{"id":"reasoning_effort","currentValue":"max"}
                    ]}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/set_model" => {
                    assert_eq!(req["params"]["modelId"], "model-high");
                    let resp = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                    server_write
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "session/prompt" => {
                    // Only the client's tools may run, whatever name a call gives itself.
                    for (tool, title, answer) in [
                        ("use_tool", "lg__exec", "once"),
                        ("use_tool", "mine__exec", "no"),
                        ("spawn_subagent", "lg__exec", "no"),
                        ("run_terminal_command", "Execute `lg__exec`", "no"),
                    ] {
                        let ask = json!({"jsonrpc": "2.0", "id": 90, "method": "session/request_permission",
                            "params": {"sessionId": "grok_s1",
                                "toolCall": {"title": title, "_meta": {"x.ai/tool": {"name": tool}}},
                                "options": [{"optionId": "always", "kind": "allow_always"},
                                    {"optionId": "once", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]}});
                        server_write
                            .write_all(format!("{ask}\n").as_bytes())
                            .await
                            .unwrap();
                        let line = lines.next_line().await.unwrap().expect("an answer");
                        let reply: Value = serde_json::from_str(&line).expect("valid rpc");
                        assert_eq!(
                            reply["result"]["outcome"]["optionId"], answer,
                            "{tool} {title}"
                        );
                    }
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
        model: "model-high".to_owned(),
        effort: Some(liftgate_types::canonical::ReasoningEffort::Max),
        system_instructions: None,
        prompt_text: "ping".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: Vec::new(),
        base_url: None,
    };
    run_turn_on_peer(&peer, &input, &tx).await.expect("turn ok");
    drop(tx);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("ok event"));
    }
    assert_eq!(
        effort_rx.await.expect("selected native effort"),
        json!({
            "sessionId":"grok_s1","configId":"reasoning_effort","value":"max"
        })
    );
    assert!(events.contains(&StatefulStreamEvent::TextDelta(
        "Hello from grok acp".to_owned()
    )));
    assert!(events.contains(&StatefulStreamEvent::Completed {
        stop_reason: "end_turn".to_owned()
    }));
}

/// Of two sessions in one process, one stops reading. It loses its session and what it had not
/// read, and the other goes on.
#[tokio::test(start_paused = true)]
async fn a_session_that_stops_reading_does_not_hold_up_another() {
    let (client_read, mut cli) = tokio::io::duplex(1024);
    let (cli_input, client_write) = tokio::io::duplex(1024);
    let process = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None)
        .serve(crate::sessions::SessionKind::Acp, 2_000);
    let cli = tokio::spawn(async move {
        let mut lines = BufReader::new(cli_input).lines();
        for session in ["slow", "healthy"] {
            let line = lines.next_line().await.unwrap().expect("a request");
            let open: Value = serde_json::from_str(&line).expect("valid rpc");
            let answer =
                json!({"jsonrpc": "2.0", "id": open["id"], "result": {"sessionId": session}});
            cli.write_all(format!("{answer}\n").as_bytes())
                .await
                .unwrap();
        }
        lines.next_line().await.unwrap().expect("a prompt");
        for (session, count) in [("slow", 100), ("healthy", 1)] {
            let update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session}});
            for _ in 0..count {
                cli.write_all(format!("{update}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
        let line = lines.next_line().await.unwrap().expect("the end of one");
        let end: Value = serde_json::from_str(&line).expect("valid rpc");
        (end, cli, lines)
    });
    let (slow, healthy) = (process.share(), process.share());
    for peer in [&slow, &healthy] {
        peer.open_session("session/new", &json!({}))
            .await
            .expect("opened");
    }
    // Its turn waits for a message when the client stops reading, and is not polled from then on.
    let mut waiting = Box::pin(slow.next_inbound());
    tokio::select! {
        biased;
        message = &mut waiting => panic!("nothing was sent yet: {message:?}"),
        () = std::future::ready(()) => {}
    }
    let prompt = json!({"sessionId": "slow"});
    let prompt = slow.start_request("session/prompt", &prompt).await.unwrap();
    let message = healthy.next_inbound().await.expect("its own message");
    assert_eq!(message.params["sessionId"], "healthy");
    assert!(waiting.await.is_none(), "nothing is kept");
    assert!(
        prompt.await.unwrap().is_err(),
        "a cut answer is no complete one"
    );
    assert!(slow.is_closed() && !healthy.is_closed());
    let (end, _cli, _lines) = cli.await.unwrap();
    assert_eq!(end["method"], "session/close");
    assert_eq!(end["params"]["sessionId"], "slow");

    // The CLI answers no more. A client that gives up soon proves nothing, a patient one does.
    let params = json!({});
    for (patience, takes_sessions) in [(9, true), (11, false)] {
        let late = process.share();
        let patience = std::time::Duration::from_secs(patience);
        let open = late.open_session("session/new", &params);
        assert!(tokio::time::timeout(patience, open).await.is_err());
        assert_eq!(process.takes_sessions(), takes_sessions);
    }
}

mod codebuddy;
