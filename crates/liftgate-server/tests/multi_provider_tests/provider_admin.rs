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
            .clone()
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
    assert_eq!(
        templates["templates"].as_array().map(Vec::len),
        Some(ProviderDriverKind::ALL.len())
    );

    // A sign-in's answers (which may be a key), its metrics and a Pi sign-out are the dashboard's
    // alone: another site's page is refused before anything runs.
    let session = "0123456789abcdef0123456789abcdef";
    for (method, uri, body) in [
        (
            "POST",
            format!("/api/telemetry/providers/login/{session}/input"),
            json!({ "prompt_seq": 1, "value": "sk-secret-answer" }),
        ),
        (
            "GET",
            "/api/telemetry/providers/login-metrics".to_owned(),
            Value::Null,
        ),
        (
            "POST",
            "/api/telemetry/providers/pi-logout".to_owned(),
            json!({ "provider_id": "pi", "upstream_provider": "anthropic" }),
        ),
        (
            "POST",
            "/api/telemetry/providers/omp-logout".to_owned(),
            json!({ "provider_id": "omp", "upstream_provider": "anthropic" }),
        ),
        (
            "POST",
            "/api/telemetry/providers/cli-install".to_owned(),
            json!({ "driver": "codex_app_server", "method": "npm" }),
        ),
        (
            "DELETE",
            "/api/telemetry/providers/cli-install".to_owned(),
            Value::Null,
        ),
    ] {
        let (status, _) = read(
            router
                .clone()
                .oneshot(call(method, &uri, Some("https://evil.example"), body))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    // The gateway installs a CLI only for a dashboard it serves on a loopback listener, which
    // this router (served by no listener) is not: nothing runs.
    let mut install = call(
        "POST",
        "/api/telemetry/providers/cli-install",
        Some("http://127.0.0.1:8787"),
        json!({ "driver": "codex_app_server", "method": "npm" }),
    );
    install.headers_mut().insert(
        "x-liftgate-client",
        axum::http::HeaderValue::from_static("dashboard"),
    );
    let (status, body) = read(router.clone().oneshot(install).await.unwrap()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "install_on_the_host");
    // An answer for a session that is not running reaches nothing.
    let (status, _) = read(
        router
            .oneshot(call(
                "POST",
                &format!("/api/telemetry/providers/login/{session}/input"),
                Some("http://127.0.0.1:8787"),
                json!({ "prompt_seq": 1, "value": "sk-secret-answer" }),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        matches!(status, StatusCode::NOT_FOUND | StatusCode::CONFLICT),
        "{status}"
    );
}

#[tokio::test]
async fn proxy_endpoints_keep_passwords_to_themselves_and_guard_writes() {
    let root = std::env::temp_dir().join(format!("lg-srv-proxies-{}", uuid::Uuid::new_v4()));
    let registry = ProviderRuntimeRegistry::load_from_dir(
        &root,
        &liftgate_types::config::ModelId::fallback_primary(),
        None,
    )
    .unwrap();
    let (router, telemetry) = build_test_router(registry, None);
    let send = |method: &str, uri: &str, origin: &str, body: Option<Value>| {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "127.0.0.1:8787")
            .header("origin", origin)
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        let (router, call) = (router.clone(), format!("{method} {uri}"));
        async move {
            let resp = router.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            assert!(!text.contains("s3cret"), "{call} leaked a password: {text}");
            (
                status,
                serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
            )
        }
    };
    let own = "http://127.0.0.1:8787";
    let hk = json!({ "name": "HK Edge", "url": "http://alice:s3cret@10.0.0.2:8080" });

    // Another site's page can neither change nor read the proxies.
    assert_eq!(
        send(
            "POST",
            "/api/proxies",
            "https://evil.example",
            Some(hk.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send("GET", "/api/proxies", "https://evil.example", None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let (status, body) = send("POST", "/api/proxies", own, Some(hk.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["proxies"][0]["id"], "hk-edge");
    assert_eq!(body["proxies"][0]["url"], "http://alice:***@10.0.0.2:8080");
    let (status, body) = send(
        "POST",
        "/api/proxies",
        own,
        Some(json!({ "id": "hk-edge", "url": "7890" })),
    )
    .await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::CONFLICT, &json!("proxy_exists"))
    );
    // A bad address is refused without being repeated.
    let (status, _) = send(
        "POST",
        "/api/proxies",
        own,
        Some(json!({ "url": "http://alice:s3cret@ bad" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The masked address sent back keeps the password.
    let edit = json!({ "name": "HK", "url": "http://alice:***@10.0.0.2:8080" });
    assert_eq!(
        send("PUT", "/api/proxies/hk-edge", own, Some(edit)).await.0,
        StatusCode::OK
    );
    // A masked password never follows the address to another endpoint.
    let elsewhere = json!({ "url": "http://alice:***@10.0.0.3:8080" });
    let (status, body) = send("PUT", "/api/proxies/hk-edge", own, Some(elsewhere)).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::BAD_REQUEST, &json!("proxy_password_masked"))
    );
    let id = liftgate_types::config::ProxyId::try_new("hk-edge").unwrap();
    let stored = telemetry.provider_registry().proxy_url(&id).unwrap();
    assert_eq!(stored.as_str(), "http://alice:s3cret@10.0.0.2:8080");

    // A string names a saved proxy; only `null` leaves no default.
    let set_default = |id: Value| {
        send(
            "PUT",
            "/api/proxies/default",
            own,
            Some(json!({ "proxy_id": id })),
        )
    };
    assert_eq!(
        set_default(json!("hk-edge")).await.1["default_proxy_id"],
        "hk-edge"
    );
    assert_eq!(set_default(json!("off")).await.0, StatusCode::BAD_REQUEST);
    assert!(set_default(Value::Null).await.1["default_proxy_id"].is_null());

    let saved = json!({ "mode": "saved", "proxy_id": "hk-edge" });
    assert_eq!(
        send("PUT", "/api/proxies/providers/openai", own, Some(saved))
            .await
            .0,
        StatusCode::OK
    );
    let (_, detail) = send("GET", "/api/telemetry/providers/openai", own, None).await;
    assert_eq!(detail["effective_proxy"], "http://alice:***@10.0.0.2:8080");

    // In use: refused, unless forced, which moves `openai` to the default (none here).
    let (status, body) = send("DELETE", "/api/proxies/hk-edge", own, None).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::CONFLICT, &json!("proxy_in_use"))
    );
    assert_eq!(
        send("DELETE", "/api/proxies/hk-edge?force=true", own, None)
            .await
            .0,
        StatusCode::OK
    );
    let (_, detail) = send("GET", "/api/telemetry/providers/openai", own, None).await;
    assert!(detail["effective_proxy"].is_null(), "{detail}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn paired_devices_can_monitor_the_host_but_need_separate_terminal_and_login_authorization()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_web_access::{Pairing, WebAccess};

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let state = Fixture(std::env::temp_dir().join(format!("lg-quota-{}", uuid::Uuid::new_v4())));
    let key = "A".repeat(43);
    liftgate_state_file::write_private(&state.0.join("web-access/machine.key"), key.as_bytes())?;
    let (router, _) = build_test_router(
        ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None),
        None,
    );
    let request = |path| {
        Request::builder()
            .uri(path)
            .header("host", "gateway.example")
            .header("x-forwarded-proto", "https")
            .header("x-liftgate-client", "cli")
    };
    let quota = "/api/telemetry/quota?cache_only=1";
    let direct = router
        .clone()
        .oneshot(request(quota).body(Body::empty())?)
        .await?;
    assert_eq!(direct.status(), StatusCode::FORBIDDEN);

    let access = WebAccess::open(&state.0, "https://gateway.example", None)?;
    let remote = liftgate_server::routes::protected_dashboard(router, access);
    let (registration, token) = Pairing::new(key, "test CLI".to_owned())?;
    let pair = request("/api/web/pair")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&registration)?))?;
    assert_eq!(
        remote.clone().oneshot(pair).await?.status(),
        StatusCode::NO_CONTENT
    );
    for (method, endpoint, expected) in [
        ("GET", quota, StatusCode::OK),
        ("GET", "/api/host/metrics", StatusCode::OK),
        ("GET", "/api/telemetry/accounts", StatusCode::FORBIDDEN),
        ("POST", "/api/telemetry/accounts", StatusCode::FORBIDDEN),
        ("POST", "/api/host/terminal", StatusCode::FORBIDDEN),
        (
            "POST",
            "/api/telemetry/providers/login",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let req = request(endpoint)
            .method(method)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())?;
        assert_eq!(remote.clone().oneshot(req).await?.status(), expected);
    }
    let spec = request("/api/openapi.json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())?;
    let response = remote.clone().oneshot(spec).await?;
    let spec: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 2 * 1024 * 1024).await?)?;
    assert_eq!(spec["servers"][0]["url"], "https://gateway.example");
    assert_eq!(
        spec["paths"]["/api/host/terminal"]["post"]["security"],
        json!([{"bearer":[],"terminalGrant":[]},{"webDevice":[],"terminalGrant":[]}])
    );

    let rpc = |body: Vec<u8>| {
        request("/mcp")
            .method("POST")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body))
    };
    let mut oversized = vec![json!({"jsonrpc": "2.0", "id": "host", "method": "tools/list"})];
    oversized.resize(
        GatewayLimits::default().channel_capacity().get() + 1,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    let encoded = serde_json::to_vec(&oversized)?;
    let rejected = remote.clone().oneshot(rpc(encoded.clone())?).await?;
    assert_eq!(rejected.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let error = liftgate_mcp_gateway::bridge_error(&encoded, "HTTP 413").ok_or("missing reply")?;
    let error: Value = serde_json::from_slice(&error)?;
    assert_eq!(error.as_array().map(Vec::len), Some(1));
    assert_eq!(error[0]["id"], "host");
    assert_eq!(error[0]["error"]["code"], -32000);

    let rpc = rpc(serde_json::to_vec(&json!([
        {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "liftgate_host_metrics"}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "liftgate_terminal_open",
            "arguments": {"cols":80, "rows":24}}},
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "liftgate_guide"}}
    ]))?)?;
    let response = remote.oneshot(rpc).await?;
    assert!(
        response
            .headers()
            .get("cache-control")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|v| v.split(',').any(|part| part.trim() == "no-store"))
    );
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024).await?;
    let result: Value = serde_json::from_slice(&bytes)?;
    let tools = result[0]["result"]["tools"]
        .as_array()
        .ok_or("missing MCP tools")?;
    assert!(tools.iter().any(|t| t["name"] == "liftgate_host_metrics"));
    assert!(!tools.iter().any(|t| {
        t["name"]
            .as_str()
            .is_some_and(|n| n.starts_with("liftgate_terminal_"))
    }));
    assert_eq!(result[1]["result"]["isError"], false);
    assert!(result[2]["error"].is_object());
    let guide = &result[3]["result"]["structuredContent"];
    assert_eq!(guide["base_url"], "https://gateway.example");
    assert_eq!(guide["auth"]["required"], true);
    assert!(!result.to_string().contains(&token));
    Ok(())
}
