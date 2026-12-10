use super::*;

#[tokio::test]
async fn provider_crud_endpoints_validate_hide_secrets_and_reject_cross_origin_writes() {
    let (router, _telemetry) = build_test_router(
        ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None),
        None,
    );
    let call = |method: &str, uri: &str, origin: Option<&str>, body: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "127.0.0.1:8787")
            .header("content-type", "application/json");
        if let Some(o) = origin {
            req = req.header("origin", o);
        }
        req.body(if method == "GET" {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap()
    };
    let read = |resp: axum::response::Response| async move {
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    };
    let mut profile = serde_json::to_value(ProviderProfileConfig::builtin(
        ProviderId::try_new("corp").unwrap(),
        ProviderDriverKind::AnthropicMessages,
    ))
    .unwrap();
    profile["endpoint"] = json!("https://llm.corp.example");
    profile["auth"] = json!({ "kind": "stored" });
    // Override the default model's limits; the detail must still report the built-in default.
    let default_model = profile["default_model"].as_str().unwrap().to_owned();
    profile["custom_models"] = json!([{
        "id": default_model,
        "display_name": default_model,
        "context_window_tokens": 123_000,
        "auto_compact_token_limit": 100_000,
        "harness_context_window_tokens": 120_000
    }]);
    let upsert = json!({ "profile": profile, "api_key": "sk-secret-corp", "create": true });

    // Cross-site browser write is rejected before touching state.
    let (status, _) = read(
        router
            .clone()
            .oneshot(call(
                "POST",
                "/api/telemetry/providers/upsert",
                Some("https://evil.example"),
                upsert.clone(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Same-origin dashboard write succeeds; secrets are write-only.
    let (status, body) = read(
        router
            .clone()
            .oneshot(call(
                "POST",
                "/api/telemetry/providers/upsert",
                Some("http://127.0.0.1:8787"),
                upsert.clone(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ready");
    let (status, detail) = read(
        router
            .clone()
            .oneshot(call(
                "GET",
                "/api/telemetry/providers/corp",
                None,
                Value::Null,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["has_stored_key"], true);
    assert_eq!(detail["profile"]["endpoint"], "https://llm.corp.example");
    let window_of = |list: &Value| {
        list.as_array()
            .and_then(|models| models.iter().find(|m| m["id"] == default_model.as_str()))
            .map(|m| {
                (
                    m["context_window_tokens"].clone(),
                    m["harness_context_window_tokens"].clone(),
                )
            })
    };
    assert_eq!(
        window_of(&detail["catalog"]),
        Some((json!(123_000), json!(120_000))),
        "catalog serves the override: {detail}"
    );
    let (default_window, default_harness) =
        window_of(&detail["default_catalog"]).expect("default catalog lists the default model");
    assert_ne!(
        default_window,
        json!(123_000),
        "default catalog ignores custom_models"
    );
    assert_eq!(default_harness, Value::Null);
    assert!(!detail.to_string().contains("sk-secret-corp"));

    // `create` refuses to overwrite; enable/disable and remove round-trip.
    let (status, _) = read(
        router
            .clone()
            .oneshot(call(
                "POST",
                "/api/telemetry/providers/upsert",
                None,
                upsert,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = read(
        router
            .clone()
            .oneshot(call(
                "POST",
                "/api/telemetry/providers/enabled",
                None,
                json!({"provider_id": "corp", "enabled": false}),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = read(
        router
            .clone()
            .oneshot(call(
                "POST",
                "/api/telemetry/providers/enabled",
                None,
                json!({"provider_id": "agy", "enabled": false}),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "active provider cannot be disabled"
    );
    let (status, removed) = read(
        router
            .clone()
            .oneshot(call(
                "POST",
                "/api/telemetry/providers/remove",
                None,
                json!({"provider_id": "corp"}),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["removed"], true);
    let (status, _) = read(
        router
            .clone()
            .oneshot(call(
                "GET",
                "/api/telemetry/providers/corp",
                None,
                Value::Null,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, templates) = read(
        router
            .oneshot(call(
                "GET",
                "/api/telemetry/provider-templates",
                None,
                Value::Null,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(templates["templates"].as_array().map(Vec::len), Some(6));
}

#[tokio::test]
async fn model_listings_report_public_windows_and_500k_harness_windows_with_overrides() {
    let get_json = |router: axum::Router, uri: &'static str| async move {
        let resp = router
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()
    };

    let mut cfg = ProviderRegistryConfig::default();
    let mut gem =
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini);
    gem.auth = ApiKeySource::None;
    // User override from the dashboard: argon keeps its public window but uses a 700K harness window.
    let mut argon = gem
        .effective_models()
        .into_iter()
        .find(|m| m.id == "gemini-4-argon")
        .expect("curated gemini-4-argon");
    argon.harness_context_window_tokens = Some(700_000);
    gem.custom_models.push(argon);
    cfg.upsert(gem);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    let (router, _) = build_test_router(registry, None);

    let models = get_json(router.clone(), "/p/gemini/v1/models").await;
    let card = |id: &str| {
        models["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("{id} in /v1/models"))
            .clone()
    };
    let carbon = card("gemini-4-carbon");
    assert_eq!(carbon["context_window"], 1_048_576);
    assert_eq!(carbon["max_input_tokens"], 1_048_576);
    assert_eq!(carbon["auto_compact_token_limit"], 890_000);
    assert_eq!(carbon["harness_context_window"], 500_000);
    assert_eq!(carbon["harness_auto_compact_token_limit"], 425_000);
    assert_eq!(carbon["owned_by"], "google_gemini");
    assert!(
        !carbon["description"]
            .as_str()
            .unwrap()
            .contains("Antigravity"),
        "{carbon}"
    );
    let argon = card("gemini-4-argon");
    assert_eq!(argon["context_window"], 1_048_576);
    assert_eq!(argon["harness_context_window"], 700_000);
    assert_eq!(argon["harness_auto_compact_token_limit"], 595_000);

    let codex = get_json(router, "/p/gemini/v1/codex-models").await;
    let entry = |slug: &str| {
        codex["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["slug"] == slug)
            .unwrap_or_else(|| panic!("{slug} in /v1/codex-models"))
            .clone()
    };
    let carbon = entry("gemini-4-carbon");
    assert_eq!(carbon["context_window"], 500_000);
    assert_eq!(carbon["max_context_window"], 1_048_576);
    assert_eq!(carbon["auto_compact_token_limit"], 425_000);
    assert_eq!(entry("gemini-4-argon")["context_window"], 700_000);
}

#[tokio::test]
async fn proxy_management_endpoints_redact_credentials_enforce_in_use_and_bind_instances() {
    let root = std::env::temp_dir().join(format!("lg-srv-proxies-{}", uuid::Uuid::new_v4()));
    let registry = ProviderRuntimeRegistry::load_from_dir(
        &root,
        &liftgate_types::config::ModelId::fallback_primary(),
        None,
    )
    .unwrap();
    let (router, telemetry) = build_test_router(registry, None);

    let call = |method: &str, uri: &str, origin: Option<&str>, body: Option<Value>| {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "127.0.0.1:8787");
        if let Some(o) = origin {
            req = req.header("origin", o);
        }
        let payload = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        req.body(payload).unwrap()
    };
    let send = |method: &str, uri: &str, origin: Option<&str>, body: Option<Value>| {
        let router = router.clone();
        let req = call(method, uri, origin, body);
        async move {
            let resp = router.oneshot(req).await.unwrap();
            let status = resp.status();
            let cache_control = resp
                .headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
            let json_val = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
            (status, cache_control, json_val)
        }
    };

    // 1. Cross-origin browser writes are rejected with 403.
    let (status, _, _) = send(
        "POST",
        "/api/proxies",
        Some("https://evil.example"),
        Some(json!({ "id": "corp", "url": "http://127.0.0.1:7890", "create": true })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2. Create two named proxies (one carrying credentials, marked as default).
    let same_origin = Some("http://127.0.0.1:8787");
    let (status, cc, body) = send(
        "POST",
        "/api/proxies",
        same_origin,
        Some(json!({
            "id": "corp",
            "name": "Corp Gateway",
            "url": "http://alice:supersecret@10.10.0.1:8080",
            "note": "main proxy",
            "create": true,
            "set_default": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(cc, "no-store");
    assert_eq!(body["default_proxy_id"], "corp");
    assert_eq!(body["default_proxy"], "http://alice:***@10.10.0.1:8080");
    assert!(!body.to_string().contains("supersecret"));

    // Duplicate create is refused with 409.
    let (status, _, dup) = send(
        "POST",
        "/api/proxies",
        same_origin,
        Some(json!({ "id": "corp", "url": "http://127.0.0.1:7890", "create": true })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["error"]["code"], "proxy_exists");

    // Update using the redacted URL preserves stored credentials.
    let (status, _, _) = send(
        "POST",
        "/api/proxies",
        same_origin,
        Some(json!({
            "id": "corp",
            "name": "Corp Gateway Renamed",
            "url": "http://alice:***@10.10.0.1:8080"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let stored_corp = telemetry
        .provider_registry()
        .proxy_url_by_id(&liftgate_types::config::ProxyId::try_new("corp").unwrap())
        .unwrap();
    assert_eq!(
        stored_corp.as_str(),
        "http://alice:supersecret@10.10.0.1:8080"
    );

    // Add a second proxy without making it default.
    let (status, _, _) = send(
        "POST",
        "/api/proxies",
        same_origin,
        Some(json!({
            "id": "backup",
            "name": "Backup SOCKS",
            "url": "socks5://127.0.0.1:1080",
            "create": true,
            "set_default": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 3. Assign per-instance proxies: `openai` -> `backup`, `anthropic` -> `direct`, `gemini` -> custom credentialed URL.
    let (status, _, assigned) = send(
        "PUT",
        "/api/proxies/providers/openai",
        same_origin,
        Some(json!({ "mode": "named", "proxy_id": "backup" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{assigned}");
    assert_eq!(assigned["effective_proxy"], "socks5://127.0.0.1:1080");

    let (status, _, direct_res) = send(
        "PUT",
        "/api/proxies/providers/anthropic",
        same_origin,
        Some(json!({ "mode": "direct" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{direct_res}");
    assert!(direct_res["effective_proxy"].is_null());

    let (status, _, custom_res) = send(
        "PUT",
        "/api/proxies/providers/gemini",
        same_origin,
        Some(json!({ "mode": "custom", "url": "http://bob:custompass@127.0.0.1:9090" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{custom_res}");
    assert_eq!(
        custom_res["effective_proxy"],
        "http://bob:***@127.0.0.1:9090"
    );
    assert!(!custom_res.to_string().contains("custompass"));

    // Provider detail also redacts inline `profile.proxy` credentials.
    let (status, _, gem_detail) = send("GET", "/api/telemetry/providers/gemini", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!gem_detail.to_string().contains("custompass"));
    assert_eq!(
        gem_detail["profile"]["proxy"],
        "http://bob:***@127.0.0.1:9090"
    );
    assert_eq!(
        gem_detail["effective_proxy"],
        "http://bob:***@127.0.0.1:9090"
    );

    // 4. Deleting `backup` without `force=true` fails with 409 `proxy_in_use` naming `openai`.
    let (status, _, conflict) = send("DELETE", "/api/proxies/backup", same_origin, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"]["code"], "proxy_in_use");
    assert_eq!(conflict["error"]["providers"], json!(["openai"]));

    // Deleting `backup?force=true` unbinds `openai` back to inheriting the default `corp` proxy.
    let (status, _, after_del) = send(
        "DELETE",
        "/api/proxies/backup?force=true",
        same_origin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after_del}");
    let (_, _, openai_detail) = send("GET", "/api/telemetry/providers/openai", None, None).await;
    assert!(openai_detail["profile"]["proxy_id"].is_null());
    assert_eq!(
        openai_detail["effective_proxy"],
        "http://alice:***@10.10.0.1:8080"
    );

    // 5. Turning off default proxy keeps `corp` saved while unconfigured instances revert to direct.
    let (status, _, cleared) = send(
        "PUT",
        "/api/proxies/default",
        same_origin,
        Some(json!({ "proxy_id": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["default_proxy_id"].is_null());
    assert!(cleared["default_proxy"].is_null());
    assert_eq!(cleared["proxies"].as_array().map(Vec::len), Some(1));
    let (_, _, openai_after_clear) =
        send("GET", "/api/telemetry/providers/openai", None, None).await;
    assert!(openai_after_clear["effective_proxy"].is_null());

    let _ = std::fs::remove_dir_all(&root);
}
