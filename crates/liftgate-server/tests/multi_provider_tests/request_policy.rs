use super::*;

#[tokio::test]
async fn media_retention_forwards_only_the_latest_ten_images_unless_passthrough() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_srv = Arc::clone(&captured_bodies);
    tokio::spawn(async move {
        for _ in 0..2 {
            let (mut s, _) = listener.accept().await.unwrap();
            let req = read_raw_http_body(&mut s).await;
            captured_srv.lock().unwrap().push(req);
            let sse = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"seen\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
                "data: [DONE]\n\n"
            );
            s.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse}")
                    .as_bytes(),
            )
            .await
            .unwrap();
            drop(s);
        }
    });

    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut oai =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    oai.endpoint = Some(format!("http://{addr}/v1"));
    oai.auth = ApiKeySource::None;
    reg_cfg.upsert(oai);
    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(reg_cfg, None), None);

    let mut content = Vec::new();
    for id in 0..13 {
        content.push(json!({
            "type": "input_image",
            "image_url": format!("data:image/png;base64,aW1hZ2Ut{id:02}"),
        }));
    }
    content.push(json!({ "type": "input_text", "text": "Describe the screenshots." }));
    let body = json!({
        "model": "gpt-5.4",
        "stream": false,
        "input": [{ "type": "message", "role": "user", "content": content }],
    })
    .to_string();

    for uri in [
        "/p/openai/v1/responses",
        "/p/openai@passthrough/v1/responses",
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    }

    let seen = captured_bodies.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let images = |req: &Value| -> Vec<String> {
        let mut out = Vec::new();
        for item in req["input"].as_array().into_iter().flatten() {
            for part in item["content"].as_array().into_iter().flatten() {
                if part["type"] == "input_image" {
                    out.push(part["image_url"].as_str().unwrap_or_default().to_owned());
                }
            }
        }
        out
    };
    let optimized = images(&seen[0]);
    assert_eq!(optimized.len(), 10);
    assert!(
        optimized[0].ends_with("aW1hZ2Ut03"),
        "the 3 oldest images are dropped"
    );
    assert!(seen[0].to_string().contains("10 most recent attachments"));
    assert!(seen[0].to_string().contains("Describe the screenshots."));
    assert_eq!(
        images(&seen[1]).len(),
        13,
        "passthrough forwards every image"
    );
}

#[tokio::test]
async fn anthropic_disabled_thinking_does_not_enable_native_extended_thinking() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_srv = Arc::clone(&captured_bodies);

    tokio::spawn(async move {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let body = read_raw_http_body(&mut stream).await;
            captured_srv.lock().unwrap().push(body);
            let sse = concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20}}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            );
            stream
                .write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse}")
                        .as_bytes(),
                )
                .await
                .unwrap();
        }
    });

    let mut anth = ProviderProfileConfig::builtin(
        ProviderId::anthropic(),
        ProviderDriverKind::AnthropicMessages,
    );
    anth.endpoint = Some(format!("http://{addr}/v1"));
    anth.auth = ApiKeySource::Stored;
    let registry = ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None);
    registry
        .upsert_provider(anth, Some("sk-ant-test".to_owned()))
        .expect("upsert anthropic");
    let (router, _) = build_test_router(registry, None);

    for config in [
        json!({"type":"disabled"}),
        json!({"type":"disabled","effort":"high"}),
        json!({"type":"adaptive","effort":"low"}),
    ] {
        let mut payload = json!({"model":"claude-sonnet-4-6", "max_tokens":8192, "messages":[{"role":"user","content":"hello"}], "thinking":{"type":config["type"]}});
        if let Some(effort) = config.get("effort") {
            payload["output_config"] = json!({"effort":effort});
        }
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/p/anthropic/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let seen = captured_bodies.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0]["thinking"]["type"], "disabled");
    assert_eq!(seen[1]["thinking"]["type"], "disabled");
    assert_eq!(seen[1]["output_config"]["effort"], "high");
    assert_eq!(
        seen[2]["thinking"],
        json!({ "type": "enabled", "budget_tokens": 2048 }),
        "adaptive + low effort still enables native thinking"
    );
}

#[tokio::test]
async fn claude_desktop_session_slot_plan_stays_stable_across_catalog_refresh() {
    use liftgate_desktop_catalog::{
        ClaudeDesktopModelInput, ClaudeDesktopSlotPlan, plan_claude_desktop_models_with_pinned,
    };
    let provider = ProviderId::openai();
    let mut profile =
        ProviderProfileConfig::builtin(provider.clone(), ProviderDriverKind::OpenAiResponses);
    profile.default_model = liftgate_types::config::ModelId::try_new("model-z").unwrap();
    let registry = ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None);
    registry.upsert_provider(profile, None).unwrap();
    let catalog = |ids: &[&str]| {
        ids.iter()
            .map(|id| {
                serde_json::from_value(json!({
        "id":id,"display_name":id,"context_window_tokens":200000,"auto_compact_token_limit":170000
    })).unwrap()
            })
            .collect()
    };
    registry.set_discovered_models(&provider, catalog(&["model-b", "model-z"]));
    let (app, hub) = build_test_router(registry, None);
    let get = async |uri: String| {
        let res = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 128 * 1024).await.unwrap()).unwrap();
        (status, body)
    };
    let bare = "/p/openai/claude-desktop";
    let (status, models) = get(format!("{bare}/v1/models")).await;
    assert_eq!(status, StatusCode::OK);
    let card = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["display_name"] == "model-b")
        .unwrap();
    let slot = card["id"].as_str().unwrap();
    let models = [ClaudeDesktopModelInput {
        id: "model-b".into(),
        display_name: "Model B".into(),
        context_window: 200000,
    }];
    let plan = ClaudeDesktopSlotPlan::from_families(&plan_claude_desktop_models_with_pinned(
        &models,
        &Default::default(),
    ));
    let pinned = format!("{bare}/s/{}", plan.encode().unwrap());
    let registry = hub.provider_registry();
    registry.set_discovered_models(&provider, catalog(&["model-a", "model-b", "model-z"]));
    for base in [bare, &pinned] {
        let (status, card) = get(format!("{base}/v1/models/{slot}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(card["display_name"], "model-b");
    }
    registry.set_discovered_models(&provider, catalog(&["model-a", "model-z"]));
    for base in [bare, &pinned] {
        assert_eq!(
            get(format!("{base}/v1/models/{slot}")).await.0,
            StatusCode::NOT_FOUND
        );
        let request = Request::post(format!("{base}/v1/messages")).header("content-type","application/json")
            .body(Body::from(json!({"model":slot,"max_tokens":128,"messages":[{"role":"user","content":"hello"}]}).to_string())).unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        get(format!("{bare}/s/invalid/v1/models")).await.0,
        StatusCode::BAD_REQUEST
    );
}
