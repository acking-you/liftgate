use std::time::Duration;

use crate::testing::{MockGeminiApp, Reply};
use crate::{
    GeminiAppInstanceConfig, GeminiAppInstancePool, GeminiAppRuntimeError, GeminiAppStopReason,
    GeminiAppStreamEvent, GeminiAppTurnRequest,
};
use liftgate_gemini_app_proto::GENERATE_PATH;
use liftgate_gemini_app_proto::error::AccountStatus;
use liftgate_gemini_app_proto::request::default_metadata;
use liftgate_route_graph::ErrorClass;
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
};
use liftgate_types::provider::{ProviderDriverKind, ProviderId, ProviderProfileConfig};
use serde_json::{Value, json};

fn user_msg(text: &str) -> CanonicalMessage {
    CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(text.to_owned())],
    }
}

fn decode_f_req(body: &str) -> Value {
    let f_req_encoded = body
        .split('&')
        .find_map(|pair| pair.strip_prefix("f.req="))
        .expect("f.req in form body");
    let decoded = percent_decode(f_req_encoded);
    let outer: Value = serde_json::from_str(&decoded).expect("outer f.req json");
    let inner_str = outer[1].as_str().expect("outer[1] is inner json string");
    serde_json::from_str(inner_str).expect("inner jspb json")
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                let val = u8::from_str_radix(hex, 16).unwrap_or(0);
                out.push(val);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn normal_turn_streams_text_and_records_default_metadata() {
    let mock = MockGeminiApp::start().await;
    mock.reply([Reply::Text {
        chunks: vec!["Hello ".to_owned(), "Hello world!".to_owned()],
        metadata: ["c_1".to_owned(), "r_1".to_owned()],
    }]);

    let pool = GeminiAppInstancePool::new();
    let cfg = mock.config("gemini-test");
    let mut stream = pool
        .execute_turn(
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages: vec![user_msg("Hi there")],
                client_tools: Vec::new(),
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(5),
            },
        )
        .await
        .expect("execute_turn");

    let mut text = String::new();
    let mut completed = None;
    while let Some(ev) = stream.events_rx.recv().await {
        match ev.expect("stream event") {
            GeminiAppStreamEvent::TextDelta(t) => text.push_str(&t),
            GeminiAppStreamEvent::Completed { stop_reason } => completed = Some(stop_reason),
            _ => {}
        }
    }

    assert_eq!(text, "Hello world!");
    assert_eq!(completed, Some(GeminiAppStopReason::EndTurn));

    let reqs = mock.requests();
    let gen_req = reqs
        .iter()
        .find(|r| r.path == GENERATE_PATH)
        .expect("StreamGenerate request");
    let inner = decode_f_req(&gen_req.body);
    assert_eq!(inner[0][0], "Hi there");
    assert_eq!(inner[2], default_metadata());
}

#[tokio::test]
async fn tool_round_trip_reuses_warm_conversation() {
    let mock = MockGeminiApp::start().await;
    let pool = GeminiAppInstancePool::new();
    let cfg = mock.config("gemini-test");

    let read_tool = CanonicalToolSpec {
        name: "read_file".to_owned(),
        description: Some("Read a file".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"path":{"type":"string"}}}"#
                .to_owned(),
        },
    };

    // The nonce comes from the session id, which is known once execute_turn returns; the reply is queued before the task reaches StreamGenerate.
    let mut stream1 = pool
        .execute_turn(
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages: vec![user_msg("Read a.txt")],
                client_tools: vec![read_tool.clone()],
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(5),
            },
        )
        .await
        .expect("turn 1");

    let nonce: String = stream1
        .session_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let tool_reply = format!(
        "Let me check.\n<agy_tool_call_{nonce}>{{\"name\":\"read_file\",\"arguments\":{{\"path\":\"a.txt\"}}}}</agy_tool_call_{nonce}>"
    );
    mock.reply([
        Reply::Text {
            chunks: vec![tool_reply],
            metadata: ["c_warm_1".to_owned(), "r_warm_1".to_owned()],
        },
        Reply::Text {
            chunks: vec!["Done".to_owned()],
            metadata: ["c_warm_1".to_owned(), "r_warm_2".to_owned()],
        },
    ]);

    let mut visible_text = String::new();
    let mut tool_call = None;
    let mut stop1 = None;
    while let Some(ev) = stream1.events_rx.recv().await {
        match ev.expect("turn 1 event") {
            GeminiAppStreamEvent::TextDelta(t) => visible_text.push_str(&t),
            GeminiAppStreamEvent::ToolCall {
                id,
                name,
                arguments_json,
                ..
            } => tool_call = Some((id, name, arguments_json)),
            GeminiAppStreamEvent::Completed { stop_reason } => stop1 = Some(stop_reason),
            _ => {}
        }
    }

    assert!(!visible_text.contains("agy_tool_call"));
    let (call_id, name, args_json) = tool_call.expect("tool call");
    assert_eq!(name, "read_file");
    let parsed_args: Value = serde_json::from_str(&args_json).expect("args json");
    assert_eq!(parsed_args, json!({"path": "a.txt"}));
    assert_eq!(stop1, Some(GeminiAppStopReason::ToolUse));

    // Turn 2: warm reuse
    let mut stream2 = pool
        .execute_turn(
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages: vec![
                    user_msg("Read a.txt"),
                    CanonicalMessage {
                        role: CanonicalRole::Assistant,
                        parts: vec![CanonicalPart::ToolCall {
                            call_id: call_id.clone(),
                            name: "read_file".to_owned(),
                            arguments: args_json,
                            is_custom: false,
                        }],
                    },
                    CanonicalMessage {
                        role: CanonicalRole::User,
                        parts: vec![CanonicalPart::ToolResult {
                            call_id: call_id.clone(),
                            output: "hello".to_owned(),
                            is_error: false,
                        }],
                    },
                ],
                client_tools: vec![read_tool],
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(5),
            },
        )
        .await
        .expect("turn 2");

    assert!(stream2.reused_conversation);
    assert_eq!(stream2.turn_index, 2);

    let mut text2 = String::new();
    while let Some(ev) = stream2.events_rx.recv().await {
        if let GeminiAppStreamEvent::TextDelta(t) = ev.expect("turn 2 event") {
            text2.push_str(&t);
        }
    }
    assert_eq!(text2, "Done");

    let reqs = mock.requests();
    let gen_reqs: Vec<_> = reqs.iter().filter(|r| r.path == GENERATE_PATH).collect();
    assert_eq!(gen_reqs.len(), 2);
    let inner2 = decode_f_req(&gen_reqs[1].body);
    assert_eq!(inner2[2].as_array().map(Vec::len), Some(10));
    assert!(inner2[2][9].is_string());
    let prompt2 = inner2[0][0].as_str().expect("prompt2 str");
    assert!(prompt2.contains(&format!(
        "<tool_result call_id=\"{call_id}\" is_error=\"false\">\nhello\n</tool_result>"
    )));
    assert!(!prompt2.contains("Read a.txt"));
}

