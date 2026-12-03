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
    let r429 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/kiro/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "stream": true,
                        "input": "hi"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r429.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value =
        serde_json::from_slice(&to_bytes(r429.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "insufficient_quota");
}

#[tokio::test]
async fn anthropic_prompt_too_long_rolls_codex_into_auto_compaction() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let _ = read_raw_http_body(&mut sock).await;
                let resp = concat!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                    "{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",",
                    "\"message\":\"Prompt is too long: 1000001 tokens > 1000000 tokens for the model context window.\"}}"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let mut cfg = ProviderRegistryConfig::default();
    let kiro_id = ProviderId::try_new("kiro").unwrap();
    let mut kiro =
        ProviderProfileConfig::builtin(kiro_id.clone(), ProviderDriverKind::AnthropicMessages);
    kiro.endpoint = Some(format!("http://{addr}"));
    kiro.auth = ApiKeySource::None;
    kiro.force_direct_proxy = true;
    cfg.upsert(kiro);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    let (router, telemetry) = build_test_router(registry, None);
    let catalog = telemetry
        .provider_registry()
        .catalog_for(&kiro_id)
        .unwrap_or_default();
    let limits = liftgate_types::provider::ModelContextLimits::for_model(
        "claude-opus-5-5",
        ProviderDriverKind::AnthropicMessages,
        &catalog,
    );
    let window = limits.context_window.max(limits.harness_context_window);

    let post = |originator: Option<&'static str>| {
        let router = router.clone();
        async move {
            let mut req = Request::builder()
                .method("POST")
                .uri("/p/kiro/v1/responses")
                .header("content-type", "application/json");
            if let Some(originator) = originator {
                req = req.header("originator", originator);
            }
            router
                .oneshot(
                    req.body(Body::from(
                        json!({
                            "model": "claude-opus-5-5",
                            "stream": true,
                            "input": [{"role": "user", "content": "continue"}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
                )
                .await
                .unwrap()
        }
    };

    // The overflow arrives before SSE opens; Codex still gets a stream it can continue.
    let resp = post(Some("codex-tui")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let sse = String::from_utf8(
        to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let (_, completed) = sse
        .split_once("event: response.completed\ndata: ")
        .unwrap_or_else(|| panic!("no response.completed in {sse}"));
    let completed: Value =
        serde_json::from_str(completed.lines().next().unwrap_or_default()).unwrap();
    assert_eq!(completed["response"]["status"], "completed");
    assert_eq!(completed["response"]["end_turn"], false);
    assert_eq!(completed["response"]["model"], "claude-opus-5-5");
    assert!(
        completed["response"]["usage"]["input_tokens"]
            .as_u64()
            .unwrap_or_default()
            > window
    );

    // Other clients keep the standard error their own compaction recognizes.
    let resp = post(None).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "context_length_exceeded");
}

#[tokio::test]
async fn openai_stream_errors_keep_rate_limits_and_trigger_codex_context_rollover() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = tokio::spawn(async move {
        for event in [
            json!({"type":"error", "code":"rate_limit_exceeded", "message":"try again later"}),
            json!({"type":"response.failed", "response":{"error":{"code":"context_length_exceeded", "message":"input will not fit"}}}),
        ] {
            let (mut peer, _) = listener.accept().await.unwrap();
            let _ = read_raw_http_body(&mut peer).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n"
            );
            peer.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let mut cfg = ProviderRegistryConfig::default();
    let mut profile =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    profile.endpoint = Some(format!("http://{addr}/v1"));
    profile.auth = ApiKeySource::None;
    profile.force_direct_proxy = true;
    cfg.upsert(profile);
    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(cfg, None), None);

    let post = || {
        router.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai/v1/responses")
                .header("content-type", "application/json")
                .header("originator", "codex-tui")
                .body(Body::from(
                    json!({"model":"gpt-6.2-astra","input":"continue","stream":false}).to_string(),
                ))
                .unwrap(),
        )
    };
    let rejected = post().await.unwrap();
    assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value =
        serde_json::from_slice(&to_bytes(rejected.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "rate_limit_exceeded");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("try again later")
    );
    let rollover = post().await.unwrap();
    assert_eq!(rollover.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(rollover.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(body["status"], "completed");
    assert_eq!(body["end_turn"], false);
    assert!(body["usage"]["input_tokens"].as_u64().unwrap() > 0);
    provider.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_app_server_uses_hosted_web_and_forwards_images() {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!("lg-codex-img-fetch-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let script_path = tmp_dir.join("mock_codex_multimodal.py");
    let log_path = tmp_dir.join("events.log");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys
log_file = {log_lit}
it = iter(sys.stdin)
for raw in it:
    msg = json.loads(raw)
    method = msg.get("method", "")
    mid = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"userAgent":"mock"}}}}) + "\n")
        sys.stdout.flush()
    elif method == "thread/start":
        dyn_tools = [t["name"] for t in (msg["params"].get("dynamicTools") or [])]
        with open(log_file, "a") as f:
            f.write("DYN:" + ",".join(dyn_tools) + "\n")
            f.write(json.dumps(msg["params"].get("config")) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"thread":{{"id":"thr_img"}}}}}}) + "\n")
        sys.stdout.flush()
    elif method == "turn/start":
        inp = msg["params"]["input"]
        with open(log_file, "a") as f:
            f.write("INPUT:" + json.dumps(inp) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"turn":{{"id":"t_img"}}}}}}) + "\n")
        sys.stdout.flush()
        delta = {{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"Image inspected."}}}}
        done = {{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"status":"completed"}}}}}}
        sys.stdout.write(json.dumps(delta) + "\n" + json.dumps(done) + "\n")
        sys.stdout.flush()
        break
