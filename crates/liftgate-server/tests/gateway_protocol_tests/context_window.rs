use super::*;

#[tokio::test]
async fn title_model_change_applies_to_the_next_request_on_the_same_gateway() {
    let backend = Arc::new(MockAcpBackend::new(
        (0..2)
            .map(|_| MockScript::Immediate {
                thoughts: vec![],
                chunks_template: vec!["Compile report".to_owned()],
            })
            .collect(),
    ));
    let path = std::env::temp_dir().join(format!("liftgate-title-{}", uuid::Uuid::new_v4()));
    let mut state = test_state(Arc::clone(&backend), 30, None);
    state.config.title_model_file = Some(path.clone());
    let app = build_router(state);
    for (uri, request) in [
        (
            "/v1/responses",
            json!({
                "model": "gemini-4-carbon-high",
                "input": "Generate a concise, single-line task title for compiling a report."
            }),
        ),
        (
            "/v1/messages",
            json!({
                "model": "gemini-4-carbon-high", "max_tokens": 32,
                "system": "Return isNewTopic and a short title.",
                "messages": [{"role": "user", "content": "Compile a report."}]
            }),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(request.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        if uri == "/v1/responses" {
            std::fs::write(&path, "gemini-4-carbon-medium").unwrap();
        }
    }
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        backend.recorded_models.lock().unwrap().as_slice(),
        ["gemini-4-hydrogen-low", "gemini-4-carbon-medium"]
    );
}

#[tokio::test]
async fn context_policy_bounds_single_turn_inputs_and_maps_upstream_overflow_to_wire_contracts() {
    let multiline_200k: String = (1..=4_000)
        .map(|i| format!("LINE {i:04}: {}\n", "x".repeat(40)))
        .collect();
    assert!(multiline_200k.len() > 200_000);

    // 1. Single-turn water-fill policy automatically middle-truncates oversized single-turn
    //    inputs (preserving head + tail + structured marker) under `MAX_ACP_PROMPT_TEXT_BYTES`.
    {
        let backend = Arc::new(MockAcpBackend::new(vec![]));
        let app = test_app(Arc::clone(&backend), 30);
        for endpoint in ["/v1/responses", "/v1/messages"] {
            let payload = if endpoint == "/v1/responses" {
                json!({"model":"gemini-4-carbon-high", "input": &multiline_200k})
            } else {
                json!({"model":"gemini-4-carbon-high", "max_tokens": 100,
                    "messages":[{"role":"user", "content": &multiline_200k}]})
            };
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(endpoint)
                        .header("content-type", "application/json")
                        .body(Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
        }
        let recorded = backend.recorded_prompts.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        for prompt in recorded.iter() {
            assert!(
                prompt.text_joined.len() <= liftgate_types::session_key::MAX_ACP_PROMPT_TEXT_BYTES
            );
            assert!(prompt.text_joined.contains("LINE 0001:"));
            assert!(prompt.text_joined.contains("LINE 4000:"));
            assert!(prompt.text_joined.contains("[Gateway truncated "));
            assert!(
                prompt
                    .text_joined
                    .contains("Full lossless content saved locally at `"),
                "expected local spill file path in truncation notice"
            );
            let (_, after_prefix) = prompt
                .text_joined
                .split_once("Full lossless content saved locally at `")
                .unwrap();
            let (spilled_path, _) = after_prefix.split_once('`').unwrap();
            assert_eq!(
                std::fs::read_to_string(spilled_path).unwrap(),
                multiline_200k.trim()
            );
        }
    }

    // 2. Non-streaming HTTP 400 wire contract when upstream reports context window exceeded:
    //    returns standard auto-compactable errors for both OpenAI Codex (`context_length_exceeded`)
    //    and Claude Code (`prompt is too long: ...`).
    {
        let backend = Arc::new(MockAcpBackend::new(vec![
            MockScript::RpcError {
                code: -32603,
                message: "Context window exceeded: maximum context length reached".to_owned(),
            },
            MockScript::RpcError {
                code: -32603,
                message: "Context window exceeded: maximum context length reached".to_owned(),
            },
        ]));
        let app = test_app(Arc::clone(&backend), 30);

        let oai_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/responses")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"model":"gemini-4-carbon-high", "input": &multiline_200k})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(oai_resp.status(), StatusCode::BAD_REQUEST);
        let oai_body: Value =
            serde_json::from_slice(&oai_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(oai_body["error"]["type"], "invalid_request_error");
        assert_eq!(oai_body["error"]["code"], "context_length_exceeded");
        assert_eq!(oai_body["error"]["param"], "input");
        assert!(
            oai_body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .starts_with("Your input exceeds the context window of this model.")
        );

        let anth_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "model": "gemini-4-carbon-high",
                            "max_tokens": 100,
                            "messages": [{"role": "user", "content": &multiline_200k}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anth_resp.status(), StatusCode::BAD_REQUEST);
        let anth_body: Value =
            serde_json::from_slice(&anth_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(anth_body["error"]["type"], "invalid_request_error");
        assert_eq!(
            anth_body["error"]["message"],
            "prompt is too long: 500001 tokens > 500000 maximum"
        );

        assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn oversized_tool_result_auto_truncates_head_and_tail_and_preserves_warm_session_reuse() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec![
                "<agy_tool_call_{NONCE}>{\"name\":\"exec_command\",\"arguments\":{\"cmd\":\"cargo test\"}}</agy_tool_call_{NONCE}>\n<agy_tool_call_{NONCE}>{\"name\":\"exec_command\",\"arguments\":{\"cmd\":\"git status -s\"}}</agy_tool_call_{NONCE}>".to_owned(),
            ],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Analyzed truncated cargo test output.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Warm follow-up succeeded.".to_owned()],
        },
    ]));
    let app = test_app(Arc::clone(&backend), 30);

    let tools = json!([{
        "type": "function",
        "name": "exec_command",
        "description": "Run shell command",
        "parameters": {"type": "object", "properties": {"cmd": {"type": "string"}}}
    }]);

    // Turn 1: Assistant requests two tool calls.
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "tools": tools,
                        "input": [{"role": "user", "content": "Run tests and check git status"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value =
        serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let out_items = b1["output"].as_array().unwrap();
    assert_eq!(out_items.len(), 2);
    let call_id_1 = out_items[0]["call_id"].as_str().unwrap().to_owned();
    let call_id_2 = out_items[1]["call_id"].as_str().unwrap().to_owned();

    // Turn 2: Client returns a ~196 KB `cargo test` output + a tiny `git status` sibling output.
    let huge_tool_output: String = (1..=4_000)
        .map(|i| format!("CARGO_LINE_{i:04}: {}\n", "z".repeat(32)))
        .collect();
    assert!(huge_tool_output.len() > 195_000);

    let mut turn2_input = vec![
        json!({"role": "user", "content": "Run tests and check git status"}),
        out_items[0].clone(),
        out_items[1].clone(),
        json!({"type": "function_call_output", "call_id": call_id_1, "output": &huge_tool_output}),
        json!({"type": "function_call_output", "call_id": call_id_2, "output": "SMALL_GIT_STATUS_CLEAN"}),
    ];

    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "tools": tools,
                        "input": turn2_input
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        b2["output"][0]["content"][0]["text"],
        "Analyzed truncated cargo test output."
    );

    // Turn 3: Client resends the original un-truncated 196 KB tool output in prior history + follow-up.
    turn2_input.push(b2["output"][0].clone());
    turn2_input.push(json!({"role": "user", "content": "What should we fix next?"}));
    let r3 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "tools": tools,
                        "input": turn2_input
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);

    let recorded = backend.recorded_prompts.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0].session_id, "sess_1");
    assert_eq!(recorded[1].session_id, "sess_1");
    assert_eq!(recorded[2].session_id, "sess_1");

    // Turn 2 outbound prompt stayed within budget, kept small sibling lossless, and preserved head + tail.
    assert!(
        recorded[1].text_joined.len() <= liftgate_types::session_key::MAX_ACP_PROMPT_TEXT_BYTES
    );
    assert!(recorded[1].text_joined.contains("SMALL_GIT_STATUS_CLEAN"));
    assert!(recorded[1].text_joined.contains("CARGO_LINE_0001:"));
    assert!(recorded[1].text_joined.contains("CARGO_LINE_4000:"));
    assert!(
        recorded[1]
            .text_joined
            .contains("[Gateway truncated tool output:")
    );
    let (_, after_prefix) = recorded[1]
        .text_joined
        .split_once("Full lossless content saved locally at `")
        .expect("expected local spill file path for truncated tool output");
    let (spilled_tool_path, _) = after_prefix.split_once('`').unwrap();
    assert_eq!(
        std::fs::read_to_string(spilled_tool_path).unwrap(),
        huge_tool_output.trim()
    );

    // Turn 3 matched warm `sess_1` prefix hash and forwarded only the new user delta!
    assert_eq!(recorded[2].text_joined, "What should we fix next?");
}

