use super::*;

#[test]
fn scrub_terminal_control_noise_handles_ansi_progress_bars_and_conpty_crlf() {
    let clean = "line one\r\nline two\nplain utf8 中文 🚀";
    assert!(matches!(
        scrub_terminal_control_noise(clean),
        std::borrow::Cow::Borrowed(_)
    ));

    let noisy = "\x1b[32mDownloading\x1b[0m 10%...\r\x1b[2KDownloading 65%...\r\x1b[32mFinished\x1b[0m in 1.2s\r\r\n\x1b]0;term-title\x07ab\x08c trailing\r";
    let scrubbed = scrub_terminal_control_noise(noisy);
    assert_eq!(scrubbed, "Finished in 1.2s\nac trailing");
}

#[test]
fn truncated_tool_output_rescues_buried_root_cause_diagnostics_and_spills_raw_original() {
    let mut sink = MemorySpillSink::new("/tmp/liftgate-spills");
    let mut lines = Vec::new();
    for idx in 1..=300 {
        lines.push(format!(
            "{{\"level\":30,\"msg\":\"info startup trace line {idx} padding {}\"}}",
            "a".repeat(60)
        ));
    }
    lines.push("error[E0308]: mismatched types in crates/app/src/lib.rs:42:9".to_owned());
    lines.push("  expected `Result<Config, AppError>`, found `Option<Config>`".to_owned());
    lines.push("Caused by: invalid downstream schema binding".to_owned());
    for idx in 304..=620 {
        lines.push(format!(
            "compiling unrelated downstream crate step {idx} {}",
            "b".repeat(60)
        ));
    }
    let raw_log = format!("\x1b[31m{}\x1b[0m", lines.join("\n"));

    let msg = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::ToolResult {
            call_id: "call_build".to_owned(),
            output: raw_log.clone(),
            is_error: true,
        }],
    };
    let blocks = render_smart_bounded_active_slice(
        std::slice::from_ref(&msg),
        "1122",
        12_000,
        true,
        &mut sink,
    );
    let rendered = match blocks.first() {
        Some(AcpPromptBlock::Text { text }) => text,
        _ => panic!("expected text block"),
    };
    assert!(rendered.len() <= 12_000);
    assert!(!rendered.contains("\x1b[31m"));
    let (_, after_diag_open) = rendered
        .split_once("[Diagnostics extracted from omitted middle:]\n")
        .expect("expected extracted diagnostics header");
    let (diag_section, _) = after_diag_open
        .split_once("[End extracted diagnostics]")
        .expect("expected extracted diagnostics footer");
    assert!(diag_section.contains("error[E0308]: mismatched types"));
    assert!(diag_section.contains("Caused by: invalid downstream schema binding"));
    assert!(!diag_section.contains("\"level\":30"));

    let expected_spill = format!(
        "/tmp/liftgate-spills/{}",
        format_content_addressed_spill_filename("tool output", raw_log.trim())
    );
    assert_eq!(
        sink.files().get(&expected_spill).map(String::as_str),
        Some(raw_log.trim()),
        "spill store must retain 100% raw un-scrubbed ANSI content"
    );
}

#[test]
fn bridge_rules_forbid_host_plugin_mcp_tools_and_guide_parallel_batching() {
    let tool = CanonicalToolSpec {
        name: "Read".to_owned(),
        description: Some("Read file".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json:
                "{\"type\":\"object\",\"properties\":{\"file_path\":{\"type\":\"string\"}}}"
                    .to_owned(),
        },
    };
    let append = build_session_system_append(
        None,
        std::slice::from_ref(&tool),
        WebToolBridgeConfig::default(),
        "abcd",
    );
    assert!(append.contains("call_mcp_tool"));
    assert!(append.contains("mcp_*"));
    assert!(append.contains("Batch independent read-only searches"));
}

