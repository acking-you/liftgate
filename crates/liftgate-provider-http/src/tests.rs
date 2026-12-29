use std::time::Duration;

use liftgate_types::{
    canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, ClientToolChoice, ToolCallConstraints,
    },
    provider::ProviderDriverKind,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use crate::{
    DefaultHttpTransport, NativeDriverInput, NativeStreamEvent, NativeWireTool, PlatformApiError,
    execute_driver_sse_step,
};

async fn read_full_http_request(stream: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let mut expected_total: Option<usize> = None;
    loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        if let Some(slice) = tmp.get(..n) {
            buf.extend_from_slice(slice);
        }
        if expected_total.is_none()
            && let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let body_start = hdr_end + 4;
            let hdr_text = String::from_utf8_lossy(buf.get(..hdr_end).unwrap_or(&[]));
            let cl = hdr_text
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            expected_total = Some(body_start + cl);
        }
        if let Some(total) = expected_total
            && buf.len() >= total
        {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
async fn openai_responses_driver_streams_text_parallel_tools_and_cached_tokens() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let raw_req = read_full_http_request(&mut sock).await;
        assert!(raw_req.starts_with("POST /v1/responses HTTP/1.1\r\n"));
        assert!(raw_req.contains("Authorization: Bearer sk-test-oai\r\n"));
        let (_, body) = raw_req.split_once("\r\n\r\n").unwrap();
        let request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["parallel_tool_calls"], true);
        assert!(request["tools"][0].get("strict").is_none());
        let web = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["type"] == "web_search")
            .unwrap();
        assert_eq!(web["external_web_access"], false);
        assert_eq!(
            web["filters"],
            json!({"allowed_domains":["example.org"],"blocked_domains":["ads.example.org"]})
        );

        let sse_body = concat!(
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"Plan\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Checking files.\"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"web_search_call\",\"id\":\"ws1\",\"status\":\"in_progress\"}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"web_search_call\",\"id\":\"ws1\",\"action\":{\"type\":\"find_in_page\",\"url\":\"https://example.org/docs\",\"pattern\":\"release\"}}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"custom_tool_call\",\"call_id\":\"call_2\",\"name\":\"exec\",\"input\":\"text(42)\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"web_search_call\",\"id\":\"ws2\",\"status\":\"completed\",\"action\":{\"type\":\"search\",\"query\":\"release notes\",\"sources\":[{\"url\":\"https://example.org/release\",\"encrypted_content\":\"opaque\"}]}}],\"usage\":{\"input_tokens\":1000,\"output_tokens\":80,\"output_tokens_details\":{\"reasoning_tokens\":20},\"input_tokens_details\":{\"cached_tokens\":768,\"cache_write_tokens\":128}}}}\n\n",
            "data: [DONE]\n\n"
        );
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse_body}");
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let input = NativeDriverInput {
        provider_id: "openai".to_owned(),
        driver: ProviderDriverKind::OpenAiResponses,
        endpoint: format!("http://{addr}/v1"),
        api_key: Some("sk-test-oai".to_owned()),
        proxy: None,
        force_direct_proxy: true,
        model: "gpt-5.4".to_owned(),
        effort: None,
        thinking_disabled: false,
        max_output_tokens: None,
        tool_constraints: None,
        system_blocks: vec!["You are helpful.".to_owned()],
        messages: vec![CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Inspect repo".to_owned())],
        }],
        tools: vec![
            NativeWireTool {
                name: "read_file".to_owned(),
                description: Some("Read".to_owned()),
                input_schema: json!({"type":"object"}),
                is_custom_freeform: false,
                custom_format: None,
            },
            NativeWireTool {
                name: "exec".to_owned(),
                description: Some("Exec JS".to_owned()),
                input_schema: json!({"type":"object"}),
                is_custom_freeform: true,
                custom_format: None,
            },
        ],
        enable_native_web_search: true,
        enable_native_web_fetch: false,
        hosted_web_policy: liftgate_types::canonical::HostedWebPolicy {
            offline_only: true,
            search: liftgate_types::canonical::HostedWebLimits {
                allowed_domains: vec!["example.org".into()],
                blocked_domains: vec!["ads.example.org".into()],
                ..Default::default()
            },
            ..Default::default()
        },
        forced_web_tool: None,
        thought_signatures: std::collections::HashMap::new(),
        prompt_cache_key: Some("sess_abc".to_owned()),
        align_cache_breakpoints: true,
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(10),
    };

    for (model, cacheable) in [("gpt-6.2-astra", true), ("gpt-6.1-sol", false)] {
        let official = NativeDriverInput {
            endpoint: "https://api.openai.com/v1".into(),
            model: model.into(),
            ..input.clone()
        };
        let (spec, _) = crate::build_driver_http_request(&official).unwrap();
        let body: Value = serde_json::from_slice(spec.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["prompt_cache_key"], "sess_abc");
        if cacheable {
            assert_eq!(body["input"][0]["role"], "developer");
            assert_eq!(body["input"][0]["content"], "You are helpful.");
            assert!(body.get("instructions").is_none());
        } else {
            assert_eq!(body["instructions"], "You are helpful.");
        }
    }

    let (tx, mut rx) = mpsc::channel(32);
    let metrics = execute_driver_sse_step(&DefaultHttpTransport, &input, &tx)
        .await
        .expect("step ok");
    drop(tx);
    assert!(metrics.wire_body_bytes > 50);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("event ok"));
    }
    use liftgate_provider_activity::Report;
    use liftgate_provider_stateful::adapters::HostedWebActivity;
    assert!(events.contains(&NativeStreamEvent::ReasoningDelta("Plan".to_owned())));
    assert!(events.contains(&NativeStreamEvent::TextDelta("Checking files.".to_owned())));
    assert!(!events.contains(&NativeStreamEvent::AnswerComplete));
    assert!(events.iter().any(|e| matches!(
        e,
        NativeStreamEvent::ProviderTool(tool)
            if tool.id == "ws1" && tool.report == Report::Pending
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        NativeStreamEvent::HostedWeb(
            HostedWebActivity::Fetch { id, url, pattern: Some(p) }, Report::Completed(None)
        ) if id == "ws1" && url == "https://example.org/docs" && p == "release"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        NativeStreamEvent::HostedWeb(
            HostedWebActivity::Search { id, query: Some(q) }, Report::Completed(Some(result))
        ) if id == "ws2" && q == "release notes"
            && result.contains("example.org/release") && !result.contains("opaque")
    )));
    assert!(events.iter().any(|e| matches!(e, NativeStreamEvent::ToolCall { name, is_custom: false, .. } if name == "read_file")));
    assert!(events.iter().any(
        |e| matches!(e, NativeStreamEvent::ToolCall { name, is_custom: true, .. } if name == "exec")
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        NativeStreamEvent::Usage(u)
            if u.input_tokens == 104
                && u.cached_write_tokens == 128
                && u.cached_read_tokens == 768
                && u.total_prompt_tokens() == 1000
    )));
}

