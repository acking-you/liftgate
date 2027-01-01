use super::*;

#[tokio::test]
async fn translations_on_compatible_responses_send_one_document_without_history_or_tools() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        for (source, other) in [("sample one", "sample two"), ("sample two", "sample one")] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let body = read_raw_http_body(&mut stream).await;
            assert_eq!(body["store"], false);
            assert!(body.get("prompt_cache_key").is_none());
            assert!(body.get("previous_response_id").is_none());
            assert!(body["tools"].as_array().is_none_or(Vec::is_empty));
            assert!(body.to_string().contains(source));
            assert!(!body.to_string().contains(other));
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\ndata: [DONE]\n\n").await.unwrap();
        }
    });
    let mut config = ProviderRegistryConfig::default();
    let mut profile =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    profile.endpoint = Some(format!("http://{addr}/v1"));
    profile.auth = ApiKeySource::None;
    config.upsert(profile);
    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(config, None), None);
    let menu = router
        .clone()
        .oneshot(
            Request::get("/api/translation")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let catalog: Value =
        serde_json::from_slice(&to_bytes(menu.into_body(), 1 << 20).await.unwrap()).unwrap();
    let choice = catalog["translation_v1"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["provider"] == "openai")
        .unwrap();
    let session = uuid::Uuid::new_v4().to_string();
    for text in ["sample one", "sample two"] {
        let turn = json!({"model":choice["preferred"],"revision":choice["revision"],"session":session,"action":uuid::Uuid::new_v4().to_string(),"target":"english","text":text});
        let reply = router
            .clone()
            .oneshot(
                Request::post("/p/openai/v1/translate")
                    .body(Body::from(turn.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let output =
            String::from_utf8(to_bytes(reply.into_body(), 1 << 20).await.unwrap().to_vec())
                .unwrap();
        assert!(
            output.contains(r#""text":"ok""#) && output.contains(r#""mode":"stateless""#),
            "{output}"
        );
    }
    peer.await.unwrap();
}

#[tokio::test]
async fn native_openai_provider_runs_0rtt_search_continuation_and_unwraps_namespace_hub() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let call_num = Arc::new(AtomicUsize::new(0));
    let call_num_srv = Arc::clone(&call_num);

    let items = [
        "Script completed\nWall time 0.1 seconds\nOutput:\n".to_owned(),
        format!(
            "{}buried detail\n{}",
            "a\n".repeat(3000),
            "b\n".repeat(3000)
        ),
        "middle check complete".to_owned(),
        format!("check {}\nlast check", "z".repeat(12000)),
    ];
    let path = liftgate_types::session_key::format_content_addressed_spill_filename(
        "tool output",
        &items.join("\n"),
    );
    // A text(await Promise.all(...)) between a label and a summary still
    // puts all command results on one line of the original spill.
    let array = json!([
        {"chunk_id":"0123ab","wall_time_seconds":0.1,"exit_code":1,
         "output":format!("{}src/时轴.rs:42: error[E0312]: lost anchor\n{}", "行\n".repeat(1750), "行\n".repeat(1750))},
        {"chunk_id":"0123cd","wall_time_seconds":0.2,"exit_code":19,"output":"missing subtitle"},
        {"chunk_id":"0123ef","wall_time_seconds":0.3,"session_id":7,"output":"z".repeat(12000)}
    ])
    .to_string();
    let last = array.rfind("{\"chunk_id\"").unwrap();
    let peer = tokio::spawn(async move {
        // Round 1: Model sees virtualized tools (no `mcp_lg_` prefix!) and calls `search_client_tools`.
        let (mut s1, _) = listener.accept().await.unwrap();
        let req1 = read_raw_http_body(&mut s1).await;
        call_num_srv.fetch_add(1, Ordering::SeqCst);
        // The caller's output cap covers the whole turn: the first call gets all of it.
        assert_eq!(req1["max_output_tokens"], 45);
        assert_eq!(req1["model"], "gpt-6.2-astra");
        assert_eq!(req1["reasoning"]["effort"], "max");
        let tool_names: Vec<String> = req1["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        assert!(tool_names.iter().any(|n| n == "search_client_tools"));
        assert!(tool_names.iter().any(|n| n == "ns__slack"));
        assert!(tool_names.iter().any(|n| n == "clock__sleep"));
        assert!(
            tool_names
                .iter()
                .any(|n| n == "mcp__codex_app__update_up_next")
        );
        assert!(!tool_names.iter().any(|n| n.starts_with("mcp_lg_")));
        assert!(tool_names.iter().any(|n| n == "read_context_spill"));
        let commands = req1["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["call_id"] == "call_cell" && item["output"].is_string())
            .unwrap()["output"]
            .as_str()
            .unwrap();
        assert!(commands.len() <= liftgate_types::provider::NATIVE_API_TOOL_RESULT_SPILL_BYTES);
        assert!(commands.contains("missing subtitle") && commands.contains("\"exit_code\":19"));
        assert!(commands.contains("Build\nchecks\n[") && commands.contains("]\nDone"));
        assert!(commands.contains("start_line 7 byte_offset 1 "));
        assert!(commands.contains(&format!("start_line 7 byte_offset {last} ")));
        // Escaped newlines still belong to line 7 of the original cell.
        assert!(
            commands.contains("L7: ")
                && commands.contains("src/时轴.rs:42: error[E0312]: lost anchor")
        );
        let excerpt = req1["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output" && item["call_id"] == "call_wait")
            .unwrap()["output"]
            .as_str()
            .unwrap();
        assert!(excerpt.len() <= liftgate_types::provider::NATIVE_API_TOOL_RESULT_SPILL_BYTES);
        assert!(excerpt.contains("middle check complete") && excerpt.contains(&path));
        assert!(!excerpt.contains("buried detail"));

        let sse1 = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Searching Slack tools. \"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"c_search\",\"name\":\"search_client_tools\",\"arguments\":\"{\\\"namespace\\\":\\\"slack\\\",\\\"query\\\":\\\"action_7\\\"}\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":500,\"output_tokens\":20,\"input_tokens_details\":{\"cached_tokens\":400}}}}\n\n",
            "data: [DONE]\n\n"
        );
        let read = json!({"type":"response.output_item.done","item":{
            "type":"function_call", "call_id":"c_read", "name":"read_context_spill",
            "arguments":json!({"path":path,"start_line":3005,"max_lines":1}).to_string()
        }});
        let query = json!({"type":"response.output_item.done","item":{
            "type":"function_call", "call_id":"c_query", "name":"read_context_spill",
            "arguments":json!({"path":path,"query":"check"}).to_string()
        }});
        s1.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {read}\n\ndata: {query}\n\n{sse1}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1);

        // Round 2 (automatic 0-RTT continuation on the same downstream HTTP request!):
        // Model inspects search result and invokes `ns__slack` -> gateway unwraps to `mcp__slack__action_7`!
        let (mut s2, _) = listener.accept().await.unwrap();
        let req2 = read_raw_http_body(&mut s2).await;
        call_num_srv.fetch_add(1, Ordering::SeqCst);
        // ...and the call after the local search only what the first one left (45 - 20).
        assert_eq!(req2["max_output_tokens"], 25);
        assert_eq!(req2["reasoning"]["effort"], "max");
        let serialized_in = req2["input"].to_string();
        assert!(serialized_in.contains("buried detail"));
        // Resume at the long middle match even though the last one would fit.
        assert!(serialized_in.contains("showing 1 of 3 matches for `check`"));
        assert!(serialized_in.contains("start_line=6008, byte_offset=0"));
        assert!(serialized_in.contains("mcp__slack__action_7"));
        assert!(!serialized_in.contains("mcp_lg_"));

        let sse2 = concat!(
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"c_hub\",\"name\":\"ns__slack\",\"arguments\":\"{\\\"action\\\":\\\"action_7\\\",\\\"args\\\":{\\\"channel\\\":\\\"#eng\\\"}}\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":600,\"output_tokens\":25,\"input_tokens_details\":{\"cached_tokens\":500}}}}\n\n",
            "data: [DONE]\n\n"
        );
        s2.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse2}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s2);

        // A second turn whose first call spends its whole cap on a local search: the turn ends
        // at the cap, with no further call.
        let (mut s3, _) = listener.accept().await.unwrap();
        let req3 = read_raw_http_body(&mut s3).await;
        call_num_srv.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req3["max_output_tokens"], 20);
        assert_eq!(req3["reasoning"], json!({"effort": "none"}));
        s3.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse1}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s3);

        // A capped turn the upstream ends early for its own reason keeps that reason, even
        // after a local search call, which is not run or continued.
        let (mut s4, _) = listener.accept().await.unwrap();
        let req4 = read_raw_http_body(&mut s4).await;
        call_num_srv.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req4["max_output_tokens"], 20);
        assert_eq!(req4["model"], "lab-high");
        assert_eq!(req4["reasoning"]["effort"], "low");
        let filtered = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Sorry\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"c_search\",\"name\":\"search_client_tools\",\"arguments\":\"{\\\"namespace\\\":\\\"slack\\\",\\\"query\\\":\\\"action_7\\\"}\"}}\n\n",
            "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"},\"usage\":{\"input_tokens\":50,\"output_tokens\":2}}}\n\n",
            "data: [DONE]\n\n"
        );
        s4.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{filtered}")
                .as_bytes(),
        )
        .await
        .unwrap();
        drop(s4);

        // A resumed thread can retain an effort from a different backend.
        // The chosen fallback model here accepts only Low and Medium.
        for (model, effort) in [("lab-high", "medium"), ("gpt-6.2-astra", "max")] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let fallback = read_raw_http_body(&mut stream).await;
            call_num_srv.fetch_add(1, Ordering::SeqCst);
            assert_eq!(fallback["model"], model);
            assert_eq!(fallback["reasoning"]["effort"], effort);
            let done = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"OK\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\ndata: [DONE]\n\n";
            stream
                .write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{done}")
                        .as_bytes(),
                )
                .await
                .unwrap();
        }
    });

    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut oai =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    oai.endpoint = Some(format!("http://{addr}/v1"));
    oai.auth = ApiKeySource::None;
    oai.optimization = Some(liftgate_types::provider::OptimizationPolicy {
        spill_truncation: Some(true),
        ..liftgate_types::provider::OptimizationPolicy::optimized()
    });
    // This compatible endpoint offers only two levels for a model whose
    // literal id ends in "-high". Selecting Low must not rename the model.
    let mut custom = oai.effective_models().remove(0);
    custom.id = "lab-high".to_owned();
    oai.default_model = ModelId::try_new(&custom.id).unwrap();
    oai.custom_models.push(custom);
    oai.codex_efforts.insert(
        "lab-high".into(),
        vec![
            liftgate_types::canonical::ReasoningEffort::Medium,
            liftgate_types::canonical::ReasoningEffort::Low,
        ],
    );
    reg_cfg.upsert(oai);

    let (router, telemetry) =
        build_test_router(ProviderRuntimeRegistry::in_memory(reg_cfg, None), None);

    let menu = router
        .clone()
        .oneshot(
            Request::get("/l/codex/demo/p/openai/v1/models?client_version=0.179.0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(menu.status(), StatusCode::OK);
    let menu: Value =
        serde_json::from_slice(&to_bytes(menu.into_body(), 1 << 20).await.unwrap()).unwrap();
    let models = menu["models"].as_array().unwrap();
    let presets = |id: &str| {
        let m = models.iter().find(|m| m["slug"] == id).unwrap();
        (
            m["default_reasoning_level"].as_str().unwrap(),
            m["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["effort"].as_str().unwrap())
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(presets("lab-high"), ("medium", vec!["low", "medium"]));
    assert_eq!(
        presets("gpt-6.2-astra"),
        ("medium", vec!["low", "medium", "high", "xhigh", "max"])
    );
    // Attach 80 tools so native 3-tier virtualization activates automatically!
    let mut tools = vec![json!({
        "type": "function",
        "name": "exec_command",
        "description": "Run shell",
        "parameters": {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}
    })];
    // Native wait controls must stay callable without a tool discovery round trip.
    for (namespace, action, key) in [
        ("clock", "sleep", "duration_ms"),
        ("mcp__codex_app", "update_up_next", "status"),
    ] {
        tools.push(json!({"type":"namespace","name":namespace,"tools":[{
            "type":"function","name":action,
            "parameters":{"type":"object","properties":{(key):{}},"required":[key]}
        }]}));
    }
    for i in 0..80 {
        tools.push(json!({
            "type": "function",
            "name": format!("mcp__slack__action_{i}"),
            "description": "Post message to Slack channel",
            "parameters": {"type": "object", "properties": {"channel": {"type": "string"}}, "required": ["channel"]}
        }));
    }

    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/l/codex/demo/p/openai/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-6.2-astra",
                        "reasoning": {"effort": "max"},
                        "stream": false,
                        "input": [
                            {"role":"user","content":"Check the logs, then notify #eng on Slack"},
                            {"type":"custom_tool_call","call_id":"call_cell","name":"exec","input":"await yield_control()"},
                            {"type":"custom_tool_call_output","call_id":"call_cell","output":[
                                {"type":"input_text","text":"Script running with cell ID 1\nWall time 0.1 seconds\nOutput:\n"},
                                {"type":"input_text","text":"Build\nchecks"},
                                {"type":"input_text","text":array},
                                {"type":"input_text","text":"Done"}
                            ]},
                            {"type":"function_call","call_id":"call_wait","name":"wait","arguments":"{\"cell_id\":\"1\"}"},
                            {"type":"function_call_output","call_id":"call_wait","output":items.map(|text| json!({"type":"input_text","text":text}))}
                        ],
                        "tools": tools.iter().cloned().chain([
                            json!({"type":"custom","name":"exec","format":{"type":"text"}}),
                            json!({"type":"function","name":"wait","parameters":{"type":"object","properties":{"cell_id":{"type":"string"}}}})
                        ]).collect::<Vec<_>>(),
                        "max_output_tokens": 45,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(
        call_num.load(Ordering::SeqCst),
        2,
        "must execute 2 upstream rounds inside 1 client HTTP request"
    );
    let outputs = body["output"].as_array().expect("output array");
    let fn_call = outputs
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("unwrapped client function_call");
    assert_eq!(fn_call["name"], "mcp__slack__action_7");
    assert_eq!(fn_call["arguments"], "{\"channel\":\"#eng\"}");

    assert_eq!(
        telemetry.snapshot_tasks().3[0].tool_transport,
        liftgate_types::telemetry::ClientToolTransport::Native
    );

    // Verify per-provider usage attribution!
    let usage_rep = telemetry.usage_report(None);
    let oai_usage = usage_rep
        .providers
        .iter()
        .find(|p| p.provider_id == "openai")
        .expect("openai usage recorded");
    assert_eq!(oai_usage.calls, 1);
    assert_eq!(oai_usage.tokens.input, 200);
    assert_eq!(oai_usage.tokens.cached_input, 900);
    assert_eq!(body["status"], "completed");

    let capped = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/l/codex/demo/p/openai/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "reasoning": {"effort": "none"},
                        "stream": false,
                        "input": "Notify #eng on Slack",
                        "tools": tools,
                        "max_output_tokens": 20,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(capped.status(), StatusCode::OK);
    let bytes = to_bytes(capped.into_body(), 1024 * 1024).await.unwrap();
    let capped: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(capped["status"], "incomplete", "{capped}");
    assert_eq!(capped["incomplete_details"]["reason"], "max_output_tokens");
    assert_eq!(call_num.load(Ordering::SeqCst), 3, "no call past the cap");

    let filtered = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai/v1/responses")
                .header("originator", "codex_desktop")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "lab-high",
                        "reasoning": {"effort": "low"},
                        "stream": false,
                        "input": "Notify #eng on Slack",
                        "tools": tools,
                        "max_output_tokens": 20,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = to_bytes(filtered.into_body(), 1024 * 1024).await.unwrap();
    let filtered: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(filtered["status"], "incomplete", "{filtered}");
    assert_eq!(filtered["incomplete_details"]["reason"], "content_filter");
    assert_eq!(
        call_num.load(Ordering::SeqCst),
        4,
        "no call after a filtered response"
    );

    for model in ["claude-legacy", "gpt-6.2-astra-high"] {
        let fallback = router
            .clone()
            .oneshot(
                Request::post("/l/codex/demo/p/openai/v1/responses")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "model": model,
                            "reasoning": {"effort": "ultra"},
                            "input": "Continue the conversation"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fallback.status(), StatusCode::OK);
    }
    peer.await.unwrap();
    assert_eq!(call_num.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn cross_protocol_codex_to_anthropic_aligns_cache_breakpoints_and_never_retries_429() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&upstream_hits);

    tokio::spawn(async move {
        // 1st request: Codex `/v1/responses` -> translated to Anthropic `/v1/messages` with `cache_control`!
        let (mut s1, _) = listener.accept().await.unwrap();
        let req1 = read_raw_http_body(&mut s1).await;
        hits_srv.fetch_add(1, Ordering::SeqCst);
        let sys_arr = req1["system"].as_array().expect("anthropic system array");
        assert!(
            sys_arr.iter().any(|b| b.get("cache_control").is_some()),
            "Anthropic system block must carry ephemeral cache_control breakpoint"
        );
        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":300,\"cache_creation_input_tokens\":50}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"([{thought continues silently}])\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        s1.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s1);

        // 2nd request: upstream returns 429 -> gateway must abort immediately with 429 (single upstream hit, zero failover)!
        let (mut s2, _) = listener.accept().await.unwrap();
        let _ = read_raw_http_body(&mut s2).await;
        hits_srv.fetch_add(1, Ordering::SeqCst);
        let err_json =
            "{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"quota exhausted\"}}";
        s2.write_all(
            format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{err_json}",
                err_json.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s2);

        // 3rd: a capped turn on a model that thinks with a budget, whose history holds an
        // assistant tool turn without thinking: the request leaves `thinking` out, so the call
        // after a local search gets what is left (4096 - 1500), with no thinking floor.
        let (mut s3, _) = listener.accept().await.unwrap();
        let req3 = read_raw_http_body(&mut s3).await;
        hits_srv.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req3["max_tokens"], 4096);
        assert!(req3.get("thinking").is_none(), "{req3}");
        let search = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_s\",\"name\":\"search_client_tools\",\"input\":{}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"namespace\\\":\\\"slack\\\",\\\"query\\\":\\\"action_7\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":1500}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        s3.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{search}")
                .as_bytes(),
        )
        .await
        .unwrap();
        drop(s3);
        let (mut s4, _) = listener.accept().await.unwrap();
        let req4 = read_raw_http_body(&mut s4).await;
        hits_srv.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req4["max_tokens"], 2596);
        assert!(req4.get("thinking").is_none(), "{req4}");
        s4.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse}").as_bytes(),
        )
        .await
        .unwrap();
    });

    let reg_cfg = ProviderRegistryConfig::default();
    let mut anth = ProviderProfileConfig::builtin(
        ProviderId::anthropic(),
        ProviderDriverKind::AnthropicMessages,
    );
    anth.endpoint = Some(format!("http://{addr}/v1"));
    anth.auth = ApiKeySource::Stored;
    let registry = ProviderRuntimeRegistry::in_memory(reg_cfg, None);
    registry
        .upsert_provider(anth, Some("sk-ant-test".to_owned()))
        .expect("upsert stored anthropic profile");

    let (router, _) = build_test_router(registry, None);

    let ok_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/anthropic/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "stream": false,
                        "instructions": "Follow repository guidelines.",
                        "input": "Hi Claude from Codex!",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_bytes = to_bytes(ok_resp.into_body(), 64 * 1024).await.unwrap();
    let ok_json: Value = serde_json::from_slice(&ok_bytes).unwrap();
    // Only the agy ACP driver treats this literal as a placeholder.
    assert_eq!(
        ok_json["output"][0]["content"][0]["text"],
        "([{thought continues silently}])"
    );

    let rl_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/anthropic/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-6",
                        "stream": false,
                        "input": "Trigger 429",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rl_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        upstream_hits.load(Ordering::SeqCst),
        2,
        "429 must never retry or fail over"
    );

    let mut tools = Vec::new();
    for i in 0..80 {
        tools.push(json!({
            "type": "function",
            "name": format!("mcp__slack__action_{i}"),
            "description": "Post message to Slack channel",
            "parameters": {"type": "object", "properties": {"channel": {"type": "string"}}}
        }));
    }
    let capped = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/anthropic/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-sonnet-4-5",
                        "stream": false,
                        "max_output_tokens": 4096,
                        "reasoning": {"effort": "low"},
                        "tools": tools,
                        "input": [
                            {"type": "message", "role": "user", "content": "Post to Slack"},
                            {"type": "function_call", "call_id": "c1", "name": "mcp__slack__action_1",
                             "arguments": "{\"channel\":\"#a\"}"},
                            {"type": "function_call_output", "call_id": "c1", "output": "posted"},
                            {"type": "message", "role": "user", "content": "Now action 7"}
                        ],
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(capped.status(), StatusCode::OK);
    let capped: Value =
        serde_json::from_slice(&to_bytes(capped.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(capped["status"], "completed", "{capped}");
    assert_eq!(upstream_hits.load(Ordering::SeqCst), 4);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_app_server_provider_executes_client_tools_and_restores_continuation() {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!("lg-codex-app-srv-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let script_path = tmp_dir.join("mock_codex_app_server.py");
    let log_path = tmp_dir.join("prompts.log");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys
log_file = {log_lit}
if sys.argv[1:] == ["login", "status"]:
    with open(log_file + ".checks", "a") as checks: checks.write("status\n")
    sys.exit(0)
for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method", "")
    mid = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"userAgent":"mock"}}}}) + "\n")
        sys.stdout.flush()
    elif method == "model/list":
        assert msg["params"]["modelProvider"] == "openai"
        first = not msg["params"].get("cursor")
        if first:
            with open(log_file + ".catalog", "a") as starts: starts.write("start\n")
        row = dict(id="gpt-6.2-astra" if first else "lab-next", defaultReasoningEffort="ultra",
                   supportedReasoningEfforts=[dict(reasoningEffort=k) for k in ["low","ultra","persistent"]])
        page = dict(data=[row,dict(id="private",hidden=True)],nextCursor="second" if first else None)
        print(json.dumps(dict(jsonrpc="2.0",id=mid,result=page)),flush=True)
    elif method == "config/read":
        print(json.dumps(dict(jsonrpc="2.0",id=mid,result=dict(config={{}},origins={{}}))),flush=True)
    elif method == "thread/start":
        dyn_tools = [t["name"] for t in (msg["params"].get("dynamicTools") or [])]
        with open(log_file, "a") as f:
            f.write("TOOLS:" + ",".join(dyn_tools) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"thread":{{"id":"thr_mock"}}}}}}) + "\n")
        sys.stdout.flush()
    elif method == "turn/start":
        prompt_txt = msg["params"]["input"][0]["text"]
        with open(log_file, "a") as f:
            f.write("EFFORT:" + str(msg["params"].get("effort")) + "\n")
            f.write("PROMPT:" + json.dumps(prompt_txt) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"turn":{{"id":"t_mock"}}}}}}) + "\n")
        sys.stdout.flush()
        # Several internal samples, a coalesced update, then a rate-limit refresh.
        def report(total, last=None):
            usage = dict(total=total, last=last)
            print(json.dumps(dict(jsonrpc="2.0",method="thread/tokenUsage/updated",
                params=dict(threadId="thr_mock",turnId="t_mock",tokenUsage=usage))), flush=True)
        report(dict(inputTokens=70000,cachedInputTokens=60000,outputTokens=500))
        total = dict(inputTokens=1188763,cachedInputTokens=1161229,outputTokens=12077)
        last = dict(inputTokens=78000,cachedInputTokens=76000,outputTokens=300,reasoningOutputTokens=100)
        report(total, last)
        report(total, last)
        if "<tool_result" not in prompt_txt:
            call = {{"jsonrpc":"2.0","id":77,"method":"item/tool/call","params":{{"callId":"call_read_1","threadId":"thr_mock","turnId":"t_mock","tool":"read_file","arguments":{{"path":"README.md"}}}}}}
            sys.stdout.write(json.dumps(call) + "\n")
            sys.stdout.flush()
            # Exit on the tool reply, after checkout but before producing any turn output.
            sys.stdin.readline()
            break
        else:
            delta = {{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"thr_mock","delta":"Read README successfully."}}}}
            done = {{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thr_mock","turn":{{"status":"completed"}}}}}}
            sys.stdout.write(json.dumps(delta) + "\n" + json.dumps(done) + "\n")
            sys.stdout.flush()
            break
"#,
        log_lit = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap()
    );
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut codex_prov = ProviderProfileConfig::builtin(
        ProviderId::try_new("codex-app-server").unwrap(),
        ProviderDriverKind::CodexAppServer,
    );
    codex_prov.command = Some(script_path);
    codex_prov.command_args = Vec::new();
    codex_prov.verified_ms = Some(1);
    let id = codex_prov.id.clone();
    reg_cfg.upsert(codex_prov);
    let registry = ProviderRuntimeRegistry::in_memory(reg_cfg, None);
    // An installed but unselected CLI must not use its own sign-in. The
    // configured instance can be discovered while its user tests it.
    for builtin in [ProviderId::codebuddy(), ProviderId::agy(), ProviderId::pi()] {
        assert!(!registry.may_probe_in_background(&registry.profile(&builtin).unwrap()));
    }
    let (router, telemetry) = build_test_router(registry, Some(tmp_dir.join("captures")));
    let registry = telemetry.provider_registry();
    let test = || {
        api(
            &router,
            "POST",
            "/api/telemetry/providers/test",
            None,
            Some(json!({"provider_id":id.as_str()})),
        )
    };
    let (first, second, ()) = tokio::join!(test(), test(), registry.refresh_http_catalogs(None));
    for (status, result) in [first, second] {
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["models_discovered"], 2);
    }
    assert_eq!(
        std::fs::read_to_string(tmp_dir.join("prompts.log.checks")).unwrap(),
        "status\n"
    );
    assert_eq!(
        std::fs::read_to_string(tmp_dir.join("prompts.log.catalog")).unwrap(),
        "start\n"
    );
    let (status, menu) = api(
        &router,
        "GET",
        "/p/codex-app-server/v1/codex-models",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let models = menu["models"].as_array().unwrap();
    assert!(models.iter().any(|m| m["slug"] == "lab-next"));
    assert!(!models.iter().any(|m| m["slug"] == "private"));
    let curated = models
        .iter()
        .find(|m| m["slug"] == "gpt-6.2-astra")
        .unwrap();
    assert_eq!(curated["default_reasoning_level"], "ultra");
    assert_eq!(
        curated["supported_reasoning_levels"][2]["effort"],
        "persistent"
    );

    let r1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/l/codex/demo/p/codex-app-server/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-6.2-astra",
                        "reasoning": {"effort": "medium"},
                        "stream": false,
                        "input": [{"type":"configuration_update","reasoning":{"effort":"ultra"}},{"role":"user","content":[
                            {"type":"input_text","text":"Inspect README.md"},
                            {"type":"input_image","image_url":"data:image/png;base64,/9j/4AAQSkZJRgAB"}
                        ]}],
                        "tool_choice": {"type":"function", "name":"read_file"},
                        "tools": [{
                            "type": "function",
                            "name": "read_file",
                            "description": "Read file",
                            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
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
        serde_json::from_slice(&to_bytes(r1.into_body(), 64 * 1024).await.unwrap()).unwrap();
    let r1_id = b1["id"].as_str().unwrap().to_owned();
    assert_eq!(b1["usage"]["input_tokens"], 78_000);
    assert_eq!(b1["usage"]["input_tokens_details"]["cached_tokens"], 76_000);
    assert_eq!(b1["usage"]["output_tokens"], 300);
    assert_eq!(b1["usage"]["total_tokens"], 78_300);
    let spent = telemetry
        .snapshot_tasks()
        .3
        .into_iter()
        .find(|task| task.task_id == r1_id)
        .and_then(|task| task.usage)
        .expect("all internal calls counted once");
    assert_eq!(spent.total_prompt_tokens(), 1_188_763);
    assert_eq!(spent.cached_read_tokens, 1_161_229);
    assert_eq!(spent.output_tokens, 12_077);
    let out1 = b1["output"].as_array().unwrap();
    assert!(out1.iter().any(|i| i["type"] == "function_call"
        && i["name"] == "read_file"
        && i["call_id"] == "call_read_1"));

    let r2 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/l/codex/demo/p/codex-app-server/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-6.2-astra",
                        "reasoning": {"effort": "low"},
                        "stream": false,
                        "previous_response_id": r1_id,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": "call_read_1",
                            "output": "# Liftgate"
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
        serde_json::from_slice(&to_bytes(r2.into_body(), 64 * 1024).await.unwrap()).unwrap();
    let r2_id = b2["id"].as_str().unwrap().to_owned();
    assert!(b2.to_string().contains("Read README successfully."));
    assert_eq!(
        telemetry
            .snapshot_tasks()
            .3
            .iter()
            .find(|task| task.task_id == r1_id)
            .unwrap()
            .tool_transport,
        liftgate_types::telemetry::ClientToolTransport::Native
    );

    telemetry.context_captures_written().await;
    let c1 = telemetry
        .context_capture_detail(&r1_id)
        .expect("capture io")
        .expect("turn 1 capture")
        .payload;
    assert!(c1.request.messages.iter().flat_map(|m| &m.parts).any(|p| matches!(
        p,
        liftgate_types::telemetry::CapturedFullPart::Image { media_type, declared_media_type, .. }
            if media_type == "image/jpeg" && declared_media_type.as_deref() == Some("image/png")
    )));
    let h1 = c1
        .provider_host_prompt
        .expect("turn 1 codex-app-server host prompt trace");
    assert_eq!(h1.driver, ProviderDriverKind::CodexAppServer);
    assert_eq!(
        h1.disposition,
        liftgate_types::telemetry::HostSystemPromptDisposition::BaseRetainedContextSuppressed
    );
    assert!(!h1.session_reused);
    assert_eq!(
        h1.session_wire_field,
        "thread/start → developerInstructions"
    );
    assert!(
        h1.effective_system_prompt
            .as_deref()
            .is_some_and(|s| s.contains("<api_gateway_bridge_rules>"))
    );
    assert_eq!(
        h1.effective_system_bytes,
        h1.effective_system_prompt.as_deref().map_or(0, str::len)
    );
    assert!(
        c1.upstream_wire
            .as_ref()
            .is_some_and(|w| w.forwarded_system_bytes >= h1.effective_system_bytes)
    );

    let c2 = telemetry
        .context_capture_detail(&r2_id)
        .expect("capture io")
        .expect("turn 2 capture")
        .payload;
    let h2 = c2
        .provider_host_prompt
        .expect("turn 2 codex-app-server host prompt trace");
    // The checked-out peer exited on resume. The capture must describe the cold replay.
    assert!(!h2.session_reused);
    assert!(
        h2.suppressed_or_neutralized
            .iter()
            .any(|s| s.contains("include_permissions_instructions=false"))
    );

    let logged = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(logged.contains("EFFORT:ultra") && logged.contains("EFFORT:low"));
    assert!(
        logged
            .lines()
            .any(|line| line.starts_with("TOOLS:") && line.contains("read_file"))
    );
    assert_eq!(
        logged
            .matches("call the declared client tool read_file")
            .count(),
        1
    );
    assert!(
        logged.contains("<tool_call id=\\\"call_read_1\\\" name=\\\"read_file\\\">")
            && logged.contains("<tool_result call_id=\\\"call_read_1\\\""),
        "Turn 2 prompt must carry restored tool_call and tool_result history: {logged}"
    );
}

#[tokio::test]
async fn gemini_flushes_buffered_text_before_thought_and_search_events() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_raw_http_body(&mut socket).await;
        let frame = json!({"candidates":[{"content":{"role":"model","parts":[
            {"text":"https://"},
            {"thought":true,"text":"first-thought"},
            {"text":"http"},
            {"toolCall":{"toolType":"GOOGLE_SEARCH_WEB","args":{"queries":["source-query"]}}},
            {"text":"last-answer"}
        ]},"finishReason":"STOP"}]});
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {frame}\n\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });
    let mut cfg = ProviderRegistryConfig::default();
    let mut gem =
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini);
    gem.endpoint = Some(format!("http://{addr}"));
    gem.auth = ApiKeySource::None;
    cfg.upsert(gem);
    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(cfg, None), None);
    // A stock Codex profile offers cached search even on a plain text turn.
    // Reject it before the peer sees anything. Never retry it as live search.
    let cached = router
        .clone()
        .oneshot(
            Request::post("/l/codex/demo/p/gemini/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon", "input": "Hello",
                        "tools": [{"type":"web_search","external_web_access":false}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cached.status(), StatusCode::BAD_REQUEST);
    let error: Value =
        serde_json::from_slice(&to_bytes(cached.into_body(), 4096).await.unwrap()).unwrap();
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("web_search = \"disabled\"")
    );
    let resp = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/gemini/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"model":"gemini-4-carbon","stream":true,"input":"Compare two sources",
                        "tools":[{"type":"web_search"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
    let events = std::str::from_utf8(&body).unwrap();
    let mut remaining = events;
    for marker in [
        r#""delta":"https://""#,
        "first-thought",
        r#""delta":"http""#,
        "source-query",
        "last-answer",
    ] {
        remaining = remaining
            .split_once(marker)
            .unwrap_or_else(|| panic!("missing ordered event {marker}: {events}"))
            .1;
    }
    upstream.await.unwrap();
}

#[tokio::test]
async fn chat_completions_streams_parallel_calls_and_replays_their_results_as_responses() {
    // Pair each Chat turn with its own peer. Fail immediately if the gateway
    // ends the turn before the expected upstream exchange (including a retry).
    async fn exchange(
        turn: impl Future<Output = (StatusCode, String)>,
        peer: impl Future<Output = Value>,
    ) -> (StatusCode, String, Value) {
        let mut turn = std::pin::pin!(turn);
        let request = tokio::select! {
            request = peer => request,
            early = &mut turn => panic!("missing upstream request, gateway replied {early:?}"),
        };
        let (status, body) = turn.await;
        (status, body, request)
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut profile =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    profile.endpoint = Some(format!("http://{}/v1", listener.local_addr().unwrap()));
    profile.auth = ApiKeySource::None;
    profile.force_direct_proxy = true;
    profile.optimization = Some(liftgate_types::provider::OptimizationPolicy {
        spill_truncation: Some(true),
        ..liftgate_types::provider::OptimizationPolicy::optimized()
    });
    let mut config = ProviderRegistryConfig::default();
    let mut other = ProviderProfileConfig::builtin(
        ProviderId::anthropic(),
        ProviderDriverKind::AnthropicMessages,
    );
    other.endpoint.clone_from(&profile.endpoint);
    other.auth = ApiKeySource::None;
    other.force_direct_proxy = true;
    config.upsert(other);
    config.upsert(profile);
    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(config, None), None);

    let post = async |uri: &str, payload: &Value| {
        let response = router
            .clone()
            .oneshot(
                Request::post(uri)
                    .header("content-type", "application/json")
                    .header("x-liftgate-provider", "openai")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    };

    let reject = async |uri: &str, payload: &Value| {
        tokio::select! {
            (status, body) = post(uri, payload) => {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                serde_json::from_str::<Value>(&body).unwrap()["error"].take()
            },
            _ = listener.accept() => panic!("invalid Chat request reached the provider"),
        }
    };
    let reply = async |events: &str| {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_raw_http_body(&mut socket).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{events}"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        request
    };

    let mut chat = json!({
        "model": "gpt-5.4",
        "messages": [
            {"role":"developer", "content":"Use lookup."},
            {"role":"user", "content":[{"type":"text","text":"Check these"},
                {"type":"image_url","image_url":{"url":"data:image/png;base64,iVBORw0KGgo="}}]}
        ],
        "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{"x":{"type":"integer"}}}}}],
        "stream":true, "stream_options":{"include_usage":true}, "max_completion_tokens":32
    });
    chat["n"] = json!(2);
    let error = reject("/chat/completions", &chat).await;
    assert_eq!(error["param"], "n");
    chat["n"] = json!(1);
    let parallel = concat!(
        r#"data: {"type":"response.reasoning_summary_text.delta","delta":"private thought"}"#,
        "\n\n",
        r#"data: {"type":"response.output_text.delta","delta":"Checking…"}"#,
        "\n\n",
        r#"data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"c1","name":"lookup","arguments":"{\"x\":1}"}}"#,
        "\n\n",
        r#"data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"c2","name":"lookup","arguments":"{\"x\":2}"}}"#,
        "\n\n",
        r#"data: {"type":"response.completed","response":{"usage":{"input_tokens":50,"output_tokens":10,"input_tokens_details":{"cached_tokens":20}}}}"#,
        "\n\n"
    );
    let (status, sse, initial) = exchange(
        post("/p/openai/v1/chat/completions", &chat),
        reply(parallel),
    )
    .await;
    assert_eq!(initial["max_output_tokens"], 32);
    assert_eq!(initial["tools"][0]["name"], "lookup");
    assert_eq!(initial["tools"][0]["strict"], false);
    assert!(
        initial["input"]
            .to_string()
            .contains("data:image/png;base64,iVBORw0KGgo=")
    );
    assert_eq!(status, StatusCode::OK, "{sse}");
    assert!(
        !sse.contains("private thought") && !sse.contains("event: "),
        "{sse}"
    );
    let mut chunks: Vec<Value> = sse
        .strip_suffix("data: [DONE]\n\n")
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let usage = chunks.pop().unwrap();
    assert_eq!(usage["choices"], json!([]));
    assert_eq!(usage["usage"]["prompt_tokens"], 50);
    assert_eq!(usage["usage"]["prompt_tokens_details"]["cached_tokens"], 20);
    assert_eq!(usage["usage"]["total_tokens"], 60);
    assert!(chunks.iter().all(|c| c["object"] == "chat.completion.chunk"
        && c["id"] == usage["id"]
        && c["usage"] == Value::Null));
    assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(chunks[1]["choices"][0]["delta"]["content"], "Checking…");
    assert_eq!(
        chunks.last().unwrap()["choices"][0]["finish_reason"],
        "tool_calls"
    );
    let calls: Vec<_> = chunks
        .iter()
        .filter_map(|c| c.pointer("/choices/0/delta/tool_calls/0"))
        .collect();
    assert_eq!(calls.len(), 4, "{sse}");
    let mut replay = Vec::new();
    for (i, [start, delta]) in calls.as_chunks::<2>().0.iter().copied().enumerate() {
        assert_eq!(start["index"], i);
        assert_eq!(delta["index"], i);
        let mut call = start.clone();
        call.as_object_mut().unwrap().remove("index");
        assert_eq!(call["id"], format!("c{}", i + 1));
        assert_eq!(call["function"]["name"], "lookup");
        call["function"]["arguments"] = delta["function"]["arguments"].clone();
        assert_eq!(call["function"]["arguments"], json!({"x":i+1}).to_string());
        replay.push(call);
    }

    chat["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","content":"Checking…","tool_calls":replay}),
        json!({"role":"tool","tool_call_id":"c1","content":"one"}),
        json!({"role":"tool","tool_call_id":"c2","content":[{"type":"text","text":"two"}]}),
    ]);
    chat["stream"] = json!(false);
    chat["stream_options"] = Value::Null;
    let finished = concat!(
        r#"data: {"type":"response.output_text.delta","delta":"Found both"}"#,
        "\n\n",
        r#"data: {"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":60,"output_tokens":32}}}"#,
        "\n\n"
    );
    let (status, result, replayed) =
        exchange(post("/v1/chat/completions", &chat), reply(finished)).await;
    let input = replayed["input"].as_array().unwrap();
    for (id, result) in [("c1", "one"), ("c2", "two")] {
        assert!(
            input
                .iter()
                .any(|v| v["type"] == "function_call" && v["call_id"] == id)
        );
        assert!(input.iter().any(|v| v["type"] == "function_call_output"
            && v["call_id"] == id
            && v["output"] == result));
    }
    assert_eq!(status, StatusCode::OK, "{result}");
    let result: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["object"], "chat.completion");
    assert_eq!(result["choices"][0]["message"]["content"], "Found both");
    assert_eq!(result["choices"][0]["finish_reason"], "length");
    assert_eq!(result["usage"]["completion_tokens"], 32);

    chat["stream"] = json!(true);
    // A truncated upstream stream must not end with a successful Chat finish.
    let truncated = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n";
    let (status, failed, _) = exchange(post("/v1/chat/completions", &chat), reply(truncated)).await;
    assert_eq!(status, StatusCode::OK, "{failed}");
    assert!(
        failed.contains("chat.completion.chunk") && failed.contains("\"error\":"),
        "{failed}"
    );
    assert!(
        !failed.contains("[DONE]") && !failed.contains("\"usage\":"),
        "{failed}"
    );

    // Passthrough has no virtualizer to validate provider-returned calls.
    let unexpected = concat!(
        r#"data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"cx","name":"other","arguments":"{}"}}"#,
        "\n\n",
        r#"data: {"type":"response.completed","response":{}}"#,
        "\n\n"
    );
    let passthrough = "/p/openai@passthrough/v1/chat/completions";
    chat["messages"] = json!([{"role":"user","content":"Look up 1"}]);
    chat["tools"][0]["function"]["strict"] = json!(false);
    chat["parallel_tool_calls"] = json!(false);
    chat["tool_choice"] = json!("auto");
    chat["stream"] = json!(false);
    let (status, wrong_name, auto) = exchange(post(passthrough, &chat), reply(unexpected)).await;
    assert_eq!(auto["tools"][0]["strict"], false);
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{wrong_name}");
    assert!(wrong_name.contains("tool_choice_mismatch"));
    chat["tool_choice"] = json!("required");
    chat["stream"] = json!(true);
    let (status, wrong_name, required) =
        exchange(post(passthrough, &chat), reply(unexpected)).await;
    assert_eq!(required["tool_choice"], "required");
    assert_eq!(required["parallel_tool_calls"], false);
    assert_eq!(status, StatusCode::OK);
    assert!(wrong_name.contains("tool_choice_mismatch"), "{wrong_name}");
    assert!(!wrong_name.contains("[DONE]") && !wrong_name.contains("\"other\""));

    chat["stream"] = json!(false);
    chat["tool_choice"] = json!({"type":"function","function":{"name":"lookup"}});
    chat["tools"][0]["function"]["strict"] = json!(true);
    chat["tools"][0]["function"]["parameters"]["required"] = json!(["x"]);
    chat["tools"][0]["function"]["parameters"]["additionalProperties"] = json!(false);
    chat["tools"][0]["function"]["parameters"]["$schema"] =
        json!("https://json-schema.org/draft/2020-12/schema");
    let error = reject("/p/anthropic/v1/chat/completions", &chat).await;
    assert!(
        error["message"].as_str().unwrap().contains("strict"),
        "{error}"
    );
    let lookup = concat!(
        r#"data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"cx","name":"lookup","arguments":"{\"x\":1}"}}"#,
        "\n\n",
        r#"data: {"type":"response.completed","response":{}}"#,
        "\n\n"
    );
    // A named, strict request cannot advertise the gateway's reader.
    let mut forced = chat.clone();
    let prior = "x".repeat(20_000);
    forced["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","tool_calls":[{"id":"prev","type":"function","function":{"name":"lookup","arguments":"{\"x\":0}"}}]}),
        json!({"role":"tool","tool_call_id":"prev","content":prior}),
    ]);
    let (status, named, sent) =
        exchange(post("/v1/chat/completions", &forced), reply(lookup)).await;
    assert_eq!(sent["tools"].as_array().unwrap().len(), 1);
    assert!(
        sent["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["output"] == prior)
    );
    assert_eq!(
        sent["tool_choice"],
        json!({"type":"function","name":"lookup"})
    );
    assert_eq!(sent["parallel_tool_calls"], false);
    assert_eq!(sent["tools"][0]["strict"], true);
    assert_eq!(
        sent["tools"][0]["parameters"],
        chat["tools"][0]["function"]["parameters"]
    );
    assert_eq!(status, StatusCode::OK, "{named}");
    assert!(named.contains("\"lookup\""));
    chat["tool_choice"] = json!("auto");
    let custom_call = concat!(
        r#"data: {"type":"response.output_item.done","item":{"type":"custom_tool_call","call_id":"cx","name":"lookup","input":"bad"}}"#,
        "\n\n",
        r#"data: {"type":"response.completed","response":{}}"#,
        "\n\n"
    );
    let (status, wrong_kind, _) = exchange(post(passthrough, &chat), reply(custom_call)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{wrong_kind}");
    assert!(wrong_kind.contains("tool_choice_mismatch"));

    chat["tools"] = json!([{"type":"custom","custom":{"name":"lookup"}}]);
    chat["tool_choice"] = json!({"type":"custom","custom":{"name":"lookup"}});
    chat["stream"] = json!(true);
    let (status, wrong_kind, custom) = exchange(post(passthrough, &chat), reply(lookup)).await;
    assert_eq!(
        custom["tool_choice"],
        json!({"type":"custom","name":"lookup"})
    );
    assert!(custom["tools"][0].get("strict").is_none());
    assert_eq!(status, StatusCode::OK);
    assert!(
        wrong_kind.contains("tool_choice_mismatch") && !wrong_kind.contains("[DONE]"),
        "{wrong_kind}"
    );
    chat["tool_choice"] = json!("required");
    let (status, wrong_kind, _) =
        exchange(post("/v1/chat/completions", &chat), reply(lookup)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        wrong_kind.contains("tool_choice_mismatch") && !wrong_kind.contains("[DONE]"),
        "{wrong_kind}"
    );

    // A noncompliant provider must still be rejected after receiving the constraints.
    chat["tools"] = json!([{"type":"function","function":{"name":"lookup"}}]);
    chat["stream"] = json!(false);
    let no_call = "data: {\"type\":\"response.completed\",\"response\":{}}\n\n";
    for (case, events) in [
        ("two calls with parallel disabled", parallel),
        ("no call with required choice", no_call),
    ] {
        let (status, mismatch, _) = exchange(post(passthrough, &chat), reply(events)).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{case}: {mismatch}");
        assert!(mismatch.contains("tool_choice_mismatch"), "{mismatch}");
    }

    chat["tools"] = json!([{"type":"custom","custom":{"name":"lookup"}}]);
    chat["tool_choice"] = json!({"type":"custom","custom":{"name":"lookup"}});
    // This Responses-compatible server only accepts the JSON function wrapper.
    let retry = async {
        let (mut first, _) = listener.accept().await.unwrap();
        let native = read_raw_http_body(&mut first).await;
        assert_eq!(native["tool_choice"]["type"], "custom");
        let error = concat!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
            r#"{"error":{"message":"unsupported custom tool"}}"#
        );
        first.write_all(error.as_bytes()).await.unwrap();
        drop(first);
        let events = concat!(
            r#"data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"cy","name":"lookup","arguments":"{\"input\":\"hi\"}"}}"#,
            "\n\n",
            r#"data: {"type":"response.completed","response":{}}"#,
            "\n\n"
        );
        reply(events).await
    };
    let (status, wrapped, sent) = exchange(post(passthrough, &chat), retry).await;
    assert_eq!(
        sent["tool_choice"],
        json!({"type":"function","name":"lookup"})
    );
    assert_eq!(sent["tools"][0]["type"], "function");
    assert_eq!(status, StatusCode::OK, "{wrapped}");
    let reply: Value = serde_json::from_str(&wrapped).unwrap();
    assert_eq!(
        reply["choices"][0]["message"]["tool_calls"][0]["custom"]["input"],
        "hi"
    );
}
