use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use crate::adapters::{
    DynamicToolDisposition, StatefulDialect, StatefulStreamEvent, StatefulTurnInput,
    execute_session_turn_step, open_dialect_session, run_turn_on_peer,
};
use crate::sessions::SessionKind;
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
                // An older Codex does not know the request.
                "config/read" => {
                    let resp = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown"}});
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
    let mut usage = crate::adapters::TurnUsage::default();
    for event in &events {
        usage.record(event);
    }
    let sample = usage.codex_context().expect("legacy last-only usage");
    assert_eq!(sample, usage.total());
    assert_eq!(sample.input_tokens, 20);
    assert_eq!(sample.cached_read_tokens, 80);
    assert_eq!(sample.total_prompt_tokens(), 100);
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

/// Of two sessions in one process, the client of one stops reading. That one loses its session and
/// what it had not read, and its turn fails. The other goes on.
#[tokio::test(start_paused = true)]
async fn a_session_that_stops_reading_does_not_hold_up_another() {
    for (dialect, kind) in [
        (StatefulDialect::GrokAcp, SessionKind::Acp),
        (StatefulDialect::CodexAppServer, SessionKind::CodexThread),
    ] {
        let (client_read, mut cli) = tokio::io::duplex(1024);
        let (cli_input, client_write) = tokio::io::duplex(1024);
        let process =
            StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None).serve(kind, 2_000);
        let (ended_tx, ended) = oneshot::channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(cli_input).lines();
            let mut sessions = vec!["healthy", "slow"];
            let (mut prompt, mut ended_tx) = (Value::Null, Some(ended_tx));
            while let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).expect("valid rpc");
                let (id, mut out) = (req["id"].clone(), Vec::new());
                let answer = |id: &Value, result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
                match req["method"].as_str().unwrap_or_default() {
                    // It opens these two and answers no other.
                    "config/read" if sessions.is_empty() => {}
                    "session/new" | "thread/start" => {
                        if let Some(name) = sessions.pop() {
                            let opened = json!({"sessionId": name, "thread": {"id": name}});
                            out.push(answer(&id, opened));
                        }
                    }
                    method @ ("session/prompt" | "turn/start") => {
                        if method == "turn/start" {
                            out.push(answer(&id, json!({})));
                        }
                        prompt = id;
                        for (name, count) in [("slow", 100), ("healthy", 1)] {
                            let text = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "x"}});
                            out.extend((0..count).map(|_| match kind {
                                SessionKind::Acp => json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": name, "update": text}}),
                                SessionKind::CodexThread => json!({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": name, "delta": "x"}}),
                            }));
                        }
                    }
                    // A CLI then answers for the prompt as if the turn was done.
                    "session/close" | "thread/unsubscribe" => {
                        out.push(answer(&prompt, json!({"stopReason": "cancelled"})));
                        if let Some(ended) = ended_tx.take() {
                            ended.send(req["params"].clone()).unwrap();
                        }
                    }
                    _ => out.push(answer(&id, json!({}))),
                }
                for record in out {
                    let line = format!("{record}\n");
                    cli.write_all(line.as_bytes()).await.unwrap();
                }
            }
        });
        let (slow, healthy) = (process.share(), process.share());
        let input = StatefulTurnInput {
            dialect,
            model: String::new(),
            effort: None,
            system_instructions: None,
            prompt_text: "ping".to_owned(),
            images: Vec::new(),
            cwd: PathBuf::from("."),
            mcp_servers: Vec::new(),
            dynamic_tools: Vec::new(),
            base_url: None,
        };
        let init = json!({});
        let slow_session = open_dialect_session(&slow, &init, &input, false, true).await;
        let mut handle = slow_session.expect("opened");
        let healthy_session = open_dialect_session(&healthy, &init, &input, false, true).await;
        healthy_session.expect("opened");

        let (events, mut taken) = mpsc::channel(1);
        let turn = tokio::spawn(async move {
            let (_running, mut suspend) = watch::channel(false);
            let done = execute_session_turn_step(
                &slow,
                &mut handle,
                &HashSet::new(),
                "",
                None,
                None,
                "ping",
                &[],
                &events,
                &mut suspend,
                &mut |_, _| async { DynamicToolDisposition::SuspendToClient },
            )
            .await;
            (slow, done.expect_err("a cut answer is no complete one"))
        });
        let message = healthy.next_inbound().await.expect("its own message");
        assert!(message.params.to_string().contains("healthy"));
        assert!(ended.await.unwrap().to_string().contains("slow"));
        // Its client reads on at last.
        let mut kept = 0;
        while taken.recv().await.is_some() {
            kept += 1;
        }
        assert!(kept < 5, "{kept} messages were kept");
        let (slow, err) = turn.await.unwrap();
        slow.blame(&err);
        assert!(slow.is_closed() && !healthy.is_closed());

        // The CLI opens no more. After ten seconds it is not asked again, also when nobody waits.
        for takes_sessions in [true, false] {
            assert!(process.takes_sessions());
            let late = process.share();
            let open = open_dialect_session(&late, &init, &input, false, true);
            let patience = std::time::Duration::from_secs(6);
            assert!(tokio::time::timeout(patience, open).await.is_err());
            assert_eq!(process.takes_sessions(), takes_sessions);
        }
    }
}

mod codebuddy;
mod resent;
