use super::*;
use crate::test_support::mock_available_models;
use serde_json::json;

#[test]
fn short_prompt_cache_keys_reach_the_provider_without_pinning_a_session()
-> Result<(), Box<dyn std::error::Error>> {
    let req = serde_json::from_value(json!({"input":"hello","prompt_cache_key":"x"}))?;
    assert_eq!(
        normalize_responses_request(&req)?
            .prompt_cache_key
            .as_deref(),
        Some("x")
    );
    assert!(extract_openai_body_session_keys(&req).is_empty());
    Ok(())
}

#[test]
fn extracts_multimodal_images_from_function_call_output_and_advertises_async_user_tools() {
    let req: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "input": [
            { "role": "user", "content": "Inspect screenshot.png" },
            {
                "type": "function_call",
                "call_id": "call_img_1",
                "name": "view_image",
                "arguments": "{\"path\":\"screenshot.png\"}"
            },
            {
                "type": "function_call_output",
                "call_id": "call_img_1",
                "output": [
                    { "type": "input_text", "text": "Loaded screenshot.png (800x600)" },
                    { "type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==" }
                ]
            }
        ]
    }))
    .expect("valid CreateResponseRequest");

    let norm = normalize_responses_request(&req).expect("normalized turn");
    let last_msg = norm.messages.last().expect("tool output message");
    assert_eq!(last_msg.parts.len(), 2);
    assert!(matches!(
        &last_msg.parts[0],
        CanonicalPart::ToolResult {
            call_id,
            output,
            is_error: false
        } if call_id == "call_img_1" && output.contains("Loaded screenshot.png") && !output.contains("iVBORw0KGgo")
    ));
    assert!(matches!(
        &last_msg.parts[1],
        CanonicalPart::ImageBase64 { media_type, data }
            if media_type == "image/png" && data == "iVBORw0KGgoAAAANSUhEUg=="
    ));

    let catalog = build_codex_model_catalog(&mock_available_models(), "gemini-4-carbon-high");
    let first = catalog.models.first().expect("non-empty catalog");
    assert_eq!(
        (first.context_window, first.auto_compact_token_limit),
        (500_000, 425_000)
    );
    assert_eq!(first.truncation_policy.limit, 80_000);
    for tool in [
        "request_user_input_async",
        "send_user_message_async",
        "send_message_to_user_async",
        "clock",
    ] {
        assert!(
            first.experimental_supported_tools.iter().any(|t| t == tool),
            "missing experimental tool {tool}"
        );
    }
    assert!(first.supports_image_detail_original);
    assert!(first.supports_reasoning_effort_updates);
    assert!(!first.supports_search_tool);
    assert!(!first.node_repl_disabled);
    assert_eq!(first.tool_mode, Some("code_mode"));
    assert_eq!(first.web_search_tool_type, "text_and_image");

    let direct_cat = build_codex_model_catalog_with_tool_mode(
        &mock_available_models(),
        "gemini-4-carbon-high",
        Some("direct"),
    );
    assert_eq!(direct_cat.models[0].tool_mode, Some("direct"));

    let cmo_cat = build_codex_model_catalog_with_tool_mode(
        &mock_available_models(),
        "gemini-4-carbon-high",
        Some("code_mode_only"),
    );
    assert_eq!(cmo_cat.models[0].tool_mode, Some("code_mode_only"));
}

