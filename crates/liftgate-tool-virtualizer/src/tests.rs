use std::collections::HashSet;

use super::*;

#[test]
fn sanitizes_names_bijectively_and_preserves_standard_identifiers() {
    let mut used = HashSet::new();
    assert_eq!(sanitize_mcp_tool_name("exec", &mut used), "exec");
    assert_eq!(sanitize_mcp_tool_name("wait", &mut used), "wait");
    assert_eq!(
        sanitize_mcp_tool_name("mcp__node_repl.js", &mut used),
        "mcp__node_repl__js"
    );
    assert_eq!(
        sanitize_mcp_tool_name("__codex_local_shell", &mut used),
        "lg_internal_codex_local_shell"
    );
    assert_eq!(sanitize_mcp_tool_name("exec", &mut used), "exec_2");
}

#[test]
fn custom_tool_schema_and_forwarding_match_the_active_harness()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_types::{
        canonical::{CanonicalToolKind, CanonicalToolSpec},
        harness_prompt::DetectedHarness,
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
    // A strict-mode client declares its only workspace bindings on exec.
    let header = include_str!("profiles/codex_exec_v8.txt").trim_end();
    let nested = "\nexec tool declaration:\n```ts\ndeclare const tools: { view_image(args: {path: string}): Promise<unknown>; };\n```";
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
        if disabled || !suffix.is_empty() {
            assert_eq!(sent, original);
        } else {
            assert!(sent.len() < original.len());
        }
    }
    Ok(())
}
