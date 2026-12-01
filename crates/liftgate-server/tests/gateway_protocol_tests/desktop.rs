use super::*;

#[tokio::test]
async fn claude_desktop_gateway_routes_discover_safe_models_and_unwrap_route_ids() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["Hello from Claude Desktop 3P".to_owned()],
    }]));
    let app = test_app_with_key(Arc::clone(&backend), 10, Some("desktop-key"));

    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/claude-desktop/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let preflight = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/claude-desktop/v1/messages")
                .header(
                    "access-control-request-headers",
                    "anthropic-dangerous-direct-browser-access, x-stainless-lang, x-api-key",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap(),
        "anthropic-dangerous-direct-browser-access, x-stainless-lang, x-api-key"
    );

    let models_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/claude-desktop/v1/models")
                .header("authorization", "bearer desktop-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(models_resp.status(), StatusCode::OK);
    let models_json: Value =
        serde_json::from_slice(&models_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let data = models_json["data"].as_array().expect("models data array");
    assert!(!data.is_empty());
    for item in data {
        let id = item["id"].as_str().unwrap();
        assert!(
            liftgate_types::model::is_claude_desktop_safe_model_id(id),
            "unsafe Claude Desktop model ID: {id}"
        );
    }

    let bootstrap_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/claude-desktop/user/bootstrap")
                .header("authorization", "Bearer desktop-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bootstrap_resp.status(), StatusCode::OK);
    let bootstrap_json: Value = serde_json::from_slice(
        &bootstrap_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(bootstrap_json["builtinBrowserEnabled"], true);

    let flash_route = liftgate_types::model::encode_claude_desktop_route_id("gemini-3.8-flash-low");
    let msg_req = json!({
        "model": format!("{flash_route}[1m]"),
        "max_tokens": 1024,
        "stream": false,
        "messages": [{ "role": "user", "content": "ping" }]
    });
    let msg_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/claude-desktop/v1/messages")
                .header("authorization", "Bearer desktop-key")
                .header("content-type", "application/json")
                .body(Body::from(msg_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(msg_resp.status(), StatusCode::OK);
    let recorded = backend.recorded_models.lock().unwrap();
    assert_eq!(recorded.as_slice(), &["gemini-3.8-flash-low"]);
}

#[tokio::test]
async fn claude_desktop_canonical_slots_route_effort_dynamically_and_detect_6x_titles() {
    let backend = Arc::new(MockAcpBackend::new(
        (0..4)
            .map(|_| MockScript::Immediate {
                thoughts: vec![],
                chunks_template: vec!["ok".to_owned()],
            })
            .collect(),
    ));
    let app = test_app_with_key(Arc::clone(&backend), 10, None);
    let (status, catalog) = get_json(&app, "/claude-desktop/v1/models").await;
    assert_eq!(status, StatusCode::OK);
    let family = catalog["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["display_name"] == "Gemini 4 Hydrogen")
        .unwrap();
    assert_eq!(family["maxEffort"], "xhigh");
    let slot = format!("{}[1m]", family["id"].as_str().unwrap());
    for config in [
        json!({"output_config":{"effort":"xhigh"}}),
        json!({"output_config":{"effort":"low"}}),
        json!({"thinking":{"type":"disabled"}}),
        json!({"system":"You write short session titles."}),
    ] {
        let mut body = config;
        body["model"] = json!(slot);
        body["messages"] = json!([{"role":"user","content":"quick question"}]);
        body["max_tokens"] = json!(512);
        let (status, response) = post_json(&app, "/claude-desktop/v1/messages", body).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["model"], slot);
    }
    let recorded = backend.recorded_models.lock().unwrap();
    assert_eq!(
        recorded.as_slice(),
        &[
            "gemini-4-hydrogen-xhigh",
            "gemini-4-hydrogen-low",
            "gemini-4-hydrogen-low",
            "gemini-4-hydrogen-low",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn codex_sse_streams_apply_patch_start_and_deltas_live_before_closing_tag() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::PacedChunks {
        chunk_delay: Duration::from_secs(25),
        chunks_template: vec![
            "我先扩展 `config_sync.rs`、`cli.rs` 与 `harness.rs`。\n<agy_tool_call_{NONCE}>\n{\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n*** Update File: crates/liftgate/src/app/config_sync.rs\\n".to_owned(),
            "@@\\n-old_line\\n+new_line_with_\\\"quotes\\\"\\n".to_owned(),
            "*** End Patch\"}\n</agy_tool_call_{NONCE}>".to_owned(),
        ],
    }]));

    let app = test_app(Arc::clone(&backend), 120);
    let req = json!({
        "model": "gpt-5.4",
        "stream": true,
        "tools": [
            {
                "type": "custom",
                "name": "apply_patch",
                "description": "Apply a patch to files",
                "format": { "type": "text" }
            }
        ],
        "input": [{ "role": "user", "content": "Extend config_sync.rs" }]
    });

    let start_instant = tokio::time::Instant::now();
    let resp = app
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
    let mut body = resp.into_body();

    // Read early SSE frames BEFORE the 25s sleep for Chunk 2 elapses!
    let mut early_sse = String::new();
    while !(early_sse.contains("response.custom_tool_call_input.delta")
        && early_sse.contains("\"type\":\"custom_tool_call\""))
    {
        let frame = tokio::time::timeout(Duration::from_secs(1), body.frame())
            .await
            .expect("must flush message.done + custom_tool_call.added + first delta in <1s without waiting 50s for closing tag")
            .expect("SSE stream still open")
            .expect("valid body frame");
        if let Ok(bytes) = frame.into_data() {
            early_sse.push_str(std::str::from_utf8(&bytes).unwrap());
        }
    }
    assert!(
        start_instant.elapsed() < Duration::from_secs(1),
        "early SSE frames must arrive at 0s before Chunk 2's 25s sleep, got {:?}",
        start_instant.elapsed()
    );

    // Verify preceding AgentMessage already closed (`response.output_item.done`) AND `apply_patch`
    // `custom_tool_call` was added (`status: "in_progress"`) before Chunk 2 even starts!
    let mut saw_early_msg_done = false;
    let mut saw_early_ctc_added = false;
    let mut streamed_deltas = Vec::new();
    for line in early_sse.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let ev: Value = serde_json::from_str(data).unwrap();
        match ev["type"].as_str() {
            Some("response.output_item.done") if ev["item"]["type"] == "message" => {
                assert_eq!(
                    ev["item"]["content"][0]["text"],
                    "我先扩展 `config_sync.rs`、`cli.rs` 与 `harness.rs`。\n"
                );
                saw_early_msg_done = true;
            }
            Some("response.output_item.added") if ev["item"]["type"] == "custom_tool_call" => {
                assert!(
                    saw_early_msg_done,
                    "AgentMessage must finalize before CustomToolCall opens"
                );
                assert_eq!(ev["item"]["name"], "apply_patch");
                assert_eq!(ev["item"]["status"], "in_progress");
                assert_eq!(ev["item"]["input"], "");
                saw_early_ctc_added = true;
            }
            Some("response.custom_tool_call_input.delta") => {
                streamed_deltas.push(ev["delta"].as_str().unwrap().to_owned());
            }
            _ => {}
        }
    }
    assert!(saw_early_msg_done);
    assert!(saw_early_ctc_added);
    assert!(!streamed_deltas.is_empty());

    // Now collect remaining SSE frames (advancing past the two 25s chunk delays)
    let rest_bytes = body.collect().await.unwrap().to_bytes();
    let rest_sse = std::str::from_utf8(&rest_bytes).unwrap();
    let mut done_input: Option<String> = None;
    let mut item_done_input: Option<String> = None;
    for line in rest_sse.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let ev: Value = serde_json::from_str(data).unwrap();
        match ev["type"].as_str() {
            Some("response.custom_tool_call_input.delta") => {
                streamed_deltas.push(ev["delta"].as_str().unwrap().to_owned());
            }
            Some("response.custom_tool_call_input.done") => {
                done_input = ev["input"].as_str().map(str::to_owned);
            }
            Some("response.output_item.done") if ev["item"]["type"] == "custom_tool_call" => {
                item_done_input = ev["item"]["input"].as_str().map(str::to_owned);
            }
            _ => {}
        }
    }

    let expected_patch = "*** Begin Patch\n*** Update File: crates/liftgate/src/app/config_sync.rs\n@@\n-old_line\n+new_line_with_\"quotes\"\n*** End Patch";
    assert!(
        streamed_deltas.len() >= 3,
        "expected >=3 incremental delta frames across 3 chunks, got {:?}",
        streamed_deltas
    );
    assert_eq!(streamed_deltas.concat(), expected_patch);
    assert_eq!(done_input.as_deref(), Some(expected_patch));
    assert_eq!(item_done_input.as_deref(), Some(expected_patch));
}
