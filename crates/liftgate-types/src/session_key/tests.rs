use super::prompt_plan::{render_smart_bounded_active_slice, total_text_block_bytes};
use super::*;
use crate::acp::AcpPromptBlock;
use crate::canonical::{CanonicalToolKind, CanonicalToolSpec};

#[test]
fn claude_code_changing_cch_and_total_tokens_preserves_prefix_hash_reuse() {
    let model = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();
    let tools = vec![CanonicalToolSpec {
        name: "WebSearch".to_owned(),
        description: Some("Search the web".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json:
                "{\"type\":\"object\",\"properties\":{\"query\":{\"type\":\"string\"}}}".to_owned(),
        },
    }];

    let sys_t1 = "x-anthropic-billing-header: cc_version=2.1.296.fd5; cc_entrypoint=cli; cch=8a3f1;\n\
                      attribution: cch=8a3f1; mode=cli\n\
                      You are an agent.\n<total_tokens>15000000 tokens left</total_tokens>";
    let msg_u1_t1 = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![
                CanonicalPart::Text(
                    "<system-reminder>\n<total_tokens>15000000 tokens left</total_tokens>\n</system-reminder>".to_owned(),
                ),
                CanonicalPart::Text("Search Rust 2024".to_owned()),
            ],
        };
    let assistant_t1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::ToolCall {
            call_id: "call_1".to_owned(),
            name: "WebSearch".to_owned(),
            arguments: "{\"query\":\"Rust 2024\"}".to_owned(),
            is_custom: false,
        }],
    };

    let post_hash_t1 = hash_conversation_with_reply(
        Some(sys_t1),
        &tools,
        web_cfg,
        &model,
        std::slice::from_ref(&msg_u1_t1),
        &assistant_t1,
    );

    let sys_t2 = "x-anthropic-billing-header: cc_version=2.1.296.fd5; cc_entrypoint=cli; cch=99e0c;\n\
                      attribution: cch=99e0c; mode=cli\n\
                      You are an agent.\n<total_tokens>14999820 tokens left</total_tokens>";
    let msg_u1_t2 = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![
                CanonicalPart::Text(
                    "<system-reminder>\n<total_tokens>14999820 tokens left</total_tokens>\n</system-reminder>".to_owned(),
                ),
                CanonicalPart::Text("Search Rust 2024".to_owned()),
            ],
        };
    let msg_u2_t2 = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: "toolu_1".to_owned(),
                output: "Results...\n<system-reminder>\n<total_tokens>14999820 tokens left</total_tokens>\n</system-reminder>".to_owned(),
                is_error: false,
            }],
        };

    let plan_t2 = compute_routing_plan(
        Some(sys_t2),
        &tools,
        web_cfg,
        &model,
        &[msg_u1_t2, assistant_t1, msg_u2_t2],
    );
    assert_eq!(plan_t2.prefix_lookup, Some((post_hash_t1, 2)));
}

#[test]
fn compacts_massive_client_tool_catalog_without_losing_schema_fields() {
    let verbose_desc = format!(
        "Executes bash command.\n<example>\n{}\n</example>\n<commentary>\nverbose\n</commentary>",
        "x".repeat(4000)
    );
    let verbose_schema = format!(
        "{{\"$schema\":\"https://json-schema.org/draft/2020-12/schema\",\"type\":\"object\",\"properties\":{{\"command\":{{\"type\":\"string\",\"description\":\"{}\"}}}},\"required\":[\"command\"],\"additionalProperties\":false}}",
        "y".repeat(500)
    );
    let tools = vec![CanonicalToolSpec {
        name: "Bash".to_owned(),
        description: Some(verbose_desc),
        kind: CanonicalToolKind::Function {
            parameters_json: verbose_schema,
        },
    }];

    let out = build_session_system_append(
        Some("Helpful assistant"),
        &tools,
        WebToolBridgeConfig::default(),
        "1a2b",
    );
    assert!(
        out.len() < 2900,
        "unexpectedly large append len={}",
        out.len()
    );
    assert!(!out.contains("$schema"));
    assert!(!out.contains("additionalProperties"));
    assert!(out.contains("\"required\":[\"command\"]"));
    assert!(out.contains("\"command\""));
}

