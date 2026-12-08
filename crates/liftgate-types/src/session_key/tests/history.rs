use super::*;

#[test]
fn active_prompt_waterfill_never_truncates_assistant_output_or_real_tool_call_arguments() {
    use crate::acp::AcpPromptBlock;

    let large_patch = format!(
        "*** Begin Patch\n*** Update File: src/engine.rs\n@@\n{}\n*** End Patch",
        (0..900)
            .map(|i| format!(
                "-    let old_val_{i} = {i};\n+    let new_val_{i} = {};",
                i + 1
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        large_patch.len() > 35_000,
        "patch payload must exceed old 2KB/waterfill truncation thresholds"
    );
    let assistant_prose = "Applying verified single-file patch to `src/engine.rs`.".repeat(40);
    let huge_tool_output = (1..=3_500)
        .map(|ln| {
            format!("line {ln:04}: compiler output diagnostic context padding.................")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(huge_tool_output.len() > 200_000);

    let messages = [
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Refactor src/engine.rs".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![
                CanonicalPart::Text(assistant_prose.clone()),
                CanonicalPart::ToolCall {
                    call_id: "call_patch_1".to_owned(),
                    name: "apply_patch".to_owned(),
                    arguments: large_patch.clone(),
                    is_custom: true,
                },
            ],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: "call_patch_1".to_owned(),
                output: huge_tool_output,
                is_error: false,
            }],
        },
    ];

    let mut spill = MemorySpillSink::default();
    // Delta from index 1 simulates an active slice carrying both the large ToolCall and 200KB ToolResult.
    let blocks = build_acp_prompt_plan_with_spill(
        messages.get(1..).expect("active slice"),
        "nonce_notrunc",
        false,
        None,
        &mut spill,
    )
    .expect("prompt plan");
    let joined: String = blocks
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    let escaped_patch = serde_json::to_string(&large_patch).expect("json-escaped custom patch");
    assert!(
        joined.contains(&escaped_patch),
        "real ToolCall arguments must never be truncated in active prompt planning"
    );
    assert!(
        joined.contains(&assistant_prose),
        "assistant output text must never be truncated in active prompt planning"
    );
    assert!(!joined.contains("_truncated_arguments_preview"));
    assert!(!joined.contains("Gateway truncated tool call arguments"));
    assert!(
        joined.contains("mcp_lg_read_context_spill"),
        "oversized ToolResult should spill cleanly with 0-RTT mcp_lg_read_context_spill notice"
    );
    assert!(!spill.files().is_empty());
}

