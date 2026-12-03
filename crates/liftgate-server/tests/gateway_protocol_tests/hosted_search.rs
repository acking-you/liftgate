use super::*;

#[tokio::test(start_paused = true)]
async fn acp_web_search_split_delta_merges_into_responses_item() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::WebSearchSplitDelta {
        query: "rust 2024 edition".to_owned(),
        answer: "Grounded answer.".to_owned(),
    }]));
    let app = test_app(backend, 30);

    let req = json!({
        "model": "gemini-3.8-flash-high",
        "stream": false,
        "input": "Search Rust 2024",
        "tools": [{ "type": "web_search_preview" }]
    });

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let out = body["output"].as_array().unwrap();
    let ws = out
        .iter()
        .find(|i| i["type"] == "web_search_call")
        .expect("expected merged web_search_call output item");
    assert_eq!(ws["action"]["query"], "rust 2024 edition");

    // Verify `/api/telemetry/snapshot` recorded the completed turn, tokens, and idle session
    let snap_resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/telemetry/snapshot")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(snap_resp.status(), StatusCode::OK);
    let snap: Value =
        serde_json::from_slice(&snap_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(snap["metrics"]["completed_requests"], 1);
    assert_eq!(snap["metrics"]["total_input_tokens"], 80);
    assert_eq!(snap["session_pool"]["idle_cached_sessions"], 1);
    assert_eq!(snap["recent_tasks"][0]["phase"], "completed");
}

