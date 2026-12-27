use super::*;

#[tokio::test(start_paused = true)]
async fn pre_body_auth_payload_caps_and_aggregate_memory_budgets_hold() {
    use std::convert::Infallible;
    use tokio_stream::wrappers::ReceiverStream;

    let max_body = 32 * 1024;
    let limits = GatewayLimits::try_new(64 * 1024, max_body, 64, 32, 32, 30).unwrap();
    let mut scripts = Vec::new();
    for _ in 0..14 {
        scripts.push(MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["ack".to_owned()],
        });
    }

    let backend = Arc::new(MockAcpBackend::new(scripts));
    let state = AppState {
        backend: Arc::clone(&backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&backend),
        )),
        pool: Arc::new(SessionPool::new(limits)),
        telemetry: Arc::new(TelemetryHub::new()),
        config: GatewayRuntimeConfig {
            resources: None,
            title_model_file: None,
            spill_dir: None,
            settings_path: None,
            default_model: ModelId::try_new("gemini-4-carbon-high").unwrap().into(),
            acp_mode: AcpModeId::try_new("auto").unwrap(),
            api_key: Some(Arc::from("secret-gate-key")),
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(true)),
            mcp_server: None,
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    };
    let registry = state.telemetry.provider_registry();
    let conversations = registry.responses();
    conversations.limit_bytes(state.pool.max_idle_retained_bytes());
    let app = build_router(state.clone());

    // The built-in Codex provider probes WebSocket on resume. Negotiate HTTP/SSE
    // only after authentication, without starting a turn or changing the launch route.
    for (token, expected) in [
        ("wrong", StatusCode::UNAUTHORIZED),
        ("secret-gate-key", StatusCode::UPGRADE_REQUIRED),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/l/codex/test/p/agy/v1/responses")
                    .header("upgrade", "websocket")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }

    // 1. Unauthenticated requests must be rejected BEFORE polling a single body frame.
    for uri in [
        "/p/agy/v1/translate",
        "/v1/responses",
        "/v1/chat/completions",
        "/v1/messages",
        "/v1/messages/count_tokens",
    ] {
        let polled = Arc::new(AtomicBool::new(false));
        let polled_flag = Arc::clone(&polled);
        let (tx, rx) = mpsc::channel::<Result<axum::body::Bytes, Infallible>>(2);
        let producer = tokio::spawn(async move {
            if tx
                .send(Ok(axum::body::Bytes::from(vec![b'x'; max_body + 4096])))
                .await
                .is_ok()
            {
                let _ = tx
                    .send(Ok(axum::body::Bytes::from_static(b"trailing")))
                    .await;
            }
        });
        let stream = tokio_stream::StreamExt::map(ReceiverStream::new(rx), move |item| {
            polled_flag.store(true, Ordering::SeqCst);
            item
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from_stream(stream))
                    .unwrap(),
            )
            .await
            .unwrap();
        producer.abort();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "uri={uri}");
        assert!(
            !polled.load(Ordering::SeqCst),
            "unauthenticated request on {uri} must not read body frames before check_auth"
        );
    }

    // 2. Authenticated oversized Content-Length rejects immediately with 413 without reading body,
    //    and chunked oversized bodies abort mid-stream with 413 (`request_too_large`).
    let polled_cl = Arc::new(AtomicBool::new(false));
    let polled_cl_flag = Arc::clone(&polled_cl);
    let (_cl_tx, cl_rx) = mpsc::channel::<Result<axum::body::Bytes, Infallible>>(1);
    let cl_stream = tokio_stream::StreamExt::map(ReceiverStream::new(cl_rx), move |item| {
        polled_cl_flag.store(true, Ordering::SeqCst);
        item
    });
    let cl_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("authorization", "Bearer secret-gate-key")
                .header("content-type", "application/json")
                .header("content-length", (max_body + 1).to_string())
                .body(Body::from_stream(cl_stream))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cl_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!polled_cl.load(Ordering::SeqCst));
    let cl_json: Value =
        serde_json::from_slice(&cl_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(cl_json["error"]["code"], "request_too_large");

    let chunked_oversized = json!({
        "model": "claude-opus-4-6",
        "max_tokens": 64,
        "messages": [{ "role": "user", "content": "a".repeat(max_body + 1024) }]
    })
    .to_string();
    let anth_413 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("x-api-key", "secret-gate-key")
                .header("content-type", "application/json")
                .body(Body::from_stream(tokio_stream::iter([
                    Ok::<_, Infallible>(axum::body::Bytes::from(chunked_oversized)),
                ])))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anth_413.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let anth_413_json: Value =
        serde_json::from_slice(&anth_413.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(anth_413_json["error"]["type"], "request_too_large");

    // 3. Stateless Anthropic & OpenAI(store:false) turns retain zero message history bytes
    //    while preserving exact telemetry `message_count` and warm prefix-hash continuation.
    let anth_payload = json!({
        "model": "claude-opus-4-6",
        "max_tokens": 128,
        "messages": [{ "role": "user", "content": "z".repeat(16 * 1024) }]
    });
    let anth_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("x-api-key", "secret-gate-key")
                .header("content-type", "application/json")
                .body(Body::from(anth_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anth_ok.status(), StatusCode::OK);
    let (idle_after_anth, stored_after_anth) = state.pool.retained_memory_bytes();
    assert_eq!(stored_after_anth, 0);
    assert!(
        idle_after_anth < 2048,
        "stateless Anthropic session should retain only compact metadata, got {idle_after_anth} bytes"
    );
    let snap = state.pool.snapshot();
    assert_eq!(snap.sessions.first().map(|s| s.message_count), Some(2));

    let oai_nostore = json!({
        "model": "gpt-5.4",
        "store": false,
        "input": [{ "role": "user", "content": "w".repeat(16 * 1024) }]
    });
    let oai_nostore_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("authorization", "Bearer secret-gate-key")
                .header("content-type", "application/json")
                .body(Body::from(oai_nostore.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oai_nostore_resp.status(), StatusCode::OK);
    let (_, stored_after_nostore) = state.pool.retained_memory_bytes();
    assert_eq!(stored_after_nostore, 0);
    assert_eq!(conversations.retained_bytes(), 0);

    // 4. Stateful OpenAI(store:true) turns enforce global stored conversation & response byte caps.
    let mut last_stateful_resp_id = String::new();
    for idx in 0..10 {
        let stateful_req = json!({
            "model": "gpt-5.4",
            "store": true,
            "instructions": format!("inst-{idx}-{}", "p".repeat(8 * 1024)),
            "input": [{ "role": "user", "content": format!("turn-{idx}-{}", "q".repeat(18 * 1024)) }]
        });
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/responses")
                    .header("authorization", "Bearer secret-gate-key")
                    .header("content-type", "application/json")
                    .body(Body::from(stateful_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        if idx == 9 {
            let body_json: Value =
                serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
            last_stateful_resp_id = body_json["id"].as_str().unwrap().to_owned();
        }
    }
    let (retained_idle, retained_resp) = state.pool.retained_memory_bytes();
    assert!(
        retained_idle <= state.pool.max_idle_retained_bytes(),
        "retained_idle={retained_idle} exceeded cap={}",
        state.pool.max_idle_retained_bytes()
    );
    assert!(
        retained_resp <= state.pool.max_stored_response_bytes(),
        "retained_resp={retained_resp} exceeded cap={}",
        state.pool.max_stored_response_bytes()
    );
    // Ten conversations of 26 KiB do not fit, and neither do ten answers.
    let kept = conversations.retained_bytes();
    let answer =
        |n| ResponseOutputItem::message(format!("msg_{n}"), None, "a".repeat(26 * 1024), vec![]);
    conversations.save_items(&(0..10).map(answer).collect::<Vec<_>>());
    for kept in [kept, conversations.retained_bytes()] {
        assert!(
            kept > 5 * 26 * 1024 && kept <= state.pool.max_idle_retained_bytes(),
            "{kept} bytes of conversations"
        );
    }

    // 5. Stored responses retain compact serialized `Bytes` (eliminating `Value` heap amplification),
    //    and `IdleCheckoutGuard` restores warm sessions if dropped before lease promotion.
    let scalar_tc_req = json!({
        "model": "gpt-5.4",
        "store": true,
        "tool_choice": vec![0_u8; 4000],
        "input": "scalar-tc-stored"
    });
    let scalar_tc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("authorization", "Bearer secret-gate-key")
                .header("content-type", "application/json")
                .body(Body::from(scalar_tc_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(scalar_tc_resp.status(), StatusCode::OK);
    let scalar_tc_json: Value = serde_json::from_slice(
        &scalar_tc_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let scalar_tc_id = scalar_tc_json["id"].as_str().unwrap();
    let fetched_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/responses/{scalar_tc_id}"))
                .header("authorization", "Bearer secret-gate-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fetched_resp.status(), StatusCode::OK);
    let fetched_json: Value =
        serde_json::from_slice(&fetched_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(fetched_json["tool_choice"].as_array().unwrap().len(), 4000);

    let aborted_before_checkout = backend.aborted_count.load(Ordering::SeqCst);
    {
        let guard = state
            .pool
            .checkout_by_response_id(
                liftgate_types::provider::ProviderId::AGY,
                &last_stateful_resp_id,
                Arc::clone(&backend),
            )
            .expect("warm stateful session must still be cached");
        drop(guard);
    }
    assert_eq!(
        backend.aborted_count.load(Ordering::SeqCst),
        aborted_before_checkout,
        "dropping IdleCheckoutGuard before RPC must restore warm session without aborting"
    );

    let reused_before = state.pool.snapshot().total_sessions_reused;
    let warm_cont_req = json!({
        "model": "gpt-5.4",
        "store": true,
        "previous_response_id": last_stateful_resp_id,
        "input": [{ "role": "user", "content": "follow up on restored session" }]
    });
    let warm_cont_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("authorization", "Bearer secret-gate-key")
                .header("content-type", "application/json")
                .body(Body::from(warm_cont_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(warm_cont_resp.status(), StatusCode::OK);
    assert_eq!(
        state.pool.snapshot().total_sessions_reused,
        reused_before + 1,
        "warm session restored by IdleCheckoutGuard must be reused cleanly"
    );
}