#[tokio::test]
async fn anthropic_driver_aligns_cache_breakpoints_and_parses_cache_metrics() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let raw_req = read_full_http_request(&mut sock).await;
        assert!(raw_req.contains("x-api-key: sk-ant-test\r\n"));
        let body_str = raw_req.split("\r\n\r\n").nth(1).unwrap_or("{}");
        let body_json: Value = serde_json::from_str(body_str).expect("json body");
        assert_eq!(body_json["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body_json["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            body_json["messages"][0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );

        let sse_body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":50,\"cache_creation_input_tokens\":100,\"cache_read_input_tokens\":850,\"output_tokens\":1}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Done!\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{sse_body}");
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let input = NativeDriverInput {
        provider_id: "anthropic".to_owned(),
        driver: ProviderDriverKind::AnthropicMessages,
        endpoint: format!("http://{addr}"),
        api_key: Some("sk-ant-test".to_owned()),
        proxy: None,
        force_direct_proxy: true,
        model: "claude-sonnet-4-6".to_owned(),
        effort: None,
        thinking_disabled: false,
        max_output_tokens: Some(4096),
        tool_constraints: None,
        system_blocks: vec!["System prompt".to_owned()],
        messages: vec![CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Hello".to_owned())],
        }],
        tools: vec![NativeWireTool {
            name: "Bash".to_owned(),
            description: Some("Run command".to_owned()),
            input_schema: json!({"type":"object","properties":{"command":{"type":"string"}}}),
            is_custom_freeform: false,
            custom_format: None,
        }],
        enable_native_web_search: false,
        enable_native_web_fetch: false,
        hosted_web_policy: Default::default(),
        forced_web_tool: None,
        thought_signatures: std::collections::HashMap::new(),
        prompt_cache_key: None,
        align_cache_breakpoints: true,
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(10),
    };

    // Exercise the same restricted catalog on each native wire, including a
    // model where sending a forced choice would reject the entire turn.
    let encode_all = |driver, model: &str, messages: &[CanonicalMessage]| -> Value {
        let trial = NativeDriverInput {
            driver,
            model: model.to_owned(),
            messages: messages.to_vec(),
            tool_constraints: Some(std::sync::Arc::new(ToolCallConstraints {
                choice: ClientToolChoice::Named("Bash".to_owned()),
                parallel: false,
                tools: Default::default(),
            })),
            ..input.clone()
        };
        let (spec, _) = crate::build_driver_http_request(&trial).unwrap();
        serde_json::from_slice(spec.body.as_deref().unwrap()).unwrap()
    };
    let encode = |driver, model| encode_all(driver, model, &input.messages);
    assert_eq!(
        encode(ProviderDriverKind::AnthropicMessages, "claude-sonnet-4-6")["tool_choice"],
        json!({"type":"tool","name":"Bash","disable_parallel_tool_use":true})
    );
    assert_eq!(
        encode(ProviderDriverKind::AnthropicMessages, "claude-opus-5-5")["tool_choice"],
        json!({"type":"auto","disable_parallel_tool_use":true})
    );
    assert_eq!(
        encode(ProviderDriverKind::GoogleGemini, "gemini-2.5-pro")["toolConfig"]["functionCallingConfig"],
        json!({"mode":"ANY","allowedFunctionNames":["Bash"]})
    );

    // Both providers want one result for each call of a step, right behind the calls, and Gemini
    // in their order. Codex puts what its tool hooks add in front of a result or between two calls,
    // and can send more output for a call, also for an earlier one. Claude Code sends the result
    // first that is done first. Between two results there can be a picture, or a note.
    let text = |text: &str| CanonicalPart::Text(text.to_owned());
    let call = |id: &str| CanonicalPart::ToolCall {
        call_id: id.to_owned(),
        name: "Bash".to_owned(),
        arguments: json!({ "call": id }).to_string(),
        is_custom: false,
    };
    let result = |id: &str, output: &str, is_error| CanonicalPart::ToolResult {
        call_id: id.to_owned(),
        output: output.to_owned(),
        is_error,
    };
    let picture = || CanonicalPart::ImageBase64 {
        media_type: "image/png".to_owned(),
        data: "iVBORw0KGgo=".to_owned(),
        declared_media_type: None,
        in_tool_result: true,
    };
    let messages = [
        (CanonicalRole::User, vec![text("Look at them")]),
        (CanonicalRole::Assistant, vec![call("a")]),
        (
            CanonicalRole::User,
            vec![result("a", "A", false), picture()],
        ),
        (CanonicalRole::Assistant, vec![call("b")]),
        (CanonicalRole::User, vec![text("hook")]),
        (CanonicalRole::Assistant, vec![call("c")]),
        (
            CanonicalRole::User,
            vec![
                result("c", "C", false),
                picture(),
                result("b", "B", true),
                result("b", "more", false),
            ],
        ),
        (
            CanonicalRole::Assistant,
            vec![call("d"), call("e"), call("f")],
        ),
        (
            CanonicalRole::User,
            vec![
                result("d", "D", false),
                text("note"),
                result("f", "F", false),
                result("e", "E", false),
            ],
        ),
        (
            CanonicalRole::User,
            vec![
                result("f", "more", true),
                result("a", "late", true),
                picture(),
            ],
        ),
        (CanonicalRole::User, vec![text("What now?")]),
        (CanonicalRole::Assistant, vec![text("Nothing")]),
        (
            CanonicalRole::User,
            vec![text("Thanks"), result("b", "later", false)],
        ),
    ]
    .map(|(role, parts)| CanonicalMessage { role, parts });
    let expected = [
        "Look at them",
        "call a",
        "A, picture",
        "call b, call c",
        "error B\nmore, C, hook, [Image from tool result 2 of 2], picture",
        "call d, call e, call f",
        "D, E\n[Error from the earlier call of `Bash` (a)]\nlate, error F\nmore, \
         [Between tool results 1 and 3], note, \
         [Image from the earlier call of `Bash` (a)], picture, What now?",
        "Nothing",
        "Thanks, [More output from the earlier call of `Bash` (b)]\nlater",
    ];
    for (driver, model, turns, parts) in [
        (
            ProviderDriverKind::AnthropicMessages,
            "claude-sonnet-4-6",
            "messages",
            "content",
        ),
        (
            ProviderDriverKind::GoogleGemini,
            "gemini-2.5-pro",
            "contents",
            "parts",
        ),
    ] {
        let body = encode_all(driver, model, &messages);
        let show = |part: &Value| {
            let find = |paths: [&str; 2]| paths.iter().find_map(|path| part.pointer(path));
            if let Some(id) = find(["/input/call", "/functionCall/args/call"]) {
                return format!("call {}", id.as_str().unwrap());
            }
            let result = find(["/content", "/functionResponse/response/result"]);
            let Some(text) = result.or(part.get("text")) else {
                return "picture".to_owned();
            };
            let failed = find(["/is_error", "/functionResponse/response/is_error"]);
            let mark = if failed == Some(&json!(true)) {
                "error "
            } else {
                ""
            };
            format!("{mark}{}", text.as_str().unwrap())
        };
        // Gemini gets the results as a turn of their own, in front of what follows them.
        let mut shown: Vec<(&Value, String)> = Vec::new();
        let mut open = 0;
        for turn in body[turns].as_array().unwrap() {
            let parts = turn[parts].as_array().unwrap();
            let results = parts.iter().filter(|part| {
                part["type"] == "tool_result" || part.get("functionResponse").is_some()
            });
            assert_eq!(results.count(), open, "{body}");
            let calls = parts.iter().filter(|part| show(part).starts_with("call "));
            open = calls.count();
            let line = parts.iter().map(show).collect::<Vec<_>>().join(", ");
            match shown.last_mut() {
                Some((role, before)) if **role == turn["role"] => *before += &format!(", {line}"),
                _ => shown.push((&turn["role"], line)),
            }
        }
        assert_eq!(
            shown.iter().map(|(_, line)| line).collect::<Vec<_>>(),
            expected
        );
    }

    let (tx, mut rx) = mpsc::channel(32);
    let metrics = execute_driver_sse_step(&DefaultHttpTransport, &input, &tx)
        .await
        .expect("step ok");
    drop(tx);
    assert_eq!(metrics.cache_breakpoints_aligned, 3);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("event ok"));
    }
    assert!(events.contains(&NativeStreamEvent::TextDelta("Done!".to_owned())));
    assert!(events.iter().any(|e| matches!(
        e,
        NativeStreamEvent::Usage(u)
            if u.input_tokens == 50
                && u.cached_read_tokens == 850
                && u.cached_write_tokens == 100
                && u.total_prompt_tokens() == 1000
                && u.output_tokens == 12
    )));
}

