use super::*;

#[tokio::test]
async fn native_openai_provider_runs_0rtt_search_continuation_and_unwraps_namespace_hub() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let call_num = Arc::new(AtomicUsize::new(0));
    let call_num_srv = Arc::clone(&call_num);

    tokio::spawn(async move {
        // Round 1: Model sees virtualized tools (no `mcp_lg_` prefix!) and calls `search_client_tools`.
        let (mut s1, _) = listener.accept().await.unwrap();
        let req1 = read_raw_http_body(&mut s1).await;
        call_num_srv.fetch_add(1, Ordering::SeqCst);
        let tool_names: Vec<String> = req1["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect();
        assert!(tool_names.iter().any(|n| n == "search_client_tools"));
        assert!(tool_names.iter().any(|n| n == "ns__slack"));
        assert!(!tool_names.iter().any(|n| n.starts_with("mcp_lg_")));

        let sse1 = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Searching Slack tools. \"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"c_search\",\"name\":\"search_client_tools\",\"arguments\":\"{\\\"namespace\\\":\\\"slack\\\",\\\"query\\\":\\\"action_7\\\"}\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":500,\"output_tokens\":20,\"input_tokens_details\":{\"cached_tokens\":400}}}}\n\n",
            "data: [DONE]\n\n"
        );
        s1.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse1}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s1);

        // Round 2 (automatic 0-RTT continuation on the same downstream HTTP request!):
        // Model inspects search result and invokes `ns__slack` -> gateway unwraps to `mcp__slack__action_7`!
        let (mut s2, _) = listener.accept().await.unwrap();
        let req2 = read_raw_http_body(&mut s2).await;
        call_num_srv.fetch_add(1, Ordering::SeqCst);
        let serialized_in = req2["input"].to_string();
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
    });

    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut oai =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    oai.endpoint = Some(format!("http://{addr}/v1"));
    oai.auth = ApiKeySource::None;
    reg_cfg.upsert(oai);

    let (router, telemetry) =
        build_test_router(ProviderRuntimeRegistry::in_memory(reg_cfg, None), None);

    // Attach 80 tools so native 3-tier virtualization activates automatically!
    let mut tools = vec![json!({
        "type": "function",
        "name": "exec_command",
        "description": "Run shell",
        "parameters": {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}
    })];
    for i in 0..80 {
        tools.push(json!({
            "type": "function",
            "name": format!("mcp__slack__action_{i}"),
            "description": "Post message to Slack channel",
            "parameters": {"type": "object", "properties": {"channel": {"type": "string"}}, "required": ["channel"]}
        }));
    }

    let resp = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "input": "Notify #eng on Slack",
                        "tools": tools,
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
}