#[test]
fn elastic_io_contracts_for_codex_and_claude_eliminate_serial_mcp_antipatterns() {
    let mut spill = NoopSpillSink;

    // 1. Codex Code Mode (`CodexExec`): steers into single `mcp_lg_exec` + `<= 8 KB` + multi-file `apply_patch`
    let codex_bridged = vec![
        ("exec".to_owned(), "exec".to_owned()),
        ("wait".to_owned(), "wait".to_owned()),
        ("exec_command".to_owned(), "exec_command".to_owned()),
        ("apply_patch".to_owned(), "apply_patch".to_owned()),
        ("update_plan".to_owned(), "update_plan".to_owned()),
    ];
    let (codex_append, codex_spill) = build_session_system_append_for_mcp_with_spill_sink(
        Some(&format!(
            "Custom caller rules.\n<example>\n{}\n</example>",
            "x".repeat(16_000)
        )),
        McpBridgePromptSpec {
            bridged_tools: &codex_bridged,
            virtualized_hubs: &[],
            has_virtualized_dispatch: true,
            has_context_spill_reader: true,
            orchestrator: Some(McpOrchestratorContract::CodexExec {
                mcp_name: "exec",
                has_apply_patch: true,
                has_update_plan: true,
            }),
        },
        WebToolBridgeConfig::default(),
        "nonce_codex_elastic",
        &mut spill,
    );
    assert!(
        codex_spill.is_none(),
        "16 KB caller system with <example> must stay 100% inline under 24 KB / 48 KB thresholds"
    );
    assert!(codex_append.contains("<example>"));
    assert!(codex_append.contains("Codex Code Mode & Elastic I/O (`mcp_lg_exec`)"));
    assert!(codex_append.contains("<= 8 KB"));
    assert!(codex_append.contains("concise 1-sentence progress commentary"));
    assert!(codex_append.contains("tools.update_plan"));
    assert!(codex_append.contains("never in `Plan Mode`"));
    assert!(codex_append.contains("Coalesce surgical edits across 1-4 files"));
    assert!(codex_append.contains("Promise.allSettled(patches.map(p => tools.apply_patch(p)))"));
    assert!(!codex_append.contains("parallel `mcp_lg_*` calls"));
    assert!(!codex_append.contains("scope each `mcp_lg_apply_patch` call to a single target file"));
    assert!(!codex_append.contains("without routine pre-tool preamble"));

    let codex_no_plan_rules = orchestrator_contract_rules(McpOrchestratorContract::CodexExec {
        mcp_name: "exec",
        has_apply_patch: false,
        has_update_plan: false,
    });
    assert!(!codex_no_plan_rules.contains("tools.update_plan"));

    // 2. Claude Code (`ClaudeBashFirst`): steers compound reads/checks into `mcp_lg_Bash` + `<= 8 KB`
    let claude_bridged = vec![
        ("Bash".to_owned(), "Bash".to_owned()),
        ("Read".to_owned(), "Read".to_owned()),
        ("Edit".to_owned(), "Edit".to_owned()),
        ("Write".to_owned(), "Write".to_owned()),
    ];
    let (claude_append, _) = build_session_system_append_for_mcp_with_spill_sink(
        Some("You are Claude Code."),
        McpBridgePromptSpec {
            bridged_tools: &claude_bridged,
            virtualized_hubs: &[],
            has_virtualized_dispatch: true,
            has_context_spill_reader: true,
            orchestrator: Some(McpOrchestratorContract::ClaudeBashFirst {
                bash_mcp_name: "Bash",
                file_tools: super::super::ClaudeFileTools::default(),
            }),
        },
        WebToolBridgeConfig::default(),
        "nonce_claude_elastic",
        &mut spill,
    );
    assert!(claude_append.contains("Elastic Bash-First I/O (`mcp_lg_Bash`)"));
    assert!(claude_append.contains("SINGLE compound `mcp_lg_Bash` command"));
    assert!(claude_append.contains("<= 8 KB"));
    assert!(claude_append.contains("`/rewind`"));
    assert!(!claude_append.contains("parallel `mcp_lg_*` calls"));
    // Only declared Claude Code file tools are named (no `Grep`/`Glob`/`MultiEdit` here).
    assert!(claude_append.contains("instead of separate `Read` calls"));
    assert!(!claude_append.contains("MultiEdit"));
    assert!(!claude_append.contains("`Grep`"));

    let repl_rules =
        orchestrator_contract_rules(McpOrchestratorContract::ClaudeCodeRepl { mcp_name: "REPL" });
    assert!(repl_rules.contains("Claude Code Mode (`mcp_lg_REPL`) is the default"));
    assert!(repl_rules.contains("<= 8 KB"));
}