#[test]
fn normalizes_codex_code_mode_tool_search_and_configuration_update_items() {
    let raw_payload = json!({
        "model": "gemini-4-carbon-high",
        "reasoning": { "effort": "medium" },
        "tools": [
            {
                "type": "custom",
                "name": "exec",
                "description": "Run JavaScript code.\ndeclare const tools: { exec_command(args: { cmd: string }): Promise<{ output: string }>; };",
                "format": { "type": "grammar", "syntax": "lark", "definition": "start: /[\\s\\S]+/" }
            },
            {
                "type": "function",
                "name": "wait",
                "description": "Wait on a running cell.",
                "parameters": { "type": "object", "properties": { "cell_id": { "type": "string" } }, "required": ["cell_id"] }
            },
            {
                "type": "tool_search",
                "execution": "client",
                "description": "Search deferred tools.",
                "parameters": { "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] }
            }
        ],
        "input": [
            { "role": "user", "content": "Search calendar tools and inspect repo" },
            {
                "type": "tool_search_call",
                "call_id": "search-1",
                "execution": "client",
                "arguments": { "query": "calendar", "limit": 2 }
            },
            {
                "type": "tool_search_output",
                "call_id": "search-1",
                "status": "completed",
                "execution": "client",
                "tools": [{
                    "type": "function",
                    "name": "mcp__calendar__list_events",
                    "description": "List events.",
                    "defer_loading": true,
                    "parameters": { "type": "object" }
                }]
            },
            {
                "type": "custom_tool_call",
                "call_id": "call_exec_1",
                "name": "exec",
                "input": "const r = await tools.exec_command({ cmd: \"cargo --version\" });\ntext(r.output);"
            },
            {
                "type": "custom_tool_call_output",
                "call_id": "call_exec_1",
                "output": [
                    { "type": "input_text", "text": "Script completed\ncargo 1.86.0" },
                    { "type": "input_audio", "input_audio": { "data": "UklGRg==", "format": "wav" } }
                ]
            },
            {
                "type": "configuration_update",
                "reasoning": { "effort": "ultra" }
            }
        ]
    });
    let req: CreateResponseRequest =
        serde_json::from_slice(&serde_json::to_vec(&raw_payload).expect("serializable payload"))
            .expect("valid Code Mode + tool_search + configuration_update request");

    let norm = normalize_responses_request(&req).expect("normalized Code Mode turn");
    assert_eq!(norm.reasoning_effort, Some(ReasoningEffort::XHigh));
    let tool_names: Vec<&str> = norm.client_tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        tool_names,
        vec!["exec", "wait", "tool_search", "mcp__calendar__list_events"]
    );
    let last_msg = norm.messages.last().expect("custom tool output message");
    assert!(matches!(
        last_msg.parts.last(),
        Some(CanonicalPart::ToolResult { call_id, output, is_error: false })
            if call_id == "call_exec_1"
                && output.contains("cargo 1.86.0")
                && output.contains("[Audio attached in tool output]")
    ));
}

#[test]
fn codex_catalog_prioritizes_gemini_4_neon_and_advertises_exact_reasoning_levels() {
    let catalog_input = vec![
        AvailableModel {
            model_id: "gemini-4-carbon-high".to_owned(),
            name: "Gemini 4 Carbon (High)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-carbon-medium".to_owned(),
            name: "Gemini 4 Carbon (Medium)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-carbon-low".to_owned(),
            name: "Gemini 4 Carbon (Low)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-neon-high".to_owned(),
            name: "Gemini 4 Neon (High)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-neon-xhigh".to_owned(),
            name: "Gemini 4 Neon (XHigh)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-neon-medium".to_owned(),
            name: "Gemini 4 Neon (Medium)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-neon-low".to_owned(),
            name: "Gemini 4 Neon (Low)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-pro-orchestrator-neon".to_owned(),
            name: "Orchestrator (Neon)".to_owned(),
        },
        AvailableModel {
            model_id: "gpt-oss-120b-medium".to_owned(),
            name: "GPT-OSS 120B (Medium)".to_owned(),
        },
    ];

    let resp = build_codex_model_catalog(&catalog_input, "gemini-4-carbon-high");
    assert_eq!(resp.models[0].slug, "gemini-4-carbon-high");
    assert_eq!(resp.models[1].slug, "gemini-4-neon-high");
    assert_eq!(resp.models[2].slug, "gemini-4-neon-xhigh");

    let efforts_of = |slug: &str| -> Vec<&'static str> {
        resp.models
            .iter()
            .find(|m| m.slug == slug)
            .expect("model present")
            .supported_reasoning_levels
            .iter()
            .map(|p| p.effort)
            .collect()
    };
    assert_eq!(
        efforts_of("gemini-4-neon-xhigh"),
        vec!["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        efforts_of("gemini-4-carbon-high"),
        vec!["low", "medium", "high"]
    );
    assert_eq!(efforts_of("gemini-pro-orchestrator-neon"), vec!["high"]);
    assert_eq!(efforts_of("gpt-oss-120b-medium"), vec!["medium"]);
}

