use super::*;

#[tokio::test(start_paused = true)]
async fn runaway_post_tool_hallucination_and_malformed_call_banner_cutoff_immediately() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::ChunksThenHang {
        chunks_template: vec![
            "</client_tool_result>\n\n</user>\n<assistant>\n".to_owned(),
            "Checking repository status.\n<agy_tool_call_{NONCE}>{\"name\":\"Bash\",\"arguments\":{\"command\":\"git status\"}}</agy_tool_call_{NONCE}>\n".to_owned(),
            "⚠ Your previous response contained an improperly formatted function call\nPlease retry with a properly formatted function call\nRetries remaining: 3\n".to_owned(),
            // Duplicate retried tool call from internal ACP retry -> must be deduplicated
            "<agy_tool_call_{NONCE}>{\"name\":\"Bash\",\"arguments\":{\"command\":\"git status\"}}</agy_tool_call_{NONCE}>\n".to_owned(),
            // Runaway multi-turn hallucination -> must trigger instant turn completion WITHOUT hanging on the 3600s sleep!
            "\n</assistant>\n<user>\n<client_tool_result call_id=\"toolu_fake\" status=\"ok\">\nhallucinated output\n</client_tool_result>\n</user>\n<assistant>\n<agy_tool_call_{NONCE}>{\"name\":\"Bash\",\"arguments\":{\"command\":\"rm -rf fake\"}}</agy_tool_call_{NONCE}>".to_owned(),
        ],
    }]));

    // 120s turn timeout, yet `ChunksThenHang` sleeps 3600s: if runaway cutoff did not exit
    // immediately, this request would time out with 504 instead of returning 200 OK!
    let app = test_app(Arc::clone(&backend), 120);
    let req = json!({
        "model": "gemini-4-hydrogen-xhigh",
        "stream": false,
        "tools": [
            {
                "name": "Bash",
                "description": "Run command",
                "input_schema": { "type": "object", "properties": { "command": { "type": "string" } } }
            }
        ],
        "messages": [{ "role": "user", "content": "Check git status" }]
    });

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();

    assert_eq!(body["stop_reason"], "tool_use");
    let content = body["content"].as_array().unwrap();
    let text_blocks: Vec<&str> = content
        .iter()
        .filter(|b| b["type"] == "text")
        .map(|b| b["text"].as_str().unwrap())
        .collect();
    assert_eq!(text_blocks, vec!["Checking repository status."]);

    let tool_blocks: Vec<&Value> = content.iter().filter(|b| b["type"] == "tool_use").collect();
    assert_eq!(
        tool_blocks.len(),
        1,
        "duplicate retry tool call and post-</assistant> fake tool call must both be dropped"
    );
    assert_eq!(tool_blocks[0]["input"]["command"], "git status");
    assert_eq!(
        backend.aborted_count.load(Ordering::SeqCst),
        1,
        "tainted runaway session must be torn down immediately in the background"
    );
}

