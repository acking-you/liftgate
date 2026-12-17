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
fn patch_schema_and_forwarding_match_the_active_harness() -> Result<(), Box<dyn std::error::Error>>
{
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
    Ok(())
}
