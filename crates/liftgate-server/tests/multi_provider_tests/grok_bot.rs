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

#[tokio::test]
async fn grok_bot_tool_ids_reach_anthropic_clients_as_toolu_ids_and_complete() {
    let mock = MockGrokBot::start().await;
    mock.reply([read_file_reply()]);
    let (router, telemetry) = build_test_router(grok_bot_registry(&[("grok-bot", &mock)]), None);
    let tools = json!([{ "name": "read_file", "description": "Read a file", "input_schema": read_file_schema() }]);
    let question = json!({ "role": "user", "content": "Inspect Cargo.toml" });

    let (status, first) = post(
        &router,
        "/p/grok-bot/v1/messages",
        json!({ "model": "grok-bot-auto", "max_tokens": 1024, "messages": [question], "tools": tools }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let tool_use = first["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "tool_use")
        .unwrap_or_else(|| panic!("a tool_use block: {first}"))
        .clone();
    let id = tool_use["id"].as_str().unwrap();
    assert!(id.starts_with("toolu_lg_gb_v1_"), "{id}");

    let (status, second) = post(
        &router,
        "/p/grok-bot/v1/messages",
        json!({
            "model": "grok-bot-auto",
            "max_tokens": 1024,
            "tools": tools,
            "messages": [
                question,
                { "role": "assistant", "content": [tool_use] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": id, "content": "[workspace]" }] },
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert!(second.to_string().contains("A workspace."), "{second}");
    assert_eq!(mock.bots_created(), 1);
    let (_, calls) = api(&router, "GET", "/api/telemetry/tool-calls", None, None).await;
    assert!(
        calls.to_string().contains(id) && !calls.to_string().contains("\"pending\""),
        "the call completes under the id the client saw: {calls}"
    );
    drop(telemetry);
}

#[tokio::test]
async fn grok_bot_refusals_fail_over_only_along_a_committed_transition() {
    let (busy, backup) = (MockGrokBot::start().await, MockGrokBot::start().await);
    busy.refuse("FREE_TIER_BUSY");
    backup.reply([Reply::Text("from the backup".into())]);
    let registry = grok_bot_registry(&[("grok-bot", &busy), ("grok-bot-2", &backup)]);
    let (router, _) = build_test_router(registry, None);
    let hi = json!({ "model": "grok-bot-auto", "input": "hi", "stream": false });

    // A refusal is a 429 on the requested instance: no silent failover.
    let (status, body) = post(&router, "/p/grok-bot/v1/responses", hi.clone()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let (status, _) = api(
        &router,
        "DELETE",
        "/api/instances/grok-bot/cooldowns",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    commit_ops(
        &router,
        json!([
            { "op": "create_route", "id": "gb" },
            { "op": "replace", "route": "gb", "document": {
                "id": "gb",
                "root": { "kind": "chain", "id": "root", "stages": [
                    { "kind": "pool", "id": "primary", "members": [
                        { "kind": "instance", "id": "primary.gb", "instance": "grok-bot" }
                    ] },
                    { "kind": "pool", "id": "backup", "when": { "errors": ["rate_limited"] }, "members": [
                        { "kind": "instance", "id": "backup.gb", "instance": "grok-bot-2" }
                    ] }
                ] }
            } }
        ]),
    )
    .await;
    let (status, body) = post(&router, "/p/route:gb/v1/responses", hi).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("from the backup"), "{body}");
    let (_, traces) = api(&router, "GET", "/api/traces?route=gb", None, None).await;
    assert!(
        traces[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["step"] == "failover" && s["error"] == "rate_limited"),
        "{traces}"
    );
}

#[tokio::test]
async fn grok_bot_connection_test_and_plan_quota() {
    let mock = MockGrokBot::start().await;
    let (router, _) = build_test_router(grok_bot_registry(&[("grok-bot", &mock)]), None);

    let (status, probe) = api(
        &router,
        "POST",
        "/api/telemetry/providers/test",
        Some("http://127.0.0.1:8787"),
        Some(json!({ "provider_id": "grok-bot" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{probe}");
    assert_eq!(probe["ok"], true);
    assert_eq!(
        probe["models_discovered"], 2,
        "grok-bot-auto and grok-bot-chat"
    );

    let (status, headers, quota) = api_with(
        &router,
        "GET",
        "/api/telemetry/quota?provider=grok-bot",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");
    assert_eq!(headers["cache-control"], "no-store");
    let row = &quota["providers"][0];
    assert_eq!(row["snapshot"]["plan"], "SuperGrok", "{quota}");
    let remaining = row["snapshot"]["groups"][0]["meters"][0]["remaining"]
        .as_f64()
        .unwrap();
    assert!((remaining - 0.75).abs() < 1e-6, "{quota}");
}