#[tokio::test]
async fn sse_context_overflow_emits_standard_codex_and_claude_code_compact_errors() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::RpcError {
            code: -32603,
            message: "Context window exceeded: maximum context length reached".to_owned(),
        },
        MockScript::RpcError {
            code: -32603,
            message: "Context window exceeded: maximum context length reached".to_owned(),
        },
    ]));
    let app = test_app(Arc::clone(&backend), 30);

    let oai_sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": true,
                        "input": "hello"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oai_sse_resp.status(), StatusCode::OK);
    let oai_sse_text = String::from_utf8(
        oai_sse_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(oai_sse_text.contains("event: response.failed"));
    assert!(oai_sse_text.contains("\"code\":\"context_length_exceeded\""));
    assert!(oai_sse_text.contains("Your input exceeds the context window of this model."));

    let anth_sse_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "claude-opus-4-6-thinking",
                        "max_tokens": 100,
                        "stream": true,
                        "messages": [{"role": "user", "content": "hello"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anth_sse_resp.status(), StatusCode::OK);
    let anth_sse_text = String::from_utf8(
        anth_sse_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(anth_sse_text.contains("event: error"));
    assert!(anth_sse_text.contains("\"type\":\"invalid_request_error\""));
    assert!(anth_sse_text.contains("prompt is too long: 200001 tokens > 200000 maximum"));
}

async fn post_codex_responses(app: &axum::Router, body: Value) -> (StatusCode, String) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .header("originator", "codex-tui")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn sse_event_data(sse: &str, event: &str) -> Option<Value> {
    let marker = format!("event: {event}\ndata: ");
    let (_, rest) = sse.split_once(&marker)?;
    let line = rest.lines().next()?;
    serde_json::from_str(line).ok()
}

#[tokio::test]
async fn codex_context_overflow_completes_with_end_turn_false_so_codex_compacts() {
    let overflow = || MockScript::RpcError {
        code: -32603,
        message: "Context window exceeded: maximum context length reached".to_owned(),
    };
    let backend = Arc::new(MockAcpBackend::new((0..5).map(|_| overflow()).collect()));
    let app = test_app(Arc::clone(&backend), 30);
    let limits = liftgate_types::provider::ModelContextLimits::for_model(
        "gemini-4-carbon-high",
        liftgate_types::provider::ProviderDriverKind::AgyAcp,
        &[],
    );
    let window = limits.context_window.max(limits.harness_context_window);
    let sampling = json!({
        "model": "gemini-4-carbon-high",
        "stream": true,
        "input": [{"role": "user", "content": "Fix the config loader."}]
    });

    // 1. Codex gets a completed response it must continue, with usage that fills its window,
    //    so it runs its mid-turn auto-compaction instead of ending the turn on an error.
    let (status, sse) = post_codex_responses(&app, sampling.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!sse.contains("response.failed"), "{sse}");
    let completed = sse_event_data(&sse, "response.completed").expect("response.completed");
    assert_eq!(completed["response"]["status"], "completed");
    assert_eq!(completed["response"]["end_turn"], false);
    let input_tokens = completed["response"]["usage"]["input_tokens"]
        .as_u64()
        .expect("usage.input_tokens");
    assert!(input_tokens > window, "{input_tokens} <= {window}");
    assert_eq!(completed["response"]["usage"]["total_tokens"], input_tokens);
    let created = sse_event_data(&sse, "response.created").expect("response.created");
    assert!(created["response"].get("end_turn").is_none());

    // 2. The identical resend (Codex with auto-compaction off) gets the real error.
    let (status, sse) = post_codex_responses(&app, sampling).await;
    assert_eq!(status, StatusCode::OK);
    let failed = sse_event_data(&sse, "response.failed").expect("response.failed");
    assert_eq!(
        failed["response"]["error"]["code"],
        "context_length_exceeded"
    );

    // 3. Non-streaming requests roll over too.
    let (status, body) = post_codex_responses(
        &app,
        json!({
            "model": "gemini-4-carbon-high",
            "input": [{"role": "user", "content": "Fix the config writer."}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["status"], "completed");
    assert_eq!(body["end_turn"], false);
    assert!(body["usage"]["input_tokens"].as_u64().unwrap_or_default() > window);

    // 4. A compaction request keeps the error: Codex trims its oldest item and retries it.
    let (_, sse) = post_codex_responses(
        &app,
        json!({
            "model": "gemini-4-carbon-high",
            "stream": true,
            "tools": [{"type": "function", "name": "exec_command", "parameters": {"type": "object"}}],
            "input": [
                {"role": "user", "content": "Fix the config loader."},
                {"role": "user", "content": "You are performing a CONTEXT CHECKPOINT COMPACTION. Create a handoff summary for another LLM that will resume the task."}
            ]
        }),
    )
    .await;
    let failed = sse_event_data(&sse, "response.failed").expect("compaction keeps the error");
    assert_eq!(
        failed["response"]["error"]["code"],
        "context_length_exceeded"
    );

    // 5. So does the first request after a compaction: compacting again would not shrink it.
    let (_, sse) = post_codex_responses(
        &app,
        json!({
            "model": "gemini-4-carbon-high",
            "stream": true,
            "input": [
                {"role": "user", "content": "Fix the config loader."},
                {"role": "user", "content": format!(
                    "{}\nRenamed the loader; tests still fail.",
                    liftgate_types::session_key::CODEX_COMPACTION_SUMMARY_PREFIX
                )}
            ]
        }),
    )
    .await;
    let failed = sse_event_data(&sse, "response.failed").expect("post-compaction keeps the error");
    assert_eq!(
        failed["response"]["error"]["code"],
        "context_length_exceeded"
    );
}

#[tokio::test]
async fn clients_receive_context_occupancy_without_double_counting_thought_or_cache() {
    let backend = Arc::new(MockAcpBackend::new(vec![
        MockScript::ImmediateWithUsage {
            // ACP can send a cumulative substep total before the actual window occupancy.
            usage_updates: vec![(3_669_237, 1_048_576), (246_000, 1_048_576)],
            chunks_template: vec!["First.".to_owned()],
        },
        MockScript::ImmediateWithUsage {
            usage_updates: vec![(248_000, 1_048_576)],
            chunks_template: vec!["Second.".to_owned()],
        },
    ]));
    let app = test_app(Arc::clone(&backend), 30);
    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(json!({"input":"One."}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&first.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["usage"]["input_tokens"], 245_975);
    assert_eq!(body["usage"]["output_tokens"], 25);
    assert_eq!(body["usage"]["total_tokens"], 246_000);
    let second = app.oneshot(Request::builder().method("POST").uri("/v1/messages")
        .header("content-type","application/json").body(Body::from(json!({"model":"gemini-4-carbon-high", "max_tokens":100,"stream":true,
            "messages":[{"role":"user","content":"One."},{"role":"assistant","content":"First."},{"role":"user","content":"Two."}]}).to_string())).unwrap()).await.unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    let sse = String::from_utf8(
        second
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    let delta = sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .find(|v| v["type"] == "message_delta")
        .unwrap();
    let usage = &delta["usage"];
    assert_eq!(
        usage["input_tokens"].as_u64().unwrap()
            + usage["cache_read_input_tokens"].as_u64().unwrap()
            + usage["cache_creation_input_tokens"].as_u64().unwrap(),
        247_975
    );
    assert_eq!(usage["output_tokens"], 25);
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts[0].session_id, prompts[1].session_id);
}
