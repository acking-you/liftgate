use super::*;

#[test]
fn bounded_single_turn_plan_archives_cold_history_preserves_active_turn_and_escapes_slash() {
    let mut messages = Vec::new();
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(format!(
            "EARLY_NEEDLE_ALPHA_001\n{}",
            "a".repeat(95_000)
        ))],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(format!(
            "MID_NEEDLE_BETA_002\n{}",
            "b".repeat(115_000)
        ))],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(format!(
            "MID_NEEDLE_GAMMA_003\n{}",
            "c".repeat(115_000)
        ))],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(format!(
            "LATE_NEEDLE_DELTA_004\n{}",
            "d".repeat(85_000)
        ))],
    });
    messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "/compact summarize and verify FINAL_NEEDLE_OMEGA_005".to_owned(),
        )],
    });

    let safe = build_acp_prompt_plan(
        &messages,
        "abcd1234ef56",
        true,
        Some("<client_tools_update>new tool</client_tools_update>"),
    )
    .unwrap();
    assert!(total_text_block_bytes(&safe) <= MAX_ACP_PROMPT_TEXT_BYTES);
    let safe_text = safe
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect::<String>();
    assert!(safe_text.starts_with("<client_tools_update>"));
    assert!(safe_text.contains("FINAL_NEEDLE_OMEGA_005"));
    assert!(
        build_acp_prompt_plan(
            &messages,
            "nonce",
            true,
            Some(&"x".repeat(MAX_ACP_PROMPT_TEXT_BYTES)),
        )
        .is_err()
    );
    let oversized = [CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(format!(
            "MEGA_HEAD_MARKER\n{}\nMEGA_TAIL_MARKER",
            "x".repeat(MAX_ACP_PROMPT_TEXT_BYTES * 3)
        ))],
    }];
    let bounded_mega = build_acp_prompt_plan(&oversized, "nonce", false, None)
        .expect("oversized single turn should auto-truncate middle instead of failing");
    let mega_text: String = bounded_mega
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect();
    assert!(mega_text.contains("MEGA_HEAD_MARKER"));
    assert!(mega_text.contains("MEGA_TAIL_MARKER"));
    assert!(mega_text.contains("[Gateway truncated input text:"));

    // Direct warm-delta prompt starting with `/compact` must escape the leading slash.
    let direct_slash = build_acp_prompt_plan(
        &[CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("/compact focus on auth".to_owned())],
        }],
        "abcd1234ef56",
        false,
        None,
    )
    .unwrap();
    match direct_slash.first() {
        Some(AcpPromptBlock::Text { text }) => {
            assert!(!text.starts_with('/'));
            assert_eq!(text, "\u{200b}/compact focus on auth");
        }
        _ => panic!("expected text block"),
    }
}