#[tokio::test(start_paused = true)]
async fn openai_codex_local_shell_encrypted_reasoning_and_mid_turn_developer_prefix_reuse() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec!["Inspecting workspace".to_owned()],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>{\"name\":\"__codex_local_shell\",\"arguments\":{\"command\":[\"git\",\"status\"],\"working_directory\":\"D:/rust_pro/agy\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        MockScript::WebSearchSplitDelta {
            query: "codex responses api".to_owned(),
            answer: "Clean working tree; see [OpenAI Docs](https://platform.openai.com/docs/api-reference/responses).".to_owned(),
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);
    let tools = json!([
        { "type": "local_shell" },
        { "type": "web_search" }
    ]);

    let req1 = json!({
        "model": "gemini-4-carbon-high",
        "stream": true,
        "include": ["reasoning.encrypted_content"],
        "instructions": "You are Codex.",
        "tools": tools,
        "input": [
            { "role": "user", "content": "Run git status and check docs" }
        ]
    });

    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let sse1 =
        String::from_utf8(r1.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(sse1.contains("\"encrypted_content\":\"agy_reasoning_v1\""));
    assert!(sse1.contains("\"type\":\"local_shell_call\""));

    let done_line = sse1
        .lines()
        .rev()
        .filter_map(|l| l.strip_prefix("data: "))
        .find(|d| d.contains("\"type\":\"response.completed\""))
        .unwrap();
    let done_val: Value = serde_json::from_str(done_line).unwrap();
    let lsh_item = done_val["response"]["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "local_shell_call")
        .unwrap();
    let call_id = lsh_item["call_id"].as_str().unwrap().to_owned();

    // Turn 2: Stateless Codex replay with mid-turn `developer` permissions block!
    let req2 = json!({
        "model": "gemini-4-carbon-high",
        "stream": true,
        "include": ["reasoning.encrypted_content"],
        "instructions": "You are Codex.",
        "tools": tools,
        "input": [
            { "role": "user", "content": "Run git status and check docs" },
            {
                "type": "local_shell_call",
                "call_id": call_id,
                "action": {
                    "type": "exec",
                    "command": ["git", "status"],
                    "working_directory": "D:/rust_pro/agy"
                }
            },
            { "role": "developer", "content": "<permissions instructions>sandbox=workspace-write</permissions instructions>" },
            {
                "type": "local_shell_call_output",
                "call_id": call_id,
                "output": "On branch main, nothing to commit"
            }
        ]
    });

    let r2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let sse2 =
        String::from_utf8(r2.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(sse2.contains("event: response.web_search_call.in_progress"));
    assert!(sse2.contains("event: response.web_search_call.searching"));
    assert!(sse2.contains("event: response.web_search_call.completed"));
    assert!(sse2.contains("\"type\":\"url_citation\""));

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert_eq!(
        prompts[1].session_id, "sess_1",
        "Codex mid-turn developer item must NOT mutate system_instructions or break SessionPool prefix hash"
    );
}

#[tokio::test(start_paused = true)]
async fn codex_0_166_massive_developer_prompt_namespace_tools_and_429_no_silent_failover() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        // 1. Primary `gemini-4-carbon-high` (`sess_1`) emits 429 banner WITHOUT trailing newline
        //    and attempts to hang 3600s -> gateway must abort in 0ms and surface 429 directly
        //    WITHOUT silently failing over to another model!
        MockScript::ChunksThenHang {
            chunks_template: vec![
                "⚠ API error (attempt 1/8): RESOURCE_EXHAUSTED (code 429): No capacity available"
                    .to_owned(),
            ],
        },
        // 2. Non-streaming retry also hits 429 -> returns HTTP 429 `rate_limit_error` directly.
        MockScript::ChunksThenHang {
            chunks_template: vec![
                "⚠ API error (attempt 1/8): RESOURCE_EXHAUSTED (code 429): No capacity available"
                    .to_owned(),
            ],
        },
        // 3. Caller retries on `gemini-4-carbon-high` (`sess_3`), succeeds, and calls
        //    a namespaced Codex tool (`multi_agent_v1.spawn_agent`)!
        MockScript::Immediate {
            thoughts: vec!["Delegating sub-task".to_owned()],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>{\"name\":\"multi_agent_v1.spawn_agent\",\"arguments\":{\"task\":\"audit workspace\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        // 4. Concurrent Codex TUI task-title generator -> routed to `gemini-4-hydrogen-low` (`sess_4`)
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Audit workspace codebase".to_owned()],
        },
        // 5. Turn 2 continuation with echoed `namespace: "multi_agent_v1"` -> reuses warm `sess_3`!
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Audit finished cleanly.".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 120);
    let massive_dev = format!(
        "You are a coding agent running in the Codex CLI, a terminal-based coding assistant. {}",
        "Follow workspace engineering conventions carefully. ".repeat(380)
    );
    let tools = json!([
        {
            "type": "function",
            "name": "exec_command",
            "description": "Execute shell command",
            "parameters": { "type": "object", "properties": { "cmd": { "type": "string" } } }
        },
        {
            "type": "namespace",
            "name": "multi_agent_v1",
            "description": "Multi-agent orchestration tools",
            "tools": [
                {
                    "type": "function",
                    "name": "spawn_agent",
                    "description": "Spawn a worker agent",
                    "defer_loading": true,
                    "parameters": { "type": "object", "properties": { "task": { "type": "string" } } }
                }
            ]
        },
        {
            "type": "namespace",
            "name": "mcp__codex_apps__pets",
            "description": "Deferred remote Pets connector",
            "tools": [
                {
                    "type": "function",
                    "name": "adopt_pet",
                    "description": "Adopt a virtual pet",
                    "defer_loading": true,
                    "parameters": { "type": "object", "properties": {} }
                }
            ]
        }
    ]);

    // Attempt 1 (streaming): hits 429 -> must emit `response.failed` (`rate_limit_exceeded`) in 0ms
    // with ZERO silent model failover!
    let req1 = json!({
        "model": "gemini-4-carbon-high",
        "stream": true,
        "reasoning": { "effort": "xhigh", "summary": "auto" },
        "tools": tools,
        "input": [
            { "role": "developer", "content": massive_dev },
            { "role": "user", "content": "hi, audit the workspace" }
        ]
    });

    let r_429_stream = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_429_stream.status(), StatusCode::OK);
    let sse_429 = String::from_utf8(
        r_429_stream
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(sse_429.contains("event: response.failed"));
    assert!(sse_429.contains("\"code\":\"rate_limit_exceeded\""));
    assert!(!sse_429.contains("claude-sonnet"));

    // Attempt 2 (non-streaming): hits 429 -> must return HTTP 429 `rate_limit_error` directly.
    let mut req1_sync = req1.clone();
    req1_sync["stream"] = json!(false);
    let r_429_sync = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req1_sync.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_429_sync.status(), StatusCode::TOO_MANY_REQUESTS);
    let b_429: Value =
        serde_json::from_slice(&r_429_sync.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(b_429["error"]["type"], "rate_limit_error");
    assert_eq!(b_429["error"]["code"], "rate_limit_exceeded");

    // Attempt 3: Caller retries on `gemini-4-carbon-high` (`sess_3`) and succeeds!
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let sse1 =
        String::from_utf8(r1.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(sse1.contains("\"namespace\":\"multi_agent_v1\""));
    assert!(sse1.contains("\"name\":\"spawn_agent\""));

    let done_line = sse1
        .lines()
        .rev()
        .filter_map(|l| l.strip_prefix("data: "))
        .find(|d| d.contains("\"type\":\"response.completed\""))
        .unwrap();
    let done_val: Value = serde_json::from_str(done_line).unwrap();
    let fc_item = done_val["response"]["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .unwrap();
    assert_eq!(fc_item["namespace"], "multi_agent_v1");
    assert_eq!(fc_item["name"], "spawn_agent");
    let call_id = fc_item["call_id"].as_str().unwrap().to_owned();

    // Concurrent Codex TUI title generator (carrying tools + developer prompt)
    let title_req = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "reasoning": { "effort": "xhigh" },
        "tools": tools,
        "input": [
            { "role": "developer", "content": "You generate short task titles." },
            { "role": "user", "content": "Generate a concise, single-line task title of at most 36 characters and under five words where possible:\nhi, audit the workspace" }
        ]
    });
    let r_title = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(title_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_title.status(), StatusCode::OK);

    // Turn 2: Codex echoes `namespace: "multi_agent_v1", name: "spawn_agent"` + `function_call_output`
    let req2 = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "reasoning": { "effort": "xhigh", "summary": "auto" },
        "tools": tools,
        "input": [
            { "role": "developer", "content": massive_dev },
            { "role": "user", "content": "hi, audit the workspace" },
            {
                "type": "function_call",
                "call_id": call_id,
                "namespace": "multi_agent_v1",
                "name": "spawn_agent",
                "arguments": "{\"task\":\"audit workspace\"}"
            },
            {
                "type": "function_call_output",
                "call_id": call_id,
                "output": "worker spawned ok"
            }
        ]
    });
    let r2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        b2["output"][0]["content"][0]["text"],
        "Audit finished cleanly."
    );

    // Verify invariants:
    // 1) `_meta.antigravity.systemPrompt.append` NEVER contained Codex's 20KB developer prompt,
    //    unpacked `multi_agent_v1.spawn_agent`, omitted `mcp__codex_apps__pets.adopt_pet`,
    //    and stripped all tools from the `sess_3` title-generator call!
    let appends = backend.recorded_system_appends.lock().unwrap().clone();
    assert_eq!(appends.len(), 4);
    assert!(
        !appends[0].contains("You are a coding agent running in the Codex CLI"),
        "massive Codex developer prompt must be moved out of systemPrompt.append"
    );
    assert!(appends[0].contains("multi_agent_v1.spawn_agent"));
    assert!(
        !appends[0].contains("adopt_pet"),
        "unused mcp__codex_apps__* bundles must remain deferred"
    );
    assert!(
        !appends[3].contains("\n<client_tools>\n") && !appends[3].contains("exec_command"),
        "auxiliary Codex title-generator call must strip client tool schemas"
    );

    // 2) Exact `-high` model was NOT mutated to `-xhigh`, NEVER silently failed over to
    //    `claude-sonnet-5-5-high` on 429, title call routed to `gemini-4-hydrogen-low`, and Turn 2
    //    reused warm `sess_3` on `gemini-4-carbon-high`!
    let models = backend.recorded_models.lock().unwrap().clone();
    assert_eq!(
        models,
        vec![
            "gemini-4-carbon-high".to_owned(),
            "gemini-4-carbon-high".to_owned(),
            "gemini-4-carbon-high".to_owned(),
            "gemini-4-hydrogen-low".to_owned(),
        ]
    );

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 5);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert!(prompts[0].text_joined.contains("<developer_instructions>"));
    assert_eq!(prompts[1].session_id, "sess_2");
    assert_eq!(prompts[2].session_id, "sess_3");
    assert_eq!(prompts[3].session_id, "sess_4");
    assert_eq!(
        prompts[4].session_id, "sess_3",
        "Turn 2 must reuse warm sess_3 with only the tool output delta"
    );
    assert!(prompts[4].text_joined.contains("worker spawned ok"));
    assert!(
        !prompts[4]
            .text_joined
            .contains("You are a coding agent running in the Codex CLI")
            && !prompts[4]
                .text_joined
                .contains("Workspace & response contract")
    );
}

