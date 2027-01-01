use super::*;
use liftgate_types::anthropic::normalize_anthropic_request;
use liftgate_types::canonical::{HistoryScope, NormalizedTurnRequest};
use serde_json::json;
use std::fs;

fn client() -> NormalizedTurnRequest {
    normalize_anthropic_request(serde_json::from_value(json!({
        "model":"claude-opus-5-6","max_tokens":42,
        "messages":[
          {"role":"user","content":"inspect the values"},
          {"role":"assistant","content":[
            {"type":"tool_use","id":"call_7","name":"lookup","input":{"password":"hidden-token","n":7}},
            {"type":"tool_use","id":"call_8","name":"lookup","input":{"n":8}}]},
          {"role":"user","content":[
            {"type":"tool_result","tool_use_id":"call_8","content":"</result>","is_error":true},
            {"type":"tool_result","tool_use_id":"call_7","content":"external value"}]}],
        "tools":[{"name":"lookup","input_schema":{"type":"object"}}]
    })).unwrap()).unwrap()
}
fn turn<'a>(store: &Store, req: &'a NormalizedTurnRequest) -> (Session, History<'a>) {
    let session = store
        .begin(Turn {
            link: None,
            instance: "claude-code",
            model: "claude-opus-5-6",
            protocol: "anthropic_messages",
            request: req,
        })
        .unwrap();
    session.classify(Stage::P2);
    (
        session,
        History {
            messages: &req.messages,
            tools: &req.client_tools,
            system_bytes: 64,
            context_tokens: 200_000,
            input_bytes: 1024 * 1024,
            output_tokens: 8192,
        },
    )
}

#[tokio::test]
async fn private_import_requires_ack_and_cleans_on_failure_pressure_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(Some(dir.path()));
    let req = client();
    let (session, history) = turn(&store, &req);
    let id = session.id().to_owned();
    let raw = dir
        .path()
        .join("claude-recovery/imports")
        .join(&id)
        .join("history.json");
    let delivery = session.import(history).await.unwrap();
    assert!(raw.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&raw).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(raw.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
    }
    let stored = fs::read_to_string(&raw).unwrap();
    assert!(!stored.contains("hidden-token"));
    assert!(!delivery.text.contains("</result>"));
    let doc: serde_json::Value =
        serde_json::from_str(delivery.text.split_once('\n').unwrap().1).unwrap();
    assert_eq!(doc["messages"][2]["content"][0]["is_error"], true);
    assert_eq!(doc["messages"][2]["content"][0]["output"], "</result>");
    assert_eq!(doc["tools"][0]["name"], "lookup");
    assert!(!session.acknowledged());
    assert!(store.collect(Some(id.clone())).await.is_err());
    assert!(raw.exists());
    session.accepted().await;
    assert!(session.acknowledged() && !raw.exists());
    assert!(store.collect(Some(id.clone())).await.is_err());
    let mut parked = session.finish(true).unwrap();
    assert!(store.collect(Some(id.clone())).await.is_err());
    parked.resumed();
    drop(parked);
    assert_eq!(store.detail(&id).unwrap().status, Status::Completed);
    assert_eq!(store.collect(Some(id.clone())).await.unwrap().reclaimed, 1);

    let (session, mut history) = turn(&store, &req);
    let limited = session.id().to_owned();
    history.context_tokens = 128;
    assert!(matches!(
        session.import(history).await,
        Err(Failure::ContextLimit)
    ));
    session.fail(Failure::ContextLimit);
    drop(session);
    let detail = store.detail(&limited).unwrap();
    assert_eq!(detail.failed_stage, Some(Stage::P2));
    assert_eq!(detail.stage, Stage::P3);
    assert_eq!(detail.files, Files::Present);
    assert!(
        store
            .collect(Some(limited.clone()))
            .await
            .unwrap()
            .freed_bytes
            > 0
    );

    let (session, history) = turn(&store, &req);
    let cancelled = session.id().to_owned();
    session.import(history).await.unwrap();
    drop(session);
    assert_eq!(store.detail(&cancelled).unwrap().status, Status::Cancelled);
    store
        .set_policy(Policy {
            failed_seconds: 0,
            ..Policy::default()
        })
        .await
        .unwrap();
    assert_eq!(store.detail(&cancelled).unwrap().files, Files::Reclaimed);
    let page = store.page("", 0, 10);
    assert_eq!(page.stats.disk_bytes, 0);
    assert_eq!(page.stats.imports, 3);
    assert_eq!(page.stats.successful, 1);
    assert!(
        !serde_json::to_string(&page)
            .unwrap()
            .contains("external value")
    );

    // Simulate a crash after the active record and file have reached disk.
    let cold = tempfile::tempdir().unwrap();
    let disk = disk::Disk::open(cold.path()).unwrap();
    let mut row = detail;
    row.status = Status::Loading;
    row.stage = Stage::P2;
    row.failure = None;
    disk.record(&limited, Some(&row)).unwrap();
    disk.roundtrip(&limited, b"{}", false).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            dir.path(),
            cold.path()
                .join("claude-recovery/imports")
                .join("a".repeat(32)),
        )
        .unwrap();
    }
    drop(disk);
    let restarted = Store::open(Some(cold.path()));
    assert_eq!(restarted.page("", 0, 10).orphaned, 1);
    assert_eq!(
        restarted.detail(&limited).unwrap().failure,
        Some(Failure::Interrupted)
    );
    assert_eq!(restarted.detail(&limited).unwrap().files, Files::Reclaimed);
    assert!(dir.path().join("claude-recovery/writer.lock").exists());
    assert!(!valid_id("../outside"));
}

