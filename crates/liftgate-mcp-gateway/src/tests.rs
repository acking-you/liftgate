use serde_json::json;

use super::*;

fn reply_of(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Reply(v) => v,
        other => panic!("expected a reply, got {other:?}"),
    }
}

#[test]
fn initialize_negotiates_the_version_and_explains_the_commit_rule() {
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        "9.9.9",
    ));
    assert_eq!(
        r.pointer("/result/protocolVersion"),
        Some(&json!("2025-06-18"))
    );
    assert_eq!(
        r.pointer("/result/serverInfo/version"),
        Some(&json!("9.9.9"))
    );
    assert!(
        r.pointer("/result/instructions")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("commit"))
    );
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}),
        "9.9.9",
    ));
    assert_eq!(
        r.pointer("/result/protocolVersion"),
        Some(&json!(PROTOCOL_VERSIONS[0]))
    );
}

#[test]
fn notifications_and_responses_are_accepted_silently() {
    assert!(matches!(
        handle(
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            "1"
        ),
        Outcome::Accepted
    ));
    assert!(matches!(
        handle(&json!({"jsonrpc": "2.0", "id": 7, "result": {}}), "1"),
        Outcome::Accepted
    ));
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 3, "method": "prompts/list"}),
        "1",
    ));
    assert_eq!(r.pointer("/error/code"), Some(&json!(METHOD_NOT_FOUND)));
}

#[test]
fn tools_are_annotated_by_what_they_change() {
    let tools = tools();
    let find = |name: &str| {
        tools
            .iter()
            .find(|t| t.get("name") == Some(&json!(name)))
            .cloned()
    };
    let read = find("liftgate_routes_list").expect("read tool");
    assert_eq!(
        read.pointer("/annotations/readOnlyHint"),
        Some(&json!(true))
    );
    let edit = find("liftgate_changeset_edit").expect("draft tool");
    assert_eq!(
        edit.pointer("/annotations/readOnlyHint"),
        Some(&json!(false))
    );
    assert_eq!(
        edit.pointer("/annotations/destructiveHint"),
        Some(&json!(false))
    );
    let commit = find("liftgate_changeset_commit").expect("commit tool");
    assert_eq!(
        commit.pointer("/annotations/destructiveHint"),
        Some(&json!(true))
    );
    assert!(find("liftgate_traces_stream").is_none());
}

#[test]
fn a_tool_call_becomes_its_api_call() {
    let outcome = handle(
        &json!({"jsonrpc": "2.0", "id": "a", "method": "tools/call", "params": {
            "name": "liftgate_changeset_edit",
            "arguments": {"changeset_id": "cs_1", "ops": [{"op": "rebind", "instance": "codex"}]}
        }}),
        "1",
    );
    let Outcome::Call(call) = outcome else {
        panic!("expected an API call");
    };
    assert_eq!(call.method, Method::Post);
    assert_eq!(call.path_and_query, "/api/changesets/cs_1/ops");
    assert_eq!(
        call.body,
        Some(json!({"ops": [{"op": "rebind", "instance": "codex"}]}))
    );
    let done = call.finish(200, br#"{"summary": {"id": "cs_1"}}"#);
    assert_eq!(done.pointer("/id"), Some(&json!("a")));
    assert_eq!(done.pointer("/result/isError"), Some(&json!(false)));
    assert_eq!(
        done.pointer("/result/structuredContent/summary/id"),
        Some(&json!("cs_1"))
    );

    let Outcome::Call(call) = handle(
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "liftgate_traces_list", "arguments": {"session": "ses 1", "limit": 5}
        }}),
        "1",
    ) else {
        panic!("expected an API call");
    };
    assert_eq!(call.path_and_query, "/api/traces?session=ses%201&limit=5");
    assert!(call.body.is_none());
    let refused = call.finish(404, br#"{"error": {"code": "not_found"}}"#);
    assert_eq!(refused.pointer("/result/isError"), Some(&json!(true)));
}

#[test]
fn bad_tool_arguments_are_invalid_params() {
    for (name, args) in [
        ("liftgate_nope", json!({})),
        ("liftgate_route_get", json!({})),
        ("liftgate_route_get", json!({"route_id": "a", "extra": 1})),
        ("liftgate_route_get", json!({"route_id": {"x": 1}})),
    ] {
        let r = reply_of(handle(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
            "1",
        ));
        assert_eq!(
            r.pointer("/error/code"),
            Some(&json!(INVALID_PARAMS)),
            "{name}"
        );
    }
}

#[test]
fn guide_topics_are_resources() {
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "resources/list"}),
        "1",
    ));
    let count = r
        .pointer("/result/resources")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    // Every guide topic, the caller's own routing and the graph list.
    assert_eq!(count, topics().len() + 2);
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 2, "method": "resources/read", "params": {"uri": "liftgate://guide/self-tuning"}}),
        "1",
    ));
    assert!(
        r.pointer("/result/contents/0/text")
            .and_then(Value::as_str)
            .is_some_and(|t| t.starts_with("# Tuning"))
    );
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": {"uri": "liftgate://guide/nope"}}),
        "1",
    ));
    assert_eq!(r.pointer("/error/code"), Some(&json!(RESOURCE_NOT_FOUND)));
}

#[test]
fn live_resources_become_api_reads() {
    let call = |uri: &str| match handle(
        &json!({"jsonrpc": "2.0", "id": 9, "method": "resources/read", "params": {"uri": uri}}),
        "1",
    ) {
        Outcome::Call(call) => call,
        other => panic!("{uri}: {other:?}"),
    };
    let own = call("liftgate://sessions/self/route");
    assert_eq!(own.path_and_query, "/api/sessions/self");
    let route = call("liftgate://routes/coding");
    assert_eq!(route.path_and_query, "/api/routes/coding");
    let session = call("liftgate://sessions/ses_abcdef123456/route");
    assert_eq!(session.path_and_query, "/api/sessions/ses_abcdef123456");
    let done = route.finish(200, br#"{"id":"coding"}"#);
    assert_eq!(
        done.pointer("/result/contents/0/uri"),
        Some(&json!("liftgate://routes/coding"))
    );
    assert_eq!(
        done.pointer("/result/contents/0/text"),
        Some(&json!("{\"id\":\"coding\"}"))
    );
    let missing = call("liftgate://routes/gone").finish(404, b"{}");
    assert_eq!(
        missing.pointer("/error/code"),
        Some(&json!(RESOURCE_NOT_FOUND))
    );
    let r = reply_of(handle(
        &json!({"jsonrpc": "2.0", "id": 4, "method": "resources/templates/list"}),
        "1",
    ));
    assert_eq!(
        r.pointer("/result/resourceTemplates")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
}