#[test]
fn spills_massive_mcp_tool_catalog_past_48kb_cap_and_slims_only_developer_instructions() {
    let many_tools: Vec<CanonicalToolSpec> = (0..190)
            .map(|i| CanonicalToolSpec {
                name: format!("mcp__opencode_server__tool_{i:03}"),
                description: Some(format!(
                    "Detailed OpenCode MCP tool {i} description: {}",
                    "capability ".repeat(35)
                )),
                kind: CanonicalToolKind::Function {
                    parameters_json:
                        r#"{"type":"object","properties":{"path":{"type":"string"},"recursive":{"type":"boolean"}},"required":["path"]}"#
                            .to_owned(),
                },
            })
            .collect();

    let (append, spill) = build_session_system_append_with_spill(
        None,
        &many_tools,
        WebToolBridgeConfig::default(),
        "abcd12",
    );
    assert!(
        append.len() <= MAX_SYSTEM_APPEND_BYTES,
        "systemPrompt.append len {} exceeded cap {}",
        append.len(),
        MAX_SYSTEM_APPEND_BYTES
    );
    let spill_xml = spill.expect("190 verbose MCP tools must spill excess schemas into Turn 1");
    assert!(spill_xml.starts_with("<client_tools_update>"));
    assert!(spill_xml.contains("mcp__opencode_server__tool_189"));
    assert!(append.contains("mcp__opencode_server__tool_000"));

    // Giant 150 KB `<developer_instructions>` + 35 KB user prompt (> 176 KB total) must slim
    // ONLY `<developer_instructions>` while preserving 100% of the user prompt losslessly.
    let user_prompt = format!("USER_START_MARKER\n{}\nUSER_END_MARKER", "u".repeat(35_000));
    let giant_dev = format!(
        "<developer_instructions>\nHEAD_RULE\n{}\nTAIL_RULE\n</developer_instructions>",
        "r".repeat(150_000)
    );
    let plan = build_acp_prompt_plan(
        &[
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(giant_dev)],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(user_prompt.clone())],
            },
        ],
        "abcd12",
        true,
        None,
    )
    .expect("giant developer_instructions should slim instead of failing Turn 1");
    let rendered = match plan.first() {
        Some(AcpPromptBlock::Text { text }) => text,
        _ => panic!("expected text block"),
    };
    assert!(rendered.len() <= MAX_ACP_PROMPT_TEXT_BYTES);
    assert!(
        rendered.contains(&user_prompt),
        "caller user prompt must remain 100% intact and uncompacted"
    );
    assert!(rendered.contains("HEAD_RULE"));
    assert!(rendered.contains("TAIL_RULE"));

    // An oversized raw user log paste (> 176 KB) must also auto-truncate its middle cleanly
    // (preserving beginning + end) rather than throwing a hard `PromptTooLarge` error.
    let oversized_user = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(format!(
            "PASTE_HEAD_LINE\n{}\nPASTE_TAIL_LINE",
            "log_entry_1234567890\n".repeat(12_000)
        ))],
    };
    let bounded_user_plan = build_acp_prompt_plan(&[oversized_user], "abcd12", true, None)
        .expect("oversized user paste must middle-truncate instead of failing");
    let bounded_user_text = match bounded_user_plan.first() {
        Some(AcpPromptBlock::Text { text }) => text,
        _ => panic!("expected text block"),
    };
    assert!(bounded_user_text.len() <= MAX_ACP_PROMPT_TEXT_BYTES);
    assert!(bounded_user_text.contains("PASTE_HEAD_LINE"));
    assert!(bounded_user_text.contains("PASTE_TAIL_LINE"));
    assert!(bounded_user_text.contains("[Gateway truncated input text:"));
}

#[test]
fn waterfill_head_tail_truncates_195kb_tool_output_preserving_small_siblings_and_session_hash() {
    let model = ModelId::try_new("gemini-4-carbon-high").expect("valid model");
    let web_cfg = WebToolBridgeConfig::default();

    let mut giant_cmd_output = String::with_capacity(200_000);
    giant_cmd_output.push_str("CMD_START: cargo test --workspace\n");
    for line_no in 2..=3_200 {
        giant_cmd_output.push_str(&format!(
                "line_{line_no:04}: compiler diagnostic output详情 payload_segment_abcdefghijklmnopqrstuvwxyz\n"
            ));
    }
    giant_cmd_output.push_str("CMD_END: test result: FAILED. 142 passed; 2 failed;\n");
    assert!(
        giant_cmd_output.len() > 195_000,
        "expected >195 KB tool result, got {}",
        giant_cmd_output.len()
    );

    let small_sibling_a = "SMALL_TOOL_A_EXACT_CONTENT_100_PERCENT_INTACT";
    let small_sibling_b = "SMALL_TOOL_B_EXACT_CONTENT_100_PERCENT_INTACT";

    let turn_delta = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::ToolResult {
                call_id: "call_small_a".to_owned(),
                output: small_sibling_a.to_owned(),
                is_error: false,
            },
            CanonicalPart::ToolResult {
                call_id: "call_giant".to_owned(),
                output: giant_cmd_output.clone(),
                is_error: true,
            },
            CanonicalPart::ToolResult {
                call_id: "call_small_b".to_owned(),
                output: small_sibling_b.to_owned(),
                is_error: false,
            },
        ],
    };

    let plan = build_acp_prompt_plan(std::slice::from_ref(&turn_delta), "abcd12", false, None)
        .expect("195 KB tool output must truncate middle cleanly without erroring");

    let rendered = match plan.first() {
        Some(AcpPromptBlock::Text { text }) => text,
        _ => panic!("expected single text block"),
    };
    assert!(
        rendered.len() <= MAX_ACP_PROMPT_TEXT_BYTES,
        "rendered len {} exceeded {}",
        rendered.len(),
        MAX_ACP_PROMPT_TEXT_BYTES
    );
    // Water-filling must preserve >95% of the 176 KB budget instead of dividing 176 KB / 3!
    assert!(
        rendered.len() > 168_000,
        "water-filling should utilize nearly full 176 KB budget, got {}",
        rendered.len()
    );
    assert!(rendered.contains(small_sibling_a));
    assert!(rendered.contains(small_sibling_b));
    assert!(rendered.contains("CMD_START: cargo test --workspace"));
    assert!(rendered.contains("CMD_END: test result: FAILED. 142 passed; 2 failed;"));
    assert!(rendered.contains("[Gateway truncated tool output:"));
    assert!(rendered.contains("lines "));

    // Verify next-turn warm `SessionPool` prefix hash still hits 100% when client resends
    // the original untruncated 195 KB `ToolResult` in `messages`!
    let u1 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Run workspace tests".to_owned())],
    };
    let a1 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::ToolCall {
            call_id: "call_giant".to_owned(),
            name: "Bash".to_owned(),
            arguments: "{\"command\":\"cargo test\"}".to_owned(),
            is_custom: false,
        }],
    };
    let a2 = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text(
            "I see 2 failures at the end of the truncated test output.".to_owned(),
        )],
    };
    let committed_hash = hash_conversation_with_reply(
        Some("You are a coding agent."),
        &[],
        web_cfg,
        &model,
        &[u1.clone(), a1.clone(), turn_delta.clone()],
        &a2,
    );
    let u3 = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Fix those 2 failures.".to_owned())],
    };
    let next_routing = compute_routing_plan(
        Some("You are a coding agent."),
        &[],
        web_cfg,
        &model,
        &[u1, a1, turn_delta, a2, u3],
    );
    assert_eq!(next_routing.prefix_lookup, Some((committed_hash, 4)));
}

