use super::*;

#[tokio::test]
async fn anthropic_messages_claude_code_profile_virtualizes_pascal_families_plugins_and_backfills_standalones()
 {
    let final_usage = AcpUsage {
        input_tokens: 14_200,
        output_tokens: 610,
        cached_read_tokens: 51_000,
        cached_write_tokens: 0,
        thought_tokens: 180,
        total_tokens: 65_810,
    };

    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 11_000,
                thoughts: vec!["Creating task and loading skill.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "ns__tasks".to_owned(),
                arguments: json!({
                    "action": "TaskCreate",
                    "args": { "subject": "Audit Playwright E2E", "description": "Check login selector" },
                    "toolSummary": "Create tracking task"
                }),
                expect_reply_substrings: vec!["task_id=task-1"],
            },
            McpMockStep::CallTool {
                usage_used: 12_100,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "Skill".to_owned(),
                arguments: json!({
                    "skill": "chrome-devtools",
                    "toolSummary": "Load browser skill"
                }),
                expect_reply_substrings: vec!["skill_loaded=true"],
            },
            McpMockStep::CallTool {
                usage_used: 12_800,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "search_client_tools".to_owned(),
                arguments: json!({
                    "namespace": "playwright",
                    "query": "browser_op_07"
                }),
                expect_reply_substrings: vec![
                    "mcp__plugin_playwright_playwright__browser_op_07",
                    "ns__playwright",
                ],
            },
            McpMockStep::CallTool {
                usage_used: 13_400,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "ns__playwright".to_owned(),
                arguments: json!({
                    "action": "browser_op_07",
                    "args": { "selector": "#login-btn" }
                }),
                expect_reply_substrings: vec!["clicked=#login-btn"],
            },
            McpMockStep::FinalReply {
                usage_used: 14_200,
                thoughts: vec!["Playwright audit complete.".to_owned()],
                chunks_template: vec!["Claude Code workflow verified.".to_owned()],
                final_usage,
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    let mut claude_tools = Vec::new();
    for core in [
        "REPL",
        "Bash",
        "Read",
        "Edit",
        "Write",
        "MultiEdit",
        "Grep",
        "Glob",
        "Agent",
        "LSP",
        "ToolSearch",
    ] {
        claude_tools.push(json!({
            "name": core,
            "description": format!("Claude Code core {core}"),
            "input_schema": {
                "type": "object",
                "properties": { "cmd": { "type": "string" } }
            }
        }));
    }
    claude_tools.push(json!({
        "name": "TaskCreate",
        "description": "Create a structured task item.",
        "input_schema": {
            "type": "object",
            "properties": {
                "subject": { "type": "string" },
                "description": { "type": "string" }
            },
            "required": ["subject", "description"]
        }
    }));
    for family in [
        "TodoWrite",
        "TaskUpdate",
        "TaskList",
        "EnterPlanMode",
        "ExitPlanMode",
        "EnterWorktree",
        "TeamCreate",
        "SendMessage",
        "CronCreate",
        "ScheduleWakeup",
        "ListMcpResourcesTool",
        "ReadMcpResourceTool",
    ] {
        claude_tools.push(json!({
            "name": family,
            "description": format!("Claude Code built-in {family}"),
            "input_schema": {
                "type": "object",
                "properties": { "id": { "type": "string" } }
            }
        }));
    }
    claude_tools.push(json!({
        "name": "AskUserQuestion",
        "description": "Ask user clarifying questions.",
        "input_schema": {
            "type": "object",
            "properties": { "question": { "type": "string" } },
            "required": ["question"]
        }
    }));
    claude_tools.push(json!({
        "name": "Skill",
        "description": "Load a Claude Code skill.",
        "input_schema": {
            "type": "object",
            "properties": { "skill": { "type": "string" } },
            "required": ["skill"]
        }
    }));
    for i in 0..25 {
        claude_tools.push(json!({
            "name": format!("mcp__plugin_playwright_playwright__browser_op_{i:02}"),
            "description": format!("Playwright plugin op #{i}"),
            "input_schema": {
                "type": "object",
                "properties": { "selector": { "type": "string" } },
                "required": ["selector"]
            }
        }));
    }
    for i in 0..34 {
        claude_tools.push(json!({
            "name": format!("mcp__claude_ai_Linear__issue_op_{i:02}"),
            "description": format!("Linear cloud connector op #{i}"),
            "input_schema": {
                "type": "object",
                "properties": { "issue_id": { "type": "string" } },
                "required": ["issue_id"]
            }
        }));
    }
    assert_eq!(claude_tools.len(), 85);

    let mut messages =
        vec![json!({ "role": "user", "content": "Audit the login button via Playwright." })];
    let m1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 4096,
                        "stream": false,
                        "tools": claude_tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(m1_resp.status(), StatusCode::OK);
    let m1_json: Value =
        serde_json::from_slice(&m1_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let tu1 = m1_json["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("expected TaskCreate tool_use");
    assert_eq!(tu1["name"], "TaskCreate");
    assert_eq!(tu1["input"]["subject"], "Audit Playwright E2E");
    assert!(tu1["input"].get("toolSummary").is_none());
    let tu1_id = tu1["id"].as_str().unwrap().to_owned();

    messages.push(json!({ "role": "assistant", "content": m1_json["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": tu1_id, "content": "task_id=task-1" }]
    }));
    let m2_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 4096,
                        "stream": false,
                        "tools": claude_tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(m2_resp.status(), StatusCode::OK);
    let m2_json: Value =
        serde_json::from_slice(&m2_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let tu2 = m2_json["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("expected backfilled Skill tool_use");
    assert_eq!(tu2["name"], "Skill");
    assert_eq!(tu2["input"]["skill"], "chrome-devtools");
    let tu2_id = tu2["id"].as_str().unwrap().to_owned();

    messages.push(json!({ "role": "assistant", "content": m2_json["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": tu2_id, "content": "skill_loaded=true" }]
    }));
    let m3_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 4096,
                        "stream": false,
                        "tools": claude_tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(m3_resp.status(), StatusCode::OK);
    let m3_json: Value =
        serde_json::from_slice(&m3_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let tu3 = m3_json["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("expected Playwright plugin tool_use");
    assert_eq!(
        tu3["name"],
        "mcp__plugin_playwright_playwright__browser_op_07"
    );
    assert_eq!(tu3["input"]["selector"], "#login-btn");
    let tu3_id = tu3["id"].as_str().unwrap().to_owned();

    messages.push(json!({ "role": "assistant", "content": m3_json["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": tu3_id, "content": "clicked=#login-btn" }]
    }));
    let m4_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 4096,
                        "stream": false,
                        "tools": claude_tools,
                        "messages": messages
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(m4_resp.status(), StatusCode::OK);
    let m4_json: Value =
        serde_json::from_slice(&m4_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let final_text = m4_json["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "text")
        .unwrap()["text"]
        .as_str()
        .unwrap();
    assert_eq!(final_text, "Claude Code workflow verified.");

    let pool_snap = state.pool.snapshot();
    assert_eq!(pool_snap.total_sessions_created, 1);
    assert_eq!(pool_snap.mcp_continuations, 3);
}

#[tokio::test]
async fn mcp_tool_spill_below_10kb_cliff_zero_rtt_read_context_spill_and_no_false_compaction_retire()
 {
    let large_file_output = (1..=320)
        .map(|ln| format!("line_{ln:03}: pub fn exact_symbol_{ln:03}() -> usize {{ {ln} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        large_file_output.len() > 14_000,
        "output must exceed 9.6KB inline spill threshold"
    );
    let expected_spill_name = liftgate_types::session_key::format_content_addressed_spill_filename(
        "tool_result:exec_command",
        &large_file_output,
    );

    let backend = Arc::new(MockAcpBackend::new(vec![
        // Turn 1:
        // Step 1 (`usage_used = 300_000`): calls `exec_command` -> receives >14KB output spilled <9.6KB
        // Step 2 (0-RTT inside same prompt): calls `read_context_spill` on `expected_spill_name`
        // Step 3 (`usage_used = 0` on FinalReply, cumulative `final_usage.total_tokens = 1_850_000`
        //         across internal subcalls): must NOT poison `last_context_used`!
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::CallTool {
                    usage_used: 300_000,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "exec_command".to_owned(),
                    arguments: json!({ "cmd": "cat src/planner.rs" }),
                    expect_reply_substrings: vec![
                        "mcp_lg_read_context_spill",
                        "tool-result-exec-command-",
                    ],
                },
                McpMockStep::CallTool {
                    usage_used: 302_000,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "read_context_spill".to_owned(),
                    arguments: json!({
                        "path": expected_spill_name,
                        "start_line": 150,
                        "max_lines": 5
                    }),
                    expect_reply_substrings: vec![
                        "lines 150..=154 of 320",
                        "L150: line_150: pub fn exact_symbol_150()",
                        "L154: line_154: pub fn exact_symbol_154()",
                    ],
                },
                McpMockStep::FinalReply {
                    usage_used: 0,
                    thoughts: vec![],
                    chunks_template: vec!["Read middle lines 150..154 losslessly.".to_owned()],
                    final_usage: AcpUsage {
                        input_tokens: 48_000,
                        output_tokens: 2_000,
                        cached_read_tokens: 1_800_000,
                        cached_write_tokens: 0,
                        thought_tokens: 400,
                        total_tokens: 1_850_000,
                    },
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
        // Turn 2: Follow-up turn emits `UsageUpdate { used: 306_000 }` (`306k * 2 = 612k`).
        // Previously `last_context_used` was poisoned to `1_850_000`, causing `612k < 1_850_000`
        // to falsely retire `sess_1` as internally compacted! Now `sess_1` stays warm!
        MockScript::ImmediateWithUsage {
            usage_updates: vec![(306_000, 1_048_576)],
            chunks_template: vec!["Warm session preserved without false compaction!".to_owned()],
        },
    ]));

    let spill_dir =
        std::env::temp_dir().join(format!("liftgate-mcp-spill-e2e-{}", uuid::Uuid::new_v4()));
    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    state.config.spill_dir = Some(spill_dir.clone());
    let app = build_router(state.clone());

    let tools = json!([
        {
            "type": "function",
            "name": "exec_command",
            "description": "Execute command",
            "parameters": {
                "type": "object",
                "properties": { "cmd": { "type": "string" } },
                "required": ["cmd"]
            }
        }
    ]);

    // Step 1a: initial user request -> suspends on `exec_command`
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "store": true,
                        "tools": tools,
                        "input": "Inspect planner.rs lines 150..154"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value =
        serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp1_id = b1["id"].as_str().unwrap().to_owned();
    let call_id = b1["output"][0]["call_id"].as_str().unwrap().to_owned();

    // Step 1b: client returns >14KB tool output -> gateway spills <9.6KB, serves `read_context_spill`
    // in 0-RTT (never forwarded to client!), and finishes Turn 1 with bounded single-window usage!
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp1_id,
                        "tools": tools,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": large_file_output
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp2_id = b2["id"].as_str().unwrap().to_owned();
    assert_eq!(
        b2["output"][0]["content"][0]["text"],
        "Read middle lines 150..154 losslessly."
    );
    let reported_total = b2["usage"]["total_tokens"].as_u64().unwrap();
    assert!(
        reported_total < 500_000,
        "wire total_tokens must reflect single-window occupancy instead of 1.85M multi-subcall sum, got {reported_total}"
    );

    // Turn 2: Follow-up request reuses warm `sess_1` (`total_sessions_created == 1`, 0 retirements!)
    let r3 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp2_id,
                        "tools": tools,
                        "input": "Now summarize what you found."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let b3: Value =
        serde_json::from_slice(&r3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        b3["output"][0]["content"][0]["text"],
        "Warm session preserved without false compaction!"
    );

    let pool_snap = state.pool.snapshot();
    assert_eq!(
        pool_snap.total_sessions_created, 1,
        "warm session must not be falsely retired as compacted after multi-subcall MCP turn"
    );
    assert_eq!(pool_snap.total_sessions_closed_or_evicted, 0);

    let _ = std::fs::remove_dir_all(&spill_dir);
}
