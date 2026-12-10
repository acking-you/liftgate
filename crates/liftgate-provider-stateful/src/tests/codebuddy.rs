use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::codebuddy::{
    QuotaRefusal, classify_codebuddy_error, codebuddy_default_args, parse_credit_update,
};
use crate::stdio_rpc::{StatefulRpcError, UpstreamFailure};

#[test]
fn codebuddy_dialect_turns_built_in_tools_off_for_its_own_binary_only() {
    let args = StatefulDialect::CodeBuddyAcp.default_args();
    assert_eq!(args, codebuddy_default_args());
    assert_eq!(args, ["--acp", "--tools", "", "--strict-mcp-config"]);
    for program in [
        "codebuddy",
        "/usr/local/bin/codebuddy",
        "cbc",
        "codebuddy.exe",
        "",
    ] {
        assert_eq!(
            StatefulDialect::CodeBuddyAcp
                .default_args_for_program(std::path::Path::new(program), false),
            args,
            "{program}"
        );
    }
    assert_eq!(
        StatefulDialect::CodeBuddyAcp
            .default_args_for_program(std::path::Path::new("/opt/wrapper.sh"), false),
        ["--acp"]
    );
    assert!(StatefulDialect::CodeBuddyAcp.is_acp());
    assert!(!StatefulDialect::CodexAppServer.is_acp());
}

#[test]
fn rate_limit_refusal_keeps_its_quota_and_reset_time() {
    let error = json!({
        "code": 6004,
        "message": "rate limited",
        "data": {
            "display": {"type": "LIMIT_AUTHORIZE"},
            "resetAt": 1_790_000_000u64,
            "quota": {
                "model": "glm-5",
                "status": "active",
                "percent": 42.5,
                "resetAt": 1_790_000_100u64,
                "sharedModels": ["glm-5", {"model": "kimi-k3"}]
            }
        }
    });
    let (kind, refusal) =
        classify_codebuddy_error(6004, error.get("data"), &error).expect("a CodeBuddy refusal");
    assert_eq!(kind, UpstreamFailure::RateLimited);
    let refusal = refusal.expect("details");
    assert_eq!(refusal.display_type.as_deref(), Some("LIMIT_AUTHORIZE"));
    // `resetAt` is in seconds.
    assert_eq!(refusal.resets_at_unix_ms, Some(1_790_000_000_000));
    let quota = refusal.quota.expect("quota");
    assert_eq!(quota.model.as_deref(), Some("glm-5"));
    assert_eq!(quota.used_percent, Some(42.5));
    assert_eq!(quota.resets_at_unix_ms, Some(1_790_000_100_000));
    assert_eq!(quota.shared_models, ["glm-5", "kimi-k3"]);
}

#[test]
fn used_up_quota_and_quota_exceed_are_exhausted_until_the_cycle_ends() {
    for quota in [
        json!({"status": "EXHAUSTED"}),
        json!({"status": "ok", "percent": 100}),
        json!({"percent": "100.0"}),
    ] {
        let error = json!({"code": 6004, "message": "quota", "data": {"quota": quota}});
        let (kind, _) = classify_codebuddy_error(6004, error.get("data"), &error).expect("refusal");
        assert_eq!(kind, UpstreamFailure::QuotaExhausted, "{quota}");
    }

    // `quotaExceed` one level further down, with the cycle end in milliseconds.
    let error = json!({
        "code": -32603,
        "message": "Internal error",
        "data": {"error": {"quotaExceed": {
            "consumed": 300, "limit": 300,
            "cycleStart": 1_788_000_000_000u64, "cycleEnd": 1_790_600_000_000u64
        }, "resetAt": 1_790_000_000u64}}
    });
    let (kind, refusal) =
        classify_codebuddy_error(-32603, error.get("data"), &error).expect("refusal");
    assert_eq!(kind, UpstreamFailure::QuotaExhausted);
    let refusal = refusal.expect("details");
    // The cycle end wins over `resetAt`.
    assert_eq!(refusal.resets_at_unix_ms, Some(1_790_600_000_000));
    let exceeded = refusal.exceeded.expect("quotaExceed");
    assert_eq!(exceeded.consumed, Some(300.0));
    assert_eq!(exceeded.limit, Some(300.0));
}

