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

    let spills = TestDir::new().unwrap();
    let mut state = test_state(Arc::clone(&backend), 30, None);
    state.config.spill_dir = Some(spills.0.clone());
    let app = build_router(state.clone());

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
    assert!(fn_item.get("encrypted_function_args").is_none());
    let call_id = fn_item["call_id"].as_str().unwrap().to_owned();

    // Turn 2: Continuation via `previous_response_id` must reuse `sess_1`!
    let output = format!(
        "{}Finished dev profile",
        "running build step\n".repeat(11_000)
    );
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
                "output": output
            }
        ]
    });

    let resp2 = app
        .clone()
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
    let records = state.telemetry.tool_calls(None).records;
    let shell = records.iter().find(|r| r.call_id == call_id).unwrap();
    assert!(shell.output_spilled);
    assert!(
        shell
            .forwarded_output_bytes
            .is_some_and(|n| n < output.len())
    );
    assert_eq!(
        state
            .telemetry
            .elastic_io_snapshot()
            .tool_result_spills_created,
        1
    );
    {
        let prompts = backend.recorded_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0].session_id, "sess_1");
        assert_eq!(prompts[1].session_id, "sess_1");
        assert!(prompts[1].text_joined.contains("Finished dev profile"));
        assert!(prompts[1].text_joined.contains("build_status"));
        assert!(!prompts[1].text_joined.contains("Run cargo check"));
    }

    // A cold replay of the same result spends the archive budget. It must
    // not overwrite the earlier live excerpt or inflate the live file count.
    let replay = json!({
        "model": "gpt-5-codex",
        "input": [
            {"role":"user","content":"Review an earlier build"},
            {"type":"function_call","call_id":call_id,"name":"shell","arguments":"{}"},
            {"type":"function_call_output","call_id":call_id,"output":output},
            {"role":"assistant","content":"Build complete"},
            {"role":"user","content":"Summarize the build"}
        ]
    });
    let resp = app
        .oneshot(
            Request::post("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(replay.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.into_body().collect().await.unwrap();
    let io = state.telemetry.elastic_io_snapshot();
    assert_eq!(io.tool_result_spills_created, 1);
    assert!(io.history_spills_created > 0);
    let after = state.telemetry.tool_calls(None);
    assert_eq!(
        after
            .records
            .iter()
            .find(|r| r.call_id == call_id)
            .unwrap()
            .forwarded_output_bytes,
        shell.forwarded_output_bytes
    );
}

#[tokio::test(start_paused = true)]
async fn codex_collaboration_delivers_mail_and_marks_plaintext_calls() {
    let cases = [
        ("spawn_agent", true),
        ("send_message", false),
        ("followup_task", true),
    ];
    let backend = Arc::new(MockAcpBackend::new(
        cases.iter().map(|(action, _)| MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![format!(
                r#"<agy_tool_call_{{NONCE}}>{{"name":"collaboration.{action}","arguments":{{"message":"reply"}}}}</agy_tool_call_{{NONCE}}>"#
            )],
        }).collect(),
    ));
    let app = test_app(Arc::clone(&backend), 30);
    for (action, stream) in cases {
        let body = json!({
            "model": "gpt-5-codex",
            "stream": stream,
            "input": [
                {"type":"function_call_output", "namespace":"codex_app", "name":"send_message_to_thread",
                    "output":"<codex_delegation><source_thread_id>sender</source_thread_id><input>check the build</input></codex_delegation>"},
                {"type":"agent_message", "author":"/root", "recipient":"/root/build", "content":[
                    {"type":"input_text","text":"partial-instruction"},
                    {"type":"encrypted_content","encrypted_content":"opaque-history"}
                ]},
                {"type":"agent_message", "author":"/root", "recipient":"/root/build", "content":[
                    {"type":"input_text", "text":"NEW_TASK"},
                    {"type":"input_text", "text":format!("send a {action} reply")}
                ]}
            ],
            "tools": [{"type":"namespace","name":"collaboration","tools":[
                {"type":"function","name":action,"parameters":{"type":"object","properties":{"message":{"type":"string"}}}}
            ]}]
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/responses")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let check = |item: &Value| {
            assert_eq!(item["type"], "function_call");
            assert_eq!(item["namespace"], "collaboration");
            assert_eq!(item["name"], action);
            assert_eq!(item["encrypted_function_args"], json!([]));
        };
        if stream {
            let mut checked = Vec::new();
            for (ty, event) in mcp_protocol::parse_sse_events(&bytes) {
                match ty.as_str() {
                    "response.output_item.added" | "response.output_item.done"
                        if event["item"]["type"] == "function_call" =>
                    {
                        check(&event["item"])
                    }
                    "response.completed" => check(&event["response"]["output"][0]),
                    _ => continue,
                }
                checked.push(ty);
            }
            assert_eq!(
                checked,
                [
                    "response.output_item.added",
                    "response.output_item.done",
                    "response.completed"
                ]
            );
        } else {
            let response: Value = serde_json::from_slice(&bytes).unwrap();
            check(&response["output"][0]);
        }
        let prompts = backend.recorded_prompts.lock().unwrap();
        let prompt = &prompts.last().unwrap().text_joined;
        assert!(prompt.contains("check the build"));
        assert!(prompt.contains(r#"author="/root" recipient="/root/build""#));
        assert!(prompt.contains(&format!("send a {action} reply")));
        assert!(!prompt.contains("opaque-history"));
        assert!(!prompt.contains("partial-instruction"));
    }
}

#[test]
fn responses_routing_keeps_spawned_threads_out_of_the_parent_session() {
    use liftgate_server::provider_runtime::TurnKeys;
    use liftgate_types::openai::CreateResponseRequest;

    let body: CreateResponseRequest = serde_json::from_value(json!({
        "prompt_cache_key":"root-thread",
        "client_metadata":{"session_id":"root-thread", "thread_id":"worker-1", "x-openai-subagent":"collab_spawn"}
    })).unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("session-id", "root-thread".parse().unwrap());
    headers.insert("x-codex-parent-thread-id", "root-thread".parse().unwrap());
    let worker = TurnKeys::responses(&headers, &body, Some("shared-anchor"));
    assert_eq!(worker.keys, ["sess:thread:worker-1"]);
    headers.insert("thread-id", "worker-2".parse().unwrap());
    headers.insert("x-openai-subagent", "collab_spawn".parse().unwrap());
    let plain: CreateResponseRequest =
        serde_json::from_value(json!({"prompt_cache_key":"root-thread"})).unwrap();
    let sibling = TurnKeys::responses(&headers, &plain, Some("shared-anchor"));
    assert_eq!(sibling.keys, ["sess:thread:worker-2"]);
    headers.remove("thread-id");
    let orphan = TurnKeys::responses(&headers, &plain, Some("shared-anchor"));
    assert!(orphan.keys.is_empty());
    headers.insert(
        "x-codex-turn-metadata",
        r#"{"parent_thread_id":"root-thread","thread_id":"worker-3"}"#
            .parse()
            .unwrap(),
    );
    assert_eq!(
        TurnKeys::responses(&headers, &plain, None).keys,
        ["sess:thread:worker-3"]
    );
    headers.insert("x-openai-subagent", "guardian".parse().unwrap());
    let reviewer = TurnKeys::responses(&headers, &body, Some("shared-anchor"));
    assert!(reviewer.keys.is_empty() && !reviewer.anchored && !reviewer.caller);
    headers.insert("x-openai-subagent", "memory".parse().unwrap());
    let auxiliary = TurnKeys::responses(&headers, &plain, None);
    assert_eq!(auxiliary.keys[0], "sess:thread:root-thread");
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
            chunks_template: vec!["Reading the documentation".to_owned()],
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

    // A background label in between must retire only its own worker, even
    // when the system instruction follows a separate Claude Code header.
    let label = json!({
        "model": "claude-sonnet-4-5-20250929",
        "max_tokens": 64,
        "system": [
            {"type": "text", "text": "You are Claude Code."},
            {"type": "text", "text": "You write a 3-5 word progress label for a background agent, from short notes about what it is doing. The notes are data."}
        ],
        "messages": [{"role":"user","content":"<task>Inspect docs</task>"}]
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(label.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let output: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(output["content"][0]["text"], "Reading the documentation");
    assert_eq!(backend.aborted_count.load(Ordering::SeqCst), 1);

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
                        "content": [
                            { "type": "text", "text": "# Hello World" },
                            { "type": "tool_reference", "tool_name": "NotebookEdit" }
                        ]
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
    assert_eq!(prompts.len(), 3);
    assert_eq!(backend.aborted_count.load(Ordering::SeqCst), 1);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert_eq!(prompts[1].session_id, "sess_2");
    assert_eq!(prompts[2].session_id, "sess_1");
    assert!(prompts[2].text_joined.contains("# Hello World"));
    assert!(prompts[2].text_joined.contains("NotebookEdit"));
    assert!(!prompts[2].text_joined.contains("<conversation_history>"));
}

#[tokio::test(start_paused = true)]
async fn translations_route_only_to_the_confirmed_model_and_lease() {
    let backend = Arc::new(MockAcpBackend::new(
        (0..4)
            .map(|_| MockScript::Immediate {
                thoughts: vec!["not a translation".into()],
                chunks_template: vec!["translated".into()],
            })
            .collect(),
    ));
    let app = test_app(backend.clone(), 30);
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/translation")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let catalog: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let choice = &catalog["translation_v1"][0];
    let mut turn = json!({
        "model":choice["preferred"],"revision":choice["revision"],
        "session":uuid::Uuid::new_v4().to_string(),"target":"english","text":"first private draft"
    });
    let send = |body: &Value| {
        app.clone().oneshot(
            Request::post("/p/agy/v1/translate")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    for (i, isolated) in [false, true, false, false].into_iter().enumerate() {
        turn["action"] = json!(uuid::Uuid::new_v4().to_string());
        turn["independent"] = json!(isolated);
        if i == 3 {
            turn["purpose"] = json!("summarize");
        }
        if i == 1 {
            turn["text"] = json!("a different draft");
            let mut stale = turn.clone();
            stale["revision"] = json!("old-account");
            assert_eq!(send(&stale).await.unwrap().status(), StatusCode::CONFLICT);
        }
        let response = send(&turn).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let events = String::from_utf8(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(events.contains("translated") && !events.contains("not a translation"));
        assert_eq!(events.contains(r#""reused":true"#), i == 2);
        assert_eq!(send(&turn).await.unwrap().status(), StatusCode::CONFLICT);
    }
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 4);
    assert_ne!(prompts[2].session_id, prompts[3].session_id);
    assert_ne!(prompts[0].session_id, prompts[1].session_id);
    assert_eq!(prompts[0].session_id, prompts[2].session_id);
    assert!(!prompts[2].text_joined.contains("first private draft"));
    assert!(
        backend
            .session_mcp_servers
            .lock()
            .unwrap()
            .iter()
            .all(|(_, servers)| servers.is_empty())
    );
}

#[tokio::test(start_paused = true)]
async fn models_count_tokens_and_api_key_enforcement() {
    let backend = Arc::new(MockAcpBackend::new(
        (0..3)
            .map(|_| MockScript::Immediate {
                thoughts: Vec::new(),
                chunks_template: vec!["ok".to_owned()],
            })
            .collect(),
    ));
    let app = test_app_with_key(Arc::clone(&backend), 30, Some("secret-key"));

    // A Codex discovery request is subject to the same API key check.
    for uri in [
        "/v1/models",
        "/v1/models?client_version=0.179.0",
        "/api/translation",
    ] {
        let unauth = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    }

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
    assert!(models_json.get("models").is_none());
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
    let discovery = app
        .clone()
        .oneshot(
            Request::get("/v1/models?client_version=0.179.0&default_model=claude-sonnet-5-5-high")
                .header("authorization", "Bearer secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(discovery.status(), StatusCode::OK);
    let discovery: Value =
        serde_json::from_slice(&discovery.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(discovery["object"], "list");
    assert_eq!(discovery["data"].as_array().unwrap().len(), live_count);
    assert_eq!(discovery["models"], codex_catalog_json["models"]);
    // A cold provider must still produce a scoped picker before Codex's
    // five-second deadline. An isolated login that has not started must
    // never advertise models cached on the default CLI account.
    use liftgate_server::{
        agy_instances::AgyBackendPool, provider_runtime::ProviderRuntimeRegistry,
    };
    use liftgate_types::provider::{ProviderId, ProviderRegistryConfig};
    let mut other = MockAcpBackend::new(Vec::new());
    other.catalog = vec![AvailableModel {
        model_id: "other-login-only".to_owned(),
        name: "Other login".to_owned(),
    }];
    let mut cold = test_state(Arc::new(other), 30, Some("secret-key"));
    let mut profiles = ProviderRegistryConfig::default();
    profiles.get_mut(&ProviderId::agy()).unwrap().data_dir = Some("isolated".into());
    cold.telemetry
        .set_provider_registry(Arc::new(ProviderRuntimeRegistry::in_memory(profiles, None)));
    cold.agy_backends = Arc::new(AgyBackendPool::with_factory(
        Arc::clone(&cold.backend),
        Arc::new(|_, dir, _| {
            assert!(dir.is_some());
            Box::pin(std::future::pending())
        }),
    ));
    let cold = build_router(cold);
    for path in ["/p/agy/v1/models", "/v1/codex-models"] {
        let request = Request::get(format!("{path}?client_version=0.179.0"))
            .header("authorization", "Bearer secret-key")
            .body(Body::empty())
            .unwrap();
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            cold.clone().oneshot(request),
        )
        .await
        .expect("Codex discovery deadline")
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(!body.to_string().contains("other-login-only"));
        assert!(body["models"].as_array().unwrap().iter().any(|m| {
            m["slug"].as_str().unwrap().starts_with("gemini-4-carbon") && m["visibility"] == "list"
        }));
    }

    // The second picker joins the first request's delayed ACP session.
    // It gets the account model at t=6s, two seconds into its own budget.
    let mut delayed = MockAcpBackend::new(Vec::new());
    delayed.slow_catalog_calls = Some(AtomicUsize::new(0));
    delayed.catalog = vec![AvailableModel {
        model_id: "only-after-login".to_owned(),
        name: "Account model".to_owned(),
    }];
    let delayed = Arc::new(delayed);
    let slow = test_app_with_key(Arc::clone(&delayed), 30, Some("secret-key"));
    for (path, visible) in [("models", false), ("codex-models", true)] {
        let request = Request::get(format!("/p/agy/v1/{path}?client_version=0.179.0"))
            .header("authorization", "Bearer secret-key")
            .body(Body::empty())
            .unwrap();
        let response = slow.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(
            body["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["slug"] == "only-after-login"),
            visible
        );
    }
    assert_eq!(
        delayed
            .slow_catalog_calls
            .as_ref()
            .unwrap()
            .load(Ordering::SeqCst),
        1
    );

    let codex_models = codex_catalog_json["models"].as_array().unwrap();
    let visible: Vec<_> = codex_models
        .iter()
        .filter(|m| m["visibility"] == "list")
        .collect();
    assert!(visible.len() < live_count);
    assert_eq!(
        codex_models[0]["slug"].as_str().unwrap().split('@').next(),
        Some("claude-sonnet-5-5")
    );
    let variant = codex_models
        .iter()
        .find(|m| m["slug"] == "gemini-4-hydrogen-low")
        .unwrap();
    assert_eq!(variant["visibility"], "hide");
    let family = visible
        .iter()
        .find(|m| m["slug"] == variant["liftgate_family"])
        .unwrap();
    assert!(!family["display_name"].as_str().unwrap().contains("(Low)"));
    assert_eq!(
        family["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["effort"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["low", "xhigh"]
    );
    assert_eq!(codex_models[0]["priority"], 0);
    assert_eq!(codex_models[0]["visibility"], "list");
    assert_eq!(codex_models[0]["shell_type"], "shell_command");
    assert_eq!(codex_models[0]["multi_agent_version"], "v2");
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

    // Exercise both directions of the picker, including a saved suffixed
    // thread selecting a higher effort on a later turn.
    for (model, effort, expected) in [
        (
            family["slug"].as_str().unwrap(),
            "low",
            "gemini-4-hydrogen-low",
        ),
        (
            family["slug"].as_str().unwrap(),
            "xhigh",
            "gemini-4-hydrogen-xhigh",
        ),
        ("gemini-4-hydrogen-low", "xhigh", "gemini-4-hydrogen-xhigh"),
    ] {
        let path = if model.ends_with("-low") {
            "/l/codex/launcher/p/agy/v1/responses"
        } else {
            "/l/codex/launcher/v1/responses"
        };
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("authorization", "Bearer secret-key")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "model":model, "reasoning":{"effort":effort}, "stream":false,
                            "input":format!("Make a report for {model} at {effort}"),
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["model"], expected, "{model} with {effort}");
        assert_eq!(
            backend
                .recorded_models
                .lock()
                .unwrap()
                .last()
                .map(String::as_str),
            Some(expected)
        );
    }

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
async fn snapshot_burst_preserves_clears_and_drains_the_final_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_resumable_sessions::ResumableSessionLedger;
    use liftgate_server::{scheduler::SnapshotWorker, telemetry::CacheTelemetryConfig};
    use std::{fs, time::Duration};

    let dir = TestDir::new()?;
    let sessions = dir.0.join("resumable-sessions.json");
    let cache = dir.0.join("cache-telemetry.json");
    let scripts = (0..4)
        .map(|_| MockScript::Immediate {
            thoughts: Vec::new(),
            chunks_template: vec!["ok".to_owned()],
        })
        .collect();
    let mut state = test_state(Arc::new(MockAcpBackend::new(scripts)), 30, None);
    let pool = Arc::new(SessionPool::with_resumable_store_path(
        state.config.limits,
        sessions.clone(),
    ));
    let hub = Arc::new(TelemetryHub::with_config(CacheTelemetryConfig {
        persist_path: Some(cache.clone()),
        capture_request_details: false,
        ..Default::default()
    }));
    state.pool = Arc::clone(&pool);
    state.telemetry = Arc::clone(&hub);
    let worker = SnapshotWorker::start(Arc::clone(&pool), Arc::clone(&hub), Duration::from_secs(5))
        .ok_or("batching disabled")?;
    let router = build_router(state);
    for turn in 0..4 {
        let body = json!({
            "model":"gemini-4-carbon-high",
            "messages":[{"role":"user","content":format!("Isolated request {turn}")}]
        });
        let response = router
            .clone()
            .oneshot(
                Request::post("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body().collect().await?;
        if turn == 1 {
            pool.retain_resumable_providers(|_| false);
            hub.clear_low_cache_hits(true);
            pool.flush_resumable_sessions().await;
            assert!(ResumableSessionLedger::open(sessions.clone())?.is_empty());
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(&cache)?)?["evaluated_turns"],
                0
            );
        }
    }
    worker.shutdown().await;
    pool.flush_resumable_sessions().await;
    assert_eq!(ResumableSessionLedger::open(sessions)?.len(), 2);
    let after: Value = serde_json::from_slice(&fs::read(&cache)?)?;
    assert_eq!(after["evaluated_turns"], 2);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn openai_responses_sse_xml_tools_only_recover_complete_objects_at_clean_eof()
-> Result<(), Box<dyn std::error::Error>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Expected {
        Recovered,
        RecoveredStateless,
        Duplicate,
        HiddenTail,
        Cancelled,
        StaleNonce,
        UpstreamError,
        OpenItem,
        Rejected,
    }
    use Expected::*;
    let first = r#"<agy_tool_call_{NONCE}>{"name":"shell","arguments":{"cmd":"cargo check","env":{"a":1,"b":2}}}</agy_tool_call_{NONCE}>"#;
    let request = json!({
        "model": "gpt-5-codex", "stream": true, "input": "Check the workspace.",
        "tools": [
            {"type":"function","name":"shell","parameters":{"type":"object"}},
            {"type":"function","name":"read_file","parameters":{"type":"object"}},
            {"type":"custom","name":"exec","format":{"type":"text"}},
            {"type":"custom","name":"apply_patch","format":{"type":"text"}}
        ]
    });
    // Each row is the tail of an actual ACP stream, after the opening tag.
    for (earlier, tail, expected) in [
        (
            "",
            r#"{"name":"read_file","arguments":{"limit":10,"query":"第一章 } \"一家子\""}"#,
            Recovered,
        ),
        (
            "",
            r#"{"name":"read_file","arguments":{"limit":10,"query":"第一章 } \"一家子\""}}"#,
            Recovered,
        ),
        (
            "",
            r#"{"name":"read_file","input":{"limit":10,"query":"第一章 } \"一家子\""}</agy_tool_call_{NONCE}>"#,
            RecoveredStateless,
        ),
        (
            first,
            r#"{"name":"shell","arguments":{ "env":{"b":2,"a":1},"cmd": "cargo check" }}</agy_tool_call_{NONCE}>"#,
            Duplicate,
        ),
        // A second invocation of the same tool stays buffered until deduplication.
        (
            first,
            r#"{"name":"shell","arguments":{"cmd":"cargo test""#,
            HiddenTail,
        ),
        (
            first,
            r#"{"name":"read_file","arguments":{"path":"Cargo.toml""#,
            OpenItem,
        ),
        (
            first,
            r#"{"name":"shell","arguments":{"cmd":"cargo test"}"#,
            Cancelled,
        ),
        (
            first,
            r#"{"name":"shell","arguments":{"cmd":"cargo test""#,
            UpstreamError,
        ),
        (
            first,
            r#"{"name":"shell","arguments":{"cmd":}}</agy_tool_call_{NONCE}>"#,
            Rejected,
        ),
        (
            "",
            r#"{"name":"shell","arguments":{"cmd":"cargo te"#,
            Rejected,
        ),
        (
            "",
            r#"{"name":"read_file","arguments":{"limit":1"#,
            Rejected,
        ),
        ("", r#"{"name":"read_file"}"#, Rejected),
        (
            "",
            r#"call_stale>{"name":"shell","arguments":{"cmd":"PRIVATE"}}</agy_tool_call_stale>"#,
            StaleNonce,
        ),
        (
            "",
            r#"{"name":"read_file","arguments":{"a":[{"x":1,"x":2}]}"#,
            Rejected,
        ),
        (
            "",
            r#"{"name":"read_file","arguments":{},"input":{}}"#,
            Rejected,
        ),
        (
            "",
            r#"{"name":"unknown","arguments":{}}</agy_tool_call_{NONCE}>"#,
            Rejected,
        ),
        (
            "",
            r#"{"name":"exec","input":"const rows = await tools.read_file(\"a"#,
            Rejected,
        ),
        ("", "exec\ntext('looks complete')", Rejected),
        (
            "",
            "apply_patch\n*** Begin Patch\n*** Delete File: a\n*** End Patch",
            Rejected,
        ),
    ] {
        let mut backend = MockAcpBackend::new(vec![MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![
                earlier.to_owned(),
                if expected == StaleNonce {
                    "<agy_tool_"
                } else {
                    "<agy_tool_call_{NONCE}>"
                }
                .to_owned(),
                tail.to_owned(),
            ],
        }]);
        if expected == Cancelled {
            backend.immediate_result.stop_reason = "cancelled".to_owned();
        } else if expected == UpstreamError {
            backend.immediate_result.error = Some(serde_json::value::to_raw_value(
                &json!({"message":"upstream error"}),
            )?);
        }
        let backend = Arc::new(backend);
        let state = test_state(Arc::clone(&backend), 30, None);
        let stateless = expected == RecoveredStateless;
        let recovered = matches!(expected, Recovered | RecoveredStateless);
        let mut body = request.clone();
        body["store"] = json!(!stateless);
        let disabled = expected == Duplicate;
        state
            .config
            .mcp_tool_bridge
            .store(!disabled, Ordering::Relaxed);
        let pool = Arc::clone(&state.pool);
        let telemetry = Arc::clone(&state.telemetry);
        let app = build_router(state);
        let response = app
            .clone()
            .oneshot(
                Request::post("/v1/responses")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let events =
            mcp_protocol::parse_sse_events(&response.into_body().collect().await?.to_bytes());
        let items = |kind: &str| {
            events
                .iter()
                .filter(|(ty, _)| ty == kind)
                .map(|(_, event)| &event["item"])
                .collect::<Vec<_>>()
        };
        let added = items("response.output_item.added");
        let done = items("response.output_item.done");
        let fails = matches!(
            expected,
            OpenItem | Rejected | Cancelled | UpstreamError | StaleNonce
        );
        if expected == StaleNonce {
            assert!(
                events
                    .iter()
                    .all(|(_, event)| !event.to_string().contains("PRIVATE"))
            );
        }
        assert_eq!(
            items("response.failed").len(),
            usize::from(fails),
            "{tail}: {events:?}"
        );
        assert_eq!(
            items("response.completed").len(),
            usize::from(!fails),
            "{tail}: {events:?}"
        );
        if !earlier.is_empty() {
            assert_eq!(done.len(), 1, "{tail}: {events:?}");
            assert_eq!(done[0]["name"], "shell");
        } else if recovered {
            assert_eq!(done.len(), 1, "{tail}: {events:?}");
            assert_eq!(done[0]["name"], "read_file");
            let args: Value = serde_json::from_str(done[0]["arguments"].as_str().unwrap())?;
            assert_eq!(args, json!({"limit":10,"query":"第一章 } \"一家子\""}));
        } else {
            assert!(done.is_empty(), "{tail}: {events:?}");
        }
        if expected == OpenItem {
            assert_eq!(added[1]["name"], "read_file");
        } else if !fails {
            assert_eq!(added.len(), 1, "{tail}: {events:?}");
            let (_, completed) = events
                .iter()
                .find(|(ty, _)| ty == "response.completed")
                .unwrap();
            assert_eq!(completed["response"]["output"].as_array().unwrap().len(), 1);
        }
        let snapshot = app
            .clone()
            .oneshot(Request::get("/api/telemetry/snapshot").body(Body::empty())?)
            .await?;
        let snapshot: Value =
            serde_json::from_slice(&snapshot.into_body().collect().await?.to_bytes())?;
        let task = &snapshot["recent_tasks"][0];
        let reason = if disabled {
            "mcp_disabled"
        } else {
            "listener_unavailable"
        };
        assert_eq!(
            task["tool_transport"],
            json!({"kind":"xml_fallback","reason":reason}),
            "{tail}"
        );
        let counts = &task["xml_fallback"];
        assert_eq!(counts["turns"], 1);
        assert_eq!(
            counts["recovered_envelopes"],
            u64::from(recovered),
            "{tail}"
        );
        assert_eq!(
            counts["duplicates"],
            u64::from(expected == Duplicate),
            "{tail}"
        );
        assert_eq!(
            counts["dropped_tails"],
            u64::from(expected == HiddenTail),
            "{tail}"
        );
        assert_eq!(counts["aborts"], u64::from(fails), "{tail}");

        if recovered || expected == HiddenTail {
            assert_eq!(pool.snapshot().idle_cached_sessions, 0);
            let response_id = task["task_id"].as_str().unwrap();
            let stored = pool.get_response_json(response_id);
            let conversations = telemetry.provider_registry().responses().retained_bytes();
            let output = json!({"type":"function_call_output", "call_id":done[0]["call_id"],
                    "output":"checked in the client"});
            let mut follow_up =
                json!({"model":request["model"], "tools":request["tools"], "stream":false});
            if stateless {
                assert!(stored.is_none());
                assert_eq!(conversations, 0);
                follow_up["input"] = json!([
                    {"role":"user","content":request["input"]}, done[0], output
                ]);
            } else {
                // A stateful client sends only the tool result. The stored response does not
                // show it the conversation that the gateway keeps for that.
                let stored = stored.unwrap();
                assert!(conversations > 0);
                assert!(!String::from_utf8_lossy(&stored).contains("Check the workspace."));
                follow_up["previous_response_id"] = json!(response_id);
                follow_up["input"] = json!([output]);
            }
            let response = app
                .oneshot(
                    Request::post("/v1/responses")
                        .header("content-type", "application/json")
                        .body(Body::from(follow_up.to_string()))?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            response.into_body().collect().await?;
            let prompts = backend.recorded_prompts.lock().unwrap();
            assert_eq!(prompts.len(), 2);
            assert_ne!(prompts[0].session_id, prompts[1].session_id);
            let prompt = &prompts[1].text_joined;
            assert!(
                prompt.matches("Check the workspace.").count() == 1
                    && prompt.contains("checked in the client"),
                "{prompt}"
            );
            assert!(
                prompt.contains(if recovered {
                    "第一章"
                } else {
                    "cargo check"
                }),
                "{prompt}"
            );
            assert!(!prompt.contains("cargo test"), "{prompt}");
            assert_eq!(pool.snapshot().total_sessions_created, 2);
        }
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_creates_close_late_sessions_and_let_the_worker_park() {
    use liftgate_server::acp_client::{LiveAcpClient, LiveAcpConfig};
    use liftgate_types::config::SessionId;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let dir = TestDir::new().unwrap();
    let peer = dir.0.join("peer.py");
    let listener = tokio::net::UnixListener::bind(dir.0.join("events")).unwrap();
    std::fs::write(
        &peer,
        r#"#!/usr/bin/env python3
import json, socket, sys
events = socket.socket(socket.AF_UNIX)
events.connect("events")
def event(name):
    events.sendall((name + "\n").encode())
def answer(mid, **result):
    print(json.dumps(dict(jsonrpc="2.0", id=mid, result=result)), flush=True)
creates = []
held = None
for line in sys.stdin:
    call = json.loads(line)
    method = call["method"]
    mid = call.get("id")
    if method == "initialize":
        answer(mid, protocolVersion=1)
    elif method == "session/new":
        creates.append(mid)
        if len(creates) < 3:
            event("new")
        else:
            # The first create never gets an answer. The second one gets it while a close is
            # under way and another one fills the queue.
            answer(creates[1], sessionId="abandoned")
            answer(mid, sessionId="live")
            answer(held)
    elif method == "session/close":
        event(call["params"]["sessionId"])
        if call["params"]["sessionId"] == "held":
            held = mid
        else:
            answer(mid)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&peer, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Two cancelled creates are more than a queue of one remembers. Neither may hold up the third.
    let limits = GatewayLimits::try_new(16 * 1024 * 1024, 12 * 1024 * 1024, 1, 16, 64, 30).unwrap();
    let client = Arc::new(LiveAcpClient::standby(LiveAcpConfig {
        binary_path: peer,
        extra_args: vec![],
        client_workspace: false,
        session_cwd: dir.0.clone(),
        spill_dir: None,
        limits,
        agy_proxy: None,
        auto_update_enabled: false,
        home: None,
        folder: None,
    }));
    let run = async {
        let mut events = tokio::select! {
            result = client.create_session("") => panic!("unexpected early result: {result:?}"),
            ready = async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut events = BufReader::new(stream).lines();
                assert_eq!(events.next_line().await.unwrap().as_deref(), Some("new"));
                events
            } => ready,
        };
        tokio::select! {
            result = client.create_session("") => panic!("unexpected early result: {result:?}"),
            sent = events.next_line() => assert_eq!(sent.unwrap().as_deref(), Some("new")),
        }
        client.abort_session_nonblocking(&SessionId::try_new("held").unwrap());
        assert_eq!(events.next_line().await.unwrap().as_deref(), Some("held"));
        client.abort_session_nonblocking(&SessionId::try_new("queued").unwrap());

        let live = client.create_session("").await.unwrap();
        assert_eq!(live.session_id.as_str(), "live");
        let mut closed = [
            events.next_line().await.unwrap().unwrap(),
            events.next_line().await.unwrap().unwrap(),
        ];
        closed.sort();
        assert_eq!(closed, ["abandoned", "queued"]);
        client.close_session(&live.session_id).await.unwrap();
        assert_eq!(events.next_line().await.unwrap().as_deref(), Some("live"));
        // The unanswered create is nobody's work, so the idle process can go.
        assert_eq!(client.active_activity_counts(), (0, 0));
        client.park_if_idle(|| {}).await;
        assert!(client.process_telemetry("", "").standby);
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(15), run).await;
    client.shutdown().await;
    result.expect("a cancelled create held up the worker or was never closed");
}

/// The conversations of an account share one `agy`. When another process takes the new ones, each
/// open conversation stays until it has to move, and then goes on without an error.
#[cfg(unix)]
#[tokio::test]
async fn conversations_share_a_process_and_go_on_without_it() {
    use crate::mcp_protocol::test_state_with_mcp;
    use liftgate_server::acp_client::{LiveAcpClient, LiveAcpConfig};
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let dir = TestDir::new().unwrap();
    let program = dir.0.join("agy");
    let install = |version: &str| {
        let source = r#"#!/usr/bin/env python3
import json, os, socket, sys
# Open as long as this process runs.
events = socket.socket(socket.AF_UNIX)
events.connect("events")
events.sendall(f"{os.getpid()}\n".encode())
opened = 0
prompted = set()
slow = "slow" in open(__file__).readlines()[-1]
for line in sys.stdin:
    call = json.loads(line)
    result = {}
    if call["method"] == "initialize":
        result = {"protocolVersion": 1}
    elif call["method"] == "session/new":
        opened += 1
        models = {"availableModels": [{"modelId": "gemini-4-carbon-high", "name": "Model"}]}
        result = {"sessionId": f"{os.getpid()}-{opened}", "models": models}
    elif call["method"] == "session/prompt":
        session = call["params"]["sessionId"]
        prompted.add(session)
        update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": session}}
        params = {"sessionId": session, "update": update}
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": params}), flush=True)
        result = {"stopReason": "end_turn"}
    elif call["method"] == "session/close" and slow and call["params"]["sessionId"] in prompted:
        # Until the gateway ends this process.
        sys.stdin.read()
        sys.exit()
    if "id" in call:
        print(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": result}), flush=True)
"#;
        std::fs::write(&program, format!("{source}# {version}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    install("slow");
    let listener = tokio::net::UnixListener::bind(dir.0.join("events")).unwrap();
    let started = async || {
        let (stream, _) = listener.accept().await.unwrap();
        let mut life = BufReader::new(stream).lines();
        let pid = life.next_line().await.unwrap().unwrap();
        (pid, life)
    };
    let client = Arc::new(LiveAcpClient::standby(LiveAcpConfig {
        binary_path: program.clone(),
        extra_args: vec![],
        client_workspace: false,
        session_cwd: dir.0.clone(),
        spill_dir: None,
        limits: GatewayLimits::default(),
        agy_proxy: None,
        auto_update_enabled: false,
        home: None,
        folder: None,
    }));
    let state = test_state_with_mcp(Arc::new(Arc::clone(&client)), 30, None).await;
    let app = build_router(state);
    // Each conversation is its messages so far. The answer names the session and its process.
    let say = async |talk: &mut Vec<Value>, text: &str| {
        talk.push(json!({"role": "user", "content": text}));
        let body = json!({"model": "gemini-4-carbon-high", "messages": talk});
        let request = Request::post("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&body).unwrap();
        let message = answer["choices"][0]["message"].clone();
        let Some(session) = message["content"].as_str().map(str::to_owned) else {
            panic!("no answer: {answer}");
        };
        talk.push(message);
        session
    };
    let is_in = |session: &str, process: &str| session.split('-').next() == Some(process);
    let run = async {
        let (mut red, mut blue, mut green) = (vec![], vec![], vec![]);
        let in_red = say(&mut red, "red").await;
        let (first, mut first_life) = started().await;
        let in_blue = say(&mut blue, "blue").await;
        assert!(is_in(&in_red, &first) && is_in(&in_blue, &first));
        assert_ne!(in_red, in_blue);

        // An update takes only the new conversations to another process.
        install("quick");
        let in_green = say(&mut green, "green").await;
        let (second, _second_life) = started().await;
        assert!(is_in(&in_green, &second));
        assert_eq!(say(&mut red, "and red").await, in_red);

        // A process that died costs no answer.
        let killed = std::process::Command::new("kill")
            .args(["-9", &second])
            .status();
        assert!(killed.unwrap().success());
        while !client.needs_worker() {
            tokio::task::yield_now().await;
        }
        let in_green = say(&mut green, "and green").await;
        let (third, mut third_life) = started().await;
        assert!(is_in(&in_green, &third));

        // Nothing goes on with the previous account, and its processes end by themselves.
        client.sign_in_changed();
        let in_red = say(&mut red, "red again").await;
        let (fourth, _fourth_life) = started().await;
        assert!(is_in(&in_red, &fourth));
        let in_green = say(&mut green, "green again").await;
        assert!(is_in(&in_green, &fourth));
        assert_eq!(third_life.next_line().await.unwrap(), None);

        // The first one is slow to close its sessions. A stop waits until it has gone.
        client.shutdown().await;
        let first_runs = std::process::Command::new("kill")
            .args(["-0", &first])
            .status();
        assert!(!first_runs.unwrap().success());
        assert_eq!(first_life.next_line().await.unwrap(), None);
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), run).await;
    client.shutdown().await;
    result.expect("a conversation or a process did not go on as it should");
}
