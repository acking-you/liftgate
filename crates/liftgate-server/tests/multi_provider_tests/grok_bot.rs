use liftgate_provider_grok_bot::testing::{MockGrokBot, Reply};

use super::*;

/// A registry whose Grok Bot instances (`id`, mock) sign in with a stored token.
fn grok_bot_registry(instances: &[(&str, &MockGrokBot)]) -> ProviderRuntimeRegistry {
    let mut cfg = ProviderRegistryConfig::default();
    let profiles: Vec<_> = instances
        .iter()
        .map(|(id, mock)| {
            let mut profile = ProviderProfileConfig::builtin(
                ProviderId::try_new(id).unwrap(),
                ProviderDriverKind::GrokBot,
            );
            profile.endpoint = Some(mock.url.clone());
            profile.auth = ApiKeySource::Stored;
            cfg.upsert(profile.clone());
            profile
        })
        .collect();
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    for profile in profiles {
        registry
            .upsert_provider(profile, Some("test-access-token".to_owned()))
            .unwrap();
    }
    registry
}

async fn post(router: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = router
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
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn read_file_reply() -> Reply {
    Reply::ToolCall {
        name: "read_file".into(),
        args: json!({ "path": "Cargo.toml" }),
        then: "A workspace.".into(),
    }
}

fn read_file_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "path": { "type": "string" } },
        "required": ["path"]
    })
}

#[tokio::test]
async fn grok_bot_runs_a_client_tool_round_over_responses_on_one_bot() {
    let mock = MockGrokBot::start().await;
    mock.reply([read_file_reply()]);
    let (router, _) = build_test_router(grok_bot_registry(&[("grok-bot", &mock)]), None);
    let tools = json!([{
        "type": "function",
        "name": "read_file",
        "description": "Read a file",
        "parameters": read_file_schema(),
    }]);

    let (status, first) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({ "model": "grok-bot-auto", "input": "Inspect Cargo.toml", "tools": tools, "stream": false }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let call = first["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap_or_else(|| panic!("a function call: {first}"));
    assert_eq!(call["name"], "read_file");

    let (status, second) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model": "grok-bot-auto",
            "previous_response_id": first["id"],
            "input": [{ "type": "function_call_output", "call_id": call["call_id"], "output": "[workspace]" }],
            "tools": tools,
            "stream": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert!(second.to_string().contains("A workspace."), "{second}");
    assert_eq!(mock.bots_created(), 1);
    assert_eq!(
        mock.sent().len(),
        1,
        "the output went back as the tool's answer"
    );
    assert!(mock.sent()[0].text.contains("<api_gateway_bridge_rules>"));
    assert!(
        mock.submitted()[0]
            .desktop_mcp_result
            .as_ref()
            .is_some_and(|r| r.result_json.contains("[workspace]"))
    );
}
