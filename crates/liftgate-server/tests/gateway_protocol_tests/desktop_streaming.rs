use super::*;

#[tokio::test(start_paused = true)]
async fn codex_sse_paused_plain_answer_stays_single_final_answer() {
    let paced = |chunks: &[&str]| MockScript::PacedChunks {
        chunk_delay: Duration::from_secs(2),
        chunks_template: chunks.iter().map(|c| (*c).to_owned()).collect(),
    };
    let backend = Arc::new(MockAcpBackend::new(vec![
        paced(&["第一句话已经结束。", "第二句话也结束了。"]),
        paced(&["回答到此为止。", ""]),
        paced(&["Checking nothing.", " Done without tools."]),
        paced(&["第一句话已经结束。", "第二句话也结束了。"]),
        paced(&["回答到此为止。", ""]),
    ]));
    let app = test_app(Arc::clone(&backend), 60);
    let exec_tool = json!({ "type": "custom", "name": "exec", "description": "Run code" });
    // `codex exec`, SDKs and sub-agents only read the final answer, so a paused answer with
    // tools declared must never be split into commentary for them.
    let cases = [
        (
            json!([]),
            "第一句话已经结束。第二句话也结束了。",
            None,
            false,
        ),
        (json!([]), "回答到此为止。", Some("codex-tui"), false),
        (
            json!([exec_tool.clone()]),
            "Checking nothing. Done without tools.",
            None,
            false,
        ),
        (
            json!([exec_tool.clone()]),
            "第一句话已经结束。第二句话也结束了。",
            Some("codex_exec"),
            false,
        ),
        (
            json!([exec_tool]),
            "回答到此为止。",
            Some("codex_tui"),
            true,
        ),
    ];
    for (tools, expected, originator, subagent) in cases {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("content-type", "application/json");
        if let Some(originator) = originator {
            builder = builder.header("originator", originator);
        }
        if subagent {
            builder = builder.header("x-openai-subagent", "review");
        }
        let resp = app
            .clone()
            .oneshot(
                builder
                    .body(Body::from(
                        json!({
                            "model": "gemini-4-carbon-high",
                            "stream": true,
                            "store": false,
                            "tools": tools,
                            "input": "hi"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let raw = resp.into_body().collect().await.unwrap().to_bytes();
        let events = parse_sse_events(&raw);
        let sse = String::from_utf8_lossy(&raw);
        assert!(
            !sse.contains("\"phase\":\"commentary\""),
            "a paused plain answer must never be labeled commentary: {sse}"
        );
        let done_messages: Vec<&Value> = events
            .iter()
            .filter(|(ev, v)| ev == "response.output_item.done" && v["item"]["type"] == "message")
            .map(|(_, v)| &v["item"])
            .collect();
        assert_eq!(done_messages.len(), 1, "exactly one message item: {sse}");
        assert_eq!(done_messages[0]["phase"], "final_answer", "{sse}");
        assert_eq!(done_messages[0]["content"][0]["text"], expected, "{sse}");
        let completed = events
            .iter()
            .find(|(ev, _)| ev == "response.completed")
            .map(|(_, v)| &v["response"]["output"])
            .expect("response.completed");
        let messages: Vec<&Value> = completed
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "message")
            .collect();
        assert_eq!(messages.len(), 1, "{completed}");
        assert_eq!(messages[0]["phase"], "final_answer");
        assert_eq!(messages[0]["content"][0]["text"], expected);
    }
}

#[tokio::test(start_paused = true)]
async fn codex_sse_flushes_commentary_to_restore_working_indicator_and_preserves_multi_message_cache()
 {
    let backend = Arc::new(MockAcpBackend::new(vec![
        // Turn 1: Un-newlined preamble sentence followed by a 15s upstream tool-JSON generation gap
        // (matching Gemini buffering a large `functionCall` after a short text chunk).
        MockScript::PacedChunks {
            chunk_delay: Duration::from_secs(15),
            chunks_template: vec![
                "正在检查当前工作区的最近改动与状态。".to_owned(),
                "<agy_tool_call_{NONCE}>{\"name\": \"exec\", \"input\": \"const x = 1;\"}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        // Turn 2: Multi-step commentary -> native `search_web` -> second-step reasoning -> final answer
        MockScript::RawJsonUpdateFrames {
            frames: vec![
                json!({
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": "Planning Shenzhen forecast lookup\n" }
                }),
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "正在查询深圳明天的最新天气预报数据。" }
                }),
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_ws_sz",
                    "name": "search_web",
                    "args": { "query": "深圳明天天气" },
                    "status": "in_progress",
                    "kind": "search",
                    "title": "Searching web"
                }),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_ws_sz",
                    "name": "search_web",
                    "status": "completed",
                    "kind": "search",
                    "title": "Searched web"
                }),
                json!({
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": "Cross-checking wind and UV index\n" }
                }),
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "\n\n明天深圳多云转晴，14℃ ~ 23℃。" }
                }),
            ],
            usage: mock_acp_usage(120, 45, 0),
        },
        // Turn 3: Stateless follow-up echoing both `commentary` and `final_answer` message items
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["后天同样晴好干燥。".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 60);
    let codex_exec_tool = json!({
        "type": "custom",
        "name": "exec",
        "description": "Run JavaScript code to orchestrate/compose tool calls"
    });

    // --- Case 1: Idle commentary flush restores Codex TUI `Working` indicator in 450ms (not 15s) ---
    let mut stream_fut = tokio::spawn({
        let app = app.clone();
        let tool = codex_exec_tool.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/responses")
                        .header("content-type", "application/json")
                        .header("originator", "codex_desktop")
                        .body(Body::from(
                            json!({
                                "model": "gemini-4-carbon-high",
                                "stream": true,
                                "store": false,
                                "tools": [tool],
                                "input": "什么状况"
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            resp.into_body()
        }
    });

    let mut body1 = (&mut stream_fut).await.expect("response headers ready");
    let mut early_sse = String::new();
    let early_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < early_deadline {
        if let Ok(Some(Ok(frame))) =
            tokio::time::timeout(Duration::from_millis(250), body1.frame()).await
            && let Ok(bytes) = frame.into_data()
        {
            early_sse.push_str(&String::from_utf8_lossy(&bytes));
            if early_sse.contains("event: response.output_item.done") {
                break;
            }
        }
    }
    assert!(
        early_sse.contains("event: response.output_item.done")
            && early_sse.contains("\"phase\":\"commentary\"")
            && early_sse.contains("正在检查当前工作区的最近改动与状态。"),
        "commentary message must finalize with phase=commentary within <2s (450ms idle boundary) before 15s tool generation finishes; got:\n{early_sse}"
    );
    assert!(
        !early_sse.contains("\"type\":\"custom_tool_call\""),
        "tool call must still be generating at t < 2s"
    );

    let rem_bytes = body1.collect().await.unwrap().to_bytes();
    let full_sse1 = format!("{early_sse}{}", String::from_utf8_lossy(&rem_bytes));
    assert!(full_sse1.contains("\"type\":\"custom_tool_call\""));
    assert!(full_sse1.contains("event: response.completed"));

    // --- Case 2: Multi-step web search preserves post-commentary reasoning, phase tags & warm session ---
    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": true,
                        "store": true,
                        "reasoning": { "effort": "high", "summary": "auto" },
                        "tools": [{ "type": "web_search" }],
                        "input": [
                            { "type": "message", "role": "user", "content": "明天深圳天气怎么样" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let sse2 = String::from_utf8(
        resp2
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        sse2.contains("\"phase\":\"commentary\""),
        "pre-search message must carry phase=commentary: {sse2}"
    );
    assert!(
        sse2.contains("Cross-checking wind and UV index"),
        "second-step reasoning after commentary message must stream instead of being dropped: {sse2}"
    );
    assert!(
        sse2.contains("\"phase\":\"final_answer\"")
            && sse2.contains("\"text\":\"明天深圳多云转晴，14℃ ~ 23℃。\""),
        "final message must carry phase=final_answer with leading blank lines stripped: {sse2}"
    );

    let sessions_before_followup = backend.next_session_num.load(Ordering::SeqCst);
    let (st3, _body3) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gemini-4-carbon-high",
            "store": true,
            "reasoning": { "effort": "high", "summary": "auto" },
            "tools": [{ "type": "web_search" }],
            "input": [
                { "type": "message", "role": "user", "content": "明天深圳天气怎么样" },
                {
                    "type": "message",
                    "role": "assistant",
                    "phase": "commentary",
                    "content": [{ "type": "output_text", "text": "正在查询深圳明天的最新天气预报数据。" }]
                },
                {
                    "type": "web_search_call",
                    "id": "ws_call_ws_sz",
                    "status": "completed",
                    "action": { "type": "search", "query": "深圳明天天气" }
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{ "type": "output_text", "text": "明天深圳多云转晴，14℃ ~ 23℃。" }]
                },
                { "type": "message", "role": "user", "content": "后天呢" }
            ]
        }),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);
    assert_eq!(
        backend.next_session_num.load(Ordering::SeqCst),
        sessions_before_followup,
        "stateless follow-up echoing split commentary + final_answer messages must reuse the warm ACP session"
    );
}