#[test]
fn distills_codex_and_omp_prompts_by_tools_while_keeping_stateful_and_stateless_hashes_identical() {
    use crate::config::ModelId;
    use crate::session_key::{WebToolBridgeConfig, hash_conversation_state};

    let model = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();

    let raw_upstream_codex_inst = format!(
        "You are Codex, based on GPT-5.\n{}",
        "Upstream Codex CLI boilerplate rule.\n".repeat(300)
    );
    let raw_codex_dev = format!(
        "<skills_instructions>\n## Skills\n### Skill roots\n- `r0` = `/Users/dev/.agents/skills`\n### Available skills\n- skill-creator: {} (file: r0/skill-creator/SKILL.md)\n</skills_instructions>\n<permissions instructions>\nApproval policy is never. Do not pass sandbox_permissions.\n</permissions instructions>\n<collaboration_mode>\n# Collaboration Mode: Default\n{}\n</collaboration_mode>\n<apps_instructions>\nApps prose\n</apps_instructions>",
        "Verbose skill blurb ".repeat(60),
        "Verbose collaboration blurb ".repeat(40)
    );
    let codex_tools = json!([
        { "type": "custom", "name": "exec", "description": "Run JS Code Mode" },
        { "type": "function", "name": "exec_command", "parameters": { "type": "object" } },
        { "type": "custom", "name": "apply_patch", "description": "Apply V4A patch" }
    ]);

    let turn1_req: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": raw_upstream_codex_inst,
        "tools": codex_tools,
        "input": [
            { "role": "developer", "content": raw_codex_dev },
            { "role": "user", "content": [
                { "type": "input_text", "text": "# AGENTS.md instructions for /repo\n<INSTRUCTIONS>\nStrict Rust rules\n</INSTRUCTIONS>" },
                { "type": "input_text", "text": "<environment_context><cwd>/repo</cwd></environment_context>" },
                { "type": "input_text", "text": "hi" }
            ] }
        ]
    }))
    .expect("valid Turn 1 Codex request");

    let norm1 = normalize_responses_request(&turn1_req).expect("normalized Turn 1");
    assert!(matches!(
        norm1.messages[0].parts.first(),
        Some(CanonicalPart::Text(t)) if t.contains("Upstream Codex CLI boilerplate rule")
    ));
    let outbound1 = norm1.render_messages_for_outbound(0, norm1.detected_harness);
    let joined1: String = norm1
        .render_messages_for_outbound(0, norm1.detected_harness)
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            CanonicalPart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(outbound1.len(), 2);
    assert!(!joined1.contains("Upstream Codex CLI boilerplate rule"));
    assert!(!joined1.contains("Verbose skill blurb"));
    assert!(!joined1.contains("<apps_instructions>"));
    assert!(joined1.contains("- skill-creator (file: r0/skill-creator/SKILL.md)"));
    assert!(joined1.contains("Do not pass sandbox_permissions."));
    assert!(joined1.contains("Strict Rust rules"));
    assert!(joined1.contains("<cwd>/repo</cwd>"));

    // Simulate Turn 2 with mid-turn collaboration mode switch: stateful delta vs stateless replay.
    let assistant_1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Hey!".to_owned())],
    };
    let mid_dev = "<collaboration_mode>\n# Collaboration Mode: Plan\nEmit <proposed_plan> block.\n</collaboration_mode>";

    let stateful_t2: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "previous_response_id": "resp_t1",
        "instructions": raw_upstream_codex_inst,
        "tools": codex_tools,
        "input": [
            { "role": "developer", "content": mid_dev },
            { "role": "user", "content": "Plan the refactor" }
        ]
    }))
    .expect("stateful Turn 2");
    let norm_stateful_t2 = normalize_responses_request(&stateful_t2).expect("norm stateful t2");
    let outbound_stateful_t2 = norm_stateful_t2
        .render_messages_for_outbound(0, norm_stateful_t2.detected_harness)
        .into_owned();
    let mut combined = norm1.messages.clone();
    combined.push(assistant_1);
    combined.extend(norm_stateful_t2.messages);

    let stateless_t2: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": raw_upstream_codex_inst,
        "tools": codex_tools,
        "tool_choice": "none",
        "input": [
            { "role": "developer", "content": raw_codex_dev },
            { "role": "user", "content": [
                { "type": "input_text", "text": "# AGENTS.md instructions for /repo\n<INSTRUCTIONS>\nStrict Rust rules\n</INSTRUCTIONS>" },
                { "type": "input_text", "text": "<environment_context><cwd>/repo</cwd></environment_context>" },
                { "type": "input_text", "text": "hi" }
            ] },
            { "role": "assistant", "content": "Hey!" },
            { "role": "developer", "content": mid_dev },
            { "role": "user", "content": "Plan the refactor" }
        ]
    }))
    .expect("stateless Turn 2");
    let norm_stateless_t2 = normalize_responses_request(&stateless_t2).expect("norm stateless t2");
    let outbound_stateless_delta =
        norm_stateless_t2.render_messages_for_outbound(3, norm_stateless_t2.detected_harness);

    assert_eq!(combined, norm_stateless_t2.messages);
    assert_eq!(
        outbound_stateful_t2.as_slice(),
        outbound_stateless_delta.as_ref()
    );
    assert_eq!(
        hash_conversation_state(
            None,
            &norm_stateless_t2.client_tools,
            web_cfg,
            &model,
            &combined
        ),
        hash_conversation_state(
            None,
            &norm_stateless_t2.client_tools,
            web_cfg,
            &model,
            &norm_stateless_t2.messages,
        )
    );

    // Generic OpenAI Responses SDK caller without Codex/OMP/OpenCode tools keeps instructions verbatim.
    let generic_req: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": format!("Custom domain prompt.\n{}", "Domain rule.\n".repeat(200)),
        "tools": [{ "type": "function", "name": "lookup_order", "parameters": { "type": "object" } }],
        "input": "Check order #42"
    }))
    .expect("generic request");
    let norm_generic = normalize_responses_request(&generic_req).expect("norm generic");
    let outbound_generic =
        norm_generic.render_messages_for_outbound(0, norm_generic.detected_harness);
    assert!(matches!(
        outbound_generic[0].parts.first(),
        Some(CanonicalPart::Text(t)) if t.contains("Domain rule.")
    ));
}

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

