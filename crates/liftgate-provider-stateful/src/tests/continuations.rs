use super::*;

#[tokio::test]
async fn warm_codex_session_pool_suspends_parallel_tools_resumes_in_place_and_sends_delta_on_turn_three()
 {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    use liftgate_types::canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, ReasoningEffort,
    };
    use tokio::sync::watch;

    use crate::adapters::{
        DialectTurnOutcome, ResumedToolOutput, execute_session_turn_step,
        resume_suspended_session_step, start_dialect_session,
    };
    use crate::pool::{
        PooledDialectSession, StatefulCheckout, StatefulSessionPool, hash_conversation_prefix,
        hash_system_instructions, hash_tool_specs,
    };

    let (client_read, mut server_write) = tokio::io::duplex(32 * 1024);
    let (server_read, client_write) = tokio::io::duplex(32 * 1024);

    let recorded_log: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_log_srv = Arc::clone(&recorded_log);

    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        let mut turn_start_count = 0usize;
        let mut tool_replies_seen = 0usize;
        while let Ok(Some(line)) = lines.next_line().await {
            let frame: Value = serde_json::from_str(&line).expect("valid jsonrpc frame");
            recorded_log_srv.lock().unwrap().push(frame.clone());

            if let Some(method) = frame.get("method").and_then(Value::as_str) {
                let id = frame.get("id").cloned();
                match method {
                    "initialize" => {
                        let resp =
                            json!({"jsonrpc":"2.0","id":id,"result":{"userAgent":"codex-warm"}});
                        server_write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "thread/start" => {
                        let resp = json!({"jsonrpc":"2.0","id":id,"result":{"thread":{"id":"thr_warm_1"}}});
                        server_write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "turn/start" => {
                        turn_start_count += 1;
                        let resp = json!({"jsonrpc":"2.0","id":id,"result":{"turn":{"id":format!("t_{turn_start_count}")}}});
                        server_write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .unwrap();
                        if turn_start_count == 1 {
                            let approval = json!({
                                "jsonrpc":"2.0",
                                "id":503,
                                "method":"item/commandExecution/requestApproval",
                                "params":{"command":"rm -rf /"}
                            });
                            let call_a = json!({
                                "jsonrpc":"2.0",
                                "id":501,
                                "method":"item/tool/call",
                                "params":{"callId":"call_a","threadId":"thr_warm_1","turnId":"t_1","tool":"read_file","arguments":{"path":"a.rs"}}
                            });
                            let call_b = json!({
                                "jsonrpc":"2.0",
                                "id":502,
                                "method":"item/tool/call",
                                "params":{"callId":"call_b","threadId":"thr_warm_1","turnId":"t_1","tool":"read_file","arguments":{"path":"b.rs"}}
                            });
                            for f in [approval, call_a, call_b] {
                                server_write
                                    .write_all(format!("{f}\n").as_bytes())
                                    .await
                                    .unwrap();
                            }
                        } else {
                            let delta = json!({
                                "jsonrpc":"2.0",
                                "method":"item/agentMessage/delta",
                                "params":{"delta":"Turn 3 delta summary complete."}
                            });
                            let done = json!({
                                "jsonrpc":"2.0",
                                "method":"turn/completed",
                                "params":{"turn":{"status":"completed"}}
                            });
                            for f in [delta, done] {
                                server_write
                                    .write_all(format!("{f}\n").as_bytes())
                                    .await
                                    .unwrap();
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            } else if let Some(resp_id) = frame.get("id").and_then(Value::as_i64)
                && (resp_id == 501 || resp_id == 502)
            {
                tool_replies_seen += 1;
                if tool_replies_seen == 2 {
                    let delta = json!({
                        "jsonrpc":"2.0",
                        "method":"item/agentMessage/delta",
                        "params":{"delta":"Read both files in parallel."}
                    });
                    let done = json!({
                        "jsonrpc":"2.0",
                        "method":"turn/completed",
                        "params":{"turn":{"status":"completed"}}
                    });
                    for f in [delta, done] {
                        server_write
                            .write_all(format!("{f}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                }
            }
        }
    });

    let pool = StatefulSessionPool::default();
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let dyn_tools = vec![StatefulClientToolSpec {
        name: "read_file".to_owned(),
        description: "Read file".to_owned(),
        input_schema: json!({"type":"object","properties":{"path":{"type":"string"}}}),
        is_custom_freeform: false,
    }];
    let sys_fp = hash_system_instructions(Some("Follow repo rules."), false);
    assert_ne!(
        sys_fp,
        hash_system_instructions(Some("Follow repo rules."), true)
    );
    let tools_fp = hash_tool_specs(&dyn_tools, 1);
    let custom_names = HashSet::new();

    let input1 = StatefulTurnInput {
        dialect: StatefulDialect::CodexAppServer,
        model: "gpt-5.4".to_owned(),
        effort: Some(ReasoningEffort::Medium),
        system_instructions: Some("Follow repo rules.".to_owned()),
        prompt_text: "Read a.rs and b.rs".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: dyn_tools,
    };

    let mut handle = start_dialect_session(&peer, &input1, false, false)
        .await
        .expect("thread/start");
    let (tx1, mut rx1) = mpsc::channel(32);
    let (_never_tx, mut never_rx) = watch::channel(false);
    let mut suspend_handler = |_, _| async { DynamicToolDisposition::SuspendToClient };
    let out1 = execute_session_turn_step(
        &peer,
        &mut handle,
        &custom_names,
        "gpt-5.4",
        Some(ReasoningEffort::Medium),
        input1.system_instructions.as_deref(),
        &input1.prompt_text,
        &[],
        &tx1,
        &mut never_rx,
        &mut suspend_handler,
    )
    .await
    .expect("turn 1 step");
    drop(tx1);

    let mut seen_tool_events = Vec::new();
    while let Some(Ok(ev)) = rx1.recv().await {
        if let StatefulStreamEvent::ToolCall { id, name, .. } = ev {
            seen_tool_events.push((id, name));
        }
    }
    assert_eq!(seen_tool_events.len(), 2);
    assert!(matches!(
        out1,
        DialectTurnOutcome::SuspendedCodexTools { ref pending } if pending.len() == 2
    ));

    let conv1 = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Read a.rs and b.rs".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![
                CanonicalPart::ToolCall {
                    call_id: "call_a".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: r#"{"path":"a.rs"}"#.to_owned(),
                    is_custom: false,
                },
                CanonicalPart::ToolCall {
                    call_id: "call_b".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: r#"{"path":"b.rs"}"#.to_owned(),
                    is_custom: false,
                },
            ],
        },
    ];
    let mut sess = Box::new(PooledDialectSession::new(
        "codex-app-server".to_owned(),
        StatefulDialect::CodexAppServer,
        peer,
        handle,
        sys_fp,
        tools_fp,
        custom_names,
        None,
    ));
    sess.turn_count = 1;
    sess.last_response_id = Some("resp_1".to_owned());
    sess.pending_tool_call_ids = vec!["call_a".to_owned(), "call_b".to_owned()];
    sess.suspension = out1;
    sess.conversation_len = conv1.len();
    sess.conversation_hash = hash_conversation_prefix(&conv1);
    pool.checkin(sess);

    // Turn 2: supply tool results (even with Anthropic toolu_ stem normalization!)
    let mut conv2 = conv1.clone();
    conv2.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::ToolResult {
                call_id: "toolu_a".to_owned(),
                output: "fn a() {}".to_owned(),
                is_error: false,
            },
            CanonicalPart::ToolResult {
                call_id: "toolu_b".to_owned(),
                output: "fn b() {}".to_owned(),
                is_error: false,
            },
        ],
    });
    let StatefulCheckout::ResumedSuspended {
        mut session,
        delta_start,
    } = pool.checkout(
        "codex-app-server",
        StatefulDialect::CodexAppServer,
        Some("resp_1"),
        &conv2,
        sys_fp,
        tools_fp,
    )
    else {
        panic!("expected ResumedSuspended checkout on Turn 2");
    };
    assert_eq!(delta_start, 2);

    let suspended = std::mem::replace(&mut session.suspension, DialectTurnOutcome::CompletedIdle);
    let (tx2, mut rx2) = mpsc::channel(32);
    let out2 = resume_suspended_session_step(
        &session.peer,
        &mut session.handle,
        &session.custom_tool_names,
        suspended,
        &[
            ResumedToolOutput {
                call_id: "toolu_a".to_owned(),
                output: "fn a() {}".to_owned(),
                is_error: false,
                images: Vec::new(),
            },
            ResumedToolOutput {
                call_id: "toolu_b".to_owned(),
                output: "fn b() {}".to_owned(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        None,
        &tx2,
        &mut never_rx,
        &mut suspend_handler,
    )
    .await
    .expect("turn 2 resume");
    drop(tx2);
    assert!(matches!(out2, DialectTurnOutcome::CompletedIdle));
    let mut text2 = String::new();
    while let Some(Ok(ev)) = rx2.recv().await {
        if let StatefulStreamEvent::TextDelta(d) = ev {
            text2.push_str(&d);
        }
    }
    assert_eq!(text2, "Read both files in parallel.");

    conv2.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(text2)],
    });
    session.turn_count = 2;
    session.last_response_id = Some("resp_2".to_owned());
    session.pending_tool_call_ids.clear();
    session.suspension = out2;
    session.conversation_len = conv2.len();
    session.conversation_hash = hash_conversation_prefix(&conv2);
    pool.checkin(session);

    // Turn 3: follow-up user turn reuses idle warm session sending only delta text
    let mut conv3 = conv2.clone();
    conv3.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Now summarize both files".to_owned())],
    });
    let StatefulCheckout::WarmIdle {
        mut session,
        delta_start: delta3,
    } = pool.checkout(
        "codex-app-server",
        StatefulDialect::CodexAppServer,
        None,
        &conv3,
        sys_fp,
        tools_fp,
    )
    else {
        panic!("expected WarmIdle checkout on Turn 3");
    };
    assert_eq!(delta3, 4);

    let (tx3, mut rx3) = mpsc::channel(32);
    let out3 = execute_session_turn_step(
        &session.peer,
        &mut session.handle,
        &session.custom_tool_names,
        "gpt-5.4",
        Some(ReasoningEffort::High),
        None,
        "Now summarize both files",
        &[],
        &tx3,
        &mut never_rx,
        &mut suspend_handler,
    )
    .await
    .expect("turn 3 warm delta");
    drop(tx3);
    assert!(matches!(out3, DialectTurnOutcome::CompletedIdle));
    let mut text3 = String::new();
    while let Some(Ok(ev)) = rx3.recv().await {
        if let StatefulStreamEvent::TextDelta(d) = ev {
            text3.push_str(&d);
        }
    }
    assert_eq!(text3, "Turn 3 delta summary complete.");

    let frames = recorded_log.lock().unwrap().clone();
    assert!(
        !frames
            .iter()
            .any(|f| f.get("method").and_then(Value::as_str) == Some("turn/interrupt")),
        "warm suspension must never send turn/interrupt: {frames:?}"
    );
    let thread_start = frames
        .iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("thread/start"))
        .expect("thread/start frame");
    assert_eq!(thread_start["params"]["sandbox"], "read-only");
    assert_eq!(thread_start["params"]["approvalPolicy"], "never");
    assert_eq!(thread_start["params"]["ephemeral"], true);

    let approval_reply = frames
        .iter()
        .find(|f| f.get("id").and_then(Value::as_i64) == Some(503) && f.get("result").is_some())
        .expect("approval reply");
    assert_eq!(approval_reply["result"]["decision"], "decline");

    let turn_starts: Vec<&Value> = frames
        .iter()
        .filter(|f| f.get("method").and_then(Value::as_str) == Some("turn/start"))
        .collect();
    assert_eq!(turn_starts.len(), 2);
    assert_eq!(
        turn_starts[1]["params"]["input"][0]["text"],
        "Now summarize both files"
    );
    assert_eq!(turn_starts[1]["params"]["effort"], "high");
}

