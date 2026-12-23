use liftgate_provider_gemini_app::testing::{FakeBrowser, FakeReply};

use super::*;

async fn post(router: &axum::Router, uri: &str, key: &str, body: Value) -> (StatusCode, Value) {
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .header("x-liftgate-browser", key)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test(start_paused = true)]
async fn gemini_app_runs_a_client_tool_round_in_the_paired_browser_alone() {
    let registry = ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None);
    let bridge = Arc::clone(registry.browser());
    let dir = std::env::temp_dir().join(format!("lg-history-{}", uuid::Uuid::new_v4()));
    let (router, native) = build_test_router(registry, Some(dir.clone()));
    let request = |messages: Value| {
        json!({
            "model": "gemini-app-carbon",
            "max_tokens": 1024,
            "system": "You are a coding agent.",
            "messages": messages,
            "tools": [{
                "name": "read_file",
                "description": "Read a file",
                "input_schema": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"],
                },
            }],
        })
    };
    let mut messages = vec![json!({ "role": "user", "content": "Inspect Cargo.toml" })];

    // No other provider steps in while no browser is connected, and none connects unpaired.
    let uri = "/p/gemini-app/v1/messages";
    let (status, refused) = post(&router, uri, "", request(json!(messages))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{refused}");
    let hello = json!({ "build": "", "name": "Other" });
    for path in ["/api/browser/next", "/api/browser/report"] {
        let (status, _) = post(&router, path, "a guess", hello.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert!(bridge.connected().is_none());

    let call = "```text\n<agy_tool_call_$nonce>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"Cargo.toml\"}}\n</agy_tool_call_$nonce>\n```";
    let browser = FakeBrowser::connect(
        bridge,
        [
            FakeReply::blocks(["Let me check.", call]),
            FakeReply::blocks(["A workspace."]),
        ],
    )
    .await;
    let (status, first) = post(&router, uri, "", request(json!(messages))).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["stop_reason"], "tool_use", "{first}");
    let call = &first["content"][1];
    assert_eq!(call["name"], "read_file", "{first}");
    assert_eq!(call["input"], json!({ "path": "Cargo.toml" }));

    messages.push(json!({ "role": "assistant", "content": first["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{
            "type": "tool_result",
            "tool_use_id": call["id"],
            "content": "[workspace]",
        }],
    }));
    let (status, second) = post(&router, uri, "", request(json!(messages))).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["content"][0]["text"], "A workspace.", "{second}");

    let received = browser.received();
    let [opening, result] = received.as_slice() else {
        panic!("expected two messages: {received:?}");
    };
    let prompt = |message: &Value| message["prompt"].as_str().unwrap().to_owned();
    assert!(prompt(opening).contains("- read_file: Read a file"));
    assert!(prompt(opening).contains("You are a coding agent."));
    // Each message is a chat of its own, with the whole history.
    assert!(prompt(result).contains("Inspect Cargo.toml"));
    assert!(prompt(result).contains("[workspace]"));
    assert!(
        native
            .snapshot_tasks()
            .3
            .iter()
            .all(|task| task.provider_id == "gemini-app")
    );
    let _ = std::fs::remove_dir_all(dir);
}
