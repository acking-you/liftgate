use serde_json::Value;

use super::*;

#[test]
fn operation_ids_and_routes_are_unique() {
    let mut ids = std::collections::HashSet::new();
    let mut routes = std::collections::HashSet::new();
    for op in operations() {
        assert!(ids.insert(op.id), "duplicate id {}", op.id);
        assert!(
            routes.insert((op.method, op.path)),
            "duplicate route {} {}",
            op.method.as_str(),
            op.path
        );
        assert!(!op.summary.is_empty(), "{} has no summary", op.id);
        for p in op.params {
            if p.location == Location::Path {
                assert!(
                    op.path.contains(&format!("{{{}}}", p.name)),
                    "{}: {} is not in its path",
                    op.id,
                    p.name
                );
            }
        }
        let placeholders = op.path.matches('{').count();
        let declared = op
            .params
            .iter()
            .filter(|p| p.location == Location::Path)
            .count();
        assert_eq!(placeholders, declared, "{}: path parameters", op.id);
    }
}

#[test]
fn tools_have_object_input_schemas() {
    for op in operations().iter().filter(|op| op.tool) {
        let schema = op.input_schema();
        assert_eq!(
            schema.get("type").and_then(Value::as_str),
            Some("object"),
            "{}",
            op.id
        );
        assert!(by_tool(&op.tool_name()).is_some(), "{}", op.id);
    }
    assert!(
        by_tool("liftgate_openapi").is_none(),
        "streams and documents are not tools"
    );
    let edit = by_tool("liftgate_changeset_edit").expect("edit tool");
    let schema = edit.input_schema();
    assert!(
        schema
            .pointer("/properties/ops/items/properties/op/enum")
            .is_some()
    );
    assert!(schema.pointer("/$defs/node").is_some());
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert_eq!(required, vec!["changeset_id", "ops"]);
}

#[test]
fn guide_lists_every_topic_and_operation() {
    let index = guide_index("1.2.3", "http://127.0.0.1:8787", false);
    let topic_count = index
        .get("topics")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    assert_eq!(topic_count, topics().len());
    let op_count = index
        .get("operations")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    assert_eq!(op_count, operations().len());
    for t in topics() {
        assert!(t.markdown.starts_with("# "), "{} has a title", t.id);
        assert!(topic(t.id).is_some());
    }
    // Every tool a topic names exists.
    for t in topics() {
        for word in t
            .markdown
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        {
            if word.starts_with(TOOL_PREFIX) && word.len() > TOOL_PREFIX.len() {
                assert!(
                    by_tool(word).is_some(),
                    "{} names unknown tool {word}",
                    t.id
                );
            }
        }
    }
    let llms = llms_txt("http://127.0.0.1:8787");
    assert!(llms.contains("/api/guide/self-tuning"));
}

#[test]
fn openapi_resolves_its_references() {
    let doc = openapi("1.2.3", "http://127.0.0.1:8787");
    let text = doc.to_string();
    assert!(!text.contains("#/$defs/"));
    assert!(doc.pointer("/components/schemas/node").is_some());
    assert!(
        doc.pointer("/paths/~1api~1changesets~1{changeset_id}~1commit/post")
            .is_some()
    );
    let add_drivers = by_tool("liftgate_provider_add_instance")
        .expect("provider_add_instance tool")
        .input_schema();
    let drivers: Vec<&str> = add_drivers
        .pointer("/properties/driver/enum")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert_eq!(
        drivers,
        vec![
            "agy_acp",
            "codex_app_server",
            "grok_acp",
            "grok_bot",
            "openai_responses",
            "anthropic_messages",
            "google_gemini",
        ]
    );
    let login_drivers: Vec<&str> = doc
        .pointer(
            "/paths/~1api~1telemetry~1providers~1login/post/requestBody/content/application~1json/schema/properties/driver/enum",
        )
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert_eq!(login_drivers, drivers);
}
