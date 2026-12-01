use super::*;

#[tokio::test]
async fn opencode_profile_virtualizes_codemode_execute_heals_patchtext_and_routes_mcp_hubs() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            // Step 1: Model calls OpenCode `@opencode/codemode` `execute` directly
            McpMockStep::CallTool {
                usage_used: 8_000,
                thoughts: vec!["Running Code Mode script via execute.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "execute".to_owned(),
                arguments: json!({
                    "code": "const rows = await tools.playwright.browser_op_02({ selector: '#app' }); return rows;",
                    "toolSummary": "Inspect app selector"
                }),
                expect_reply_substrings: vec!["matched 1 element"],
            },
            // Step 2: Model calls `patch` with malformed hunk line (caught in 0-RTT preflight!)
            McpMockStep::CallTool {
                usage_used: 8_400,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "patch".to_owned(),
                arguments: json!({
                    "patchText": "*** Begin Patch\n*** Update File: src/app.ts\n@@\nmissing_prefix_line()\n*** End Patch"
                }),
                expect_reply_substrings: vec!["Invalid `apply_patch` syntax at line 4"],
            },
            // Step 3: Model retries `patch` with duplicate file sections & line-number header (auto-healed!)
            McpMockStep::CallTool {
                usage_used: 8_900,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "patch".to_owned(),
                arguments: json!({
                    "patchText": "*** Begin Patch\n*** Update File: src/app.ts\n@@ -1,2 +1,2 @@\n const x = 1;\n\n-oldCall();\n+newCall();\n*** Update File: src/app.ts\n@@\n-export const v = 1;\n+export const v = 2;\n*** End Patch"
                }),
                expect_reply_substrings: vec!["patched src/app.ts"],
            },
            // Step 4: Model dispatches an `<server>_<tool>` MCP call via `ns__playwright`
            McpMockStep::CallTool {
                usage_used: 9_400,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "ns__playwright".to_owned(),
                arguments: json!({
                    "action": "browser_op_02",
                    "args": { "selector": "#submit" }
                }),
                expect_reply_substrings: vec!["clicked #submit"],
            },
            McpMockStep::FinalReply {
                usage_used: 9_800,
                thoughts: vec![],
                chunks_template: vec!["OpenCode workflow verified.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 9_800,
                    output_tokens: 60,
                    cached_read_tokens: 9_200,
                    cached_write_tokens: 0,
                    thought_tokens: 40,
                    total_tokens: 9_900,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let _mcp_keepalive = state.config.mcp_server.clone().expect("mcp server bound");
    let app = build_router(state.clone());

    let mut tools = vec![
        json!({
            "name": "execute",
            "description": "Run JavaScript in a confined Code Mode runtime to script tool calls and HTTP requests.",
            "input_schema": {
                "type": "object",
                "properties": { "code": { "type": "string" } },
                "required": ["code"]
            }
        }),
        json!({"name": "shell", "description": "Run shell", "input_schema": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}}),
        json!({"name": "read", "description": "Read file", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}),
        json!({"name": "edit", "description": "Edit file", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}),
        json!({"name": "write", "description": "Write file", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}),
        json!({"name": "patch", "description": "Apply V4A patch", "input_schema": {"type": "object", "properties": {"patchText": {"type": "string"}}, "required": ["patchText"]}}),
        json!({"name": "grep", "description": "Search contents", "input_schema": {"type": "object", "properties": {"pattern": {"type": "string"}}, "required": ["pattern"]}}),
        json!({"name": "glob", "description": "Match files", "input_schema": {"type": "object", "properties": {"pattern": {"type": "string"}}, "required": ["pattern"]}}),
        json!({"name": "subagent", "description": "Run subagent", "input_schema": {"type": "object", "properties": {"prompt": {"type": "string"}}, "required": ["prompt"]}}),
        json!({"name": "question", "description": "Ask user", "input_schema": {"type": "object", "properties": {"questions": {"type": "array"}}, "required": ["questions"]}}),
    ];
    for idx in 0..30 {
        tools.push(json!({
            "name": format!("playwright_browser_op_{idx:02}"),
            "description": "Playwright browser action",
            "input_schema": {
                "type": "object",
                "properties": { "selector": { "type": "string" } },
                "required": ["selector"]
            }
        }));
    }

    let mut messages = vec![json!({ "role": "user", "content": "Update app.ts with OpenCode." })];

    // Turn 1 -> `execute`
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "max_tokens": 2048,
                        "tools": tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let j1: Value =
        serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let tu1 = j1["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("execute tool_use");
    assert_eq!(tu1["name"], "execute");
    assert!(tu1["input"].get("toolSummary").is_none());
    let tu1_id = tu1["id"].as_str().unwrap().to_owned();
    messages.push(json!({ "role": "assistant", "content": j1["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": tu1_id, "content": "matched 1 element" }]
    }));

    // Turn 2 -> 0-RTT preflight catches malformed `patch` in-memory, then returns healed `patch`!
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "max_tokens": 2048,
                        "tools": tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let j2: Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let tu2 = j2["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("healed patch tool_use");
    assert_eq!(tu2["name"], "patch");
    let patch_text = tu2["input"]["patchText"]
        .as_str()
        .expect("patchText string");
    assert_eq!(patch_text.matches("*** Update File: src/app.ts").count(), 1);
    assert!(!patch_text.contains("@@ -1,2 +1,2 @@"));
    let tu2_id = tu2["id"].as_str().unwrap().to_owned();
    messages.push(json!({ "role": "assistant", "content": j2["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": tu2_id, "content": "patched src/app.ts" }]
    }));

    // Turn 3 -> `ns__playwright` unwraps to `playwright_browser_op_02`
    let r3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "max_tokens": 2048,
                        "tools": tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let j3: Value =
        serde_json::from_slice(&r3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let tu3 = j3["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("playwright tool_use");
    assert_eq!(tu3["name"], "playwright_browser_op_02");
    assert_eq!(tu3["input"]["selector"], "#submit");
    let tu3_id = tu3["id"].as_str().unwrap().to_owned();
    messages.push(json!({ "role": "assistant", "content": j3["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": tu3_id, "content": "clicked #submit" }]
    }));

    // Turn 4 -> Final completion in the exact same single ACP session
    let r4 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "max_tokens": 2048,
                        "tools": tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::OK);
    let j4: Value =
        serde_json::from_slice(&r4.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let final_text = j4["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "text")
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert_eq!(final_text, "OpenCode workflow verified.");

    let pool_snap = state.pool.snapshot();
    assert_eq!(pool_snap.total_sessions_created, 1);
    assert_eq!(pool_snap.mcp_continuations, 3);
    let eio = state.telemetry.elastic_io_snapshot();
    assert_eq!(eio.virtualized_sessions, 1);
    assert_eq!(eio.mcp_forwarded_tool_calls, 3);
    assert_eq!(eio.mcp_tool_using_turns, 1);
    assert_eq!(eio.mcp_orchestrator_calls, 1);
    assert_eq!(eio.mcp_patch_calls, 1);
    assert_eq!(eio.mcp_patch_files_total, 1);
    assert_eq!(eio.mcp_zero_rtt_preflight_heals, 1);
}

#[tokio::test]
async fn pure_mcp_zero_tool_warm_upgrade_preserves_single_session() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        // No gateway fetch tool is needed for a later warm catalog upgrade.
        MockScript::McpInteractive {
            steps: vec![McpMockStep::FinalReply {
                usage_used: 4_800,
                thoughts: vec![],
                chunks_template: vec!["Plan ready from fetched spec.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 4_200,
                    output_tokens: 120,
                    cached_read_tokens: 0,
                    cached_write_tokens: 0,
                    thought_tokens: 0,
                    total_tokens: 4_320,
                },
            }],
            cancelled_usage: AcpUsage::default(),
        },
        // Turn 2 (Execute mode attaches `apply_patch` + `exec_command`): reuses `sess_1` with 100%
        // prefix cache preservation (zero cold session creation, zero `<agy_tool_call_>` XML)!
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::CallTool {
                    usage_used: 5_100,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "call_client_tool".to_owned(),
                    arguments: json!({
                        "name": "apply_patch",
                        "arguments": {
                            "patch": "*** Update File: src/plan.rs\n@@\n-old_plan()\n+new_plan()"
                        }
                    }),
                    expect_reply_substrings: vec!["Applied cleanly"],
                },
                McpMockStep::FinalReply {
                    usage_used: 5_400,
                    thoughts: vec![],
                    chunks_template: vec!["Execution complete on warm session.".to_owned()],
                    final_usage: AcpUsage {
                        input_tokens: 400,
                        output_tokens: 90,
                        cached_read_tokens: 4_320,
                        cached_write_tokens: 0,
                        thought_tokens: 0,
                        total_tokens: 4_810,
                    },
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
    ]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    // Turn 1: 0 client tools + hosted `web_search` (`external_web_access: true`) -> mounts pure MCP + in-flight `gateway_web_fetch`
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
                        "instructions": "Plan carefully.",
                        "tools": [{ "type": "web_search", "external_web_access": true }],
                        "input": "Read the spec URL and propose a plan."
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
    assert!(
        !t1_json["output"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "web_search_call")
    );
    let t1_msg = t1_json["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "message")
        .expect("assistant message output item");
    assert_eq!(
        t1_msg["content"][0]["text"],
        "Plan ready from fetched spec."
    );
    assert_eq!(state.pool.snapshot().total_sessions_created, 1);
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 1);
    // System append must be 100% free of `<agy_tool_call_` XML simulation
    let sys_append = backend.recorded_system_appends.lock().unwrap()[0].clone();
    assert!(!sys_append.contains("<agy_tool_call_"));
    assert!(!sys_append.contains("gateway_web_fetch"));

    // Turn 2: Client switches from 0 tools to `[apply_patch, exec_command]` via `previous_response_id`
    let exec_tools = json!([
        {
            "type": "web_search",
            "external_web_access": true
        },
        {
            "type": "custom",
            "name": "apply_patch",
            "description": "Apply V4A patch."
        },
        {
            "type": "function",
            "name": "exec_command",
            "description": "Run command.",
            "parameters": {
                "type": "object",
                "properties": { "cmd": { "type": "string" } },
                "required": ["cmd"]
            }
        }
    ]);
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
                        "tools": exec_tools,
                        "input": "Proceed and apply the plan."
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
    let ctc = &t2_json["output"][0];
    assert_eq!(ctc["type"], "custom_tool_call");
    assert_eq!(ctc["name"], "apply_patch");
    assert_eq!(
        ctc["input"],
        "*** Begin Patch\n*** Update File: src/plan.rs\n@@\n-old_plan()\n+new_plan()\n*** End Patch"
    );
    let patch_cid = ctc["call_id"].as_str().unwrap();
    // Warm session `sess_1` was preserved across 0 -> 2 tool upgrade without cold eviction!
    assert_eq!(state.pool.snapshot().total_sessions_created, 1);
    let turn2_prompt_text = backend.recorded_prompts.lock().unwrap()[1]
        .text_joined
        .clone();
    assert!(turn2_prompt_text.contains("<client_tools_update>"));
    assert!(!turn2_prompt_text.contains("<agy_tool_call_"));

    let t3 = app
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
                        "tools": exec_tools,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": patch_cid,
                            "output": "Applied cleanly"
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
    assert_eq!(
        t3_json["output"][0]["content"][0]["text"],
        "Execution complete on warm session."
    );
    assert_eq!(state.pool.snapshot().total_sessions_created, 1);
}

#[tokio::test]
async fn codex_native_mcp_apply_patch_preflight_heals_bad_syntax_and_coalesces_duplicate_files() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 9_000,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "apply_patch".to_owned(),
                arguments: json!({
                    "patch": "*** Begin Patch\n*** Update File: src/router.rs\n@@\nunprefixed_context_line\n-old()\n+new()\n*** End Patch",
                    "toolSummary": "Patch router.rs"
                }),
                expect_reply_substrings: vec![
                    "Invalid `apply_patch` syntax at line 4",
                    "src/router.rs",
                ],
            },
            McpMockStep::CallTool {
                usage_used: 9_600,
                thoughts: vec![],
                pre_text_templates: vec!["正在应用修复后的补丁。".to_owned()],
                mcp_name: "apply_patch".to_owned(),
                arguments: json!({
                    "patch": "```patch\r\n*** Update File: src/router.rs\r\n@@\r\n-let a = 1;\r\n+let a = 2;\r\n\r\n let stay = true;\r\n*** Update File: src/router.rs\r\n@@ fn tail()\r\n-let b = 3;\r\n+let b = 4;\r\n```",
                    "toolSummary": "Patch router.rs cleanly"
                }),
                expect_reply_substrings: vec!["Success. Updated the following files:"],
            },
            McpMockStep::FinalReply {
                usage_used: 10_200,
                thoughts: vec![],
                chunks_template: vec!["`src/router.rs` 更新完成。".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 1_500,
                    output_tokens: 180,
                    cached_read_tokens: 8_500,
                    cached_write_tokens: 0,
                    thought_tokens: 20,
                    total_tokens: 10_200,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    let tools = json!([
        {
            "type": "custom",
            "name": "exec",
            "description": "Run JavaScript in Code Mode."
        },
        {
            "type": "custom",
            "name": "apply_patch",
            "description": "Freeform V4A patch tool.",
            "format": { "type": "grammar", "syntax": "lark", "definition": "start: /.+/" }
        }
    ]);

    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": true,
                        "tools": tools,
                        "input": [{ "role": "user", "content": "Update src/router.rs" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let r1_events = parse_sse_events(&r1.into_body().collect().await.unwrap().to_bytes());
    let r1_done = &r1_events
        .iter()
        .find(|(ev, _)| ev == "response.completed")
        .unwrap()
        .1["response"];
    let r1_id = r1_done["id"].as_str().unwrap().to_owned();
    let ctc_items: Vec<&Value> = r1_done["output"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["type"] == "custom_tool_call")
        .collect();
    assert_eq!(
        ctc_items.len(),
        1,
        "failed preflight call must never leak to client"
    );
    assert_eq!(ctc_items[0]["name"], "apply_patch");
    assert_eq!(
        ctc_items[0]["input"].as_str().unwrap(),
        "*** Begin Patch\n*** Update File: src/router.rs\n@@\n-let a = 1;\n+let a = 2;\n \n let stay = true;\n@@ fn tail()\n-let b = 3;\n+let b = 4;\n*** End Patch"
    );
    let ctc_call_id = ctc_items[0]["call_id"].as_str().unwrap().to_owned();

    let r2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "previous_response_id": r1_id,
                        "tools": tools,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": ctc_call_id,
                            "output": "Success. Updated the following files:\nM src/router.rs"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let r2_json: Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let final_msg = r2_json["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "message")
        .unwrap()["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(final_msg, "`src/router.rs` 更新完成。");
}