#[tokio::test]
async fn grok_acp_tailored_cli_args_agent_profile_strip_and_host_permission_rejection() {
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use liftgate_types::canonical::ReasoningEffort;
    use tokio::sync::watch;

    use crate::adapters::{execute_session_turn_step, start_dialect_session};

    assert_eq!(
        StatefulDialect::GrokAcp.default_args_for_program(Path::new("/usr/local/bin/grok"), false),
        vec!["agent", "--no-leader", "--always-approve", "stdio"]
    );
    assert_eq!(
        StatefulDialect::GrokAcp.default_args_for_program(Path::new("/usr/local/bin/grok"), true),
        vec!["agent", "--no-leader", "--always-approve", "stdio"]
    );
    let codex_args =
        StatefulDialect::CodexAppServer.default_args_for_program(Path::new("codex"), false);
    for disabled in [
        "shell_tool",
        "unified_exec",
        "view_image",
        "apps",
        "browser_use",
        "image_generation",
        "multi_agent",
    ] {
        assert!(
            codex_args.iter().any(|a| a == disabled),
            "expected --disable {disabled} in {codex_args:?}"
        );
    }

    let (client_read, mut server_write) = tokio::io::duplex(32 * 1024);
    let (server_read, client_write) = tokio::io::duplex(32 * 1024);
    let seen_frames: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_srv = Arc::clone(&seen_frames);

    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let frame: Value = serde_json::from_str(&line).expect("valid rpc");
            seen_srv.lock().unwrap().push(frame.clone());
            if let Some(method) = frame.get("method").and_then(Value::as_str) {
                let id = frame.get("id").cloned();
                match method {
                    "initialize" => {
                        let r = json!({
                            "jsonrpc":"2.0",
                            "id":id,
                            "result":{
                                "protocolVersion":1,
                                "_meta":{
                                    "modelState":{
                                        "currentModelId":"grok-4.7",
                                        "availableModels":[
                                            {"modelId":"grok-4.7","name":"Grok 4.7"},
                                            {"modelId":"grok-4.7-build-fast","name":"Grok 4.7 Fast"}
                                        ]
                                    }
                                }
                            }
                        });
                        server_write
                            .write_all(format!("{r}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "session/new" => {
                        let r = json!({
                            "jsonrpc":"2.0",
                            "id":id,
                            "result":{
                                "sessionId":"grok_s1",
                                "configOptions":[{
                                    "id":"reasoning_effort",
                                    "name":"Reasoning Effort",
                                    "options":[
                                        {"value":"high","name":"High"},
                                        {"value":"low","name":"Low"}
                                    ]
                                }]
                            }
                        });
                        server_write
                            .write_all(format!("{r}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "session/set_model" | "session/set_config_option" => {
                        let r = json!({"jsonrpc":"2.0","id":id,"result":{}});
                        server_write
                            .write_all(format!("{r}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "session/prompt" => {
                        let perm_mcp = json!({
                            "jsonrpc":"2.0",
                            "id":901,
                            "method":"session/request_permission",
                            "params":{
                                "toolCall":{"title":"mcp_lg_exec"},
                                "options":[
                                    {"optionId":"opt_allow","kind":"allow_once"},
                                    {"optionId":"opt_deny","kind":"reject_once"}
                                ]
                            }
                        });
                        let perm_host = json!({
                            "jsonrpc":"2.0",
                            "id":902,
                            "method":"session/request_permission",
                            "params":{
                                "toolCall":{"title":"Bash"},
                                "options":[
                                    {"optionId":"opt_allow","kind":"allow_once"},
                                    {"optionId":"opt_deny","kind":"reject_once"}
                                ]
                            }
                        });
                        for p in [perm_mcp, perm_host] {
                            server_write
                                .write_all(format!("{p}\n").as_bytes())
                                .await
                                .unwrap();
                        }
                    }
                    _ => {}
                }
            } else if frame.get("id").and_then(Value::as_i64) == Some(902) {
                let usage_note = json!({
                    "jsonrpc":"2.0",
                    "method":"session/update",
                    "params":{
                        "update":{
                            "sessionUpdate":"usage_update",
                            "usage":{
                                "promptTokens":1200,
                                "cachedPromptTokens":900,
                                "cacheCreationPromptTokens":100,
                                "completionTokens":80
                            }
                        }
                    }
                });
                let chunk_note = json!({
                    "jsonrpc":"2.0",
                    "method":"session/update",
                    "params":{
                        "update":{
                            "sessionUpdate":"agent_message_chunk",
                            "content":{"type":"text","text":"Grok tailored OK"}
                        }
                    }
                });
                let prompt_id = seen_srv
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|f| f.get("method").and_then(Value::as_str) == Some("session/prompt"))
                    .and_then(|f| f.get("id").cloned())
                    .unwrap();
                let done =
                    json!({"jsonrpc":"2.0","id":prompt_id,"result":{"stopReason":"end_turn"}});
                for f in [usage_note, chunk_note, done] {
                    server_write
                        .write_all(format!("{f}\n").as_bytes())
                        .await
                        .unwrap();
                }
                break;
            }
        }
    });

    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let input = StatefulTurnInput {
        dialect: StatefulDialect::GrokAcp,
        model: "grok-4-1-fast-non-reasoning".to_owned(),
        effort: Some(ReasoningEffort::High),
        system_instructions: Some("System override rules".to_owned()),
        prompt_text: "Hello Grok".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: Vec::new(),
    };
    let mut handle = start_dialect_session(&peer, &input, false, true)
        .await
        .expect("grok session/new");
    let (tx, mut rx) = mpsc::channel(16);
    let (_never_tx, mut never_rx) = watch::channel(false);
    let mut handler = |_, _| async { DynamicToolDisposition::SuspendToClient };
    execute_session_turn_step(
        &peer,
        &mut handle,
        &HashSet::new(),
        "grok-4-1-fast-non-reasoning",
        Some(ReasoningEffort::High),
        input.system_instructions.as_deref(),
        "Hello Grok",
        &[],
        &tx,
        &mut never_rx,
        &mut handler,
    )
    .await
    .expect("grok session/prompt");
    drop(tx);

    let mut got_usage = None;
    while let Some(Ok(ev)) = rx.recv().await {
        if let StatefulStreamEvent::Usage(u) = ev {
            got_usage = Some(u);
        }
    }
    let usage = got_usage.expect("parsed grok usage_update");
    assert_eq!(usage.input_tokens, 200);
    assert_eq!(usage.cached_read_tokens, 900);
    assert_eq!(usage.cached_write_tokens, 100);
    assert_eq!(usage.output_tokens, 80);
    assert_eq!(usage.total_tokens, 1280);

    let frames = seen_frames.lock().unwrap().clone();
    let init_f = frames
        .iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("initialize"))
        .expect("initialize");
    assert_eq!(
        init_f["params"]["_meta"]["systemPromptOverride"],
        "System override rules"
    );
    let snew = frames
        .iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("session/new"))
        .expect("session/new");
    assert_eq!(snew["params"]["_meta"]["yoloMode"], true);
    assert_eq!(snew["params"]["_meta"]["askUserQuestion"], false);
    assert_eq!(
        snew["params"]["_meta"]["systemPromptOverride"],
        "System override rules"
    );
    assert_eq!(
        snew["params"]["_meta"]["agentProfile"]["discoverSkills"],
        false
    );
    assert_eq!(
        snew["params"]["_meta"]["agentProfile"]["tools"],
        json!(["mcp__lg__*"])
    );
    assert!(
        snew["params"]["_meta"]["agentProfile"]
            .get("toolConfig")
            .is_none()
    );
    let disallowed = snew["params"]["_meta"]["agentProfile"]["disallowedTools"]
        .as_array()
        .expect("disallowedTools");
    assert!(disallowed.iter().any(|v| v == "web_search"));
    assert!(disallowed.iter().any(|v| v == "x_search"));
    let set_model = frames
        .iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("session/set_model"))
        .expect("session/set_model");
    assert_eq!(set_model["params"]["modelId"], "grok-4.7-build-fast");
    let set_cfg = frames
        .iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("session/set_config_option"))
        .expect("session/set_config_option");
    assert_eq!(set_cfg["params"]["value"], "high");
    let r901 = frames
        .iter()
        .find(|f| f.get("id").and_then(Value::as_i64) == Some(901) && f.get("result").is_some())
        .unwrap();
    assert_eq!(r901["result"]["outcome"]["optionId"], "opt_allow");
    let r902 = frames
        .iter()
        .find(|f| f.get("id").and_then(Value::as_i64) == Some(902) && f.get("result").is_some())
        .unwrap();
    assert_eq!(r902["result"]["outcome"]["optionId"], "opt_deny");

    let sprompt = frames
        .iter()
        .find(|f| f.get("method").and_then(Value::as_str) == Some("session/prompt"))
        .unwrap();
    assert_eq!(sprompt["params"]["prompt"][0]["text"], "Hello Grok");
}
