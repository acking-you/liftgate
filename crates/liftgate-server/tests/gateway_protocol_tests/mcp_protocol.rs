use super::*;

// ============================================================================
// Hybrid Loopback MCP Tool Bridge + XML Coexistence Integration Suite
// ============================================================================

pub(super) async fn test_state_with_mcp<B: AcpBackend>(
    backend: Arc<B>,
    timeout_secs: u64,
    settings_path: Option<std::path::PathBuf>,
) -> AppState<B> {
    let limits =
        GatewayLimits::try_new(16 * 1024 * 1024, 12 * 1024 * 1024, 64, 16, 64, timeout_secs)
            .unwrap();
    let mcp_srv = liftgate_server::mcp_bridge::LoopbackMcpServer::bind(
        limits.max_body_bytes(),
        limits.channel_capacity(),
    )
    .await
    .unwrap();
    let spill_dir = std::env::temp_dir().join("liftgate-mcp-test-spills");

    AppState {
        backend: Arc::clone(&backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&backend),
        )),
        pool: Arc::new(SessionPool::new(limits)),
        telemetry: Arc::new(TelemetryHub::new()),
        config: GatewayRuntimeConfig {
            resources: None,
            title_model_file: None,
            spill_dir: Some(spill_dir),
            settings_path,
            default_model: ModelId::try_new("gemini-4-carbon-high").unwrap().into(),
            acp_mode: AcpModeId::try_new("auto").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(true)),
            mcp_server: Some(mcp_srv),
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    }
}

pub(super) fn parse_sse_events(raw_bytes: &[u8]) -> Vec<(String, Value)> {
    let text = String::from_utf8_lossy(raw_bytes);
    let mut out = Vec::new();
    for frame in text.split("\n\n") {
        let mut ev_name = String::new();
        let mut data_str = String::new();
        for line in frame.lines() {
            if let Some(rest) = line.strip_prefix("event: ") {
                ev_name = rest.trim().to_owned();
            } else if let Some(rest) = line.strip_prefix("data: ") {
                data_str = rest.trim().to_owned();
            }
        }
        if !ev_name.is_empty()
            && !data_str.is_empty()
            && let Ok(val) = serde_json::from_str::<Value>(&data_str)
        {
            out.push((ev_name, val));
        }
    }
    out
}

#[tokio::test]
async fn chat_tool_choice_reaches_only_the_current_acp_prompt_and_still_rejects_plain_text() {
    // The fake peer always answers in text, even when a tool was required.
    let backend = Arc::new(MockAcpBackend::new(Vec::new()));
    let app = build_router(test_state_with_mcp(Arc::clone(&backend), 30, None).await);
    let named = json!({"type":"function","function":{"name":"lookup.code"}});
    for (choice, parallel, status) in [
        (named, false, StatusCode::BAD_GATEWAY),
        (json!("required"), false, StatusCode::BAD_GATEWAY),
        (json!("auto"), false, StatusCode::OK),
        (json!("auto"), true, StatusCode::OK),
    ] {
        let body = json!({
            "model":"gemini-4-carbon-high",
            "messages":[{"role":"user","content":"Get the code"}],
            "tools":[{"type":"function","function":{"name":"lookup.code","parameters":{"type":"object"}}}],
            "tool_choice":choice,
            "parallel_tool_calls":parallel
        });
        let response = app
            .clone()
            .oneshot(
                Request::post("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        if status == StatusCode::BAD_GATEWAY {
            assert!(String::from_utf8_lossy(&bytes).contains("tool_choice_mismatch"));
        }
    }
    let prompts = backend.recorded_prompts.lock().unwrap();
    let [named, required, serial, auto] = prompts.as_slice() else {
        panic!("expected four independent prompts")
    };
    let sessions = backend.session_mcp_servers.lock().unwrap();
    let server = &sessions
        .iter()
        .find(|(sid, _)| *sid == named.session_id)
        .unwrap()
        .1[0]
        .name;
    assert_ne!(server, "lg");
    assert!(named.text_joined.contains(&format!("ServerName={server}")));
    assert!(!named.text_joined.contains("mcp_lg_") && !named.text_joined.contains("/mcp/"));
    assert!(named.text_joined.contains("ToolName=lookup__code"));
    assert!(required.text_joined.contains("only one call"));
    assert!(serial.text_joined.contains("at most one"));
    assert!(!serial.text_joined.contains("Wait for the result"));
    assert!(!auto.text_joined.contains("tool_choice"));
    assert!(
        backend
            .recorded_system_appends
            .lock()
            .unwrap()
            .iter()
            .all(|s| !s.contains("tool_choice")
                && !s.contains(server)
                && !s.contains("mcp_lg_")
                && !s.contains("server `lg`"))
    );
}

/// A restored transcript still shows calls to the previous registration. Every
/// harness must learn the live name once, from the prompt that restores it.
#[tokio::test]
async fn agy_resume_registers_current_tools_and_names_the_live_server()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_resumable_sessions::ResumableSessionLedger;
    use liftgate_types::{provider::ProviderId, telemetry::ClientToolTransport};

    #[derive(PartialEq)]
    enum Before {
        Nothing,
        Restart,
        Upgrade,
        SignIn,
    }
    let tool = |name: &str, properties: Value| {
        json!({"type":"function","function":{
            "name":name, "parameters":{"type":"object","properties":properties}
        }})
    };
    let text = json!({"type":"string"});
    let edits = json!({"type":"array","items":{
        "type":"object","properties":{"oldText":text,"newText":text}
    }});
    let lookup = vec![tool("lookup.code", json!({}))];
    let pi = vec![
        tool("read", json!({"path":text})),
        tool("edit", json!({"path":text,"edits":edits})),
    ];
    let claude = vec![
        tool("Read", json!({"file_path":text})),
        tool("Edit", json!({"file_path":text,"old_string":text})),
        tool("Bash", json!({"command":text})),
    ];
    let opencode = vec![
        tool("read", json!({"filePath":text})),
        tool("edit", json!({"filePath":text,"oldString":text})),
        tool("bash", json!({"command":text})),
        tool("glob", json!({"pattern":text})),
    ];
    let named = json!({"type":"function","function":{"name":"lookup.code"}});
    let (none, auto) = (json!("none"), json!("auto"));
    // A catalog without a known harness takes the Codex profile.
    for (tools, first, choice, codex) in [
        (&lookup, &none, &named, true),
        (&lookup, &auto, &auto, true),
        (&pi, &auto, &auto, false),
        (&claude, &auto, &auto, false),
        (&opencode, &auto, &auto, false),
    ] {
        let dir = TestDir::new()?;
        let path = dir.0.join("resumable-sessions.json");
        let mut backend = MockAcpBackend::new(Vec::new());
        backend.client_agent = !codex;
        backend.resume_enabled.store(true, Ordering::SeqCst);
        let backend = Arc::new(backend);
        let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
        let mut messages = vec![json!({"role":"user","content":"Ready?"})];
        let hub = Arc::clone(&state.telemetry);
        let mut send = async |messages: &[Value],
                              choice: &Value,
                              before: Before|
               -> Result<_, Box<dyn std::error::Error>> {
            match before {
                Before::Nothing => {}
                Before::Restart | Before::Upgrade => {
                    if before == Before::Upgrade {
                        let saved = std::fs::read_to_string(&path)?;
                        std::fs::write(&path, saved.replace("own_agent", "unknown"))?;
                    }
                    state.pool = Arc::new(SessionPool::with_resumable_store_path(
                        state.config.limits,
                        path.clone(),
                    ));
                }
                Before::SignIn => state
                    .pool
                    .forget_provider_resumable_sessions(ProviderId::AGY),
            }
            let body = json!({
                "model":"gemini-4-carbon-high",
                "messages":messages,
                "tools":tools,
                "tool_choice":choice
            });
            let response = build_router(state.clone())
                .oneshot(
                    Request::post("/v1/chat/completions")
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))?,
                )
                .await?;
            let status = response.status();
            response.into_body().collect().await?;
            state.pool.flush_resumable_sessions().await;
            Ok(status)
        };
        let transport = || hub.snapshot_tasks().3[0].tool_transport;
        let ok = json!({"role":"assistant","content":"OK"});
        assert_eq!(
            send(&messages, first, Before::Restart).await?,
            StatusCode::OK
        );
        assert_eq!(transport() == ClientToolTransport::None, first == &none);
        messages.extend([ok.clone(), json!({"role":"user","content":"Get the code"})]);
        // The text-only mock must still be rejected on a required step.
        let status = if choice == &named {
            StatusCode::BAD_GATEWAY
        } else {
            StatusCode::OK
        };
        assert_eq!(send(&messages, choice, Before::Restart).await?, status);
        assert_eq!(transport(), ClientToolTransport::Mcp);
        if choice == &auto {
            messages.extend([ok.clone(), json!({"role":"user","content":"Again"})]);
            assert_eq!(
                send(&messages, choice, Before::Nothing).await?,
                StatusCode::OK
            );
            assert!(!ResumableSessionLedger::open(path.clone())?.is_empty());
            // A conversation of an older gateway can have agy's own main agent, so it starts over.
            messages.extend([ok.clone(), json!({"role":"user","content":"Go on"})]);
            assert_eq!(
                send(&messages, choice, Before::Upgrade).await?,
                StatusCode::OK
            );
            // A session can stay live across a sign-in, but must not outlive its worker.
            messages.extend([ok, json!({"role":"user","content":"Once more"})]);
            assert_eq!(
                send(&messages, choice, Before::SignIn).await?,
                StatusCode::OK
            );
            assert!(ResumableSessionLedger::open(path.clone())?.is_empty());
        }
        let resumes = backend.recorded_resumes.lock().unwrap();
        let [(_, append, servers)] = resumes.as_slice() else {
            panic!("expected one session/resume")
        };
        let live = &servers[0].name;
        let old = &backend.session_mcp_servers.lock().unwrap()[0].1[0].name;
        assert_ne!(old, live);
        assert!(!append.contains(live));
        let prompts = backend.recorded_prompts.lock().unwrap();
        let restored = &prompts[1].text_joined;
        assert!(!restored.contains(old));
        if choice == &named {
            assert!(append.contains("lookup__code"));
            assert!(restored.contains(&format!("ServerName={live}")));
            assert!(restored.contains("ToolName=lookup__code"));
            continue;
        }
        assert!(restored.contains("earlier calls no longer work"));
        assert!(restored.contains(&format!("ServerName=`{live}`")));
        assert_eq!(restored.contains("Inline limit"), codex, "{tools:?}");
        assert!(!prompts[2].text_joined.contains("<caller_workspace>"));
        assert_ne!(prompts[3].session_id, prompts[2].session_id);
        assert_eq!(prompts[4].session_id, prompts[3].session_id);
    }
    Ok(())
}