#[test]
fn archival_apply_patch_summarizes_metadata_without_spilling_or_truncating_sibling_reads() {
    let mut big_patch = String::from("*** Begin Patch\n*** Update File: src/runtime.rs\n@@\n");
    for i in 0..2_200 {
        big_patch.push_str(&format!(
            "-    let old_line_{i} = {i};\n+    let new_line_{i} = {i} + 1;\n"
        ));
    }
    big_patch.push_str("*** End Patch");
    assert!(big_patch.len() > 90_000);

    let exact_read_output = (1..=120)
        .map(|i| format!("{i:>4}\t    pub fn exact_target_line_{i}() {{}}"))
        .collect::<Vec<_>>()
        .join("\n");

    let history_messages = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Read and update runtime.rs".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: "call_read_1".to_owned(),
                name: "exec".to_owned(),
                arguments: "nl -ba src/runtime.rs".to_owned(),
                is_custom: true,
            }],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: "call_read_1".to_owned(),
                output: exact_read_output.clone(),
                is_error: false,
            }],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: "call_patch_1".to_owned(),
                name: "apply_patch".to_owned(),
                arguments: big_patch,
                is_custom: true,
            }],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::ToolResult {
                call_id: "call_patch_1".to_owned(),
                output: "Success. Updated the following files:\nM src/runtime.rs".to_owned(),
                is_error: false,
            }],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::Text("Updated runtime.rs.".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Continue next step.".to_owned())],
        },
    ];

    struct CountingSpill(usize);
    impl TruncationSpillSink for CountingSpill {
        fn spill_truncated_content(&mut self, _label: &str, _content: &str) -> Option<String> {
            self.0 += 1;
            Some("/tmp/should-not-spill.txt".to_owned())
        }
    }

    let mut spill = CountingSpill(0);
    let blocks =
        build_acp_prompt_plan_with_spill(&history_messages, "nonce_1", true, None, &mut spill)
            .expect("plan must succeed");
    let rendered = blocks
        .iter()
        .filter_map(|b| match b {
            AcpPromptBlock::Text { text } => Some(text.as_str()),
            AcpPromptBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert_eq!(
        spill.0, 0,
        "archival apply_patch summary must prevent spill truncation of both patch and sibling file reads"
    );
    assert!(rendered.contains("[Completed Tool Invocation id=call_patch_1 name=apply_patch]: V4A patch [Update src/runtime.rs; 1 hunk(s), +2200/-2200 lines]"));
    assert!(!rendered.contains("let old_line_500"));
    assert!(rendered.contains(exact_read_output.trim()));
}

#[test]
fn codex_compaction_summary_guard_stops_at_new_model_activity() {
    let user = |text: &str| CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(text.to_owned())],
    };
    let summary = user(&format!(
        "{CODEX_COMPACTION_SUMMARY_PREFIX}\nRenamed the config loader; tests still fail."
    ));
    let assistant = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Running the tests.".to_owned())],
    };
    let tool_result = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::ToolResult {
            call_id: "call_1".to_owned(),
            output: "ok".to_owned(),
            is_error: false,
        }],
    };

    assert!(!ends_with_codex_compaction_summary(&[]));
    assert!(!ends_with_codex_compaction_summary(&[user(
        "fix the loader"
    )]));
    assert!(ends_with_codex_compaction_summary(&[
        user("fix the loader"),
        summary.clone(),
    ]));
    // Context Codex re-injects after the summary is still "nothing happened".
    assert!(ends_with_codex_compaction_summary(&[
        summary.clone(),
        user("<developer_instructions>\nsandbox: workspace-write\n</developer_instructions>"),
    ]));
    assert!(!ends_with_codex_compaction_summary(&[
        summary.clone(),
        assistant,
    ]));
    assert!(!ends_with_codex_compaction_summary(&[
        summary.clone(),
        tool_result,
    ]));
    // A turn resumed after compacting is no new turn; a prompt sent after `/compact` is.
    assert!(crate::session_key::resumes_codex_compacted_turn(&[
        user("fix the loader"),
        summary.clone(),
        user("<developer_instructions>\nsandbox: workspace-write\n</developer_instructions>"),
    ]));
    assert!(!crate::session_key::resumes_codex_compacted_turn(&[
        summary.clone(),
        user("now add a test"),
    ]));
    // A tool result after the summary inside one message also counts as new activity.
    let mut mixed = summary;
    mixed.parts.push(CanonicalPart::ToolResult {
        call_id: "call_2".to_owned(),
        output: "ok".to_owned(),
        is_error: false,
    });
    assert!(!ends_with_codex_compaction_summary(&[mixed]));
}