#[test]
fn restricted_account_needs_sign_in_and_other_errors_are_not_codebuddy_ones() {
    let error = json!({"code": 11140, "message": "unusual activity"});
    assert_eq!(
        classify_codebuddy_error(11140, None, &error),
        Some((UpstreamFailure::AuthRequired, None))
    );
    let wrapped = json!({"code": -32603, "message": "x", "data": {"code": 11140}});
    assert_eq!(
        classify_codebuddy_error(-32603, wrapped.get("data"), &wrapped),
        Some((UpstreamFailure::AuthRequired, None))
    );
    let plain = json!({"code": -32602, "message": "bad params", "data": {"field": "x"}});
    assert_eq!(
        classify_codebuddy_error(-32602, plain.get("data"), &plain),
        None
    );
    let bare = json!({"code": 6004, "message": "slow down"});
    let (kind, refusal) = classify_codebuddy_error(6004, None, &bare).expect("refusal");
    assert_eq!(kind, UpstreamFailure::RateLimited);
    assert_eq!(refusal, Some(QuotaRefusal::default()));
}

#[test]
fn credit_updates_carry_thousandths_and_their_request() {
    let params = json!({"sessionId": "s"});
    let update = json!({
        "sessionUpdate": "usage_update",
        "usage": {"credit": 1.2345},
        "_meta": {"codebuddy.ai/conversationRequestId": "req-1"}
    });
    assert_eq!(
        parse_credit_update(&update, &params),
        Some((Some("req-1".to_owned()), 1235))
    );
    let on_params = json!({"_meta": {"codebuddy.ai/conversationRequestId": "req-2"}});
    let update = json!({"usage": {"credit": "2"}});
    assert_eq!(
        parse_credit_update(&update, &on_params),
        Some((Some("req-2".to_owned()), 2000))
    );
    assert_eq!(
        parse_credit_update(&json!({"usage": {"inputTokens": 3}}), &params),
        None
    );
    assert_eq!(
        parse_credit_update(&json!({"usage": {"credit": -1}}), &params),
        None
    );
}

/// A scripted `codebuddy --acp`: records what it was sent, then answers the prompt with
/// `prompt_answer`, after a credit report.
fn spawn_codebuddy(
    server_read: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    mut server_write: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    prompt_answer: Value,
) -> Arc<Mutex<Vec<Value>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        let mut lines = BufReader::new(server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let req: Value = serde_json::from_str(&line).expect("valid rpc");
            log.lock().expect("log").push(req.clone());
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let mut out = Vec::new();
            match req.get("method").and_then(Value::as_str).unwrap_or("") {
                "initialize" => {
                    out.push(json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1}}));
                }
                "session/new" => out.push(json!({"jsonrpc": "2.0", "id": id, "result": {
                    "sessionId": "cb_1",
                    "models": {
                        "currentModelId": "glm-5",
                        "availableModels": [
                            {"modelId": "glm-5", "name": "GLM-5"},
                            {"modelId": "kimi-k3", "name": "Kimi K3"}
                        ]
                    }
                }})),
                "session/set_model" => out.push(json!({"jsonrpc": "2.0", "id": id, "result": {}})),
                "session/prompt" => {
                    out.push(
                        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                            "sessionId": "cb_1",
                            "update": {"sessionUpdate": "agent_message_chunk",
                                       "content": {"type": "text", "text": "hi"}}
                        }}),
                    );
                    out.push(json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": "cb_1",
                        "update": {"sessionUpdate": "usage_update",
                                   "usage": {"inputTokens": 30, "outputTokens": 5, "credit": 0.75},
                                   "_meta": {"codebuddy.ai/conversationRequestId": "req-9"}}
                    }}));
                    let mut answer = prompt_answer.clone();
                    answer["jsonrpc"] = json!("2.0");
                    answer["id"] = id;
                    out.push(answer);
                }
                _ => {}
            }
            for msg in out {
                if server_write
                    .write_all(format!("{msg}\n").as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    });
    seen
}

