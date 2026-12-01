use super::*;

#[tokio::test]
async fn elastic_io_telemetry_tracks_30_tool_codex_passthrough_compound_exec_multi_file_patch_and_zero_rtt_spill()
 {
    let large_exec_output = (1..=300)
        .map(|ln| format!("src/mod_{ln:03}.rs:{ln}: pub fn handler_{ln:03}() -> bool {{ true }}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(large_exec_output.len() > 14_000);
    let spill_filename = liftgate_types::session_key::format_content_addressed_spill_filename(
        "tool_result:exec",
        &large_exec_output,
    );
    let coalesced_patch = "*** Begin Patch\n\
*** Update File: src/mod_001.rs\n\
@@\n\
-pub fn handler_001() -> bool { true }\n\
+pub fn handler_001() -> bool { false }\n\
*** Update File: src/mod_150.rs\n\
@@\n\
-pub fn handler_150() -> bool { true }\n\
+pub fn handler_150() -> bool { false }\n\
*** End Patch";

    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 42_000,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "exec".to_owned(),
                arguments: json!({
                    "code": "const [a, b] = await Promise.all([tools.exec_command({ cmd: 'rg handler src' }), tools.exec_command({ cmd: 'git status -s' })]); store('scan', a.output); text(a.output);"
                }),
                expect_reply_substrings: vec!["mcp_lg_read_context_spill", "tool-result-exec-"],
            },
            McpMockStep::CallTool {
                usage_used: 44_000,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "read_context_spill".to_owned(),
                arguments: json!({
                    "path": spill_filename,
                    "start_line": 149,
                    "max_lines": 4
                }),
                expect_reply_substrings: vec!["L150: src/mod_150.rs:150: pub fn handler_150()"],
            },
            McpMockStep::CallTool {
                usage_used: 45_500,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "apply_patch".to_owned(),
                arguments: json!({ "patch": coalesced_patch }),
                expect_reply_substrings: vec!["Success. Updated 2 files."],
            },
            McpMockStep::FinalReply {
                usage_used: 46_200,
                thoughts: vec![],
                chunks_template: vec!["Updated both handlers in one atomic patch.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 12_000,
                    output_tokens: 1_200,
                    cached_read_tokens: 120_000,
                    cached_write_tokens: 0,
                    thought_tokens: 200,
                    total_tokens: 133_200,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let spill_dir =
        std::env::temp_dir().join(format!("liftgate-elastic-io-e2e-{}", uuid::Uuid::new_v4()));
    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    state.config.spill_dir = Some(spill_dir.clone());
    let app = build_router(state.clone());

    let mut tools_arr = vec![
        json!({
            "type": "custom",
            "name": "exec",
            "description": "Run JavaScript code to orchestrate tool calls.\nTool TypeScript declarations:\n```ts\ndeclare const tools: { exec_command(args: { cmd: string }): Promise<{ output: string }>; };\n```",
            "format": { "type": "grammar", "syntax": "lark", "definition": "start: /[\\s\\S]+/" }
        }),
        json!({
            "type": "function",
            "name": "wait",
            "description": "Wait on a running exec cell.",
            "parameters": {
                "type": "object",
                "properties": { "cell_id": { "type": "string" } },
                "required": ["cell_id"]
            }
        }),
        json!({
            "type": "custom",
            "name": "apply_patch",
            "description": "Patch files with V4A format."
        }),
    ];
    for idx in 0..27 {
        tools_arr.push(json!({
            "type": "function",
            "name": format!("mcp__linear__op_{idx:02}"),
            "description": format!("Linear connector operation {idx}"),
            "parameters": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }
        }));
    }
    assert_eq!(tools_arr.len(), 30);

    // Step 1: initial turn -> suspends on `exec`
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
                        "tools": tools_arr,
                        "input": "Update handlers 001 and 150."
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
    let exec_call_id = b1["output"][0]["call_id"].as_str().unwrap().to_owned();

    // Step 2: client returns >14KB `exec` output -> gateway spills, answers `read_context_spill`
    // in 0-RTT, and suspends on coalesced 2-file `apply_patch`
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
                        "tools": tools_arr,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": exec_call_id,
                            "output": large_exec_output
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
    let patch_call_id = b2["output"][0]["call_id"].as_str().unwrap().to_owned();

    // Step 3: client returns `apply_patch` success -> final assistant completion
    let r3 = app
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
                        "previous_response_id": resp2_id,
                        "tools": tools_arr,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": patch_call_id,
                            "output": "Success. Updated 2 files."
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);

    // Inspect `/api/telemetry/snapshot` for Elastic I/O & per-session MCP summary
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

    let eio = &snap["elastic_io"];
    assert_eq!(eio["passthrough_sessions"], 1);
    assert_eq!(eio["virtualized_sessions"], 0);
    assert_eq!(eio["mcp_forwarded_tool_calls"], 2);
    assert_eq!(eio["mcp_orchestrator_calls"], 1);
    assert_eq!(eio["mcp_tool_using_turns"], 1);
    assert_eq!(eio["mcp_patch_calls"], 1);
    assert_eq!(eio["mcp_multi_file_patch_calls"], 1);
    assert_eq!(eio["mcp_patch_files_total"], 2);
    assert_eq!(eio["mcp_zero_rtt_spill_reads"], 1);
    assert_eq!(eio["mcp_tool_results_total"], 2);
    assert_eq!(eio["mcp_tool_results_spilled"], 1);
    assert!(eio["context_spills_created"].as_u64().unwrap_or(0) >= 1);
    assert!(eio["context_spills_bytes"].as_u64().unwrap_or(0) > 14_000);

    let sess_mcp = &snap["session_pool"]["sessions"][0]["mcp"];
    assert_eq!(sess_mcp["harness_profile"], "codex");
    assert_eq!(sess_mcp["orchestrator_mode"], "codex_exec");
    assert_eq!(sess_mcp["is_passthrough"], true);
    assert_eq!(sess_mcp["declared_tools"], 30);
    assert_eq!(sess_mcp["virtualized_hubs"], 0);

    let _ = std::fs::remove_dir_all(&spill_dir);
}

pub(super) async fn get_json(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

pub(super) async fn post_json(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = app
        .clone()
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
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn usage_and_pricing_endpoints_price_each_request_by_model() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::ImmediateWithExactUsage {
            usage: AcpUsage {
                input_tokens: 400_000,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                output_tokens: 20_000,
                thought_tokens: 5_000,
                total_tokens: 420_000,
            },
            reply: "Cold reply".to_owned(),
        },
        MockScript::ImmediateWithExactUsage {
            usage: AcpUsage {
                input_tokens: 100_000,
                cached_read_tokens: 300_000,
                cached_write_tokens: 0,
                output_tokens: 10_000,
                thought_tokens: 0,
                total_tokens: 410_000,
            },
            reply: "Warm reply".to_owned(),
        },
    ]));
    let state = test_state(Arc::clone(&backend), 30, None);
    let app = build_router(state.clone());
    let mut previous: Option<String> = None;
    for prompt in ["First question", "Second question"] {
        let mut body = json!({
            "model": "gemini-4-hydrogen-xhigh",
            "stream": false,
            "store": true,
            "input": prompt
        });
        if let Some(prev) = previous.as_deref() {
            body["previous_response_id"] = json!(prev);
        }
        let (status, resp) = post_json(&app, "/v1/responses", body).await;
        assert_eq!(status, StatusCode::OK, "{resp}");
        previous = resp["id"].as_str().map(str::to_owned);
    }

    // Hydrogen ($1.50 / $0.075 cached / $7.50 output per 1M): 0.6 + 0.15, then
    // 0.15 + 0.0225 + 0.075.
    let expected = 0.75 + 0.2475;
    let (status, usage) = get_json(&app, "/api/telemetry/usage").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(usage["summary"]["calls"], 2);
    assert_eq!(usage["summary"]["tokens"]["cached_input"], 300_000);
    assert_eq!(usage["summary"]["tokens"]["thought"], 5_000);
    assert!(
        (usage["summary"]["cost_usd"].as_f64().unwrap() - expected).abs() < 1e-9,
        "{usage}"
    );
    let model = &usage["models"][0];
    assert_eq!(model["model_id"], "gemini-4-hydrogen-xhigh");
    assert_eq!(model["pricing_key"], "gemini-4-hydrogen");
    assert_eq!(model["calls"], 2);

    // Ranges and per-interval series are cut from the same usage, in the caller's own bounds.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap();
    let day = 86_400_000;
    let (status, ranged) = get_json(
        &app,
        &format!("/api/telemetry/usage?from={}&to={}", now - day, now + day),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ranged}");
    assert_eq!(ranged["summary"]["calls"], 2);
    assert_eq!(ranged["summary"]["until_unix_ms"], now + day);
    assert!((ranged["summary"]["cost_usd"].as_f64().unwrap() - expected).abs() < 1e-9);
    let (_, earlier) = get_json(
        &app,
        &format!(
            "/api/telemetry/usage?from={}&to={}",
            now - 3 * day,
            now - 2 * day
        ),
    )
    .await;
    assert_eq!(earlier["summary"]["calls"], 0);
    assert!(earlier["models"].as_array().unwrap().is_empty());
    let (status, series) = get_json(
        &app,
        &format!(
            "/api/telemetry/usage/series?bounds={},{}%2C{}",
            now - 2 * day,
            now - day,
            now + day
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{series}");
    assert_eq!(series["bucket_ms"], 900_000);
    let intervals = series["intervals"].as_array().unwrap();
    assert_eq!(intervals.len(), 2);
    assert_eq!(intervals[0]["calls"], 0);
    assert_eq!(intervals[1]["calls"], 2);
    assert!((intervals[1]["cost_usd"].as_f64().unwrap() - expected).abs() < 1e-9);
    for bad in [
        "/api/telemetry/usage?from=10".to_owned(),
        "/api/telemetry/usage?from=10&to=10".to_owned(),
        "/api/telemetry/usage?from=x&to=10".to_owned(),
        "/api/telemetry/usage/series".to_owned(),
        "/api/telemetry/usage/series?bounds=5".to_owned(),
        "/api/telemetry/usage/series?bounds=5,5".to_owned(),
        "/api/telemetry/usage/series?bounds=9,5".to_owned(),
        format!(
            "/api/telemetry/usage/series?bounds={}",
            (0..=400)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
    ] {
        let (status, body) = get_json(&app, &bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }

    let (_, snapshot) = get_json(&app, "/api/telemetry/snapshot").await;
    assert_eq!(snapshot["usage"]["calls"], 2);
    let recent = snapshot["recent_tasks"].as_array().unwrap();
    let costs: Vec<f64> = recent
        .iter()
        .filter_map(|t| t["cost_usd"].as_f64())
        .collect();
    assert_eq!(
        costs.len(),
        2,
        "every completed request is priced: {snapshot}"
    );
    assert!((costs.iter().sum::<f64>() - expected).abs() < 1e-9);

    let (status, pricing) = get_json(&app, "/api/telemetry/pricing").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pricing["currency"], "USD");
    let hydrogen = pricing["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["key"] == "gemini-4-hydrogen")
        .expect("hydrogen entry")
        .clone();
    assert_eq!(hydrogen["default_price"]["output"], 7.5);
    assert!(hydrogen["custom_price"].is_null());
    assert_eq!(
        hydrogen["model_ids"],
        json!(["gemini-4-hydrogen-low", "gemini-4-hydrogen-xhigh"]),
        "catalog and recorded models are listed under their family"
    );

    // Invalid updates are rejected without side effects.
    for bad in [
        json!({ "key": "", "price": null }),
        json!({ "key": "gemini-4-hydrogen", "price": { "input": -1, "cached_input": 0, "cache_write": 0, "output": 0 } }),
        json!({ "key": "gemini-4-hydrogen", "price": null, "extra": true }),
    ] {
        let (status, _) = post_json(&app, "/api/telemetry/pricing", bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // A custom price re-prices everything recorded; `null` restores the default.
    let (status, updated) = post_json(
        &app,
        "/api/telemetry/pricing",
        json!({ "key": "gemini-4-hydrogen", "price": { "input": 1.0, "cached_input": 0.0, "cache_write": 1.0, "output": 0.0 } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(updated["revision"].as_u64().unwrap() > pricing["revision"].as_u64().unwrap());
    let (_, usage) = get_json(&app, "/api/telemetry/usage").await;
    assert!((usage["summary"]["cost_usd"].as_f64().unwrap() - 0.5).abs() < 1e-9);
    let (status, _) = post_json(
        &app,
        "/api/telemetry/pricing",
        json!({ "key": "gemini-4-hydrogen", "price": null }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, usage) = get_json(&app, "/api/telemetry/usage").await;
    assert!((usage["summary"]["cost_usd"].as_f64().unwrap() - expected).abs() < 1e-9);

    let (status, reset) = post_json(&app, "/api/telemetry/usage/reset", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reset["calls"], 0);
    let (_, usage) = get_json(&app, "/api/telemetry/usage").await;
    assert!(usage["models"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn zero_usage_mcp_suspension_still_samples_and_captures_context() {
    // No usage update arrives before the first client tool call suspends the cascade.
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 0,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "Bash".to_owned(),
                arguments: json!({ "command": "ls" }),
                expect_reply_substrings: vec!["README.md"],
            },
            McpMockStep::FinalReply {
                usage_used: 4_000,
                thoughts: vec![],
                chunks_template: vec!["Listed.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 1_000,
                    output_tokens: 10,
                    cached_read_tokens: 3_000,
                    cached_write_tokens: 0,
                    thought_tokens: 0,
                    total_tokens: 4_010,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));
    let root = std::env::temp_dir().join(format!(
        "liftgate-zero-usage-capture-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let capture_dir = root.join("context-captures");
    std::fs::create_dir_all(&capture_dir).unwrap();
    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    state.telemetry = Arc::new(TelemetryHub::with_telemetry_config(
        liftgate_server::telemetry::TelemetryConfig {
            context_capture: liftgate_server::context_capture::ContextCaptureConfig {
                enabled: true,
                dir: Some(capture_dir.clone()),
                ..liftgate_server::context_capture::ContextCaptureConfig::default()
            },
            ..liftgate_server::telemetry::TelemetryConfig::default()
        },
    ));
    let app = build_router(state.clone());
    let tools_json = json!([{
        "type": "function",
        "name": "Bash",
        "description": "Execute shell command",
        "parameters": {
            "type": "object",
            "properties": { "command": { "type": "string" } },
            "required": ["command"]
        }
    }]);

    let (status, r1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "tools": tools_json,
            "input": "List the files."
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let call_id = r1["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .and_then(|fc| fc["call_id"].as_str())
        .expect("Bash function_call")
        .to_owned();

    // The suspended turn is captured although its usage is still zero.
    let mut captured = false;
    for _ in 0..250 {
        let (_, listed) = get_json(&app, "/api/telemetry/context-captures").await;
        if listed["records"]
            .as_array()
            .is_some_and(|r| r.iter().any(|c| c["task_id"] == r1["id"]))
        {
            captured = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(captured, "zero-usage suspension must still be captured");

    // ... and the session's context composition is sampled for the tool catalog.
    let (_, calls) = get_json(&app, "/api/telemetry/tool-calls").await;
    let session_id = calls["records"][0]["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let (status, catalog) = get_json(
        &app,
        &format!("/api/telemetry/sessions/{session_id}/tool-catalog"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        catalog["segments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["key"] == "user_text" && s["bytes"].as_u64().unwrap_or(0) > 0),
        "context sample recorded: {catalog}"
    );

    let (status, _) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "previous_response_id": r1["id"],
            "tools": tools_json,
            "input": [{ "type": "function_call_output", "call_id": call_id, "output": "README.md" }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn tool_call_io_catalog_and_full_context_capture_follow_an_mcp_cascade() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 6_000,
                thoughts: vec!["Look up the shell tool first.".to_owned()],
                pre_text_templates: vec![],
                mcp_name: "search_client_tools".to_owned(),
                arguments: json!({ "query": "Bash" }),
                expect_reply_substrings: vec!["Bash"],
            },
            McpMockStep::CallTool {
                usage_used: 6_400,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "Bash".to_owned(),
                arguments: json!({ "command": "git status --short" }),
                expect_reply_substrings: vec!["M src/lib.rs"],
            },
            McpMockStep::CallTool {
                usage_used: 7_000,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "Read".to_owned(),
                arguments: json!({}),
                expect_reply_substrings: vec!["file_path"],
            },
            McpMockStep::FinalReply {
                usage_used: 7_300,
                thoughts: vec!["One modified file.".to_owned()],
                chunks_template: vec!["Only src/lib.rs changed.".to_owned()],
                final_usage: AcpUsage {
                    input_tokens: 2_000,
                    output_tokens: 120,
                    cached_read_tokens: 5_000,
                    cached_write_tokens: 0,
                    thought_tokens: 40,
                    total_tokens: 7_120,
                },
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));

    let root = std::env::temp_dir().join(format!(
        "liftgate-tool-telemetry-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    let capture_dir = root.join("context-captures");
    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    state.telemetry = Arc::new(TelemetryHub::with_telemetry_config(
        liftgate_server::telemetry::TelemetryConfig {
            cache: CacheTelemetryConfig {
                settings_path: Some(settings_path.clone()),
                ..CacheTelemetryConfig::default()
            },
            tool_calls: liftgate_server::tool_calls::ToolCallLimits::default(),
            context_capture: liftgate_server::context_capture::ContextCaptureConfig {
                enabled: false,
                dir: Some(capture_dir.clone()),
                ..liftgate_server::context_capture::ContextCaptureConfig::default()
            },
            pricing_path: None,
            usage_path: None,
            ..Default::default()
        },
    ));
    let app = build_router(state.clone());

    // Capture is opt-in: switch it on from the dashboard endpoint and persist it to settings.json.
    let (status, summary) = post_json(
        &app,
        "/api/telemetry/context-capture",
        json!({ "enabled": true, "max_records": 50, "max_total_mib": 64 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["enabled"], true);
    assert_eq!(summary["max_total_bytes"], 64 * 1024 * 1024);
    let settings: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(settings["capture_full_context"], true);
    assert_eq!(settings["max_context_captures"], 50);
    let (status, _) = post_json(
        &app,
        "/api/telemetry/context-capture",
        json!({ "max_total_mib": 1 }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "quota below 16 MiB is rejected"
    );

    let tools_json = json!([
        {
            "type": "function",
            "name": "Read",
            "description": "Read file contents",
            "parameters": {
                "type": "object",
                "properties": { "file_path": { "type": "string" } },
                "required": ["file_path"]
            }
        },
        {
            "type": "function",
            "name": "Bash",
            "description": "Execute shell command",
            "parameters": {
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"]
            }
        }
    ]);

    let (status, r1) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "instructions": "Check the workspace.",
            "tools": tools_json,
            "input": "What changed?"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let fc = r1["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("Bash function_call")
        .clone();
    let call_id = fc["call_id"].as_str().unwrap().to_owned();

    let (_, calls) = get_json(&app, "/api/telemetry/tool-calls").await;
    let records = calls["records"].as_array().unwrap();
    assert_eq!(records.len(), 2, "0-RTT search plus the pending Bash call");
    let search = records
        .iter()
        .find(|r| r["route"] == "zero_rtt_search")
        .expect("search record");
    assert_eq!(search["status"], "ok");
    assert_eq!(search["wire_tool_name"], "mcp_lg_search_client_tools");
    assert!(search["client_tool_name"].is_null());
    let bash = records
        .iter()
        .find(|r| r["call_id"] == call_id.as_str())
        .expect("bash record");
    assert_eq!(bash["status"], "pending");
    assert_eq!(bash["route"], "client_roundtrip");
    assert_eq!(bash["wire_tool_name"], "mcp_lg_Bash");
    assert_eq!(bash["client_tool_name"], "Bash");
    assert_eq!(bash["harness_profile"], "claude-code");
    assert!(bash["session_id"].is_string());
    let revision_after_r1 = calls["summary"]["revision"].as_u64().unwrap();

    let (status, r2) = post_json(
        &app,
        "/v1/responses",
        json!({
            "model": "gpt-5.4",
            "stream": false,
            "store": true,
            "previous_response_id": r1["id"],
            "tools": tools_json,
            "input": [{
                "type": "function_call_output",
                "call_id": call_id,
                "output": "\u{1b}[31m M src/lib.rs\u{1b}[0m\n"
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let final_text = r2["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "message")
        .unwrap()["content"][0]["text"]
        .clone();
    assert_eq!(final_text, "Only src/lib.rs changed.");

    let (_, delta) = get_json(
        &app,
        &format!("/api/telemetry/tool-calls?since={revision_after_r1}"),
    )
    .await;
    let changed = delta["records"].as_array().unwrap();
    assert!(changed.iter().any(|r| r["call_id"] == call_id.as_str()));
    assert!(changed.iter().all(|r| r["route"] != "zero_rtt_search"));
    let preflight = changed
        .iter()
        .find(|r| r["route"] == "zero_rtt_preflight")
        .expect("Read preflight rejection");
    assert_eq!(preflight["status"], "preflight_rejected");
    assert_eq!(preflight["error_kind"], "preflight_rejected");
    assert_eq!(delta["summary"]["stored_records"], 3);

    let (status, detail) = get_json(&app, &format!("/api/telemetry/tool-calls/{call_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["status"], "ok");
    assert_eq!(detail["output_sanitized"], true);
    assert!(detail["duration_ms"].is_u64());
    assert!(
        detail["wire_arguments"]
            .as_str()
            .unwrap()
            .contains("git status --short")
    );
    let out_text = detail["output_blocks"][0]["text"].as_str().unwrap();
    assert!(out_text.contains("M src/lib.rs") && !out_text.contains('\u{1b}'));
    let (status, _) = get_json(&app, "/api/telemetry/tool-calls/call_nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The session catalog explains how the declared tools were mounted for the model.
    let session_id = state.pool.snapshot().sessions[0].session_id.clone();
    let (status, catalog) = get_json(
        &app,
        &format!("/api/telemetry/sessions/{session_id}/tool-catalog"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog["session_id"], session_id.as_str());
    let tools = catalog["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools.iter().all(|t| t["tier"] == "direct"));
    assert!(
        catalog["wire_tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["wire_name"] == "search_client_tools" && w["role"] == "gateway")
    );
    assert!(
        catalog["bridge_rules_prompt"]
            .as_str()
            .unwrap()
            .starts_with("<api_gateway_bridge_rules>")
    );
    assert!(catalog["captured_at_unix_ms"].as_u64().unwrap() > 0);
    let segments = catalog["segments"].as_array().unwrap();
    let wire_segment = segments
        .iter()
        .find(|s| s["key"] == "wire_tools")
        .expect("wire tools segment");
    assert!(wire_segment["bytes"].as_u64().unwrap() > 0);
    let (status, _) = get_json(&app, "/api/telemetry/sessions/nope/tool-catalog").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Full-context captures are written off the async workers; wait for both turns.
    let mut captures = Value::Null;
    for _ in 0..250 {
        let (_, listed) = get_json(&app, "/api/telemetry/context-captures").await;
        if listed["records"].as_array().is_some_and(|r| r.len() >= 2) {
            captures = listed;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let capture_records = captures["records"].as_array().expect("two captures");
    let newest = &capture_records[0];
    assert_eq!(newest["task_id"], r2["id"]);
    assert!(newest["payload_bytes"].as_u64().unwrap() > 0);
    let (status, detail) = get_json(
        &app,
        &format!(
            "/api/telemetry/context-captures/{}",
            newest["task_id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        detail["payload"]["assistant_output"],
        "Only src/lib.rs changed."
    );
    let forwarded = detail["payload"]["forwarded_tools"]
        .as_array()
        .expect("lg wire tools captured for the turn");
    assert!(
        forwarded
            .iter()
            .any(|t| t["name"] == "search_client_tools" && t["role"] == "gateway"),
        "gateway search tool missing: {forwarded:?}"
    );
    assert!(
        forwarded
            .iter()
            .filter(|t| t["role"] != "gateway")
            .all(|t| t["serves"].as_array().is_some_and(|s| !s.is_empty())),
        "every non-gateway wire tool names the client tools it serves: {forwarded:?}"
    );
    assert!(
        detail["payload"]["assistant_reasoning"]
            .as_str()
            .is_some_and(|r| r.contains("One modified file."))
    );
    assert!(!detail["payload"]["messages"].as_array().unwrap().is_empty());
    let capture_files = std::fs::read_dir(&capture_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("ctx-"))
        .count();
    assert_eq!(capture_files, 2);

    let (_, trimmed) = post_json(
        &app,
        "/api/telemetry/context-capture",
        json!({ "max_records": 1 }),
    )
    .await;
    assert_eq!(trimmed["stored_records"], 1);
    let (_, cleared) = post_json(&app, "/api/telemetry/context-captures/clear", json!({})).await;
    assert_eq!(cleared["stored_records"], 0);
    let leftover = std::fs::read_dir(&capture_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("ctx-"))
        .count();
    assert_eq!(leftover, 0);

    let (_, snap) = get_json(&app, "/api/telemetry/snapshot").await;
    assert_eq!(snap["tool_call_telemetry"]["stored_records"], 3);
    assert_eq!(snap["context_capture"]["enabled"], true);
    let _ = std::fs::remove_dir_all(&root);
}
