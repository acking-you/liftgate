use super::*;
use serde_json::json;

#[test]
fn responses_normalization_preserves_hashes_across_tool_mutations_and_literal_assistant_wrappers() {
    use crate::config::ModelId;
    use crate::session_key::{
        WebToolBridgeConfig, compute_routing_plan, hash_conversation_with_reply,
    };

    let model = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();
    let raw_inst = format!(
        "You are Codex.\n{}",
        "Built-in Codex manual line.\n".repeat(200)
    );
    let shell_only = json!([{
        "type": "function",
        "name": "shell",
        "parameters": {
            "type": "object",
            "properties": { "command": { "type": "array", "items": { "type": "string" } } }
        }
    }]);
    let shell_and_patch = json!([
        {
            "type": "function",
            "name": "shell",
            "parameters": {
                "type": "object",
                "properties": { "command": { "type": "array", "items": { "type": "string" } } }
            }
        },
        {
            "type": "function",
            "name": "apply_patch",
            "parameters": { "type": "object", "properties": { "patch": { "type": "string" } } }
        }
    ]);

    let turn1: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": raw_inst,
        "tools": shell_only,
        "input": [{ "role": "user", "content": "<developer_instructions><apps_instructions>user literal</apps_instructions></developer_instructions>" }]
    }))
    .expect("turn 1");
    let norm1 = normalize_responses_request(&turn1).expect("norm 1");
    assert_eq!(norm1.detected_harness, None);

    let literal_assistant = "<developer_instructions><apps_instructions>assistant literal</apps_instructions></developer_instructions>";
    let reply1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(literal_assistant.to_owned())],
    };
    let t1_hash = hash_conversation_with_reply(
        None,
        &norm1.client_tools,
        web_cfg,
        &model,
        &norm1.messages,
        &reply1,
    );

    // Turn 2 crosses detection threshold (`[shell]` -> `[shell, apply_patch]`) and replays
    // both user and assistant literal `<developer_instructions>` blocks.
    let turn2: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": raw_inst,
        "tools": shell_and_patch,
        "input": [
            { "role": "user", "content": "<developer_instructions><apps_instructions>user literal</apps_instructions></developer_instructions>" },
            { "role": "assistant", "content": literal_assistant },
            { "role": "developer", "content": "<apps_instructions>drop protocol apps prose</apps_instructions>\n<permissions instructions>read-only</permissions instructions>" },
            { "role": "user", "content": "continue" }
        ]
    }))
    .expect("turn 2");
    let norm2 = normalize_responses_request(&turn2).expect("norm 2");
    assert_eq!(
        norm2.detected_harness,
        Some(crate::harness_prompt::DetectedHarness::Codex)
    );
    let plan2 = compute_routing_plan(None, &norm2.client_tools, web_cfg, &model, &norm2.messages);
    assert_eq!(plan2.prefix_lookup, Some((t1_hash, 3)));

    // Full outbound rendering distills protocol slots while keeping user & assistant literals untouched.
    let full_outbound = norm2.render_messages_for_outbound(0, norm2.detected_harness);
    assert_eq!(
        full_outbound[1].parts,
        vec![CanonicalPart::Text(
            "<developer_instructions><apps_instructions>user literal</apps_instructions></developer_instructions>".to_owned()
        )]
    );
    assert_eq!(
        full_outbound[2].parts,
        vec![CanonicalPart::Text(literal_assistant.to_owned())]
    );
    let delta_outbound = norm2.render_messages_for_outbound(3, norm2.detected_harness);
    let delta_joined: String = delta_outbound
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            CanonicalPart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!delta_joined.contains("drop protocol apps prose"));
    assert!(delta_joined.contains("read-only"));
}

/// WorkBuddy's CodeBuddy Code runtime speaks the OpenAI Agents SDK's Responses dialect: the
/// SDK sends fields Liftgate does not use (`conversation`, `truncation`,
/// `prompt_cache_retention`) next to the ones it does, and none of them may fail the turn.
#[test]
fn agents_sdk_responses_bodies_are_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let req: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": "You are WorkBuddy.",
        "previous_response_id": "resp_123",
        "conversation": { "id": "conv_abc" },
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "truncation": "auto",
        "prompt_cache_retention": "24h",
        "max_output_tokens": 32768,
        "reasoning": { "effort": "high", "summary": "auto" },
        "parallel_tool_calls": true,
        "tool_choice": "auto",
        "stream": true,
        "tools": [{
            "type": "function",
            "name": "read_file",
            "description": "Read a file",
            "parameters": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
                "additionalProperties": false
            },
            "strict": true
        }],
        "input": [
            {
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "What is in this picture?" },
                    { "type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo=", "detail": "auto" },
                    { "type": "input_image", "image_url": "data:image/png;base64,/9j/4AAQSkZJRgAB" }
                ]
            },
            {
                "type": "function_call",
                "call_id": "call_1",
                "name": "read_file",
                "arguments": "{\"path\":\"a.txt\"}"
            },
            { "type": "function_call_output", "call_id": "call_1", "output": "hello" }
        ]
    }))?;
    assert_eq!(req.max_output_tokens, Some(32_768));

    let norm = normalize_responses_request(&req)?;
    assert_eq!(norm.previous_response_id.as_deref(), Some("resp_123"));
    assert!(!norm.retain_response_history);
    assert!(norm.include_encrypted_reasoning);
    assert!(norm.stream);
    assert_eq!(norm.reasoning_effort, Some(ReasoningEffort::High));
    assert!(
        norm.client_tools
            .iter()
            .any(|tool| tool.name == "read_file")
    );
    let parts = || {
        norm.messages
            .iter()
            .flat_map(|message| message.parts.iter())
    };
    assert!(parts().any(|part| matches!(
        part,
        CanonicalPart::ImageBase64 { media_type, data, .. }
            if media_type == "image/png" && data == "iVBORw0KGgo="
    )));
    assert!(parts().any(|part| matches!(
        part,
        CanonicalPart::ImageBase64 { media_type, data, .. }
            if media_type == "image/jpeg" && data == "/9j/4AAQSkZJRgAB"
    )));
    assert!(parts().any(|part| matches!(
        part,
        CanonicalPart::ToolResult { call_id, output, .. }
            if call_id == "call_1" && output == "hello"
    )));
    assert!(norm.tool_constraints.is_none());
    let mut next = req;
    // Next to a named response only the result is new. The format of the answer may not stand
    // between it and its call.
    next.input = Some(serde_json::from_value(json!([
        { "type": "function_call_output", "call_id": "call_1", "output": "hello" }
    ]))?);
    next.text = Some(serde_json::from_value(
        json!({ "format": { "type": "json_object" } }),
    )?);
    let norm = normalize_responses_request(&next)?;
    let parts: Vec<_> = norm.messages.iter().flat_map(|msg| &msg.parts).collect();
    assert!(
        matches!(parts[..], [
            CanonicalPart::Text(instructions),
            CanonicalPart::ToolResult { .. },
            CanonicalPart::Text(format),
        ] if instructions.contains("WorkBuddy") && format.contains("JSON object")),
        "{parts:?}"
    );
    next.tool_choice = Some(json!({"type":"custom","name":"read_file"}));
    assert!(matches!(
        normalize_responses_request(&next),
        Err(ProtocolError::InvalidToolChoice)
    ));
    next.tool_choice = Some(json!("none"));
    let disabled = normalize_responses_request(&next)?;
    assert!(disabled.client_tools.is_empty() && disabled.tool_constraints.is_none());
    assert!(!disabled.enable_native_web_fetch && !disabled.enable_native_web_search);
    Ok(())
}
