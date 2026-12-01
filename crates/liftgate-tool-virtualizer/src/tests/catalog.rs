use super::*;

#[test]
fn calibrated_budget_enables_30_tool_direct_passthrough_and_codex_claude_contracts() {
    use liftgate_types::session_key::McpOrchestratorContract;

    let mut spill = NoopSpillSink;

    // 1. Medium 30-tool Codex session (`<= 36` tools, `<= 28 KiB`) stays 100% 1:1 passthrough (`0` hubs)
    let mut medium_codex = vec![
        CanonicalToolSpec {
            name: "exec".to_owned(),
            description: Some("Run JavaScript in Code Mode (`declare const tools`).".to_owned()),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
        fn_tool(
            "wait",
            "Wait on an exec cell.",
            json!({"type": "object", "properties": {"cell_id": {"type": "string"}}, "required": ["cell_id"]}),
        ),
        fn_tool(
            "exec_command",
            "Execute PTY shell command.",
            json!({"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}),
        ),
        CanonicalToolSpec {
            name: "apply_patch".to_owned(),
            description: Some("Apply V4A patch.".to_owned()),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
    ];
    for idx in 0..26 {
        medium_codex.push(fn_tool(
            &format!("mcp__linear__op_{idx:02}"),
            "Medium MCP connector tool.",
            json!({"type": "object", "properties": {"id": {"type": "string"}}}),
        ));
    }
    assert_eq!(medium_codex.len(), 30);

    let codex_cat = partition_tools_for_mcp_session_with_options(
        ProtocolHint::OpenAiResponses,
        &medium_codex,
        McpSessionOptions {
            enable_context_spill_reader: true,
        },
        &mut spill,
    );
    assert_eq!(codex_cat.profile_id, "codex");
    assert!(
        codex_cat.is_passthrough,
        "30-tool session with <= 28 KiB schemas must use 1:1 Direct Passthrough"
    );
    assert!(codex_cat.virtualized_hubs.is_empty());
    assert_eq!(
        codex_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::CodexExec {
            mcp_name: "exec",
            has_apply_patch: true,
            has_update_plan: false,
        })
    );
    assert!(codex_cat.wire_tool_bytes <= VirtualizerBudget::CODEX_AGY_ACP.max_eager_wire_bytes);

    let mut codex_with_plan = medium_codex.clone();
    codex_with_plan.pop();
    codex_with_plan.push(fn_tool(
        "update_plan",
        "Updates the task plan.",
        json!({"type": "object", "properties": {"plan": {"type": "array"}}}),
    ));
    let codex_plan_cat = partition_tools_for_mcp_session_with_options(
        ProtocolHint::OpenAiResponses,
        &codex_with_plan,
        McpSessionOptions {
            enable_context_spill_reader: true,
        },
        &mut spill,
    );
    assert_eq!(
        codex_plan_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::CodexExec {
            mcp_name: "exec",
            has_apply_patch: true,
            has_update_plan: true,
        })
    );

    // An unrelated MCP tool like `mcp__pm__update_plan` inside `exec`'s description must NOT
    // falsely set `has_update_plan = true`, whereas `tools.update_plan` in `code_mode_only` does.
    let mut codex_mcp_substring = medium_codex.clone();
    codex_mcp_substring[0].description =
        Some("Run JS. Nested: await tools.mcp__pm__update_plan({})".to_owned());
    let mcp_sub_cat = partition_tools_for_mcp_session_with_options(
        ProtocolHint::OpenAiResponses,
        &codex_mcp_substring,
        McpSessionOptions::default(),
        &mut spill,
    );
    assert_eq!(
        mcp_sub_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::CodexExec {
            mcp_name: "exec",
            has_apply_patch: true,
            has_update_plan: false,
        })
    );
    let mut codex_code_mode_only = vec![CanonicalToolSpec {
        name: "exec".to_owned(),
        description: Some("Run JS. Nested: await tools.update_plan({ plan: [] })".to_owned()),
        kind: CanonicalToolKind::Custom { format_json: None },
    }];
    codex_code_mode_only.push(fn_tool("wait", "Wait", json!({"type": "object"})));
    let cmo_cat = partition_tools_for_mcp_session_with_options(
        ProtocolHint::OpenAiResponses,
        &codex_code_mode_only,
        McpSessionOptions::default(),
        &mut spill,
    );
    assert_eq!(
        cmo_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::CodexExec {
            mcp_name: "exec",
            has_apply_patch: false,
            has_update_plan: true,
        })
    );

    // 2. Standard Claude Code session (no `REPL`, with `Bash` + 25 built-in/plugin tools = 28 tools)
    //    achieves 1:1 Direct Passthrough AND emits `ClaudeBashFirst { bash_mcp_name: "Bash" }`!
    let mut claude_std = Vec::new();
    for core in [
        "Bash", "Read", "Edit", "Write", "Grep", "Glob", "Agent", "LSP",
    ] {
        claude_std.push(fn_tool(
            core,
            &format!("Claude tool {core}."),
            json!({"type": "object", "properties": {"input": {"type": "string"}}}),
        ));
    }
    for idx in 0..20 {
        claude_std.push(fn_tool(
            &format!("mcp__plugin_git__op_{idx:02}"),
            "Git MCP tool.",
            json!({"type": "object", "properties": {"repo": {"type": "string"}}}),
        ));
    }
    let claude_cat =
        partition_tools_for_mcp_with_hint(ProtocolHint::AnthropicMessages, &claude_std, &mut spill);
    assert_eq!(claude_cat.profile_id, "claude-code");
    assert!(claude_cat.is_passthrough);
    assert_eq!(
        claude_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::ClaudeBashFirst {
            bash_mcp_name: "Bash",
            file_tools: liftgate_types::session_key::ClaudeFileTools {
                grep: true,
                glob: true,
                multi_edit: false,
            },
        })
    );

    // Claude Code 2.1.3xx declares no `Grep`/`Glob`/`MultiEdit`; the contract records that so
    // the bridge rules never name them.
    let claude_2_1_3: Vec<CanonicalToolSpec> = ["Bash", "Read", "Edit", "Write", "Agent"]
        .into_iter()
        .map(|core| {
            fn_tool(
                core,
                &format!("Claude tool {core}."),
                json!({"type": "object", "properties": {"input": {"type": "string"}}}),
            )
        })
        .collect();
    let claude_new_cat = partition_tools_for_mcp_with_hint(
        ProtocolHint::AnthropicMessages,
        &claude_2_1_3,
        &mut spill,
    );
    assert_eq!(
        claude_new_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::ClaudeBashFirst {
            bash_mcp_name: "Bash",
            file_tools: liftgate_types::session_key::ClaudeFileTools::default(),
        })
    );

    // 3. When Claude Code `REPL` IS present (even after `Bash` in declaration order!),
    //    `ClaudeBashFirst` is suppressed and the `REPL` Code Mode contract wins.
    let mut claude_with_repl = claude_std;
    claude_with_repl.push(fn_tool(
        "REPL",
        "Persistent Code Mode REPL.",
        json!({"type": "object", "properties": {"code": {"type": "string"}}}),
    ));
    let claude_repl_cat = partition_tools_for_mcp_with_hint(
        ProtocolHint::AnthropicMessages,
        &claude_with_repl,
        &mut spill,
    );
    assert_eq!(
        claude_repl_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::ClaudeCodeRepl { mcp_name: "REPL" })
    );
}

