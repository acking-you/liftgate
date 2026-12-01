use super::*;

#[tokio::test]
async fn anthropic_messages_streaming_and_nonstreaming_mcp_tool_cascade_preserves_toolu_ids() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 7_400,
                thoughts: vec!["Checking git status first.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "Bash".to_owned(),
                arguments: json!({ "command": "git status --short" }),
                expect_reply_substrings: vec![
                    "M crates/liftgate-server/src/lib.rs",
                    "<user_followup_message>",
                    "Also summarize in one sentence.",
                ],
            },
            McpMockStep::FinalReply {
                usage_used: 8_100,
                thoughts: vec!["Clean single-file diff.".to_owned()],
                chunks_template: vec!["Only `lib.rs` is modified.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 7_900,
                    output_tokens: 240,
                    cached_read_tokens: 5_100,
                    cached_write_tokens: 0,
                    thought_tokens: 90,
                    total_tokens: 13_240,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    let anth_tools = json!([{
        "name": "Bash",
        "description": "Execute shell command",
        "input_schema": {
            "type": "object",
            "properties": { "command": { "type": "string" } },
            "required": ["command"]
        }
    }]);

    // Step 1: Streaming Anthropic `/v1/messages` -> emits `toolu_<suffix>` + `stop_reason: "tool_use"`
    let m1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-opus-4-6",
                        "max_tokens": 4096,
                        "stream": true,
                        "thinking": { "type": "enabled", "budget_tokens": 2048 },
                        "system": "You are Claude Code.\nx-anthropic-billing-header: cc_version=2.1.90; cch=11111;",
                        "tools": anth_tools,
                        "messages": [{ "role": "user", "content": "Check git status." }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(m1.status(), StatusCode::OK);
    let m1_events = parse_sse_events(&m1.into_body().collect().await.unwrap().to_bytes());
    let tool_start = m1_events
        .iter()
        .find(|(ev, d)| ev == "content_block_start" && d["content_block"]["type"] == "tool_use")
        .expect("expected tool_use content_block_start");
    let toolu_id = tool_start.1["content_block"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(toolu_id.starts_with("toolu_"));
    assert_eq!(tool_start.1["content_block"]["name"], "Bash");
    let msg_delta = m1_events
        .iter()
        .find(|(ev, _)| ev == "message_delta")
        .unwrap();
    assert_eq!(msg_delta.1["delta"]["stop_reason"], "tool_use");

    // Step 2: Non-streaming Anthropic `/v1/messages` with changing `cch=` billing header + `tool_result` + follow-up text!
    let m2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-opus-4-6",
                        "max_tokens": 4096,
                        "stream": false,
                        "thinking": { "type": "enabled", "budget_tokens": 2048 },
                        "system": "You are Claude Code.\nx-anthropic-billing-header: cc_version=2.1.90; cch=99999;",
                        "tools": anth_tools,
                        "messages": [
                            { "role": "user", "content": "Check git status." },
                            {
                                "role": "assistant",
                                "content": [
                                    { "type": "thinking", "thinking": "Checking git status first.", "signature": "agy_thought_v1" },
                                    { "type": "tool_use", "id": toolu_id, "name": "Bash", "input": { "command": "git status --short" } }
                                ]
                            },
                            {
                                "role": "user",
                                "content": [
                                    { "type": "tool_result", "tool_use_id": toolu_id, "content": " M crates/liftgate-server/src/lib.rs\n" },
                                    { "type": "text", "text": "Also summarize in one sentence." }
                                ]
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(m2.status(), StatusCode::OK);
    let m2_json: Value =
        serde_json::from_slice(&m2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(m2_json["stop_reason"], "end_turn");
    let text_block = m2_json["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "text")
        .unwrap();
    assert_eq!(text_block["text"], "Only `lib.rs` is modified.");
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 1);
    assert_eq!(state.pool.snapshot().mcp_continuations, 1);
}

#[tokio::test]
async fn code_mode_exec_wait_and_custom_apply_patch_xml_coexistence_plus_dynamic_tools_update() {
    let raw_js_code =
        "const res = await tools.Read({ file_path: 'src/main.rs' });\nreturn res.slice(0, 64);";
    let raw_patch = "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-fn old() {}\n+fn new_fn() {}\n*** End Patch";

    let backend = Arc::new(MockAcpBackend::new(vec![
        // Single uninterrupted `session/prompt`: `exec` -> dynamic `mcp__slack__post_message` sync
        // -> `wait` -> native 1:1 `apply_patch` -> dynamically added `call_client_tool` -> final reply
        // (with literal `<agy_tool_call_...>` text in prose passing through unintercepted!).
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::CallTool {
                    usage_used: 11_000,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "exec".to_owned(),
                    arguments: json!({
                        "code": raw_js_code,
                        "toolSummary": "Execute CodeMode script"
                    }),
                    expect_reply_substrings: vec![
                        "cell_42 running",
                        "<client_tools_update>",
                        "mcp__slack__post_message",
                    ],
                },
                McpMockStep::CallTool {
                    usage_used: 12_100,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "wait".to_owned(),
                    arguments: json!({ "cell_id": "cell_42" }),
                    expect_reply_substrings: vec!["fn old() {}"],
                },
                McpMockStep::CallTool {
                    usage_used: 13_000,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "apply_patch".to_owned(),
                    arguments: json!({ "patch": raw_patch }),
                    expect_reply_substrings: vec!["Updated the following files"],
                },
                McpMockStep::CallTool {
                    usage_used: 14_000,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "exec".to_owned(),
                    arguments: json!({ "code": "return 'verified';" }),
                    expect_reply_substrings: vec!["verified"],
                },
                McpMockStep::FinalReply {
                    usage_used: 14_500,
                    thoughts: vec![],
                    chunks_template: vec![
                        "Pure MCP complete (literal `<agy_tool_call_demo>ignored</agy_tool_call_demo>` intact).".to_owned(),
                    ],
                    final_usage: AcpUsage {
                        input_tokens: 2_100,
                        output_tokens: 180,
                        cached_read_tokens: 26_200,
                        cached_write_tokens: 0,
                        thought_tokens: 0,
                        total_tokens: 28_480,
                    },
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
    ]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    let initial_tools = json!([
        {
            "type": "custom",
            "name": "exec",
            "description": "Execute JavaScript in Code Mode.\ndeclare const tools: {\n  Read(args: { file_path: string }): Promise<string>;\n};"
        },
        {
            "type": "function",
            "name": "wait",
            "description": "Wait on a running Code Mode cell.",
            "parameters": {
                "type": "object",
                "properties": { "cell_id": { "type": "string" } },
                "required": ["cell_id"]
            }
        },
        {
            "type": "custom",
            "name": "apply_patch",
            "description": "Apply a V4A freeform patch.",
            "format": { "type": "grammar", "syntax": "lark", "definition": "start: /.+/" }
        }
    ]);

    // Step 1: Model invokes `mcp_lg_exec` -> OpenAI response must emit `custom_tool_call` with raw JS `input`!
    let t1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "tools": initial_tools,
                        "input": "Update src/main.rs using CodeMode and apply_patch."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t1.status(), StatusCode::OK);
    let t1_json: Value =
        serde_json::from_slice(&t1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp_1 = t1_json["id"].as_str().unwrap().to_owned();
    let ctc_exec = &t1_json["output"][0];
    assert_eq!(ctc_exec["type"], "custom_tool_call");
    assert_eq!(ctc_exec["name"], "exec");
    assert_eq!(ctc_exec["input"], raw_js_code);
    let exec_call_id = ctc_exec["call_id"].as_str().unwrap();

    // Verify `system_append` instructed native `mcp_lg_*` AND `<client_tools>` XML ONLY for `apply_patch`
    // (moving `exec` and `wait` onto the native loopback MCP server)!
    {
        let appends = backend.recorded_system_appends.lock().unwrap();
        assert!(appends[0].contains("mcp_lg_*"));
        assert!(
            appends[0].contains("\"name\":\"apply_patch\"") || appends[0].contains("apply_patch")
        );
        assert!(!appends[0].contains("\"name\":\"exec\""));
        assert!(!appends[0].contains("\"name\":\"wait\""));
    }

    // Step 2: Client returns `custom_tool_call_output` AND dynamically adds `mcp__slack__post_message`!
    let mut expanded_tools = initial_tools.as_array().unwrap().clone();
    expanded_tools.push(json!({
        "type": "function",
        "name": "mcp__slack__post_message",
        "description": "Post Slack notification",
        "parameters": {
            "type": "object",
            "properties": { "channel": { "type": "string" } },
            "required": ["channel"]
        }
    }));
    let t2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp_1,
                        "tools": expanded_tools,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": exec_call_id,
                            "output": "cell_42 running"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t2.status(), StatusCode::OK);
    let t2_json: Value =
        serde_json::from_slice(&t2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp_2 = t2_json["id"].as_str().unwrap().to_owned();
    let fc_wait = &t2_json["output"][0];
    assert_eq!(fc_wait["type"], "function_call");
    assert_eq!(fc_wait["name"], "wait");
    let wait_call_id = fc_wait["call_id"].as_str().unwrap();

    // Step 3: Client returns `wait` output -> model calls native 1:1 `mcp_lg_apply_patch`!
    let t3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp_2,
                        "tools": expanded_tools,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": wait_call_id,
                            "output": "fn old() {}"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t3.status(), StatusCode::OK);
    let t3_json: Value =
        serde_json::from_slice(&t3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp_3 = t3_json["id"].as_str().unwrap().to_owned();
    let ctc_patch = &t3_json["output"][0];
    assert_eq!(ctc_patch["type"], "custom_tool_call");
    assert_eq!(ctc_patch["name"], "apply_patch");
    assert_eq!(ctc_patch["input"], raw_patch);
    let patch_call_id = ctc_patch["call_id"].as_str().unwrap();

    // Session stays `Suspended` inside the SAME 1 `start_prompt` (zero prompt restart)!
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 1);
    assert_eq!(state.pool.snapshot().suspended_mcp_sessions, 1);

    // Step 4 & 5: Client returns `apply_patch` output -> resumes the SAME suspended `session/prompt`, calls `exec`, and finishes!
    let t4 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp_3,
                        "tools": expanded_tools,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": patch_call_id,
                            "output": "Success. Updated the following files:\nM src/main.rs"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t4.status(), StatusCode::OK);
    let t4_json: Value =
        serde_json::from_slice(&t4.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp_4 = t4_json["id"].as_str().unwrap().to_owned();
    let exec2_id = t4_json["output"][0]["call_id"].as_str().unwrap();

    let t5 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp_4,
                        "tools": expanded_tools,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": exec2_id,
                            "output": "verified"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t5.status(), StatusCode::OK);
    let t5_json: Value =
        serde_json::from_slice(&t5.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        t5_json["output"][0]["content"][0]["text"],
        "Pure MCP complete (literal `<agy_tool_call_demo>ignored</agy_tool_call_demo>` intact)."
    );
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 1);
    assert_eq!(state.pool.snapshot().mcp_continuations, 4);
    assert_eq!(state.pool.snapshot().total_sessions_created, 1);
}
