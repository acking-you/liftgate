use std::sync::Arc;
use std::time::Duration;

use liftgate_gemini_app_proto::{Refusal, ReplyError};
use liftgate_provider_chat::{ChatEvent, ChatStop, ChatTurnRequest, ClientToolCall, ToolBridge};
use liftgate_types::{
    canonical::{
        CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
    },
    provider::{ProviderDriverKind, ProviderId, ProviderProfileConfig},
};

use crate::testing::{FakeReply, MockGeminiApp, TEST_COOKIE};
use crate::{GeminiAppInstanceConfig, GeminiAppInstancePool, GeminiAppRuntimeError};

fn profile() -> ProviderProfileConfig {
    ProviderProfileConfig::builtin(ProviderId::gemini_app(), ProviderDriverKind::GeminiApp)
}

fn config() -> GeminiAppInstanceConfig {
    let mut profile = profile();
    profile.force_direct_proxy = true;
    GeminiAppInstanceConfig::from_profile(&profile, Some(TEST_COOKIE), None).unwrap()
}

fn message(role: CanonicalRole, part: CanonicalPart) -> CanonicalMessage {
    CanonicalMessage {
        role,
        parts: vec![part],
    }
}

fn user(text: &str) -> CanonicalMessage {
    message(CanonicalRole::User, CanonicalPart::Text(text.to_owned()))
}

/// What a harness makes of a turn's events.
#[derive(Debug, Default)]
struct Outcome {
    text: String,
    calls: Vec<ClientToolCall>,
    reused: bool,
    end: Option<Result<ChatStop, GeminiAppRuntimeError>>,
}

impl Outcome {
    /// The turn as the harness sends it back: the reply, with the arguments it `edited`, and what
    /// each call `returned`.
    fn echo(
        self,
        edited: impl Fn(String) -> String,
        returned: impl Fn(&str) -> String,
    ) -> Vec<CanonicalMessage> {
        let mut reply = message(CanonicalRole::Assistant, CanonicalPart::Text(self.text));
        let mut results = CanonicalMessage {
            role: CanonicalRole::User,
            parts: Vec::new(),
        };
        for call in self.calls {
            results.parts.push(CanonicalPart::ToolResult {
                call_id: call.call_id.clone(),
                output: returned(&call.name),
                is_error: false,
            });
            reply.parts.push(CanonicalPart::ToolCall {
                call_id: call.call_id,
                name: call.name,
                arguments: edited(call.arguments),
                is_custom: call.is_custom,
            });
        }
        if results.parts.is_empty() {
            vec![reply]
        } else {
            vec![reply, results]
        }
    }
}

async fn turn(
    pool: &GeminiAppInstancePool,
    messages: &[CanonicalMessage],
    client_tools: &[CanonicalToolSpec],
) -> Outcome {
    let mut stream = pool.execute_turn(
        &config(),
        ChatTurnRequest {
            system_instructions: None,
            messages: messages.to_vec(),
            tools: Arc::new(ToolBridge::new(client_tools.to_vec(), None, None)),
            ephemeral: false,
            timeout: Duration::from_secs(20),
        },
    );
    let mut out = Outcome {
        reused: stream.session.reused,
        ..Outcome::default()
    };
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

fn read_file() -> CanonicalToolSpec {
    CanonicalToolSpec {
        name: "read_file".to_owned(),
        description: Some("Read a file".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"path":{"type":"string"}}}"#
                .to_owned(),
        },
    }
}

fn call(body: &str) -> String {
    format!("<agy_tool_call_$nonce>{body}</agy_tool_call_$nonce>")
}

const READ: &str = r#"{"name": "read_file", "arguments": {"path": "a.txt"}}"#;

