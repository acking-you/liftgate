use std::sync::Arc;
use std::time::Duration;

use liftgate_browser_bridge::BrowserBridge;
use liftgate_provider_chat::{
    ChatError as _, ChatEvent, ChatStop, ChatTurnRequest, ClientToolCall, ToolBridge,
};
use liftgate_route_graph::ErrorClass;
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
};
use tokio::time::Instant;

use crate::testing::{FakeBrowser, FakeReply};
use crate::{GeminiAppError, GeminiAppRuntime, Level, Mode};

/// What a harness makes of a turn's events.
#[derive(Debug, Default)]
struct Outcome {
    text: String,
    calls: Vec<ClientToolCall>,
    end: Option<Result<ChatStop, GeminiAppError>>,
}

async fn turn(runtime: &GeminiAppRuntime, tools: &[CanonicalToolSpec]) -> Outcome {
    let mode = Mode {
        model: "carbon".to_owned(),
        level: Level::High,
    };
    let mut stream = runtime.execute_turn(
        mode,
        ChatTurnRequest {
            system_instructions: Some("You are a coding agent.".to_owned()),
            messages: vec![CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("Look at a.txt".to_owned())],
            }],
            tools: Arc::new(ToolBridge::new(tools.to_vec(), None, None)),
            ephemeral: false,
            dispensable: false,
            timeout: Duration::from_secs(600),
        },
    );
    let mut out = Outcome::default();
    while let Some(event) = stream.next().await {
        match event {
            Ok(ChatEvent::Text(text)) => out.text.push_str(&text),
            Ok(ChatEvent::ToolCall(call)) => out.calls.push(call),
            Ok(ChatEvent::Completed(end)) => out.end = Some(Ok(end.stop)),
            Ok(_) => {}
            Err(err) => out.end = Some(Err(err)),
        }
    }
    out
}

fn tool(name: &str) -> CanonicalToolSpec {
    CanonicalToolSpec {
        name: name.to_owned(),
        description: Some("A tool".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"path":{"type":"string"}}}"#
                .to_owned(),
        },
    }
}

/// A call as the model writes it, in a code fence of its own.
fn call(body: &str) -> String {
    format!("````text\n<agy_tool_call_$nonce>\n{body}\n</agy_tool_call_$nonce>\n````")
}

#[tokio::test(start_paused = true)]
async fn calls_are_checked_as_a_batch_and_a_stuck_page_is_replaced() {
    let read = call(r#"{"name": "read_file", "arguments": {"path": "a.txt"}}"#);
    let unknown = call(r#"{"name": "rm", "arguments": {}}"#);
    let browser = FakeBrowser::connect(
        Arc::new(BrowserBridge::unsaved()),
        [
            // An unknown tool holds back its valid sibling, and is corrected once.
            FakeReply::blocks(["Let me look.", &read, &unknown]),
            FakeReply::failure("page", "stuck"),
            // The model opened the fence in the middle of a line.
            FakeReply::blocks([&format!("Once more.{read}")]),
        ],
    )
    .await;
    let started = Instant::now();
    let out = turn(
        &GeminiAppRuntime::new(browser.bridge()),
        &[tool("read_file")],
    )
    .await;
    // A pause follows each message, and a longer one a page that got stuck.
    assert_eq!(started.elapsed().as_secs(), 5 + 15);
    assert!(matches!(out.end, Some(Ok(ChatStop::ToolUse))), "{out:?}");
    assert_eq!(out.text, "Let me look.\n\nOnce more.");
    let [call] = out.calls.as_slice() else {
        panic!("one call: {out:?}");
    };
    assert_eq!(call.name, "read_file");

    let received = browser.received();
    let [first, corrected, again] = received.as_slice() else {
        panic!("three messages: {received:?}");
    };
    assert_eq!(
        (&first["model"], &first["level"]),
        (&"carbon".into(), &"high".into())
    );
    // Each message is a chat of its own, so it carries all before it.
    assert_eq!(corrected, again);
    let (first, corrected) = (
        first["prompt"].as_str().unwrap(),
        corrected["prompt"].as_str().unwrap(),
    );
    assert!(first.contains("You are a coding agent.") && first.contains("Look at a.txt"));
    assert!(corrected.starts_with(first) && corrected.contains("Let me look."));
}

#[tokio::test(start_paused = true)]
async fn what_the_page_refuses_is_told_apart() {
    for (kind, class) in [
        ("check", ErrorClass::AuthFailed),
        ("signed_out", ErrorClass::AuthFailed),
        ("model", ErrorClass::ModelUnavailable),
        ("limit", ErrorClass::QuotaExhausted),
        ("refused", ErrorClass::UpstreamUnavailable),
    ] {
        let browser = FakeBrowser::connect(
            Arc::new(BrowserBridge::unsaved()),
            [FakeReply::failure(kind, "no"), FakeReply::blocks(["Yes."])],
        )
        .await;
        let runtime = GeminiAppRuntime::new(browser.bridge());
        let Some(Err(err)) = turn(&runtime, &[]).await.end else {
            panic!("{kind} is an error");
        };
        assert_eq!(err.error_class(), class, "{kind}");
        assert_eq!(browser.received().len(), 1, "nothing is sent again");

        if kind == "check" {
            // Nothing more goes out until the person has answered it and tests the instance.
            assert!(matches!(turn(&runtime, &[]).await.end, Some(Err(_))));
            assert_eq!(browser.received().len(), 1);
            runtime.models().await.unwrap();
        }
        assert_eq!(turn(&runtime, &[]).await.text, "Yes.", "after {kind}");
    }
}
