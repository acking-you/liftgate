use super::*;

#[tokio::test]
async fn streaming_http_provider_propagates_pre_sse_401_402_and_429_status_codes() {
    let err_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err_addr = err_listener.local_addr().unwrap();
    let seq = Arc::new(AtomicUsize::new(0));
    let seq_clone = Arc::clone(&seq);

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = err_listener.accept().await else {
                break;
            };
            let idx = seq_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let _ = read_raw_http_body(&mut sock).await;
                let resp = match idx {
                    0 => concat!(
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                        "{\"error\":{\"message\":\"Invalid API key\",\"type\":\"authentication_error\"}}"
                    ),
                    1 => concat!(
                        "HTTP/1.1 402 Payment Required\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                        "{\"error\":{\"message\":\"Quota exceeded for account\",\"type\":\"rate_limit_error\"}}"
                    ),
                    _ => concat!(
                        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                        "{\"error\":{\"code\":\"insufficient_quota\",\"message\":\"out of credits\"}}"
                    ),
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let mut cfg = ProviderRegistryConfig::default();
    let mut kiro = ProviderProfileConfig::builtin(
        ProviderId::try_new("kiro").unwrap(),
        ProviderDriverKind::AnthropicMessages,
    );
    kiro.endpoint = Some(format!("http://{err_addr}"));
    kiro.auth = ApiKeySource::None;
    kiro.force_direct_proxy = true;
    cfg.upsert(kiro);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    let (router, _) = build_test_router(registry, None);

    // 1. 401 with stream: true -> HTTP 401 (NOT 200 OK SSE!)
    let r401 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/kiro/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 256,
                        "stream": true,
                        "messages": [{"role": "user", "content": "hi"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r401.status(), StatusCode::UNAUTHORIZED);

    // 2. 402 Quota exceeded with stream: true on Anthropic ingress -> HTTP 400 invalid_request_error (halt retries)
    let r402 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/kiro/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 256,
                        "stream": true,
                        "messages": [{"role": "user", "content": "hi"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r402.status(), StatusCode::BAD_REQUEST);
    let b402: Value =
        serde_json::from_slice(&to_bytes(r402.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert!(
        b402["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("Quota exceeded"),
        "unexpected 402 body: {b402}"
    );

    // OpenAI callers can distinguish permanent quota exhaustion from a temporary 429.
    for (uri, mut payload) in [
        ("/p/kiro/v1/responses", json!({"input":"hi"})),
        (
            "/p/kiro/chat/completions",
            json!({"messages":[{"role":"user", "content":"hi"}]}),
        ),
    ] {
        payload["model"] = json!("claude-sonnet-4-6");
        payload["stream"] = json!(true);
        let r429 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r429.status(), StatusCode::TOO_MANY_REQUESTS);
        let body: Value =
            serde_json::from_slice(&to_bytes(r429.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], "insufficient_quota");
    }
}