#[test]
fn cold_history_replay_bounds_megabyte_transcript_and_preserves_late_user_instructions() {
    let mut messages = Vec::new();

    // 1. Initial developer + AGENTS.md + Task 1 user prompt
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::Text(
                "<developer_instructions>\nFollow workspace Rust rules.\n</developer_instructions>"
                    .to_owned(),
            ),
            CanonicalPart::Text("Task 1: build the `liftgate` management CLI.".to_owned()),
        ],
    });

    // 2. 120 bulky tool round-trips (~1.8 MB total) from Task 1
    for step in 0..120 {
        messages.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: format!("call_old_{step}"),
                name: "exec_command".to_owned(),
                arguments: format!("{{\"cmd\":\"Get-Content file_{step}.rs\"}}"),
                is_custom: false,
            }],
        });
        messages.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: format!("call_old_{step}"),
                output: format!(
                    "// file_{step}.rs header\n{}\n// file_{step}.rs EOF",
                    "x".repeat(15_000)
                ),
                is_error: false,
            }],
        });
    }

    // 3. Assistant completion summary for Task 1
    messages.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(
            "Task 1 is complete: `liftgate` CLI built and all tests passed.".to_owned(),
        )],
    });

    // 4. Late user message (reproducing L1170 "突然失忆" scenario after 1.8 MB of history)
    let critical_user_msg =
        "目前我在使用codex的过程中遇到了两个bad case：请重点修复工具调用解析与会话失忆问题！";
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(critical_user_msg.to_owned())],
    });

    // 5. 20 tool steps already executed under Task 2
    for step in 0..20 {
        messages.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: format!("call_new_{step}"),
                name: "exec_command".to_owned(),
                arguments: format!("{{\"cmd\":\"cargo test step_{step}\"}}"),
                is_custom: false,
            }],
        });
        messages.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: format!("call_new_{step}"),
                output: format!(
                    "running 12 tests for step_{step} ... ok\n{}",
                    "y".repeat(6_000)
                ),
                is_error: false,
            }],
        });
    }

    let blocks = build_acp_prompt_blocks(&messages, "f032d02ecd5b", true);
    let joined: String = blocks
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        joined.len() <= MAX_ACP_PROMPT_TEXT_BYTES,
        "cold replay prompt len {} exceeded safe ceiling {}",
        joined.len(),
        MAX_ACP_PROMPT_TEXT_BYTES
    );
    assert!(joined.contains("<developer_instructions>\nFollow workspace Rust rules."));
    assert!(joined.contains("Task 1: build the `liftgate` management CLI."));
    assert!(joined.contains("Task 1 is complete: `liftgate` CLI built and all tests passed."));
    assert!(joined.contains(critical_user_msg));
    assert!(joined.contains("### Current Caller Input"));
    assert!(joined.contains("[Client Tool Result id=call_new_19 status=ok]:"));
}

