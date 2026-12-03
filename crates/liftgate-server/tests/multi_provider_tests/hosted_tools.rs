use super::*;

#[tokio::test]
async fn gemini_anthropic_ingress_preserves_thought_signature_across_toolu_id_rewrite() {
    let gem_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gem_addr = gem_listener.local_addr().unwrap();
    let seen_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_reqs);
    let step_idx = Arc::new(AtomicUsize::new(0));
    let step_clone = Arc::clone(&step_idx);

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = gem_listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen_clone);
            let n = step_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let req_json = read_raw_http_body(&mut sock).await;
                seen.lock().unwrap().push(req_json);
                let sse = if n == 0 {
                    concat!(
                        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
                        "{\"functionCall\":{\"id\":\"3650728205117214884\",\"name\":\"get_version\",\"args\":{}},\"thoughtSignature\":\"sig_gem3_numeric_id\"}",
                        "]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":20,\"candidatesTokenCount\":8,\"totalTokenCount\":28}}\n\n"
                    )
                } else {
                    concat!(
                        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
                        "{\"text\":\"Version verified!\"}",
                        "]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":40,\"candidatesTokenCount\":5,\"totalTokenCount\":45}}\n\n"
                    )
                };
                let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(sse.as_bytes()).await;
            });
        }
    });

    let mut cfg = ProviderRegistryConfig::default();
    let mut gem = ProviderProfileConfig::builtin(
        ProviderId::try_new("gemini").unwrap(),
        ProviderDriverKind::GoogleGemini,
    );
    gem.endpoint = Some(format!("http://{gem_addr}"));
    gem.auth = ApiKeySource::None;
    gem.force_direct_proxy = true;
    cfg.upsert(gem);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    let (router, _) = build_test_router(registry, None);

    let r1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/gemini/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-3-flash-preview",
                        "max_tokens": 1024,
                        "stream": false,
                        "messages": [{"role": "user", "content": "Check version"}],
                        "tools": [{
                            "name": "get_version",
                            "description": "Get version",
                            "input_schema": {"type": "object", "properties": {}}
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value =
        serde_json::from_slice(&to_bytes(r1.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let tool_id = b1["content"][0]["id"].as_str().expect("toolu id");
    assert_eq!(tool_id, "toolu_3650728205117214884");

    let r2 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/gemini/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-3-flash-preview",
                        "max_tokens": 1024,
                        "stream": false,
                        "messages": [
                            {"role": "user", "content": "Check version"},
                            {"role": "assistant", "content": [{
                                "type": "tool_use",
                                "id": tool_id,
                                "name": "get_version",
                                "input": {}
                            }]},
                            {"role": "user", "content": [{
                                "type": "tool_result",
                                "tool_use_id": tool_id,
                                "content": "0.2.24"
                            }]}
                        ],
                        "tools": [{
                            "name": "get_version",
                            "description": "Get version",
                            "input_schema": {"type": "object", "properties": {}}
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let reqs = seen_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let turn2_body = reqs[1]["contents"].to_string();
    assert!(
        turn2_body.contains("\"thoughtSignature\":\"sig_gem3_numeric_id\""),
        "Turn 2 Gemini request must restore thoughtSignature after toolu_ rewrite: {turn2_body}"
    );
}

#[tokio::test]
async fn anthropic_hosted_fetch_preserves_policy_and_provider_results() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = "https://example.invalid/manual";
    let policy = json!({
        "type":"web_fetch_20260318", "name":"web_fetch", "allowed_domains":["example.invalid"],
        "max_uses":1, "max_content_tokens":500, "citations":{"enabled":true}
    });
    let document = json!({"type":"web_fetch_result","url":url,"retrieved_at":"2026-01-01T00:00:00Z",
        "content":{"type":"document","source":{"type":"text","media_type":"text/plain","data":"Provider document"}}});
    let failure = json!({"type":"web_fetch_tool_result_error","error_code":"max_uses_exceeded"});
    let wire_policy = policy.clone();
    let results = [document.clone(), failure.clone()];
    let provider = tokio::spawn(async move {
        for result in results {
            let (mut peer, _) = listener.accept().await.unwrap();
            let req = read_raw_http_body(&mut peer).await;
            let mut tools = req["tools"].as_array().unwrap().clone();
            assert_eq!(tools.len(), 1);
            tools[0].as_object_mut().unwrap().remove("cache_control");
            assert_eq!(tools[0], wire_policy);
            assert_eq!(
                req["tool_choice"],
                json!({"type":"tool","name":"web_fetch"})
            );
            let events = [
                json!({"type":"message_start","message":{"usage":{"input_tokens":1}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"server_tool_use","id":"srvtoolu_test","name":"web_fetch","input":{}}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":json!({"url":url}).to_string()}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"content_block_start","index":1,"content_block":{"type":"web_fetch_tool_result","tool_use_id":"srvtoolu_test","content":result}}),
                json!({"type":"content_block_stop","index":1}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                json!({"type":"message_stop"}),
            ];
            peer.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
            for event in events {
                peer.write_all(format!("data: {event}\n\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    });
    let registry = ProviderRuntimeRegistry::in_memory(ProviderRegistryConfig::default(), None);
    let mut profile = ProviderProfileConfig::builtin(
        ProviderId::anthropic(),
        ProviderDriverKind::AnthropicMessages,
    );
    profile.endpoint = Some(format!("http://{addr}/v1"));
    registry
        .upsert_provider(profile, Some("test-key".to_owned()))
        .unwrap();
    let (router, _) = build_test_router(registry, None);
    for expected in [document, failure] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/p/anthropic/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "model":"claude-sonnet-4-6","max_tokens":256,"tools":[policy],
                            "tool_choice":{"type":"tool","name":"web_fetch"},
                            "messages":[{"role":"user","content":url}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
        let blocks = body["content"].as_array().unwrap();
        let call = blocks
            .iter()
            .find(|b| b["type"] == "server_tool_use")
            .unwrap();
        let result = blocks
            .iter()
            .find(|b| b["type"] == "web_fetch_tool_result")
            .unwrap();
        assert_eq!(call["input"]["url"], url);
        assert_eq!(result["tool_use_id"], call["id"]);
        assert_eq!(result["content"], expected);
        assert_eq!(body["usage"]["server_tool_use"]["web_fetch_requests"], 1);
    }
    provider.await.unwrap();
}

#[tokio::test]
async fn gemini_web_search_with_function_tools_defaults_to_native_google_search() {
    gemini_web_search_with_function_tools(false).await;
}

#[tokio::test]
async fn legacy_gateway_search_opt_in_does_not_replace_provider_search() {
    gemini_web_search_with_function_tools(true).await;
}

async fn gemini_web_search_with_function_tools(gateway_opt_in: bool) {
    let gem_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gem_addr = gem_listener.local_addr().unwrap();
    let seen_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_reqs);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = gem_listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen_clone);
            tokio::spawn(async move {
                let req_json = read_raw_http_body(&mut sock).await;
                let has_functions = req_json["tools"].as_array().is_some_and(|tools| {
                    tools
                        .iter()
                        .any(|tool| tool.get("functionDeclarations").is_some())
                });
                let summarize = req_json.to_string().contains("Summarize");
                seen.lock().unwrap().push(req_json);
                let mut parts = Vec::new();
                if has_functions {
                    parts.push(json!({"toolCall":{"toolType":"GOOGLE_SEARCH_WEB","args":{"queries":["latest release"]},"id":"s1"}}));
                }
                parts.push(json!({"text":"ok"}));
                let frame = json!({"candidates":[{"content":{"role":"model","parts":parts},
                    "groundingMetadata":{"webSearchQueries":["latest release"]},"finishReason":"STOP"}],
                    "usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":1,"totalTokenCount":11}});
                let mut sse = format!("data: {frame}\n\n");
                if summarize {
                    // Answer text first; grounding and URL Context metadata arrive afterwards
                    // in a final chunk without text.
                    let text = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"The page says [hello](https://example.com/)."}]}}]});
                    let meta = json!({"candidates":[{"content":{"role":"model","parts":[]},
                        "groundingMetadata":{"webSearchQueries":["example page"]},
                        "urlContextMetadata":{"urlMetadata":[{"retrievedUrl":"https://example.com/","urlRetrievalStatus":"URL_RETRIEVAL_STATUS_SUCCESS"}]},
                        "finishReason":"STOP"}],
                        "usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":5,"totalTokenCount":15}});
                    sse = format!("data: {text}\n\ndata: {meta}\n\n");
                }
                let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(sse.as_bytes()).await;
            });
        }
    });

    let mut cfg = ProviderRegistryConfig::default();
    let mut gem =
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini);
    gem.endpoint = Some(format!("http://{gem_addr}"));
    gem.auth = ApiKeySource::None;
    gem.force_direct_proxy = true;
    if gateway_opt_in {
        gem.extra
            .insert("gateway_web_search".to_owned(), Value::Bool(true));
    }
    cfg.upsert(gem);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    let (router, _) = build_test_router(registry, None);

    let send = |tools: Value| {
        let router = router.clone();
        async move {
            let resp = router
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/p/gemini/v1/responses")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "model": "gemini-3-flash-preview",
                                "stream": false,
                                "input": "Search the web for the latest release",
                                "tools": tools,
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };

    // Function tools + hosted web search.
    let first = send(json!([
        {"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}},
        {"type": "web_search"}
    ]))
    .await;
    // Hosted web search alone keeps Gemini's native `googleSearch`.
    let metadata_only = send(json!([{"type": "web_search"}])).await;
    for body in [&first, &metadata_only] {
        assert_eq!(
            body["output"]
                .as_array()
                .unwrap()
                .iter()
                .filter(
                    |i| i["type"] == "web_search_call" && i["action"]["query"] == "latest release"
                )
                .count(),
            1
        );
    }
    // Gemini's server-side `toolCall` (GOOGLE_SEARCH_WEB) surfaces as a hosted search item.
    let search = first["output"]
        .as_array()
        .and_then(|items| items.iter().find(|i| i["type"] == "web_search_call"))
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(search["action"]["query"], "latest release", "{first}");

    {
        let reqs = seen_reqs.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        let with_fns = reqs[0]["tools"].to_string();
        assert!(with_fns.contains("\"read_file\""), "{with_fns}");
        assert!(!with_fns.contains("\"gateway_web_search\""), "{with_fns}");
        assert_eq!(reqs[0]["tools"][0], json!({"googleSearch": {}}));
        assert_eq!(
            reqs[0]["toolConfig"],
            json!({"includeServerSideToolInvocations": true})
        );
        assert_eq!(
            reqs[1]["tools"],
            json!([{"googleSearch": {}}, {"urlContext":{}}])
        );
    }

    // Streaming: Gemini reports grounding search and URL Context reads as metadata after the
    // answer text (here in a final chunk without text). The answer must stay the turn's one
    // `final_answer` (#41), followed by the web items.
    let stream = |input: &'static str, originator: &'static str| {
        let router = router.clone();
        async move {
            let resp = router
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/p/gemini/v1/responses")
                        .header("content-type", "application/json")
                        .header("originator", originator)
                        .body(Body::from(
                            json!({
                                "model": "gemini-3-flash-preview",
                                "stream": true,
                                "input": input,
                                "tools": [{"type": "web_search"}],
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let raw = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let sse = String::from_utf8_lossy(&raw).into_owned();
            assert!(!sse.contains("\"phase\":\"commentary\""), "{sse}");
            assert_eq!(
                sse.contains("response.output_text.annotation.added"),
                input.starts_with("Summarize"),
                "{sse}"
            );
            sse.lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .filter_map(|data| serde_json::from_str::<Value>(data).ok())
                .find(|v| v["type"] == "response.completed")
                .map(|v| v["response"]["output"].clone())
                .unwrap_or(Value::Null)
        }
    };
    let searched = stream("Search the web for the latest release", "codex_exec").await;
    let summarized = stream("Summarize https://example.com/", "codex-tui").await;
    for (output, text, actions) in [
        (&searched, "ok", vec!["search"]),
        (
            &summarized,
            "The page says [hello](https://example.com/).",
            vec!["search", "open_page"],
        ),
    ] {
        let items = output.as_array().cloned().unwrap_or_default();
        assert_eq!(items.len(), 1 + actions.len(), "{output}");
        assert_eq!(items[0]["type"], "message", "{output}");
        assert_eq!(items[0]["phase"], "final_answer", "{output}");
        assert_eq!(items[0]["content"][0]["text"], text, "{output}");
        let kinds: Vec<&str> = items[1..]
            .iter()
            .filter(|i| i["type"] == "web_search_call")
            .filter_map(|i| i["action"]["type"].as_str())
            .collect();
        assert_eq!(kinds, actions, "{output}");
    }
    assert_eq!(summarized[2]["action"]["url"], "https://example.com/");
    let citation = &summarized[0]["content"][0]["annotations"][0];
    assert_eq!(citation["type"], "url_citation", "{summarized}");
    assert_eq!(citation["url"], "https://example.com/", "{summarized}");
}

#[tokio::test]
async fn anthropic_extended_thinking_preserves_signed_blocks_across_continuations() {
    let anth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let anth_addr = anth_listener.local_addr().unwrap();
    let seen_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_reqs);
    let call_num = Arc::new(AtomicUsize::new(0));
    let call_clone = Arc::clone(&call_num);

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = anth_listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen_clone);
            let n = call_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let req_json = read_raw_http_body(&mut sock).await;
                seen.lock().unwrap().push(req_json);
                let sse = match n {
                    0 => concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Need to search tools.\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"EqQB_sig_step0\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"EmwK_redacted_0\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_0rtt_1\",\"name\":\"search_client_tools\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\":\\\"ping\\\"}\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":20}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    ),
                    1 => concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":80,\"output_tokens\":1}}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Calling client tool.\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"EqQB_sig_step1\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_client_1\",\"name\":\"mcp_ext__ping_0\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":25}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    ),
                    _ => concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":110,\"output_tokens\":1}}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"All done!\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":10}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    ),
                };
                let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(sse.as_bytes()).await;
            });
        }
    });

    let mut cfg = ProviderRegistryConfig::default();
    let mut anth = ProviderProfileConfig::builtin(
        ProviderId::try_new("anthropic").unwrap(),
        ProviderDriverKind::AnthropicMessages,
    );
    anth.endpoint = Some(format!("http://{anth_addr}"));
    anth.auth = ApiKeySource::None;
    anth.force_direct_proxy = true;
    cfg.upsert(anth);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    let (router, _) = build_test_router(registry, None);

    let tools: Vec<Value> = (0..50)
        .map(|i| {
            json!({
                "name": format!("mcp_ext__ping_{i}"),
                "description": "Ping tool",
                "input_schema": {"type": "object", "properties": {}}
            })
        })
        .collect();

    let r1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/anthropic/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 32768,
                        "stream": false,
                        "thinking": {"type": "enabled", "budget_tokens": 16384},
                        "messages": [{"role": "user", "content": "Run ping_0"}],
                        "tools": tools,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value =
        serde_json::from_slice(&to_bytes(r1.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let content1 = b1["content"].as_array().expect("content blocks");
    assert_eq!(content1[0]["type"], "thinking");
    assert_eq!(content1[0]["signature"], "EqQB_sig_step0");
    assert_eq!(content1[1]["type"], "redacted_thinking");
    assert_eq!(content1[1]["data"], "EmwK_redacted_0");
    assert_eq!(content1[2]["type"], "thinking");
    assert_eq!(content1[2]["signature"], "EqQB_sig_step1");
    let tool_blk = content1
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("tool_use");
    let tool_id = tool_blk["id"].as_str().unwrap();
    assert_eq!(tool_id, "toolu_client_1");

    // Turn 2: replay exact content1 blocks back to /p/anthropic/v1/messages
    let r2 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/anthropic/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "max_tokens": 32768,
                        "stream": false,
                        "thinking": {"type": "enabled", "budget_tokens": 16384},
                        "messages": [
                            {"role": "user", "content": "Run ping_0"},
                            {"role": "assistant", "content": content1},
                            {"role": "user", "content": [{
                                "type": "tool_result",
                                "tool_use_id": tool_id,
                                "content": "pong"
                            }]}
                        ],
                        "tools": tools,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);

    let reqs = seen_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    // Step 1 (local 0-RTT continuation) must keep thinking enabled and replay signed + redacted blocks!
    assert_eq!(reqs[1]["thinking"]["type"], "enabled");
    let step1_asst = &reqs[1]["messages"][1]["content"];
    assert_eq!(step1_asst[0]["type"], "thinking");
    assert_eq!(step1_asst[0]["signature"], "EqQB_sig_step0");
    assert_eq!(step1_asst[1]["type"], "redacted_thinking");
    assert_eq!(step1_asst[1]["data"], "EmwK_redacted_0");
    assert_eq!(step1_asst[2]["type"], "tool_use");

    // Step 2 (client Turn 2 continuation) must also keep thinking enabled and replay signed + redacted blocks!
    assert_eq!(reqs[2]["thinking"]["type"], "enabled");
    let step2_asst = &reqs[2]["messages"][1]["content"];
    assert_eq!(step2_asst[0]["type"], "thinking");
    assert_eq!(step2_asst[0]["signature"], "EqQB_sig_step0");
    assert_eq!(step2_asst[1]["type"], "redacted_thinking");
    assert_eq!(step2_asst[2]["type"], "thinking");
    assert_eq!(step2_asst[2]["signature"], "EqQB_sig_step1");
    assert_eq!(step2_asst[3]["type"], "tool_use");
}