#[tokio::test]
async fn tool_calls_are_checked_as_a_batch_and_answered_in_the_same_conversation() {
    let peer = MockGeminiApp::start().await;
    let pool = GeminiAppInstancePool::with_test_peer(&peer.url);
    let tools = [
        read_file(),
        CanonicalToolSpec {
            name: "apply_patch".to_owned(),
            description: None,
            kind: CanonicalToolKind::Custom { format_json: None },
        },
    ];
    let patch = "*** Begin Patch\n*** Add File: b.txt\n+b\n*** End Patch";
    peer.reply([
        // An unknown tool holds back its valid sibling, and is corrected once.
        FakeReply::answer(&format!(
            "Let me look 😀.\n{}{}",
            call(READ),
            call(r#"{"name": "rm", "arguments": {}}"#)
        )),
        FakeReply::answer(&format!(
            "{}\n{}",
            call(READ),
            call(&format!("\napply_patch\n{patch}\n"))
        )),
        // An open code fence and an unpaired marker are closed provisionally in each frame.
        FakeReply::Answer(vec![
            "Use:\n- ```rust\n  let a\n  ```".to_owned(),
            "Use:\n- ```rust\n  let a = 1;\n  ```\nand \\*so".to_owned(),
            "Use:\n- ```rust\n  let a = 1;\n  ```\nand *so on*.".to_owned(),
        ]),
        // A rewrite of what was shown already does not swallow the call after it.
        FakeReply::Answer(vec![
            "I will now read the file once more to be sure of it.".repeat(4),
            format!("Checking.\n{}", call(READ)),
        ]),
    ]);

    let mut messages = vec![user("Read a.txt")];
    let first = turn(&pool, &messages, &tools).await;
    assert!(matches!(first.end, Some(Ok(ChatStop::ToolUse))));
    assert_eq!(first.text.trim(), "Let me look 😀.");
    let [read_call, patch_call] = first.calls.as_slice() else {
        panic!("expected two calls: {first:?}");
    };
    assert_eq!(read_call.arguments, r#"{"path":"a.txt"}"#);
    // A custom tool takes its input as is, not wrapped in JSON.
    assert!(patch_call.is_custom);
    assert_eq!(patch_call.arguments.trim(), patch);

    // A harness may fill in the arguments it was given before it sends them back.
    messages.extend(first.echo(
        |arguments| arguments.replace('}', r#","limit":null}"#),
        |tool| format!("ran {tool}"),
    ));
    // The page's token expires between the turns.
    peer.expire_tokens();
    let second = turn(&pool, &messages, &tools).await;
    assert!(second.reused);
    assert!(matches!(second.end, Some(Ok(ChatStop::EndTurn))));
    assert_eq!(
        second.text,
        "Use:\n- ```rust\n  let a = 1;\n  ```\nand *so on*."
    );
    messages.extend(second.echo(|arguments| arguments, str::to_owned));
    messages.push(user("Again"));
    let third = turn(&pool, &messages, &tools).await;
    assert!(third.reused);
    assert_eq!(third.calls.len(), 1, "{third:?}");

    let received = peer.received();
    let [opening, correction, results, _] = received.as_slice() else {
        panic!("expected four messages: {received:?}");
    };
    assert!(received.iter().all(|m| m.cookie == TEST_COOKIE));
    assert_eq!(opening.continues, ["", "", ""]);
    assert!(opening.prompt.contains("- read_file: Read a file"));
    assert_eq!(correction.continues, ["c_1", "r_1", "rc_1"]);
    assert!(correction.prompt.starts_with("<client_tool_error>"));
    assert_eq!(results.continues, ["c_1", "r_2", "rc_2"]);
    assert!(results.prompt.contains("ran read_file"));
    assert!(!results.prompt.contains("Read a.txt"));
}

#[tokio::test]
async fn histories_that_differ_only_in_a_call_id_or_result_keep_their_own_conversations() {
    let peer = MockGeminiApp::start().await;
    let pool = GeminiAppInstancePool::with_test_peer(&peer.url);
    let tools = [read_file()];
    peer.reply([
        FakeReply::answer(&call(READ)),
        FakeReply::answer(&call(READ)),
        FakeReply::answer("Noted."),
        FakeReply::answer("Noted."),
        FakeReply::answer("It said yes."),
    ]);
    // Two sessions start alike. Only the ids of their calls tell them apart.
    let opening = vec![user("Read a.txt")];
    let call = turn(&pool, &opening, &tools).await.calls;
    assert!(!turn(&pool, &opening, &tools).await.reused);
    // The first one's call came back with two results of one length, and got the same answer.
    let mut histories = Vec::new();
    for result in ["yes", "no!"] {
        let echoed = Outcome {
            calls: call.clone(),
            ..Outcome::default()
        }
        .echo(|arguments| arguments, |_| result.to_owned());
        let mut messages = [opening.clone(), echoed].concat();
        let noted = turn(&pool, &messages, &tools).await;
        messages.extend(noted.echo(|arguments| arguments, str::to_owned));
        messages.push(user("What did it say?"));
        histories.push(messages);
    }

    let said = turn(&pool, &histories[0], &tools).await;
    assert!(said.reused);
    let received = peer.received();
    let [_, _, yes, no, asked] = received.as_slice() else {
        panic!("expected five messages: {received:?}");
    };
    assert_eq!(yes.continues, ["c_1", "r_1", "rc_1"]);
    assert_eq!(no.continues, ["", "", ""]);
    assert_eq!(asked.continues, ["c_1", "r_3", "rc_3"]);
    assert_eq!(asked.prompt, "What did it say?");
}

#[tokio::test]
async fn an_unfinished_or_refused_reply_fails_and_a_retry_continues_the_conversation() {
    let peer = MockGeminiApp::start().await;
    let pool = GeminiAppInstancePool::with_test_peer(&peer.url);
    peer.reply([
        FakeReply::answer("Hello."),
        FakeReply::Cut(vec!["Half an ans".to_owned()]),
        FakeReply::Refuse(1037),
        FakeReply::answer("Fine."),
    ]);
    let mut messages = vec![user("Hi")];
    let first = turn(&pool, &messages, &[]).await;
    messages.extend(first.echo(|arguments| arguments, str::to_owned));
    messages.push(user("How are you?"));

    let cut = turn(&pool, &messages, &[]).await;
    assert_eq!(cut.text, "Half an ans");
    assert!(matches!(
        cut.end,
        Some(Err(GeminiAppRuntimeError::Reply(ReplyError::Incomplete)))
    ));
    let refused = turn(&pool, &messages, &[]).await;
    assert!(matches!(
        refused.end,
        Some(Err(GeminiAppRuntimeError::Reply(ReplyError::Refused(
            Refusal::UsageLimit
        ))))
    ));
    let retried = turn(&pool, &messages, &[]).await;
    assert_eq!(retried.text, "Fine.");

    let received = peer.received();
    assert_eq!(received.len(), 4, "nothing is resent on its own");
    for resent in &received[1..] {
        assert_eq!(resent.continues, ["c_1", "r_1", "rc_1"]);
        assert_eq!(resent.prompt, "How are you?");
    }

    peer.sign_out();
    let signed_out = turn(&pool, &messages, &[]).await;
    assert!(matches!(
        signed_out.end,
        Some(Err(GeminiAppRuntimeError::SignedOut { .. }))
    ));
    assert_eq!(peer.received().len(), 4, "no message goes out signed out");
}

#[test]
fn the_cookie_is_checked_hidden_and_kept_to_google() {
    for endpoint in [
        "http://gemini.google.com",
        "https://gemini.google.com.evil.test",
        "https://gemini.google.com:8443",
        "https://gemini.google.com@evil.test",
        "http://127.0.0.1:9",
    ] {
        let mut profile = profile();
        profile.endpoint = Some(endpoint.to_owned());
        assert!(
            matches!(
                GeminiAppInstanceConfig::from_profile(&profile, Some(TEST_COOKIE), None),
                Err(GeminiAppRuntimeError::UntrustedEndpoint { .. })
            ),
            "{endpoint}"
        );
    }
    for cookie in [
        "",
        "SID=x",
        "__Secure-1PSID=",
        "__Secure-1PSID=x\r\nX-Injected: y",
        r#"{"a": "b; __Secure-1PSID=x"}"#,
    ] {
        assert!(
            GeminiAppInstanceConfig::from_profile(&profile(), Some(cookie), None).is_err(),
            "{cookie}"
        );
    }
    let cfg = GeminiAppInstanceConfig::from_profile(
        &profile(),
        Some(r#"{"__Secure-1PSID": "secret", "SID": "secret"}"#),
        None,
    )
    .unwrap();
    assert_eq!(cfg.cookie.header(), "SID=secret; __Secure-1PSID=secret");
    assert!(!format!("{cfg:?}").contains("secret"));
}