/// A Claude Messages client sends a tool result, goes idle, then uses the
/// same tool again. The two calls must each reach their own live registration.
/// A history that a replay would cut stays in its agy session instead.
#[tokio::test]
async fn messages_rebuilds_tool_history_after_an_idle_reap()
-> Result<(), Box<dyn std::error::Error>> {
    let read = |path: &str| MockScript::McpInteractive {
        steps: vec![
            McpMockStep::CallTool {
                usage_used: 4000,
                thoughts: vec![],
                pre_text_templates: vec![],
                mcp_name: "Read".into(),
                arguments: json!({"file_path":path}),
                expect_reply_substrings: vec!["contents"],
            },
            McpMockStep::FinalReply {
                usage_used: 5000,
                thoughts: vec![],
                chunks_template: vec!["OK".into()],
                final_usage: mock_acp_usage(5000, 32, 0),
            },
        ],
        cancelled_usage: AcpUsage::default(),
    };
    for pasted in ["", &"log line\n".repeat(16_000)] {
        let mut mock = MockAcpBackend::new(vec![read("a.rs"), read("b.rs")]);
        mock.client_agent = true;
        mock.resume_enabled.store(true, Ordering::SeqCst);
        let backend = Arc::new(mock);
        let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
        let dir = TestDir::new()?;
        let path = dir.0.join("resumable-sessions.json");
        state.pool = Arc::new(SessionPool::with_resumable_store_path(
            state.config.limits,
            path.clone(),
        ));
        let app = build_router(state.clone());
        let mut messages = vec![];
        let tools = json!([{
            "name": "Read",
            "input_schema": {"type": "object", "properties": {"file_path": {"type": "string"}}}
        }]);
        for file in ["a.rs", "b.rs"] {
            if file == "b.rs" {
                state.pool.flush_resumable_sessions().await;
                assert!(
                    !liftgate_resumable_sessions::ResumableSessionLedger::open(path.clone())?
                        .is_empty()
                );
                assert_eq!(
                    state
                        .pool
                        .reap_expired_idle_sessions(u64::MAX, 1, backend.as_ref()),
                    1
                );
            }
            let pasted = if file == "a.rs" { pasted } else { "" };
            messages.push(json!({"role":"user","content":format!("{pasted}Read {file}")}));
            for tool_round in [true, false] {
                let body = json!({
                    "model": "gemini-4-carbon-high", "max_tokens": 1024,
                    "messages": messages, "tools": tools
                });
                let response = app
                    .clone()
                    .oneshot(
                        Request::post("/v1/messages")
                            .header("content-type", "application/json")
                            .body(Body::from(body.to_string()))?,
                    )
                    .await?;
                let status = response.status();
                let reply: Value =
                    serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
                assert_eq!(status, StatusCode::OK, "{reply}");
                messages.push(json!({"role":"assistant","content":reply["content"]}));
                let item = &reply["content"][0];
                if tool_round {
                    assert_eq!(item["name"], "Read");
                    assert_eq!(item["input"]["file_path"], file);
                    messages.push(json!({"role":"user", "content":[{
                        "type":"tool_result", "tool_use_id":item["id"],
                        "content":format!("contents of {file}")
                    }]}));
                } else {
                    assert_eq!(item["text"], "OK");
                }
            }
        }
        let sessions = backend.session_mcp_servers.lock().unwrap();
        let [(old_session, old), (new_session, live)] = sessions.as_slice() else {
            panic!("expected one registration per worker")
        };
        assert_eq!(
            old_session == new_session,
            !pasted.is_empty(),
            "agy would restore obsolete MCP calls or lose the pasted log"
        );
        let (old, live) = (&old[0].name, &live[0].name);
        assert_ne!(old, live);
        let prompts = backend.recorded_prompts.lock().unwrap();
        let [_, second] = prompts.as_slice() else {
            panic!("expected one prompt per read")
        };
        let second = &second.text_joined;
        assert_eq!(second.contains("contents of a.rs"), pasted.is_empty());
        assert!(second.contains("Read b.rs"));
        assert!(!second.contains(old));
        assert!(second.contains(&format!("ServerName=`{live}`")));
    }
    Ok(())
}

/// agy sends the calls of one model step in separate responses. The later ones
/// consumed nothing, yet each client must still see how full the context is.
/// A picture in a result goes on in a prompt, and so does a long text that the
/// gateway may not shorten: agy keeps the ones in MCP results on this machine,
/// out of the model's reach.
#[tokio::test]
async fn mcp_siblings_report_the_context_and_deliver_pictures()
-> Result<(), Box<dyn std::error::Error>> {
    let step = |usage_used, path: &str| McpMockStep::CallTool {
        usage_used,
        thoughts: vec![],
        pre_text_templates: vec![],
        mcp_name: "Read".to_owned(),
        arguments: json!({"file_path":path}),
        expect_reply_substrings: vec!["contents"],
    };
    const VERBATIM: &str = "/p/agy@passthrough";
    let paths = [
        "/p/agy@passthrough/v1/messages",
        "/v1/responses",
        "/v1/chat/completions",
        "/v1/messages",
    ];
    let backend = Arc::new(MockAcpBackend::new(Vec::new()));
    backend.soft_cancel_enabled.store(true, Ordering::SeqCst);
    let app = build_router(test_state_with_mcp(Arc::clone(&backend), 30, None).await);
    let schema = json!({"type":"object","properties":{"file_path":{"type":"string"}}});
    let long = vec!["contents"; 1_200].join(" ");
    for path in paths {
        let script = MockScript::McpInteractive {
            steps: vec![step(9_800, "a.rs"), step(0, "b.rs")],
            cancelled_usage: AcpUsage::default(),
        };
        backend.scripts.lock().unwrap().push_back(script);
        let wire = path.trim_start_matches(VERBATIM);
        let mut turns = vec![json!({"role":"user","content":"Compare a.rs and b.rs"})];
        let mut usage = Vec::new();
        let rounds = if wire == "/v1/messages" { 3 } else { 2 };
        for round in 0..rounds {
            if round == 2 {
                let last = turns.last_mut().ok_or("missing result")?;
                last["content"][0]["content"] = if path == wire {
                    json!([
                        {"type":"text", "text":"contents"},
                        {"type":"image", "source":{
                            "type":"base64", "media_type":"image/png", "data":"iVBORw0KGgo="
                        }}
                    ])
                } else {
                    json!(long)
                };
            }
            let mut body = json!({"model":"gemini-4-carbon-high","max_tokens":1024});
            let (history, tool) = match wire {
                "/v1/responses" => (
                    "input",
                    json!({"type":"function","name":"Read","parameters":schema}),
                ),
                "/v1/chat/completions" => (
                    "messages",
                    json!({"type":"function","function":{"name":"Read","parameters":schema}}),
                ),
                _ => ("messages", json!({"name":"Read","input_schema":schema})),
            };
            body[history] = json!(turns);
            body["tools"] = json!([tool]);
            let response = app
                .clone()
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))?,
                )
                .await?;
            let status = response.status();
            let bytes = response.into_body().collect().await?.to_bytes();
            let reply: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(status, StatusCode::OK, "{wire} {reply}");
            usage.push(reply["usage"].clone());
            match wire {
                "/v1/responses" => {
                    let call = &reply["output"][0];
                    turns.extend([
                        call.clone(),
                        json!({"type":"function_call_output","call_id":call["call_id"],"output":"contents"}),
                    ]);
                }
                "/v1/chat/completions" => {
                    let message = &reply["choices"][0]["message"];
                    turns.extend([
                        message.clone(),
                        json!({"role":"tool","tool_call_id":message["tool_calls"][0]["id"],"content":"contents"}),
                    ]);
                }
                _ => turns.extend([
                    json!({"role":"assistant","content":reply["content"]}),
                    json!({"role":"user","content":[
                        {"type":"tool_result","tool_use_id":reply["content"][0]["id"],"content":"contents"}
                    ]}),
                ]),
            }
        }
        let expected = match wire {
            "/v1/responses" => json!({
                "input_tokens":0, "input_tokens_details":{"cached_tokens":0},
                "output_tokens":0, "output_tokens_details":{"reasoning_tokens":0},
                "total_tokens":9_800
            }),
            "/v1/chat/completions" => json!({
                "prompt_tokens":0, "prompt_tokens_details":{"cached_tokens":0},
                "completion_tokens":0, "completion_tokens_details":{"reasoning_tokens":0},
                "total_tokens":9_800
            }),
            // Without a total, these clients measure the window by cache reads.
            _ => json!({
                "input_tokens":0, "cache_creation_input_tokens":0,
                "cache_read_input_tokens":9_800, "output_tokens":0
            }),
        };
        assert_ne!(usage[0], expected, "{wire}");
        assert_eq!(usage[1], expected, "{wire}");
    }
    // A verbatim prompt describes no tool, so agy has to declare each in full.
    for (listed, path) in backend.listed_tools.lock().unwrap().iter().zip(paths) {
        let tool = &listed.as_array().ok_or("missing tools")?[0];
        let declared = tool["_meta"]["antigravity/alwaysLoad"] == true;
        assert_eq!(declared, path.starts_with(VERBATIM), "{path} {tool}");
    }
    let prompts = backend.recorded_prompts.lock().unwrap();
    let [_, resent, .., asked, seen] = prompts.as_slice() else {
        panic!("expected a prompt with the long text and one with the picture");
    };
    assert!(resent.text_joined.contains(&long));
    assert!(asked.images.is_empty());
    assert_eq!(asked.session_id, seen.session_id);
    assert_eq!(
        seen.images,
        [("image/png".to_owned(), "iVBORw0KGgo=".to_owned())]
    );
    // The client agent lists no server, so the prompt has to name it.
    let servers = backend.session_mcp_servers.lock().unwrap();
    let (_, servers) = servers
        .iter()
        .find(|(id, _)| *id == asked.session_id)
        .ok_or("missing server")?;
    let named = format!("ServerName=`{}`", servers[0].name);
    assert!(asked.text_joined.contains(&named));
    Ok(())
}