#[tokio::test]
async fn passthrough_mode_preserves_raw_harness_prompt_and_records_three_stage_wire_summary() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let observed_instructions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_srv = Arc::clone(&observed_instructions);
    let observed_tools: Arc<Mutex<Vec<Vec<Value>>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_tools_srv = Arc::clone(&observed_tools);

    tokio::spawn(async move {
        for _ in 0..2 {
            let (mut s, _) = listener.accept().await.unwrap();
            let req = read_raw_http_body(&mut s).await;
            let instr = req["instructions"].as_str().unwrap_or("").to_owned();
            observed_srv.lock().unwrap().push(instr);
            let tools = req["tools"].as_array().cloned().unwrap_or_default();
            observed_tools_srv.lock().unwrap().push(tools);
            let sse = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ack\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":200,\"output_tokens\":5}}}\n\n",
                "data: [DONE]\n\n"
            );
            s.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse}")
                    .as_bytes(),
            )
            .await
            .unwrap();
        }
    });

    let tmp_dir = std::env::temp_dir().join(format!("lg-mp-cap-{}", uuid::Uuid::new_v4()));
    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut oai =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    oai.endpoint = Some(format!("http://{addr}/v1"));
    oai.auth = ApiKeySource::None;
    reg_cfg.upsert(oai);

    let (router, telemetry) = build_test_router(
        ProviderRuntimeRegistry::in_memory(reg_cfg, None),
        Some(tmp_dir.clone()),
    );

    let raw_codex_builtin = format!(
        "You are Codex, based on GPT-5.\n{}",
        "Built-in verbose Codex operating manual line.\n".repeat(80)
    )
    .trim()
    .to_owned();
    let codex_tools = json!([
        {
            "type": "function",
            "name": "exec_command",
            "description": "Runs a command in a PTY",
            "parameters": {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}
        },
        {
            "type": "custom",
            "name": "apply_patch",
            "description": "Patch files"
        }
    ]);

    // 1. Optimized mode (`/p/openai/v1/responses`) distills built-in prompt.
    let r1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "instructions": raw_codex_builtin,
                        "input": "hello",
                        "tools": codex_tools,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);

    // 2. Passthrough mode (`/p/openai@passthrough/v1/responses`) preserves raw built-in prompt verbatim!
    let r2 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai@passthrough/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "instructions": raw_codex_builtin,
                        "input": "hello",
                        "tools": codex_tools,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);

    let captured_instrs = observed_instructions.lock().unwrap().clone();
    assert_eq!(captured_instrs.len(), 2);
    assert!(
        !captured_instrs[0].contains(&raw_codex_builtin),
        "optimized mode should distill verbose built-in Codex prompt"
    );
    assert!(
        captured_instrs[1].contains(&raw_codex_builtin),
        "passthrough mode must preserve raw built-in Codex prompt verbatim"
    );

    // Wait briefly for background context capture writer to flush.
    for _ in 0..20 {
        if telemetry.context_captures().records.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let caps = telemetry.context_captures();
    assert_eq!(caps.records.len(), 2);
    assert!(caps.records.iter().all(|r| r.provider_id == "openai"));
    let detail = telemetry
        .context_capture_detail(&caps.records[0].task_id)
        .expect("capture io")
        .expect("capture detail present");
    let wire = detail
        .payload
        .upstream_wire
        .expect("3-stage upstream_wire summary");
    assert_eq!(wire.provider_id, "openai");
    assert!(wire.isomorphic_wire);
    assert!(!wire.spill_enabled);

    // The captured request structure must match what the upstream actually received.
    let sent_tools = observed_tools.lock().unwrap().clone();
    for record in &caps.records {
        let passthrough = record.optimization_mode == Some(OptimizationMode::Passthrough);
        let turn = usize::from(passthrough);
        let payload = telemetry
            .context_capture_detail(&record.task_id)
            .expect("capture io")
            .expect("capture detail present")
            .payload;
        let upstream_named: Vec<&Value> = sent_tools[turn]
            .iter()
            .filter(|t| t.get("name").is_some())
            .collect();
        assert_eq!(
            payload.forwarded_tools.len(),
            upstream_named.len(),
            "captured tools {:?} vs upstream {upstream_named:?}",
            payload.forwarded_tools
        );
        for tool in &payload.forwarded_tools {
            let upstream = upstream_named
                .iter()
                .find(|t| t["name"] == tool.name.as_str())
                .unwrap_or_else(|| panic!("{} was captured but never sent", tool.name));
            assert_eq!(
                tool.kind == ForwardedToolKind::Custom,
                upstream["type"] == "custom",
                "{} kind",
                tool.name
            );
        }
        let exec = payload
            .forwarded_tools
            .iter()
            .find(|t| t.name == "exec_command")
            .expect("exec_command forwarded");
        assert_eq!(exec.serves, vec!["exec_command".to_owned()]);
        assert!(exec.input_schema.contains("\"cmd\""));
        for block in &payload.injected_system {
            assert!(
                captured_instrs[turn].contains(&block.text),
                "injected block missing from upstream instructions: {}",
                block.text
            );
        }
        if passthrough {
            assert!(payload.injected_system.is_empty());
        }
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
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
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Cross-protocol OK\"}}\n\n",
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
    assert!(ok_json.to_string().contains("Cross-protocol OK"));

    let rl_resp = router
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
}

#[tokio::test]
async fn openai_previous_response_id_restores_history_and_custom_tool_call_output() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_srv = Arc::clone(&captured_bodies);

    tokio::spawn(async move {
        let (mut s1, _) = listener.accept().await.unwrap();
        let req1 = read_raw_http_body(&mut s1).await;
        captured_srv.lock().unwrap().push(req1);
        let sse1 = concat!(
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"custom_tool_call\",\"call_id\":\"call_exec_9\",\"name\":\"exec\",\"input\":\"text(21*2)\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":300,\"output_tokens\":15,\"input_tokens_details\":{\"cached_tokens\":200}}}}\n\n",
            "data: [DONE]\n\n"
        );
        s1.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse1}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s1);

        let (mut s2, _) = listener.accept().await.unwrap();
        let req2 = read_raw_http_body(&mut s2).await;
        captured_srv.lock().unwrap().push(req2);
        let sse2 = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Result is 42.\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":350,\"output_tokens\":8,\"input_tokens_details\":{\"cached_tokens\":300}}}}\n\n",
            "data: [DONE]\n\n"
        );
        s2.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse2}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s2);
    });

    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut oai =
        ProviderProfileConfig::builtin(ProviderId::openai(), ProviderDriverKind::OpenAiResponses);
    oai.endpoint = Some(format!("http://{addr}/v1"));
    oai.auth = ApiKeySource::None;
    reg_cfg.upsert(oai);

    let (router, _) = build_test_router(ProviderRuntimeRegistry::in_memory(reg_cfg, None), None);

    let resp1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "instructions": "Keep exact math.",
                        "input": "Compute 21 * 2 via exec.",
                        "tools": [{
                            "type": "custom",
                            "name": "exec",
                            "description": "Execute JS"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: Value =
        serde_json::from_slice(&to_bytes(resp1.into_body(), 64 * 1024).await.unwrap()).unwrap();
    let resp1_id = body1["id"].as_str().expect("response id").to_owned();

    let resp2 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/openai/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "previous_response_id": resp1_id,
                        "input": [{
                            "type": "custom_tool_call_output",
                            "call_id": "call_exec_9",
                            "output": "42"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: Value =
        serde_json::from_slice(&to_bytes(resp2.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert!(body2.to_string().contains("Result is 42."));

    let seen = captured_bodies.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let req2_json = &seen[1];
    assert!(
        req2_json["instructions"]
            .as_str()
            .unwrap_or("")
            .contains("Keep exact math.")
    );
    let items = req2_json["input"].as_array().expect("input array");
    assert!(
        items
            .iter()
            .any(|i| i.to_string().contains("Compute 21 * 2 via exec."))
    );
    assert!(
        items
            .iter()
            .any(|i| i["type"] == "custom_tool_call" && i["call_id"] == "call_exec_9")
    );
    assert!(
        items
            .iter()
            .any(|i| i["type"] == "custom_tool_call_output" && i["call_id"] == "call_exec_9")
    );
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
for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method", "")
    mid = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"userAgent":"mock"}}}}) + "\n")
        sys.stdout.flush()
    elif method == "thread/start":
        dyn_tools = [t["name"] for t in (msg["params"].get("dynamicTools") or [])]
        with open(log_file, "a") as f:
            f.write("TOOLS:" + ",".join(dyn_tools) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"thread":{{"id":"thr_mock"}}}}}}) + "\n")
        sys.stdout.flush()
    elif method == "turn/start":
        prompt_txt = msg["params"]["input"][0]["text"]
        with open(log_file, "a") as f:
            f.write("PROMPT:" + json.dumps(prompt_txt) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"turn":{{"id":"t_mock"}}}}}}) + "\n")
        sys.stdout.flush()
        if "<tool_result" not in prompt_txt:
            call = {{"jsonrpc":"2.0","id":77,"method":"item/tool/call","params":{{"callId":"call_read_1","threadId":"thr_mock","turnId":"t_mock","tool":"read_file","arguments":{{"path":"README.md"}}}}}}
            sys.stdout.write(json.dumps(call) + "\n")
            sys.stdout.flush()
            break
        else:
            delta = {{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"Read README successfully."}}}}
            done = {{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"status":"completed"}}}}}}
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
    reg_cfg.upsert(codex_prov);

    let (router, telemetry) = build_test_router(
        ProviderRuntimeRegistry::in_memory(reg_cfg, None),
        Some(tmp_dir.join("captures")),
    );

    let r1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/codex-app-server/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "input": "Inspect README.md",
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
    let out1 = b1["output"].as_array().unwrap();
    assert!(out1.iter().any(|i| i["type"] == "function_call"
        && i["name"] == "read_file"
        && i["call_id"] == "call_read_1"));

    let r2 = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/codex-app-server/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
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

    telemetry.context_captures_written().await;
    let c1 = telemetry
        .context_capture_detail(&r1_id)
        .expect("capture io")
        .expect("turn 1 capture")
        .payload;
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
    assert!(
        h1.outbound_turn_prompt
            .as_deref()
            .is_some_and(|s| s.contains("Inspect README.md"))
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
    assert!(h2.session_reused);
    assert!(
        h2.suppressed_or_neutralized
            .iter()
            .any(|s| s.contains("include_permissions_instructions=false"))
    );

    let logged = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(
        logged.contains("read_file"),
        "dynamicTools must include read_file: {logged}"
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
async fn gemini_stateless_api_keeps_large_tool_output_inline_by_default_and_spills_only_when_forced()
 {
    use liftgate_types::provider::OptimizationPolicy;

    let large_tool_output = format!(
        "{}\nMIDDLE_NEEDLE_LINE: exact stateless payload\n{}",
        "head_line_0123456789\n".repeat(600),
        "tail_line_0123456789\n".repeat(600),
    );
    assert!(
        large_tool_output.len() > 24 * 1024,
        "payload must exceed 16 KiB opt-in spill threshold"
    );
    let expected_spill_path = liftgate_types::session_key::format_content_addressed_spill_filename(
        "tool output",
        &large_tool_output,
    );
    let spill_path_srv = expected_spill_path.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_srv = Arc::clone(&seen_reqs);

    let upstream = tokio::spawn(async move {
        // 1. Default `gemini` (`Optimized`, `spill_truncation: None`): single upstream turn with
        // full >24 KiB tool output inline and NO `read_context_spill` tool injected.
        let (mut s1, _) = listener.accept().await.unwrap();
        let req1 = read_raw_http_body(&mut s1).await;
        seen_srv.lock().unwrap().push(req1);
        let sse1 = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"inline verified\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":900,\"candidatesTokenCount\":5}}\n\n",
            "data: [DONE]\n\n"
        );
        s1.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse1}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s1);

        // 2. Explicit `gemini-spill` (`spill_truncation: Some(true)`): middle is omitted on step 0,
        // `read_context_spill` is mounted, and Gemini reads the omitted needle in 0-RTT.
        let (mut s2, _) = listener.accept().await.unwrap();
        let req2 = read_raw_http_body(&mut s2).await;
        seen_srv.lock().unwrap().push(req2);
        let sse2 = format!(
            "data: {{\"candidates\":[{{\"content\":{{\"role\":\"model\",\"parts\":[{{\"functionCall\":{{\"name\":\"read_context_spill\",\"args\":{{\"path\":\"{spill_path_srv}\",\"query\":\"MIDDLE_NEEDLE_LINE\"}}}},\"thoughtSignature\":\"sig_spill_1\"}}]}},\"finishReason\":\"STOP\"}}],\"usageMetadata\":{{\"promptTokenCount\":400,\"candidatesTokenCount\":12}}}}\n\ndata: [DONE]\n\n"
        );
        s2.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse2}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s2);

        let (mut s3, _) = listener.accept().await.unwrap();
        let req3 = read_raw_http_body(&mut s3).await;
        seen_srv.lock().unwrap().push(req3);
        let sse3 = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"spilled needle recovered\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":450,\"candidatesTokenCount\":6}}\n\n",
            "data: [DONE]\n\n"
        );
        s3.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse3}").as_bytes(),
        )
        .await
        .unwrap();
        drop(s3);
    });

    let tmp_dir = std::env::temp_dir().join(format!("lg-gem-spill-{}", uuid::Uuid::new_v4()));
    let mut cfg = ProviderRegistryConfig::default();
    let mut gem_default =
        ProviderProfileConfig::builtin(ProviderId::gemini(), ProviderDriverKind::GoogleGemini);
    gem_default.endpoint = Some(format!("http://{addr}"));
    gem_default.auth = ApiKeySource::None;
    cfg.upsert(gem_default);

    let mut gem_forced = ProviderProfileConfig::builtin(
        ProviderId::try_new("gemini-spill").unwrap(),
        ProviderDriverKind::GoogleGemini,
    );
    gem_forced.endpoint = Some(format!("http://{addr}"));
    gem_forced.auth = ApiKeySource::None;
    gem_forced.optimization = Some(OptimizationPolicy {
        spill_truncation: Some(true),
        ..OptimizationPolicy::optimized()
    });
    cfg.upsert(gem_forced);

    let (router, telemetry) = build_test_router(
        ProviderRuntimeRegistry::in_memory(cfg, None),
        Some(tmp_dir.clone()),
    );

    let req_body = json!({
        "model": "gemini-4-carbon",
        "stream": false,
        "tools": [{
            "type": "function",
            "name": "exec_command",
            "description": "Run shell command",
            "parameters": {
                "type": "object",
                "properties": { "cmd": { "type": "string" } },
                "required": ["cmd"]
            }
        }],
        "input": [
            { "role": "user", "content": "Inspect build output" },
            {
                "type": "function_call",
                "call_id": "call_big_1",
                "name": "exec_command",
                "arguments": "{\"cmd\":\"cargo test\"}"
            },
            {
                "type": "function_call_output",
                "call_id": "call_big_1",
                "output": large_tool_output
            }
        ]
    });

    let r_default = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/gemini/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_default.status(), StatusCode::OK);
    let b_default: Value =
        serde_json::from_slice(&to_bytes(r_default.into_body(), 256 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(
        b_default["output"][0]["content"][0]["text"],
        "inline verified"
    );

    let r_forced = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/p/gemini-spill/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_forced.status(), StatusCode::OK);
    let b_forced: Value =
        serde_json::from_slice(&to_bytes(r_forced.into_body(), 256 * 1024).await.unwrap()).unwrap();
    assert_eq!(
        b_forced["output"][0]["content"][0]["text"],
        "spilled needle recovered"
    );

    upstream.await.unwrap();

    let reqs = seen_reqs.lock().unwrap().clone();
    assert_eq!(reqs.len(), 3);

    // Request 1 (default `gemini`): full payload preserved inline, no `read_context_spill` tool.
    let req1_contents = reqs[0]["contents"].to_string();
    let req1_tools = reqs[0]["tools"].to_string();
    assert!(
        req1_contents.contains("MIDDLE_NEEDLE_LINE: exact stateless payload"),
        "default stateless Gemini turn must keep full tool output inline"
    );
    assert!(
        !req1_tools.contains("read_context_spill"),
        "default stateless Gemini turn must not inject read_context_spill: {req1_tools}"
    );

    // Request 2 (opt-in `gemini-spill` step 0): middle omitted + `read_context_spill` mounted.
    let req2_contents = reqs[1]["contents"].to_string();
    let req2_tools = reqs[1]["tools"].to_string();
    assert!(
        !req2_contents.contains("MIDDLE_NEEDLE_LINE: exact stateless payload")
            && req2_contents.contains(&expected_spill_path),
        "explicit spill_truncation=true must compact oversized tool output"
    );
    assert!(
        req2_tools.contains("read_context_spill"),
        "explicit spill_truncation=true must mount read_context_spill"
    );

    // Request 3 (opt-in `gemini-spill` 0-RTT continuation): local slice returned to Gemini.
    let req3_contents = reqs[2]["contents"].to_string();
    assert!(
        req3_contents.contains("MIDDLE_NEEDLE_LINE: exact stateless payload"),
        "0-RTT read_context_spill continuation must supply omitted middle lines"
    );

    let summaries = telemetry.provider_registry().snapshot().providers;
    let default_sum = summaries.iter().find(|s| s.id == "gemini").unwrap();
    let forced_sum = summaries.iter().find(|s| s.id == "gemini-spill").unwrap();
    assert!(!default_sum.spill_enabled);
    assert!(forced_sum.spill_enabled);

    for _ in 0..20 {
        if telemetry.context_captures().records.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let caps = telemetry.context_captures();
    assert_eq!(caps.records.len(), 2);
    for rec in &caps.records {
        let detail = telemetry
            .context_capture_detail(&rec.task_id)
            .expect("capture io")
            .expect("capture detail");
        let wire = detail.payload.upstream_wire.expect("upstream_wire summary");
        assert_eq!(wire.spill_enabled, rec.provider_id == "gemini-spill");
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
