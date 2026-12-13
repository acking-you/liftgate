use super::*;

#[tokio::test]
async fn forking_an_instance_shares_its_sign_in_and_never_returns_the_key()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_types::provider::{
        ApiKeySource, ProviderDriverKind, ProviderId, ProviderProfileConfig,
    };
    let state = test_state(
        Arc::new(MockAcpBackend::new(Vec::new())),
        30,
        Some("test-key"),
    );
    let root = std::env::temp_dir().join(format!("lg-fork-route-{}", uuid::Uuid::new_v4()));
    let registry = Arc::new(
        liftgate_server::provider_runtime::ProviderRuntimeRegistry::load_from_dir(
            &root,
            &ModelId::fallback_primary(),
            None,
        )?,
    );
    let mut corp = ProviderProfileConfig::builtin(
        ProviderId::try_new("corp")?,
        ProviderDriverKind::AnthropicMessages,
    );
    corp.auth = ApiKeySource::Stored;
    registry.upsert_provider(corp, Some("sk-test-only".into()))?;
    state.telemetry.set_provider_registry(Arc::clone(&registry));
    let app = build_router(state);
    let origin = "http://127.0.0.1:8787";
    for (source, from, body, status) in [
        ("corp", "https://example.org", "{}", StatusCode::FORBIDDEN),
        ("missing", origin, "{}", StatusCode::NOT_FOUND),
        (
            "corp",
            origin,
            r#"{"new_id":"Not An Id"}"#,
            StatusCode::BAD_REQUEST,
        ),
        ("corp", origin, "{}", StatusCode::CREATED),
        (
            "corp",
            origin,
            r#"{"new_id":"corp-fork"}"#,
            StatusCode::CONFLICT,
        ),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/api/telemetry/providers/{source}/fork"))
            .header("host", "127.0.0.1:8787")
            .header("origin", from)
            .header("authorization", "Bearer test-key")
            .header("content-type", "application/json")
            .body(Body::from(body))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), status, "{source} {body}");
        let text = response.into_body().collect().await?.to_bytes();
        assert!(!String::from_utf8_lossy(&text).contains("sk-test-only"));
    }
    let fork = ProviderId::try_new("corp-fork")?;
    assert!(registry.has_stored_key(&fork));
    let shared = registry.snapshot().providers;
    assert!(
        shared
            .iter()
            .any(|p| p.id == "corp" && p.shares_sign_in_with == ["corp-fork"])
    );
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[tokio::test]
async fn assistant_requires_the_local_dashboard_origin_and_gateway_key()
-> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let root = std::env::temp_dir().join("liftgate-inspection-only");
    let app = liftgate_server::routes::with_assistant_launcher(
        test_app_with_key(Arc::new(MockAcpBackend::new(vec![])), 30, Some("demo-only")),
        root.join("unused-launcher"),
        root,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let local = format!("http://{address}");
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(liftgate_server::routes::serve_router(
        listener,
        app,
        async {
            let _ = shutdown.await;
        },
    ));
    let inspect = r#"{"action":"inspect"}"#;
    // Even an authenticated dashboard cannot inadvertently start a native
    // turn without the new explicit access field.
    let unconfirmed = r#"{"action":"run","input":{"topic":"54627657-c300-4069-9cac-59ed024b189b","harness":"codex","model":"demo","user":"hello","preferences":[],"memories":[],"evidence":[]}}"#;
    let sync = r#"{"action":"sync"}"#;
    let image = r#"{"action":"image","id":"54627657-c300-4069-9cac-59ed024b189b"}"#;
    for (from, client, key, body, status) in [
        (
            "https://example.org",
            "dashboard-assistant",
            "demo-only",
            inspect,
            403,
        ),
        (local.as_str(), "agent", "demo-only", inspect, 403),
        (local.as_str(), "agent", "demo-only", sync, 403),
        (local.as_str(), "dashboard-assistant", "other", image, 401),
        (
            "https://example.org",
            "dashboard-assistant",
            "demo-only",
            sync,
            403,
        ),
        (local.as_str(), "dashboard-assistant", "other", inspect, 401),
        (
            local.as_str(),
            "dashboard-assistant",
            "demo-only",
            unconfirmed,
            400,
        ),
        (
            local.as_str(),
            "dashboard-assistant",
            "demo-only",
            inspect,
            200,
        ),
    ] {
        let mut socket = tokio::net::TcpStream::connect(address).await?;
        let request = format!(
            "POST /api/assistant HTTP/1.1\r\nHost: {address}\r\nOrigin: {from}\r\nX-Liftgate-Client: {client}\r\nX-API-Key: {key}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(request.as_bytes()).await?;
        let mut reply = String::new();
        socket.take(32768).read_to_string(&mut reply).await?;
        assert!(
            reply.starts_with(&format!("HTTP/1.1 {status} ")),
            "expected {status}"
        );
        assert!(
            reply
                .to_ascii_lowercase()
                .contains("cache-control: no-store")
        );
        assert!(!reply.contains("demo-only"));
        if status == 200 {
            let (_, payload) = reply.split_once("\r\n\r\n").ok_or("missing body")?;
            let discovered = serde_json::from_str::<Value>(payload)?;
            let commands = discovered
                .get("harnesses")
                .and_then(Value::as_array)
                .ok_or("missing commands")?;
            for command in commands {
                let fields = command.as_object().ok_or("expected descriptor")?;
                assert!(
                    fields
                        .keys()
                        .all(|key| matches!(key.as_str(), "id" | "supported"))
                );
            }
        }
    }
    let _ = stop.send(());
    service.await??;
    Ok(())
}