#[tokio::test]
async fn codex_desktop_preserves_commentary_and_screenshot_across_an_mcp_call()
-> Result<(), Box<dyn std::error::Error>> {
    const CELL: &str = "const cmds = ['a','b',...Array(12).fill('c')]; const rs = await Promise.all(cmds.map(cmd => tools.exec_command({cmd}))); for (const r of rs) text(r.session_id ? r : r.output)";
    const AMBIGUOUS_HITS: &str = "deep/path/report:4:needle\ndeep/path/report-12-copy:7:needle\n";
    const OLD_LINE: &str =
        "let original = tab.read_text().await?.lines().map(str::trim_end).collect::<Vec<_>>();\n";
    const WAIT: &str = "In Persistent mode, when the requested result is ready and only follow-up monitoring remains, share the usable result in chat. Before waiting, call update_up_next with result_ready: true, a short status, and a history_summary describing the result and next check. Correct any validation error before waiting. Omit result_ready for earlier waits and all later checks.";
    for store in [false, true] {
        let removed = format!("-{OLD_LINE}").repeat(300);
        let mut backend = MockAcpBackend::new(vec![
            MockScript::McpInteractive {
                steps: vec![
                    McpMockStep::CallTool {
                        usage_used: 900,
                        thoughts: vec![],
                        pre_text_templates: vec![],
                        mcp_name: "exec_command".to_owned(),
                        arguments: json!({"cmd":"demo ready"}),
                        expect_reply_substrings: if store {
                            vec!["Tab ready", "<progress_reminder>"]
                        } else {
                            vec!["Tab ready"]
                        },
                    },
                    McpMockStep::CallTool {
                        usage_used: 940,
                        thoughts: vec![],
                        pre_text_templates: vec![],
                        mcp_name: "exec".to_owned(),
                        arguments: if store {
                            json!({"commands":["rg -n 'ready|open' src", "nl -ba src/tab.rs", "rg --files src"]})
                        } else {
                            json!({"code":"text('search')"})
                        },
                        expect_reply_substrings: if store {
                            vec![
                                "[matches in src/tab.rs | 40 rows]",
                                AMBIGUOUS_HITS,
                                "[numbered rows 40 | width 6]",
                                "40:\tready",
                                "[files in src/panels/ | 20 rows]\ntab1.rs\ntab2.rs",
                                "tab20.rs\nsrc/other/tab.rs",
                            ]
                        } else {
                            vec![
                                "src/tab.rs:40:\tready",
                                "    40\t  open",
                                "src/panels/tab20.rs",
                            ]
                        },
                    },
                    McpMockStep::CallTool {
                        usage_used: 950,
                        thoughts: vec![],
                        pre_text_templates: vec![],
                        mcp_name: "apply_patch".to_owned(),
                        arguments: json!({"patch":format!("*** Begin Patch\n*** Update File: src/tab.rs\n@@\n{removed}+new\n*** End Patch")}),
                        expect_reply_substrings: vec![
                            "atomic: no files were modified",
                            "expected hunk had 300 line(s)",
                            "read_context_spill",
                            "Keep the current tab open.",
                        ],
                    },
                    McpMockStep::CallTool {
                        usage_used: 970,
                        thoughts: vec![],
                        pre_text_templates: vec![],
                        mcp_name: "exec".to_owned(),
                        arguments: json!({"code":CELL}),
                        expect_reply_substrings: if store {
                            vec![
                                "first tail",
                                "中间检查通过",
                                "last head",
                                "error: missing tab",
                                "read_context_spill",
                                "tools.update_plan` is no longer available",
                            ]
                        } else {
                            vec!["session_id=37", "中间检查通过", "last head"]
                        },
                    },
                    McpMockStep::CallTool {
                        usage_used: 1_024,
                        thoughts: vec![],
                        pre_text_templates: vec!["I'll check the digits on screen.".to_owned()],
                        mcp_name: "mcp__cua_repl__js".to_owned(),
                        arguments: json!({"code":"await tab.getScreenshot()"}),
                        expect_reply_substrings: vec![],
                    },
                ],
                cancelled_usage: AcpUsage::default(),
            },
            MockScript::Immediate {
                thoughts: vec![],
                chunks_template: vec!["The digits are 42.".to_owned()],
            },
        ]);
        backend.completion_delay = Some(std::time::Duration::from_secs(1));
        let backend = Arc::new(backend);
        backend.soft_cancel_enabled.store(true, Ordering::SeqCst);
        let dir = TestDir::new()?;
        let mut config = liftgate_server::telemetry::TelemetryConfig::default();
        config.context_capture.dir = Some(dir.0.clone());
        config.context_capture.enabled = true;
        let mut state = test_state_with_mcp(Arc::clone(&backend), 180, None).await;
        let spills = dir.0.join("spills");
        state.config.spill_dir = Some(spills.clone());
        let telemetry = Arc::new(TelemetryHub::with_telemetry_config(config));
        state.telemetry = Arc::clone(&telemetry);
        let app = build_router(state);
        let send = async |body: &Value| -> Result<Value, Box<dyn std::error::Error>> {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/v1/responses")
                        .header("content-type", "application/json")
                        .header("originator", "codex_desktop")
                        .body(Body::from(body.to_string()))?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = response.into_body().collect().await?.to_bytes();
            let events = parse_sse_events(&bytes);
            let (_, done) = events
                .iter()
                .find(|(e, _)| e == "response.completed")
                .unwrap();
            Ok(done["response"].clone())
        };
        // With or without a live command, the app may concatenate context blocks.
        let session = if store {
            "<command_sessions>running 123</command_sessions>"
        } else {
            ""
        };
        let newline = if store { "\n" } else { "\r\n" };
        let mut body = json!({
            "model":"gpt-5-codex", "store":store, "stream":true,
            "instructions":"Read only the current tab.",
            "input":[
                {"role":"developer","content":format!("<app-context>{newline}# Codex desktop context{newline}</app-context>{newline}{newline}{WAIT}{session}<permissions instructions>Read only.</permissions instructions>")},
                {"role":"user","content":"Read the digits from the tab. A quote for comparison follows."},
                {"role":"user","content":format!("<developer_instructions>{WAIT}</developer_instructions>")}
            ],
            "tools":[{"type":"custom","name":"exec","format":{"type":"text"},
                "description":"- `image(imageUrlOrItem: string | ImageContent)`: emit an image. For example, use tools.view_image(...) when available."},
                {"type":"function","name":"exec_command","description":"Check readiness\nexec tool declaration:\n```ts\ndeclare const tools: { exec_command(args: { cmd: string }): Promise<unknown>; };\n```",
                "parameters":{"type":"object","properties":{"cmd":{"type":"string"}}}},
                {"type":"function","name":"update_plan","description":"Update plan\nexec tool declaration:\n```ts\ndeclare const tools: { update_plan(args: { plan: unknown[] }): Promise<unknown>; };\n```",
                 "parameters":{"type":"object","properties":{"plan":{"type":"array"}}}},
                {"type":"function","name":"view_image","description":"Inspect a local image",
                 "parameters":{"type":"object","properties":{"path":{"type":"string"}}}},
                {"type":"custom","name":"apply_patch","format":{"type":"text"},
                 "description":"Use the apply_patch tool to edit files. This is a FREEFORM tool."},
                {"type":"namespace","name":"mcp__cua_repl","tools":[
                {"type":"function","name":"js","description":"Use cua.getApp(name)",
                 "parameters":{"type":"object","properties":{"code":{"type":"string"}}}}
            ]}]
        });
        if store {
            body["tools"][3]["description"] = json!(
                "Inspect a local image\nexec tool declaration:\n```ts\ndeclare const tools: { view_image(args: { path: string }): Promise<{ image_url: string }>; };\n```"
            );
        }
        let command = send(&body).await?;
        let check = &command["output"][0];
        assert_eq!(check["name"], "exec_command");
        let status =
            json!({"type":"function_call_output","call_id":check["call_id"],"output":"Tab ready"});
        if store {
            body["previous_response_id"] = command["id"].clone();
            body["input"] = json!([status]);
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(61)).await;
            tokio::time::resume();
        } else {
            body["input"]
                .as_array_mut()
                .unwrap()
                .extend([check.clone(), status]);
        }
        let checked = send(&body).await?;
        // The model supplied a short MCP object in both cases. The
        // generated shell adapter must not inflate its estimated output.
        assert_eq!(checked["usage"]["total_tokens"], 940);
        assert!(matches!(
            checked["usage"]["output_tokens"].as_u64(),
            Some(1..=32)
        ));
        // Identical client results. Only the structured search can group paths.
        let search = &checked["output"][0];
        let meta = "{\"exit_code\":0,\"original_token_count\":185}\n";
        let mut matches = (1..=40)
            .map(|i| format!("src/tab.rs:{i}:\tready\n"))
            .collect::<String>();
        // Repeated paths would clear the minimum saving for grouping.
        matches.push_str(&AMBIGUOUS_HITS.repeat(5));
        let numbered = (1..=40)
            .map(|i| format!("{i:6}\t  open\n"))
            .collect::<String>();
        let files = (1..=20)
            .map(|i| format!("src/panels/tab{i}.rs\n"))
            .collect::<String>();
        let listings = json!({"type":"custom_tool_call_output","call_id":search["call_id"],"output":[
            {"type":"input_text","text":"Script completed\nWall time 0.1 seconds\nOutput:\n"},
            {"type":"input_text","text":format!("{meta}{matches}")},
            {"type":"input_text","text":format!("{meta}{numbered}")},
            {"type":"input_text","text":format!("{meta}{files}src/other/tab.rs\n")}
        ]});
        if store {
            body["previous_response_id"] = checked["id"].clone();
            body["input"] = json!([listings]);
        } else {
            body["input"]
                .as_array_mut()
                .unwrap()
                .extend([search.clone(), listings]);
        }
        // The longer steering message leaves room for the diagnosis and
        // spill reference, but not all the example lines.
        let editing = send(&body).await?;
        let patch = &editing["output"][0];
        assert_eq!(patch["name"], "apply_patch");
        let error = format!(
            "apply_patch verification failed: Failed to find expected lines in src/tab.rs:\n{}",
            OLD_LINE.repeat(300)
        );
        let failure = json!({
            "type":"custom_tool_call_output", "call_id":patch["call_id"], "output":error
        });
        let prefix = "说明".repeat(if store { 1415 } else { 600 });
        let steer = json!({
            "role":"user","content":format!("{prefix}Keep the current tab open.")
        });
        if store {
            body["previous_response_id"] = editing["id"].clone();
            body["input"] = json!([failure, steer]);
        } else {
            body["input"]
                .as_array_mut()
                .unwrap()
                .extend([patch.clone(), failure, steer]);
        }
        let inspected = send(&body).await?;
        let failed_edit = telemetry
            .tool_call_detail(patch["call_id"].as_str().unwrap())
            .unwrap();
        let file = liftgate_types::session_key::format_content_addressed_spill_filename(
            "tool_result:apply_patch",
            &error,
        );
        assert!(failed_edit.record.output_spilled);
        assert!(failed_edit.forwarded_output.unwrap().contains(&file));
        assert_eq!(std::fs::read_to_string(spills.join(file))?, error);
        let cell = &inspected["output"][0];
        assert_eq!(cell["type"], "custom_tool_call");
        assert_eq!(cell["input"], CELL);
        // The wide batch and the long context line before the error must
        // not hide the first diagnostic or the short, independent check.
        let mut items = vec![
            "Script completed\nWall time 0.1 seconds\nOutput:\n".to_owned(),
            if store {
                format!(
                    "{}{}\nerror: missing tab\n{}first tail",
                    "水\n".repeat(2099),
                    "x".repeat(350),
                    "a\n".repeat(4200)
                )
            } else {
                // The JSON envelope exceeds the limit. The whole command
                // output and its live session handle fit without escaping.
                json!({"chunk_id":"abcd12","wall_time_seconds":0.1,"session_id":37,"output":"x\n".repeat(4100)}).to_string()
            },
            "中间检查通过".to_owned(),
        ];
        let tail = if store {
            "y".repeat(1200)
        } else {
            String::new()
        };
        items.extend((0..12).map(|i| {
            let marker = match (store, i) {
                (true, 0) => "STOP stage=verify",
                (true, 1) => "receipt: AB-247",
                (true, 2) => "  violation: missing record",
                _ => return format!("last head {i} {tail}"),
            };
            format!("last head {i} {tail}\n{marker}\n{tail}")
        }));
        if store {
            // Fill the remaining 34 slots with command objects. At this
            // density a raw JSON header can exhaust the entire head budget.
            let mut commands = (0..33)
                .map(|i| {
                    json!({
                        "chunk_id": format!("{i:06x}"),
                        "wall_time_seconds": 0.2,
                        "exit_code": 19,
                        "original_token_count": 500,
                        "output": format!("open-{i:02}{tail}\nsrc/画面.rs:4: error[E0100]: bad frame\n{tail}close-{i:02}")
                    })
                })
                .collect::<Vec<_>>();
            commands.push(json!({
                "chunk_id": "ffac13",
                "wall_time_seconds": 0.2,
                "session_id": 814,
                "original_token_count": 25,
                "output": "tick ".repeat(24)
            }));
            items.push(serde_json::to_string(&commands)?);
        }
        let original = items.join("\n");
        let cell_output = json!({"type":"custom_tool_call_output","call_id":cell["call_id"],
            "output":items.into_iter().map(|text| json!({"type":"input_text","text":text})).collect::<Vec<_>>()});
        if store {
            // Plan updates remain a direct tool. Only the V8 declaration
            // disappears, without a change to the top-level names.
            body["tools"][2]["description"] = json!("Update plan");
            body["previous_response_id"] = inspected["id"].clone();
            body["input"] = json!([cell_output]);
        } else {
            body["input"]
                .as_array_mut()
                .unwrap()
                .extend([cell.clone(), cell_output]);
        }
        let response = send(&body).await?;
        let detail = telemetry
            .tool_call_detail(cell["call_id"].as_str().unwrap())
            .unwrap();
        let forwarded = detail.forwarded_output.unwrap();
        assert!(forwarded.len() <= liftgate_types::provider::AGY_ACP_TOOL_RESULT_SPILL_BYTES);
        assert_eq!(detail.record.output_spilled, store);
        if store {
            let file = liftgate_types::session_key::format_content_addressed_spill_filename(
                "tool_result:exec",
                &original,
            );
            assert!(forwarded.contains(&file));
            // L5 is the first line of the section. A read at the marker
            // must skip exactly the lines already visible at the start.
            let first_missing = 5 + forwarded.matches("水\n").count();
            assert!(first_missing > 5 && forwarded.contains(&format!("[gap L{first_missing}–L")));
            assert_eq!(forwarded.matches("last head ").count(), 12);
            assert!(forwarded.contains("L2105: error: missing tab"));
            assert_eq!(forwarded.matches("exit_code=19 ").count(), 33);
            assert_eq!(
                forwarded
                    .matches("src/画面.rs:4: error[E0100]: bad frame")
                    .count(),
                33
            );
            assert!(forwarded.contains("open-00") && forwarded.contains("close-32"));
            assert!(
                forwarded.contains("session_id=814") && forwarded.contains(&"tick ".repeat(24))
            );
            assert!(forwarded.contains("STOP stage=verify"));
            assert!(forwarded.contains("receipt: AB-247"));
            assert!(forwarded.contains("violation: missing record"));
            assert!(forwarded.contains("start_line 6326 byte_offset 1 "));
            assert_eq!(std::fs::read_to_string(spills.join(file))?, original);
        } else {
            assert!(forwarded.contains(&"x\n".repeat(4100)));
        }
        let note = &response["output"][0];
        assert_eq!(note["phase"], "commentary");
        assert_eq!(
            note["content"][0]["text"],
            "I'll check the digits on screen."
        );
        let call = &response["output"][1];
        assert_eq!(call["namespace"], "mcp__cua_repl");
        assert_eq!(call["name"], "js");
        let result = json!({"type":"function_call_output","call_id":call["call_id"],"output":[
            {"type":"input_text","text":"Verified"},
            {"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgo="}
        ]});
        if store {
            body["previous_response_id"] = response["id"].clone();
            body["input"] = json!([result]);
        } else {
            body["input"]
                .as_array_mut()
                .unwrap()
                .extend([note.clone(), call.clone(), result]);
        }
        // A pause between the last text and ACP completion must not turn
        // the answer into a collapsible progress message.
        tokio::time::pause();
        let answer = send(&body).await?;
        tokio::time::resume();
        assert_eq!(answer["status"], "completed");
        assert_eq!(answer["output"][0]["phase"], "final_answer");
        assert_eq!(
            answer["output"][0]["content"][0]["text"],
            "The digits are 42."
        );
        telemetry.context_captures_written().await;
        if store {
            let cell_step = telemetry
                .context_capture_detail(response["id"].as_str().unwrap())?
                .unwrap()
                .payload;
            let update = cell_step.request.tools_delta_xml.unwrap();
            assert!(update.contains("update_plan"));
            assert!(
                forwarded.len() + 1 + update.len()
                    <= liftgate_types::provider::AGY_ACP_TOOL_RESULT_SPILL_BYTES
            );
        }
        let after_check = telemetry
            .context_capture_detail(checked["id"].as_str().unwrap())?
            .unwrap()
            .payload;
        assert!(after_check.request.tools_delta_xml.is_none());
        assert_eq!(after_check.injected_system.len(), usize::from(store));
        if let Some(block) = after_check.injected_system.first() {
            assert_eq!(
                block.kind,
                liftgate_types::telemetry::InjectedBlockKind::ProgressReminder
            );
            assert_eq!(
                after_check.upstream_wire.unwrap().forwarded_system_bytes,
                block.text.len()
            );
        }
        let capture = telemetry
            .context_capture_detail(command["id"].as_str().unwrap())?
            .unwrap();
        assert!(capture.prompt_reference.is_some());
        let payload = capture.payload;
        let rules = payload.request.acp_system_append.as_deref().unwrap();
        assert!(rules.contains("tools.exec_command(") && rules.contains("tools.update_plan("));
        assert!(!rules.contains("tools.write_stdin("));
        assert_eq!(rules.contains("image(await tools.view_image("), store);
        let wire = payload.upstream_wire.unwrap();
        let changes = &payload.rewrites;
        assert_eq!(changes.len(), 2);
        assert_eq!(
            wire.raw_system_bytes,
            changes.iter().map(|r| r.original_bytes).sum::<usize>()
        );
        assert_eq!(
            wire.forwarded_system_bytes,
            changes.iter().map(|r| r.rewritten_bytes).sum::<usize>()
                + rules.len()
                + payload.request.tools_delta_xml.as_deref().unwrap().len()
                + payload
                    .injected_system
                    .iter()
                    .map(|b| b.bytes)
                    .sum::<usize>()
        );
        let resumed = telemetry
            .context_capture_detail(answer["id"].as_str().unwrap())?
            .unwrap()
            .payload;
        let resumed_wire = resumed.upstream_wire.unwrap();
        assert_eq!(resumed_wire.raw_system_bytes, 0);
        assert_eq!(resumed_wire.forwarded_system_bytes, 0);
        assert!(changes.iter().any(|r| {
            r.original.contains(WAIT)
                && r.rewritten
                    .as_deref()
                    .is_some_and(|text| text.contains("result_ready=true"))
        }));
        assert!(
            payload
                .request
                .messages
                .iter()
                .flat_map(|msg| &msg.parts)
                .any(|part| matches!(
                    part, liftgate_types::telemetry::CapturedFullPart::Text {
                        text, is_developer_instructions: false, ..
                    } if text.contains(WAIT)
                ))
        );
        let prompts = backend.recorded_prompts.lock().unwrap();
        let [first, followup] = prompts.as_slice() else {
            panic!("expected a follow-up prompt containing the screenshot");
        };
        assert!(first.images.is_empty());
        let registrations = backend.session_mcp_servers.lock().unwrap();
        let server = &registrations
            .iter()
            .find(|(id, _)| *id == first.session_id)
            .unwrap()
            .1[0]
            .name;
        assert!(
            first
                .text_joined
                .contains(&format!("ServerName=`{server}`"))
        );
        assert!(first.text_joined.contains("ToolName=`exec`"));
        assert!(first.text_joined.contains("ToolName=`exec_command`"));
        assert!(first.text_joined.contains("ToolName=`view_image`"));
        assert!(!first.text_joined.contains("/mcp/"));
        assert!(!rules.contains(server));
        assert!(!followup.text_joined.contains("<caller_workspace>"));
        assert!(
            first
                .text_joined
                .contains(liftgate_types::harness_prompt::CODEX_DISTILLED_PROMPT)
        );
        assert!(first.text_joined.contains("Read only the current tab."));
        assert!(
            first
                .text_joined
                .contains("<permissions instructions>Read only.</permissions instructions>")
        );
        assert_eq!(first.text_joined.matches(WAIT).count(), 1);
        assert!(first.text_joined.contains("If update_up_next is available"));
        assert!(first.text_joined.contains("result_ready=true"));
        if store {
            assert!(first.text_joined.contains(session));
        }
        assert!(followup.text_joined.contains("Verified"));
        assert!(!followup.text_joined.contains("iVBOR"));
        assert_eq!(
            followup.images,
            [("image/png".to_owned(), "iVBORw0KGgo=".to_owned())]
        );
    }
    Ok(())
}

