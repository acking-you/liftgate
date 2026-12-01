use super::*;

#[test]
fn omp_default_16_builtin_tools_elide_subordinates_into_eval_with_full_prelude() {
    let mut spill = NoopSpillSink;
    let eval_prelude = format!(
        "Run persistent Python (`py`) or JavaScript (`js`) cells; top-level state persists.\n<prelude>\nawait tool.read({{ path: 'src/lib.rs' }});\n</prelude>\n<browser>\n{}</browser>",
        "page.goto('https://example.com');\n".repeat(320)
    );
    assert!(eval_prelude.len() > 10_000);

    let mut tools = vec![
        fn_tool(
            "eval",
            &eval_prelude,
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
        fn_tool(
            "edit",
            "Edit files in place using hashline envelopes (`*** Begin Patch` + `[path#TAG]`).",
            json!({
                "type": "object",
                "properties": { "input": { "type": "string" } },
                "required": ["input"]
            }),
        ),
    ];
    for name in [
        "read",
        "write",
        "bash",
        "grep",
        "glob",
        "find",
        "task",
        "todo",
        "ask",
        "web_search",
        "lsp",
        "ast_edit",
        "debug",
    ] {
        tools.push(fn_tool(
            name,
            &format!("OMP built-in {name} tool"),
            json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        ));
    }
    assert_eq!(tools.len(), 16);

    assert_eq!(
        detect_harness(ProtocolHint::OpenAiResponses, &tools),
        DetectedHarness::Omp
    );
    let cat = partition_tools_for_mcp_with_hint(ProtocolHint::OpenAiResponses, &tools, &mut spill);
    assert!(
        cat.virtualized_hubs.is_empty(),
        "16 default omp tools must bypass hub folding"
    );
    let bridged_names: Vec<&str> = cat.bridged_pairs.iter().map(|(c, _)| c.as_str()).collect();
    assert_eq!(
        bridged_names,
        vec!["eval", "wait", "edit", "write", "task", "ask", "ast_edit"],
        "when OMP `eval` Code Mode is active, only orchestrators and direct mutation/interactive tools mount top-level"
    );
    let wire_eval = cat
        .wire_tools
        .iter()
        .find(|t| t.name == "eval")
        .expect("eval mounted 1:1");
    let wire_eval_desc = wire_eval.description.as_deref().unwrap_or_default();
    assert!(
        wire_eval_desc.starts_with(eval_prelude.trim()),
        "64 KiB orchestrator budget must preserve <prelude> and <browser> docs intact"
    );
    assert!(
        wire_eval_desc.contains("<eval_session_tools>")
            && wire_eval_desc.contains("`tool.read`")
            && wire_eval_desc.contains("`tool.bash`")
            && wire_eval_desc.contains("`tool.grep`"),
        "wire eval description must append folded session tool signatures"
    );
    let search_out = cat.routing_table.resolve_call(
        "search_client_tools",
        &json!({ "names": ["grep"] }),
        &tools,
    );
    match search_out {
        VirtualizedCallDecision::LocalReply { text, is_error, .. } => {
            assert!(!is_error);
            assert!(
                text.contains("`mcp_lg_eval` cell via `await tool.grep({ ... })`"),
                "search_client_tools must guide folded tools into `mcp_lg_eval`, got:\n{text}"
            );
        }
        other => panic!("expected LocalReply from search_client_tools, got {other:?}"),
    }
}

#[test]
fn omp_large_toolset_virtualizes_mcp_and_memory_while_preserving_hashline_edit() {
    let mut spill = NoopSpillSink;
    let mut tools = vec![
        fn_tool(
            "eval",
            "Persistent kernels (`py` / `js`); call `await tool.bash(...)`.\n<prelude>helpers</prelude>",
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
            json!({"type": "object"}),
        ),
        fn_tool("bash", "Execute shell commands", json!({"type": "object"})),
        fn_tool(
            "read",
            "Read files and omp:// URLs",
            json!({"type": "object"}),
        ),
        fn_tool("write", "Write files", json!({"type": "object"})),
        fn_tool(
            "edit",
            "Hashline edit (`*** Begin Patch` + `[path#TAG]` + `PUT`)",
            json!({
                "type": "object",
                "properties": { "input": { "type": "string" } },
                "required": ["input"]
            }),
        ),
        fn_tool(
            "apply_patch",
            "OpenAI V4A `*** Begin Patch` / `*** Update File:` patch tool",
            json!({
                "type": "object",
                "properties": { "input": { "type": "string" } },
                "required": ["input"]
            }),
        ),
        fn_tool("grep", "Regex search", json!({"type": "object"})),
        fn_tool("glob", "Glob search", json!({"type": "object"})),
        fn_tool("task", "Subagents", json!({"type": "object"})),
        fn_tool("lsp", "LSP intelligence", json!({"type": "object"})),
        fn_tool("todo", "Todo tracker", json!({"type": "object"})),
        fn_tool("ask", "Ask user", json!({"type": "object"})),
    ];
    for mem in ["retain", "recall", "reflect", "memory_edit", "learn"] {
        tools.push(fn_tool(
            mem,
            "Long-term memory op",
            json!({"type": "object"}),
        ));
    }
    for st in ["checkpoint", "rewind", "context_notes", "new_context"] {
        tools.push(fn_tool(st, "Session state op", json!({"type": "object"})));
    }
    for irc in ["irc_send", "irc_join", "irc_history"] {
        tools.push(fn_tool(irc, "IRC collab op", json!({"type": "object"})));
    }
    for idx in 0..20 {
        tools.push(fn_tool(
            &format!("mcp__github_issue_op_{idx:02}"),
            "GitHub MCP op",
            json!({
                "type": "object",
                "properties": { "repo": { "type": "string" } },
                "required": ["repo"]
            }),
        ));
        tools.push(fn_tool(
            &format!("mcp__google_drive_file_op_{idx:02}"),
            "Google Drive MCP op",
            json!({
                "type": "object",
                "properties": { "fileId": { "type": "string" } },
                "required": ["fileId"]
            }),
        ));
    }

    let cat = partition_tools_for_mcp_with_hint(ProtocolHint::OpenAiResponses, &tools, &mut spill);
    assert!(cat.has_virtualized_dispatch);
    assert!(cat.wire_tools.len() <= VirtualizerBudget::OMP_AGY_ACP.max_eager_tools);

    let wire_names: Vec<&str> = cat.wire_tools.iter().map(|t| t.name.as_str()).collect();
    for direct in [
        "eval",
        "wait",
        "edit",
        "apply_patch",
        "write",
        "task",
        "ask",
    ] {
        assert!(
            wire_names.contains(&direct),
            "expected `{direct}` to remain Tier 0/1 Direct Eager, got {wire_names:?}"
        );
    }
    for elided in ["bash", "read", "grep", "glob", "lsp", "todo"] {
        assert!(
            !wire_names.contains(&elided),
            "expected `{elided}` to be folded into `eval` when OMP Code Mode is active, got {wire_names:?}"
        );
    }
    let eval_wire = cat
        .wire_tools
        .iter()
        .find(|t| t.name == "eval")
        .expect("eval wire tool");
    let eval_desc = eval_wire.description.as_deref().unwrap_or_default();
    assert!(
        eval_desc.contains("<eval_session_tools>")
            && eval_desc.contains("`tool.read`")
            && eval_desc.contains("`tool.bash`"),
        "eval wire description must summarize folded session tools:\n{eval_desc}"
    );
    for hub in [
        "ns__memory",
        "ns__session_state",
        "ns__irc",
        "ns__github",
        "ns__google_drive",
    ] {
        assert!(
            wire_names.contains(&hub),
            "expected hub `{hub}` in wire_tools, got {wire_names:?}"
        );
    }

    // 1. Hashline `edit` MUST pass through untouched without V4A preflight rejection!
    let hashline_payload =
        "*** Begin Patch\n[src/main.rs#A1B2]\nPUT 12.=14:\n    println!(\"ok\");\n*** End Patch";
    assert_eq!(
        cat.routing_table.resolve_call(
            "edit",
            &json!({ "input": hashline_payload, "toolSummary": "Edit main.rs" }),
            &tools,
        ),
        VirtualizedCallDecision::ForwardToClient {
            client_name: "edit".to_owned(),
            arguments: json!({ "input": hashline_payload }).to_string(),
            is_custom: false,
            patch_repaired: false,
        }
    );

    // 2. Custom Lark-grammar `edit` also unwraps `{ input }` verbatim without V4A rejection!
    let custom_edit_tools = vec![
        tools[0].clone(),
        CanonicalToolSpec {
            name: "edit".to_owned(),
            description: Some("Custom Lark hashline grammar".to_owned()),
            kind: CanonicalToolKind::Custom {
                format_json: Some(r#"{"type":"grammar","syntax":"lark"}"#.to_owned()),
            },
        },
    ];
    let custom_cat =
        partition_tools_for_harness(DetectedHarness::Omp, &custom_edit_tools, &mut spill);
    assert_eq!(
        custom_cat.routing_table.resolve_call(
            "edit",
            &json!({ "input": hashline_payload }),
            &custom_edit_tools,
        ),
        VirtualizedCallDecision::ForwardToClient {
            client_name: "edit".to_owned(),
            arguments: hashline_payload.to_owned(),
            is_custom: true,
            patch_repaired: false,
        }
    );

    // 3. `apply_patch` (`input` field) DOES heal V4A duplicate file sections & reject bad hunks!
    let bad_v4a =
        "*** Begin Patch\n*** Update File: src/lib.rs\n@@\nbad_unprefixed_line\n*** End Patch";
    assert!(matches!(
        cat.routing_table
            .resolve_call("apply_patch", &json!({ "input": bad_v4a }), &tools),
        VirtualizedCallDecision::LocalReply {
            is_error: true,
            kind: LocalReplyKind::PreflightError,
            ..
        }
    ));

    // 4. Two-segment single-underscore MCP server (`mcp__google_drive_file_op_03`) routes cleanly!
    assert_eq!(
        cat.routing_table.resolve_call(
            "ns__google_drive",
            &json!({
                "action": "file_op_03",
                "args": { "fileId": "doc-77" }
            }),
            &tools,
        ),
        VirtualizedCallDecision::ForwardToClient {
            client_name: "mcp__google_drive_file_op_03".to_owned(),
            arguments: json!({ "fileId": "doc-77" }).to_string(),
            is_custom: false,
            patch_repaired: false,
        }
    );
    assert_eq!(
        cat.orchestrator_contract(),
        Some(
            liftgate_types::session_key::McpOrchestratorContract::OmpPolyglotEval {
                mcp_name: "eval",
                elided_subordinate_tools: true,
            }
        )
    );

    // 5. When `eval` is disabled (`lg omp --no-code-mode`), subordinate tools remain direct
    //    1:1 Eager MCP tools and OMP detection still succeeds even with empty descriptions!
    let no_code_mode_tools = vec![
        fn_tool(
            "bash",
            "",
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "pty": { "type": "boolean" },
                    "ready": { "type": "object" }
                },
                "required": ["command"]
            }),
        ),
        fn_tool(
            "read",
            "",
            json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        ),
        fn_tool(
            "grep",
            "",
            json!({ "type": "object", "properties": { "pattern": { "type": "string" } } }),
        ),
        fn_tool(
            "glob",
            "",
            json!({ "type": "object", "properties": { "pattern": { "type": "string" } } }),
        ),
        fn_tool(
            "lsp",
            "",
            json!({ "type": "object", "properties": { "action": { "type": "string" } } }),
        ),
        fn_tool(
            "todo",
            "",
            json!({
                "type": "object",
                "properties": { "op": { "type": "string" }, "items": { "type": "array" } }
            }),
        ),
    ];
    assert_eq!(
        detect_harness(ProtocolHint::OpenAiResponses, &no_code_mode_tools),
        DetectedHarness::Omp
    );
    let no_cm_cat = partition_tools_for_mcp_with_hint(
        ProtocolHint::OpenAiResponses,
        &no_code_mode_tools,
        &mut spill,
    );
    let no_cm_names: Vec<&str> = no_cm_cat
        .wire_tools
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    for direct in ["bash", "read", "grep", "glob", "lsp", "todo"] {
        assert!(
            no_cm_names.contains(&direct),
            "expected `{direct}` to stay direct when `eval` is disabled, got {no_cm_names:?}"
        );
    }
    assert_eq!(no_cm_cat.orchestrator_contract(), None);
}

