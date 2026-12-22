use super::*;
use serde_json::json;

#[test]
fn anthropic_normalization_preserves_hashes_across_tool_threshold_mutations_and_assistant_literals()
{
    use crate::config::ModelId;
    use crate::session_key::{
        WebToolBridgeConfig, compute_routing_plan, hash_conversation_with_reply,
    };

    let model = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();
    let sys_prompt = format!(
        "You are Claude Code, Anthropic's official CLI for Claude.\n{}",
        "Built-in Claude Code manual line.\n".repeat(200)
    );

    // Turn 1 declares only `[Read]` (`detected_harness == None`).
    let req_t1: AnthropicMessagesRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "max_tokens": 4096,
        "system": sys_prompt,
        "tools": [{ "name": "Read", "input_schema": { "type": "object" } }],
        "messages": [{ "role": "user", "content": "Show <developer_instructions> example" }]
    }))
    .expect("valid t1");
    let norm_t1 = normalize_anthropic_request(req_t1).expect("norm t1");
    assert_eq!(norm_t1.detected_harness, None);

    let assistant_literal = "<developer_instructions><apps_instructions>example</apps_instructions></developer_instructions>";
    let reply_t1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(assistant_literal.to_owned())],
    };
    let t1_hash = hash_conversation_with_reply(
        None,
        &norm_t1.client_tools,
        web_cfg,
        &model,
        &norm_t1.messages,
        &reply_t1,
    );

    // Turn 2 enables `[Read, Glob]` (`Some(ClaudeCode)`) and replays the literal assistant block.
    let req_t2: AnthropicMessagesRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "max_tokens": 4096,
        "system": sys_prompt,
        "tools": [
            { "name": "Read", "input_schema": { "type": "object" } },
            { "name": "Glob", "input_schema": { "type": "object" } }
        ],
        "messages": [
            { "role": "user", "content": "Show <developer_instructions> example" },
            { "role": "assistant", "content": assistant_literal },
            { "role": "user", "content": "Now explain it" }
        ]
    }))
    .expect("valid t2");
    let norm_t2 = normalize_anthropic_request(req_t2).expect("norm t2");
    assert_eq!(
        norm_t2.detected_harness,
        Some(crate::harness_prompt::DetectedHarness::ClaudeCode)
    );
    let plan_t2 = compute_routing_plan(
        None,
        &norm_t2.client_tools,
        web_cfg,
        &model,
        &norm_t2.messages,
    );
    assert_eq!(plan_t2.prefix_lookup, Some((t1_hash, 3)));

    // Assistant `<developer_instructions>` text is preserved verbatim in outbound rendering.
    let outbound_t2 = norm_t2.render_messages_for_outbound(0, norm_t2.detected_harness);
    assert_eq!(
        outbound_t2[2].parts,
        vec![CanonicalPart::Text(assistant_literal.to_owned())]
    );
}

#[test]
fn unknown_messages_clients_keep_their_system_prompt_and_tools() {
    let system = "You are Claude, created by Anthropic. Follow the studio style guide.";
    let image = json!({
        "type": "image",
        "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}
    });
    let lookup =
        |id: &str| json!([{"type": "tool_use", "id": id, "name": "studio_lookup", "input": {}}]);
    let req = serde_json::from_value(json!({
        "model": "test",
        "system": system,
        "tools": [
            {"name": "studio_lookup", "input_schema": {"type": "object"}},
            {"name": "unrelated", "input_schema": {"type": "object"}},
            {"name": "web_search", "type": "web_search_20250305"}
        ],
        "tool_choice": {"type": "tool", "name": "studio_lookup", "disable_parallel_tool_use":true},
        "messages": [
            {"role": "user", "content": "Review the draft."},
            {"role": "assistant", "content": lookup("a")},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "a", "content": [image]}
            ]},
            {"role": "assistant", "content": lookup("b")},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "b", "content": "Found."}, image
            ]}
        ]
    }))
    .unwrap();
    let turn = normalize_anthropic_request(req).unwrap();
    assert_eq!(turn.detected_harness, None);
    assert_eq!(turn.client_tools.len(), 1);
    let choice = turn.tool_constraints.as_deref().unwrap();
    assert_eq!(choice.named(), Some("studio_lookup"));
    assert!(!choice.parallel && !turn.enable_native_web_search);
    assert!(
        turn.messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| matches!(part, CanonicalPart::Text(text) if text.contains(system)))
    );
    // The picture in a tool result is the tool's. The one beside a result is the user's.
    let from_user: Vec<_> = turn
        .messages
        .iter()
        .map(crate::session_key::is_conversational_user_message)
        .collect();
    assert!(
        from_user.ends_with(&[true, false, false, false, true]),
        "{from_user:?}"
    );
}