#[tokio::test]
async fn gemini_driver_filters_tool_schemas_sends_header_key_and_does_not_retry_429() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let raw_req = read_full_http_request(&mut sock).await;
        assert!(raw_req.starts_with(
            "POST /v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse HTTP/1.1\r\n"
        ));
        assert!(raw_req.contains("x-goog-api-key: gem-secret\r\n"));
        assert!(!raw_req.lines().next().unwrap_or("").contains("gem-secret"));

        let (_, body) = raw_req.split_once("\r\n\r\n").unwrap();
        let request: Value = serde_json::from_str(body).unwrap();
        // A parameter may itself be named like a client-only schema annotation.
        assert_eq!(
            request["tools"][0]["functionDeclarations"][0]["parameters"],
            json!({
                "type":"object", "required":["encrypted"],
                "properties":{
                    "encrypted":{"type":"boolean","description":"Encrypt the file"},
                    "files":{"type":"array","minItems":1,"items":{"anyOf":[
                        {"type":"string","enum":["local"],"nullable":true},
                        {"type":"integer","minimum":0}
                    ]}}
                }
            })
        );

        let resp = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3\r\nContent-Type: application/json\r\n\r\n{\"error\":{\"message\":\"Resource exhausted\"}}";
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let input = NativeDriverInput {
        provider_id: "gemini".to_owned(),
        driver: ProviderDriverKind::GoogleGemini,
        endpoint: format!("http://{addr}"),
        api_key: Some("gem-secret".to_owned()),
        proxy: None,
        force_direct_proxy: true,
        model: "gemini-2.5-pro".to_owned(),
        effort: None,
        thinking_disabled: false,
        max_output_tokens: None,
        tool_constraints: None,
        system_blocks: Vec::new(),
        messages: vec![CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Ping".to_owned())],
        }],
        tools: vec![NativeWireTool {
            name: "save_files".to_owned(),
            description: None,
            input_schema: json!({
                "type":"object", "required":["encrypted"], "additionalProperties":false,
                "properties":{
                    "encrypted":{"type":"boolean","description":"Encrypt the file","encrypted":false},
                    "files":{"type":"array","minItems":1,"encrypted":true,"items":{
                        "x-client":1,"anyOf":[
                            {"type":["string","null"],"const":"local","encrypted":true},
                            {"type":"integer","minimum":0,"readOnly":true}
                        ]
                    }}
                }
            }),
            is_custom_freeform: false,
            custom_format: None,
        }],
        enable_native_web_search: false,
        enable_native_web_fetch: false,
        hosted_web_policy: Default::default(),
        forced_web_tool: None,
        thought_signatures: std::collections::HashMap::new(),
        prompt_cache_key: None,
        align_cache_breakpoints: false,
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(10),
    };

    let (tx, _rx) = mpsc::channel(8);
    let err = execute_driver_sse_step(&DefaultHttpTransport, &input, &tx)
        .await
        .expect_err("must fail with 429");
    assert!(!err.is_retryable());
    match err {
        PlatformApiError::RateLimited {
            status,
            retry_after_ms,
            message,
        } => {
            assert_eq!(status, 429);
            assert_eq!(retry_after_ms, Some(3_000));
            assert_eq!(message, "Resource exhausted");
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
}