#[test]
fn mcp_system_append_and_tools_delta_are_xml_free_and_nonce_deterministic() {
    let bridged = vec![
        ("exec".to_owned(), "exec".to_owned()),
        ("apply_patch".to_owned(), "apply_patch".to_owned()),
    ];
    let hubs = vec![("ns__github".to_owned(), "github".to_owned(), 42usize)];
    let spec = McpBridgePromptSpec {
        bridged_tools: &bridged,
        virtualized_hubs: &hubs,
        has_virtualized_dispatch: true,
        has_context_spill_reader: false,
        orchestrator: None,
    };
    let (append_a, spill_a) = build_session_system_append_for_mcp_with_spill_sink(
        Some("Caller instructions."),
        spec,
        WebToolBridgeConfig {
            enable_native_web_search: true,
            force_native_web_search: false,
            enable_native_web_fetch: true,
            force_native_web_fetch: false,
        },
        "nonce_alpha_111",
        &mut NoopSpillSink,
    );
    let (append_b, spill_b) = build_session_system_append_for_mcp_with_spill_sink(
        Some("Caller instructions."),
        spec,
        WebToolBridgeConfig {
            enable_native_web_search: true,
            force_native_web_search: false,
            enable_native_web_fetch: true,
            force_native_web_fetch: false,
        },
        "nonce_bravo_999",
        &mut NoopSpillSink,
    );
    assert_eq!(
        append_a, append_b,
        "MCP system prompt must be 100% nonce-free for cross-session prefix cache hits"
    );
    assert_eq!(spill_a, spill_b);
    assert!(!append_a.contains("<agy_tool_call_"));
    assert!(!append_a.contains("<client_tools>"));
    assert!(append_a.contains("mcp_lg_apply_patch"));
    assert!(append_a.contains("built-in URL reader"));
    assert!(!append_a.contains("gateway_web_fetch"));

    let next_tools = vec![CanonicalToolSpec {
        name: "sql_lark".to_owned(),
        description: Some("Lark grammar tool".to_owned()),
        kind: CanonicalToolKind::Custom { format_json: None },
    }];
    let delta = build_mcp_virtualized_tools_delta_xml_with_spill(
        &[],
        &next_tools,
        "nonce_alpha_111",
        &mut NoopSpillSink,
    )
    .expect("non-empty delta");
    assert!(!delta.contains("<agy_tool_call_"));
    assert!(delta.contains("sql_lark"));
}

#[test]
fn omp_eval_codemode_injects_unprefixed_bridge_rule_and_matches_compaction_prompts() {
    assert!(is_compaction_instructions_prompt(
        "You summarize user–AI coding-assistant conversations into structured handoffs."
    ));
    assert!(is_compaction_instructions_prompt(
        "Write a handoff document for another instance of yourself to continue seamlessly."
    ));

    let eval_spec = CanonicalToolSpec {
            name: "eval".to_owned(),
            description: Some("Persistent kernels (`py` / `js`).\n<prelude>await tool.read()</prelude>".to_owned()),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"language":{"type":"string"},"code":{"type":"string"}}}"#.to_owned(),
            },
        };
    assert!(is_omp_eval_orchestrator_tool(&eval_spec));
    assert!(is_code_mode_orchestrator_tool(&eval_spec));

    let bridged = vec![
        ("eval".to_owned(), "eval".to_owned()),
        ("bash".to_owned(), "bash".to_owned()),
        ("edit".to_owned(), "edit".to_owned()),
    ];
    let hubs = vec![("ns__github".to_owned(), "github".to_owned(), 12usize)];
    let mcp_spec = McpBridgePromptSpec {
        bridged_tools: &bridged,
        virtualized_hubs: &hubs,
        has_virtualized_dispatch: true,
        has_context_spill_reader: false,
        orchestrator: Some(McpOrchestratorContract::OmpPolyglotEval {
            mcp_name: "eval",
            elided_subordinate_tools: true,
        }),
    };
    let mut spill = NoopSpillSink;
    let (append, _) = build_session_system_append_for_mcp_with_spill_sink(
        Some("You are Oh My Pi."),
        mcp_spec,
        WebToolBridgeConfig::default(),
        "nonce_omp_test",
        &mut spill,
    );
    assert!(append.contains("Polyglot Code Mode (`mcp_lg_eval`)"));
    assert!(append.contains(
        "call `tool.<name>(args)` and MCP eval globals by their unprefixed client names"
    ));
    assert!(append.contains("folded into `mcp_lg_eval`"));
    assert!(!append.contains(
        "Batch independent read-only searches, reads, or checks as parallel `mcp_lg_*` calls"
    ));

    let empty_desc_eval = CanonicalToolSpec {
        name: "eval".to_owned(),
        description: Some(String::new()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"language":{"type":"string"},"code":{"type":"string"}}}"#.to_owned(),
        },
    };
    let fallback_desc = compact_mcp_tool_description(&empty_desc_eval, 8_000, &mut spill)
        .expect("empty-description OMP eval must synthesize fallback Code Mode docs");
    assert!(fallback_desc.contains("await tool.<name>(args)"));

    let omp_skill_aux = crate::canonical::detect_auxiliary_task(
        None,
        &[CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "Compress into one routing hint of at most 12 words: WHEN to use; WHEN NOT only if it prevents confusion.\n\nSkill: agents".to_owned(),
            )],
        }],
        &[],
        false,
        false,
    );
    assert_eq!(
        omp_skill_aux,
        Some(crate::canonical::AuxiliaryTaskKind::AwayRecapOrSuggestion)
    );
}