#[test]
fn codex_with_single_underscore_mcp_integrations_stays_codex_and_generic_eval_has_no_omp_contract()
{
    let mut spill = NoopSpillSink;
    let mut tools = vec![
        fn_tool(
            "exec_command",
            "Run a shell command in a PTY",
            json!({ "type": "object", "properties": { "cmd": { "type": "string" } } }),
        ),
        fn_tool(
            "write_stdin",
            "Write bytes to an existing PTY session",
            json!({ "type": "object", "properties": { "session_id": { "type": "integer" } } }),
        ),
        fn_tool(
            "eval",
            "Evaluate a simple math expression",
            json!({ "type": "object", "properties": { "expression": { "type": "string" } } }),
        ),
    ];
    for op in [
        "issue_list",
        "issue_get",
        "issue_create",
        "issue_update",
        "issue_close",
        "pr_list",
    ] {
        tools.push(fn_tool(
            &format!("mcp__github_{op}"),
            &format!("GitHub MCP {op}"),
            json!({ "type": "object", "properties": { "repo": { "type": "string" } } }),
        ));
    }

    assert_eq!(
        detect_harness(ProtocolHint::OpenAiResponses, &tools),
        DetectedHarness::Codex,
        "single-underscore MCP integrations must never flip a Codex session into OMP"
    );
    let cat = partition_tools_for_mcp_with_hint(ProtocolHint::OpenAiResponses, &tools, &mut spill);
    assert_eq!(cat.profile_id, "codex");
    assert_eq!(
        cat.orchestrator_contract(),
        None,
        "generic `eval(expression)` must not emit an OMP polyglot eval prompt contract"
    );
}