#[tokio::test]
async fn sign_in_failure_surfaced_without_stream_generate() {
    let mock = MockGeminiApp::start().await;
    mock.set_bootstrap_html("<html>no token here</html>");
    let pool = GeminiAppInstancePool::new();
    let cfg = mock.config("gemini-test");

    let mut stream = pool
        .execute_turn(
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages: vec![user_msg("Hi")],
                client_tools: Vec::new(),
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(5),
            },
        )
        .await
        .expect("execute_turn");

    let first = stream.events_rx.recv().await.expect("event");
    assert!(matches!(first, Err(GeminiAppRuntimeError::Auth { .. })));
    assert!(
        !mock.requests().iter().any(|r| r.path == GENERATE_PATH),
        "StreamGenerate must not be called when bootstrap fails"
    );

    // Probe on account status 1016 (Unauthenticated)
    let mock2 = MockGeminiApp::start().await;
    mock2.set_user_status(r#"{"14":1016}"#);
    let cfg2 = mock2.config("gemini-test-2");
    let err = pool.probe(&cfg2).await.expect_err("probe should fail");
    assert!(matches!(
        err,
        GeminiAppRuntimeError::AccountUnavailable {
            status: AccountStatus::Unauthenticated
        }
    ));
}

#[tokio::test]
async fn quota_refusal_surfaced_without_retry() {
    let mock = MockGeminiApp::start().await;
    mock.reply([Reply::Error { code: 1037 }]);
    let pool = GeminiAppInstancePool::new();
    let cfg = mock.config("gemini-test");

    let mut stream = pool
        .execute_turn(
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages: vec![user_msg("Hi")],
                client_tools: Vec::new(),
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(5),
            },
        )
        .await
        .expect("execute_turn");

    let first = stream.events_rx.recv().await.expect("event");
    let err = first.expect_err("should be Refused");
    assert_eq!(err.error_class(), ErrorClass::QuotaExhausted);
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|r| r.path == GENERATE_PATH)
            .count(),
        1
    );
}

const TEST_COOKIE: &str = "__Secure-1PSID=test_psid; __Secure-1PSIDTS=test_psidts";

fn gemini_profile(endpoint: Option<&str>) -> ProviderProfileConfig {
    let mut profile = ProviderProfileConfig::builtin(
        ProviderId::try_new("gemini-test").expect("provider id"),
        ProviderDriverKind::GeminiApp,
    );
    profile.endpoint = endpoint.map(str::to_owned);
    profile
}

#[test]
fn endpoint_must_be_the_trusted_gemini_origin() {
    let cfg = GeminiAppInstanceConfig::from_profile(&gemini_profile(None), Some(TEST_COOKIE), None)
        .expect("the default endpoint is accepted");
    assert_eq!(cfg.endpoint, "https://gemini.google.com");

    for bad in [
        "http://gemini.google.com",
        "https://gemini.google.com.evil.example",
        "https://gemini.google.com/app",
        "https://evil.example",
        "https://user@gemini.google.com",
        "gemini.google.com",
    ] {
        let err = GeminiAppInstanceConfig::from_profile(
            &gemini_profile(Some(bad)),
            Some(TEST_COOKIE),
            None,
        )
        .expect_err("an off-origin endpoint must be refused");
        assert!(
            matches!(err, GeminiAppRuntimeError::InvalidEndpoint { .. }),
            "{bad} -> {err:?}"
        );
        assert_eq!(err.error_class(), ErrorClass::InvalidRequest);
    }
}