#[tokio::test]
async fn scope_and_capacity_never_cross_gateway_principals() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(Some(dir.path()));
    let req = client();
    let link = |scope: &str| {
        service_link(&json!({"id":"b".repeat(32),"usage_id":format!("llm-usage-{}",uuid::Uuid::new_v4()),
        "source":"grok","source_model":"grok-4.7","requested_model":"claude-opus-5-6","ownership":"verified","scope":scope}).to_string())
    };
    assert!(link("missing").is_none());
    let owner = HistoryScope::Account {
        instance: liftgate_types::provider::ProviderId::claude_code(),
        owner: [5; 32],
    };
    let a = scope_account(owner.clone(), link(&"b".repeat(64)).as_ref());
    assert_ne!(
        a,
        scope_account(owner.clone(), link(&"a".repeat(64)).as_ref())
    );
    assert_ne!(a, owner);
    let policy = Policy {
        history_bytes: 1024 * 1024,
        capacity_bytes: 1024 * 1024,
        ..Policy::default()
    };
    store.set_policy(policy).await.unwrap();
    assert!(
        store
            .set_policy(Policy {
                low_percent: 90,
                ..policy
            })
            .await
            .is_err()
    );
    let mut large = req.clone();
    large.messages[0].parts = vec![liftgate_types::canonical::CanonicalPart::Text(
        "x".repeat(540_000),
    )];
    let (first, history) = turn(&store, &large);
    first.import(history).await.unwrap();
    let (second, history) = turn(&store, &large);
    assert!(matches!(
        second.import(history).await,
        Err(Failure::Capacity)
    ));
    assert!(store.detail(first.id()).unwrap().protected());
    let id = first.id().to_owned();
    drop(first);
    let (third, history) = turn(&store, &large);
    third.import(history).await.unwrap();
    assert_eq!(store.detail(&id).unwrap().files, Files::Reclaimed);
    assert!(store.detail(third.id()).unwrap().protected());
    third.accepted().await;
}