#[test]
fn opencode_profile_emits_full_and_partial_execute_orchestrator_contracts() {
    use liftgate_types::session_key::McpOrchestratorContract;

    let mut spill = NoopSpillSink;

    // 1. OpenCode v2 `full_codemode` (`question`, `skill`, `subagent`, `execute` with `timeout` & `background`)
    let full_tools = vec![
        fn_tool(
            "question",
            "Ask user questions",
            json!({ "type": "object", "properties": { "questions": { "type": "array" } } }),
        ),
        fn_tool(
            "skill",
            "Load skill",
            json!({ "type": "object", "properties": { "id": { "type": "string" } } }),
        ),
        fn_tool(
            "subagent",
            "Spawn child subagent",
            json!({ "type": "object", "properties": { "prompt": { "type": "string" } } }),
        ),
        fn_tool(
            "execute",
            "Run JavaScript in a confined Code Mode runtime to work with files and data (`Bun.file`, `Bun.write`, `Bun.Glob`).",
            json!({
                "type": "object",
                "properties": {
                    "code": { "type": "string" },
                    "timeout": { "type": "integer" },
                    "background": { "type": "boolean" }
                },
                "required": ["code"]
            }),
        ),
    ];
    assert_eq!(
        detect_harness(ProtocolHint::AnthropicMessages, &full_tools),
        DetectedHarness::OpenCode
    );
    let full_cat =
        partition_tools_for_mcp_with_hint(ProtocolHint::AnthropicMessages, &full_tools, &mut spill);
    assert_eq!(full_cat.profile_id, "opencode");
    assert_eq!(
        full_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::OpenCodeExecute {
            mcp_name: "execute",
            full_code_mode: true,
        })
    );

    // 2. Partial / MCP-only Code Mode (`execute` with `{ code }` alongside direct `shell` & `read`)
    let partial_tools = vec![
        fn_tool(
            "shell",
            "Run shell command",
            json!({ "type": "object", "properties": { "command": { "type": "string" } } }),
        ),
        fn_tool(
            "read",
            "Read file",
            json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        ),
        fn_tool(
            "execute",
            "Run JavaScript in a confined Code Mode runtime to script tool calls.",
            json!({
                "type": "object",
                "properties": { "code": { "type": "string" } },
                "required": ["code"]
            }),
        ),
    ];
    let partial_cat = partition_tools_for_mcp_with_hint(
        ProtocolHint::AnthropicMessages,
        &partial_tools,
        &mut spill,
    );
    assert_eq!(
        partial_cat.orchestrator_contract(),
        Some(McpOrchestratorContract::OpenCodeExecute {
            mcp_name: "execute",
            full_code_mode: false,
        })
    );
}