#[test]
fn preserves_timestamps_and_token_budgets_in_prompts_while_keeping_prefix_hash_stable() {
    let model = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();
    let sys = "x-anthropic-billing-header: cc_version=2.1.300; cch=abc12;\nYou are a helpful coding assistant.";

    let msg_u1_t1 = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![
                CanonicalPart::Text(
                    "<current_time_reminder>The current local time is: 2026-11-15T10:00:00+08:00.</current_time_reminder>".to_owned(),
                ),
                CanonicalPart::Text(
                    "<system-reminder>\n<budget:token_budget>200000</budget:token_budget>\n</system-reminder>".to_owned(),
                ),
                CanonicalPart::Text("Check current build status.".to_owned()),
            ],
        };
    let rendered_t1 =
        build_acp_prompt_blocks(std::slice::from_ref(&msg_u1_t1), "deadbeef1234", true);
    let rendered_text = match rendered_t1.first() {
        Some(AcpPromptBlock::Text { text }) => text.as_str(),
        _ => panic!("expected text block"),
    };
    assert!(rendered_text.contains("<current_time_reminder>The current local time is: 2026-11-15T10:00:00+08:00.</current_time_reminder>"));
    assert!(rendered_text.contains("<budget:token_budget>200000</budget:token_budget>"));

    let assistant_t1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Build is green.".to_owned())],
    };
    let post_hash = hash_conversation_with_reply(
        Some(sys),
        &[],
        web_cfg,
        &model,
        std::slice::from_ref(&msg_u1_t1),
        &assistant_t1,
    );

    // Next turn: harness removes old `<current_time_reminder>` from Turn 1, mutates
    // `<budget:token_budget>`, and inserts a pure volatile `<context_window>` message.
    let msg_u1_t2 = CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![
                CanonicalPart::Text(
                    "<system-reminder>\n<budget:token_budget>182400</budget:token_budget>\n</system-reminder>".to_owned(),
                ),
                CanonicalPart::Text("Check current build status.".to_owned()),
            ],
        };
    let volatile_only_msg = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "<context_window>used=17600 limit=1048576</context_window>".to_owned(),
        )],
    };
    let msg_u2_t2 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Now run clippy.".to_owned())],
    };
    let plan = compute_routing_plan(
        Some(
            "x-anthropic-billing-header: cc_version=2.1.300; cch=99999;\nYou are a helpful coding assistant.",
        ),
        &[],
        web_cfg,
        &model,
        &[msg_u1_t2, volatile_only_msg, assistant_t1, msg_u2_t2],
    );
    assert_eq!(plan.prefix_lookup, Some((post_hash, 3)));
}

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

#[test]
fn compaction_summarization_turn_matches_warm_dialogue_hash_for_codex_and_claude() {
    let model_xhigh = ModelId::try_new("gemini-4-carbon-xhigh").expect("valid model");
    let model_high = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();

    let u1 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::Text(
                "<developer_instructions>\nCodex coding rules\n</developer_instructions>"
                    .to_owned(),
            ),
            CanonicalPart::Text("Implement feature X.".to_owned()),
        ],
    };
    let a1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Implemented feature X.".to_owned())],
    };
    let dialogue_hash = hash_dialogue_with_reply(&model_xhigh, std::slice::from_ref(&u1), &a1);

    // 1. Codex `/compact`: drops `<developer_instructions>`, clears `tools`, appends
    //    `CONTEXT CHECKPOINT COMPACTION` + deferred compaction `instructions`.
    let codex_u1 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Implement feature X.".to_owned())],
    };
    let codex_compact_prompt = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "You are performing a CONTEXT CHECKPOINT COMPACTION. Create a handoff summary."
                .to_owned(),
        )],
    };
    let codex_plan = compute_routing_plan(
        None,
        &[],
        web_cfg,
        &model_high,
        &[codex_u1.clone(), a1.clone(), codex_compact_prompt],
    );
    assert_eq!(codex_plan.compaction_lookup, Some((dialogue_hash, 2)));

    // 2. Claude Code `/compact`: replaces `system` with summarization system prompt and clears `tools`.
    let cc_compact_prompt = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "Your task is to create a detailed summary of the conversation so far.".to_owned(),
        )],
    };
    let cc_plan = compute_routing_plan(
        Some("You are a helpful AI assistant tasked with summarizing conversations."),
        &[],
        web_cfg,
        &model_high,
        &[codex_u1, a1, cc_compact_prompt],
    );
    assert_eq!(cc_plan.compaction_lookup, Some((dialogue_hash, 2)));
}