#[tokio::test(start_paused = true)]
async fn claude_code_web_search_three_request_flow_and_dynamic_billing_headers() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        // req_1: main agent emits client `WebSearch` tool_use with omitted adaptive thinking
        MockScript::Immediate {
            thoughts: vec!["Hidden adaptive reasoning".to_owned()],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>{\"name\":\"WebSearch\",\"arguments\":{\"query\":\"Rust 2024 edition\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        // req_2: Claude Code WebSearch sub-request (`web_search_20250305` + forced `tool_choice`)
        MockScript::WebSearchSplitDelta {
            query: "Rust 2024 edition".to_owned(),
            answer: "Rust 2024 stabilized async closures.\n\nSources:\n- [Rust 2024 Guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html)".to_owned(),
        },
        // req_3: Turn 2 reuses `sess_1` despite changed billing nonce + `<total_tokens>`, and strips ACP retry banner
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![
                "\n⚠ API error (attempt 1): transient 503 — retrying in 1s...\n".to_owned(),
                "Rust 2024 includes async closures ([Rust 2024 Guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html)).".to_owned(),
            ],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);
    let client_tools = json!([
        {
            "name": "WebSearch",
            "description": "Search the web",
            "input_schema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"],
                "additionalProperties": false
            }
        }
    ]);

    // 1. Turn 1 (`req_1`)
    let req1 = json!({
        "model": "gemini-4-carbon-high",
        "max_tokens": 64000,
        "thinking": { "type": "adaptive", "display": "omitted" },
        "output_config": { "effort": "high" },
        "stream": true,
        "system": [
            { "type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.296.16a; cc_entrypoint=sdk-cli;" },
            { "type": "text", "text": "You are a Claude agent, built on Anthropic's Claude Agent SDK." },
            { "type": "text", "text": "Helpful coding assistant.\n<total_tokens>15000000 tokens left</total_tokens>" }
        ],
        "tools": client_tools,
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": "<system-reminder>\n<total_tokens>15000000 tokens left</total_tokens>\n</system-reminder>" },
                    { "type": "text", "text": "Search Rust 2024 edition" }
                ]
            }
        ]
    });

    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages?beta=true")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let sse1 = String::from_utf8(
        resp1
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        !sse1.contains("\"thinking_delta\""),
        "display=omitted must suppress raw thinking SSE deltas"
    );
    assert!(sse1.contains("\"name\":\"WebSearch\""));

    let tool_start_line = sse1
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .find(|d| d.contains("\"type\":\"tool_use\""))
        .unwrap();
    let tool_start_json: Value = serde_json::from_str(tool_start_line).unwrap();
    let toolu_id = tool_start_json["content_block"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Sub-request (`req_2`) from Claude Code's WebSearch executor
    let req2 = json!({
        "model": "gemini-4-carbon-high",
        "max_tokens": 64000,
        "thinking": { "type": "disabled" },
        "output_config": { "effort": "high" },
        "stream": true,
        "system": [
            { "type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.296.4f2; cc_entrypoint=sdk-cli;" },
            { "type": "text", "text": "You run a web search for another Claude model." }
        ],
        "tools": [{ "type": "web_search_20250305", "name": "web_search", "max_uses": 8 }],
        "tool_choice": { "type": "tool", "name": "web_search" },
        "messages": [
            {
                "role": "user",
                "content": [{ "type": "text", "text": "Perform a web search for the query: Rust 2024 edition" }]
            }
        ]
    });

    // Domain filters and zero-use caps cannot be represented on ACP and must still be rejected
    // before opening a session, while Claude Code's default `max_uses: 8` budget succeeds.
    for bad_tool in [
        json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 8, "allowed_domains": ["doc.rust-lang.org"] }),
        json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 0 }),
        json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 1 }),
    ] {
        let mut restricted_req = req2.clone();
        restricted_req["tools"] = json!([bad_tool]);
        let restricted = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(restricted_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(restricted.status(), StatusCode::BAD_REQUEST);
    }

    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages?beta=true")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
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
    assert!(sse2.contains("Rust 2024 Guide"));
    assert!(sse2.contains("\"type\":\"server_tool_use\""));
    assert!(sse2.contains("\"type\":\"web_search_tool_result\""));
    assert!(
        sse2.contains("\"url\":\"https://doc.rust-lang.org/edition-guide/rust-2024/index.html\"")
    );
    assert!(sse2.contains("\"web_search_requests\":1"));

    // 3. Turn 2 (`req_3`) with mutated billing header & mutated `<total_tokens>`
    let req3 = json!({
        "model": "gemini-4-carbon-high",
        "max_tokens": 64000,
        "thinking": { "type": "adaptive", "display": "omitted" },
        "output_config": { "effort": "high" },
        "stream": false,
        "system": [
            { "type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.296.693; cc_entrypoint=sdk-cli;" },
            { "type": "text", "text": "You are a Claude agent, built on Anthropic's Claude Agent SDK." },
            { "type": "text", "text": "Helpful coding assistant.\n<total_tokens>14999975 tokens left</total_tokens>" }
        ],
        "tools": client_tools,
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": "<system-reminder>\n<total_tokens>14999975 tokens left</total_tokens>\n</system-reminder>" },
                    { "type": "text", "text": "Search Rust 2024 edition" }
                ]
            },
            {
                "role": "assistant",
                "content": [
                    { "type": "tool_use", "id": toolu_id, "name": "WebSearch", "input": { "query": "Rust 2024 edition" } }
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": toolu_id,
                        "content": "Web search results...\n<system-reminder>\n<total_tokens>14999975 tokens left</total_tokens>\n</system-reminder>"
                    }
                ]
            }
        ]
    });

    let resp3 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages?beta=true")
                .header("content-type", "application/json")
                .body(Body::from(req3.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3: Value =
        serde_json::from_slice(&resp3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let reply_text = body3["content"][0]["text"].as_str().unwrap();
    assert!(!reply_text.contains("⚠ API error"));
    assert!(reply_text.contains("Rust 2024 includes async closures"));

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 3);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert_eq!(prompts[1].session_id, "sess_2");
    assert_eq!(
        prompts[2].session_id, "sess_1",
        "Turn 2 must reuse sess_1 despite mutated billing header and <total_tokens>"
    );
}

#[tokio::test(start_paused = true)]
async fn claude_code_parallel_tool_calls_and_effort_override() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec![
            "Reading both files in parallel.\n<agy_tool_call_{NONCE}>{\"name\":\"Read\",\"arguments\":{\"file_path\":\"Cargo.toml\"}}</agy_tool_call_{NONCE}>\n<agy_tool_call_{NONCE}>{\"name\":\"Read\",\"arguments\":{\"file_path\":\"web/package.json\"}}</agy_tool_call_{NONCE}>".to_owned(),
        ],
    }]));

    let app = test_app(Arc::clone(&backend), 30);
    let req = json!({
        "model": "gemini-4-carbon-high",
        "max_tokens": 32000,
        "thinking": { "type": "adaptive", "display": "omitted" },
        "output_config": { "effort": "medium" },
        "stream": false,
        "tools": [
            {
                "name": "Read",
                "description": "Read file",
                "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } }
            }
        ],
        "messages": [{ "role": "user", "content": "Read Cargo.toml and web/package.json" }]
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
    let tool_blocks: Vec<&Value> = content.iter().filter(|b| b["type"] == "tool_use").collect();
    assert_eq!(tool_blocks.len(), 2);

    let models = backend.recorded_models.lock().unwrap();
    assert_eq!(
        models.first().map(String::as_str),
        Some("gemini-4-carbon-medium")
    );
}

#[tokio::test(start_paused = true)]
async fn auto_mode_classifier_and_away_recap_route_to_flash_without_stealing_session() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        // 1. Main interactive Turn 1 on `gemini-4-hydrogen-xhigh`
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>{\"name\":\"Bash\",\"arguments\":{\"command\":\"cargo test\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        // 2. Claude Code Auto Mode Stage 1 classifier (`stream: false`)
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["<block>no</block>".to_owned()],
        },
        // 3. Claude Code background away-recap sharing main session prefix
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Running cargo test in workspace.".to_owned()],
        },
        // 4. Main interactive Turn 2 continuing `sess_1`
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["All tests passed!".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);
    let tools = json!([
        {
            "name": "Bash",
            "description": "Execute bash command",
            "input_schema": { "type": "object", "properties": { "command": { "type": "string" } } }
        }
    ]);

    // 1. Interactive Turn 1 (`cch=11111`)
    let turn1 = json!({
        "model": "gemini-4-hydrogen-xhigh",
        "stream": false,
        "system": "x-anthropic-billing-header: cc_version=2.1.296; cch=11111;\nMain coding prompt; cch=11111;",
        "tools": tools,
        "messages": [{ "role": "user", "content": "Run cargo test" }]
    });
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(turn1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let b1: Value =
        serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let toolu_id = b1["content"][0]["id"].as_str().unwrap().to_owned();

    // 2. Auto Mode Stage 1 classifier requesting heavy `gemini-4-carbon-high` -> must override to `gemini-4-hydrogen-low`!
    let auto_req = json!({
        "model": "gemini-4-carbon-high",
        "stream": false,
        "thinking": { "type": "adaptive", "display": "omitted" },
        "system": "Transcript classifier for auto mode.",
        "messages": [
            {
                "role": "user",
                "content": "Err on the side of blocking. Stage 1 does NOT apply user intent or ALLOW exceptions — stage 2 will handle those.\nRespond with <block>yes</block> or <block>no</block>."
            }
        ]
    });
    let r_auto = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(auto_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let b_auto: Value =
        serde_json::from_slice(&r_auto.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_auto["content"][0]["text"], "<block>no</block>");

    // 3. Forked away-recap sharing main session history -> must NOT steal `sess_1`!
    let recap_req = json!({
        "model": "gemini-4-hydrogen-xhigh",
        "stream": false,
        "system": "x-anthropic-billing-header: cc_version=2.1.296; cch=22222;\nMain coding prompt; cch=22222;",
        "messages": [
            { "role": "user", "content": "Run cargo test" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": toolu_id, "name": "Bash", "input": { "command": "cargo test" } }] },
            { "role": "user", "content": "The user stepped away and is coming back. Recap in under 40 words." }
        ]
    });
    let r_recap = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(recap_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_recap.status(), StatusCode::OK);

    // 4. Interactive Turn 2 (`cch=99999`) -> must STILL reuse `sess_1`!
    let turn2 = json!({
        "model": "gemini-4-hydrogen-xhigh",
        "stream": false,
        "system": "x-anthropic-billing-header: cc_version=2.1.296; cch=99999;\nMain coding prompt; cch=99999;",
        "tools": tools,
        "messages": [
            { "role": "user", "content": "Run cargo test" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": toolu_id, "name": "Bash", "input": { "command": "cargo test" } }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": toolu_id, "content": "test result: ok." }] }
        ]
    });
    let r2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(turn2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);

    let models = backend.recorded_models.lock().unwrap().clone();
    assert_eq!(
        models,
        vec![
            "gemini-4-hydrogen-xhigh".to_owned(),
            "gemini-4-hydrogen-low".to_owned(),
            "gemini-4-hydrogen-low".to_owned(),
        ]
    );
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts[0].session_id, "sess_1");
    assert_eq!(prompts[1].session_id, "sess_2");
    assert_eq!(prompts[2].session_id, "sess_3");
    assert_eq!(
        prompts[3].session_id, "sess_1",
        "Main interactive Turn 2 must reuse sess_1 untouched by Auto Mode & away-recap"
    );
}

