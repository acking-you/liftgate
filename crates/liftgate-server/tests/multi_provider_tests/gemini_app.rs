use liftgate_provider_gemini_app::testing::{MockGeminiApp, Reply};

use super::*;

/// A registry whose Gemini App instances (`id`, mock) sign in with a stored cookie.
fn gemini_app_registry(instances: &[(&str, &MockGeminiApp)]) -> ProviderRuntimeRegistry {
    let mut cfg = ProviderRegistryConfig::default();
    let profiles: Vec<_> = instances
        .iter()
        .map(|(id, mock)| {
            let mut profile = ProviderProfileConfig::builtin(
                ProviderId::try_new(id).unwrap(),
                ProviderDriverKind::GeminiApp,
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
            .upsert_provider(
                profile,
                Some("__Secure-1PSID=test_psid; __Secure-1PSIDTS=test_psidts".to_owned()),
            )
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

fn read_file_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "path": { "type": "string" } },
        "required": ["path"]
    })
}

#[tokio::test]
async fn gemini_app_runs_a_client_tool_round_over_responses() {
    let mock = MockGeminiApp::start().await;
    mock.reply([
        Reply::ToolCallText {
            prefix: "Let me check.\n".into(),
            tool: "read_file".into(),
            args: json!({ "path": "Cargo.toml" }),
            suffix: String::new(),
        },
        Reply::Text {
            chunks: vec!["A workspace.".into()],
            metadata: ["c_gw".into(), "r_gw2".into()],
        },
    ]);
    let dir = std::env::temp_dir().join(format!("lg-history-{}", uuid::Uuid::new_v4()));
    let (router, native) = build_test_router(
        gemini_app_registry(&[("gemini-app", &mock)]),
        Some(dir.clone()),
    );
    let tools = json!([{
        "type": "function",
        "name": "read_file",
        "description": "Read a file",
        "parameters": read_file_schema(),
    }]);

    let (status, first) = post(
        &router,
        "/p/gemini-app/v1/responses",
        json!({
            "model": "gemini-app-auto",
            "input": "Inspect Cargo.toml",
            "tools": tools,
            "stream": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let call = first["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap_or_else(|| panic!("expected function_call in {first}"));
    assert_eq!(call["name"], "read_file");
    let parsed_args: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(parsed_args, json!({ "path": "Cargo.toml" }));

    let response_id = first["id"].as_str().unwrap();
    let call_id = call["call_id"].as_str().unwrap();
    let (status, second) = post(
        &router,
        "/p/gemini-app/v1/responses",
        json!({
            "model": "gemini-app-auto",
            "previous_response_id": response_id,
            "input": [{
                "type": "function_call_output",
                "call_id": call_id,
                "output": "A workspace.",
            }],
            "tools": tools,
            "stream": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let output_text = second["output"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(
        output_text.contains("A workspace."),
        "expected 'A workspace.' in {second}"
    );

    let (_, _, _, tasks) = native.snapshot_tasks();
    assert_eq!(tasks.len(), 2, "expected two tasks: {tasks:?}");
    assert!(
        tasks.iter().all(|t| matches!(
            t.tool_transport,
            liftgate_types::telemetry::ClientToolTransport::XmlFallback { .. }
        )),
        "expected XmlFallback tool_transport in {tasks:?}"
    );

    let reqs = mock.requests();
    let gen_reqs: Vec<_> = reqs
        .iter()
        .filter(|r| r.path.contains("StreamGenerate"))
        .collect();
    assert_eq!(
        gen_reqs.len(),
        2,
        "expected 2 StreamGenerate requests, got {}",
        gen_reqs.len()
    );
    assert!(
        gen_reqs[1].body.contains("c_gw"),
        "expected second StreamGenerate f.req to carry conversation id c_gw: {}",
        gen_reqs[1].body
    );

    let _ = std::fs::remove_dir_all(dir);
}