#[tokio::test(start_paused = true)]
async fn individual_quota_reached_banner_exposes_non_retryable_error_without_empty_session_poisoning()
 {
    let quota_banner = "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 48m36s.\n".to_owned();
    let backend = Arc::new(MockAcpBackend::new(vec![
        // 1. Claude Code streaming turn hits individual quota -> must emit `event: error`
        //    (`invalid_request_error`), skip failover, and NOT poison SessionPool!
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![quota_banner.clone()],
        },
        // 2. Non-streaming `/v1/messages` turn hits individual quota -> 400 `invalid_request_error`
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![quota_banner.clone()],
        },
        // 3. Codex streaming `/v1/responses` turn hits individual quota -> `response.failed` (`insufficient_quota`)
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![quota_banner.clone()],
        },
        // 4. Codex non-streaming `/v1/responses` turn -> 429 `insufficient_quota`
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![quota_banner],
        },
        // 5. After quota resets, same Claude Code session history recovers cleanly on a fresh session!
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Quota reset; committed and pushed!".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);

    // 1. Streaming `/v1/messages` (Claude Code interactive turn)
    let cc_stream_req = json!({
        "model": "gemini-4-carbon-high",
        "stream": true,
        "messages": [{ "role": "user", "content": "你问他解决完了就帮忙提交并推送啊" }]
    });
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages?beta=true")
                .header("content-type", "application/json")
                .body(Body::from(cc_stream_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let sse1 =
        String::from_utf8(r1.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(
        !sse1.contains("event: message_start"),
        "pre-output quota error must not emit an empty message_start: {sse1}"
    );
    assert!(sse1.contains("event: error"));
    assert!(sse1.contains("\"type\":\"invalid_request_error\""));
    assert!(sse1.contains("Individual quota reached"));
    assert!(sse1.contains("Resets in 48m36s."));

    // Verify no silent model failover occurred (`recorded_models` has only the 1 requested model)
    // and SessionPool has 0 idle sessions (never committed an empty assistant turn!).
    assert_eq!(
        backend.recorded_models.lock().unwrap().len(),
        1,
        "account quota exhaustion must stop immediately without failing over across models"
    );
    let snap_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/telemetry/snapshot")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let snap: Value =
        serde_json::from_slice(&snap_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(snap["session_pool"]["idle_cached_sessions"], 0);
    assert_eq!(snap["metrics"]["failed_requests"], 1);

    // 2. Non-streaming `/v1/messages`
    let cc_sync_req = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "messages": [{ "role": "user", "content": "check quota sync" }]
    });
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(cc_sync_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::BAD_REQUEST);
    let b2: Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b2["error"]["type"], "invalid_request_error");
    assert!(
        b2["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Resets in 48m36s.")
    );

    // 3. Streaming `/v1/responses` (Codex CLI)
    let codex_stream_req = json!({
        "model": "gemini-4-carbon-high",
        "stream": true,
        "input": [{ "role": "user", "content": "check codex stream quota" }]
    });
    let r3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(codex_stream_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let sse3 =
        String::from_utf8(r3.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(sse3.contains("event: response.failed"));
    assert!(sse3.contains("\"code\":\"insufficient_quota\""));
    assert!(sse3.contains("Resets in 48m36s."));

    // 4. Non-streaming `/v1/responses`
    let codex_sync_req = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "input": [{ "role": "user", "content": "check codex sync quota" }]
    });
    let r4 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(codex_sync_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::TOO_MANY_REQUESTS);
    let b4: Value =
        serde_json::from_slice(&r4.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b4["error"]["type"], "insufficient_quota");
    assert_eq!(b4["error"]["code"], "insufficient_quota");

    // 5. Subsequent retry after quota resets works cleanly
    let r5 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(
                    Body::from(
                        json!({
                            "model": "gemini-4-carbon-high",
                            "stream": false,
                            "messages": [{ "role": "user", "content": "你问他解决完了就帮忙提交并推送啊" }]
                        })
                        .to_string(),
                    ),
                )
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r5.status(), StatusCode::OK);
    let b5: Value =
        serde_json::from_slice(&r5.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        b5["content"][0]["text"],
        "Quota reset; committed and pushed!"
    );
}