#[test]
fn cold_archive_preserves_compaction_summary_after_dev_instructions_and_reclaims_slack() {
    let dev_msg = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "<developer_instructions>\nWorkspace contract.\n</developer_instructions>".to_owned(),
        )],
    };
    let summary_tail_marker = "UNIQUE_COMPACTION_TAIL_MARKER_9911";
    let mut summary = String::from(
        "This session is being continued from a previous conversation that ran out of context. The summary below covers earlier work:\n",
    );
    while summary.len() < 23_000 {
        summary.push_str("- Decision record: keep clickhouse schema aligned with dbt models.\n");
    }
    summary.push_str(summary_tail_marker);
    let summary_msg = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(summary)],
    };

    let mut messages = vec![dev_msg, summary_msg];
    // Add enough older filler turns so total raw bytes > MAX_ACP_PROMPT_TEXT_BYTES (176 KB),
    // forcing bounded archival compaction.
    for i in 0..40 {
        messages.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: format!("call_{i}"),
                name: "Bash".to_owned(),
                arguments: format!(r#"{{"command":"echo step {i}"}}"#),
                is_custom: false,
            }],
        });
        messages.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: format!("call_{i}"),
                output: format!("line-{i} {}", "x".repeat(4_500)),
                is_error: false,
            }],
        });
    }
    // Add a recent tail tool output (12 KB) that exceeds the initial 6 KB tail cap,
    // verifying slack redistribution keeps it lossless instead of leaving tens of KB unused.
    let tail_marker = "RECENT_TAIL_MIDDLE_CANARY_7744";
    let recent_output = format!(
        "{}\n{tail_marker}\n{}",
        "a".repeat(5_500),
        "b".repeat(5_500)
    );
    messages.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::ToolCall {
            call_id: "call_recent".to_owned(),
            name: "Bash".to_owned(),
            arguments: r#"{"command":"git status"}"#.to_owned(),
            is_custom: false,
        }],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::ToolResult {
            call_id: "call_recent".to_owned(),
            output: recent_output,
            is_error: false,
        }],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Checked status.".to_owned())],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("What is next?".to_owned())],
    });

    let blocks = build_acp_prompt_plan(&messages, "nonce1", true, None).expect("prompt plan");
    let joined: String = blocks
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(joined.len() <= MAX_ACP_PROMPT_TEXT_BYTES);
    assert!(
        joined.contains(summary_tail_marker),
        "23 KB compaction summary at idx=1 must not be truncated"
    );
    assert!(
        !joined.contains("omitted") || joined.contains(tail_marker),
        "unused archival slack should preserve the recent 11 KB tail tool output losslessly"
    );
    assert!(
        joined.contains(tail_marker),
        "recent tail output middle marker should be preserved by slack redistribution"
    );

    // Verify a mid-conversation OpenAI Codex compaction summary (after an earlier conversational
    // user turn) receives the same 36 KB protection.
    let codex_tail_marker = "UNIQUE_CODEX_COMPACTION_TAIL_MARKER_8822";
    let mut codex_summary = format!("{CODEX_COMPACTION_SUMMARY_PREFIX}\n");
    while codex_summary.len() < 23_000 {
        codex_summary.push_str("- Preserved Codex checkpoint note: migration verified.\n");
    }
    codex_summary.push_str(codex_tail_marker);

    let mut codex_messages = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "<developer_instructions>\nCodex contract.\n</developer_instructions>".to_owned(),
            )],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Initial task prompt.".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(codex_summary)],
        },
    ];
    codex_messages.extend_from_slice(&messages[2..]);

    let codex_blocks =
        build_acp_prompt_plan(&codex_messages, "nonce2", true, None).expect("codex prompt plan");
    let codex_joined: String = codex_blocks
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(codex_joined.len() <= MAX_ACP_PROMPT_TEXT_BYTES);
    assert!(
        codex_joined.contains(codex_tail_marker),
        "23 KB Codex compaction summary after initial user turn must not be truncated"
    );
}
mod bounded_prompts;

#[test]
fn a_default_annotation_on_a_client_tool_cannot_alias_different_histories() {
    use crate::anthropic::normalize_anthropic_request;
    use serde_json::{Value, json};

    let model = ModelId::try_new("gemini-4-neon-xhigh").unwrap();
    let prefix = |input: Value| {
        let req = serde_json::from_value(json!({
            "model":"gemini-4-neon-xhigh","max_tokens":512,
            "tools":[{"name":"lookup","input_schema":{"type":"object",
                "properties":{"limit":{"type":"integer","default":1}}}}],
            "messages":[{"role":"user","content":"look up the record"},
                {"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"lookup","input":input}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"record"}]}]
        })).unwrap();
        let turn = normalize_anthropic_request(req).unwrap();
        compute_routing_plan(
            None,
            &turn.client_tools,
            WebToolBridgeConfig::default(),
            &model,
            &turn.messages,
        )
        .prefix_lookup
        .expect("replayed assistant prefix")
    };
    assert_ne!(prefix(json!({})), prefix(json!({"limit":1})));
}

mod tool_contracts;

mod history;
