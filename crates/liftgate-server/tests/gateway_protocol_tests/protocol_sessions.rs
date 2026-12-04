use super::*;

#[tokio::test(start_paused = true)]
async fn openai_responses_sse_function_call_and_stateful_continuation() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec!["Need to inspect Cargo.toml".to_owned()],
            chunks_template: vec![
                "Let me check.\n<agy_tool_call_{NONCE}>".to_owned(),
                "{\"name\":\"shell\",\"arguments\":{\"cmd\":\"cargo check\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["{\"build_status\":\"ok\"}".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);

    // Turn 1: Streaming `/v1/responses` with function tool
    let req_body = json!({
        "model": "gpt-5-codex",
        "reasoning": { "effort": "high", "summary": "auto" },
        "stream": true,
        "instructions": "You are Codex.",
        "input": [
            { "role": "user", "content": "Run cargo check" }
        ],
        "tools": [
            {
                "type": "function",
                "name": "shell",
                "description": "Execute command",
                "parameters": { "type": "object", "properties": { "cmd": { "type": "string" } } }
            }
        ]
    });

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let raw_sse = String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();

    assert!(raw_sse.contains("event: response.created"));
    assert!(raw_sse.contains("event: response.reasoning_summary_text.delta"));
    assert!(raw_sse.contains("event: response.output_text.delta"));
    assert!(raw_sse.contains("event: response.function_call_arguments.done"));
    assert!(raw_sse.contains("event: response.completed"));

    // Parse completed event to extract `response_id` and `call_id`
    let completed_data = raw_sse
        .lines()
        .rev()
        .filter_map(|l| l.strip_prefix("data: "))
        .find(|d| d.contains("\"type\":\"response.completed\""))
        .unwrap();
    let completed_json: Value = serde_json::from_str(completed_data).unwrap();
    let resp_id = completed_json["response"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let output_arr = completed_json["response"]["output"].as_array().unwrap();
    let fn_item = output_arr
        .iter()
        .find(|i| i["type"] == "function_call")
        .unwrap();
    assert_eq!(fn_item["name"], "shell");
    let call_id = fn_item["call_id"].as_str().unwrap().to_owned();

    // Turn 2: Continuation via `previous_response_id` must reuse `sess_1`!
    let turn2_body = json!({
        "model": "gpt-5-codex",
        "previous_response_id": resp_id,
        "text": {"format": {"type": "json_schema", "name": "build", "schema": {
            "type": "object", "properties": {"build_status": {"type": "string"}}
        }}},
        "stream": false,
        "input": [
            {
                "type": "function_call_output",
                "call_id": call_id,
                "output": "Finished dev profile"
            }
        ]
    });

    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(turn2_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: Value =
        serde_json::from_slice(&resp2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        body2["output"][0]["content"][0]["text"],
        "{\"build_status\":\"ok\"}"
    );

    assert_eq!(body2["text"], turn2_body["text"]);
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert_eq!(prompts[1].session_id, "sess_1");
    assert!(prompts[1].text_joined.contains("Finished dev profile"));
    assert!(prompts[1].text_joined.contains("build_status"));
    assert!(!prompts[1].text_joined.contains("Run cargo check"));
}

#[tokio::test(start_paused = true)]
async fn anthropic_messages_sse_tool_use_and_prefix_hash_reuse() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec!["Thinking about reading README".to_owned()],
            chunks_template: vec![
                "\n<agy_tool_call_{NONCE}>{\"name\":\"Read\",\"arguments\":{\"file_path\":\"README.md\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["README says hello.".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);

    let tools = json!([
        {
            "name": "Read",
            "description": "Read a file",
            "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } }
        }
    ]);

    // Turn 1: Claude Code streaming request
    let req1 = json!({
        "model": "claude-sonnet-4-5-20250929",
        "max_tokens": 8192,
        "thinking": { "type": "enabled", "budget_tokens": 16000 },
        "stream": true,
        "system": [{ "type": "text", "text": "You are Claude Code." }],
        "tools": tools,
        "messages": [
            { "role": "user", "content": "Read README.md" }
        ]
    });

    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp1.status(), StatusCode::OK);
    let sse1 = String::from_utf8(
        resp1
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();

    assert!(sse1.contains("event: message_start"));
    assert!(sse1.contains("\"type\":\"thinking_delta\""));
    assert!(sse1.contains("\"type\":\"signature_delta\""));
    assert!(sse1.contains("\"type\":\"tool_use\""));
    assert!(sse1.contains("\"stop_reason\":\"tool_use\""));

    // Extract generated `toolu_...` ID
    let start_tool_data = sse1
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .find(|d| d.contains("\"type\":\"tool_use\""))
        .unwrap();
    let start_tool_val: Value = serde_json::from_str(start_tool_data).unwrap();
    let toolu_id = start_tool_val["content_block"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Turn 2: Stateless full-history request from Claude Code appending `tool_result`
    let req2 = json!({
        "model": "claude-sonnet-4-5-20250929",
        "max_tokens": 8192,
        "stream": false,
        "system": [{ "type": "text", "text": "You are Claude Code." }],
        "tools": tools,
        "messages": [
            { "role": "user", "content": "Read README.md" },
            {
                "role": "assistant",
                "content": [
                    {
                        "type": "tool_use",
                        "id": toolu_id,
                        "name": "Read",
                        "input": { "file_path": "README.md" }
                    }
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": toolu_id,
                        "content": "# Hello World"
                    }
                ]
            }
        ]
    });

    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: Value =
        serde_json::from_slice(&resp2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body2["stop_reason"], "end_turn");
    assert_eq!(body2["content"][0]["text"], "README says hello.");

    // Verify prefix-hash matched `sess_1` and sent ONLY the delta `tool_result`!
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert_eq!(prompts[1].session_id, "sess_1");
    assert!(prompts[1].text_joined.contains("# Hello World"));
    assert!(!prompts[1].text_joined.contains("<conversation_history>"));
}

#[tokio::test(start_paused = true)]
async fn turn_timeout_aborts_leased_session_without_real_sleep() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::HangForever]));
    let app = test_app(Arc::clone(&backend), 5);

    let req = json!({
        "model": "claude-sonnet-5-5-high",
        "messages": [{ "role": "user", "content": "hang" }]
    });

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(backend.aborted_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn codex_custom_apply_patch_and_get_stored_response() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>{\"name\":\"apply_patch\",\"input\":\"*** Begin Patch\\n*** End Patch\"}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Patch applied cleanly.".to_owned()],
        },
    ]));

    let app = test_app(Arc::clone(&backend), 30);

    let req1 = json!({
        "model": "gpt-5-codex",
        "stream": false,
        "input": [{ "role": "user", "content": "Apply patch" }],
        "tools": [
            {
                "type": "custom",
                "name": "apply_patch",
                "description": "Freeform patch tool"
            }
        ]
    });

    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: Value =
        serde_json::from_slice(&resp1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp_id = body1["id"].as_str().unwrap().to_owned();
    let output_arr = body1["output"].as_array().unwrap();
    let custom_item = output_arr
        .iter()
        .find(|item| item["type"] == "custom_tool_call")
        .unwrap();
    assert_eq!(custom_item["name"], "apply_patch");
    assert_eq!(custom_item["input"], "*** Begin Patch\n*** End Patch");
    let call_id = custom_item["call_id"].as_str().unwrap().to_owned();

    // Retrieve stored response via GET `/v1/responses/{response_id}`
    let get_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/responses/{resp_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let fetched: Value =
        serde_json::from_slice(&get_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fetched["id"], resp_id);

    // Send `custom_tool_call_output` in Turn 2
    let req2 = json!({
        "model": "gpt-5-codex",
        "previous_response_id": resp_id,
        "stream": false,
        "input": [
            {
                "type": "custom_tool_call_output",
                "call_id": call_id,
                "output": "Success. Updated 1 file."
            }
        ]
    });
    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
}

#[tokio::test(start_paused = true)]
async fn models_count_tokens_and_api_key_enforcement() {
    let backend = Arc::new(MockAcpBackend::new(vec![]));
    let app = test_app_with_key(backend, 30, Some("secret-key"));

    // Missing API key -> 401
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Bearer token -> 200 `/v1/models`
    let models_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(models_resp.status(), StatusCode::OK);
    let models_json: Value =
        serde_json::from_slice(&models_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let live_count = models_json["data"].as_array().unwrap().len();
    assert!(live_count > 0);
    let carbon_card = models_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "gemini-4-carbon-high")
        .expect("gemini-4-carbon-high in /v1/models");
    assert_eq!(carbon_card["context_window"], 500_000);
    assert_eq!(carbon_card["auto_compact_token_limit"], 425_000);
    assert_eq!(
        carbon_card["description"],
        "500k ctx · Antigravity ACP (gemini-4-carbon-high)"
    );
    assert_eq!(
        carbon_card["chat"]["modalities"]["input"],
        serde_json::json!(["text", "image"])
    );
    assert_eq!(
        carbon_card["chat"]["modalities"]["output"],
        serde_json::json!(["text"])
    );

    // Bearer token -> 200 `/v1/codex-models` full Codex picker catalog replacement
    let codex_catalog_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/codex-models?default_model=claude-sonnet-5-5-high")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(codex_catalog_resp.status(), StatusCode::OK);
    let codex_catalog_json: Value = serde_json::from_slice(
        &codex_catalog_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let codex_models = codex_catalog_json["models"].as_array().unwrap();
    assert_eq!(codex_models.len(), live_count);
    assert_eq!(codex_models[0]["slug"], "claude-sonnet-5-5-high");
    assert_eq!(codex_models[0]["priority"], 0);
    assert_eq!(codex_models[0]["visibility"], "list");
    assert_eq!(codex_models[0]["shell_type"], "shell_command");
    assert_eq!(codex_models[0]["default_reasoning_level"], "high");
    assert_eq!(codex_models[0]["apply_patch_tool_type"], "freeform");
    assert_eq!(codex_models[0]["context_window"], 200_000);
    assert_eq!(codex_models[0]["truncation_policy"]["limit"], 40_000);
    let codex_carbon = codex_models
        .iter()
        .find(|m| m["slug"] == "gemini-4-carbon-high")
        .expect("gemini-4-carbon-high in /v1/codex-models");
    assert_eq!(codex_carbon["context_window"], 500_000);
    assert_eq!(codex_carbon["max_context_window"], 500_000);
    assert_eq!(codex_carbon["auto_compact_token_limit"], 425_000);
    assert_eq!(codex_carbon["truncation_policy"]["limit"], 80_000);

    // `x-api-key` -> 200 `/v1/messages/count_tokens`
    let count_req = json!({
        "model": "claude-opus-4-6",
        "messages": [
            { "role": "user", "content": "Hello Liftgate!" },
            {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_1",
                    "content": [{
                        "type": "image",
                        "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" }
                    }]
                }]
            }
        ]
    });
    let count_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages/count_tokens")
                .header("x-api-key", "secret-key")
                .header("content-type", "application/json")
                .body(Body::from(count_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(count_resp.status(), StatusCode::OK);
    let count_json: Value =
        serde_json::from_slice(&count_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(count_json["input_tokens"].as_u64().unwrap() >= 256);
    assert!(count_json["input_tokens"].as_u64().unwrap() > 0);
}

#[tokio::test(start_paused = true)]
async fn sse_client_drop_cancels_upstream_session() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::HangForever]));
    let app = test_app(Arc::clone(&backend), 120);

    let req = json!({
        "model": "claude-sonnet-5-5-high",
        "stream": true,
        "messages": [{ "role": "user", "content": "start streaming and disconnect" }]
    });

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Dropping the SSE response body drops `ReceiverStream`, closing `sse_rx`, which
    // immediately wakes `sse_tx.closed()` -> drops `ActiveTurnStream` (`DropGuard`) ->
    // cancels `run_turn_pipeline` -> drops `SessionLeaseGuard` -> aborts session without waiting for timeout!
    drop(resp);
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    assert_eq!(backend.aborted_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn openai_chat_completions_streaming_and_nonstreaming_tool_calls_work() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec!["Inspecting Cargo manifest.".to_owned()],
            chunks_template: vec![
                "Checking file.\n<agy_tool_call_{NONCE}>".to_owned(),
                "{\"name\":\"read_file\",\"arguments\":{\"path\":\"Cargo.toml\"}}</agy_tool_call_{NONCE}>"
                    .to_owned(),
            ],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["The package name is demo.".to_owned()],
        },
    ]));
    let app = test_app(Arc::clone(&backend), 30);

    // Turn 1: Non-streaming Chat Completions with tool call
    let req1 = json!({
        "model": "gpt-5-codex",
        "reasoning_effort": "high",
        "stream": false,
        "tools": [
            {
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
                }
            }
        ],
        "messages": [
            { "role": "system", "content": "Be terse." },
            { "role": "user", "content": "Read Cargo.toml" }
        ]
    });
    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(req1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: Value =
        serde_json::from_slice(&resp1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body1["object"], "chat.completion");
    assert!(body1["id"].as_str().unwrap().starts_with("chatcmpl_"));
    assert_eq!(body1["choices"][0]["finish_reason"], "tool_calls");
    let tool_call = &body1["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(tool_call["function"]["name"], "read_file");
    assert_eq!(
        body1["choices"][0]["message"]["reasoning_content"],
        "Inspecting Cargo manifest."
    );
    let call_id = tool_call["id"].as_str().unwrap().to_owned();

    // Turn 2: Streaming Chat Completions with tool result and `stream_options.include_usage`
    let req2 = json!({
        "model": "gpt-5-codex",
        "stream": true,
        "stream_options": { "include_usage": true },
        "messages": [
            { "role": "system", "content": "Be terse." },
            { "role": "user", "content": "Read Cargo.toml" },
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {
                        "id": call_id.clone(),
                        "type": "function",
                        "function": { "name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}" }
                    }
                ]
            },
            { "role": "tool", "tool_call_id": call_id, "content": "[package]\nname = \"demo\"" }
        ]
    });
    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(req2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let raw_sse = String::from_utf8(
        resp2
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(raw_sse.contains("data: [DONE]"));
    let data_frames: Vec<Value> = raw_sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|payload| *payload != "[DONE]")
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect();
    assert!(
        data_frames
            .iter()
            .any(|f| f["choices"][0]["delta"]["role"] == "assistant")
    );
    let joined_text: String = data_frames
        .iter()
        .filter_map(|f| f["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(joined_text, "The package name is demo.");
    assert!(
        data_frames
            .iter()
            .any(|f| f["choices"][0]["finish_reason"] == "stop")
    );
    assert!(data_frames.iter().any(|f| f["usage"].is_object()));
}

#[tokio::test]
async fn openai_responses_websocket_streams_turns_and_rejects_unauthenticated() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};

    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Hello over WebSocket!".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Continued on same session.".to_owned()],
        },
    ]));
    let app = test_app_with_key(Arc::clone(&backend), 30, Some("ws-secret"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        liftgate_server::routes::serve_router(listener, app, async move {
            let _ = shutdown_rx.await;
        })
        .await
        .unwrap();
    });

    // Unauthenticated WebSocket upgrade must be rejected before upgrading.
    let unauth_err = connect_async(format!("ws://{addr}/v1/responses"))
        .await
        .expect_err("unauthenticated WS connection must fail");
    assert!(unauth_err.to_string().contains("401"));

    // Authenticated WebSocket upgrade streams `response.create` events and reuses session.
    let mut ws_req = format!("ws://{addr}/v1/responses")
        .into_client_request()
        .unwrap();
    ws_req.headers_mut().insert(
        "authorization",
        axum::http::HeaderValue::from_static("Bearer ws-secret"),
    );
    let (mut ws_stream, _) = connect_async(ws_req).await.unwrap();

    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            json!({
                "type": "response.create",
                "model": "gpt-5-codex",
                "input": "Say hello"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    let mut events = Vec::new();
    let mut resp_id = None;
    while let Some(Ok(frame)) = ws_stream.next().await {
        if let tokio_tungstenite::tungstenite::Message::Text(txt) = frame {
            let parsed: Value = serde_json::from_str(&txt).unwrap();
            let ev_type = parsed["type"].as_str().unwrap_or_default().to_owned();
            events.push(ev_type.clone());
            if ev_type == "response.completed" {
                resp_id = parsed["response"]["id"].as_str().map(str::to_owned);
                assert_eq!(
                    parsed["response"]["output"][0]["content"][0]["text"],
                    "Hello over WebSocket!"
                );
                break;
            }
        }
    }
    assert!(events.contains(&"response.created".to_owned()));
    assert!(events.contains(&"response.output_text.delta".to_owned()));
    assert!(events.contains(&"response.completed".to_owned()));

    let first_resp_id = resp_id.expect("first WebSocket turn should emit response.id");
    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            json!({
                "type": "response.create",
                "model": "gpt-5-codex",
                "previous_response_id": first_resp_id,
                "input": "Follow up"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    while let Some(Ok(frame)) = ws_stream.next().await {
        if let tokio_tungstenite::tungstenite::Message::Text(txt) = frame {
            let parsed: Value = serde_json::from_str(&txt).unwrap();
            if parsed["type"] == "response.completed" {
                assert_eq!(
                    parsed["response"]["output"][0]["content"][0]["text"],
                    "Continued on same session."
                );
                break;
            }
        }
    }
    assert_eq!(backend.next_session_num.load(Ordering::SeqCst), 2);

    let _ = ws_stream.close(None).await;
    let _ = shutdown_tx.send(());
    let _ = server_task.await;
}
