use liftgate_provider_grok_bot::testing::{MockGrokBot, Reply};

use super::*;

/// A registry whose Grok Bot instances (`id`, mock) sign in with a stored token.
fn grok_bot_registry(instances: &[(&str, &MockGrokBot)]) -> ProviderRuntimeRegistry {
    let mut cfg = ProviderRegistryConfig::default();
    let profiles: Vec<_> = instances
        .iter()
        .map(|(id, mock)| {
            let mut profile = ProviderProfileConfig::builtin(
                ProviderId::try_new(id).unwrap(),
                ProviderDriverKind::GrokBot,
            );
            profile.endpoint = Some(mock.url.clone());
            profile.auth = ApiKeySource::Stored;
            cfg.upsert(profile.clone());
            profile
        })
        .collect();
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);
    for profile in profiles {
        registry
            .upsert_provider(profile, Some("test-access-token".to_owned()))
            .unwrap();
    }
    registry
}

async fn post(router: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn read_file_reply() -> Reply {
    Reply::ToolCall {
        name: "read_file".into(),
        args: json!({ "path": "Cargo.toml" }),
        then: "A workspace.".into(),
    }
}

fn read_file_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "path": { "type": "string" } },
        "required": ["path"]
    })
}

#[tokio::test]
async fn grok_bot_runs_a_client_tool_round_over_responses_on_one_bot() {
    let mock = MockGrokBot::start().await;
    mock.reply([read_file_reply()]);
    let dir = std::env::temp_dir().join(format!("lg-history-{}", uuid::Uuid::new_v4()));
    let (router, native) =
        build_test_router(grok_bot_registry(&[("grok-bot", &mock)]), Some(dir.clone()));
    let tools = json!([{
        "type": "function",
        "name": "read_file",
        "description": "Read a file",
        "parameters": read_file_schema(),
    }]);

    let (status, first) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({ "model": "grok-bot-auto", "input": "Inspect Cargo.toml", "tools": tools, "stream": false }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let call = first["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap_or_else(|| panic!("a function call: {first}"));
    assert_eq!(call["name"], "read_file");
    use liftgate_types::telemetry::ClientToolTransport;
    let (metrics, _, _, recent) = native.snapshot_tasks();
    assert_eq!(metrics.xml_fallback.turns, 0);
    assert_eq!(recent[0].tool_transport, ClientToolTransport::Mcp);

    let (status, second) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model": "grok-bot-auto",
            "previous_response_id": first["id"],
            "input": [{ "type": "function_call_output", "call_id": call["call_id"], "output": format!("[workspace]\n{}\nEND", "字".repeat(50_000)) }],
            "tools": tools,
            "stream": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert!(second.to_string().contains("A workspace."), "{second}");
    assert_eq!(mock.bots_created(), 1);
    assert_eq!(
        mock.sent().len(),
        1,
        "the output went back as the tool's answer"
    );
    assert!(mock.sent()[0].text.contains("<api_gateway_bridge_rules>"));
    assert!(
        mock.submitted()[0]
            .desktop_mcp_result
            .as_ref()
            .is_some_and(|r| r.result_json.contains("[workspace]")
                && r.result_json.contains("END")
                && r.result_json.contains("read_context_spill")
                && r.result_json.len() < 100_000)
    );

    // The next turn settles before its assistant row reaches the watch. It must recover
    // that message once, without re-sending the user message or starting another bot.
    mock.reply([Reply::TranscriptOnly("Recovered reply.".into())]);
    let (status, third) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model": "grok-bot-auto",
            "previous_response_id": second["id"],
            "input": "And then?",
            "tools": tools,
            "stream": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{third}");
    assert_eq!(
        third["output"]
            .to_string()
            .matches("Recovered reply.")
            .count(),
        1,
        "{third}"
    );
    assert_eq!(mock.bots_created(), 1);
    assert_eq!(mock.sent().len(), 2);

    // A preview alone must not become a successful, resumable reply.
    mock.reply([Reply::PreviewOnly("Partial text".into())]);
    let (status, partial) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model": "grok-bot-auto",
            "previous_response_id": third["id"],
            "input": "Finish that thought.",
            "tools": tools,
            "stream": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{partial}");
    assert_eq!(partial["error"]["code"], "upstream_error");
    assert_eq!(mock.sent().len(), 3);
    // A warm bot created without a catalog cannot mount a plugin retroactively.
    // Its next request can still use XML, even on a plugin-capable account.
    mock.reply([
        Reply::Text("Ready.".into()),
        Reply::XmlReply {
            first: String::new(),
            template: r#"<agy_tool_call_$nonce>{"name":"read_file","arguments":{"path":"later"}</agy_tool_call_$nonce>"#.into(),
        },
        Reply::Text("Result received.".into()),
    ]);
    let (status, plain) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto", "input":"Start without tools.", "stream":false
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plain}");
    let (status, later) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Now read a file.","tools":tools,
            "previous_response_id":plain["id"],"stream":false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{later}");
    assert_eq!(later["output"][0]["name"], "read_file");
    // Replay the canonical call on a clean bot after repairing the JSON.
    // With tools present at startup this bot can now choose desktop MCP.
    let (status, replay) = post(&router, "/p/grok-bot/v1/responses", json!({
        "model":"grok-bot-auto","tools":tools,"previous_response_id":later["id"],"stream":false,
        "input":[{"type":"function_call_output","call_id":later["output"][0]["call_id"],"output":"hello from the client"}],
    })).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert!(
        mock.sent()
            .last()
            .is_some_and(|message| message.text.contains("Start without tools.")
                && message.text.contains("hello from the client"))
    );
    let (_, _, _, tasks) = native.snapshot_tasks();
    let by_id = |id: &Value| tasks.iter().find(|t| t.task_id == *id).unwrap();
    let plain = by_id(&plain["id"]);
    let later = by_id(&later["id"]);
    let replay = by_id(&replay["id"]);
    assert_eq!(plain.session_id, later.session_id);
    assert_ne!(replay.session_id, later.session_id);
    assert_eq!(replay.tool_transport, ClientToolTransport::Mcp);
    assert_eq!(later.xml_fallback.unwrap().recovered_envelopes, 1);
    assert_eq!(plain.tool_transport, ClientToolTransport::None);
    assert_eq!(
        later.tool_transport,
        ClientToolTransport::XmlFallback {
            reason: liftgate_xml_tools::FallbackReason::SessionWithoutPlugin,
        }
    );
    native.context_captures_written().await;

    // An unavailable plugin selects XML. Recover a missing envelope brace
    // inside an intact frame and suppress the replay of that call.
    // In the first call the JS contains literal newlines and unescaped regex quotes.
    let xml = MockGrokBot::start().await;
    xml.without_plugins();
    xml.reply([Reply::XmlReply { first: "准备检查。".into(), template:r#"我来看看。<agy_tool_call_$nonce>
{"name":"exec","arguments":{"code":"const rows = await tools.read_file({path:'a'});
text(rows.match(/"[a-z_]+":/g).join('\\n'));"}}
</agy_tool_call_$nonce><agy_tool_call_$nonce>{"name":"read_file","arguments":{"path":"b"}</agy_tool_call_$nonce><agy_tool_call_$nonce>{"name":"read_file","arguments":{"path":"b"}}</agy_tool_call_$nonce>"#.into()}]);
    let (router, telemetry) =
        build_test_router(grok_bot_registry(&[("grok-bot", &xml)]), Some(dir.clone()));
    let (status, turn) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Read two files","stream":false,
            "tools":[{"type":"custom","name":"exec","format":{"type":"text"}}, tools[0]],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{turn}");
    let output = turn["output"].to_string();
    assert!(
        output.contains("准备检查。")
            && output.matches("我来看看。").count() == 1
            && !output.contains("agy_tool_call"),
        "{turn}"
    );
    let calls: Vec<_> = turn["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "function_call" || i["type"] == "custom_tool_call")
        .collect();
    let [exec, read] = calls.as_slice() else {
        panic!("expected exactly two tool calls in {turn}");
    };
    assert_eq!(exec["name"], "exec");
    assert_eq!(
        exec["input"],
        r#"const rows = await tools.read_file({path:'a'});
text(rows.match(/"[a-z_]+":/g).join('\n'));"#
    );
    assert_eq!(read["name"], "read_file");
    assert_eq!(read["arguments"], r#"{"path":"b"}"#);
    let (metrics, _, _, recent) = telemetry.snapshot_tasks();
    let transport = ClientToolTransport::XmlFallback {
        reason: liftgate_xml_tools::FallbackReason::DesktopPluginUnsupported,
    };
    assert_eq!(recent[0].tool_transport, transport);
    assert_eq!(metrics.xml_fallback.turns, 1);
    let counts = recent[0].xml_fallback.unwrap();
    assert_eq!(
        (counts.calls, counts.duplicates, counts.recovered_envelopes),
        (2, 1, 1)
    );
    let records = telemetry.tool_calls(None).records;
    assert_eq!(records.len(), 2);
    assert!(
        records
            .iter()
            .all(|record| record.tool_transport == transport)
    );

    // Discard the whole malformed batch before asking the same bot for a
    // correction. Literal JS must preserve quotes, backslashes and fences.
    let script = r#"const lines = ['```json', '{"title":"report"}', '```'];
text(lines.join('\n'));"#;
    xml.reply([
        Reply::XmlReply {
            first: "Preparing.".into(),
            template: r#"<agy_tool_call_$nonce>{"name":"read_file","arguments":{"path":"discard"}}</agy_tool_call_$nonce><agy_tool_call_$nonce>
exec
text('missing closing tag')
<agy_tool_call_$nonce>{"name":"read_file","arguments":{"path":"later"}}</agy_tool_call_$nonce>"#.into(),
        },
        Reply::XmlReply {
            first: String::new(),
            template: format!("<agy_tool_call_$nonce>\nexec\n{script}\n</agy_tool_call_$nonce>"),
        },
    ]);
    let (status, corrected) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Prepare an issue","stream":false,
            "tools":[{"type":"custom","name":"exec","format":{"type":"text"}}, tools[0]],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{corrected}");
    let delivered: Vec<_> = corrected["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("call_id").is_some())
        .collect();
    let [only] = delivered.as_slice() else {
        panic!("expected one corrected call: {corrected}")
    };
    assert_eq!(only["input"], script);
    let sent = xml.sent();
    let [_, initial, correction] = sent.as_slice() else {
        panic!("expected exactly one correction")
    };
    assert_eq!(initial.agent_id, correction.agent_id);
    assert!(correction.text.contains("<client_tool_error>"));
    assert!(!correction.text.contains("Prepare an issue"));

    // Never execute a truncated script, even when the complete prefix looks
    // executable. Give up after one repair without disclosing its payload.
    xml.reply([
        Reply::XmlReply {
            first: String::new(),
            template: "<agy_tool_call_$nonce>\nexec\ntext('PRIVATE')".into(),
        },
        Reply::XmlReply {
            first: String::new(),
            template:
                r#"<agy_tool_call_$nonce>{"name":"exec","arguments":{"code":"text(1)"}}</agy_tool_call_$nonce><agy_tool_call_$nonce>{"name":"apply_patch","arguments":{"patch":"*** Begin Patch\n*** Delete File: a"}}</agy_tool_call_$nonce>"#
                    .into(),
        },
    ]);
    let (status, invalid) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Malformed retry","stream":false,
            "tools":[{"type":"custom","name":"exec","format":{"type":"text"}},{"type":"custom","name":"apply_patch","format":{"type":"text"}}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{invalid}");
    let message = invalid.to_string();
    assert!(
        message.contains("format correction") && !message.contains("PRIVATE"),
        "{message}"
    );
    assert_eq!(xml.sent().len(), 5);
    let counts = telemetry.snapshot_tasks().0.xml_fallback;
    assert_eq!((counts.turns, counts.corrections, counts.aborts), (3, 2, 1));

    // The declared function schemas own their objects. A name alone cannot
    // turn a function into a literal Code Mode script or a freeform patch.
    xml.reply([
        Reply::XmlReply {
            first: String::new(),
            template: "<agy_tool_call_$nonce>exec\ntext('wrong tool')</agy_tool_call_$nonce>".into(),
        },
        Reply::XmlReply {
            first: String::new(),
            template: r#"<agy_tool_call_$nonce>{"name":"exec","arguments":{"path":"a"}}</agy_tool_call_$nonce><agy_tool_call_$nonce>{"name":"apply_patch","arguments":{"patch":{"path":"b"}}}</agy_tool_call_$nonce>"#.into(),
        },
    ]);
    let (status, function) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Use the named function","stream":false,
            "tools":[
                {"type":"function","name":"exec","parameters":read_file_schema()},
                {"type":"function","name":"apply_patch","parameters":{
                    "type":"object","properties":{"patch":read_file_schema()},"required":["patch"]
                }}
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{function}");
    let calls = function["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "function_call")
        .collect::<Vec<_>>();
    let [exec, patch] = calls.as_slice() else {
        panic!("expected both function calls in {function}");
    };
    assert_eq!(exec["name"], "exec");
    assert_eq!(exec["arguments"], r#"{"path":"a"}"#);
    assert_eq!(patch["name"], "apply_patch");
    assert_eq!(patch["arguments"], r#"{"patch":{"path":"b"}}"#);
    assert_eq!(xml.sent().len(), 7);

    // A retry may echo only the input. The rejected frames stay on that
    // settled bot. A literal patch inside a malformed JSON string is lossless.
    let patch = r#"*** Begin Patch
*** Add File: hello.txt
+const message = "hello\n";
*** End Patch"#;
    xml.reply([Reply::XmlReply {
        first: String::new(),
        template: format!(
            r#"<agy_tool_call_$nonce>
{{"name":"apply_patch","arguments":{{"patch":"{patch}"}}}}
</agy_tool_call_$nonce>"#
        ),
    }]);
    let (status, retried) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Malformed retry","stream":false,
            "tools":[{"type":"custom","name":"exec","format":{"type":"text"}},{"type":"custom","name":"apply_patch","format":{"type":"text"}}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    let sent = xml.sent();
    let [.., failed, _, _, retry] = sent.as_slice() else {
        panic!("expected a retry on the failed bot")
    };
    assert_eq!(failed.agent_id, retry.agent_id);
    assert!(!retry.text.contains("Malformed retry"));
    assert!(
        retried["output"].as_array().is_some_and(|items| items
            .iter()
            .any(|item| item["name"] == "apply_patch" && item["input"] == patch)),
        "{retried}"
    );
    // A large replay attaches a session-scoped reader. A subsequent warm
    // turn can search the omitted records without releasing a tool call.
    let mut input = (0..52)
        .map(|i| {
            json!({
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": if i == 16 { "MARKER-桃".to_owned() } else { "茶".repeat(1500) },
            })
        })
        .collect::<Vec<_>>();
    input.push(json!({"role":"user","content":"Keep this current request."}));
    xml.reply([Reply::Text("Ready.".into())]);
    let (status, big) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto", "input":input, "tools":tools, "stream":false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{big}");
    let sent = xml.sent();
    let Some(replay) = sent.last() else {
        panic!("expected a replay")
    };
    assert!(
        replay.text.len() < 200_000
            && replay.text.contains("Keep this current request.")
            && !replay.text.contains("MARKER-桃")
    );
    let Some((_, notice)) = replay.text.split_once("<history_spill>") else {
        panic!("missing history notice")
    };
    let Some(path) = notice.split('"').nth(1) else {
        panic!("missing reference")
    };
    assert!(path.starts_with("history/") && dir.join("spills").join(path).is_file());
    let traces = telemetry
        .provider_registry()
        .routing()
        .traces(&Default::default());
    assert!(traces.iter().flat_map(|t| &t.steps).any(|step| matches!(
        step, liftgate_route_graph::TraceStep::Spill { event, .. } if event.history.as_ref().is_some_and(|h| h.first == 1 && h.last == 53)
    )));
    let read = format!(
        r#"<agy_tool_call_$nonce>{{"name":"read_context_spill","arguments":{{"path":"{path}","query":"MARKER"}}}}</agy_tool_call_$nonce>"#
    );
    xml.reply([
        Reply::XmlReply {
            first: String::new(),
            template: read.clone(),
        },
        Reply::Text("Found.".into()),
    ]);
    let (status, found) = post(&router, "/p/grok-bot/v1/responses", json!({
        "model":"grok-bot-auto","input":"Look it up.","previous_response_id":big["id"],"tools":tools,"stream":false,
    })).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert!(
        xml.sent()
            .last()
            .is_some_and(|msg| msg.agent_id == replay.agent_id && msg.text.contains("MARKER-桃"))
    );

    // An oversized warm delta must preserve the current instruction and
    // stay on this bot without replaying the previous 53 messages.
    xml.reply([Reply::Text("Continued.".into())]);
    let (status, continued) = post(&router, "/p/grok-bot/v1/responses", json!({
        "model":"grok-bot-auto","input":format!("Start {} Keep this tail.", "🌙".repeat(35_000)),
        "previous_response_id":found["id"],"tools":tools,"stream":false,
    })).await;
    assert_eq!(status, StatusCode::OK, "{continued}");
    assert!(
        xml.sent()
            .last()
            .is_some_and(|msg| msg.agent_id == replay.agent_id
                && msg.text.contains("<history_spill>")
                && msg.text.contains("Start ")
                && msg.text.ends_with("Keep this tail.")
                && !msg.text.contains("Keep this current request.")
                && msg.text.len() <= 96 * 1024)
    );
    let traces = telemetry
        .provider_registry()
        .routing()
        .traces(&Default::default());
    assert!(traces.iter().flat_map(|t| &t.steps).any(|step| matches!(
        step, liftgate_route_graph::TraceStep::Spill { event, .. }
            if event.reason == liftgate_types::telemetry::SpillReason::ByteLimit
            && event.history.as_ref().is_some_and(|h| h.scope == liftgate_types::telemetry::HistoryScope::WarmDelta && h.first == 57 && h.last == 57)
    )));

    // An unrelated bot with the same tools cannot read this file or
    // release a sibling client call when local validation failed.
    xml.reply([Reply::XmlReply { first: String::new(), template: format!(r#"<agy_tool_call_$nonce>{{"name":"read_file","arguments":{{"path":"discard"}}}}</agy_tool_call_$nonce>{read}"#) }, Reply::Text("Denied.".into())]);
    let (status, denied) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"A different session.","tools":tools,"stream":false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{denied}");
    assert!(!denied.to_string().contains("function_call"));
    assert!(
        xml.sent()
            .last()
            .is_some_and(|msg| msg.agent_id != replay.agent_id
                && msg.text.contains("History unavailable")
                && !msg.text.contains("MARKER-桃"))
    );
    // A long tool loop pushes the user's request out of the newest messages. A new bot in the
    // middle of it still has to be told what the work is about.
    let mut input = vec![json!({"role":"user","content":"Rename the MARKER-莓 module."})];
    for i in 0..20 {
        let id = format!("call_loop_{i}");
        input.push(json!({"type":"function_call","call_id":id,"name":"read_file","arguments":"{\"path\":\"a\"}"}));
        input.push(json!({"type":"function_call_output","call_id":id,"output":"unchanged"}));
        if i == 3 {
            input.push(json!({"role":"user","content":"Go on."}));
        }
    }
    xml.reply([Reply::Text("Renamed.".into())]);
    let (status, looped) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({"model":"grok-bot-auto","input":input,"tools":tools,"stream":false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{looped}");
    assert!(xml.sent().last().is_some_and(|msg| {
        msg.text.contains("<history_spill>") && msg.text.matches("MARKER-莓").count() == 1
    }));
    telemetry.context_captures_written().await;
    let _ = std::fs::remove_dir_all(dir);

    // One call ends differently in two branches, with results of equal length.
    // Each branch must go on with the bot that read its own.
    let forked = MockGrokBot::start().await;
    forked.reply([
        read_file_reply(),
        Reply::Text("A workspace.".into()),
        Reply::Text("One.".into()),
        Reply::Text("Two.".into()),
    ]);
    let (router, _) = build_test_router(grok_bot_registry(&[("grok-bot", &forked)]), None);
    let turn = async |input: &[Value]| {
        let body = json!({"model":"grok-bot-auto","input":input,"tools":tools,"stream":false});
        let (status, answer) = post(&router, "/p/grok-bot/v1/responses", body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer["output"].as_array().cloned().unwrap_or_default()
    };
    let mut history = vec![json!({"role":"user","content":"Inspect Cargo.toml"})];
    history.extend(turn(&history).await);
    let call_id = history[1]["call_id"].clone();
    let mut branches = Vec::new();
    for output in ["SECRET-aaa", "SECRET-bbb"] {
        let mut branch = history.clone();
        branch.push(json!({"type":"function_call_output","call_id":call_id,"output":output}));
        branch.extend(turn(&branch).await);
        branch.push(json!({"role":"user","content":"What did it say?"}));
        branches.push(branch);
    }
    for branch in &branches {
        turn(branch).await;
    }
    let sent = forked.sent();
    let bots: Vec<_> = sent.iter().map(|message| &message.agent_id).collect();
    assert_eq!(bots, ["bot-1", "bot-2", "bot-1", "bot-2"]);
}