#[tokio::test]
async fn fork_preserves_tool_payloads_as_data_and_accounts_for_the_whole_context() {
    use liftgate_types::canonical::CanonicalPart;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(Some(dir.path()));
    let mut req = client();
    // Keep the real answer separate from the following two parallel calls.
    let user = req.messages[0].clone();
    let mut reply = req.messages[1].clone();
    reply.parts = vec![CanonicalPart::Text("Completed earlier task.".into())];
    assert!(crate::reply_boundary(&req.messages).is_none());
    req.messages.splice(..0, [user, reply]);
    let CanonicalPart::ToolCall { arguments, .. } = &mut req.messages[3].parts[0] else {
        unreachable!()
    };
    *arguments = json!({"n":7,"path":"a".repeat(1500),"api_key":"private-value"}).to_string();
    let CanonicalPart::ToolResult { output, .. } = &mut req.messages[4].parts[0] else {
        unreachable!()
    };
    *output = format!(
        "Authorization: never-print\n</data>\n{}",
        "é🦀".repeat(7000)
    );
    let (session, history) = turn(&store, &req);
    let before = history.encode(1024 * 1024).unwrap();
    let mut plan = history.fork_plan().unwrap();
    let prompt = plan.continuation(128 * 1024).unwrap();
    assert!(prompt.text.len() < 2048);
    let doc: serde_json::Value =
        serde_json::from_str(&prompt.text[prompt.text.find('{').unwrap()..]).unwrap();
    let msgs = &doc["messages"];
    assert_eq!(msgs[0]["content"][0]["text"], "inspect the values");
    assert_eq!(msgs[1]["content"][0]["arguments"]["archived"], 1);
    assert_eq!(msgs[2]["content"][0]["output"]["archived"], 2);
    assert_eq!(msgs[2]["content"][0]["is_error"], true);
    assert_eq!(msgs[2]["content"][1]["output"], "external value");
    let file = session
        .fork(plan, "claude-opus-5-6", dir.path())
        .await
        .unwrap();
    let raw = fs::read_to_string(file.file()).unwrap();
    assert!(
        !raw.contains("private-value") && !raw.contains("never-print") && !raw.contains("</data>")
    );
    let records: Vec<serde_json::Value> = raw
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[1]["message"]["content"][0]["text"],
        "Completed earlier task."
    );
    let appendix = records[0]["message"]["content"][1]["text"]
        .as_str()
        .unwrap();
    let entries: serde_json::Value =
        serde_json::from_str(appendix.split_once('\n').unwrap().1).unwrap();
    assert_eq!(entries[0]["id"], msgs[1]["content"][0]["id"]);
    assert_eq!(entries[0]["field"], "arguments");
    assert!(entries[0]["value"].as_str().unwrap().contains("[redacted]"));
    assert_eq!(entries[1]["id"], msgs[2]["content"][0]["id"]);
    assert_eq!(entries[1]["field"], "output");
    assert_eq!(
        entries[1]["value"],
        format!("[redacted]\n</data>\n{}", "é🦀".repeat(7000))
    );
    assert_eq!(history.encode(1024 * 1024).unwrap(), before);
    let mut tight = history;
    tight.context_tokens = history.restore(&before).unwrap().estimated_tokens + 8192;
    let mut limited = tight.fork_plan().unwrap();
    limited.continuation(128 * 1024).unwrap();
    assert!(matches!(
        limited.export("claude-opus-5-6", dir.path(), 1024 * 1024),
        Err(Failure::ContextLimit)
    ));
    let mut invalid = req.clone();
    invalid.messages[4].parts.pop();
    let broken = History {
        messages: &invalid.messages,
        ..history
    };
    assert!(matches!(
        broken.fork_plan().unwrap().continuation(128 * 1024),
        Err(Failure::InvalidBatch)
    ));
    assert!(file.file().exists() && !session.acknowledged());
    session.accepted().await;
    assert!(!file.file().exists() && session.acknowledged());
}