#[tokio::test]
async fn acp_web_search_unwraps_grounding_redirects_and_preserves_session_reuse() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let redirect_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect_addr = redirect_listener.local_addr().unwrap();
    let head_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&head_hits);

    let redirect_server = tokio::spawn(async move {
        while let Ok((mut sock, _)) = redirect_listener.accept().await {
            let hits = Arc::clone(&hits_clone);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_line = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
                assert!(
                    req_line.starts_with("HEAD /grounding-api-redirect/"),
                    "expected non-following HEAD probe, got: {req_line}"
                );
                hits.fetch_add(1, Ordering::SeqCst);
                let location = if req_line.contains("AUZIYQ_GUIDE==") {
                    "https://doc.rust-lang.org/edition-guide/rust-2024/index.html"
                } else {
                    "https://en.wikipedia.org/wiki/Rust_(programming_language)"
                };
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 251\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.flush().await;
            });
        }
    });

    let prefix = format!("http://{redirect_addr}/grounding-api-redirect/");
    let r_guide = format!("{prefix}AUZIYQ_GUIDE==");
    let r_wiki = format!("{prefix}AUZIYQ_WIKI=");

    let backend = Arc::new(MockAcpBackend::new(vec![
        // 1. Ephemeral Claude Code `WebSearch` subrequest (`stream: true`, `max_uses: 8`)
        MockScript::WebSearchSplitDelta {
            query: "Rust 2024 edition".to_owned(),
            answer: format!(
                "Rust 2024 stabilized async closures ([Guide]({r_guide})).\n\nSources:\n- [Rust 2024 Guide]({r_guide})\n- [Rust Wiki]({r_wiki})"
            ),
        },
        // 2. `@passthrough` request must keep raw grounding URLs without probing
        MockScript::WebSearchSplitDelta {
            query: "raw passthrough".to_owned(),
            answer: format!("Raw:\n\nSources:\n- [Raw]({prefix}AUZIYQ_RAW==)"),
        },
        // 3. Multi-turn non-ephemeral session Turn 1 with grounded redirect
        MockScript::WebSearchSplitDelta {
            query: "Rust 2024".to_owned(),
            answer: format!("See [Rust 2024 Guide]({r_guide})."),
        },
        // 4. Multi-turn Turn 2 reuses warm ACP session when client echoes unwrapped URL back
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Follow-up confirmed.".to_owned()],
        },
    ]));

    let state = test_state(Arc::clone(&backend), 30, None);
    let resolver = Arc::new(
        liftgate_grounding_redirect::GroundingRedirectResolver::with_loopback_prefix_for_testing(
            prefix.as_str(),
        ),
    );
    let registry = liftgate_server::provider_runtime::ProviderRuntimeRegistry::default()
        .with_grounding_redirects(resolver);
    state.telemetry.set_provider_registry(Arc::new(registry));
    let app = build_router(state);
    let post_raw = |uri: &'static str, body: Value| {
        let app = app.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            resp.into_body().collect().await.unwrap().to_bytes()
        }
    };

    // 1. Streaming Claude Code WebSearch subrequest
    let sse = String::from_utf8(
        post_raw(
            "/v1/messages?beta=true",
            json!({
                "model": "gemini-4-carbon-high",
                "max_tokens": 16000,
                "stream": true,
                "system": "You run a web search for another Claude model.",
                "tools": [{ "type": "web_search_20250305", "name": "web_search", "max_uses": 8 }],
                "tool_choice": { "type": "tool", "name": "web_search" },
                "messages": [{ "role": "user", "content": "Perform a web search for the query: Rust 2024 edition" }]
            }),
        )
        .await
        .to_vec(),
    )
    .unwrap();
    assert!(
        !sse.contains("grounding-api-redirect"),
        "both web_search_tool_result and Sources text must unwrap grounding redirects: {sse}"
    );
    assert!(
        sse.contains("\"url\":\"https://doc.rust-lang.org/edition-guide/rust-2024/index.html\"")
    );
    assert!(
        sse.contains("\"url\":\"https://en.wikipedia.org/wiki/Rust_%28programming_language%29\"")
    );
    assert!(sse.contains(
        "[Rust 2024 Guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html)"
    ));
    // Duplicate `r_guide` (inline + Sources) only probed once; `r_wiki` probed once => 2 total.
    assert_eq!(head_hits.load(Ordering::SeqCst), 2);

    // 2. Explicit `@passthrough` skips redirect unwrapping and makes 0 HEAD probes.
    let pt_body: Value = serde_json::from_slice(
        &post_raw(
            "/p/agy@passthrough/v1/messages",
            json!({
                "model": "gemini-4-carbon-high",
                "max_tokens": 4096,
                "stream": false,
                "tools": [{ "type": "web_search_20250305", "name": "web_search", "max_uses": 8 }],
                "messages": [{ "role": "user", "content": "Perform a web search for the query: raw passthrough" }]
            }),
        )
        .await,
    )
    .unwrap();
    assert!(pt_body.to_string().contains("AUZIYQ_RAW=="));
    assert_eq!(head_hits.load(Ordering::SeqCst), 2);

    // 3. Multi-turn non-ephemeral session reuses warm ACP session after URL unwrapping.
    let t1_body: Value = serde_json::from_slice(
        &post_raw(
            "/v1/messages",
            json!({
                "model": "gemini-4-carbon-high",
                "max_tokens": 4096,
                "stream": false,
                "tools": [{ "type": "web_search_20250305", "name": "web_search" }],
                "messages": [{ "role": "user", "content": "Check Rust 2024 guide link" }]
            }),
        )
        .await,
    )
    .unwrap();
    let unwrapped_text = t1_body["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "text")
        .and_then(|b| b["text"].as_str())
        .unwrap()
        .to_owned();
    assert_eq!(
        unwrapped_text,
        "See [Rust 2024 Guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html)."
    );
    // `r_guide` hit the shared cache from step 1 -> still 2 total network probes!
    assert_eq!(head_hits.load(Ordering::SeqCst), 2);

    let _ = post_raw(
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 4096,
            "stream": false,
            "tools": [{ "type": "web_search_20250305", "name": "web_search" }],
            "messages": [
                { "role": "user", "content": "Check Rust 2024 guide link" },
                { "role": "assistant", "content": [{ "type": "text", "text": unwrapped_text }] },
                { "role": "user", "content": "Thanks, confirm." }
            ]
        }),
    )
    .await;
    redirect_server.abort();
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(
        prompts[2].session_id, prompts[3].session_id,
        "Turn 2 echoing unwrapped grounding URL must match committed post_turn_hash and reuse warm ACP session"
    );
}