"#,
        log_lit = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap()
    );
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut cfg = ProviderRegistryConfig::default();
    let mut codex_prof = ProviderProfileConfig::builtin(
        ProviderId::try_new("codex-cli").unwrap(),
        ProviderDriverKind::CodexAppServer,
    );
    codex_prof.command = Some(script_path);
    codex_prof.command_args = Vec::new();
    cfg.upsert(codex_prof);

    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(cfg, None), None);
    let resp = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/codex-cli/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "max_tokens": 512,
                        "stream": false,
                        "messages": [{
                            "role": "user",
                            "content": [
                                {"type": "text", "text": "Inspect image and fetch URL"},
                                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}}
                            ]
                        }],
                        "tools": [
                            {"name": "read_file", "description": "Read", "input_schema": {"type": "object", "properties": {}}},
                            {"type": "web_fetch_20250910", "name": "web_fetch"}
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_json: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(body_json["stop_reason"], "end_turn");

    let logged = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(!logged.contains("gateway_web_fetch"));
    assert!(logged.contains("\"web_search\": \"live\""), "{logged}");
    assert!(
        logged.contains("data:image/png;base64,iVBORw0KGgo="),
        "expected base64 data URI image in turn/start input: {logged}"
    );
}

#[tokio::test]
async fn custom_responses_base_url_downgrades_freeform_tools_persists_continuations_and_rejects_unknown_previous_id()
 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_srv = Arc::clone(&seen_bodies);

    tokio::spawn(async move {
        for step in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let body = read_raw_http_body(&mut sock).await;
            seen_srv.lock().unwrap().push(body);
            let sse = if step == 0 {
                concat!(
                    "event: response.output_item.added\n",
                    "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_exec_1\",\"name\":\"exec\"}}\n\n",
                    "event: response.function_call_arguments.delta\n",
                    "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"code\\\":\\\"text(42)\\\"}\"}\n\n",
                    "event: response.output_item.done\n",
                    "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_exec_1\",\"name\":\"exec\",\"arguments\":\"{\\\"code\\\":\\\"text(42)\\\"}\"}}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":50,\"output_tokens\":10,\"total_tokens\":60}}}\n\n"
                )
            } else {
                concat!(
                    "event: response.output_text.delta\n",
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Custom gateway stateless answer: 42\"}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":80,\"output_tokens\":12,\"total_tokens\":92}}}\n\n"
                )
            };
            let http = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = sock.write_all(http.as_bytes()).await;
        }
    });

    let state_dir =
        std::env::temp_dir().join(format!("lg-custom-stateless-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&state_dir).unwrap();

    let mut custom_prof = ProviderProfileConfig::builtin(
        ProviderId::try_new("custom-gw").unwrap(),
        ProviderDriverKind::OpenAiResponses,
    );
    custom_prof.endpoint = Some(format!("http://{addr}/v1"));
    custom_prof.auth = ApiKeySource::Stored;

    let fallback_m = ModelId::try_new("gemini-4-carbon-high").unwrap();
    let reg1 = ProviderRuntimeRegistry::load_from_dir(&state_dir, &fallback_m, None)
        .expect("load provider registry");
    reg1.upsert_provider(custom_prof, Some("sk-custom-gw".to_owned()))
        .unwrap();
    let (router1, _) = build_test_router(reg1, None);

    let r1 = router1
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/custom-gw/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "prompt_cache_key": "sess_client_key",
                        "instructions": "Be concise.",
                        "input": "Compute 6 * 7",
                        "tools": [
                            {
                                "type": "custom",
                                "name": "exec",
                                "description": "Run Code Mode JS"
                            },
                            {
                                "type": "custom",
                                "name": "apply_patch",
                                "description": "Apply V4A patch"
                            },
                            {
                                "type": "web_search_preview"
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value =
        serde_json::from_slice(&to_bytes(r1.into_body(), 128 * 1024).await.unwrap()).unwrap();
    let r1_id = b1["id"].as_str().unwrap().to_owned();
    assert!(
        b1["output"].as_array().unwrap().iter().any(|item| {
            item["type"] == "custom_tool_call"
                && item["name"] == "exec"
                && item["input"] == "text(42)"
        }),
        "client must still receive custom_tool_call even when custom upstream uses function tools: {b1}"
    );
    assert!(
        state_dir.join("continuations.json").is_file(),
        "continuations.json must be persisted to state_dir"
    );

    // Simulate gateway daemon restart by reloading ProviderRuntimeRegistry from state_dir
    let reg2 = ProviderRuntimeRegistry::load_from_dir(&state_dir, &fallback_m, None)
        .expect("load provider registry");
    let (router2, _) = build_test_router(reg2, None);

    let r2 = router2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/custom-gw/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "previous_response_id": r1_id,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": "call_exec_1",
                            "output": "42"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: Value =
        serde_json::from_slice(&to_bytes(r2.into_body(), 128 * 1024).await.unwrap()).unwrap();
    assert!(
        b2.to_string()
            .contains("Custom gateway stateless answer: 42")
    );

    let recorded = seen_bodies.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    for (idx, req_body) in recorded.iter().enumerate() {
        assert_eq!(req_body["store"], false, "turn {idx} must set store=false");
        assert!(
            req_body.get("previous_response_id").is_none(),
            "turn {idx} must never forward previous_response_id upstream"
        );
        assert!(
            req_body.get("prompt_cache_key").is_none(),
            "turn {idx} must omit prompt_cache_key on custom Base URL"
        );
        let tools = req_body["tools"].as_array().cloned().unwrap_or_default();
        assert!(
            tools.iter().all(|t| t["type"] == "function"),
            "turn {idx} custom Base URL must downgrade all tools to function tools: {tools:?}"
        );
    }
    let turn2_input = recorded[1]["input"].as_array().unwrap();
    assert!(
        turn2_input.iter().any(|item| {
            item["type"] == "function_call"
                && item["name"] == "exec"
                && item["arguments"] == "{\"code\":\"text(42)\"}"
        }),
        "turn 2 must serialize historical custom tool call as JSON function_call: {turn2_input:?}"
    );
    assert!(
        turn2_input.iter().any(|item| {
            item["type"] == "function_call_output"
                && item["call_id"] == "call_exec_1"
                && item["output"] == "42"
        }),
        "turn 2 must serialize custom_tool_call_output as function_call_output: {turn2_input:?}"
    );

    // Unknown previous_response_id without full history must return 400 previous_response_not_found
    let r3 = router2
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/custom-gw/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "previous_response_id": "resp_missing_xyz",
                        "input": "Follow up without full history"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::BAD_REQUEST);
    let err_json: Value =
        serde_json::from_slice(&to_bytes(r3.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(err_json["error"]["type"], "invalid_request_error");
    assert_eq!(err_json["error"]["code"], "previous_response_not_found");
    assert_eq!(err_json["error"]["param"], "previous_response_id");
}

#[tokio::test]
async fn custom_responses_base_url_self_heals_when_endpoint_rejects_custom_tools_with_400() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = Arc::clone(&attempts);

    tokio::spawn(async move {
        for step in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let body = read_raw_http_body(&mut sock).await;
            attempts_srv.fetch_add(1, Ordering::SeqCst);
            if step == 0 {
                let has_custom = body["tools"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|t| t["type"] == "custom"));
                assert!(has_custom, "first attempt should try custom tool");
                let err_body = r#"{"error":{"message":"Invalid value: 'custom'. Supported values are: 'function'."}}"#;
                let http = format!(
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    err_body.len(),
                    err_body
                );
                let _ = sock.write_all(http.as_bytes()).await;
            } else {
                let all_fn = body["tools"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().all(|t| t["type"] == "function"));
                assert!(
                    all_fn,
                    "second self-healed attempt must downgrade to function tools"
                );
                let sse = concat!(
                    "event: response.output_text.delta\n",
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Self-healed OK\"}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":20,\"output_tokens\":5,\"total_tokens\":25}}}\n\n"
                );
                let http = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = sock.write_all(http.as_bytes()).await;
            }
        }
    });

    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut custom_prof = ProviderProfileConfig::builtin(
        ProviderId::try_new("custom-force").unwrap(),
        ProviderDriverKind::OpenAiResponses,
    );
    custom_prof.endpoint = Some(format!("http://{addr}/v1"));
    custom_prof.auth = ApiKeySource::None;
    custom_prof
        .extra
        .insert("supports_custom_freeform_tools".to_owned(), json!(true));
    reg_cfg.upsert(custom_prof);

    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(reg_cfg, None), None);
    let resp = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/custom-force/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "input": "Hello",
                        "tools": [{
                            "type": "custom",
                            "name": "exec",
                            "description": "Exec JS"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_json: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert!(body_json.to_string().contains("Self-healed OK"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}
