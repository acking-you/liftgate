use super::*;

#[tokio::test]
async fn real_acp_wire_updates_surface_provider_hosted_search_and_fetch() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        // Turn 1: Real `agy acp 1.5.18` JSON `session/update` frames for `search_web` + native `fetch`
        MockScript::RawJsonUpdateFrames {
            frames: vec![
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Checking Shenzhen forecast." }
                }),
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_ws_real_1",
                    "name": "search_web",
                    "args": { "query": "Shenzhen weather tomorrow" },
                    "status": "in_progress",
                    "kind": "search",
                    "title": "\"Shenzhen weather tomorrow\" on Web",
                    "rawInput": { "query": "Shenzhen weather tomorrow" }
                }),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_ws_real_1",
                    "name": "search_web",
                    "args": { "query": "Shenzhen weather tomorrow" },
                    "status": "completed",
                    "kind": "search",
                    "title": "\"Shenzhen weather tomorrow\" on Web",
                    "rawInput": { "query": "Shenzhen weather tomorrow" }
                }),
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_fetch_real_1",
                    "name": "fetch_url",
                    "args": { "url": "https://weather.sz.gov.cn/forecast" },
                    "status": "in_progress",
                    "kind": "fetch",
                    "title": "Fetching https://weather.sz.gov.cn/forecast",
                    "rawInput": { "url": "https://weather.sz.gov.cn/forecast" }
                }),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_fetch_real_1",
                    "name": "fetch_url",
                    "args": { "url": "https://weather.sz.gov.cn/forecast" },
                    "status": "completed",
                    "kind": "fetch",
                    "title": "Shenzhen Meteorological Bureau",
                    "rawInput": { "url": "https://weather.sz.gov.cn/forecast" }
                }),
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Sunny, 17C-25C ([SZ Weather](https://weather.sz.gov.cn/forecast))." }
                }),
            ],
            usage: mock_acp_usage(120, 45, 80),
        },
    ]));

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state);

    // 1. Streamed `/v1/responses` with real JSON `search_web` + native `fetch` updates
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
                        "stream": true,
                        "tools": [{ "type": "web_search" }],
                        "input": "Shenzhen weather tomorrow"
                    })
                    .to_string(),
                ))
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
    assert!(sse1.contains("\"type\":\"search\",\"query\":\"Shenzhen weather tomorrow\""));
    assert!(sse1.contains("\"type\":\"open_page\",\"url\":\"https://weather.sz.gov.cn/forecast\""));
    assert_eq!(
        sse1.matches("event: response.web_search_call.searching")
            .count(),
        2,
        "both search and open_page must emit response.web_search_call.searching"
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
    assert_eq!(snap["recent_tasks"][0]["native_web_searches"], 1);
    assert_eq!(snap["recent_tasks"][0]["native_web_fetches"], 1);
}

#[tokio::test(start_paused = true)]
async fn failed_native_acp_fetch_emits_error_outcome_on_openai_and_anthropic() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::RawJsonUpdateFrames {
            frames: vec![
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_fail_oai",
                    "name": "fetch_url",
                    "args": { "url": "https://unreachable.example.org/spec" },
                    "status": "in_progress",
                    "kind": "fetch",
                    "title": "Fetching https://unreachable.example.org/spec"
                }),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_fail_oai",
                    "name": "fetch_url",
                    "status": "failed",
                    "kind": "fetch",
                    "title": "HTTP 502 Bad Gateway"
                }),
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Upstream page was unreachable." }
                }),
            ],
            usage: mock_acp_usage(80, 20, 0),
        },
        MockScript::RawJsonUpdateFrames {
            frames: vec![
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_fail_anth",
                    "name": "fetch_url",
                    "args": { "url": "https://unreachable.example.org/spec" },
                    "status": "in_progress",
                    "kind": "fetch",
                    "title": "Fetching https://unreachable.example.org/spec"
                }),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_fail_anth",
                    "name": "fetch_url",
                    "status": "failed",
                    "kind": "fetch",
                    "title": "HTTP 502 Bad Gateway"
                }),
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Could not fetch page." }
                }),
            ],
            usage: mock_acp_usage(80, 20, 0),
        },
    ]));

    let app = test_app(backend, 30);

    let resp_oai = app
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
                        "tools": [{ "type": "web_search" }],
                        "input": "Read https://unreachable.example.org/spec"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_oai.status(), StatusCode::OK);
    let sse_oai = String::from_utf8(
        resp_oai
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        sse_oai.contains("\"type\":\"web_search_call\"")
            && sse_oai.contains("\"status\":\"failed\""),
        "failed native fetch must close web_search_call with status=failed: {sse_oai}"
    );
    assert!(
        !sse_oai.contains("event: response.web_search_call.completed"),
        "failed native fetch must not emit response.web_search_call.completed: {sse_oai}"
    );

    let resp_anth = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "max_tokens": 1024,
                        "stream": false,
                        "tools": [{ "type": "web_fetch_20250910", "name": "web_fetch" }],
                        "messages": [{ "role": "user", "content": "Read https://unreachable.example.org/spec" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_anth.status(), StatusCode::OK);
    let body_anth: Value =
        serde_json::from_slice(&resp_anth.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let blocks = body_anth["content"].as_array().expect("content array");
    let wf_result = blocks
        .iter()
        .find(|b| b["type"] == "web_fetch_tool_result")
        .expect("expected web_fetch_tool_result block");
    assert_eq!(wf_result["content"]["type"], "web_fetch_tool_result_error");
    assert_eq!(wf_result["content"]["error_code"], "url_not_accessible");
}