#[test]
fn codex_app_structured_title_request_routes_to_auxiliary_title_and_preserves_json_schema() {
    let req: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "instructions": CODEX_AGY_BASE_INSTRUCTIONS,
        "text": {
            "format": {
                "type": "json_schema",
                "name": "task_title",
                "schema": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "description": { "type": "string" }
                    },
                    "required": ["title", "description"],
                    "additionalProperties": false
                }
            }
        },
        "tools": [
            {
                "type": "function",
                "name": "exec_command",
                "parameters": { "type": "object", "properties": { "cmd": { "type": "string" } } }
            },
            {
                "type": "namespace",
                "name": "mcp__codex_apps__jira",
                "tools": [
                    {
                        "type": "function",
                        "name": "get_issue",
                        "parameters": { "type": "object", "properties": { "key": { "type": "string" } } }
                    }
                ]
            }
        ],
        "input": [
            { "role": "user", "content": "# AGENTS.md instructions\n<INSTRUCTIONS>\nRepo rules\n</INSTRUCTIONS>" },
            { "role": "user", "content": "You are a helpful assistant. You will be presented with a user prompt, and your job is to provide a short title for a task that will be created from that prompt.\nGenerate a concise UI title (up to 36 characters) for this task.\n\nUser prompt:\n你能打开内置浏览器吗" }
        ]
    }))
    .expect("parse codex app title request");

    let norm = normalize_responses_request(&req).expect("normalize codex app title request");
    assert_eq!(
        norm.auxiliary_task,
        Some(crate::canonical::AuxiliaryTaskKind::SessionTitleOrTopic)
    );
    assert!(
        norm.client_tools.is_empty(),
        "local coding tools must be stripped on Codex App background title sub-request"
    );
    let all_text: String = norm
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            CanonicalPart::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_text.contains("For this response only, respond with raw valid JSON"));
    assert!(all_text.contains("\"description\""));

    // When the user prompt explicitly references a deferred `mcp__codex_apps__*` connector
    // for an opaque resource, preserve tools so the connector lookup remains available.
    let opaque_req: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "tools": [
            {
                "type": "namespace",
                "name": "mcp__codex_apps__jira",
                "tools": [
                    {
                        "type": "function",
                        "name": "get_issue",
                        "parameters": { "type": "object", "properties": { "key": { "type": "string" } } }
                    }
                ]
            }
        ],
        "input": [
            { "role": "user", "content": "You will be presented with a user prompt, and your job is to provide a short title for a task.\nUser prompt:\nCheck jira ticket ABC-123" }
        ]
    }))
    .expect("parse opaque connector title request");
    let opaque_norm =
        normalize_responses_request(&opaque_req).expect("normalize opaque connector request");
    assert_eq!(opaque_norm.auxiliary_task, None);
    assert_eq!(opaque_norm.client_tools.len(), 1);
}

#[test]
fn preserves_heartbeat_and_untagged_host_outputs() -> Result<(), ProtocolError> {
    let request: CreateResponseRequest = serde_json::from_value(json!({
        "model": "gemini-4-carbon-high",
        "input": [
            {"type": "function_call_output", "name": "automation_update", "output": "<heartbeat>Check status</heartbeat>"},
            {"type": "function_call_output", "name": "open_page" , "namespace": "agent", "output": {"page_id": null}},
        ]
    }))?;
    let normalized = normalize_responses_request(&request)?;
    assert_eq!(normalized.messages, [
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("<heartbeat>Check status</heartbeat>".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("<host_tool_output name=\"agent.open_page\">\n{\"page_id\":null}\n</host_tool_output>".to_owned())],
        },
    ]);
    Ok(())
}

