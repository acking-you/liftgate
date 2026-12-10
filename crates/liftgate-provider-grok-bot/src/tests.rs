//! End-to-end turns against the loopback mock.

use std::sync::Arc;
use std::time::Duration;

use liftgate_grok_bot_auth::GrokBotAuthCache;
use liftgate_grok_bot_proto::desktop_mcp::MCP_SERVER_ID;
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
};
use serde_json::json;

use crate::{
    GrokBotInstancePool, GrokBotStopReason, GrokBotStreamEvent, GrokBotTurnRequest,
    GrokBotTurnStream,
    testing::{MockGrokBot, Reply},
};

fn user(text: &str) -> CanonicalMessage {
    CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(text.to_owned())],
    }
}

fn read_file_tool() -> CanonicalToolSpec {
    CanonicalToolSpec {
        name: "read_file".to_owned(),
        description: Some("Read a file".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            })
            .to_string(),
        },
    }
}

fn turn(messages: Vec<CanonicalMessage>, tools: Vec<CanonicalToolSpec>) -> GrokBotTurnRequest {
    GrokBotTurnRequest {
        model: "grok-bot-auto".to_owned(),
        system_instructions: Some("Be terse.".to_owned()),
        messages,
        outbound_messages: None,
        anthropic_tool_ids: false,
        client_tools: tools,
        virtualized_catalog: None,
        native_chat: false,
        ephemeral: false,
        timeout: Duration::from_secs(20),
    }
}

/// The turn's text, its tool calls and how it ended.
async fn collect(
    mut stream: GrokBotTurnStream,
) -> (String, Vec<(String, String, String)>, GrokBotStopReason) {
    let mut text = String::new();
    let mut calls = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), stream.events_rx.recv())
            .await
            .expect("the turn makes progress")
            .expect("the turn ends with Completed")
            .expect("the turn succeeds");
        match event {
            GrokBotStreamEvent::TextDelta(delta) => text.push_str(&delta),
            GrokBotStreamEvent::ToolCall {
                id,
                name,
                arguments_json,
                ..
            } => calls.push((id, name, arguments_json)),
            GrokBotStreamEvent::Completed { stop_reason } => return (text, calls, stop_reason),
            GrokBotStreamEvent::HostedWeb(_) | GrokBotStreamEvent::ZeroRttLocalTool { .. } => {}
        }
    }
}

fn pool() -> GrokBotInstancePool {
    GrokBotInstancePool::new(Arc::new(GrokBotAuthCache::new(None)))
}

#[tokio::test]
async fn a_session_streams_its_reply_and_keeps_its_bot_for_the_next_turn() {
    let mock = MockGrokBot::start().await;
    let (pool, cfg) = (pool(), mock.config("grok-bot"));
    mock.reply([
        Reply::Text("Hello there!".into()),
        Reply::Text("Again.".into()),
    ]);

    let first = pool
        .execute_turn(&cfg, turn(vec![user("hi")], Vec::new()))
        .await
        .expect("first turn starts");
    assert!(!first.reused_warm_session);
    let (text, calls, stop) = collect(first).await;
    assert_eq!(
        (text.as_str(), calls.len(), stop),
        ("Hello there!", 0, GrokBotStopReason::EndTurn)
    );

    let history = vec![
        user("hi"),
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::Text("Hello there!".into())],
        },
        user("and now?"),
    ];
    let second = pool
        .execute_turn(&cfg, turn(history, Vec::new()))
        .await
        .expect("second turn starts");
    assert!(second.reused_warm_session);
    assert_eq!(collect(second).await.0, "Again.");

    assert_eq!(mock.bots_created(), 1);
    let sent = mock.sent();
    assert!(sent[0].text.contains("<developer_instructions>\nBe terse."));
    assert_eq!(
        sent[1].text, "and now?",
        "a warm turn sends only the new message"
    );
    pool.shutdown().await;
    assert_eq!(
        mock.deleted(),
        ["bot-1"],
        "shutdown deletes the session bot"
    );
}

#[tokio::test]
async fn a_tool_call_suspends_the_turn_and_its_result_resumes_the_same_bot() {
    let mock = MockGrokBot::start().await;
    let (pool, cfg) = (pool(), mock.config("grok-bot"));
    mock.reply([Reply::ToolCall {
        name: "read_file".into(),
        args: json!({ "path": "Cargo.toml" }),
        then: "It is a workspace.".into(),
    }]);

    let first = pool
        .execute_turn(&cfg, turn(vec![user("read it")], vec![read_file_tool()]))
        .await
        .expect("turn starts");
    let (_, calls, stop) = collect(first).await;
    assert_eq!(stop, GrokBotStopReason::ToolUse);
    let [(call_id, name, args)] = calls.as_slice() else {
        panic!("one tool call, got {calls:?}");
    };
    assert_eq!(
        (name.as_str(), args.as_str()),
        ("read_file", r#"{"path":"Cargo.toml"}"#)
    );
    assert!(
        mock.sent()[0]
            .mcp_config_json
            .as_deref()
            .is_some_and(|c| c.contains(MCP_SERVER_ID))
    );

    let history = vec![
        user("read it"),
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: args.clone(),
                is_custom: false,
            }],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: call_id.clone(),
                output: "[workspace]".into(),
                is_error: false,
            }],
        },
    ];
    let second = pool
        .execute_turn(&cfg, turn(history, vec![read_file_tool()]))
        .await
        .expect("resumed turn starts");
    assert!(second.reused_warm_session);
    let (text, _, stop) = collect(second).await;
    assert_eq!(
        (text.as_str(), stop),
        ("It is a workspace.", GrokBotStopReason::EndTurn)
    );
    assert_eq!(mock.bots_created(), 1);
    assert_eq!(
        mock.sent().len(),
        1,
        "the result went back as the tool answer, not a message"
    );
    let answer = &mock.submitted()[0];
    assert!(
        answer
            .desktop_mcp_result
            .as_ref()
            .is_some_and(|r| r.result_json.contains("[workspace]"))
    );
}

#[tokio::test]
async fn without_the_plugin_tools_travel_as_xml_and_calls_are_parsed_from_the_reply() {
    let mock = MockGrokBot::start().await;
    mock.without_plugins();
    let (pool, cfg) = (pool(), mock.config("grok-bot"));
    mock.reply([Reply::XmlToolCall {
        name: "read_file".into(),
        args: json!({ "path": "a.rs" }),
    }]);

    let stream = pool
        .execute_turn(&cfg, turn(vec![user("open a.rs")], vec![read_file_tool()]))
        .await
        .expect("turn starts");
    let (text, calls, stop) = collect(stream).await;
    assert_eq!(stop, GrokBotStopReason::ToolUse);
    assert_eq!(text.trim(), "Let me check.");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "read_file");
    assert!(
        mock.sent()[0].text.contains("<client_tools>"),
        "the catalog is in the prompt"
    );
}