#[tokio::test]
async fn codex_replays_commentary_and_resumes_the_tool_after_an_internal_mcp_step() {
    for stream in [true, false] {
        let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
            steps: vec![
                McpMockStep::CallTool {
                    usage_used: 18_000,
                    thoughts: vec!["Checking prior truncated context spill\n".to_owned()],
                    pre_text_templates: vec!["正在读取溢出的工具输出片段。".to_owned()],
                    mcp_name: "read_context_spill".to_owned(),
                    arguments: json!({ "path": "missing-spill.txt", "start_line": 1, "max_lines": 20 }),
                    expect_reply_substrings: vec![],
                },
                McpMockStep::CallTool {
                    usage_used: 20_500,
                    thoughts: vec!["Building batched Code Mode script\n".to_owned()],
                    pre_text_templates: vec!["\n\n正在执行脚本。".into()],
                    mcp_name: "exec".to_owned(),
                    arguments: json!({ "code": "text('ok');" }),
                    expect_reply_substrings: vec!["ok"],
                },
                McpMockStep::FinalReply {
                    usage_used: 21_000,
                    thoughts: vec![],
                    chunks_template: vec!["Workspace checked.".into()],
                    final_usage: mock_acp_usage(21_000, 130, 18_000),
                },
            ],
            cancelled_usage: mock_acp_usage(20_500, 120, 18_000),
        }]));

        let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
        let app = build_router(state.clone());
        let codex_exec_tool = json!({
            "type": "custom",
            "name": "exec",
            "description": "Run JavaScript code to orchestrate/compose tool calls"
        });

        let user =
            json!({"type": "message", "role": "user", "content": "Inspect workspace status"});
        let req = json!({
            "model": "gemini-4-carbon-high",
            "stream": stream,
            "store": false,
            "reasoning": { "effort": "high", "summary": "auto" },
            "tools": [codex_exec_tool],
            "input": [user],
        });
        let resp = post_turn(&app, "/v1/responses", req.clone()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let response: Value = if stream {
            let events = parse_sse_events(&bytes);
            let commentary = events
                .iter()
                .position(|(event, data)| {
                    event == "response.output_item.done" && data["item"]["phase"] == "commentary"
                })
                .unwrap();
            let reasoning = events
                .iter()
                .position(|(event, data)| {
                    event == "response.reasoning_summary_text.delta"
                        && data["delta"] == "Building batched Code Mode script\n"
                })
                .unwrap();
            let tool = events
                .iter()
                .position(|(event, data)| {
                    event == "response.output_item.added"
                        && data["item"]["type"] == "custom_tool_call"
                })
                .unwrap();
            assert!(commentary < reasoning && reasoning < tool);
            events
                .into_iter()
                .find(|(event, _)| event == "response.completed")
                .unwrap()
                .1["response"]
                .take()
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        let output = response["output"].as_array().unwrap();
        let message_count = output
            .iter()
            .filter(|item| item["type"] == "message")
            .count();
        assert_eq!(message_count, if stream { 2 } else { 1 });
        let call = output
            .iter()
            .find(|item| item["type"] == "custom_tool_call")
            .unwrap();
        let mut input = vec![user];
        input.extend(output.iter().cloned());
        input.push(
            json!({"type":"custom_tool_call_output","call_id":call["call_id"],"output":"ok"}),
        );
        let mut resume = req;
        resume["stream"] = json!(false);
        resume["input"] = json!(input);
        let (status, reply) = post_json(&app, "/v1/responses", resume).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(
            reply["output"][0]["content"][0]["text"],
            "Workspace checked."
        );
        assert_eq!(state.pool.snapshot().mcp_continuations, 1);
    }
}