#[tokio::test]
async fn claude_required_search_on_gemini_withholds_unverified_answers_and_returns_metadata_sources()
 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let source = "https://example.org/release";
    let provider = tokio::spawn(async move {
        for grounded in [false, true] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let wire = read_raw_http_body(&mut socket).await;
            assert!(
                wire["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool.get("googleSearch").is_some())
            );
            let answer =
                json!({"candidates":[{"content":{"parts":[{"text":"Answer from provider."}]}}]});
            let mut finish = json!({"finishReason":"STOP"});
            if grounded {
                finish["groundingMetadata"] =
                    json!({"groundingChunks":[{"web":{"uri":source,"title":"Release notes"}}]});
            }
            let terminal = json!({"candidates":[finish]});
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {answer}\n\ndata: {terminal}\n\n").as_bytes()).await.unwrap();
        }
    });
    let mut cfg = ProviderRegistryConfig::default();
    let mut gem =
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini);
    gem.endpoint = Some(format!("http://{addr}"));
    gem.auth = ApiKeySource::None;
    cfg.upsert(gem);
    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(cfg, None), None);
    for grounded in [false, true] {
        let body = json!({"model":"gemini-4-carbon","max_tokens":256,"stream":true,
            "tools":[{"type":"web_search_20250305","name":"web_search","max_uses":8}],
            "tool_choice":{"type":"tool","name":"web_search"},
            "messages":[{"role":"user","content":"Perform a web search for the query: current release"}]});
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/p/gemini/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let stream = String::from_utf8(
            to_bytes(response.into_body(), 128 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        if grounded {
            let result = stream
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .filter_map(|frame| serde_json::from_str::<Value>(frame).ok())
                .find(|frame| {
                    frame.pointer("/content_block/type") == Some(&json!("web_search_tool_result"))
                })
                .expect("expected Claude search result block");
            assert_eq!(
                result.pointer("/content_block/content/0/url"),
                Some(&json!(source))
            );
            assert!(stream.contains("Answer from provider."));
            assert!(!stream.contains("event: error"));
        } else {
            assert!(stream.contains("event: error") && !stream.contains("Answer from provider."));
        }
    }
    provider.await.unwrap();
}