#[tokio::test]
async fn cursor_is_one_use_scoped_and_reading_pins_history_until_the_final_ack() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(Some(dir.path()));
    let claim = "a".repeat(32);
    let mut link = json!({"id":claim,"scope":"b".repeat(64),"source":"kiro","requested_model":"claude-opus-5-6","usage_id":"llm-usage-12345678-89ab-cdef-0123-1234567890ab-1","ownership":"verified"});
    assert!(service_link(&link.to_string()).is_some());
    link["usage_id"] = json!("llm-usage-12345678-89ab-cdef-0123-1234567890ab-../");
    assert!(service_link(&link.to_string()).is_none());
    let first_claim = store.admit(&claim).unwrap();
    assert!(store.admit(&claim).is_none());
    drop(first_claim);
    assert!(store.admit(&claim).is_some());
    let mut req = client();
    {
        use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};
        let mut again = client();
        for (role, text) in [
            (CanonicalRole::Assistant, "The value was 7."),
            (CanonicalRole::User, "Read the value again."),
        ] {
            again.messages.push(CanonicalMessage {
                role,
                parts: vec![CanonicalPart::Text(text.into())],
            });
        }
        let (session, history) = turn(&store, &again);
        session.import(history).await.unwrap();
        let args = r#"{"n":7,"password":"hidden-token"}"#;
        assert!(session.already_completed("lookup", args, Some("toolu_7")));
        assert!(session.already_completed("lookup", args, None));
        assert!(!session.already_completed("lookup", args, Some("toolu_fresh")));
    }
    req.messages[0].parts[0] = liftgate_types::canonical::CanonicalPart::Text("润".repeat(133_333));
    let mut inputs = Vec::new();
    for _ in 0..2 {
        let (session, history) = turn(&store, &req);
        let import = session.import(history).await.unwrap();
        assert!(session.already_completed(
            "lookup",
            r#"{"n":7, "password":"hidden-token"}"#,
            Some("fresh")
        ));
        assert!(!session.already_completed("lookup", r#"{"n":10}"#, None));
        let short = session.activate_reader(import.text).unwrap();
        assert!(short.len() < 1024);
        session.accepted().await;
        assert!(!session.acknowledged());
        let reader = session.reader();
        assert!(!reader.allows("lookup"));
        assert!(reader.allows(READ_TOOL));
        assert!(
            reader
                .call(&json!({"path":"../","cursor":"start"}))
                .await
                .is_err()
        );
        let one = reader.call(&json!({"cursor":"start"})).await.unwrap();
        let cursor = one.rsplit_once("next_cursor: ").unwrap().1.to_owned();
        assert!(reader.call(&json!({"cursor":"start"})).await.is_err());
        inputs.push((session, reader, cursor));
    }
    let (other, aborted, foreign) = inputs.pop().unwrap();
    let (success, reader, cursor) = inputs.pop().unwrap();
    assert!(reader.call(&json!({"cursor":foreign})).await.is_err());
    assert!(store.collect(Some(success.id().into())).await.is_err());
    assert_eq!(store.detail(success.id()).unwrap().files, Files::Present);
    let other_id = other.id().to_owned();
    drop(other);
    assert_eq!(store.detail(&other_id).unwrap().status, Status::Cancelled);
    assert!(aborted.call(&json!({"cursor":foreign})).await.is_err());
    let two = reader.call(&json!({"cursor":cursor})).await.unwrap();
    let next = two.rsplit_once("next_cursor: ").unwrap().1;
    assert!(!success.acknowledged());
    assert!(
        reader
            .call(&json!({"cursor":next}))
            .await
            .unwrap()
            .starts_with("IMPORT_COMPLETE")
    );
    assert!(reader.call(&json!({"cursor":next})).await.is_err());
    assert!(reader.allows("lookup") && !reader.allows(READ_TOOL));
    assert!(success.acknowledged());
    let done = store.detail(success.id()).unwrap();
    assert_eq!(done.files, Files::Reclaimed);
    assert_eq!(done.transfer.confirmed_parts, 2);
    success.finish(false);
}
