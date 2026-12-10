use super::*;

#[tokio::test]
async fn resumed_mcp_continuation_without_tools_preserves_distill_harness_and_records_spill_diff() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::CallTool {
                    usage_used: 5_000,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "exec_command".to_owned(),
                    arguments: json!({ "cmd": "cat large.log" }),
                    expect_reply_substrings: vec!["Gateway truncated tool_result:exec_command:"],
                },
                McpMockStep::FinalReply {
                    usage_used: 6_200,
                    thoughts: vec![],
                    chunks_template: vec!["Summarized spilled log.".to_owned()],
                    final_usage: AcpUsage {
                        input_tokens: 1_500,
                        output_tokens: 80,
                        cached_read_tokens: 4_500,
                        cached_write_tokens: 0,
                        thought_tokens: 20,
                        total_tokens: 6_100,
                    },
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
        MockScript::McpInteractive {
            steps: vec![McpMockStep::FinalReply {
                usage_used: 7_400,
                thoughts: vec![],
                chunks_template: vec!["Cold replay also recorded archival spill.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 7_400,
                    output_tokens: 40,
                    cached_read_tokens: 0,
                    cached_write_tokens: 0,
                    thought_tokens: 10,
                    total_tokens: 7_450,
                },
            }],
            cancelled_usage: AcpUsage::default(),
        },
    ]));

    let root = std::env::temp_dir().join(format!(
        "liftgate-spill-rewrite-e2e-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let spill_dir = root.join("spills");
    let capture_dir = root.join("captures");
    std::fs::create_dir_all(&spill_dir).unwrap();
    std::fs::create_dir_all(&capture_dir).unwrap();

    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, Some(spill_dir.clone())).await;
    state.telemetry = Arc::new(TelemetryHub::with_telemetry_config(
        liftgate_server::telemetry::TelemetryConfig {
            cache: CacheTelemetryConfig::default(),
            tool_calls: liftgate_server::tool_calls::ToolCallLimits::default(),
            context_capture: liftgate_server::context_capture::ContextCaptureConfig {
                enabled: true,
                dir: Some(capture_dir.clone()),
                ..liftgate_server::context_capture::ContextCaptureConfig::default()
            },
            pricing_path: None,
            usage_path: None,
            ..Default::default()
        },
    ));
    let telemetry = Arc::clone(&state.telemetry);
    let app = build_router(state);

    let codex_tools = json!([
        { "type": "custom", "name": "exec", "description": "Run JavaScript in Code Mode" },
        {
            "type": "function",
            "name": "exec_command",
            "description": "Run shell command",
            "parameters": {
                "type": "object",
                "properties": { "cmd": { "type": "string" } },
                "required": ["cmd"]
            }
        },
        { "type": "custom", "name": "apply_patch", "description": "Apply V4A patch" }
    ]);
    let codex_base_prompt = format!(
        "You are Codex, a coding agent.\n{}",
        "Follow the built-in harness instructions carefully. ".repeat(60)
    );

    let (status, r1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "instructions": codex_base_prompt,
            "tools": codex_tools,
            "input": "Inspect large.log"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let call_id = r1["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("exec_command call")["call_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Continuation omits `tools` so `req.detected_harness` is `None`; outbound distillation must
    // still use the suspended session's Codex harness, and >10 KB output must record spill diff.
    let big_output = (1..=300)
        .map(|i| format!("log line {i:03}: {}", "payload ".repeat(6)))
        .collect::<Vec<_>>()
        .join("\n");
    let (status, r2) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "previous_response_id": r1["id"],
            "input": [{
                "type": "function_call_output",
                "call_id": call_id,
                "output": big_output,
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, call_detail) =
        get_json(&app, &format!("/api/telemetry/tool-calls/{call_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(call_detail["output_spilled"], true);
    assert_eq!(call_detail["task_id"], r1["id"]);
    assert_eq!(call_detail["result_task_id"], r2["id"]);
    let raw_stored = call_detail["output_blocks"][0]["text"].as_str().unwrap();
    let fwd_stored = call_detail["forwarded_output"].as_str().unwrap();
    assert_eq!(raw_stored, big_output);
    assert!(fwd_stored.contains("Gateway truncated tool_result:exec_command:"));
    assert!(
        call_detail["forwarded_output_bytes"].as_u64().unwrap()
            < call_detail["output_bytes"].as_u64().unwrap()
    );
    let (_, call_list) = get_json(&app, "/api/telemetry/tool-calls").await;
    let listed_call = call_list["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rec| rec["call_id"] == call_id)
        .expect("spilled call in list");
    assert_eq!(
        listed_call["forwarded_output_bytes"],
        call_detail["forwarded_output_bytes"]
    );

    tokio::time::timeout(Duration::from_secs(5), telemetry.context_captures_written())
        .await
        .unwrap();

    let (status, ctx_detail) = get_json(
        &app,
        &format!(
            "/api/telemetry/context-captures/{}",
            r2["id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ctx_detail["record"]["spill_count"], 1);
    // A warm turn sends no session prompt of its own: the capture keeps the session's in the
    // host-prompt trace instead, and the wire summary counts only what this turn sent.
    let payload = &ctx_detail["payload"];
    assert!(payload.get("acp_system_append").is_none(), "{payload}");
    let warm_host = &payload["provider_host_prompt"];
    assert_eq!(warm_host["driver"], "agy_acp");
    assert_eq!(warm_host["disposition"], "retained_with_append");
    assert_eq!(warm_host["session_reused"], true);
    let session_prompt = warm_host["effective_system_prompt"].as_str().unwrap();
    assert!(session_prompt.contains("<api_gateway_bridge_rules>"));
    assert_eq!(
        warm_host["effective_system_bytes"].as_u64().unwrap(),
        session_prompt.len() as u64
    );
    assert!(
        warm_host["suppressed_or_neutralized"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty())
    );
    assert!(
        payload["injected_system"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{payload}"
    );
    let wire = &payload["upstream_wire"];
    assert_eq!(wire["driver"], "agy_acp");
    assert_eq!(wire["spill_enabled"], true);
    // The tool output is the only message this turn sent; it carries no system slot.
    assert_eq!(wire["raw_system_bytes"], 0, "{wire}");
    let tools_delta_bytes = payload["tools_delta_xml"].as_str().map_or(0, str::len) as u64;
    assert_eq!(
        wire["forwarded_system_bytes"].as_u64().unwrap(),
        tools_delta_bytes,
        "{wire}"
    );
    let rewrites = ctx_detail["payload"]["rewrites"].as_array().unwrap();
    assert_eq!(rewrites.len(), 2);
    assert_eq!(rewrites[0]["kind"], "prompt_distilled");
    assert_eq!(rewrites[0]["slot"], "primary_base");
    assert_eq!(rewrites[1]["kind"], "tool_result_spilled");
    assert_eq!(rewrites[1]["tool_name"], "exec_command");
    assert!(
        rewrites[1]["rewritten"]
            .as_str()
            .unwrap()
            .contains("Gateway truncated tool_result:exec_command:")
    );
    assert_eq!(rewrites[1]["original"], big_output);
    assert_eq!(rewrites[1]["rewritten"], fwd_stored);
    assert!(
        ctx_detail["payload"]["tool_calls"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );

    // Cold full-history turn carrying an archival oversized tool result also records its spill
    // rewrite and `spill_count` via `ObservedSpillSink`.
    let archival_output = (1..=2_400)
        .map(|i| format!("archival line {i:04}: {}", "payload ".repeat(7)))
        .collect::<Vec<_>>()
        .join("\n");
    let (status, r3) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "instructions": codex_base_prompt,
            "tools": codex_tools,
            "input": [
                { "type": "message", "role": "user", "content": "Inspect archival.log" },
                {
                    "type": "function_call",
                    "call_id": "call_archival_spill_1",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"cat archival.log\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_archival_spill_1",
                    "output": archival_output
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "Read archival log." }]
                },
                { "type": "message", "role": "user", "content": "Any errors in archival.log?" }
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(5), telemetry.context_captures_written())
        .await
        .unwrap();
    let (status, r3_ctx) = get_json(
        &app,
        &format!(
            "/api/telemetry/context-captures/{}",
            r3["id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(r3_ctx["record"]["spill_count"], 1);
    assert_eq!(
        r3_ctx["payload"]["provider_host_prompt"]["session_reused"],
        false
    );
    assert_eq!(
        r3_ctx["payload"]["provider_host_prompt"]["session_wire_field"],
        "session/new → _meta.antigravity.systemPrompt.append"
    );
    let r3_rewrites = r3_ctx["payload"]["rewrites"].as_array().unwrap();
    assert!(r3_rewrites.iter().any(|rw| {
        rw["kind"] == "tool_result_spilled"
            && rw["call_id"] == "call_archival_spill_1"
            && rw["tool_name"] == "exec_command"
            && rw["rewritten"]
                .as_str()
                .is_some_and(|s| s.contains("full content saved at"))
    }));

    let _ = std::fs::remove_dir_all(&root);
}

/// A warm `agy` turn whose history carries a long tool result, on a gateway that keeps no captures:
/// the turn answers and nothing is kept, so its context trace (counting every system slot of the
/// conversation) never runs.
#[tokio::test]
async fn warm_agy_turn_with_a_long_tool_result_and_no_capture_keeps_no_trace() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 5_000,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "exec_command".to_owned(),
                arguments: json!({ "cmd": "cat large.log" }),
                expect_reply_substrings: vec!["log line 300"],
            },
            McpMockStep::FinalReply {
                usage_used: 6_200,
                thoughts: vec![],
                chunks_template: vec!["Read the log.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 1_500,
                    output_tokens: 80,
                    cached_read_tokens: 4_500,
                    cached_write_tokens: 0,
                    thought_tokens: 20,
                    total_tokens: 6_100,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));
    let app = build_router(test_state_with_mcp(Arc::clone(&backend), 30, None).await);
    let tools = json!([{
        "type": "function",
        "name": "exec_command",
        "description": "Run shell command",
        "parameters": {
            "type": "object",
            "properties": { "cmd": { "type": "string" } },
            "required": ["cmd"]
        }
    }]);
    let (status, r1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "instructions": "You are Codex, a coding agent.",
            "tools": tools,
            "input": "Inspect large.log"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let call_id = r1["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("exec_command call")["call_id"]
        .clone();

    let long_output = (1..=300)
        .map(|i| format!("log line {i:03}: {}", "payload ".repeat(6)))
        .collect::<Vec<_>>()
        .join("\n");
    let (status, r2) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "previous_response_id": r1["id"],
            "tools": tools,
            "input": [{ "type": "function_call_output", "call_id": call_id, "output": long_output }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r2}");
    assert!(r2.to_string().contains("Read the log."), "{r2}");
    let (status, captures) = get_json(&app, "/api/telemetry/context-captures").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        captures["records"].as_array().is_none_or(Vec::is_empty),
        "{captures}"
    );
}

/// A developer block sent on the first turn only. The cold first turn counts it with the session
/// prompt and the `lg` server's instructions it opens the session with; the warm second turn sends
/// none of them again, so its wire summary counts none, while its host-prompt trace still shows the
/// session prompt in effect.
#[tokio::test]
async fn warm_agy_turn_counts_only_the_system_context_it_sends() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 1 ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 2 ok.".to_owned()],
        },
    ]));
    let capture_dir = std::env::temp_dir().join(format!(
        "liftgate-sent-system-context-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&capture_dir).unwrap();
    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    state.telemetry = Arc::new(TelemetryHub::with_telemetry_config(
        liftgate_server::telemetry::TelemetryConfig {
            cache: CacheTelemetryConfig::default(),
            tool_calls: liftgate_server::tool_calls::ToolCallLimits::default(),
            context_capture: liftgate_server::context_capture::ContextCaptureConfig {
                enabled: true,
                dir: Some(capture_dir.clone()),
                ..liftgate_server::context_capture::ContextCaptureConfig::default()
            },
            pricing_path: None,
            usage_path: None,
            ..Default::default()
        },
    ));
    let telemetry = Arc::clone(&state.telemetry);
    let app = build_router(state);
    let tools = json!([{
        "type": "function",
        "name": "exec_command",
        "description": "Run shell command",
        "parameters": {
            "type": "object",
            "properties": { "cmd": { "type": "string" } },
            "required": ["cmd"]
        }
    }]);
    let developer_block =
        "<permissions instructions>sandbox_mode is read-only</permissions instructions>";

    let (status, r1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "tools": tools,
            "input": [
                { "type": "message", "role": "developer", "content": developer_block },
                { "type": "message", "role": "user", "content": "Read the sandbox rules" }
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r1}");
    let (status, r2) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "previous_response_id": r1["id"],
            "tools": tools,
            "input": "Continue"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r2}");
    {
        let prompts = backend.recorded_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[1].session_id, prompts[0].session_id, "warm reuse");
        assert!(prompts[0].text_joined.contains("sandbox_mode is read-only"));
        assert!(!prompts[1].text_joined.contains("sandbox_mode is read-only"));
    }

    tokio::time::timeout(Duration::from_secs(5), telemetry.context_captures_written())
        .await
        .unwrap();
    let mut payloads = Vec::new();
    for response in [&r1, &r2] {
        let (status, detail) = get_json(
            &app,
            &format!(
                "/api/telemetry/context-captures/{}",
                response["id"].as_str().unwrap()
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        payloads.push(detail["payload"].clone());
    }
    let [cold, warm] = payloads.as_slice() else {
        panic!("two captures");
    };
    let tools_delta_bytes =
        |payload: &Value| payload["tools_delta_xml"].as_str().map_or(0, str::len);
    let wire_bytes = |payload: &Value, field: &str| {
        usize::try_from(payload["upstream_wire"][field].as_u64().unwrap()).unwrap()
    };

    let cold_host = &cold["provider_host_prompt"];
    assert_eq!(cold_host["session_reused"], false);
    let session_prompt = cold["acp_system_append"].as_str().unwrap();
    assert!(!session_prompt.is_empty());
    let cold_injected = cold["injected_system"].as_array().unwrap();
    assert_eq!(cold_injected.len(), 1, "{cold_injected:?}");
    assert_eq!(cold_injected[0]["kind"], "mcp_server_instructions");
    let cold_raw = wire_bytes(cold, "raw_system_bytes");
    assert!(cold_raw > developer_block.len(), "{cold}");
    assert_eq!(
        wire_bytes(cold, "forwarded_system_bytes"),
        cold_raw
            + session_prompt.len()
            + usize::try_from(cold_injected[0]["bytes"].as_u64().unwrap()).unwrap()
            + tools_delta_bytes(cold),
        "{}",
        cold["upstream_wire"]
    );

    let warm_host = &warm["provider_host_prompt"];
    assert_eq!(warm_host["session_reused"], true);
    assert_eq!(
        warm_host["effective_system_prompt"],
        cold_host["effective_system_prompt"]
    );
    assert_eq!(
        warm_host["effective_system_bytes"].as_u64().unwrap(),
        session_prompt.len() as u64
    );
    assert!(warm.get("acp_system_append").is_none(), "{warm}");
    assert!(
        warm["injected_system"].as_array().is_none_or(Vec::is_empty),
        "{warm}"
    );
    assert_eq!(wire_bytes(warm, "raw_system_bytes"), 0);
    assert_eq!(
        wire_bytes(warm, "forwarded_system_bytes"),
        tools_delta_bytes(warm),
        "{}",
        warm["upstream_wire"]
    );

    let _ = std::fs::remove_dir_all(&capture_dir);
}

#[tokio::test(start_paused = true)]
async fn xml_tool_calls_are_recorded_and_completed_by_the_next_request() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>".to_owned(),
                "{\"name\":\"shell\",\"arguments\":{\"cmd\":\"cargo check\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Build succeeded!".to_owned()],
        },
    ]));
    let state = test_state(Arc::clone(&backend), 30, None);
    let app = build_router(state.clone());
    let tools = json!([{
        "type": "function",
        "name": "shell",
        "description": "Execute command",
        "parameters": { "type": "object", "properties": { "cmd": { "type": "string" } } }
    }]);

    let (status, r1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5-codex",
            "stream": false,
            "instructions": "You are Codex.",
            "input": [{ "role": "user", "content": "Run cargo check" }],
            "tools": tools
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let call_id = r1["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let pending = state
        .telemetry
        .tool_call_detail(&call_id)
        .expect("recorded");
    assert_eq!(
        pending.record.status,
        liftgate_types::telemetry::ToolCallStatus::Pending
    );
    assert_eq!(pending.record.wire_tool_name, "shell");
    assert_eq!(
        pending.record.route,
        liftgate_types::telemetry::ToolCallRoute::ClientRoundtrip
    );

    let (status, _) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5-codex",
            "previous_response_id": r1["id"],
            "stream": false,
            "input": [{
                "type": "function_call_output",
                "call_id": call_id,
                "output": "Finished dev profile"
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let done = state
        .telemetry
        .tool_call_detail(&call_id)
        .expect("still recorded");
    assert_eq!(
        done.record.status,
        liftgate_types::telemetry::ToolCallStatus::Ok
    );
    assert_eq!(done.record.output_preview, "Finished dev profile");
    assert!(done.record.duration_ms.is_some());
}

#[tokio::test]
async fn distills_raw_harness_system_prompts_strictly_by_characteristic_tools_end_to_end() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Claude distilled ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Claude Turn 2 warm ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["OMP distilled ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Generic SDK untouched.".to_owned()],
        },
    ]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let _mcp_keepalive = state.config.mcp_server.clone().expect("mcp server bound");
    let app = build_router(state.clone());

    // 1. Claude Code Turn 1 -> Turn 2 (with raw 30 KB system prompt + `<env>` + custom append)
    let cc_system = json!([
        { "type": "text", "text": "x-anthropic-billing-header: cc_version=2.50.0;" },
        { "type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude." },
        {
            "type": "text",
            "text": format!(
                "Raw Claude Code CLI manual v2.50.\n{}\n<env>\nWorking directory: /workspace/app\n</env>",
                "Verbose Bash/Edit/TodoWrite paragraph.\n".repeat(700)
            )
        },
        { "type": "text", "text": "Custom team rule: keep functions short." }
    ]);
    let cc_tools = json!([
        { "name": "Bash", "input_schema": { "type": "object", "properties": { "command": { "type": "string" } } } },
        { "name": "Read", "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } } },
        { "name": "Edit", "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } } }
    ]);
    let (st1, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 1024,
            "system": cc_system,
            "tools": cc_tools,
            "messages": [{ "role": "user", "content": "hi" }]
        }),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);

    let (st2, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 1024,
            "system": cc_system,
            "tools": cc_tools,
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "Claude distilled ok." },
                { "role": "user", "content": "check status" }
            ]
        }),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);

    // 2. Oh My Pi (`omp`) on `/v1/responses` (28 KB raw instructions + internal eval prelude + `<project-context>`)
    let (st3, _) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gemini-4-carbon-high",
            "stream": false,
            "instructions": format!("You are omp's trusted coding assistant.\n{}", "OMP internal manual.\n".repeat(1200)),
            "tools": [
                { "type": "function", "name": "eval", "description": "Execute Python or JavaScript in persistent kernel with tool.<name>", "parameters": { "type": "object", "properties": { "code": { "type": "string" } } } },
                { "type": "function", "name": "edit", "parameters": { "type": "object", "properties": { "input": { "type": "string" } } } },
                { "type": "function", "name": "bash", "parameters": { "type": "object", "properties": { "command": { "type": "string" }, "pty": { "type": "boolean" }, "ready": { "type": "string" } } } }
            ],
            "input": [
                { "role": "developer", "content": "Binary analysis lives in eval's `dsm` namespace; read `help://eval/dsm` before use." },
                { "role": "developer", "content": "<project-context><repo-rules>Strict zero-copy Rust</repo-rules></project-context>" },
                { "role": "user", "content": "hi" }
            ]
        }),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);

    // 3. Generic caller WITHOUT harness tools retains full custom prompt even if wording mentions Codex/Claude
    let (st4, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 512,
            "system": format!("You are Claude Code lookalike.\n{}", "PRESERVE_GENERIC_SDK_RULE\n".repeat(120)),
            "tools": [{ "name": "fetch_invoice", "input_schema": { "type": "object" } }],
            "messages": [{ "role": "user", "content": "invoice #7" }]
        }),
    )
    .await;
    assert_eq!(st4, StatusCode::OK);

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 4);

    // Claude Code Turn 1: raw 28 KB manual stripped, `<env>` and custom append preserved, Turn 2 reuses warm session!
    assert!(
        !prompts[0]
            .text_joined
            .contains("Verbose Bash/Edit/TodoWrite paragraph")
    );
    assert!(
        prompts[0]
            .text_joined
            .contains("Working directory: /workspace/app")
    );
    assert!(
        prompts[0]
            .text_joined
            .contains("Custom team rule: keep functions short.")
    );
    assert!(prompts[0].text_joined.len() < 2_500);
    assert_eq!(prompts[1].session_id, prompts[0].session_id);
    assert!(
        !prompts[1]
            .text_joined
            .contains("Working directory: /workspace/app")
    );

    // OMP: 28 KB manual and `help://eval/dsm` stripped, `<project-context>` preserved!
    assert!(!prompts[2].text_joined.contains("OMP internal manual."));
    assert!(!prompts[2].text_joined.contains("help://eval/dsm"));
    assert!(prompts[2].text_joined.contains("Strict zero-copy Rust"));
    assert!(prompts[2].text_joined.len() < 2_500);

    // Generic caller: custom prompt preserved intact!
    assert!(prompts[3].text_joined.contains("PRESERVE_GENERIC_SDK_RULE"));
}

