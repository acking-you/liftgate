use liftgate_provider_gemini_app::GeminiAppInstancePool;
use liftgate_provider_gemini_app::testing::{FakeReply, MockGeminiApp, TEST_COOKIE};

use super::*;

/// A registry whose built-in Gemini App instance signs in to `peer` with a stored cookie.
fn gemini_app_registry(peer: &MockGeminiApp) -> ProviderRuntimeRegistry {
    let registry = ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None)
        .with_gemini_app_pool(GeminiAppInstancePool::with_test_peer(&peer.url));
    let mut profile =
        ProviderProfileConfig::builtin(ProviderId::gemini_app(), ProviderDriverKind::GeminiApp);
    profile.auth = ApiKeySource::Stored;
    profile.force_direct_proxy = true;
    registry
        .upsert_provider(profile, Some(TEST_COOKIE.to_owned()))
        .unwrap();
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

#[tokio::test]
async fn gemini_app_runs_a_client_tool_round_in_one_conversation_and_reports_refusals() {
    let peer = MockGeminiApp::start().await;
    let call = r#"<agy_tool_call_$nonce>{"name": "read_file", "arguments": {"path": "Cargo.toml"}}</agy_tool_call_$nonce>"#;
    peer.reply([
        FakeReply::answer(&format!("Let me check.\n{call}")),
        FakeReply::answer("A workspace."),
        FakeReply::Refuse(1037),
    ]);
    let dir = std::env::temp_dir().join(format!("lg-history-{}", uuid::Uuid::new_v4()));
    let (router, native) = build_test_router(gemini_app_registry(&peer), Some(dir.clone()));
    let request = |messages: Value| {
        json!({
            "model": "gemini-app-auto",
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
    let (status, first) = post(
        &router,
        "/p/gemini-app/v1/messages",
        request(json!(messages)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["stop_reason"], "tool_use", "{first}");
    let call = &first["content"][1];
    assert_eq!(call["name"], "read_file", "{first}");
    assert_eq!(call["input"], json!({ "path": "Cargo.toml" }));
    assert!(first["usage"]["input_tokens"].as_u64() > Some(0), "{first}");

    messages.push(json!({ "role": "assistant", "content": first["content"] }));
    messages.push(json!({
        "role": "user",
        "content": [{
            "type": "tool_result",
            "tool_use_id": call["id"],
            "content": "[workspace]",
        }],
    }));
    let (status, second) = post(
        &router,
        "/p/gemini-app/v1/messages",
        request(json!(messages)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["content"][0]["text"], "A workspace.", "{second}");

    let received = peer.received();
    let [opening, result] = received.as_slice() else {
        panic!("expected two messages: {received:?}");
    };
    assert!(opening.prompt.contains("- read_file: Read a file"));
    assert!(opening.prompt.contains("You are a coding agent."));
    assert_eq!(result.continues, ["c_1", "r_1", "rc_1"]);
    assert!(result.prompt.contains("[workspace]"));
    assert!(!result.prompt.contains("Inspect Cargo.toml"));

    // A refusal reaches the client as one, without a second message or another provider.
    let (status, refused) = post(
        &router,
        "/p/gemini-app/v1/responses",
        json!({ "model": "gemini-app-auto", "input": "Hi", "stream": false }),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    assert!(
        refused.to_string().contains("usage limit is reached"),
        "{refused}"
    );
    assert_eq!(peer.received().len(), 3);
    assert!(
        native
            .snapshot_tasks()
            .3
            .iter()
            .all(|task| task.provider_id == "gemini-app")
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_gemini_app_cookie_is_checked_and_never_becomes_another_api_key() {
    let dir = std::env::temp_dir().join(format!("lg-gemini-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let load = || {
        ProviderRuntimeRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap()
    };
    let id = ProviderId::gemini_app();
    let mut profile = ProviderProfileConfig::builtin(id.clone(), ProviderDriverKind::GeminiApp);
    profile.auth = ApiKeySource::Stored;
    let registry = load();
    assert!(
        registry
            .upsert_provider(profile.clone(), Some("not a cookie".to_owned()))
            .is_err()
    );
    registry
        .upsert_provider(profile.clone(), Some(TEST_COOKIE.to_owned()))
        .unwrap();
    assert!(registry.probe_target(&id).unwrap().1.is_some());

    // Another driver by hand: the cookie is still stored, but is no key for it.
    let file = dir.join("providers.json");
    let edited = std::fs::read_to_string(&file)
        .unwrap()
        .replace(r#""gemini_app""#, r#""openai_responses""#);
    std::fs::write(&file, &edited).unwrap();
    assert_eq!(load().probe_target(&id).unwrap().1, None);

    profile.endpoint = Some("https://relay.test".to_owned());
    assert!(registry.upsert_provider(profile.clone(), None).is_err());
    profile.driver = ProviderDriverKind::OpenAiResponses;
    registry.upsert_provider(profile, None).unwrap();
    assert!(!registry.has_stored_key(&id));
    let _ = std::fs::remove_dir_all(dir);
}