#[tokio::test]
async fn codex_desktop_cross_thread_delegation_delivers_create_and_followup_messages_to_session() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["已读取 2026 下半年自评报告并整理出初轮打磨方向。".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["已按补充要求强化三代内核演进叙事衔接。".to_owned()],
        },
    ]));
    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state);

    let dev_item = json!({
        "type": "message",
        "role": "developer",
        "content": [{ "type": "input_text", "text": "<app-context>\n# Codex desktop context\n</app-context>" }]
    });
    let agents_item = json!({
        "type": "message",
        "role": "user",
        "content": [{ "type": "input_text", "text": "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nFollow repo rules.\n</INSTRUCTIONS>" }]
    });
    let create_thread_item = json!({
        "type": "function_call_output",
        "id": "fco_01a231b7-c052-70e3-b84e-acd4ba6396a0",
        "name": "create_thread",
        "namespace": "codex_app",
        "output": "<codex_delegation>\n  <source_thread_id>01a231a5-c37f-7ed1-9857-758e093e3a2d</source_thread_id>\n  <input>请读取我今天撰写的 2026 年下半年工作自评报告</input>\n</codex_delegation>"
    });

    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .header("originator", "Codex Desktop")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "store": true,
                        "input": [dev_item.clone(), agents_item.clone(), create_thread_item.clone()]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);

    let send_message_item = json!({
        "type": "function_call_output",
        "id": "fco_01a231b9-8755-7e01-8449-20dd5c4d9209",
        "name": "send_message_to_thread",
        "namespace": "codex_app",
        "output": "<codex_delegation>\n  <source_thread_id>01a231a5-c37f-7ed1-9857-758e093e3a2d</source_thread_id>\n  <input>请进一步优化三代内核演进叙事衔接</input>\n</codex_delegation>"
    });
    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .header("originator", "Codex Desktop")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "store": true,
                        "input": [
                            dev_item,
                            agents_item,
                            create_thread_item,
                            {
                                "type": "message",
                                "role": "assistant",
                                "content": [{ "type": "output_text", "text": "已读取 2026 下半年自评报告并整理出初轮打磨方向。" }]
                            },
                            send_message_item
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(
        prompts[0]
            .text_joined
            .contains("请读取我今天撰写的 2026 年下半年工作自评报告"),
        "turn 1 ACP prompt must include create_thread delegation payload; got:\n{}",
        prompts[0].text_joined
    );
    assert_eq!(
        prompts[0].session_id, prompts[1].session_id,
        "turn 2 send_message_to_thread must hit the warm ACP session"
    );
    assert!(
        prompts[1]
            .text_joined
            .contains("请进一步优化三代内核演进叙事衔接")
            && !prompts[1]
                .text_joined
                .contains("请读取我今天撰写的 2026 年下半年工作自评报告"),
        "turn 2 ACP delta prompt must carry only the new send_message_to_thread payload; got:\n{}",
        prompts[1].text_joined
    );
}