#[test]
fn generic_eval_tool_does_not_receive_omp_polyglot_codemode_instructions() {
    let generic_fn_eval = CanonicalToolSpec {
        name: "eval".to_owned(),
        description: Some(
            "Evaluate a mathematical expression and return its numeric value.".to_owned(),
        ),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"expression":{"type":"string"}}}"#
                .to_owned(),
        },
    };
    let generic_custom_eval = CanonicalToolSpec {
        name: "eval".to_owned(),
        description: Some("Evaluate an arithmetic expression.".to_owned()),
        kind: CanonicalToolKind::Custom { format_json: None },
    };
    assert!(!is_omp_eval_orchestrator_tool(&generic_fn_eval));
    assert!(!is_code_mode_orchestrator_tool(&generic_fn_eval));
    assert!(!is_omp_eval_orchestrator_tool(&generic_custom_eval));
    assert!(!is_code_mode_orchestrator_tool(&generic_custom_eval));

    let bridged = vec![
        ("eval".to_owned(), "eval".to_owned()),
        ("read_file".to_owned(), "read_file".to_owned()),
    ];
    let mcp_spec = McpBridgePromptSpec {
        bridged_tools: &bridged,
        virtualized_hubs: &[],
        has_virtualized_dispatch: false,
        has_context_spill_reader: false,
        orchestrator: None,
    };
    let mut spill = NoopSpillSink;
    let (append, _) = build_session_system_append_for_mcp_with_spill_sink(
        Some("You are a helpful math assistant."),
        mcp_spec,
        WebToolBridgeConfig::default(),
        "nonce_generic_eval",
        &mut spill,
    );
    assert!(!append.contains("Polyglot Code Mode"));
    assert!(!append.contains("tool.<name>(args)"));
}

