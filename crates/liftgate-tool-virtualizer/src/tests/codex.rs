use super::*;

#[test]
fn codex_profile_virtualizes_128_tools_preserving_eager_exec_and_dehydrating_ts_footers() {
    let ts_footer = "\n\nexec tool declaration:\n```ts\ndeclare const tools: { sample(args: { id: number }): Promise<unknown>; };\n```";
    let mut tools = vec![
        CanonicalToolSpec {
            name: "exec".to_owned(),
            description: Some(
                "Run JavaScript in Code Mode. globalThis.tools exposes nested tools.".to_owned(),
            ),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
        fn_tool(
            "wait",
            &format!("Wait on an async exec cell.{ts_footer}"),
            json!({"type": "object", "properties": {"cell_id": {"type": "string"}}, "required": ["cell_id"]}),
        ),
        fn_tool(
            "exec_command",
            &format!("Run a shell command in PTY.{ts_footer}"),
            json!({"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}),
        ),
        fn_tool(
            "write_stdin",
            &format!("Write stdin to PTY.{ts_footer}"),
            json!({"type": "object", "properties": {"session_id": {"type": "integer"}}, "required": ["session_id"]}),
        ),
        fn_tool(
            "update_plan",
            &format!("Update active coding plan.{ts_footer}"),
            json!({"type": "object", "properties": {"plan": {"type": "array"}}, "required": ["plan"]}),
        ),
        CanonicalToolSpec {
            name: "apply_patch".to_owned(),
            description: Some(format!("Freeform patch grammar.{ts_footer}")),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
        CanonicalToolSpec {
            name: "sql_lark".to_owned(),
            description: Some("Arbitrary custom Lark grammar.".to_owned()),
            kind: CanonicalToolKind::Custom { format_json: None },
        },
    ];
    for name in ["spawn_agent", "send_input", "wait_agent", "close_agent"] {
        tools.push(fn_tool(
            name,
            &format!("Multi-agent op {name}.{ts_footer}"),
            json!({"type": "object", "properties": {"id": {"type": "string"}}}),
        ));
    }
    for i in 0..80 {
        tools.push(fn_tool(
            &format!("mcp__codex_apps__github._action_{i:02}"),
            &format!("GitHub connector action #{i}.{ts_footer}"),
            json!({
                "type": "object",
                "properties": {
                    "repository_full_name": {"type": "string"},
                    "pr_number": {"type": "integer"}
                },
                "required": ["repository_full_name", "pr_number"]
            }),
        ));
    }
    for i in 0..38 {
        tools.push(fn_tool(
            &format!("mcp__codex_tui.op_{i:02}"),
            &format!("Codex TUI operation #{i}.{ts_footer}"),
            json!({"type": "object", "properties": {"id": {"type": "string"}}}),
        ));
    }
    assert_eq!(tools.len(), 129);
    assert_eq!(
        detect_harness(ProtocolHint::Unknown, &tools),
        DetectedHarness::Codex
    );

    let cat = partition_tools_for_mcp(&tools, &mut NoopSpillSink);
    assert_eq!(cat.profile_id, "codex");
    assert!(cat.has_virtualized_dispatch);
    assert!(cat.wire_tools.len() <= MAX_NATIVE_MCP_TOOLS);
    // Arbitrary custom grammar tool `sql_lark` is also bridged over MCP via `call_client_tool` (`{input: string}`)!
    let lark_res = cat.routing_table.resolve_call(
        CALL_CLIENT_TOOL_MCP_NAME,
        &json!({ "name": "sql_lark", "arguments": { "input": "SELECT 1;" } }),
        &tools,
    );
    assert_eq!(
        lark_res,
        VirtualizedCallDecision::ForwardToClient {
            client_name: "sql_lark".to_owned(),
            arguments: "SELECT 1;".to_owned(),
            is_custom: true,
            patch_repaired: false,
        }
    );

    for must_direct in [
        "exec",
        "wait",
        "exec_command",
        "write_stdin",
        "apply_patch",
        "update_plan",
    ] {
        assert!(
            cat.by_mcp_name.contains_key(must_direct),
            "expected Codex core tool `{must_direct}` in 1:1 Direct Eager MCP"
        );
    }
    assert!(cat.by_mcp_name["apply_patch"].is_custom);

    match cat.routing_table.resolve_call(
            "apply_patch",
            &json!({"patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\nbad_context_line\n-old\n+new\n*** End Patch"}),
            &tools,
        ) {
            VirtualizedCallDecision::LocalReply { is_error, kind, text } => {
                assert!(is_error);
                assert_eq!(kind, LocalReplyKind::PreflightError);
                assert!(text.contains("line 4"), "got: {text}");
            }
            VirtualizedCallDecision::ForwardToClient { .. }
            | VirtualizedCallDecision::ReadContextSpill { .. } => {
                panic!("malformed apply_patch must be caught in 0-RTT preflight")
            }
        }

    match cat.routing_table.resolve_call(
            "apply_patch",
            &json!({"patch": "```diff\n*** Update File: src/lib.rs\n@@\n-a\n+b\n\n ctx\n*** Update File: src/lib.rs\n@@\n-c\n+d\n```"}),
            &tools,
        ) {
            VirtualizedCallDecision::ForwardToClient {
                client_name,
                arguments,
                is_custom,
                patch_repaired,
            } => {
                assert_eq!(client_name, "apply_patch");
                assert!(is_custom);
                assert!(patch_repaired, "fenced, split patch is reported as repaired");
                assert_eq!(
                    arguments,
                    "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-a\n+b\n \n ctx\n@@\n-c\n+d\n*** End Patch"
                );
            }
            VirtualizedCallDecision::LocalReply { text, .. } => {
                panic!("expected coalesced ForwardToClient, got LocalReply: {text}")
            }
            VirtualizedCallDecision::ReadContextSpill { .. } => {
                panic!("unexpected ReadContextSpill")
            }
        }
    let exec_cmd_wire = cat
        .wire_tools
        .iter()
        .find(|w| w.name == "exec_command")
        .expect("exec_command wire tool");
    assert!(
        !exec_cmd_wire
            .description
            .as_deref()
            .unwrap_or("")
            .contains("declare const tools"),
        "wire description must strip duplicate Code Mode TS trailer"
    );
    assert!(
        cat.virtualized_hubs
            .iter()
            .any(|(h, ns, cnt)| h == "ns__github" && ns == "github" && *cnt == 80)
    );
    assert!(
        cat.virtualized_hubs
            .iter()
            .any(|(h, ns, cnt)| h == "ns__multi_agent_v1" && ns == "multi_agent_v1" && *cnt == 4)
    );

    match cat.routing_table.resolve_call(
        SEARCH_CLIENT_TOOLS_MCP_NAME,
        &json!({"namespace": "github", "query": "action_42"}),
        &tools,
    ) {
        VirtualizedCallDecision::LocalReply {
            text,
            is_error,
            kind,
        } => {
            assert!(!is_error);
            assert_eq!(kind, LocalReplyKind::Search);
            assert!(text.contains("mcp__codex_apps__github._action_42"));
            assert!(text.contains("declare const tools:"));
        }
        VirtualizedCallDecision::ForwardToClient { .. }
        | VirtualizedCallDecision::ReadContextSpill { .. } => {
            panic!("search_client_tools must resolve locally in 0-RTT")
        }
    }
}
