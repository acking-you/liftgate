use std::borrow::Cow;
use std::collections::HashSet;

use liftgate_types::{
    canonical::{CanonicalToolKind, CanonicalToolSpec},
    session_key::NoopSpillSink,
    telemetry::{CatalogToolTier, CatalogWireRole},
};
use serde_json::{Value, json};

use super::*;

fn fn_tool(name: &str, desc: &str, params: Value) -> CanonicalToolSpec {
    CanonicalToolSpec {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: params.to_string(),
        },
    }
}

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

mod codex;

mod harness_profiles;

mod omp;

mod catalog;