#[test]
fn preserves_full_code_mode_exec_and_repl_tool_declarations_inline_and_on_spill() {
    let mut ts_decls = String::from(
        "Run JavaScript code to orchestrate tool calls. Accepts raw JavaScript source text, not JSON, quoted strings, or markdown code fences.\n\
             Runtime helpers: `exit()`, `text(...)`, `image(...)`, `store(k, v)`, `load(k)`, `yield_control()`, `ALL_TOOLS`.\n\
             Tool TypeScript declarations:\n```ts\ndeclare const tools: {\n  apply_patch(args: string): Promise<unknown>;\n  exec_command(args: { cmd: string; workdir?: string }): Promise<{ output: string }>;\n",
    );
    for idx in 0..8 {
        ts_decls.push_str(&format!(
                "  mcp__workspace__tool_{idx:02}(args: {{ query: string; limit?: number }}): Promise<{{ items: string[] }}>;\n"
            ));
    }
    ts_decls.push_str("};\n```");
    assert!(ts_decls.len() > 1_200 && ts_decls.len() < 10_000);

    let inline_tools = vec![
            CanonicalToolSpec {
                name: "exec".to_owned(),
                description: Some(ts_decls.clone()),
                kind: CanonicalToolKind::Custom {
                    format_json: Some(
                        r#"{"type":"grammar","syntax":"lark","definition":"start: /[\\s\\S]+/"}"#
                            .to_owned(),
                    ),
                },
            },
            CanonicalToolSpec {
                name: "wait".to_owned(),
                description: Some("Wait on a yielded `exec` cell ID or terminate it.".to_owned()),
                kind: CanonicalToolKind::Function {
                    parameters_json:
                        r#"{"type":"object","properties":{"cell_id":{"type":"string"},"terminate":{"type":"boolean"}},"required":["cell_id"]}"#
                            .to_owned(),
                },
            },
        ];

    let (inline_append, inline_spill) = build_session_system_append_with_spill(
        None,
        &inline_tools,
        WebToolBridgeConfig::default(),
        "9c2e",
    );
    assert!(inline_spill.is_none());
    assert!(inline_append.len() <= MAX_SYSTEM_APPEND_BYTES);
    assert!(
        inline_append.contains("mcp__workspace__tool_07"),
        "Code Mode `exec` TypeScript declarations must NOT be truncated at 600 chars"
    );
    assert!(inline_append.contains("{\"name\": \"exec\", \"input\":"));

    // Build a >18 KB Code Mode `exec` tool (~22 KB): under the calibrated 48 KB
    // `MAX_SYSTEM_APPEND_BYTES` budget (`agy acp 1.5.18`), it now fits 100% inline in `session/new`!
    let mut big_decls = ts_decls;
    big_decls.truncate(big_decls.len().saturating_sub(6));
    for idx in 8..180 {
        big_decls.push_str(&format!(
                "  mcp__enterprise__connector_action_{idx:03}(args: {{ resource_id: string; payload: Record<string, unknown> }}): Promise<{{ ok: boolean }}>;\n"
            ));
    }
    big_decls.push_str("};\n```");
    assert!(big_decls.len() > 18_000 && big_decls.len() < 36_000);

    let big_tools = vec![
        CanonicalToolSpec {
            name: "exec".to_owned(),
            description: Some(big_decls.clone()),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
        inline_tools[1].clone(),
    ];

    let (mid_append, mid_spill_opt) = build_session_system_append_with_spill(
        None,
        &big_tools,
        WebToolBridgeConfig::default(),
        "9c2e",
    );
    assert!(mid_spill_opt.is_none());
    assert!(mid_append.len() <= MAX_SYSTEM_APPEND_BYTES);
    assert!(mid_append.contains("mcp__enterprise__connector_action_179"));

    // Now exceed the 48 KB `MAX_SYSTEM_APPEND_BYTES` ceiling with an additional Code Mode `REPL`
    // + connector catalog (>56 KB total) and verify excess tools spill losslessly into Turn 1!
    let mut huge_tools = big_tools;
    huge_tools.push(CanonicalToolSpec {
        name: "REPL".to_owned(),
        description: Some(format!("Persistent REPL.\n{big_decls}")),
        kind: CanonicalToolKind::Function {
            parameters_json:
                r#"{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}"#
                    .to_owned(),
        },
    });
    for extra_idx in 0..24 {
        huge_tools.push(CanonicalToolSpec {
            name: format!("extra_connector_tool_{extra_idx:02}"),
            description: Some("Connector action.".to_owned()),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"id":{"type":"string"},"filter":{"type":"string"}},"required":["id"]}"#.to_owned(),
            },
        });
    }

    let (spilled_append, spilled_xml_opt) = build_session_system_append_with_spill(
        None,
        &huge_tools,
        WebToolBridgeConfig::default(),
        "9c2e",
    );
    assert!(spilled_append.len() <= MAX_SYSTEM_APPEND_BYTES);
    assert!(spilled_append.contains("{\"name\": \"exec\", \"input\":"));
    let spilled_xml = spilled_xml_opt.expect(">48 KB tool catalog must spill excess into Turn 1");
    assert!(spilled_xml.contains("- name: REPL"));
    assert!(spilled_xml.contains("- name: extra_connector_tool_23"));

    // Claude Code Mode `REPL` tool (>1.5 KB Bun sandbox helper docs) is also preserved intact.
    let repl_desc = format!(
        "Execute JavaScript inside the persistent Bun Code Mode sandbox.\n{}\nBuilt-in helpers: `$`, `edit(path, old, new)`, `create(path, content)`, `view(path)`.",
        "// sandbox capability line\n".repeat(45)
    );
    let repl_tools = vec![CanonicalToolSpec {
        name: "REPL".to_owned(),
        description: Some(repl_desc),
        kind: CanonicalToolKind::Function {
            parameters_json:
                r#"{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}"#
                    .to_owned(),
        },
    }];
    let (repl_append, repl_spill) = build_session_system_append_with_spill(
        None,
        &repl_tools,
        WebToolBridgeConfig::default(),
        "9c2e",
    );
    assert!(repl_spill.is_none());
    assert!(repl_append.contains("`edit(path, old, new)`, `create(path, content)`, `view(path)`"));
}