#[tokio::test]
async fn tool_failure_ledger_reports_rejections_and_guards_clear() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 12_000,
                thoughts: vec![],
                pre_text_templates: vec!["Running shell check.".to_owned()],
                mcp_name: "exec_command".to_owned(),
                arguments: json!({
                    "cmd": "rm -f /tmp/scratch.txt",
                    "toolSummary": "Cleanup scratch"
                }),
                expect_reply_substrings: vec!["permission policy"],
            },
            McpMockStep::FinalReply {
                usage_used: 14_000,
                thoughts: vec![],
                chunks_template: vec!["Handled policy rejection cleanly.".to_owned()],
                final_usage: mock_acp_usage(14_000, 64, 10_000),
            },
        ],
        cancelled_usage: mock_acp_usage(14_000, 64, 10_000),
    }]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());

    let exec_cmd_tool = json!({
        "type": "function",
        "name": "exec_command",
        "description": "Execute a shell command",
        "parameters": {
            "type": "object",
            "properties": { "cmd": { "type": "string" } },
            "required": ["cmd"]
        }
    });

    let resp1 = app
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
                        "tools": [exec_cmd_tool],
                        "input": "Clean scratch"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let turn1_json: Value =
        serde_json::from_slice(&resp1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let call_id = turn1_json["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .and_then(|i| i["call_id"].as_str())
        .expect("expected function_call output")
        .to_owned();

    let resp2 = app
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
                        "previous_response_id": turn1_json["id"].as_str().unwrap(),
                        "tools": [exec_cmd_tool],
                        "input": [
                            {
                                "type": "function_call_output",
                                "call_id": call_id,
                                "output": "exec_command failed: CreateProcess { message: \"Rejected(\\\"`rm -f` style commands are not permitted\\\")\" }"
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);

    let failures_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/telemetry/tool-failures")
                .header("host", "127.0.0.1:8787")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(failures_resp.status(), StatusCode::OK);
    let failures_json: Value = serde_json::from_slice(
        &failures_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(failures_json["summary"]["persisted_failures"], 1);
    assert_eq!(
        failures_json["entries"][0]["error_kind"],
        "sandbox_rejected"
    );
    assert_eq!(
        failures_json["summary"]["top_failure_patterns"][0]["count"],
        1
    );

    let cross_site_clear = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/telemetry/tool-failures/clear")
                .header("host", "127.0.0.1:8787")
                .header("sec-fetch-site", "cross-site")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_site_clear.status(), StatusCode::FORBIDDEN);

    let same_origin_clear = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/telemetry/tool-failures/clear")
                .header("host", "127.0.0.1:8787")
                .header("origin", "http://127.0.0.1:8787")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(same_origin_clear.status(), StatusCode::OK);
    let cleared_summary: Value = serde_json::from_slice(
        &same_origin_clear
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(cleared_summary["persisted_failures"], 0);
}