#[tokio::test]
async fn openai_responses_stateful_and_stateless_mcp_multi_step_cascade_and_parallel_siblings() {
    let auth_sum_1 = AcpUsage {
        input_tokens: 10_400,
        output_tokens: 600,
        cached_read_tokens: 19_200,
        cached_write_tokens: 0,
        cache_creation: Default::default(),
        thought_tokens: 180,
        total_tokens: 30_200,
    };
    let auth_sum_2 = AcpUsage {
        input_tokens: 8_500,
        output_tokens: 300,
        cached_read_tokens: 7_900,
        cached_write_tokens: 0,
        cache_creation: Default::default(),
        thought_tokens: 80,
        total_tokens: 16_700,
    };

    let local = |name: &str, arguments, expected| McpMockStep::CallTool {
        usage_used: 0,
        thoughts: vec![],
        pre_text_templates: vec![],
        mcp_name: name.to_owned(),
        arguments,
        expect_reply_substrings: expected,
    };

    let backend = Arc::new(MockAcpBackend::new(vec![
        // Session 1: Stateful `previous_response_id` streaming SSE cascade with 2 parallel sibling
        // pops (`U_2 == 0` on second sibling!) + 1 follow-up tool + final reply inside ONE `start_prompt`!
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::OtherServer,
                // The dispatcher must reject a stringified array item without
                // rewriting it into an object or forwarding it to the client.
                local(
                    "call_client_tool",
                    json!({"name":"Read","arguments":{"file_path":"a","ranges":[r#"{"unit":"line"}"#]}}),
                    vec!["ranges[0]", "object"],
                ),
                local(
                    "call_client_tool",
                    json!({"name":"Read","arguments":{"file_path":"a","sources":[{}]}}),
                    vec!["sources[0]", "locator", "recordId"],
                ),
                local(
                    "call_client_tool",
                    json!({"name":"Read","arguments":{"file_path":"a","sources":[{"locator":"src"},null]}}),
                    vec!["sources[1]", "object"],
                ),
                local(
                    "call_client_tool",
                    json!({"name":"Read","arguments":{"file_path":"a","sources":[{"locator":null}]}}),
                    vec!["sources[0].locator", "string"],
                ),
                McpMockStep::CallTool {
                    usage_used: 9_800,
                    thoughts: vec!["Inspecting Cargo.toml and src/lib.rs in parallel.".to_owned()],
                    pre_text_templates: vec![
                        "  ([{thought continues".to_owned(),
                        " silently}])\n".to_owned(),
                    ],
                    mcp_name: "Read".to_owned(),
                    arguments: json!({
                        "file_path": "Cargo.toml",
                        "toolSummary": "Read Cargo.toml"
                    }),
                    expect_reply_substrings: vec!["edition = \"2024\""],
                },
                // Sequential sibling #2 (`maxConcurrent = 1`: `usage_used == 0`, zero LLM call!)
                McpMockStep::CallTool {
                    usage_used: 0,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "Read".to_owned(),
                    arguments: json!({
                        "file_path": "src/lib.rs",
                        "toolSummary": "Read src/lib.rs"
                    }),
                    expect_reply_substrings: vec!["pub mod mcp_bridge;"],
                },
                // Step 3: LLM sees both files (`usage_used = 10_900`) and runs `Bash`
                local(
                    "call_client_tool",
                    json!({"name":"Lookup","arguments":{"id":42}}),
                    vec!["Missing required parameter", "project"],
                ),
                McpMockStep::CallTool {
                    usage_used: 10_900,
                    thoughts: vec!["Running unit tests now.".to_owned()],
                    pre_text_templates: vec![],
                    mcp_name: "Bash".to_owned(),
                    arguments: json!({ "command": "cargo test --locked" }),
                    expect_reply_substrings: vec!["test result: ok. 42 passed"],
                },
                // Step 4: Final answer (`usage_used = 11_800`)
                McpMockStep::FinalReply {
                    usage_used: 11_800,
                    thoughts: vec!["All checks green.".to_owned()],
                    chunks_template: vec![
                        "([{thought continues silently}])".to_owned(),
                        " is a literal. Workspace verified cleanly.".to_owned(),
                    ],
                    final_usage: auth_sum_1,
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
        // Session 2: Stateless `store: false` full-input replay non-streaming cascade
        MockScript::McpInteractive {
            steps: vec![
                local(
                    "Lookup",
                    json!({"project":null}),
                    vec!["requires one of", "path", "id"],
                ),
                local(
                    "Read",
                    json!({"file_path":"README.md","sources":[{"locator":"a"}]}),
                    vec!["sources[0].locator", "minLength=3"],
                ),
                local(
                    "Read",
                    json!({"file_path":"README.md","sources":[{"recordId":"ok","wrong":1}]}),
                    vec!["sources[0].wrong", "not a declared field"],
                ),
                local(
                    "search_client_tools",
                    json!({"names":["Read"],"limit":1}),
                    vec!["ranges", "maxLength", "read_context_spill", "last_key"],
                ),
                local(
                    "Read",
                    json!({"file_path":"README.md","ranges":[null]}),
                    vec!["ranges[0]", "object"],
                ),
                local(
                    "Read",
                    json!({"file_path":"README.md","ranges":[{"typo":1}]}),
                    vec!["ranges[0].typo", "not a declared field", "unit"],
                ),
                local(
                    "Read",
                    json!({"file_path":"README.md","ranges":[{"unit":"char"}]}),
                    vec!["ranges[0].unit", "line"],
                ),
                local(
                    "Read",
                    json!({"file_path":"README.md","ranges":[{"note":"abc"}]}),
                    vec!["ranges[0].note", "maxLength=2"],
                ),
                McpMockStep::CallTool {
                    usage_used: 8_200,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "Read".to_owned(),
                    arguments: json!({ "file_path": "README.md", "ranges":[{"unit":"line","note":"源码"}], "sources":[{"recordId":"ok"}] }),
                    expect_reply_substrings: vec![
                        "# Liftgate",
                        "STOP stage=validation",
                        "receipt: R-42",
                        "    violation: unknown field",
                        "read_context_spill",
                        "end of file",
                    ],
                },
                McpMockStep::FinalReply {
                    usage_used: 8_900,
                    thoughts: vec![],
                    chunks_template: vec!["Stateless MCP continuation succeeded.".to_owned()],
                    final_usage: auth_sum_2,
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
    ]));

    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let spills = TestDir::new().unwrap();
    state.config.spill_dir = Some(spills.0.clone());
    let app = build_router(state.clone());

    let role = format!(
        "Review the caller's repository. {}\nPreserve my custom review scope.\n<permissions instructions>Only read local fixtures.</permissions instructions>",
        "Check each item for compatibility. ".repeat(60)
    );
    let tools_json = json!([
        {
            "type": "function",
            "name": "Read",
            "description": "Read file contents",
            "parameters": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string" },
                    "sources": {"type":"array","items":{"type":"object","additionalProperties":false,
                    "properties":{"locator":{"type":"string","minLength":3},"recordId":{"type":"string"}},"anyOf":[
                        {"required":["locator"]},{"required":["recordId"]}
                    ]}},
                    "ranges": {"type":"array","items":{"type":"object","additionalProperties":false,"properties":{
                        "unit":{"enum":["line","byte"]},"note":{"type":"string","maxLength":2}
                    }}}
                },
                "required": ["file_path"]
            }
        },
        {
            "type": "function",
            "name": "Bash",
            "description": "Execute shell command",
            "parameters": {
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"]
            }
        },
        {
            "type":"function", "name":"Lookup",
            "parameters":{
                "type":"object", "required":["project"],
                "properties":{
                    "project":{"type":"string","nullable":true}, "path":{"type":"string"}, "id":{"type":"integer"}
                },
                "oneOf":[{"required":["path"]},{"required":["id"]}]
            }
        }
    ]);

    // --- Part A: Stateful SSE streaming across 4 HTTP requests inside 1 `start_prompt` ---
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": true,
                        "store": true,
                        "instructions": "Inspect workspace and run tests.",
                        "tools": tools_json,
                        "input": "Check Cargo.toml and src/lib.rs, then run tests."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let r1_events = parse_sse_events(&r1.into_body().collect().await.unwrap().to_bytes());
    assert!(
        !r1_events
            .iter()
            .any(|(event, _)| event == "response.output_text.delta")
    );
    let r1_done = &r1_events
        .iter()
        .find(|(ev, _)| ev == "response.completed")
        .unwrap()
        .1["response"];
    let resp_id_1 = r1_done["id"].as_str().unwrap().to_owned();
    let fc_1 = r1_done["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected Read #1 function_call");
    assert_eq!(fc_1["name"], "Read");
    // Injected `toolSummary` must be stripped!
    let fc_1_args: Value = serde_json::from_str(fc_1["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(fc_1_args, json!({ "file_path": "Cargo.toml" }));
    assert_eq!(r1_done["usage"]["input_tokens_details"]["cached_tokens"], 0);

    // Pool must hold 1 `Suspended` session right now!
    let snap_mid = state.pool.snapshot();
    assert_eq!(snap_mid.suspended_mcp_sessions, 1);
    assert_eq!(snap_mid.idle_cached_sessions, 0);
    assert_eq!(
        snap_mid.sessions[0].state,
        liftgate_types::telemetry::SessionSlotState::Suspended
    );

    // HTTP Request 2: Send `function_call_output` for Read #1 -> immediately pops sibling Read #2 (`U_2 == 0`)!
    let call_id_1 = fc_1["call_id"].as_str().unwrap();
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": true,
                        "store": true,
                        "previous_response_id": resp_id_1,
                        "tools": tools_json,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id_1,
                            "output": "[package]\nname = \"liftgate\"\nedition = \"2024\"\n"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let r2_events = parse_sse_events(&r2.into_body().collect().await.unwrap().to_bytes());
    let r2_done = &r2_events
        .iter()
        .find(|(ev, _)| ev == "response.completed")
        .unwrap()
        .1["response"];
    let resp_id_2 = r2_done["id"].as_str().unwrap().to_owned();
    let fc_2 = r2_done["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("expected sibling Read #2");
    assert_eq!(fc_2["name"], "Read");
    let fc_2_args: Value = serde_json::from_str(fc_2["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(fc_2_args, json!({ "file_path": "src/lib.rs" }));
    assert_eq!(r2_done["usage"]["output_tokens"], 0);

    // HTTP Request 3: Send `function_call_output` for Read #2 -> LLM emits `Bash` (`cached_tokens > 0`)!
    let call_id_2 = fc_2["call_id"].as_str().unwrap();
    let r3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp_id_2,
                        "tools": tools_json,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id_2,
                            "output": "pub mod mcp_bridge;\n"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let r3_json: Value =
        serde_json::from_slice(&r3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let resp_id_3 = r3_json["id"].as_str().unwrap().to_owned();
    assert!(
        r3_json["usage"]["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap()
            > 5_000
    );
    let fc_3 = r3_json["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .unwrap();
    assert_eq!(fc_3["name"], "Bash");

    // HTTP Request 4: Send `function_call_output` for `Bash` -> Final prose answer completes `start_prompt`!
    let call_id_3 = fc_3["call_id"].as_str().unwrap();
    let r4 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": true,
                        "previous_response_id": resp_id_3,
                        "tools": tools_json,
                        "input": [{
                            "type": "function_call_output",
                            "call_id": call_id_3,
                            "output": "\u{1b}[32mtest result: ok. 42 passed\u{1b}[0m\n"
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::OK);
    let r4_json: Value =
        serde_json::from_slice(&r4.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let msg_text = r4_json["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "message")
        .unwrap()["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(
        msg_text,
        "([{thought continues silently}]) is a literal. Workspace verified cleanly."
    );

    // ALL 4 HTTP requests ran inside ONE `start_prompt` RPC with ZERO token drift!
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 1);
    let snap_after_part_a = state.pool.snapshot();
    assert_eq!(snap_after_part_a.suspended_mcp_sessions, 0);
    assert_eq!(snap_after_part_a.idle_cached_sessions, 1);
    assert_eq!(snap_after_part_a.mcp_continuations, 3);
    assert_eq!(snap_after_part_a.total_sessions_created, 1);

    let (metrics_a, _, _, _) = state.telemetry.snapshot_tasks();
    assert_eq!(metrics_a.total_input_tokens, auth_sum_1.input_tokens);
    assert_eq!(metrics_a.total_output_tokens, auth_sum_1.output_tokens);
    assert_eq!(metrics_a.total_cached_tokens, auth_sum_1.cached_read_tokens);
    assert_eq!(metrics_a.total_thought_tokens, auth_sum_1.thought_tokens);

    // --- Part B: Stateless (`store: false`, no `previous_response_id`) full-input replay ---
    state
        .telemetry
        .provider_registry()
        .set_optimization_policy(liftgate_types::provider::OptimizationPolicy {
            tool_virtualization: false,
            ..Default::default()
        })
        .unwrap();
    let mut tools_json = tools_json;
    let schema_notes = "extended documentation ".repeat(720);
    tools_json[0]["parameters"]["properties"]["extra"] =
        json!({"type":"string","description":schema_notes});
    tools_json[0]["parameters"]["properties"]["last_key"] = json!({"type":"string"});
    // A lower-ranked suffix match must not clip the exact schema before storage.
    tools_json.as_array_mut().unwrap().push(json!({
        "type":"function", "name":"MultiRead", "parameters":{"type":"object"}
    }));
    let s1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": false,
                        "instructions": role,
                        "tools": tools_json,
                        "input": [{ "role": "user", "content": "Read README.md" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(s1.status(), StatusCode::OK);
    let s1_json: Value =
        serde_json::from_slice(&s1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let s1_fc = s1_json["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call")
        .unwrap();
    let s1_call_id = s1_fc["call_id"].as_str().unwrap();

    let source = format!(
        "# Liftgate\n{0}STOP stage=validation\nreceipt: R-42\n    violation: unknown field\n{0}end of file",
        "42\tlet a = b;\n".repeat(610)
    );
    let s2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gpt-5.4",
                        "stream": false,
                        "store": false,
                        "instructions": role,
                        "tools": tools_json,
                        "input": [
                            { "role": "user", "content": "Read README.md" },
                            {
                                "type": "function_call",
                                "call_id": s1_call_id,
                                "name": "Read",
                                "arguments": s1_fc["arguments"]
                            },
                            {
                                "type": "function_call_output",
                                "call_id": s1_call_id,
                                "output": source
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(s2.status(), StatusCode::OK);
    let s2_json: Value =
        serde_json::from_slice(&s2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        s2_json["output"][0]["content"][0]["text"],
        "Stateless MCP continuation succeeded."
    );
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 2);
    assert_eq!(state.pool.snapshot().mcp_continuations, 4);
    // An ACP activity and its loopback call describe one client execution,
    // including when the next session registers a different capability URL.
    let sessions = backend.session_mcp_servers.lock().unwrap();
    let [(_, first), (_, second)] = sessions.as_slice() else {
        panic!("expected two MCP registrations");
    };
    assert_ne!(first[0].name, second[0].name);
    let records = state.telemetry.tool_calls(None).records;
    use liftgate_types::telemetry::{ClientToolTransport, ToolCallRoute, ToolCallStatus};
    let (metrics, _, _, recent) = state.telemetry.snapshot_tasks();
    assert_eq!(metrics.xml_fallback.turns, 0);
    assert_eq!(recent.len(), 6);
    assert!(
        recent
            .iter()
            .all(|task| task.tool_transport == ClientToolTransport::Mcp
                && task.xml_fallback.is_none())
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r.route == ToolCallRoute::ZeroRttSearch)
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r.status == ToolCallStatus::PreflightRejected)
            .count(),
        12
    );
    assert_eq!(records.len(), 18);
    let read = records.iter().find(|r| r.call_id == s1_call_id).unwrap();
    assert!(read.output_spilled);
    assert!(read.forwarded_output_bytes.is_some_and(|n| n <= 9_600));
    let search = records
        .iter()
        .find(|r| r.route == ToolCallRoute::ZeroRttSearch)
        .unwrap();
    assert!(search.output_spilled);
    assert!(search.forwarded_output_bytes.is_some_and(|n| n <= 9_600));
    assert_eq!(records.iter().filter(|r| r.output_spilled).count(), 2);
    assert!(std::fs::read_dir(&spills.0).unwrap().flatten().any(|e| {
        std::fs::read_to_string(e.path())
            .is_ok_and(|s| s.contains(&schema_notes) && s.contains("last_key"))
    }));
    let io = state.telemetry.elastic_io_snapshot();
    assert_eq!(io.tool_result_spills_created, 1);
    assert_eq!(io.history_spills_created, 0);
    assert!(
        std::fs::read_dir(&spills.0)
            .unwrap()
            .flatten()
            .any(|e| { std::fs::read_to_string(e.path()).is_ok_and(|saved| saved == source) })
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r.route == ToolCallRoute::ProviderHosted)
            .count(),
        1
    );
    for record in &records {
        if matches!(
            record.route,
            ToolCallRoute::ZeroRttPreflight | ToolCallRoute::ZeroRttSearch
        ) {
            continue;
        }
        assert_eq!(record.status, ToolCallStatus::Ok);
        if record.route == ToolCallRoute::ProviderHosted {
            assert_eq!(record.wire_tool_name, "call_mcp_tool");
            continue;
        }
        assert_eq!(record.route, ToolCallRoute::ClientRoundtrip);
        assert_eq!(record.tool_transport, ClientToolTransport::Mcp);
        let (_, servers) = sessions
            .iter()
            .find(|(sid, _)| Some(sid) == record.session_id.as_ref())
            .unwrap();
        let name = record.client_tool_name.as_deref().unwrap();
        assert_eq!(
            record.wire_tool_name,
            format!("mcp_{}_{name}", servers[0].name)
        );
    }
    let appends = backend.recorded_system_appends.lock().unwrap();
    let rules = appends.last().unwrap();
    assert!(rules.contains("search_client_tools") && !rules.contains("call_client_tool"));
    assert!(appends.iter().any(|append| {
        append.contains("Read(file_path)")
            && append.contains("Bash(command)")
            && !append.contains("MultiEdit")
    }));
    let kept = |text: &str| {
        text.contains("Preserve my custom review scope.")
            && text.contains("Only read local fixtures.")
    };
    let kept_in_system = appends.iter().any(|value| kept(value));
    drop(appends);
    assert!(
        kept_in_system
            || backend
                .recorded_prompts
                .lock()
                .unwrap()
                .iter()
                .any(|prompt| kept(&prompt.text_joined))
    );
}

/// Same stateless Responses transcript on either side of a Pi context hook,
/// with a plain reply, a live MCP suspension or a completed XML tool prompt.
/// The pool can also close the worker in between.
#[tokio::test]
async fn pi_replay_requires_one_scoped_predecessor_and_exact_tool_results()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_types::telemetry::{
        CacheMissReason, LowCacheDiagnosticCause, NoticeDelta, PriorSessionState,
    };

    for mode in ["text", "mcp", "xml"] {
        let suspended = mode == "mcp";
        let tool_call = mode != "text";
        for case in [
            "absent",
            "kept",
            "dropped",
            "dropped-2",
            "dropped-4",
            "partial",
            "over-limit",
            "reaped",
            "reaped-edited",
            "ambiguous",
            "closed",
            "changed",
            "literal",
            "branch",
            "session",
            "unmarked",
            "edited",
            "stale",
            "duplicate",
            "missing",
        ] {
            // Only a completed prompt survives the loss of its worker.
            if !tool_call && matches!(case, "stale" | "duplicate" | "missing")
                || suspended && case == "ambiguous"
            {
                continue;
            }
            let plain = || MockScript::Immediate {
                thoughts: vec![],
                chunks_template: vec!["ack".into()],
            };
            let first = if suspended {
                MockScript::McpInteractive {
                    steps: vec![
                        McpMockStep::CallTool {
                            usage_used: 4000,
                            thoughts: vec![],
                            pre_text_templates: vec![],
                            mcp_name: "Read".into(),
                            arguments: json!({"path":"a"}),
                            expect_reply_substrings: vec!["answer"],
                        },
                        McpMockStep::FinalReply {
                            usage_used: 5000,
                            thoughts: vec![],
                            chunks_template: vec!["ack".into()],
                            final_usage: mock_acp_usage(5000, 32, 0),
                        },
                    ],
                    cancelled_usage: AcpUsage::default(),
                }
            } else if tool_call {
                MockScript::Immediate {
                    thoughts: vec![],
                    chunks_template: vec![r#"<agy_tool_call_{NONCE}>{"name":"Read","arguments":{"path":"a"}}</agy_tool_call_{NONCE}>"#.into()],
                }
            } else {
                plain()
            };
            let mut mock = MockAcpBackend::new(vec![first, plain(), plain()]);
            mock.immediate_result.usage = mock_acp_usage(5000, 32, 0);
            mock.resume_enabled = true.into();
            let backend = Arc::new(mock);
            let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
            let dir = TestDir::new()?;
            state.pool = Arc::new(SessionPool::with_resumable_store_path(
                state.config.limits,
                dir.0.join("resumable-sessions.json"),
            ));
            if mode == "xml" {
                state.config.mcp_tool_bridge.store(false, Ordering::Relaxed);
            }
            let app = build_router(state.clone());
            let send = async |input: &[Value],
                              marker: Option<&str>|
                   -> Result<Value, Box<dyn std::error::Error>> {
                let mut body = json!({
                    "model":"gemini-4-carbon-high", "store":false, "stream":false,
                    "input": input, "prompt_cache_key": "session-a",
                    "tools":[{"type":"function", "name":"Read", "parameters":{"type":"object","properties":{"path":{"type":"string"}}}}]
                });
                if let Some(tag) = marker {
                    body["metadata"] = json!({"liftgate_pi_replay":tag});
                    if case == "session" && tag.ends_with(".2.0") {
                        body["prompt_cache_key"] = json!("session-b");
                    }
                }
                let response = app
                    .clone()
                    .oneshot(
                        Request::post("/v1/responses")
                            .header("content-type", "application/json")
                            .header("x-liftgate-launch", "pi/test")
                            .body(Body::from(body.to_string()))?,
                    )
                    .await?;
                let status = response.status();
                let bytes = response.into_body().collect().await?.to_bytes();
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{case} {}",
                    String::from_utf8_lossy(&bytes)
                );
                let result: Value = serde_json::from_slice(&bytes)?;
                assert!(result["metadata"].get("liftgate_pi_replay").is_none());
                Ok(result)
            };
            let marker = !matches!(case, "absent" | "literal");
            let notices = match case {
                "absent" => 0,
                "dropped-2" | "partial" | "reaped" => 2,
                "dropped-4" => 4,
                "over-limit" => 5,
                _ => 1,
            };
            let mut input = vec![json!({"role":"user","content":"open a"})];
            input.extend((0..notices).map(|i| {
                json!({"role":"user","content":[{"type":"input_text","text":format!("[mem-cue] one turn {i}")}]})
            }));
            let first = format!("v1.00112233445566778899aabbccddeeff.1.{notices}");
            let opening = input.clone();
            let output = send(&opening, marker.then_some(first.as_str())).await?;
            if !suspended {
                let hits = state.telemetry.low_cache_hits();
                assert_eq!(
                    hits.records.first().map(|r| r.diagnostic_cause),
                    Some(LowCacheDiagnosticCause::FirstTurnColdStart),
                    "{mode} {case}"
                );
            }
            match case {
                "changed" => input[1]["content"][0]["text"] = json!("other"),
                "partial" => input.truncate(notices),
                "kept" | "absent" | "unmarked" => {}
                _ => input.truncate(1),
            }
            if matches!(case, "edited" | "reaped-edited") {
                input[0]["content"] = json!("open a ");
            }
            let restored = case == "reaped" && !suspended;
            if case == "closed" {
                assert!(state.pool.close_idle_session("sess_1", backend.as_ref()));
            } else if case.starts_with("reaped") || case == "ambiguous" {
                let reaped = state
                    .pool
                    .reap_expired_idle_sessions(u64::MAX, 1, backend.as_ref());
                assert_eq!(reaped, 1);
            }
            if case == "ambiguous" {
                // The same step again: one candidate is stored, the other live.
                send(&opening, Some(first.as_str())).await?;
            }
            if tool_call {
                let call = output["output"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|i| i["type"] == "function_call"))
                    .ok_or("missing call")?;
                let id = if case == "stale" {
                    "call_stale"
                } else {
                    call["call_id"].as_str().ok_or("missing ID")?
                };
                input.push(call.clone());
                let reply = json!({"type":"function_call_output","call_id":id,"output":"answer"});
                if case == "missing" {
                    input.push(json!({"role":"user", "content":"continue"}));
                } else {
                    input.push(reply.clone());
                    if case == "duplicate" {
                        input.push(reply);
                    }
                }
            } else {
                input.push(json!({"role":"assistant","content":"ack"}));
                input.push(json!({"role":"user","content":"continue"}));
            }
            let next = if case == "branch" {
                "v1.00112233445566778899aabbccddeefa.2.0"
            } else {
                "v1.00112233445566778899aabbccddeeff.2.0"
            };
            send(&input, (marker && case != "unmarked").then_some(next)).await?;
            let warm = restored
                || matches!(
                    case,
                    "absent" | "kept" | "dropped" | "dropped-2" | "dropped-4"
                );
            assert_eq!(
                backend.recorded_resumes.lock().unwrap().len(),
                usize::from(restored),
                "{mode} {case}"
            );
            assert_eq!(
                state.pool.snapshot().mcp_continuations,
                u64::from(warm && suspended),
                "{mode} {case}"
            );
            {
                let prompts = backend.recorded_prompts.lock().unwrap();
                assert_eq!(
                    prompts.len(),
                    match case {
                        "ambiguous" => 3,
                        _ if warm && suspended => 1,
                        _ => 2,
                    },
                    "{mode} {case}"
                );
                assert_eq!(
                    prompts.first().map(|p| &p.session_id) == prompts.last().map(|p| &p.session_id),
                    warm,
                    "{mode} {case}"
                );
                if warm && !suspended {
                    assert!(!prompts[1].text_joined.contains("one turn"));
                }
            }
            if !warm {
                let hits = state.telemetry.low_cache_hits();
                let record = hits.records.first().ok_or("missing cache record")?;
                assert_eq!(
                    record.diagnostic_cause,
                    LowCacheDiagnosticCause::MidConversationColdRebuild
                );
                let miss = record.cache_miss.ok_or("missing structural diagnostic")?;
                if case == "changed" {
                    assert_eq!(miss.first_diff_index, Some(1));
                    assert_eq!(miss.ephemeral_notice_delta, NoticeDelta::Changed);
                    assert_eq!(miss.has_pending_calls, Some(tool_call));
                }
                if matches!(case, "branch" | "session" | "over-limit" | "closed") {
                    assert_eq!(miss.prior_session_state, PriorSessionState::Missing);
                }
                if case == "ambiguous" {
                    assert_eq!(miss.prior_session_state, PriorSessionState::Ambiguous);
                }
                if case == "partial" {
                    assert_eq!(miss.first_diff_index, Some(2));
                    assert_eq!(miss.ephemeral_notice_delta, NoticeDelta::Changed);
                }
                if case == "reaped-edited" && !suspended {
                    assert_eq!(miss.close_reason, CacheMissReason::PrefixMismatch);
                    assert_eq!(miss.first_diff_index, Some(0));
                }
                if matches!(case, "stale" | "duplicate" | "missing") {
                    assert_eq!(miss.close_reason, CacheMissReason::PendingCallsMismatch);
                    assert_eq!(miss.ephemeral_notice_delta, NoticeDelta::Dropped);
                }
            }
            if case == "dropped" || restored {
                send(&input, Some(next)).await?;
                assert_eq!(
                    state.pool.snapshot().mcp_continuations,
                    u64::from(suspended)
                );
                assert_ne!(
                    backend
                        .recorded_prompts
                        .lock()
                        .unwrap()
                        .last()
                        .map(|p| p.session_id.as_str()),
                    Some("sess_1")
                );
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn workspace_routing_tracks_the_installed_cli() -> Result<(), Box<dyn std::error::Error>> {
    use liftgate_provider_instances::AgySessionFolder;
    use liftgate_server::{
        acp_client::{BinarySwapGuard, LiveAcpClient, LiveAcpConfig},
        agy_instances::AgyBackendPool,
    };
    use std::{fs, os::unix::fs::PermissionsExt};

    let dir = TestDir::new()?;
    let data = dir.0.join(".gemini/antigravity-cli");
    fs::create_dir_all(&data)?;
    fs::write(data.join("kept"), "")?;
    let program = dir.0.join("agy");
    let current = include_str!("../../../liftgate/tests/fixtures/agy.py");
    let broken = "#!/bin/sh\nexit 1\n";
    // Each would run its own main agent. The first says nothing about it.
    let [blind, old] = ["FINDS_AGENTS", "TAKES_AGENT"]
        .map(|name| current.replace(&format!("{name} = True"), &format!("{name} = False")));
    let install = |source: &str| {
        fs::write(&program, source)?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
    };
    install(&blind)?;
    let folder = AgySessionFolder::new(&dir.0, data);
    let mut primary = LiveAcpClient::spawn_and_init(LiveAcpConfig {
        binary_path: program.clone(),
        extra_args: vec![],
        client_workspace: false,
        session_cwd: dir.0.clone(),
        spill_dir: None,
        limits: GatewayLimits::default(),
        agy_proxy: None,
        auto_update_enabled: false,
        home: None,
        folder: Some(folder.clone()),
    })
    .await?;
    let peer = primary.add_workspace_peer();
    let primary = Arc::new(primary);
    let mut state = test_state_with_mcp(Arc::new(Arc::clone(&primary)), 30, None).await;
    state.agy_backends = Arc::new(
        AgyBackendPool::single(Arc::clone(&state.backend))
            .with_client_workspace(Some(Arc::new(Arc::clone(&peer)))),
    );
    let pool = Arc::clone(&state.pool);
    let app = build_router(state);
    let refusal = "this agy does not take Liftgate's agents";
    let starts = || fs::read_to_string(dir.0.join("starts")).map_or(0, |log| log.lines().count());
    for (by_gateway, replacement, expected) in [
        (true, None, refusal),
        (true, Some(&*old), refusal),
        (true, Some(current), "client-pong"),
        (true, Some(broken), "client-pong"),
        (true, Some(&*blind), "client-pong"),
        // Someone else replaces it while it runs. A new session is a process of the new file.
        (false, Some(&*blind), refusal),
        (false, Some(current), "client-pong"),
    ] {
        if let Some(source) = replacement.filter(|_| !by_gateway) {
            install(source)?;
        }
        if let Some(source) = replacement.filter(|_| by_gateway) {
            let swapped = primary
                .hot_swap_binary_when_idle(
                    &pool,
                    None,
                    || true,
                    |path| {
                        let backup = path.with_extension("previous");
                        fs::rename(path, &backup)?;
                        let guard = BinarySwapGuard::new(path.to_owned(), Some(backup));
                        install(source)?;
                        Ok(guard)
                    },
                )
                .await;
            if source == current {
                assert!(swapped?.is_some());
            } else {
                assert!(swapped.is_err());
            }
        }
        let body = json!({
            "model": "gemini-4-carbon-high",
            "messages": [{"role":"user", "content":"ping"}],
            "tools": [
                {"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{}}}},
                {"type":"function","function":{"name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}},
                {"type":"function","function":{"name":"write","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}}}}}
            ]
        });
        // A verbatim prompt describes no tool. Only the usual agent names them all.
        let verbatim = if expected == refusal {
            refusal
        } else {
            "gateway-pong"
        };
        let before = starts();
        for (path, expected) in [
            ("/p/agy@passthrough/v1/chat/completions", verbatim),
            ("/v1/chat/completions", expected),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))?,
                )
                .await?;
            let json: Value = serde_json::from_slice(&res.into_body().collect().await?.to_bytes())?;
            if expected == refusal {
                let message = json["error"]["message"].as_str().unwrap_or_default();
                assert!(message.contains(refusal), "{json}");
                // No session started without the agent.
                assert_eq!(starts(), before);
                continue;
            }
            assert_eq!(json["choices"][0]["message"]["content"], expected, "{json}");
        }

        if !by_gateway || replacement != Some(current) {
            continue;
        }
        // The first notice extends this client's ordinary session with a
        // smaller catalog. The next step must still select the same worker
        // when the hidden notice disappears from the wire.
        let reused = pool.snapshot().total_sessions_reused;
        let mut input = vec![
            json!({"role":"user","content":"ping"}),
            json!({"role":"assistant","content":expected}),
            json!({"role":"user","content":"look up a"}),
            json!({"role":"user","content":[{"type":"input_text","text":"[mem-cue] once"}]}),
        ];
        for step in ["1.1", "2.0"] {
            if step == "2.0" {
                input.pop();
                input.push(json!({"role":"assistant","content":expected}));
                input.push(json!({"role":"user","content":"continue"}));
            }
            let request = json!({
                "model": "gemini-4-carbon-high", "store":false, "stream":false,
                "input":input, "prompt_cache_key":"session-a",
                "metadata":{"liftgate_pi_replay":format!("v1.00112233445566778899aabbccddeeff.{step}")},
                "tools":[{"type":"function","name":"lookup","parameters":{"type":"object","properties":{}}}]
            });
            let res = app
                .clone()
                .oneshot(
                    Request::post("/v1/responses")
                        .header("content-type", "application/json")
                        .header("x-liftgate-launch", "pi/test")
                        .body(Body::from(request.to_string()))?,
                )
                .await?;
            let reply: Value =
                serde_json::from_slice(&res.into_body().collect().await?.to_bytes())?;
            assert_eq!(
                reply["output"][0]["content"][0]["text"], expected,
                "{step}: {reply}"
            );
        }
        assert_eq!(pool.snapshot().total_sessions_reused, reused + 2);
    }
    // A request that names just the last answer can change the agent too. The folder is there
    // again for each new session.
    fs::remove_dir_all(dir.0.join("agy-sessions"))?;
    let mut previous = Value::Null;
    for (mode, expected) in [("agy", "client-pong"), ("agy@passthrough", "gateway-pong")] {
        let request = json!({
            "model": "gemini-4-carbon-high", "input":"ping", "previous_response_id":previous,
            "tools":[
                {"type":"function","name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"}}}},
                {"type":"function","name":"write","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}}}}
            ]
        });
        let res = app
            .clone()
            .oneshot(
                Request::post(format!("/p/{mode}/v1/responses"))
                    .header("content-type", "application/json")
                    .body(Body::from(request.to_string()))?,
            )
            .await?;
        let reply: Value = serde_json::from_slice(&res.into_body().collect().await?.to_bytes())?;
        assert_eq!(
            reply["output"][0]["content"][0]["text"], expected,
            "{mode}: {reply}"
        );
        previous = reply["id"].clone();
    }
    let agents = folder.path().join("config/agents");
    assert_eq!(fs::read_dir(agents)?.count(), 2);
    peer.shutdown().await;
    primary.shutdown().await;
    Ok(())
}

/// A Responses client may send only what is new and name the answer that it goes on from: the last
/// one, an earlier one, or at each step of a tool loop the one before it. In what it sends again it
/// may just refer to answers and calls. It still can after a restart of the gateway.
#[tokio::test]
async fn a_named_answer_brings_its_conversation() -> Result<(), Box<dyn std::error::Error>> {
    use liftgate_server::provider_runtime::ProviderRuntimeRegistry;

    let says = |text: &str| MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec![text.to_owned()],
    };
    let reads = |path: &str, result: &'static str| McpMockStep::CallTool {
        usage_used: 9_000,
        thoughts: vec![],
        // Always the same words, so they tell no turn from another.
        pre_text_templates: vec!["One moment.".to_owned()],
        mcp_name: "read".to_owned(),
        arguments: json!({"path":path}),
        expect_reply_substrings: vec![result],
    };
    let dir = TestDir::new()?;
    let start = async |scripts| -> Result<_, Box<dyn std::error::Error>> {
        let backend = Arc::new(MockAcpBackend::new(scripts));
        let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
        let any_model = ModelId::fallback_primary();
        let registry = ProviderRuntimeRegistry::load_from_dir(&dir.0, &any_model, None)?;
        state.telemetry.set_provider_registry(Arc::new(registry));
        Ok((backend, state.clone(), build_router(state)))
    };
    let ask = async |app: &axum::Router, previous: &Value, input: Value| {
        let stream = previous.is_string();
        let body = json!({
            "model":"gemini-4-carbon-high", "previous_response_id":previous, "input":input,
            "instructions":previous.is_string().then_some("Be brief."), "stream":stream,
            "tools":[{"type":"function","name":"read","parameters":{
                "type":"object","properties":{"path":{"type":"string"}}
            }}]
        });
        let request = Request::post("/v1/responses")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .map_err(axum::Error::new)?;
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let reply = if stream && status.is_success() {
            let (_, last) = parse_sse_events(&bytes).pop().unwrap();
            last["response"].clone()
        } else {
            serde_json::from_slice(&bytes).map_err(axum::Error::new)?
        };
        Ok::<_, axum::Error>((status, reply))
    };

    let reader = |steps: Vec<McpMockStep>, last: &str| MockScript::McpInteractive {
        steps: steps
            .into_iter()
            .chain([McpMockStep::FinalReply {
                usage_used: 9_500,
                thoughts: vec![],
                chunks_template: vec![last.to_owned()],
                final_usage: AcpUsage::default(),
            }])
            .collect(),
        cancelled_usage: AcpUsage::default(),
    };
    let sources = || {
        let steps = vec![
            reads("src/lib.rs", "pub mod"),
            reads("src/main.rs", "fn main"),
        ];
        reader(steps, "Read.")
    };
    let (backend, state, app) = start(vec![
        reader(vec![reads("notes.md", "a bird")], "Noted."),
        sources(),
        says("Eight letters."),
        says("It was BLUEBIRD."),
        says("A bird."),
        says("A cat."),
        sources(),
    ])
    .await?;
    // What the client sends of an answer that calls a tool, with the result.
    let answered = |reply: &Value, output: &str| {
        let mut items = reply["output"].as_array().unwrap().clone();
        let call = &items.last().unwrap()["call_id"];
        assert!(call.is_string(), "{reply}");
        items.push(json!({"type":"function_call_output","call_id":call,"output":output}));
        items
    };
    let refer = |items: Vec<Value>| {
        items.into_iter().map(|item| match &item["id"] {
            Value::String(id) => json!({"type":"item_reference","id":id}),
            _ => item,
        })
    };
    let (_, note) = ask(&app, &Value::Null, json!("The word is BLUEBIRD")).await?;
    // This client also repeats the call that it answers, but not what was said before it.
    let result = answered(&note, "a bird").split_off(1);
    let (_, first) = ask(&app, &note["id"], json!(result)).await?;
    let question = json!({"role":"user","content":"Read the library"});
    let (_, waiting) = ask(&app, &first["id"], json!([question])).await?;
    // Others go on from the first answer, while a call of its conversation waits.
    let last_prompt = |backend: &MockAcpBackend| {
        let prompts = backend.recorded_prompts.lock().unwrap();
        prompts.last().unwrap().text_joined.clone()
    };
    let recall = json!({"role":"user","content":"What was the word?"});
    let noted = json!({"role":"assistant","content":"Noted."});
    let go_on = json!({"role":"user","content":"Go on"});
    let mut again = answered(&note, "a cat");
    again.extend([noted.clone(), recall.clone()]);
    for (input, new) in [
        (json!([recall]), None),
        // This one repeats the answer that it names. That is not the whole conversation.
        (json!([noted, recall]), None),
        // An equal answer to another question is another one, or after another result.
        (json!([go_on, noted, recall]), Some("Go on")),
        (json!(again), Some("a cat")),
    ] {
        let (status, reply) = ask(&app, &first["id"], input).await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let prompt = last_prompt(&backend);
        for part in ["BLUEBIRD", "a bird", "Be brief.", "What was the word?"]
            .into_iter()
            .chain(new)
        {
            assert_eq!(prompt.matches(part).count(), 1, "{part}: {prompt}");
        }
        let count = 1 + usize::from(new.is_some());
        assert_eq!(prompt.matches("Noted.").count(), count, "{prompt}");
        assert!(!prompt.contains("Read the library"), "{prompt}");
        // The instructions first came with a result. They wait for the next question.
        assert!(prompt.find("Be brief.") > prompt.find("Noted."), "{prompt}");
    }
    // Another one asks the same question, so an equal call waits in its session.
    ask(&app, &first["id"], json!([question])).await?;
    // Some clients name the same answer at each step of a loop, and send all that came after it,
    // but not what was said before a call.
    let mut steps = vec![question];
    steps.extend(answered(&waiting, "pub mod").split_off(1));
    let (_, next) = ask(&app, &first["id"], json!(steps)).await?;
    steps.extend(refer(answered(&next, "fn main")));
    let (_, read) = ask(&app, &first["id"], json!(steps)).await?;
    assert_eq!(read["output"][0]["content"][0]["text"], "Read.", "{read}");
    assert_eq!(state.pool.snapshot().mcp_continuations, 3);
    let registry = state.telemetry.provider_registry();
    registry.responses().flush().await;

    let (backend, _, app) = start((0..8).map(|_| says("Hello.")).collect()).await?;
    steps.extend(refer(read["output"].as_array().unwrap().clone()));
    steps.push(json!({"role":"user","content":"After the restart"}));
    let mut whole = vec![json!({"role":"user","content":"The word is BLUEBIRD"})];
    whole.extend(refer(answered(&note, "a bird")));
    whole.extend(refer(first["output"].as_array().unwrap().clone()));
    let all = [whole.as_slice(), &steps].concat();
    whole.push(json!({"role":"user","content":"After the restart"}));
    let unknown = json!("resp_unknown");
    let mut last = Value::Null;
    for (previous, input, others) in [
        (&read["id"], json!("After the restart"), true),
        // This one repeats the end of the conversation, but not how it began. The next ones send
        // all of it, and then need no name for it.
        (&read["id"], json!(steps), true),
        (&read["id"], json!(all), true),
        (&first["id"], json!(whole), false),
        (&unknown, json!(whole), false),
    ] {
        let (status, reply) = ask(&app, previous, input).await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        last = reply;
        let prompt = last_prompt(&backend);
        for part in [
            "Be brief.",
            "BLUEBIRD",
            "notes.md",
            "a bird",
            "Noted.",
            "After the restart",
        ] {
            assert_eq!(prompt.matches(part).count(), 1, "{part}: {prompt}");
        }
        for part in ["Read the library", "pub mod", "fn main", "Read."] {
            let count = prompt.matches(part).count();
            assert_eq!(count, usize::from(others), "{part}: {prompt}");
        }
    }
    // The session that has the conversation gets only what is new.
    whole.extend(refer(last["output"].as_array().unwrap().clone()));
    whole.push(recall);
    ask(&app, &last["id"], json!(whole)).await?;
    let prompt = last_prompt(&backend);
    assert!(prompt.contains("What was the word?"), "{prompt}");
    assert!(!prompt.contains("BLUEBIRD"), "{prompt}");
    // The first instructions stand in front of the question, not between a call and its result.
    let mut input = answered(&note, "a bird").split_off(2);
    input.push(json!({"role":"user","content":"What was the word?"}));
    ask(&app, &note["id"], json!(input)).await?;
    let prompt = last_prompt(&backend);
    let places = ["notes.md", "a bird", "Be brief.", "What was"].map(|part| prompt.find(part));
    assert!(places[0].is_some() && places.is_sorted(), "{prompt}");
    // The model gets a note for an answer that is not stored, but none for its thoughts. A result
    // keeps a call in front of it. An ID can be anything where it is no reference.
    let mut lost = ["msg_unknown", "msg_unknown", "rs_unknown", "fc_unknown"]
        .map(|id| json!({"id":id}))
        .to_vec();
    lost.push(json!({"type":"function_call_output","call_id":"call_1","output":"<b>a cat</b>"}));
    lost.push(json!({"role":"user","content":"What was it?","id":7}));
    ask(&app, &Value::Null, json!(lost)).await?;
    let prompt = last_prompt(&backend);
    for part in [
        "answer of yours belongs here",
        "id=call_1 name=earlier_call]",
        "Result id=call_1 status=ok]:\n<b>a cat</b>\n[End",
    ] {
        assert_eq!(prompt.matches(part).count(), 1, "{part}: {prompt}");
    }
    let (status, refused) = ask(&app, &unknown, json!("Hello?")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["error"]["code"], "previous_response_not_found");
    assert_eq!(backend.recorded_prompts.lock().unwrap().len(), 8);
    Ok(())
}

/// WrongStack changes messages that it already sent: live state leaves the message it came with,
/// suggested next steps leave the reply, and a question on the side leaves no trace.
#[tokio::test]
async fn a_wrongstack_conversation_stays_in_one_agy_session()
-> Result<(), Box<dyn std::error::Error>> {
    let read = |expected| McpMockStep::CallTool {
        usage_used: 9_000,
        thoughts: vec![],
        pre_text_templates: vec![],
        mcp_name: "read".to_owned(),
        arguments: json!({"path":"src/lib.rs"}),
        expect_reply_substrings: expected,
    };
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::McpInteractive {
        steps: vec![
            read(vec![
                "file 1",
                "[live_context]\n\n[completed_work]\n- file 1\n\n(Blocks that did not change",
            ]),
            read(vec!["file 2", "- file 2"]),
            McpMockStep::FinalReply {
                usage_used: 9_500,
                thoughts: vec![],
                chunks_template: vec![
                    "Fixed.\n\n<nextsteps>\n1. Run the tests\n</nextsteps>".to_owned(),
                ],
                final_usage: AcpUsage::default(),
            },
        ],
        cancelled_usage: AcpUsage::default(),
    }]));
    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let app = build_router(state.clone());
    let text = |text: &str| json!({"type":"text","text":text});
    let gate = text("[nextsteps_gate]\nopen todos = 0\n[/nextsteps_gate]");
    // The history stays as it is. Only the request carries the live state.
    let send = async |history: &[Value], live: &[Value]| -> Result<Value, axum::Error> {
        let mut messages = history.to_vec();
        if !live.is_empty()
            && let Some(parts) = messages
                .last_mut()
                .and_then(|m| m["content"].as_array_mut())
        {
            parts.push(text("[live_context]"));
            parts.extend_from_slice(live);
        }
        let body = json!({
            "model":"gemini-4-carbon-high", "max_tokens":8192, "messages":messages,
            "system":"After [live_context], the blocks contain live session state.",
            "tools":[{"name":"read","input_schema":{
                "type":"object","properties":{"path":{"type":"string"}}
            }}]
        });
        let request = Request::post("/v1/messages")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .map_err(axum::Error::new)?;
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await?.to_bytes();
        serde_json::from_slice(&bytes).map_err(axum::Error::new)
    };

    let mut history = vec![json!({"role":"user","content":[text("Fix the bug")]})];
    let mut live = vec![gate.clone()];
    let mut reply = send(&history, &live).await?;
    for n in 1..=2 {
        let id = &reply["content"][0]["id"];
        assert!(id.is_string(), "{reply}");
        history.push(json!({"role":"assistant","content":reply["content"]}));
        history.push(json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":format!("file {n}")}
        ]}));
        live = vec![text(&format!("[completed_work]\n- file {n}")), gate.clone()];
        reply = send(&history, &live).await?;
        assert_eq!(state.pool.snapshot().mcp_continuations, n);
    }
    assert!(
        reply["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("<nextsteps>")
    );

    history.push(json!({"role":"assistant","content":[text("Fixed.")]}));
    history.push(json!({"role":"user","content":[text("Now the docs")]}));
    reply = send(&history, &live).await?;
    history.push(json!({"role":"assistant","content":reply["content"]}));
    let mut aside = history.clone();
    aside.push(json!({"role":"user","content":[text("[nextsteps_required]\nReply with one of:")]}));
    send(&aside, &[]).await?;
    history.push(json!({"role":"user","content":[text("Thanks")]}));
    send(&history, &live).await?;

    let prompts = backend.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 4);
    assert!(
        prompts
            .iter()
            .all(|p| p.session_id == prompts[0].session_id)
    );
    assert!(!prompts[3].text_joined.contains("Now the docs"));
    Ok(())
}

/// The same labels mean nothing in a conversation that is not WrongStack's: they are what the
/// person or the model wrote, and a change to them makes another conversation.
#[tokio::test]
async fn only_wrongstack_may_change_what_it_already_sent() -> Result<(), Box<dyn std::error::Error>>
{
    let text = |text: &str| json!({"type":"text","text":text});
    let history = |state: &str, steps: &str| {
        json!([
            {"role":"user","content":[text("Explain"), text("[live_context]"), text(state)]},
            {"role":"assistant","content":[text(&format!("Done.\n\n<nextsteps>\n{steps}\n</nextsteps>"))]},
            {"role":"user","content":[text("Thanks")]},
        ])
    };
    let wrongstack = "After [live_context], the blocks contain live session state.";
    let other = "The person writes about WrongStack's [live_context].";
    for (system, state, steps, same_session) in [
        (wrongstack, "plan A", "1. Test", true),
        (wrongstack, "plan B", "1. Test", true),
        (wrongstack, "plan A", "1. Ship", true),
        (other, "plan A", "1. Test", true),
        (other, "plan B", "1. Test", false),
        (other, "plan A", "1. Ship", false),
    ] {
        let backend = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Done.\n\n<nextsteps>\n1. Test\n</nextsteps>".to_owned()],
        }]));
        let app = build_router(test_state_with_mcp(Arc::clone(&backend), 30, None).await);
        let first = json!([history("plan A", "")[0]]);
        for messages in [first, history(state, steps)] {
            let body = json!({
                "model":"gemini-4-carbon-high", "max_tokens":8192,
                "system":system, "messages":messages,
            });
            let request = Request::post("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?;
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.into_body().collect().await?;
        }
        let prompts = backend.recorded_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!(
            prompts[0].session_id == prompts[1].session_id,
            same_session,
            "{system} {state} {steps}"
        );
    }
    Ok(())
}