#[test]
fn every_truncation_and_omission_path_persists_lossless_file_and_cites_path() {
    let mut sink = MemorySpillSink::new("/tmp/liftgate-spills");

    // 1. Oversized tool output + developer instructions with <example> blocks
    let dev_body = format!(
        "CORE_RULE_HEAD\n<example>\n{}\n</example>\nCORE_RULE_TAIL",
        "example_line_payload\n".repeat(3_000)
    );
    let huge_tool_out: String = (1..=3_500)
        .map(|i| format!("OUT_LINE_{i:04}: {}\n", "a".repeat(48)))
        .collect();
    let active_msg = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![
            CanonicalPart::Text(format!(
                "<developer_instructions>\n{dev_body}\n</developer_instructions>"
            )),
            CanonicalPart::ToolResult {
                call_id: "call_big".to_owned(),
                output: huge_tool_out.clone(),
                is_error: false,
            },
        ],
    };
    let plan = build_acp_prompt_plan_with_spill(
        std::slice::from_ref(&active_msg),
        "abcd12",
        false,
        None,
        &mut sink,
    )
    .expect("bounded prompt plan");
    let text = match plan.first() {
        Some(AcpPromptBlock::Text { text }) => text,
        _ => panic!("expected text block"),
    };
    assert!(text.len() <= MAX_ACP_PROMPT_TEXT_BYTES);
    assert!(text.contains("OUT_LINE_0001:"));
    assert!(text.contains("OUT_LINE_3500:"));

    let expected_tool_file = format!(
        "/tmp/liftgate-spills/{}",
        format_content_addressed_spill_filename("tool output", huge_tool_out.trim())
    );
    let expected_dev_file = format!(
        "/tmp/liftgate-spills/{}",
        format_content_addressed_spill_filename("developer instructions", &dev_body)
    );
    assert!(
        text.contains(&expected_tool_file),
        "truncated tool output must cite exact local spill file `{expected_tool_file}`"
    );
    assert!(
        text.contains(&expected_dev_file),
        "stripped developer instructions must cite exact local spill file `{expected_dev_file}`"
    );
    assert_eq!(
        sink.files().get(&expected_tool_file).map(String::as_str),
        Some(huge_tool_out.trim())
    );
    assert_eq!(
        sink.files().get(&expected_dev_file).map(String::as_str),
        Some(dev_body.as_str())
    );

    // 2. Cold history replay: omitted turns + kept truncated archival tool outputs
    let mut history_msgs = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Initial goal".to_owned())],
    }];
    for idx in 0..260 {
        history_msgs.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: format!("c_{idx}"),
                name: "Bash".to_owned(),
                arguments: format!("{{\"cmd\":\"step_{idx}\"}}"),
                is_custom: false,
            }],
        });
        history_msgs.push(CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: format!("c_{idx}"),
                output: format!("STEP_{idx}_HEAD\n{}\nSTEP_{idx}_TAIL", "z".repeat(5_000)),
                is_error: false,
            }],
        });
    }
    let cold_plan =
        build_acp_prompt_plan_with_spill(&history_msgs, "abcd12", true, None, &mut sink)
            .expect("cold history plan");
    let cold_text = match cold_plan.first() {
        Some(AcpPromptBlock::Text { text }) => text,
        _ => panic!("expected text block"),
    };
    assert!(cold_text.len() <= MAX_ACP_PROMPT_TEXT_BYTES);
    assert!(cold_text.contains(
        "full uncompacted turns saved locally at `/tmp/liftgate-spills/omitted-archival-turns-"
    ));
    assert!(
        cold_text.contains("full content saved at `/tmp/liftgate-spills/archival-tool-output-")
    );

    // 3. Compacted client tool schemas & descriptions persist full JSON catalog
    let verbose_tool = CanonicalToolSpec {
        name: "QueryDb".to_owned(),
        description: Some(format!("Run SQL query.\n{}", "detail ".repeat(200))),
        kind: CanonicalToolKind::Function {
            parameters_json: format!(
                "{{\"type\":\"object\",\"properties\":{{\"sql\":{{\"type\":\"string\",\"description\":\"{}\"}}}}}}",
                "column docs ".repeat(40)
            ),
        },
    };
    let (sys_append, _) = build_session_system_append_with_spill_sink(
        None,
        std::slice::from_ref(&verbose_tool),
        WebToolBridgeConfig::default(),
        "99aa",
        &mut sink,
    );
    assert!(sys_append.contains("/tmp/liftgate-spills/client-tools-catalog-"));
    let catalog_entry = sink
        .files()
        .iter()
        .find(|(k, _)| k.contains("client-tools-catalog-"))
        .expect("expected spilled client tools catalog json");
    assert!(catalog_entry.1.contains(&"detail ".repeat(200)));
    assert!(catalog_entry.1.contains(&"column docs ".repeat(40)));
}