#[tokio::test]
async fn warm_session_survives_tool_threshold_mutations_and_literal_assistant_developer_blocks() {
    let literal_assistant = "<developer_instructions><apps_instructions>literal assistant example</apps_instructions></developer_instructions>";
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![literal_assistant.to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 2 warm ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 3 warm ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Cold replay preserves assistant literal.".to_owned()],
        },
    ]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let _mcp_keepalive = state.config.mcp_server.clone().expect("mcp server bound");
    let app = build_router(state.clone());

    let raw_sys = format!(
        "You are Claude Code, Anthropic's official CLI for Claude.\n{}",
        "Verbose CLI manual line.\n".repeat(400)
    );
    let read_only_tools = json!([
        { "name": "Read", "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } } }
    ]);
    let read_and_glob_tools = json!([
        { "name": "Read", "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } } },
        { "name": "Glob", "input_schema": { "type": "object", "properties": { "pattern": { "type": "string" } } } }
    ]);

    // Turn 1: Only `[Read]` declared (`detect_harness_by_tools == None`); assistant emits literal `<developer_instructions>`.
    let (st1, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 1024,
            "system": raw_sys,
            "tools": read_only_tools,
            "messages": [{ "role": "user", "content": "Show literal wrapper example" }]
        }),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);

    // Turn 2: Enables `[Read, Glob]` (`Some(ClaudeCode)`), replays literal assistant block, and adds a protocol developer item.
    let (st2, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 1024,
            "system": raw_sys,
            "tools": read_and_glob_tools,
            "messages": [
                { "role": "user", "content": "Show literal wrapper example" },
                { "role": "assistant", "content": literal_assistant },
                { "role": "developer", "content": "<apps_instructions>drop protocol apps</apps_instructions>\n<permissions instructions>sandbox_mode is read-only</permissions instructions>" },
                { "role": "user", "content": "Continue with Glob enabled" }
            ]
        }),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);

    // Turn 3: Drops `Glob` back to `[Read]` (`None`); warm session MUST still match prefix hash!
    let (st3, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 1024,
            "system": raw_sys,
            "tools": read_only_tools,
            "messages": [
                { "role": "user", "content": "Show literal wrapper example" },
                { "role": "assistant", "content": literal_assistant },
                { "role": "developer", "content": "<apps_instructions>drop protocol apps</apps_instructions>\n<permissions instructions>sandbox_mode is read-only</permissions instructions>" },
                { "role": "user", "content": "Continue with Glob enabled" },
                { "role": "assistant", "content": "Turn 2 warm ok." },
                { "role": "user", "content": "Continue with Read only" }
            ]
        }),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);

    // Turn 4: Cold session with `[Read, Glob]` and pre-existing literal assistant `<developer_instructions>` in history.
    let (st4, _) = post_json(
        &app,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 1024,
            "system": raw_sys,
            "tools": read_and_glob_tools,
            "messages": [
                { "role": "user", "content": "Cold history question" },
                { "role": "assistant", "content": literal_assistant },
                { "role": "user", "content": "Follow up" }
            ]
        }),
    )
    .await;
    assert_eq!(st4, StatusCode::OK);

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 4);

    // Turns 1 -> 2 -> 3 all reused the exact same warm ACP session across `[Read] -> [Read, Glob] -> [Read]`!
    assert_eq!(prompts[1].session_id, prompts[0].session_id);
    assert_eq!(prompts[2].session_id, prompts[0].session_id);
    assert!(!prompts[1].text_joined.contains("drop protocol apps"));
    assert!(prompts[1].text_joined.contains("sandbox_mode is read-only"));
    assert!(prompts[1].text_joined.contains("<client_tools_update>"));

    // Cold Turn 4 distilled the built-in system prompt while keeping the assistant's literal `<developer_instructions>` intact!
    assert!(!prompts[3].text_joined.contains("Verbose CLI manual line."));
    assert!(prompts[3].text_joined.contains(literal_assistant));
}

