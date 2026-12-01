use super::*;

#[tokio::test]
async fn openai_responses_130_tool_virtualized_hubs_zero_rtt_search_preflight_heal_and_dynamic_sync()
 {
    let final_sum = AcpUsage {
        input_tokens: 18_500,
        output_tokens: 920,
        cached_read_tokens: 46_000,
        cached_write_tokens: 0,
        thought_tokens: 210,
        total_tokens: 65_420,
    };

    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            // Substep 1 (0-RTT inside Turn 1): search `github` namespace for `merge_pr_42`
            McpMockStep::CallTool {
                usage_used: 12_000,
                thoughts: vec!["Searching GitHub hub for merge_pr_42 schema.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "search_client_tools".to_owned(),
                arguments: json!({
                    "namespace": "github",
                    "query": "merge_pr_42"
                }),
                expect_reply_substrings: vec![
                    "mcp__codex_apps__github._merge_pr_42",
                    "repository_full_name",
                    "declare const tools:",
                ],
            },
            // Substep 2 (0-RTT preflight self-heal inside Turn 1): pass wrong key `repo_full_name`
            McpMockStep::CallTool {
                usage_used: 12_400,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "ns__github".to_owned(),
                arguments: json!({
                    "action": "merge_pr_42",
                    "args": { "repo_full_name": "acking-you/liftgate", "pr_number": 42 }
                }),
                expect_reply_substrings: vec![
                    "Missing required parameter(s)",
                    "repository_full_name",
                ],
            },
            // Substep 3 (Suspends Turn 1 -> emits `mcp__codex_apps__github._merge_pr_42` over SSE)
            McpMockStep::CallTool {
                usage_used: 12_900,
                thoughts: vec!["Retrying with exact required parameter.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "ns__github".to_owned(),
                arguments: json!({
                    "action": "_merge_pr_42",
                    "args": { "repository_full_name": "acking-you/liftgate", "pr_number": 42 },
                    "toolSummary": "Merge PR #42"
                }),
                expect_reply_substrings: vec!["merged_sha=deadbeef"],
            },
            // Substep 4 (0-RTT inside Turn 2): search newly added dynamic `slack` tool
            McpMockStep::CallTool {
                usage_used: 14_100,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "search_client_tools".to_owned(),
                arguments: json!({ "query": "slack post_release" }),
                expect_reply_substrings: vec!["mcp__slack__post_release", "call_client_tool"],
            },
            // Substep 5 (Suspends Turn 2 -> emits dynamically added `mcp__slack__post_release`)
            McpMockStep::CallTool {
                usage_used: 14_600,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "call_client_tool".to_owned(),
                arguments: json!({
                    "name": "mcp__slack__post_release",
                    "arguments": { "channel": "#releases", "text": "Merged #42" }
                }),
                expect_reply_substrings: vec!["slack_ok=true"],
            },
            // Substep 6 (Suspends Turn 3 -> invokes direct Code Mode `exec` custom JS tool!)
            McpMockStep::CallTool {
                usage_used: 15_200,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "exec".to_owned(),
                arguments: json!({
                    "code": "const out = await tools.exec_command({ cmd: 'git status -sb' }); text(out.output);",
                    "toolSummary": "Check git status"
                }),
                expect_reply_substrings: vec!["## feat/mcp-tool-virtualization"],
            },
            // Substep 7 (Completes Turn 4)
            McpMockStep::FinalReply {
                usage_used: 16_000,
                thoughts: vec!["All tasks complete.".to_owned()],
                chunks_template: vec![
                    "PR #42 merged, Slack notified, and branch clean.".to_owned(),
                ],
                final_usage: final_sum,
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    let ts_footer = "\n\nexec tool declaration:\n```ts\ndeclare const tools: { helper(args: { x: string }): Promise<unknown>; };\n```";
    let mut tools_vec = vec![
        json!({
            "type": "custom",
            "name": "exec",
            "description": "Execute JavaScript in Code Mode. globalThis.tools exposes nested tools."
        }),
        json!({
            "type": "function",
            "name": "wait",
            "description": format!("Wait on running exec cell.{ts_footer}"),
            "parameters": {
                "type": "object",
                "properties": { "cell_id": { "type": "string" } },
                "required": ["cell_id"]
            }
        }),
        json!({
            "type": "function",
            "name": "exec_command",
            "description": format!("Execute command in PTY.{ts_footer}"),
            "parameters": {
                "type": "object",
                "properties": { "cmd": { "type": "string" } },
                "required": ["cmd"]
            }
        }),
        json!({
            "type": "custom",
            "name": "apply_patch",
            "description": "Patch files with raw freeform grammar."
        }),
    ];
    for i in 0..85 {
        tools_vec.push(json!({
            "type": "function",
            "name": format!("mcp__codex_apps__github._merge_pr_{i:02}"),
            "description": format!("Merge pull request variant #{i}.{ts_footer}"),
            "parameters": {
                "type": "object",
                "properties": {
                    "repository_full_name": { "type": "string" },
                    "pr_number": { "type": "integer" }
                },
                "required": ["repository_full_name", "pr_number"]
            }
        }));
    }
    for i in 0..40 {
        tools_vec.push(json!({
            "type": "function",
            "name": format!("mcp__codex_tui.thread_op_{i:02}"),
            "description": format!("Codex TUI thread operation #{i}.{ts_footer}"),
            "parameters": {
                "type": "object",
                "properties": { "thread_id": { "type": "string" } },
                "required": ["thread_id"]
            }
        }));
    }
    assert_eq!(tools_vec.len(), 129);

    // Turn 1: Cold request with 129 tools -> 0-RTT search + 0-RTT preflight self-heal -> suspends on `_merge_pr_42`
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
                        "store": true,
                        "instructions": "Merge PR #42 and announce release.",
                        "tools": tools_vec,
                        "input": "Please merge PR #42, post to Slack, and verify git status."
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
    let resp_id_1 = r1_done["id"].as_str().unwrap().to_owned();
    let r1_outputs = r1_done["output"].as_array().unwrap();
    let r1_fcs: Vec<&Value> = r1_outputs
        .iter()
        .filter(|i| i["type"] == "function_call")
        .collect();
    // Neither `search_client_tools` nor the failed preflight call may leak to the caller!
    assert_eq!(r1_fcs.len(), 1);
    assert_eq!(r1_fcs[0]["namespace"], "mcp__codex_apps__github");
    assert_eq!(r1_fcs[0]["name"], "_merge_pr_42");
    let fc1_args: Value = serde_json::from_str(r1_fcs[0]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(
        fc1_args,
        json!({ "repository_full_name": "acking-you/liftgate", "pr_number": 42 })
    );
    let call_id_1 = r1_fcs[0]["call_id"].as_str().unwrap().to_owned();

    // Cold turn outbound prompt must NOT carry any overflow `<client_tools_update>` spill!
    {
        let prompts = backend.recorded_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert!(
            !prompts[0].text_joined.contains("<client_tools_update>"),
            "cold virtualized turn should not spill overflow XML tools: {}",
            prompts[0].text_joined
        );
    }

    // Turn 2: Resume `mcp-cont` AND dynamically add `mcp__slack__post_release` mid-session!
    let mut tools_turn_2 = tools_vec.clone();
    tools_turn_2.push(json!({
        "type": "function",
        "name": "mcp__slack__post_release",
        "description": "Post release announcement to Slack channel.",
        "parameters": {
            "type": "object",
            "properties": {
                "channel": { "type": "string" },
                "text": { "type": "string" }
            },
            "required": ["channel", "text"]
        }
    }));
    let r2 = app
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
                        "store": true,
                        "previous_response_id": resp_id_1,
                        "tools": tools_turn_2,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id_1,
                            "output": "merged_sha=deadbeef"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let r2_events = parse_sse_events(&r2.into_body().collect().await.unwrap().to_bytes());
    let r2_done = &r2_events
        .iter()
        .find(|(ev, _)| ev == "response.completed")
        .unwrap()
        .1["response"];
    let resp_id_2 = r2_done["id"].as_str().unwrap().to_owned();
    let fc_2 = r2_done["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected dynamic slack function_call");
    assert_eq!(fc_2["name"], "mcp__slack__post_release");
    let call_id_2 = fc_2["call_id"].as_str().unwrap().to_owned();

    // Turn 3: Resume `mcp-cont` -> receives direct Code Mode `exec` `custom_tool_call`!
    let r3 = app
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
                        "store": true,
                        "previous_response_id": resp_id_2,
                        "tools": tools_turn_2,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id_2,
                            "output": "slack_ok=true"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let r3_events = parse_sse_events(&r3.into_body().collect().await.unwrap().to_bytes());
    let r3_done = &r3_events
        .iter()
        .find(|(ev, _)| ev == "response.completed")
        .unwrap()
        .1["response"];
    let resp_id_3 = r3_done["id"].as_str().unwrap().to_owned();
    let custom_3 = r3_done["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "custom_tool_call")
        .expect("expected direct exec custom_tool_call");
    assert_eq!(custom_3["name"], "exec");
    assert_eq!(
        custom_3["input"],
        "const out = await tools.exec_command({ cmd: 'git status -sb' }); text(out.output);"
    );
    let call_id_3 = custom_3["call_id"].as_str().unwrap().to_owned();

    // Turn 4: Resume `mcp-cont` with `custom_tool_call_output` -> Final answer!
    let r4 = app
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
                        "store": true,
                        "previous_response_id": resp_id_3,
                        "tools": tools_turn_2,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": call_id_3,
                            "output": "## feat/mcp-tool-virtualization"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::OK);
    let r4_events = parse_sse_events(&r4.into_body().collect().await.unwrap().to_bytes());
    let r4_done = &r4_events
        .iter()
        .find(|(ev, _)| ev == "response.completed")
        .unwrap()
        .1["response"];
    let r4_msg = r4_done["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "message")
        .expect("expected final assistant message item");
    assert_eq!(
        r4_msg["content"][0]["text"],
        "PR #42 merged, Slack notified, and branch clean."
    );

    let pool_snap = state.pool.snapshot();
    assert_eq!(pool_snap.total_sessions_created, 1);
    assert_eq!(pool_snap.mcp_continuations, 3);
}

#[tokio::test]
async fn omp_profile_virtualizes_eval_codemode_preserves_hashline_edit_and_routes_mcp_hubs() {
    let hashline_patch =
        "*** Begin Patch\n[src/main.rs#A1B2]\nPUT 5.=7:\n    let port = 8787;\n*** End Patch";

    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            // Step 1: Model calls `omp` polyglot `eval` (`py` cell)
            McpMockStep::CallTool {
                usage_used: 9_000,
                thoughts: vec!["Running Python eval cell with unprefixed tool.read.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "eval".to_owned(),
                arguments: json!({
                    "language": "py",
                    "code": "res = await tool.read({'path': 'src/main.rs'})\nprint(len(res))",
                    "toolSummary": "Read main.rs via eval"
                }),
                expect_reply_substrings: vec!["1024"],
            },
            // Step 2: Model calls `omp` hashline `edit` (`[path#TAG]` + `PUT` inside `*** Begin Patch`)
            McpMockStep::CallTool {
                usage_used: 9_400,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "edit".to_owned(),
                arguments: json!({
                    "input": hashline_patch,
                    "toolSummary": "Apply hashline edit"
                }),
                expect_reply_substrings: vec!["Updated src/main.rs"],
            },
            // Step 3: Model calls single-underscore MCP tool `mcp__github_issue_op_04` via `ns__github`
            McpMockStep::CallTool {
                usage_used: 9_800,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "ns__github".to_owned(),
                arguments: json!({
                    "action": "issue_op_04",
                    "args": { "repo": "can1357/oh-my-pi" }
                }),
                expect_reply_substrings: vec!["issue #128 open"],
            },
            // Step 4: Model calls `omp` memory tool `retain` via `ns__memory`
            McpMockStep::CallTool {
                usage_used: 10_200,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "ns__memory".to_owned(),
                arguments: json!({
                    "action": "retain",
                    "args": { "fact": "omp uses openai-responses with stateless history" }
                }),
                expect_reply_substrings: vec!["retained fact"],
            },
            McpMockStep::FinalReply {
                usage_used: 10_600,
                thoughts: vec![],
                chunks_template: vec!["Oh My Pi workflow verified.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 10_600,
                    output_tokens: 48,
                    cached_read_tokens: 10_000,
                    cached_write_tokens: 0,
                    thought_tokens: 32,
                    total_tokens: 10_680,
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
            "type": "function",
            "name": "eval",
            "description": "Persistent kernels (`py` / `js`); top-level state persists.\n<prelude>await tool.read({ path: 'x' })</prelude>",
            "parameters": {
                "type": "object",
                "properties": {
                    "language": { "type": "string", "enum": ["py", "js"] },
                    "code": { "type": "string" }
                },
                "required": ["language", "code"]
            }
        }),
        json!({
            "type": "function",
            "name": "wait",
            "description": "Wait for background jobs",
            "parameters": { "type": "object", "properties": { "jobs": { "type": "array" } } }
        }),
        json!({
            "type": "function",
            "name": "bash",
            "description": "Execute shell commands",
            "parameters": { "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] }
        }),
        json!({
            "type": "function",
            "name": "read",
            "description": "Read files and omp:// URLs",
            "parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
        }),
        json!({
            "type": "function",
            "name": "edit",
            "description": "Edit files in place with hashline (`[path#TAG]` + `PUT`)",
            "parameters": { "type": "object", "properties": { "input": { "type": "string" } }, "required": ["input"] }
        }),
        json!({
            "type": "function",
            "name": "write",
            "description": "Write files",
            "parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
        }),
        json!({
            "type": "function",
            "name": "grep",
            "description": "Search contents",
            "parameters": { "type": "object", "properties": { "pattern": { "type": "string" } }, "required": ["pattern"] }
        }),
        json!({
            "type": "function",
            "name": "glob",
            "description": "Find files",
            "parameters": { "type": "object", "properties": { "pattern": { "type": "string" } }, "required": ["pattern"] }
        }),
        json!({
            "type": "function",
            "name": "task",
            "description": "Launch subagents",
            "parameters": { "type": "object", "properties": { "prompt": { "type": "string" } }, "required": ["prompt"] }
        }),
        json!({
            "type": "function",
            "name": "lsp",
            "description": "LSP queries",
            "parameters": { "type": "object", "properties": { "action": { "type": "string" } }, "required": ["action"] }
        }),
    ];
    for mem in ["retain", "recall", "reflect", "memory_edit", "learn"] {
        tools.push(json!({
            "type": "function",
            "name": mem,
            "description": "Memory operation",
            "parameters": {
                "type": "object",
                "properties": { "fact": { "type": "string" } },
                "required": ["fact"]
            }
        }));
    }
    for idx in 0..32 {
        tools.push(json!({
            "type": "function",
            "name": format!("mcp__github_issue_op_{idx:02}"),
            "description": "GitHub MCP operation",
            "parameters": {
                "type": "object",
                "properties": { "repo": { "type": "string" } },
                "required": ["repo"]
            }
        }));
    }

    // Stateless `/v1/responses` history (`store: false`, matching `statefulResponses: false` in `omp`)
    let mut input_items = vec![json!({
        "role": "user",
        "content": "Inspect main.rs, update port to 8787, check GitHub issues, and retain the fact."
    })];

    let send_turn = |items: Vec<Value>| {
        let app_clone = app.clone();
        let tools_clone = tools.clone();
        async move {
            let resp = app_clone
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/responses")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "model": "gemini-4-carbon-high",
                                "stream": false,
                                "store": false,
                                "instructions": "You are Oh My Pi.",
                                "tools": tools_clone,
                                "input": items
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap()
        }
    };

    // Turn 1 -> `eval`
    let r1 = send_turn(input_items.clone()).await;
    let fc1 = r1["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected eval function_call");
    assert_eq!(fc1["name"], "eval");
    let fc1_args: Value = serde_json::from_str(fc1["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(fc1_args["language"], "py");
    assert!(fc1_args.get("toolSummary").is_none());
    let cid1 = fc1["call_id"].as_str().unwrap().to_owned();
    input_items.push(fc1.clone());
    input_items.push(json!({ "type": "function_call_output", "call_id": cid1, "output": "1024" }));

    // Turn 2 -> `edit` (hashline preserved verbatim!)
    let r2 = send_turn(input_items.clone()).await;
    let fc2 = r2["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected edit function_call");
    assert_eq!(fc2["name"], "edit");
    let fc2_args: Value = serde_json::from_str(fc2["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(fc2_args["input"], hashline_patch);
    let cid2 = fc2["call_id"].as_str().unwrap().to_owned();
    input_items.push(fc2.clone());
    input_items.push(
        json!({ "type": "function_call_output", "call_id": cid2, "output": "Updated src/main.rs" }),
    );

    // Turn 3 -> `mcp__github_issue_op_04` via `ns__github`
    let r3 = send_turn(input_items.clone()).await;
    let fc3 = r3["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected mcp__github_issue_op_04 function_call");
    assert_eq!(fc3["name"], "mcp__github_issue_op_04");
    let fc3_args: Value = serde_json::from_str(fc3["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(fc3_args["repo"], "can1357/oh-my-pi");
    let cid3 = fc3["call_id"].as_str().unwrap().to_owned();
    input_items.push(fc3.clone());
    input_items.push(
        json!({ "type": "function_call_output", "call_id": cid3, "output": "issue #128 open" }),
    );

    // Turn 4 -> `retain` via `ns__memory`
    let r4 = send_turn(input_items.clone()).await;
    let fc4 = r4["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected retain function_call");
    assert_eq!(fc4["name"], "retain");
    let fc4_args: Value = serde_json::from_str(fc4["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(
        fc4_args["fact"],
        "omp uses openai-responses with stateless history"
    );
    let cid4 = fc4["call_id"].as_str().unwrap().to_owned();
    input_items.push(fc4.clone());
    input_items.push(
        json!({ "type": "function_call_output", "call_id": cid4, "output": "retained fact" }),
    );

    // Turn 5 -> Final assistant message
    let r5 = send_turn(input_items).await;
    let msg5 = r5["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "message")
        .expect("expected final assistant message");
    assert_eq!(msg5["content"][0]["text"], "Oh My Pi workflow verified.");

    let pool_snap = state.pool.snapshot();
    assert_eq!(pool_snap.total_sessions_created, 1);
    assert_eq!(pool_snap.mcp_continuations, 4);
}