/// Loopback is accepted in test builds only (`cfg(test)` here, `test-support` for the
/// integration and server tests), and only as a bare authority with a real port.
#[test]
fn loopback_endpoint_is_only_the_bare_authority() {
    for ok in ["http://127.0.0.1:1234", "http://[::1]:1234"] {
        assert!(
            GeminiAppInstanceConfig::from_profile(
                &gemini_profile(Some(ok)),
                Some(TEST_COOKIE),
                None
            )
            .is_ok(),
            "{ok} should be accepted in tests"
        );
    }
    for bad in [
        "http://127.0.0.1.evil.example:1234",
        "http://127.0.0.1:1234/app",
        "http://127.0.0.1:0",
        "http://10.0.0.1:1234",
        "https://127.0.0.1:1234",
        "http://localhost:1234",
    ] {
        assert!(
            matches!(
                GeminiAppInstanceConfig::from_profile(
                    &gemini_profile(Some(bad)),
                    Some(TEST_COOKIE),
                    None
                ),
                Err(GeminiAppRuntimeError::InvalidEndpoint { .. })
            ),
            "{bad} should be refused"
        );
    }
}

#[tokio::test]
async fn stream_ending_before_completed_fails_the_turn() {
    let mock = MockGeminiApp::start().await;
    mock.reply([
        Reply::Truncated {
            chunks: vec!["Half an answer".to_owned()],
            metadata: ["c_trunc".to_owned(), "r_trunc".to_owned()],
        },
        Reply::Text {
            chunks: vec!["Whole".to_owned()],
            metadata: ["c_after".to_owned(), "r_after".to_owned()],
        },
    ]);
    let pool = GeminiAppInstancePool::new();
    let cfg = mock.config("gemini-test");
    let request = |messages: Vec<CanonicalMessage>| GeminiAppTurnRequest {
        model: "gemini-app-auto".to_owned(),
        system_instructions: None,
        messages,
        client_tools: Vec::new(),
        native_chat: false,
        ephemeral: false,
        timeout: Duration::from_secs(5),
    };

    let mut stream = pool
        .execute_turn(&cfg, request(vec![user_msg("Hi")]))
        .await
        .expect("execute_turn");
    let mut text = String::new();
    let mut completed = false;
    let mut error = None;
    while let Some(ev) = stream.events_rx.recv().await {
        match ev {
            Ok(GeminiAppStreamEvent::TextDelta(t)) => text.push_str(&t),
            Ok(GeminiAppStreamEvent::Completed { .. }) => completed = true,
            Ok(_) => {}
            Err(err) => error = Some(err),
        }
    }
    assert_eq!(text, "Half an answer");
    assert!(
        !completed,
        "a stream cut before its end frame must not report Completed"
    );
    let err = error.expect("incomplete stream error");
    assert!(
        matches!(
            err,
            GeminiAppRuntimeError::StreamTruncated {
                rpc: "StreamGenerate"
            }
        ),
        "{err:?}"
    );
    assert_eq!(err.error_class(), ErrorClass::Protocol);

    // The cut turn is not kept as warm conversation state for the next one.
    let mut stream2 = pool
        .execute_turn(&cfg, request(vec![user_msg("Hi"), user_msg("Again")]))
        .await
        .expect("turn 2");
    assert!(
        !stream2.reused_conversation,
        "a truncated turn must not warm the conversation"
    );
    let mut text2 = String::new();
    while let Some(ev) = stream2.events_rx.recv().await {
        if let GeminiAppStreamEvent::TextDelta(t) = ev.expect("turn 2 event") {
            text2.push_str(&t);
        }
    }
    assert_eq!(text2, "Whole");
}

#[tokio::test]
async fn off_origin_config_is_refused_before_any_request() {
    let pool = GeminiAppInstancePool::new();
    let cfg = GeminiAppInstanceConfig {
        instance_id: ProviderId::try_new("gemini-test").expect("provider id"),
        endpoint: "https://evil.example".to_owned(),
        credential: TEST_COOKIE.to_owned(),
        proxy: None,
        force_direct_proxy: true,
        language: "en".to_owned(),
        model_selector: None,
    };

    let err = pool
        .probe(&cfg)
        .await
        .expect_err("off-origin probe must fail");
    assert!(
        matches!(err, GeminiAppRuntimeError::InvalidEndpoint { .. }),
        "{err:?}"
    );

    let mut stream = pool
        .execute_turn(
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages: vec![user_msg("Hi")],
                client_tools: Vec::new(),
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(5),
            },
        )
        .await
        .expect("turn start");
    let first = stream.events_rx.recv().await.expect("event");
    assert!(
        matches!(first, Err(GeminiAppRuntimeError::InvalidEndpoint { .. })),
        "{first:?}"
    );
}
