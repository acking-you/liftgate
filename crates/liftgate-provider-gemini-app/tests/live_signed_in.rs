use std::time::Duration;

use liftgate_provider_gemini_app::{
    GeminiAppInstanceConfig, GeminiAppInstancePool, GeminiAppStreamEvent, GeminiAppTurnRequest,
};
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
};
use liftgate_types::provider::ProviderId;

fn user_msg(text: &str) -> CanonicalMessage {
    CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(text.to_owned())],
    }
}

async fn run_turn(
    pool: &GeminiAppInstancePool,
    cfg: &GeminiAppInstanceConfig,
    req: GeminiAppTurnRequest,
) -> (
    String,
    Vec<(String, String, String)>,
    Option<String>,
    u64,
    bool,
) {
    let mut stream = pool.execute_turn(cfg, req).await.expect("turn start");
    let reused = stream.reused_conversation;
    let turn_index = stream.turn_index;
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut stop = None;
    while let Some(ev) = stream.events_rx.recv().await {
        match ev.expect("event") {
            GeminiAppStreamEvent::TextDelta(t) => text.push_str(&t),
            GeminiAppStreamEvent::ToolCall {
                id,
                name,
                arguments_json,
                ..
            } => calls.push((id, name, arguments_json)),
            GeminiAppStreamEvent::Completed { stop_reason } => {
                stop = Some(stop_reason.as_str().to_owned())
            }
            _ => {}
        }
    }
    (text, calls, stop, turn_index, reused)
}

#[tokio::test]
#[ignore = "needs a live Google session cookie: run with --ignored"]
async fn live_gemini_app_turn_and_tool_round_trip() {
    let cookie_path = std::env::var("GEMINI_COOKIE_FILE")
        .expect("GEMINI_COOKIE_FILE must point to a cookie file");
    let cookie = std::fs::read_to_string(cookie_path).expect("cookie file");
    let cfg = GeminiAppInstanceConfig {
        instance_id: ProviderId::try_new("gemini-app").unwrap(),
        endpoint: "https://gemini.google.com".to_owned(),
        credential: cookie.trim().to_owned(),
        proxy: None,
        force_direct_proxy: false,
        language: "en".to_owned(),
        model_selector: None,
    };
    let pool = GeminiAppInstancePool::new();
    let report = pool.probe(&cfg).await.expect("probe");
    println!(
        "PROBE status={:?} build={:?}",
        report.account_status, report.build_label
    );

    let (text, calls, stop, turn, reused) = run_turn(
        &pool,
        &cfg,
        GeminiAppTurnRequest {
            model: "gemini-app-auto".to_owned(),
            system_instructions: None,
            messages: vec![user_msg("Say the single word: pong")],
            client_tools: Vec::new(),
            native_chat: false,
            ephemeral: false,
            timeout: Duration::from_secs(90),
        },
    )
    .await;
    println!(
        "TURN1 turn={turn} reused={reused} stop={stop:?} calls={} text={text:?}",
        calls.len()
    );
    assert!(!text.trim().is_empty(), "turn 1 returned no text");

    let read_tool = CanonicalToolSpec {
        name: "read_file".to_owned(),
        description: Some("Read a small text file and return its contents".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"path":{"type":"string","description":"file path"}},"required":["path"]}"#.to_owned(),
        },
    };
    let first = vec![user_msg(
        "Use the read_file tool to read Cargo.toml, then tell me the package version.",
    )];
    let (text2, calls2, stop2, turn2, reused2) = run_turn(
        &pool,
        &cfg,
        GeminiAppTurnRequest {
            model: "gemini-app-auto".to_owned(),
            system_instructions: None,
            messages: first.clone(),
            client_tools: vec![read_tool.clone()],
            native_chat: false,
            ephemeral: false,
            timeout: Duration::from_secs(120),
        },
    )
    .await;
    println!("TURN2 turn={turn2} reused={reused2} stop={stop2:?} calls={calls2:?} text={text2:?}");

    if let Some((call_id, name, args)) = calls2.first() {
        let mut messages = first.clone();
        messages.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: args.clone(),
                is_custom: false,
            }],
        });
        messages.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: call_id.clone(),
                output: "[workspace]\nname = \"liftgate\"\nversion = \"0.3.55\"\n".to_owned(),
                is_error: false,
            }],
        });
        let (text3, calls3, stop3, turn3, reused3) = run_turn(
            &pool,
            &cfg,
            GeminiAppTurnRequest {
                model: "gemini-app-auto".to_owned(),
                system_instructions: None,
                messages,
                client_tools: vec![read_tool],
                native_chat: false,
                ephemeral: false,
                timeout: Duration::from_secs(120),
            },
        )
        .await;
        println!(
            "TURN3 turn={turn3} reused={reused3} stop={stop3:?} calls={} text={text3:?}",
            calls3.len()
        );
        assert!(reused3, "turn 3 should continue the same conversation");
        assert!(!text3.trim().is_empty(), "turn 3 returned no text");
    } else {
        println!("TURN2 no tool call; model answered directly");
    }
}
