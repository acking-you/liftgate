use super::*;
use crate::canonical::{CanonicalToolKind, CanonicalToolSpec};

#[test]
fn tool_mutations_and_effort_switches_preserve_warm_prefix_hash_and_emit_tools_delta() {
    let model_high = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let model_xhigh = ModelId::try_new("gemini-4-carbon-xhigh").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();
    let bash_tool = CanonicalToolSpec {
        name: "Bash".to_owned(),
        description: Some("Run shell".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: "{\"type\":\"object\"}".to_owned(),
        },
    };
    let edit_tool = CanonicalToolSpec {
        name: "Edit".to_owned(),
        description: Some("Edit file".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: "{\"type\":\"object\"}".to_owned(),
        },
    };

    let u1 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Plan the fix.".to_owned())],
    };
    let a1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Here is the plan.".to_owned())],
    };
    let post_hash = hash_conversation_with_reply(
        Some("Agent system"),
        std::slice::from_ref(&bash_tool),
        web_cfg,
        &model_high,
        std::slice::from_ref(&u1),
        &a1,
    );

    let u2 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Execute the plan.".to_owned())],
    };
    let next_tools = vec![bash_tool.clone(), edit_tool];
    let plan = compute_routing_plan(
        Some("Agent system"),
        &next_tools,
        web_cfg,
        &model_xhigh,
        &[u1, a1, u2],
    );
    assert_eq!(plan.prefix_lookup, Some((post_hash, 2)));

    let delta = build_client_tools_delta_xml(
        std::slice::from_ref(&bash_tool),
        &next_tools,
        "1a2b3c4d5e6f",
    )
    .expect("expected tool delta");
    assert!(delta.contains("<client_tools_update>"));
    assert!(delta.contains("name: Edit"));
    assert!(!delta.contains("name: Bash"));
}