#[tokio::test]
async fn previous_response_id_mcp_toggle_retains_historical_developer_slots_on_cold_rebuild() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 1 ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 2 warm ok.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Turn 3 rebuilt cold ok.".to_owned()],
        },
    ]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let _mcp_keepalive = state.config.mcp_server.clone().expect("mcp server bound");
    let app = build_router(state.clone());

    let raw_codex_inst = format!(
        "You are Codex.\n{}",
        "Upstream Codex CLI manual line.\n".repeat(450)
    );
    let codex_tools = json!([
        { "type": "custom", "name": "exec", "description": "Run JS Code Mode" },
        { "type": "function", "name": "exec_command", "parameters": { "type": "object" } },
        { "type": "custom", "name": "apply_patch", "description": "Apply V4A patch" }
    ]);

    let (st1, body1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gemini-4-carbon-high",
            "store": true,
            "instructions": raw_codex_inst,
            "tools": codex_tools,
            "input": [
                { "role": "developer", "content": "<apps_instructions>drop turn1 apps</apps_instructions>\n<permissions instructions>danger-full-access</permissions instructions>" },
                { "role": "user", "content": "first question" }
            ]
        }),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let resp1_id = body1["id"].as_str().expect("resp1 id").to_owned();

    let (st2, body2) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gemini-4-carbon-high",
            "store": true,
            "previous_response_id": resp1_id,
            "instructions": raw_codex_inst,
            "tools": codex_tools,
            "input": [
                { "role": "developer", "content": "<apps_instructions>drop turn2 apps</apps_instructions>\n<collaboration_mode># Collaboration Mode: Plan\nEmit <proposed_plan>.</collaboration_mode>" },
                { "role": "user", "content": "second question" }
            ]
        }),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    let resp2_id = body2["id"].as_str().expect("resp2 id").to_owned();

    // Flip live MCP bridge off to trigger `mcp_mode_mismatch` history reconstruction on Turn 3.
    state
        .config
        .mcp_tool_bridge
        .store(false, std::sync::atomic::Ordering::Relaxed);

    let (st3, _) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gemini-4-carbon-high",
            "store": true,
            "previous_response_id": resp2_id,
            "instructions": raw_codex_inst,
            "tools": codex_tools,
            "input": [
                { "role": "developer", "content": "<apps_instructions>drop turn3 apps</apps_instructions>" },
                { "role": "user", "content": "third question after MCP toggle" }
            ]
        }),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 3);
    assert_eq!(prompts[1].session_id, prompts[0].session_id);
    assert_ne!(prompts[2].session_id, prompts[0].session_id);

    // Replacement cold session 2 must still receive distilled historical base + developer slots!
    assert!(
        !prompts[2]
            .text_joined
            .contains("Upstream Codex CLI manual line.")
    );
    assert!(!prompts[2].text_joined.contains("drop turn1 apps"));
    assert!(!prompts[2].text_joined.contains("drop turn2 apps"));
    assert!(!prompts[2].text_joined.contains("drop turn3 apps"));
    assert!(prompts[2].text_joined.contains("danger-full-access"));
    assert!(prompts[2].text_joined.contains("<proposed_plan>"));
    assert!(prompts[2].text_joined.contains("first question"));
    assert!(prompts[2].text_joined.contains("Turn 2 warm ok."));
    assert!(
        prompts[2]
            .text_joined
            .contains("third question after MCP toggle")
    );
}