#[test]
fn omp_eval_typed_signatures_intent_backfill_direct_preflight_and_spill_reader() {
    let mut spill = NoopSpillSink;
    let tools = vec![
        fn_tool(
            "eval",
            "Persistent kernels (`py` / `js`); call `await tool.read(...)`.\n<prelude>helpers</prelude>",
            json!({
                "type": "object",
                "properties": {
                    "i": { "type": "string" },
                    "language": { "type": "string", "enum": ["py", "js"] },
                    "code": { "type": "string" }
                },
                "required": ["i", "language", "code"]
            }),
        ),
        fn_tool(
            "edit",
            "Hashline edit (`[FILENAME#TAG]`).\nexec tool declaration:\n```ts\ndeclare function edit(args: { i: string; path: string; edits: EditOp[] }): Promise<string>;\n```",
            json!({
                "type": "object",
                "properties": {
                    "i": { "type": "string" },
                    "path": { "type": "string" },
                    "edits": { "type": "array", "items": { "type": "object" } },
                    "rename": { "type": ["string", "null"] }
                },
                "required": ["i", "path", "edits", "rename"]
            }),
        ),
        fn_tool(
            "todo",
            "Manage structured task list",
            json!({
                "type": "object",
                "properties": {
                    "i": { "type": "string" },
                    "op": { "type": "string", "enum": ["write", "update", "list"] },
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                            },
                            "required": ["content"]
                        }
                    }
                },
                "required": ["i", "op"]
            }),
        ),
        fn_tool(
            "read",
            "Read file with hashline tags",
            json!({
                "type": "object",
                "properties": {
                    "i": { "type": "string" },
                    "path": { "type": "string" },
                    "limit": { "type": "integer" }
                },
                "required": ["i", "path"]
            }),
        ),
    ];

    let cat = partition_tools_for_mcp_session_with_options(
        ProtocolHint::OpenAiResponses,
        &tools,
        McpSessionOptions {
            enable_context_spill_reader: true,
        },
        &mut spill,
    );
    assert_eq!(cat.profile_id, "omp");
    assert!(cat.has_context_spill_reader);
    assert!(
        cat.wire_tools
            .iter()
            .any(|w| w.name == READ_CONTEXT_SPILL_MCP_NAME)
    );

    // 1. `<eval_session_tools>` includes compact TypeScript types & union enums for folded `todo` and `read`
    let eval_desc = cat
        .wire_tools
        .iter()
        .find(|w| w.name == "eval")
        .and_then(|w| w.description.as_deref())
        .unwrap_or_default();
    assert!(
        eval_desc.contains("`tool.todo`({ i: string, op: \"write\" | \"update\" | \"list\"")
            && eval_desc.contains("items?: { content: string, status?: \"pending\" | \"in_progress\" | \"completed\" }[]"),
        "folded todo signature must render TypeScript types and enums:\n{eval_desc}"
    );
    assert!(
        eval_desc.contains("`tool.read`({ i: string, path: string, limit?: number })"),
        "folded read signature must render TypeScript types:\n{eval_desc}"
    );

    // 2. Direct bridged `edit` auto-backfills `"i"` from `"toolSummary"`, strips `"toolSummary"`,
    //    and permits omitted/null OpenAI-strict nullable `rename: ["string", "null"]`!
    match cat.routing_table.resolve_call(
        "edit",
        &json!({
            "path": "src/main.rs",
            "edits": [{ "op": "put", "loc": "1.=1", "content": "fn main() {}" }],
            "toolSummary": "Update main.rs entry point"
        }),
        &tools,
    ) {
        VirtualizedCallDecision::ForwardToClient {
            client_name,
            arguments,
            is_custom,
            ..
        } => {
            assert_eq!(client_name, "edit");
            assert!(!is_custom);
            let parsed: Value = serde_json::from_str(&arguments).unwrap();
            assert_eq!(parsed["i"], "Update main.rs entry point");
            assert!(parsed.get("toolSummary").is_none());
            assert_eq!(parsed["path"], "src/main.rs");
        }
        other => panic!("expected ForwardToClient with backfilled `i`, got {other:?}"),
    }

    // 3. Direct bridged `edit` missing non-nullable required `edits` fails in 0-RTT with schema!
    match cat.routing_table.resolve_call(
        "edit",
        &json!({
            "path": "src/main.rs",
            "toolSummary": "Incomplete edit call"
        }),
        &tools,
    ) {
        VirtualizedCallDecision::LocalReply {
            text,
            is_error: true,
            kind: LocalReplyKind::PreflightError,
        } => {
            assert!(text.contains("Missing required parameter(s) [edits] for `edit`"));
        }
        other => panic!("expected 0-RTT PreflightError for missing `edits`, got {other:?}"),
    }

    // 4. `search_client_tools` surfaces `codeModeTs:` in OMP `eval` sessions
    match cat.routing_table.resolve_call(
        SEARCH_CLIENT_TOOLS_MCP_NAME,
        &json!({ "names": ["edit"] }),
        &tools,
    ) {
        VirtualizedCallDecision::LocalReply {
            text,
            is_error: false,
            kind: LocalReplyKind::Search,
        } => {
            assert!(
                text.contains("codeModeTs:") && text.contains("declare function edit"),
                "OMP search_client_tools must include codeModeTs when eval is active:\n{text}"
            );
        }
        other => panic!("expected Search reply, got {other:?}"),
    }

    // 5. `read_context_spill` resolves to 0-RTT `VirtualizedCallDecision::ReadContextSpill` (including `byte_offset`)
    assert_eq!(
        cat.routing_table.resolve_call(
            READ_CONTEXT_SPILL_MCP_NAME,
            &json!({
                "path": "/Users/dev/.liftgate/spills/tool_result_exec-abcd1234.txt",
                "start_line": 120,
                "byte_offset": 8750,
                "max_lines": 80,
                "query": "planner"
            }),
            &tools,
        ),
        VirtualizedCallDecision::ReadContextSpill {
            path: "/Users/dev/.liftgate/spills/tool_result_exec-abcd1234.txt".to_owned(),
            start_line: 120,
            byte_offset: 8750,
            max_lines: 80,
            query: Some("planner".to_owned()),
        }
    );

    // 6. Warm direct-tool schema mutation refreshes `direct_by_mcp` preflight metadata!
    let mut updated_tools = tools.clone();
    updated_tools[1] = fn_tool(
        "edit",
        "Hashline edit with optional `edits` on warm schema update",
        json!({
            "type": "object",
            "properties": {
                "i": { "type": "string" },
                "path": { "type": "string" },
                "edits": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["i", "path"]
        }),
    );
    let rebuilt = cat
        .routing_table
        .rebuild_if_changed(&updated_tools)
        .expect("must detect warm direct-tool schema update");
    match rebuilt.resolve_call(
        "edit",
        &json!({
            "path": "src/main.rs",
            "toolSummary": "Schema updated so `edits` is now optional"
        }),
        &updated_tools,
    ) {
        VirtualizedCallDecision::ForwardToClient {
            client_name,
            arguments,
            is_custom: false,
            ..
        } => {
            assert_eq!(client_name, "edit");
            let parsed: Value = serde_json::from_str(&arguments).unwrap();
            assert_eq!(parsed["path"], "src/main.rs");
            assert_eq!(parsed["i"], "Schema updated so `edits` is now optional");
        }
        other => panic!(
            "warm direct-tool schema update must refresh required-field preflight, got {other:?}"
        ),
    }

    // 7. Unconstrained `{}` or `$ref` required properties permit explicit `null` values (`{"payload": null}`)!
    let unconstrained_tools = vec![fn_tool(
        "emit_event",
        "Emit structured event with unconstrained JSON payload",
        json!({
            "type": "object",
            "properties": {
                "payload": {},
                "meta": { "$ref": "#/$defs/Meta" }
            },
            "required": ["payload", "meta"]
        }),
    )];
    let unconst_cat =
        partition_tools_for_mcp_with_hint(ProtocolHint::Unknown, &unconstrained_tools, &mut spill);
    assert_eq!(
        unconst_cat.routing_table.resolve_call(
            "emit_event",
            &json!({ "payload": null, "meta": null }),
            &unconstrained_tools,
        ),
        VirtualizedCallDecision::ForwardToClient {
            client_name: "emit_event".to_owned(),
            arguments: r#"{"payload":null,"meta":null}"#.to_owned(),
            is_custom: false,
            patch_repaired: false,
        }
    );
    assert!(matches!(
        unconst_cat
            .routing_table
            .resolve_call("emit_event", &json!({}), &unconstrained_tools,),
        VirtualizedCallDecision::LocalReply {
            is_error: true,
            kind: LocalReplyKind::PreflightError,
            ..
        }
    ));
}