#[test]
fn request_resend_fingerprint_matches_only_identical_resends() {
    let user = |text: &str| CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(text.to_owned())],
    };
    let history = vec![user("fix the loader"), user("and the tests")];
    let thread = Some("sess:pck:thread-1");
    let model = Some("claude-opus-5-5");
    let fp = request_resend_fingerprint(thread, model, &history);
    assert_eq!(
        fp,
        request_resend_fingerprint(thread, model, &history.clone())
    );
    assert_ne!(
        fp,
        request_resend_fingerprint(Some("sess:pck:thread-2"), model, &history)
    );
    assert_ne!(
        fp,
        request_resend_fingerprint(thread, Some("gpt-5.5"), &history)
    );
    assert_ne!(fp, request_resend_fingerprint(thread, model, &history[..1]));
    let mut edited = history.clone();
    edited[1] = user("and the docs");
    assert_ne!(fp, request_resend_fingerprint(thread, model, &edited));
}

#[test]
fn gateway_bridge_rules_never_inject_persona_identity_sentences() {
    let tool = CanonicalToolSpec {
        name: "Bash".to_owned(),
        description: Some("Run shell command".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json:
                "{\"type\":\"object\",\"properties\":{\"command\":{\"type\":\"string\"}}}"
                    .to_owned(),
        },
    };
    let mut sink = NoopSpillSink;
    let bridged = vec![("Bash".to_owned(), "Bash".to_owned())];
    let (mcp_append, _) = build_session_system_append_for_mcp_with_spill_sink(
        None,
        McpBridgePromptSpec {
            bridged_tools: &bridged,
            virtualized_hubs: &[],
            has_virtualized_dispatch: false,
            has_context_spill_reader: true,
            orchestrator: Some(McpOrchestratorContract::ClaudeCodeRepl { mcp_name: "REPL" }),
        },
        WebToolBridgeConfig::default(),
        "99aa",
        &mut sink,
    );
    let (xml_append, _) = build_session_system_append_with_spill_sink(
        None,
        std::slice::from_ref(&tool),
        WebToolBridgeConfig::default(),
        "99aa",
        &mut sink,
    );
    let codex_rules = crate::provider::build_codex_app_server_bridge_rules(
        &crate::provider::ProviderCapabilities::for_driver(
            crate::provider::ProviderDriverKind::CodexAppServer,
        ),
        None,
        &[],
        false,
    );
    let grok_rules = crate::provider::build_grok_acp_bridge_rules("lg", None, &[], false);
    let grok_bot_rules = crate::provider::build_grok_bot_bridge_rules("lg", None, &[], false);

    for (label, text) in [
        ("mcp_append", mcp_append.as_str()),
        ("xml_append", xml_append.as_str()),
        ("codex_rules", codex_rules.as_str()),
        ("grok_rules", grok_rules.as_str()),
        ("grok_bot_rules", grok_bot_rules.as_str()),
    ] {
        assert!(
            !text.contains("You are ") && !text.contains("The assistant is "),
            "{label} still injects persona identity text: {text}"
        );
    }
}

#[test]
fn dsh_sampled_time_noise_keeps_session_prefix_hash_stable() {
    let make_turn = |clock_msg: &str| {
        vec![
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("hello".to_owned())],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(clock_msg.to_owned())],
            },
        ]
    };
    let t1 = make_turn(
        "Time sampled while preparing turn 1, step 1: 2026-12-02T02:15:16+08:00[Asia/Singapore]\nBrowser time zone for this request: Asia/Singapore.\nElapsed since the preceding model-visible message: 12s.",
    );
    let t2 = make_turn(
        "Time sampled while preparing turn 2, step 1: 2026-12-02T02:19:44+08:00[Asia/Singapore]\nBrowser time zone for this request: Asia/Singapore.\nElapsed since the preceding model-visible message: 4m 28s.",
    );
    let model = ModelId::try_new("claude-opus-5-5").expect("valid model");
    assert_eq!(
        hash_conversation_state(None, &[], WebToolBridgeConfig::default(), &model, &t1),
        hash_conversation_state(None, &[], WebToolBridgeConfig::default(), &model, &t2),
    );
    // Forwarded prompt billing cleaner preserves the sampled-time block verbatim.
    assert!(
        strip_billing_noise("Time sampled while preparing turn 1, step 1: 2026-12-02T02:15:16Z")
            .contains("Time sampled while preparing turn 1")
    );
}
