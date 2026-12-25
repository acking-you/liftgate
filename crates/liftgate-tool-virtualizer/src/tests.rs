use std::collections::HashSet;

use super::*;

#[test]
fn sanitizes_names_bijectively_and_preserves_standard_identifiers() {
    let mut used = HashSet::new();
    let max = VirtualizationTargetMode::AgyAcp.max_tool_name();
    let mut name = |raw: &str| sanitize_mcp_tool_name(raw, max, &mut used);
    assert_eq!(name("exec"), "exec");
    assert_eq!(name("wait"), "wait");
    assert_eq!(name("mcp__node_repl.js"), "mcp__node_repl__js");
    assert_eq!(name("__codex_local_shell"), "lg_internal_codex_local_shell");
    assert_eq!(name("exec"), "exec_2");
    // agy drops a tool with more than 64 characters, those of the server included.
    let long = "mcp__issues__".repeat(5);
    for n in 0..12 {
        let full = format!("mcp_lgffff{:x}_{}", 0xf_ffff, name(&format!("{long}{n}")));
        assert!(full.len() <= 64, "{full}");
    }
}

#[test]
fn custom_tool_schema_and_forwarding_match_the_active_harness()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_types::{
        canonical::{CanonicalToolKind, CanonicalToolSpec},
        harness_prompt::DetectedHarness,
        provider::build_grok_acp_bridge_rules,
        session_key::{NoopSpillSink, build_session_system_append_for_mcp_with_spill_sink},
    };
    use serde_json::{Value, json};

    let patch = "*** Begin Patch\n*** Add File: example.txt\n+hello\n*** End Patch";
    for (harness, field, freeform) in [
        (DetectedHarness::Codex, "patch", true),
        (DetectedHarness::Dsh, "input", false),
        (DetectedHarness::OpenCode, "patchText", false),
    ] {
        let kind = if freeform {
            CanonicalToolKind::Custom { format_json: None }
        } else {
            CanonicalToolKind::Function {
                parameters_json: json!({
                    "type":"object","required":[field],
                    "properties":{(field):{"type":"string"}}
                })
                .to_string(),
            }
        };
        let tools = [CanonicalToolSpec {
            name: "apply_patch".to_owned(),
            description: None,
            kind,
        }];
        let mut sink = NoopSpillSink;
        let catalog = partition_tools_for_harness(harness, &tools, &mut sink);
        let (rules, _) = build_session_system_append_for_mcp_with_spill_sink(
            None,
            catalog.prompt_spec(),
            Default::default(),
            "test",
            &mut sink,
        );
        assert!(rules.contains(&format!("apply_patch({field})")));
        let args = json!({(field):patch});
        let route = |active: &[CanonicalToolSpec]| {
            catalog
                .routing_table
                .resolve_call("apply_patch", &args, active)
        };
        let VirtualizedCallDecision::ForwardToClient {
            client_name,
            arguments,
            is_custom,
            ..
        } = route(&tools)
        else {
            return Err("declared patch failed to dispatch".into());
        };
        assert_eq!(client_name, "apply_patch");
        assert_eq!(is_custom, freeform);
        if freeform {
            assert_eq!(arguments, patch);
        } else {
            assert_eq!(serde_json::from_str::<Value>(&arguments)?, args);
        }
        // Warm sessions can receive a smaller catalog on a later turn.
        assert!(matches!(
            route(&[]),
            VirtualizedCallDecision::LocalReply { is_error: true, .. }
        ));
    }
    // Both MCP routes must preserve real client names and parameters,
    // even when they look like gateway metadata. A plain function called
    // run_code is not enough to infer a script runtime.
    for (harness, name, runtime) in [
        (DetectedHarness::OpenCode, "execute", "Code Mode catalog"),
        (DetectedHarness::Pi, "codemode", "QuickJS"),
        (DetectedHarness::Dsh, "run_code", "erasable TypeScript"),
        (DetectedHarness::Generic, "run_code", ""),
    ] {
        let live = [CanonicalToolSpec {
            name: name.into(),
            description: (!runtime.is_empty()).then(|| format!(
                "{runtime}\ndeclare const tools: {{ mcp_lg_publish(args: {{ toolSummary: string }}): Promise<void>; }};"
            )),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","required":["code"],"properties":{"code":{"type":"string"}}}"#.into(),
            },
        }];
        let catalog = partition_tools_for_harness(harness, &live, &mut NoopSpillSink);
        let script = "await tools.mcp_lg_publish({toolSummary:'ok'})";
        let args = json!({"code":script});
        for (wire, input) in [
            (name, args.clone()),
            (
                CALL_CLIENT_TOOL_MCP_NAME,
                json!({"name":name,"arguments":args}),
            ),
        ] {
            let VirtualizedCallDecision::ForwardToClient { arguments, .. } =
                catalog.routing_table.resolve_call(wire, &input, &live)
            else {
                return Err(format!("{harness:?} failed to route {wire}").into());
            };
            assert_eq!(
                serde_json::from_str::<Value>(&arguments)?,
                args,
                "{harness:?} {wire}"
            );
        }
    }
    let tools = [CanonicalToolSpec {
        name: "exec".to_owned(),
        description: None,
        kind: CanonicalToolKind::Custom { format_json: None },
    }];
    let catalog = partition_tools_for_harness(DetectedHarness::Codex, &tools, &mut NoopSpillSink);
    let call = |args: Value| catalog.routing_table.resolve_call("exec", &args, &tools);
    for malformed in [
        json!(r#"{"code":"text(1)`}"#),
        json!({"code": " { \"code\" : \"text(1)\" }"}),
    ] {
        assert!(matches!(
            call(malformed),
            VirtualizedCallDecision::LocalReply {
                is_error: true,
                kind: LocalReplyKind::PreflightError,
                ..
            }
        ));
    }
    let source = r#"text({"code":"sample"})"#;
    assert!(matches!(
        call(json!({"code": source})),
        VirtualizedCallDecision::ForwardToClient { is_custom: true, arguments, .. }
            if arguments == source
    ));
    // Only a declared nested method enables the MCP shorthand. Direct and
    // discovered calls must enforce the current turn's bindings alike.
    let [mut exec] = tools.clone();
    let command =
        "declare const tools: { exec_command(args: { cmd: string }): Promise<unknown>; };";
    let apply = "declare const tools: { apply_patch(input: string): Promise<unknown>; };";
    exec.description = Some(format!("{command}\n{apply}"));
    let active = [exec];
    let catalog = partition_tools_for_harness(DetectedHarness::Codex, &active, &mut NoopSpillSink);
    let (rules, _) = build_session_system_append_for_mcp_with_spill_sink(
        None,
        catalog.prompt_spec(),
        Default::default(),
        "test",
        &mut NoopSpillSink,
    );
    assert!(rules.contains("exec({patch?:string,commands:string[]}|{patch:string}|{code:string})"));
    let acp_rules = |specs: &[CanonicalToolSpec]| {
        let tools = partition_tools_for_harness(DetectedHarness::Codex, specs, &mut NoopSpillSink);
        build_grok_acp_bridge_rules("lg", tools.orchestrator_contract(), &[], false)
    };
    assert!(!acp_rules(&active).contains("direct calls"));
    let hybrid = [
        active[0].clone(),
        CanonicalToolSpec {
            name: "exec_command".to_owned(),
            description: None,
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"cmd":{"type":"string"}}}"#
                    .to_owned(),
            },
        },
    ];
    let rules = acp_rules(&hybrid);
    assert!(rules.contains("direct calls") && rules.contains("`exec` alone"));
    assert!(catalog.wire_tools.iter().any(|t| {
        t.name == "exec"
            && t.description
                .as_deref()
                .is_some_and(|d| d.contains("commands") && d.contains("V4A patch"))
    }));
    let route = |name: &str, args: &Value, active: &[CanonicalToolSpec]| {
        catalog.routing_table.resolve_call(name, args, active)
    };
    let cmd = "printf '\x60\x24{value}\x60 \"quoted\"'\necho 第二行";
    let args = json!({"commands":[cmd, "exit 19"], "patch":patch});
    let VirtualizedCallDecision::ForwardToClient {
        arguments,
        is_custom: true,
        ..
    } = route("exec", &args, &active)
    else {
        return Err("missing command cell".into());
    };
    assert!(arguments.contains(&serde_json::to_string(cmd)?));
    assert!(arguments.contains(&serde_json::to_string(patch)?));
    assert_eq!(arguments.matches("tools.exec_command(").count(), 2);
    assert!(!arguments.contains("yield_time_ms"));
    let prior = liftgate_codex_cell::archive_summary(&arguments, 4096)
        .ok_or("missing archived command arguments")?;
    assert_eq!(serde_json::from_str::<Value>(&prior)?, args);
    let framed = "*** Begin Patch ***\n*** Add File: example.txt\n+hello\n*** End Patch ***\n";
    let VirtualizedCallDecision::ForwardToClient {
        arguments: repaired,
        patch_repaired: true,
        ..
    } = route("exec", &json!({"patch":framed}), &active)
    else {
        return Err("mirrored patch frame did not reach the caller".into());
    };
    assert_eq!(
        repaired,
        liftgate_codex_cell::script(&[], Some(patch.to_owned()), false)
    );
    for other in [
        format!("{arguments} text(1)"),
        arguments.replace("cmd: ", "cmd: fn() + "),
    ] {
        assert!(liftgate_codex_cell::archive_summary(&other, 4096).is_none());
    }
    assert!(matches!(
        route("exec", &json!({"patch":patch}), &active),
        VirtualizedCallDecision::ForwardToClient { arguments, is_custom: true, .. }
            if arguments.matches("tools.apply_patch(").count() == 1
                && !arguments.contains("tools.exec_command(")
    ));
    let mut timed = active.clone();
    timed[0].description = Some(format!(
        "declare const tools: {{ exec_command(args: {{\n// Required\ncmd: string;\n// Optional\nyield_time_ms?: number;\n}}): Promise<unknown>; }};\n{apply}"
    ));
    assert!(matches!(
        route("exec", &args, &timed),
        VirtualizedCallDecision::ForwardToClient { arguments, .. }
            if arguments.matches("yield_time_ms: 25000").count() == 2
    ));
    assert!(matches!(
        route("exec", &json!({"commands":["pwd"]}), &timed),
        VirtualizedCallDecision::ForwardToClient { arguments, .. }
            if !arguments.contains("yield_time_ms")
    ));
    // Keep the live limit, the queue and the exact history decoder in sync.
    let limit = catalog
        .wire_tools
        .iter()
        .find(|t| t.name == "exec")
        .and_then(|t| t.input_schema.pointer("/properties/commands/maxItems"))
        .and_then(Value::as_u64)
        .ok_or("missing batch capacity")?;
    assert_eq!(limit, 12);
    for request in [
        json!({"commands":[cmd, "echo A", "pwd", "echo B", "ls", "echo C", "exit 19"]}),
        json!({"patch":patch,"commands":vec![cmd;12]}),
    ] {
        let VirtualizedCallDecision::ForwardToClient { arguments, .. } =
            route("exec", &request, &timed)
        else {
            return Err("queued batch did not reach the client".into());
        };
        let restored =
            liftgate_codex_cell::archive_summary(&arguments, 4096).ok_or("missing queued batch")?;
        assert_eq!(serde_json::from_str::<Value>(&restored)?, request);
        assert!(liftgate_codex_cell::archive_summary(&(arguments + "text(1)"), 4096).is_none());
    }
    assert!(matches!(
        route(CALL_CLIENT_TOOL_MCP_NAME, &json!({"name":"exec","arguments":args}), &active),
        VirtualizedCallDecision::ForwardToClient {arguments: other, ..} if other == arguments
    ));
    let mut no_patch = active.clone();
    no_patch[0].description = Some(command.to_owned());
    let mut incompatible = active.clone();
    incompatible[0].description = Some(command.replace("cmd: string", "script: string"));
    let mut required = active.clone();
    required[0].description = Some(command.replace("cmd: string", "cmd: string, cwd: string"));
    let mut delta = String::new();
    CodexToolProfile.append_binding_changes(&mut delta, &no_patch, &required);
    assert!(delta.contains("Only JavaScript"));
    delta.clear();
    CodexToolProfile.append_binding_changes(&mut delta, &required, &active);
    assert!(delta.contains("V4A patch"));
    let broken = "await tools.apply_patch(`*** Begin Patch\n*** Update File: lib.rs\n@@ -1,2 +1,2 @@\n // `\n-old\n+new\n*** End Patch`);";
    let healed = broken.replace("// `", "// \\`");
    for (script, expected) in [
        (broken.to_owned(), healed.replace("@@ -1,2 +1,2 @@", "@@")),
        // Valid JavaScript stays under the caller's control.
        (healed.clone(), healed.clone()),
        (format!("{broken} text(1)"), format!("{healed} text(1)")),
        (
            broken.replace("+new", "+${x}"),
            healed.replace("+new", "+${x}"),
        ),
    ] {
        assert!(matches!(
            route("exec", &json!({"code":script}), &active),
            VirtualizedCallDecision::ForwardToClient { arguments, .. } if arguments == expected
        ));
    }
    let mut nested = active.clone();
    nested[0].description = Some(command.replace(
        "cmd: string",
        "cmd: string, options?: { background?: boolean }, cwd: string",
    ));
    let mut positional = active.clone();
    positional[0].description = Some(command.replace("})", "}, cwd: string)"));
    let mut conflict = active.clone();
    conflict[0].description = Some(format!(
        "{command}\n{}",
        command.replace("cmd: string", "cmd: string, mode: '?:'")
    ));
    let mut compact = active.clone();
    compact[0].description = Some(format!(
        "{}\n{apply}",
        command.replace("cmd: string", "cmd:string")
    ));
    let mut conflicting_patch = active.clone();
    conflicting_patch[0].description = Some(format!(
        "{command}\n{apply}\n{}",
        apply.replace("input:", "context, input:")
    ));
    for (live, has_command, has_patch) in [
        (&active, true, true),
        (&no_patch, true, false),
        (&incompatible, false, false),
        (&required, false, false),
        (&nested, false, false),
        (&positional, false, false),
        (&conflict, false, false),
        (&compact, true, true),
        (&conflicting_patch, true, false),
    ] {
        let VirtualizedCallDecision::LocalReply { text, .. } = route(
            SEARCH_CLIENT_TOOLS_MCP_NAME,
            &json!({"names":["exec"]}),
            live,
        ) else {
            return Err("expected a tool search result".into());
        };
        assert_eq!(text.contains("\"commands\""), has_command);
        assert_eq!(text.contains("\"patch\""), has_patch);
    }
    for (request, live) in [
        (args.clone(), &no_patch),
        (args, &tools),
        (json!({"commands":["echo one"]}), &incompatible),
        (json!({"commands":["echo one"]}), &required),
        (json!({"commands":["echo one"]}), &nested),
        (json!({"commands":["echo one"]}), &positional),
        (json!({"commands":["echo one"]}), &conflict),
        (json!({"patch":patch}), &conflicting_patch),
        (json!({"commands":["echo one"], "code":"text(1)"}), &active),
        (json!({"patch":patch}), &no_patch),
        (json!({"patch":patch, "code":"text(1)"}), &active),
        (json!({"patch":patch, "commands":[]}), &active),
        (json!({"patch":patch, "commands":vec![cmd;13]}), &active),
        (json!({"patch":patch, "commands":null}), &active),
        (json!({"patch":"invalid"}), &active),
        (json!({"patch":framed.trim_end_matches(" ***\n")}), &active),
        (json!({"commands":["echo one"], "patch": null}), &active),
        (
            json!({"commands":["echo one"], "workdir":"elsewhere"}),
            &active,
        ),
        (json!({"commands":["echo one", "  "]}), &active),
        (json!({"commands":["echo one"], "patch":"invalid"}), &active),
    ] {
        assert!(matches!(
            route("exec", &request, live),
            VirtualizedCallDecision::LocalReply {
                kind: LocalReplyKind::PreflightError,
                ..
            }
        ));
    }
    for (target_mode, disabled, expected) in [
        (VirtualizationTargetMode::AgyAcp, false, true),
        (VirtualizationTargetMode::AcpLoopbackMcp, true, false),
        (VirtualizationTargetMode::NativeApiTools, false, false),
    ] {
        let catalog = plan_virtualization_with_config(
            CodexToolProfile,
            &active,
            VirtualizerPlanConfig {
                target_mode,
                disable_code_mode_enhancements: disabled,
                ..Default::default()
            },
            &mut NoopSpillSink,
        );
        let exec = catalog
            .wire_tools
            .iter()
            .find(|t| t.name == "exec")
            .ok_or("missing exec")?;
        let props = &exec.input_schema["properties"];
        assert!(props.get("code").is_some());
        assert_eq!(props.get("commands").is_some(), expected);
        assert_eq!(props.get("patch").is_some(), expected);
    }
    // A lazy Codex tool can have important constraints below its required
    // top-level key. Neither the direct route nor search may outlive a turn.
    let plan = CanonicalToolSpec {
        name: "update_plan".into(),
        description: None,
        kind: CanonicalToolKind::Function {
            parameters_json: json!({
                "type":"object", "required":["plan"],
                "properties":{
                    "explanation":{"type":"string", "maxLength":2},
                    "plan":{"type":"array","items":{
                        "type":"object","required":["step","status"],"additionalProperties":false,
                        "properties":{"step":{"type":"string"},"status":{"type":"string","enum":["pending","completed"]}}
                    }}
                }
            }).to_string(),
        },
    };
    let live = [active[0].clone(), plan];
    for disable_virtualization in [false, true] {
        let catalog = plan_virtualization_with_config(
            CodexToolProfile,
            &live,
            VirtualizerPlanConfig {
                target_mode: VirtualizationTargetMode::AgyAcp,
                enable_lazy_schemas: true,
                disable_virtualization,
                ..Default::default()
            },
            &mut NoopSpillSink,
        );
        let (rules, _) = build_session_system_append_for_mcp_with_spill_sink(
            None,
            catalog.prompt_spec(),
            Default::default(),
            "test",
            &mut NoopSpillSink,
        );
        // The signatures leave out optional keys, so both modes offer a lookup.
        assert!(rules.contains("inspect the tool with `search_client_tools`"));
        let route = |name, args: &Value| catalog.routing_table.resolve_call(name, args, &live);
        let bad = json!({"plan":[{"step":"x","status":"done"}]});
        let rejected = |decision| {
            matches!(decision, VirtualizedCallDecision::LocalReply {
            is_error:true,kind:LocalReplyKind::PreflightError,text
        } if text.contains("plan[0].status") && text.contains("completed"))
        };
        assert!(rejected(route("update_plan", &bad)));
        if !disable_virtualization {
            assert!(rejected(route(
                "call_client_tool",
                &json!({"name":"update_plan","arguments":bad})
            )));
        }
        assert!(matches!(
            route(
                "update_plan",
                &json!({"plan":[{"step":"x","status":"pending"}],"explanation":"检查"})
            ),
            VirtualizedCallDecision::ForwardToClient { .. }
        ));
    }
    // A strict-mode client declares its only workspace bindings on exec.
    let header = include_str!("profiles/codex_exec_v8.txt").trim_end();
    let nested = "\nexec tool declaration:\n```ts\ndeclare const tools: { view_image(args: {path: string}): Promise<unknown>; };\ndeclare const tools: { mcp__cua_repl__js(args: { code: string }): Promise<CallToolResult>; };\n```";
    for (suffix, disabled) in [("", false), ("", true), (" Keep this instruction.", false)] {
        let original = format!("{header}{suffix}{nested}");
        let [mut exec] = tools.clone();
        exec.description = Some(original.clone());
        let catalog = plan_virtualization_with_config(
            CodexToolProfile,
            &[exec],
            VirtualizerPlanConfig {
                disable_code_mode_enhancements: disabled,
                ..Default::default()
            },
            &mut NoopSpillSink,
        );
        let sent = catalog
            .wire_tools
            .iter()
            .find(|tool| tool.name == "exec")
            .and_then(|tool| tool.description.as_deref())
            .ok_or("missing nested declarations")?;
        assert!(sent.ends_with(nested));
        let (rules, _) = build_session_system_append_for_mcp_with_spill_sink(
            None,
            catalog.prompt_spec(),
            Default::default(),
            "test",
            &mut NoopSpillSink,
        );
        assert_eq!(rules.contains("tools.mcp__cua_repl__js"), !disabled);
        assert_eq!(rules.contains("image(block)"), !disabled);
        if disabled || !suffix.is_empty() {
            assert_eq!(sent, original);
        } else {
            assert!(sent.len() < original.len());
        }
    }
    Ok(())
}
