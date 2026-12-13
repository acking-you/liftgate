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
    let (router, _) = build_test_router(grok_bot_registry(&[("grok-bot", &mock)]), None);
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

    let (status, second) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model": "grok-bot-auto",
            "previous_response_id": first["id"],
            "input": [{ "type": "function_call_output", "call_id": call["call_id"], "output": "[workspace]" }],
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
            .is_some_and(|r| r.result_json.contains("[workspace]"))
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

    // A bot without the desktop plugin replies with text and two adjacent XML calls.
    // In the first call the JS contains literal newlines and unescaped regex quotes.
    let xml = MockGrokBot::start().await;
    xml.without_plugins();
    xml.reply([Reply::XmlReply { first: "准备检查。".into(), template:r#"我来看看。<agy_tool_call_$nonce>
{"name":"exec","arguments":{"code":"const rows = await tools.read_file({path:'a'});
text(rows.match(/"[a-z_]+":/g).join('\\n'));"}}
</agy_tool_call_$nonce><agy_tool_call_$nonce>{"name":"read_file","arguments":{"path":"b"}}</agy_tool_call_$nonce>"#.into()}]);
    let (router, _) = build_test_router(grok_bot_registry(&[("grok-bot", &xml)]), None);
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
                r#"<agy_tool_call_$nonce>{"name":"exec","arguments":[]}</agy_tool_call_$nonce>"#
                    .into(),
        },
    ]);
    let (status, invalid) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Malformed retry","stream":false,
            "tools":[{"type":"custom","name":"exec","format":{"type":"text"}}]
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

    // A normal function named exec still requires its JSON object. Never
    // reinterpret a literal Code Mode script as its input.
    xml.reply([
        Reply::XmlReply {
            first: String::new(),
            template: "<agy_tool_call_$nonce>exec\ntext('wrong tool')</agy_tool_call_$nonce>".into(),
        },
        Reply::XmlReply {
            first: String::new(),
            template: r#"<agy_tool_call_$nonce>{"name":"exec","arguments":{"path":"a"}}</agy_tool_call_$nonce>"#.into(),
        },
    ]);
    let (status, function) = post(
        &router,
        "/p/grok-bot/v1/responses",
        json!({
            "model":"grok-bot-auto","input":"Use the named function","stream":false,
            "tools":[{"type":"function","name":"exec","parameters":read_file_schema()}]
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
    let [call] = calls.as_slice() else {
        panic!("expected exactly one function call in {function}");
    };
    assert_eq!(call["arguments"], r#"{"path":"a"}"#);
    assert_eq!(xml.sent().len(), 7);
}