#[test]
fn opencode_execute_contract_preserves_v1_catalog_and_classifies_summary_auxiliary() {
    let v1_catalog_desc = format!(
        "Run a confined orchestration script with access to connected MCP tools.\n\n## Rules\n- Only Code Mode tools listed here or returned by `tools.$codemode.search` and internal runtime tools are available.\n\n## Available tools\n{}",
        "- github.list_prs({ repo: string }): Promise<unknown>\n".repeat(60)
    );
    assert!(v1_catalog_desc.len() > 2_500);
    let v1_exec = CanonicalToolSpec {
        name: "execute".to_owned(),
        description: Some(v1_catalog_desc.clone()),
        kind: CanonicalToolKind::Function {
            parameters_json:
                r#"{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}"#
                    .to_owned(),
        },
    };
    assert!(is_opencode_execute_orchestrator_tool(&v1_exec));
    assert!(!is_opencode_full_code_mode_exec(&v1_exec));
    assert!(is_code_mode_orchestrator_tool(&v1_exec));

    let mut spill = NoopSpillSink;
    let full_kept = compact_mcp_tool_description(&v1_exec, 36_000, &mut spill).expect("kept");
    assert!(!full_kept.contains("omitted"));
    assert_eq!(full_kept.matches("github.list_prs").count(), 60);

    // Unrelated SQL `execute(query)` tool is NOT treated as an OpenCode Code Mode orchestrator.
    let sql_exec = CanonicalToolSpec {
        name: "execute".to_owned(),
        description: Some("Execute parameterized SQL statement.".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json:
                r#"{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}"#
                    .to_owned(),
        },
    };
    assert!(!is_opencode_execute_orchestrator_tool(&sql_exec));
    assert!(!is_code_mode_orchestrator_tool(&sql_exec));

    // Full Code Mode prompt rules steer workspace operations into `mcp_lg_execute`.
    let bridged = vec![
        ("execute".to_owned(), "execute".to_owned()),
        ("subagent".to_owned(), "subagent".to_owned()),
        ("question".to_owned(), "question".to_owned()),
    ];
    let mcp_spec = McpBridgePromptSpec {
        bridged_tools: &bridged,
        virtualized_hubs: &[],
        has_virtualized_dispatch: true,
        has_context_spill_reader: false,
        orchestrator: Some(McpOrchestratorContract::OpenCodeExecute {
            mcp_name: "execute",
            full_code_mode: true,
        }),
    };
    let (append, _) = build_session_system_append_for_mcp_with_spill_sink(
        Some("You are an AI agent running in OpenCode."),
        mcp_spec,
        WebToolBridgeConfig::default(),
        "nonce_oc_exec",
        &mut spill,
    );
    assert!(append.contains("OpenCode Code Mode (`mcp_lg_execute`)"));
    assert!(append.contains("Bun.file"));
    assert!(append.contains("do NOT call `mcp_lg_call_client_tool`"));

    // OpenCode hidden `summary` agent (`conv_len > 2`, empty `client_tools`) routes to auxiliary.
    let multi_turn_msgs = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Fix calc.rs".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::Text("Fixed mul().".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Also run tests".to_owned())],
        },
    ];
    let summary_aux = crate::canonical::detect_auxiliary_task(
        Some(
            "Summarize what was done in this conversation. Write like a pull request description.\n\nRules:\n- 2-3 sentences max",
        ),
        &multi_turn_msgs,
        &[],
        false,
        false,
    );
    assert_eq!(
        summary_aux,
        Some(crate::canonical::AuxiliaryTaskKind::AwayRecapOrSuggestion)
    );
}

#[test]
fn mcp_bridge_rules_support_agy_lazy_call_mcp_tool_and_neutralize_host_prompt_conflicts() {
    let bridged = vec![
        ("exec".to_owned(), "exec".to_owned()),
        ("exec_command".to_owned(), "exec_command".to_owned()),
        ("write_stdin".to_owned(), "write_stdin".to_owned()),
        ("apply_patch".to_owned(), "apply_patch".to_owned()),
        ("update_plan".to_owned(), "update_plan".to_owned()),
    ];
    let mcp_spec = McpBridgePromptSpec {
        bridged_tools: &bridged,
        virtualized_hubs: &[(
            "ns__mcp_resources".to_owned(),
            "mcp_resources".to_owned(),
            3,
        )],
        has_virtualized_dispatch: true,
        has_context_spill_reader: true,
        orchestrator: Some(McpOrchestratorContract::CodexExec {
            mcp_name: "exec",
            has_apply_patch: true,
            has_update_plan: true,
        }),
    };
    let mut spill = NoopSpillSink;
    let (append, _) = build_session_system_append_for_mcp_with_spill_sink(
        Some("Caller instructions."),
        mcp_spec,
        WebToolBridgeConfig::default(),
        "nonce_lazy_agy",
        &mut spill,
    );

    // Dual Eager / Lazy `# lg` invocation contract (`agy 1.5.28+` mounts `# lg` under `Lazy:`).
    assert!(append.contains("\"ServerName\": \"lg\""));
    assert!(append.contains("\"ToolName\": \"<tool>\""));
    assert!(append.contains("never prefix `ToolName` with `mcp_lg_`"));
    assert!(append.contains("never `read_file` `<appDataDir>/mcp/lg/*.json`"));
    assert!(append.contains("every `mcp_lg_<tool>` rule below is invoked via `call_mcp_tool"));
    assert!(append.contains("for any `ServerName` other than `\"lg\"`"));

    // Newly introduced `agy 1.5.28` internal host tools & built-in prompt blocks are neutralized.
    for host_tool in ["update_steps", "list_resources", "read_resource"] {
        assert!(
            append.contains(host_tool),
            "missing host tool ban: {host_tool}"
        );
    }
    assert!(append.contains("~/.gemini/"));
    assert!(append.contains("<slash_commands>"));
    assert!(append.contains("<cli_overrides>"));
    assert!(append.contains("conversation://"));

    // Self-evolution guardrails for Codex Code Mode: bounded slices, build-lock routing, and heredocs.
    assert!(append.contains("s.slice(off, off + 7000)"));
    assert!(append.contains("share a build lock (e.g. `cargo`"));
    assert!(append.contains("<<'EOF'"));
    assert!(!append.contains("use JSON-quoted command strings"));
}