fn codebuddy_input() -> StatefulTurnInput {
    StatefulTurnInput {
        dialect: StatefulDialect::CodeBuddyAcp,
        model: liftgate_types::provider::CODEBUDDY_DEFAULT_MODEL.to_owned(),
        effort: None,
        system_instructions: Some("Be brief.".to_owned()),
        prompt_text: "ping".to_owned(),
        images: Vec::new(),
        cwd: PathBuf::from("."),
        mcp_servers: Vec::new(),
        dynamic_tools: Vec::new(),
    }
}

#[tokio::test]
async fn codebuddy_turn_sends_plain_acp_keeps_the_cli_model_and_reports_credits() {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let seen = spawn_codebuddy(
        server_read,
        server_write,
        json!({"result": {"stopReason": "end_turn"}}),
    );
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, mut rx) = mpsc::channel(32);
    run_turn_on_peer(&peer, &codebuddy_input(), &tx)
        .await
        .expect("turn ok");
    drop(tx);
    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev.expect("ok event"));
    }
    assert!(events.contains(&StatefulStreamEvent::TextDelta("hi".to_owned())));
    assert!(events.contains(&StatefulStreamEvent::Credits {
        request_id: Some("req-9".to_owned()),
        credits_milli: 750,
    }));

    let seen = seen.lock().expect("log").clone();
    let method = |m: &str| seen.iter().find(|r| r["method"] == m).cloned();
    let init = method("initialize").expect("initialize");
    assert!(
        init["params"].get("_meta").is_none(),
        "no Grok _meta: {init}"
    );
    let new = method("session/new").expect("session/new");
    assert!(new["params"].get("_meta").is_none(), "no Grok _meta: {new}");
    assert!(
        new["params"].get("tools").is_none(),
        "no Grok tool list: {new}"
    );
    // The stand-in model keeps the CLI's own selection.
    assert!(method("session/set_model").is_none());
    // The system prompt rides in the first prompt, never on argv or in `_meta`.
    let prompt = method("session/prompt").expect("session/prompt");
    assert!(prompt.to_string().contains("Be brief."), "{prompt}");
}

#[tokio::test]
async fn codebuddy_quota_refusal_on_the_prompt_is_a_typed_upstream_failure() {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let _seen = spawn_codebuddy(
        server_read,
        server_write,
        json!({"error": {"code": 6004, "message": "quota", "data": {
            "quota": {"status": "exhausted", "resetAt": 1_790_000_000u64}
        }}}),
    );
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, _rx) = mpsc::channel(32);
    let res = run_turn_on_peer(&peer, &codebuddy_input(), &tx).await;
    match res {
        Err(StatefulRpcError::Upstream {
            kind: UpstreamFailure::QuotaExhausted,
            refusal: Some(refusal),
            ..
        }) => assert_eq!(refusal.resets_at_unix_ms, Some(1_790_000_000_000)),
        other => panic!("expected an exhausted quota, got {other:?}"),
    }
}

#[tokio::test]
async fn codebuddy_sign_in_error_on_the_prompt_needs_sign_in() {
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let _seen = spawn_codebuddy(
        server_read,
        server_write,
        json!({"error": {"code": -32000, "message": "Authentication required"}}),
    );
    let peer = StdioRpcPeer::from_io(client_read, client_write, 1024 * 1024, None);
    let (tx, _rx) = mpsc::channel(32);
    let res = run_turn_on_peer(&peer, &codebuddy_input(), &tx).await;
    assert!(
        matches!(
            res,
            Err(StatefulRpcError::Upstream {
                kind: UpstreamFailure::AuthRequired,
                ..
            })
        ),
        "{res:?}"
    );
}