#[test]
fn codex_catalog_takes_descriptions_visibility_and_efforts_from_each_entry() {
    let available = vec![
        AvailableModel {
            model_id: "claude-opus-5-5".to_owned(),
            name: "Claude Opus 5.5 · Kiro Gateway + Anthropic Platform".to_owned(),
        },
        AvailableModel {
            model_id: "claude-opus-5-5@anthropic".to_owned(),
            name: "Claude Opus 5.5 · Anthropic Platform".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-carbon-high@agy".to_owned(),
            name: "Gemini 4 Carbon (High) · Google Antigravity".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-carbon-low@agy".to_owned(),
            name: "Gemini 4 Carbon (Low) · Google Antigravity".to_owned(),
        },
        // Instance ids may start with a digit, and the plain ids stay as hidden entries.
        AvailableModel {
            model_id: "gemini-4-carbon-low@302ai".to_owned(),
            name: "Gemini 4 Carbon (Low) · 302.AI".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-carbon-high".to_owned(),
            name: "Gemini 4 Carbon (High)".to_owned(),
        },
        AvailableModel {
            model_id: "gemini-4-carbon-low".to_owned(),
            name: "Gemini 4 Carbon (Low)".to_owned(),
        },
    ];
    let limits = CodexCatalogLimits {
        context_window: 500_000,
        max_context_window: 1_000_000,
        auto_compact_token_limit: 425_000,
    };
    let catalog = build_codex_model_catalog_with_limits(&available, "gpt-6", None, |slug| {
        let native = !slug.starts_with("gemini");
        CodexCatalogModel {
            limits,
            via: if native {
                "Anthropic Platform"
            } else {
                "Antigravity ACP"
            }
            .to_owned(),
            listed: slug.contains('@'),
            effort_field: native,
            order: u32::from(!native),
            instance: slug.rsplit_once('@').map(|(_, i)| i.to_owned()),
        }
    });
    let entry = |slug: &str| {
        catalog
            .models
            .iter()
            .find(|m| m.slug == slug)
            .expect("entry present")
    };
    let efforts = |slug: &str| -> Vec<&'static str> {
        entry(slug)
            .supported_reasoning_levels
            .iter()
            .map(|p| p.effort)
            .collect()
    };
    // Unlisted entries stay as hidden ones, after every listed one.
    assert_eq!(entry("claude-opus-5-5").visibility, "hide");
    let mut hidden: Vec<&str> = catalog
        .models
        .iter()
        .skip_while(|m| m.visibility == "list")
        .map(|m| m.slug.as_str())
        .collect();
    hidden.sort_unstable();
    assert_eq!(
        hidden,
        [
            "claude-opus-5-5",
            "gemini-4-carbon-high",
            "gemini-4-carbon-low"
        ]
    );
    // A hidden model keeps the levels its variants cover.
    assert_eq!(efforts("gemini-4-carbon-high"), ["low", "high"]);
    // A provider that takes the effort as a field offers every level.
    assert_eq!(
        efforts("claude-opus-5-5@anthropic"),
        ["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        entry("claude-opus-5-5@anthropic").description,
        "500k ctx · Anthropic Platform (claude-opus-5-5@anthropic)"
    );
    // Effort variants of one instance's model are its levels.
    assert_eq!(efforts("gemini-4-carbon-high@agy"), ["low", "high"]);
    assert_eq!(
        entry("gemini-4-carbon-low@agy").default_reasoning_level,
        "low"
    );
    assert_eq!(
        entry("gemini-4-carbon-low@302ai").default_reasoning_level,
        "low"
    );
    assert_eq!(efforts("gemini-4-carbon-low@302ai"), ["low"]);
    // One instance's entries keep the built-in order: `-high` before `-low`.
    let agy: Vec<&str> = catalog
        .models
        .iter()
        .filter(|m| m.slug.ends_with("@agy"))
        .map(|m| m.slug.as_str())
        .collect();
    assert_eq!(agy, ["gemini-4-carbon-high@agy", "gemini-4-carbon-low@agy"]);
    // Entries keep the order they are given: the Anthropic one before the agy ones.
    assert_eq!(catalog.models[0].slug, "claude-opus-5-5@anthropic");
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
                    { "type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo=", "detail": "auto" }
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
        CanonicalPart::ImageBase64 { media_type, data }
            if media_type == "image/png" && data == "iVBORw0KGgo="
    )));
    assert!(parts().any(|part| matches!(
        part,
        CanonicalPart::ToolResult { call_id, output, .. }
            if call_id == "call_1" && output == "hello"
    )));
    Ok(())
}