#[test]
fn all_supported_harnesses_synchronize_lazy_mcp_bounded_slices_build_locks_and_heredocs() {
    use crate::harness_prompt::{
        CLAUDE_CODE_DISTILLED_PROMPT, CODEX_DISTILLED_PROMPT, DSH_DISTILLED_PROMPT,
        OMP_DISTILLED_PROMPT, OPENCODE_DISTILLED_PROMPT, PI_DISTILLED_PROMPT,
    };
    use crate::provider::{
        ProviderCapabilities, ProviderDriverKind, build_grok_acp_bridge_rules,
        build_native_api_bridge_rules,
    };
    use crate::session_key::ClaudeFileTools;

    let contracts = [
        McpOrchestratorContract::ClaudeBashFirst {
            bash_mcp_name: "Bash",
            file_tools: ClaudeFileTools {
                grep: true,
                glob: true,
                multi_edit: true,
            },
        },
        McpOrchestratorContract::ClaudeCodeRepl { mcp_name: "REPL" },
        McpOrchestratorContract::OpenCodeExecute {
            mcp_name: "execute",
            full_code_mode: true,
        },
        McpOrchestratorContract::OmpPolyglotEval {
            mcp_name: "eval",
            elided_subordinate_tools: true,
        },
        McpOrchestratorContract::PiCodemode {
            mcp_name: "codemode",
            only_mode: false,
        },
        McpOrchestratorContract::DshRunCode {
            mcp_name: "run_code",
        },
    ];
    let gemini_caps = ProviderCapabilities::for_driver(ProviderDriverKind::GoogleGemini);

    for contract in contracts {
        let acp_rules = orchestrator_contract_rules(contract);
        assert!(
            !acp_rules.contains("invoke native `mcp_lg_"),
            "contract {:?} must not say `invoke native mcp_lg_*` under Lazy MCP: {acp_rules}",
            contract.mode_id()
        );
        assert!(
            acp_rules.contains("<<'EOF'"),
            "contract {:?} missing single-quoted heredoc guidance: {acp_rules}",
            contract.mode_id()
        );
        assert!(
            acp_rules.contains("cargo"),
            "contract {:?} missing lock-sharing build chaining guidance: {acp_rules}",
            contract.mode_id()
        );
        if !matches!(contract, McpOrchestratorContract::ClaudeBashFirst { .. }) {
            assert!(
                acp_rules.contains("s.slice(off, off + 7000)"),
                "contract {:?} missing bounded slice windowing: {acp_rules}",
                contract.mode_id()
            );
        }

        let native_rules = build_native_api_bridge_rules(&gemini_caps, Some(contract), &[], false)
            .expect("native bridge rules");
        assert!(
            native_rules.contains("<<'EOF'") && native_rules.contains("cargo"),
            "native HTTP rules for {:?} out of sync: {native_rules}",
            contract.mode_id()
        );

        let grok_rules = build_grok_acp_bridge_rules("lg", Some(contract), &[], false);
        assert!(
            grok_rules.contains("<= 8 KB") || grok_rules.contains("&&"),
            "grok ACP rules for {:?} out of sync: {grok_rules}",
            contract.mode_id()
        );
    }

    for prompt in [
        CODEX_DISTILLED_PROMPT,
        CLAUDE_CODE_DISTILLED_PROMPT,
        OPENCODE_DISTILLED_PROMPT,
        OMP_DISTILLED_PROMPT,
        PI_DISTILLED_PROMPT,
        DSH_DISTILLED_PROMPT,
    ] {
        assert!(prompt.contains("sidecar://"));
        assert!(prompt.contains("conversation://"));
    }
}