#[tokio::test(start_paused = true)]
async fn silent_empty_upstream_turn_fails_cleanly_instead_of_returning_blank_reply() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["   \n  ".to_owned()],
    }]));
    let app = test_app(Arc::clone(&backend), 30);

    let req = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "messages": [{ "role": "user", "content": "hello?" }]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("returned an empty response")
    );
    assert_eq!(backend.aborted_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn malformed_empty_function_call_retry_after_xml_tool_call_short_circuits_in_zero_ms() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::ChunksThenHang {
        chunks_template: vec![
            "<agy_tool_call_{NONCE}>{\"name\":\"Read\",\"arguments\":{\"file_path\":\"a.rs\"}}</agy_tool_call_{NONCE}>\n\
             <agy_tool_call_{NONCE}>{\"name\":\"Read\",\"arguments\":{\"file_path\":\"b.rs\"}}</agy_tool_call_{NONCE}>\n\
             <agy_tool_call_{NONCE}>{\"name\":\"Read\",\"arguments\":{\"file_path\":\"c.rs\"}}</agy_tool_call_{NONCE}>\n"
                .to_owned(),
            "⚠ Your previous response contained an improperly formatted function call: Malformed function call: Failed to parse function call: Function call is empty - no input to parse.\nPlease retry with a properly formatted function call\nRetries remaining: 3\n".to_owned(),
        ],
    }]));

    // `ChunksThenHang` sleeps 3600s after Chunk 2; 120s timeout proves Liftgate cuts off in 0ms
    // right when the internal malformed-call retry banner arrives, without waiting for ACP retry!
    let app = test_app(Arc::clone(&backend), 120);
    let req = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "tools": [
            {
                "name": "Read",
                "description": "Read file",
                "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } }
            }
        ],
        "messages": [{ "role": "user", "content": "Read a.rs, b.rs, and c.rs" }]
    });

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["stop_reason"], "tool_use");
    let content = body["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(backend.aborted_count.load(Ordering::SeqCst), 1);
}