#[test]
fn describe_explains_tier_wire_tool_and_byte_attribution_for_every_client_tool() {
    let ts_footer = "\n\nexec tool declaration:\n```ts\ndeclare const tools: { gh(args: { id: number }): Promise<unknown>; };\n```";
    let mut tools = vec![
        CanonicalToolSpec {
            name: "exec".to_owned(),
            description: Some(
                "Run JavaScript in Code Mode. globalThis.tools exposes nested tools.".to_owned(),
            ),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
        fn_tool(
            "exec_command",
            "Run a shell command in PTY.",
            json!({"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}),
        ),
        CanonicalToolSpec {
            name: "apply_patch".to_owned(),
            description: Some("Freeform patch grammar.".to_owned()),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
    ];
    for i in 0..50 {
        tools.push(fn_tool(
            &format!("mcp__codex_apps__github._action_{i:02}"),
            &format!("GitHub connector action #{i}.{ts_footer}"),
            json!({"type": "object", "properties": {"pr_number": {"type": "integer"}}, "required": ["pr_number"]}),
        ));
    }

    let cat = partition_tools_for_mcp(&tools, &mut NoopSpillSink);
    assert!(!cat.is_passthrough, "53 tools must virtualize");
    let described = cat.routing_table.describe(&cat);

    assert_eq!(described.tools.len(), tools.len());
    assert_eq!(described.search_index_entries, tools.len());
    assert_eq!(described.wire_tools.len(), cat.wire_tools.len());
    let by_name = |name: &str| {
        described
            .tools
            .iter()
            .find(|t| t.client_name == name)
            .unwrap_or_else(|| panic!("missing `{name}`"))
    };

    let exec = by_name("exec");
    assert_eq!(exec.tier, CatalogToolTier::Orchestrator);
    assert_eq!(exec.wire_name.as_deref(), Some("exec"));
    assert_eq!(exec.client_kind, "custom");
    assert!(exec.wire_bytes > 0 && exec.wire_description.is_some());

    let shell = by_name("exec_command");
    assert_eq!(shell.tier, CatalogToolTier::Direct);
    assert!(
        shell
            .wire_schema
            .as_deref()
            .is_some_and(|s| s.contains("cmd"))
    );

    let action = by_name("mcp__codex_apps__github._action_07");
    assert_eq!(action.tier, CatalogToolTier::NamespaceHubAction);
    assert_eq!(action.wire_name.as_deref(), Some("ns__github"));
    assert!(action.wire_description.is_none());
    assert!(
        action
            .ts_signature
            .as_deref()
            .is_some_and(|ts| ts.contains("declare const tools")),
        "Codex TypeScript declarations stay in the 0-RTT search index"
    );
    assert!(action.client_bytes > action.wire_bytes);

    let hub = described
        .wire_tools
        .iter()
        .find(|w| w.wire_name == "ns__github")
        .expect("github hub");
    assert_eq!(hub.role, CatalogWireRole::NamespaceHub);
    assert_eq!(hub.folded_actions.len(), 50);
    let per_action: usize = described
        .tools
        .iter()
        .filter(|t| t.wire_name.as_deref() == Some("ns__github"))
        .map(|t| t.wire_bytes)
        .sum();
    assert!(per_action <= hub.bytes && per_action + 50 >= hub.bytes);

    for gateway in [SEARCH_CLIENT_TOOLS_MCP_NAME, CALL_CLIENT_TOOL_MCP_NAME] {
        let wire = described
            .wire_tools
            .iter()
            .find(|w| w.wire_name == gateway)
            .expect("gateway tool mounted");
        assert_eq!(wire.role, CatalogWireRole::Gateway);
    }
    let wire_total: usize = described.wire_tools.iter().map(|w| w.bytes).sum();
    assert_eq!(wire_total, cat.wire_tool_bytes);
    assert!(described.client_tools_bytes > wire_total);
}

#[test]
fn describe_attributes_omp_folded_tools_to_the_eval_orchestrator() {
    let mut tools = vec![
        fn_tool(
            "eval",
            "Run persistent Python (`py`) or JavaScript (`js`) cells; top-level state persists.\n<prelude>\nawait tool.read({ path: 'src/lib.rs' });\n</prelude>",
            json!({
                "type": "object",
                "properties": {
                    "language": { "type": "string", "enum": ["py", "js"] },
                    "code": { "type": "string" }
                },
                "required": ["language", "code"]
            }),
        ),
        fn_tool(
            "wait",
            "Wait for background jobs",
            json!({ "type": "object", "properties": { "jobs": { "type": "array" } } }),
        ),
    ];
    for name in ["read", "bash", "grep", "glob", "write", "task"] {
        tools.push(fn_tool(
            name,
            &format!("OMP built-in {name} tool"),
            json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        ));
    }
    let cat = partition_tools_for_mcp_with_hint(
        ProtocolHint::OpenAiResponses,
        &tools,
        &mut NoopSpillSink,
    );
    let described = cat.routing_table.describe(&cat);

    let read = described
        .tools
        .iter()
        .find(|t| t.client_name == "read")
        .expect("read");
    assert_eq!(read.tier, CatalogToolTier::FoldedIntoOrchestrator);
    assert_eq!(read.wire_name.as_deref(), Some("eval"));
    assert_eq!(read.wire_bytes, 0);

    let eval = described
        .wire_tools
        .iter()
        .find(|w| w.wire_name == "eval")
        .expect("eval mounted");
    assert_eq!(eval.role, CatalogWireRole::Orchestrator);
    assert!(eval.folded_actions.iter().any(|a| a == "read"));
    assert!(eval.folded_actions.iter().any(|a| a == "bash"));
    let wait = described
        .wire_tools
        .iter()
        .find(|w| w.wire_name == "wait")
        .expect("wait mounted");
    assert!(
        wait.folded_actions.is_empty(),
        "the wait barrier is not the script orchestrator"
    );
}

#[test]
fn native_api_mode_keeps_medium_toolsets_pure_and_virtualizes_massive_suites_without_mcp_prefix() {
    let mut small = vec![
        fn_tool(
            "exec_command",
            "Run shell",
            json!({"type":"object","properties":{"cmd":{"type":"string"}},"required":["cmd"]}),
        ),
        fn_tool(
            "apply_patch",
            "Patch files",
            json!({"type":"object","properties":{"patch":{"type":"string"}},"required":["patch"]}),
        ),
    ];
    for idx in 0..10 {
        small.push(fn_tool(
            &format!("github__action_{idx}"),
            "GitHub tool",
            json!({"type":"object","properties":{"id":{"type":"number"}}}),
        ));
    }
    let cat_small = crate::partition_tools_for_native_api(
        ProtocolHint::OpenAiResponses,
        &small,
        None,
        &mut NoopSpillSink,
    );
    assert!(cat_small.is_passthrough);
    assert!(!cat_small.has_virtualized_dispatch);
    assert_eq!(cat_small.wire_tools.len(), small.len());

    let mut massive = small;
    for idx in 0..85 {
        massive.push(fn_tool(
            &format!("slack__op_{idx}"),
            "Slack enterprise connector action with schema payload",
            json!({"type":"object","properties":{"channel":{"type":"string"},"text":{"type":"string"}},"required":["channel"]}),
        ));
    }
    let cat_massive = crate::partition_tools_for_native_api(
        ProtocolHint::OpenAiResponses,
        &massive,
        None,
        &mut NoopSpillSink,
    );
    assert!(!cat_massive.is_passthrough);
    assert!(cat_massive.has_virtualized_dispatch);
    assert!(
        cat_massive
            .wire_tools
            .iter()
            .any(|t| t.name == "search_client_tools")
    );
    assert!(cat_massive.wire_tools.iter().any(|t| t.name == "ns__slack"));

    let search_dec = cat_massive.routing_table.resolve_call(
        "search_client_tools",
        &serde_json::json!({"namespace": "slack", "query": "op_42"}),
        &massive,
    );
    match search_dec {
        VirtualizedCallDecision::LocalReply { text, is_error, .. } => {
            assert!(!is_error);
            assert!(text.contains("`ns__slack`"));
            assert!(
                !text.contains("mcp_lg_"),
                "native API mode must never emit mcp_lg_ prefix: {text}"
            );
        }
        other => panic!("expected LocalReply, got {other:?}"),
    }
}

#[test]
fn codex_exec_strips_undeclared_tool_summary_and_heals_shell_interpolations() {
    let tools = vec![
        CanonicalToolSpec {
            name: "exec".to_owned(),
            description: Some(
                "Run JavaScript code to orchestrate/compose tool calls on global `tools`"
                    .to_owned(),
            ),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
        fn_tool(
            "update_plan",
            "Updates the task plan.",
            json!({
                "type": "object",
                "properties": {
                    "explanation": { "type": "string" },
                    "plan": { "type": "array" }
                },
                "required": ["plan"]
            }),
        ),
        fn_tool(
            "exec_command",
            "Runs a command in a PTY.",
            json!({
                "type": "object",
                "properties": { "cmd": { "type": "string" }, "workdir": { "type": "string" } },
                "required": ["cmd"]
            }),
        ),
    ];
    let catalog = partition_tools_for_mcp(&tools, &mut NoopSpillSink);
    let decision = catalog.routing_table.resolve_call(
        "exec",
        &json!({
            "code": "await tools.update_plan({ toolSummary: \"Init\", plan: [] });\nconst r = await tools.exec_command({ cmd: `for i in 1 2; do echo \"${i} ${v:-0}\"; done` });\n",
            "toolSummary": "Run checks"
        }),
        &tools,
    );
    match decision {
        VirtualizedCallDecision::ForwardToClient {
            arguments,
            is_custom,
            ..
        } => {
            assert!(is_custom);
            assert!(arguments.contains("__lgToolSummaryProxy"));
            assert!(arguments.contains("${i} \\${v:-0}"));
        }
        other => panic!("expected ForwardToClient, got {other:?}"),
    }
}

#[test]
fn pi_and_dsh_route_their_own_tool_contracts() -> Result<(), Box<dyn std::error::Error>> {
    let pi_tools = [
        fn_tool(
            "codemode",
            "QuickJS Code Mode",
            json!({
                "type":"object", "properties":{"code":{"type":"string"}}, "required":["code"]
            }),
        ),
        fn_tool(
            "edit",
            "Edit file",
            json!({
                "type":"object","properties":{"path":{"type":"string"},"edits":{"type":"array"}},
                "required":["path","edits"]
            }),
        ),
    ];
    let pi = partition_tools_for_mcp(&pi_tools, &mut NoopSpillSink);
    assert_eq!(pi.profile_id, "pi");
    let VirtualizedCallDecision::ForwardToClient { arguments, .. } = pi.routing_table.resolve_call(
        "codemode",
        &json!({"code": "// @options: {}\ntext(btoa('ok'));"}),
        &pi_tools,
    ) else {
        return Err("Pi should route the codemode call".into());
    };
    let payload: Value = serde_json::from_str(&arguments)?;
    assert!(
        payload
            .get("code")
            .and_then(Value::as_str)
            .is_some_and(|code| code.starts_with("// @options: {}\nglobalThis.btoa"))
    );
    assert!(matches!(
        pi.routing_table.resolve_call(
            "edit",
            &json!({"path":"example.txt","edits":[{"oldText":"a","newText":"b"}]}),
            &pi_tools,
        ),
        VirtualizedCallDecision::ForwardToClient {
            patch_repaired: false,
            ..
        }
    ));

    let dsh_tools = [
        fn_tool(
            "run_code",
            "Execute a TypeScript program against the available tools.",
            json!({
                "type":"object","properties":{"code":{"type":"string"},"description":{"type":"string"}},
                "required":["code","description"]
            }),
        ),
        fn_tool(
            "apply_patch",
            "Apply V4A patch",
            json!({
                "type":"object","properties":{"input":{"type":"string"}},"required":["input"]
            }),
        ),
    ];
    let dsh = partition_tools_for_mcp(&dsh_tools, &mut NoopSpillSink);
    assert_eq!(dsh.profile_id, "dsh");
    let source = "const values: string[] = [btoa('x')]; inspect(values);";
    let VirtualizedCallDecision::ForwardToClient { arguments, .. } =
        dsh.routing_table.resolve_call(
            "run_code",
            &json!({"code":source,"description":"Inspect a list"}),
            &dsh_tools,
        )
    else {
        return Err("DSH should route the PTC call".into());
    };
    let payload: Value = serde_json::from_str(&arguments)?;
    assert_eq!(payload.get("code").and_then(Value::as_str), Some(source));
    assert!(matches!(
        dsh.routing_table.resolve_call(
            "apply_patch",
            &json!({"input":"*** Begin Patch\n*** Add File: hello.txt\n+hi\n"}),
            &dsh_tools,
        ),
        VirtualizedCallDecision::ForwardToClient {
            patch_repaired: true,
            ..
        }
    ));
    assert!(matches!(
        dsh.routing_table
            .resolve_call("apply_patch", &json!({"input":"not a patch"}), &dsh_tools,),
        VirtualizedCallDecision::LocalReply { is_error: true, .. }
    ));

    // Missing `description` on DSH `run_code` backfills from `toolSummary`, strips `toolSummary`,
    // and normalizes fenced/prefixed TypeScript in 0-RTT.
    let VirtualizedCallDecision::ForwardToClient {
        arguments: healed_dsh_args,
        ..
    } = dsh.routing_table.resolve_call(
        "mcp_lg_run_code",
        &json!({
            "code": "```ts\nreturn await tools.mcp_lg_bash({ description: 'Check pwd', command: 'pwd' });\n```",
            "toolSummary": "Check current directory"
        }),
        &dsh_tools,
    )
    else {
        return Err("DSH run_code should backfill description from toolSummary".into());
    };
    let healed_payload: Value = serde_json::from_str(&healed_dsh_args)?;
    assert_eq!(
        healed_payload.get("description").and_then(Value::as_str),
        Some("Check current directory")
    );
    assert!(healed_payload.get("toolSummary").is_none());
    assert_eq!(
        healed_payload.get("code").and_then(Value::as_str),
        Some("return await tools.bash({ description: 'Check pwd', command: 'pwd' });")
    );

    // Domain tools whose `description` is payload content (e.g. `TaskCreate`) must NEVER have an
    // empty or omitted `description` overwritten/backfilled from `toolSummary`.
    let task_tools = vec![fn_tool(
        "TaskCreate",
        "Create a tracked task item.",
        json!({
            "type": "object",
            "properties": {
                "subject": { "type": "string" },
                "description": { "type": "string" }
            },
            "required": ["subject", "description"]
        }),
    )];
    let task_cat = partition_tools_for_mcp(&task_tools, &mut NoopSpillSink);
    let VirtualizedCallDecision::ForwardToClient {
        arguments: empty_desc_args,
        ..
    } = task_cat.routing_table.resolve_call(
        "TaskCreate",
        &json!({"subject": "Audit", "description": "", "toolSummary": "Create audit task"}),
        &task_tools,
    )
    else {
        return Err("TaskCreate with explicit empty description must pass".into());
    };
    let empty_desc_val: Value = serde_json::from_str(&empty_desc_args)?;
    assert_eq!(
        empty_desc_val.get("description").and_then(Value::as_str),
        Some("")
    );
    assert!(matches!(
        task_cat.routing_table.resolve_call(
            "TaskCreate",
            &json!({"subject": "Audit", "toolSummary": "Create audit task"}),
            &task_tools,
        ),
        VirtualizedCallDecision::LocalReply { is_error: true, .. }
    ));
    Ok(())
}
