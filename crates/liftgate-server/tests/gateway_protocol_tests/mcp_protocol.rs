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

#[tokio::test]
async fn agy_resume_registers_current_tools_after_a_tool_free_step()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = TestDir::new()?;
    let path = dir.0.join("resumable-sessions.json");
    let backend = Arc::new(MockAcpBackend::new(Vec::new()));
    backend.resume_enabled.store(true, Ordering::SeqCst);
    let mut state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    let mut messages = vec![json!({"role":"user","content":"Ready?"})];
    let hub = Arc::clone(&state.telemetry);
    let mut send = async |messages: &[Value],
                          choice: Value|
           -> Result<_, Box<dyn std::error::Error>> {
        state.pool = Arc::new(SessionPool::with_resumable_store_path(
            state.config.limits,
            path.clone(),
        ));
        let body = json!({
            "model":"gemini-4-carbon-high",
            "messages":messages,
            "tools":[{"type":"function","function":{"name":"lookup.code","parameters":{"type":"object"}}}],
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
    assert_eq!(send(&messages, json!("none")).await?, StatusCode::OK);
    assert_eq!(
        hub.snapshot_tasks().3[0].tool_transport,
        liftgate_types::telemetry::ClientToolTransport::None
    );
    messages.extend([
        json!({"role":"assistant","content":"OK"}),
        json!({"role":"user","content":"Get the code"}),
    ]);
    let named = json!({"type":"function","function":{"name":"lookup.code"}});
    // The text-only mock must still be rejected on a required step.
    assert_eq!(send(&messages, named).await?, StatusCode::BAD_GATEWAY);
    assert_eq!(
        hub.snapshot_tasks().3[0].tool_transport,
        liftgate_types::telemetry::ClientToolTransport::Mcp
    );
    let resumes = backend.recorded_resumes.lock().unwrap();
    let [(_, append, servers)] = resumes.as_slice() else {
        panic!("expected one session/resume")
    };
    let name = &servers[0].name;
    assert!(append.contains("lookup__code") && !append.contains(name));
    assert_ne!(
        backend.session_mcp_servers.lock().unwrap()[0].1[0].name,
        *name
    );
    let prompts = backend.recorded_prompts.lock().unwrap();
    assert!(
        prompts[1]
            .text_joined
            .contains(&format!("ServerName={name}"))
    );
    assert!(prompts[1].text_joined.contains("ToolName=lookup__code"));
    Ok(())
}

#[tokio::test]
async fn codex_desktop_preserves_commentary_and_screenshot_across_an_mcp_call()
-> Result<(), Box<dyn std::error::Error>> {
    const CELL: &str = "const cmds = ['a','b',...Array(12).fill('c')]; const rs = await Promise.all(cmds.map(cmd => tools.exec_command({cmd}))); for (const r of rs) text(r.session_id ? r : r.output)";
    const AMBIGUOUS_HITS: &str = "deep/path/report:4:needle\ndeep/path/report-12-copy:7:needle\n";
    const WAIT: &str = "In Persistent mode, when the requested result is ready and only follow-up monitoring remains, share the usable result in chat. Before waiting, call update_up_next with result_ready: true, a short status, and a history_summary describing the result and next check. Correct any validation error before waiting. Omit result_ready for earlier waits and all later checks.";
    for store in [false, true] {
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
        let inspected = send(&body).await?;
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
        thought_tokens: 180,
        total_tokens: 30_200,
    };
    let auth_sum_2 = AcpUsage {
        input_tokens: 8_500,
        output_tokens: 300,
        cached_read_tokens: 7_900,
        cached_write_tokens: 0,
        thought_tokens: 80,
        total_tokens: 16_700,
    };

    let backend = Arc::new(MockAcpBackend::new(vec![
        // Session 1: Stateful `previous_response_id` streaming SSE cascade with 2 parallel sibling
        // pops (`U_2 == 0` on second sibling!) + 1 follow-up tool + final reply inside ONE `start_prompt`!
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::OtherServer,
                McpMockStep::CallTool {
                    usage_used: 9_800,
                    thoughts: vec!["Inspecting Cargo.toml and src/lib.rs in parallel.".to_owned()],
                    pre_text_templates: vec![],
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
                    chunks_template: vec!["Workspace verified cleanly.".to_owned()],
                    final_usage: auth_sum_1,
                },
            ],
            cancelled_usage: AcpUsage::default(),
        },
        // Session 2: Stateless `store: false` full-input replay non-streaming cascade
        MockScript::McpInteractive {
            steps: vec![
                McpMockStep::CallTool {
                    usage_used: 8_200,
                    thoughts: vec![],
                    pre_text_templates: vec![],
                    mcp_name: "Read".to_owned(),
                    arguments: json!({ "file_path": "README.md" }),
                    expect_reply_substrings: vec!["# Liftgate"],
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

    let state = test_state_with_mcp(Arc::clone(&backend), 30, None).await;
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
                "properties": { "file_path": { "type": "string" } },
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
    assert_eq!(msg_text, "Workspace verified cleanly.");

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
                                "output": "# Liftgate\nFast ACP gateway.\n"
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
    assert_eq!(records.len(), 5);
    assert_eq!(
        records
            .iter()
            .filter(|r| r.route == ToolCallRoute::ProviderHosted)
            .count(),
        1
    );
    for record in &records {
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

#[cfg(unix)]
#[tokio::test]
async fn workspace_routing_tracks_the_installed_cli() -> Result<(), Box<dyn std::error::Error>> {
    use liftgate_provider_instances::AgyClientWorkspace;
    use liftgate_server::{
        acp_client::{BinarySwapGuard, LiveAcpClient, LiveAcpConfig},
        agy_instances::AgyBackendPool,
    };
    use std::{fs, os::unix::fs::PermissionsExt};

    let dir = TestDir::new()?;
    let workspace = AgyClientWorkspace::create_in(&dir.0)?;
    let program = dir.0.join("agy");
    let current = include_str!("../../../liftgate/tests/fixtures/agy.py");
    let broken = "#!/bin/sh\nexit 1\n";
    let legacy = current.replace("  --agent ", "  --agent-log ");
    let install = |source: &str| {
        fs::write(&program, source)?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
    };
    install(&legacy)?;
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
    })
    .await?;
    let peer = primary.add_workspace_peer(workspace.path().to_owned());
    let primary = Arc::new(primary);
    let mut state = test_state_with_mcp(Arc::new(Arc::clone(&primary)), 30, None).await;
    state.agy_backends = Arc::new(
        AgyBackendPool::single(Arc::clone(&state.backend))
            .with_client_workspace(Some(Arc::new(Arc::clone(&peer)))),
    );
    let pool = Arc::clone(&state.pool);
    let app = build_router(state);
    for (replacement, expected) in [
        (None, "gateway-pong"),
        (Some(current), "client-pong"),
        (Some(broken), "client-pong"),
        (Some(&legacy), "gateway-pong"),
    ] {
        if let Some(source) = replacement {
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
            if source == broken {
                assert!(swapped.is_err());
            } else {
                assert!(swapped?.is_some());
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
        let res = app
            .clone()
            .oneshot(
                Request::post("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        let json: Value = serde_json::from_slice(&res.into_body().collect().await?.to_bytes())?;
        assert_eq!(json["choices"][0]["message"]["content"], expected, "{json}");
    }
    peer.shutdown().await;
    primary.shutdown().await;
    Ok(())
}
