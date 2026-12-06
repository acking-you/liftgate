//! Cordis YAML patch generator for DeepSeek Harness (`@deepseek-ai/dsh-llm-pi-ai` and
//! `agent-default-model`).

use serde_json::{Value, json};

use crate::HarnessSyncParams;
use crate::dsh::{
    DSH_DEFAULT_MAX_OUTPUT_TOKENS, DSH_EPHEMERAL_API_KEY_ENV, DSH_MANAGED_BEGIN_MARKER,
    DSH_MANAGED_END_MARKER, DSH_PROVIDER_ID, DSH_PROVIDER_ROW_ID,
};
use crate::pi::pi_model_supports_images;
use crate::strip_agy_provider_prefix;
use crate::yaml_edit::render_json_entry_as_yaml;

/// Renders the sentinel-delimited Cordis YAML patch block registering Liftgate's provider row,
/// `agent-default-model`, and optional PTC `run_code` registry toggle.
#[must_use]
pub fn render_dsh_managed_patch_block(
    params: &HarnessSyncParams,
    api_key_ref: &str,
    enable_ptc_code_mode: bool,
) -> String {
    let base_v1 = format!("{}/v1", params.gateway_base_url.trim_end_matches('/'));
    let primary = strip_agy_provider_prefix(&params.primary_model);

    let models: Vec<Value> = params
        .gateway_models()
        .map(|(id, name, context_window)| {
            let input: &[&str] = if pi_model_supports_images(id) {
                &["text", "image"]
            } else {
                &["text"]
            };
            json!({
                "id": id,
                "name": name,
                "contextWindow": context_window,
                "maxTokens": DSH_DEFAULT_MAX_OUTPUT_TOKENS,
                "input": input,
                "reasoningEfforts": {"low": "low", "medium": "medium", "high": "high"},
            })
        })
        .collect();
    let provider = json!({
        "displayName": "Liftgate",
        "apiKeyEnv": api_key_ref,
        "api": "openai-responses",
        "baseURL": base_v1,
        "models": models,
    });
    // Published DSH profiles mount a single pi-ai adapter. Cordis replaces its config
    // for the scope of this overlay, leaving the underlying configuration layers intact.
    let mut out = format!(
        "{DSH_MANAGED_BEGIN_MARKER}\n- id: {DSH_PROVIDER_ROW_ID}\n  name: '@deepseek-ai/dsh-llm-pi-ai'\n"
    );
    out.push_str(&render_json_entry_as_yaml(
        "config",
        &json!({"providers": {(DSH_PROVIDER_ID): provider}}),
        2,
        2,
    ));
    out.push_str("- id: agent-default-model\n");
    out.push_str(&render_json_entry_as_yaml(
        "config",
        &json!({"provider": DSH_PROVIDER_ID, "model": primary}),
        2,
        2,
    ));

    if enable_ptc_code_mode {
        out.push_str("- id: tool-executor-native\n");
        out.push_str("  disabled: true\n");
        out.push_str("- id: tool-executor-ptc\n");
        out.push_str("  disabled: false\n");
    }

    out.push_str(DSH_MANAGED_END_MARKER);
    out.push('\n');
    out
}

/// Builds the ephemeral `--patch` Cordis overlay YAML used by `lg dsh`.
#[must_use]
pub fn build_dsh_ephemeral_overlay_yaml(
    params: &HarnessSyncParams,
    enable_ptc_code_mode: bool,
) -> String {
    render_dsh_managed_patch_block(params, DSH_EPHEMERAL_API_KEY_ENV, enable_ptc_code_mode)
}

/// Row id of the MCP client a `--mcp` launch inserts.
pub const DSH_MCP_ROW_ID: &str = "liftgate-mcp";

/// `overlay` (a managed `--patch` block) also inserting a `@deepseek-ai/dsh-mcp-client` row that
/// serves the stdio MCP server `command` `args` as `mcp__liftgate__*` tools, for this session.
#[must_use]
pub fn dsh_overlay_with_mcp_server(overlay: &str, command: &str, args: &[String]) -> String {
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned());
    let args = args
        .iter()
        .map(|a| quoted(a))
        .collect::<Vec<_>>()
        .join(", ");
    let row = format!(
        "- insert:\n    - id: {DSH_MCP_ROW_ID}\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: liftgate\n        transport: stdio\n        command: {}\n        args: [{args}]\n",
        quoted(command)
    );
    match overlay.find(DSH_MANAGED_END_MARKER) {
        Some(at) => {
            let (head, tail) = overlay.split_at(at);
            format!("{head}{row}{tail}")
        }
        None => format!("{overlay}{row}"),
    }
}

#[cfg(test)]
mod mcp_tests {
    use super::*;

    #[test]
    fn an_mcp_row_goes_inside_the_managed_block() {
        let overlay = format!("{DSH_MANAGED_BEGIN_MARKER}\n- id: x\n{DSH_MANAGED_END_MARKER}\n");
        let out = dsh_overlay_with_mcp_server(
            &overlay,
            "/opt/lg",
            &["mcp".to_owned(), "--launch".to_owned(), "dsh/l1".to_owned()],
        );
        let end = out.find(DSH_MANAGED_END_MARKER).unwrap();
        let row = out.find("- insert:").unwrap();
        assert!(row < end);
        assert!(out.contains("name: '@deepseek-ai/dsh-mcp-client'"));
        assert!(out.contains("command: \"/opt/lg\""));
        assert!(out.contains("args: [\"mcp\", \"--launch\", \"dsh/l1\"]"));
    }
}
