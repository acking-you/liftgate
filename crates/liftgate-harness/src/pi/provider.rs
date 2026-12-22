//! Single-source Pi (`pi`) `providers.agy` data model matching `ModelsConfigSchema` and
//! `pi.registerProvider("agy", ...)`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::HarnessSyncParams;
use crate::error::HarnessError;
use crate::pi::{
    PI_DEFAULT_MAX_OUTPUT_TOKENS, PI_EPHEMERAL_API_KEY_ENV, PI_LOCAL_EXTENSION_FILENAME,
    PI_MANAGED_EXTENSION_SENTINEL, PI_PROVIDER_ID,
};

const PI_EXTENSION_EXPORT_HEAD: &str = "export default function liftgateAgyProvider(pi: { registerProvider(name: string, config: Record<string, unknown>): void; on?: Function }): void {";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PiProviderConfig {
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub api: String,
    pub auth_header: bool,
    pub compat: PiCompatConfig,
    pub models: Vec<PiModelConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PiCompatConfig {
    pub supports_store: bool,
    pub supports_developer_role: bool,
    pub supports_reasoning_effort: bool,
    pub supports_max_output_tokens: bool,
    pub session_affinity_format: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PiModelConfig {
    pub id: String,
    pub name: String,
    pub api: String,
    pub reasoning: bool,
    pub input: Vec<String>,
    pub cost: PiCostConfig,
    pub context_window: u64,
    pub max_tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PiCostConfig {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// Heuristic checking whether a model identifier accepts multimodal image inputs in Pi.
#[must_use]
pub fn pi_model_supports_images(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    !lower.contains("gpt-oss") && !lower.contains("deepseek-r1")
}

fn build_pi_model_entry(model_id: &str, display_name: &str, context_window: u64) -> PiModelConfig {
    let mut input = vec!["text".to_owned()];
    if pi_model_supports_images(model_id) {
        input.push("image".to_owned());
    }
    PiModelConfig {
        id: model_id.to_owned(),
        name: display_name.to_owned(),
        api: "openai-responses".to_owned(),
        reasoning: true,
        input,
        cost: PiCostConfig {
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write: 0,
        },
        context_window,
        max_tokens: PI_DEFAULT_MAX_OUTPUT_TOKENS,
    }
}

pub(crate) fn build_pi_provider_struct(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
) -> PiProviderConfig {
    let base_v1 = format!("{}/v1", params.gateway_base_url.trim_end_matches('/'));
    let models = params
        .gateway_models()
        .map(|(id, name, context_window)| build_pi_model_entry(id, name, context_window))
        .collect();
    PiProviderConfig {
        name: "Liftgate".to_owned(),
        base_url: base_v1,
        api_key: api_key_override.map_or_else(
            || {
                // Escape Pi's expansion syntax when writing a literal gateway credential.
                let escaped = params.api_key.replace('$', "$$");
                if escaped.starts_with('!') {
                    format!("${escaped}")
                } else {
                    escaped
                }
            },
            str::to_owned,
        ),
        api: "openai-responses".to_owned(),
        auth_header: true,
        compat: PiCompatConfig {
            supports_store: false,
            supports_developer_role: true,
            supports_reasoning_effort: true,
            supports_max_output_tokens: true,
            session_affinity_format: "openai".to_owned(),
        },
        models,
    }
}

/// Serializes Pi's `providers.agy` block as JSON matching `https://pi.dev/schemas/models.schema.json`.
pub fn build_pi_provider_json(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
) -> Result<Value, HarnessError> {
    let provider = build_pi_provider_struct(params, api_key_override);
    serde_json::to_value(provider).map_err(|source| HarnessError::Json {
        path: PathBuf::from(PI_LOCAL_EXTENSION_FILENAME),
        source,
    })
}

/// Generates a self-contained TypeScript extension registering `agy` via `pi.registerProvider(...)`.
///
/// When `use_env_key` is true, uses Pi's environment interpolation for project and temporary files.
/// `mcp` is for a single launch, never for a project's file.
pub fn build_pi_provider_extension_ts(
    params: &HarnessSyncParams,
    use_env_key: bool,
    mcp: Option<LaunchMcp<'_>>,
) -> Result<String, HarnessError> {
    let key_expr = use_env_key.then(|| format!("${PI_EPHEMERAL_API_KEY_ENV}"));
    let provider_val = build_pi_provider_json(params, key_expr.as_deref())?;
    let json_pretty =
        serde_json::to_string_pretty(&provider_val).map_err(|source| HarnessError::Json {
            path: PathBuf::from(PI_LOCAL_EXTENSION_FILENAME),
            source,
        })?;
    let provider_id_lit =
        serde_json::to_string(PI_PROVIDER_ID).unwrap_or_else(|_| "\"agy\"".to_owned());
    let hooks = include_str!("replay.ts");
    let mut out = String::with_capacity(json_pretty.len() + hooks.len() + 256);
    out.push_str(PI_MANAGED_EXTENSION_SENTINEL);
    out.push('\n');
    out.push_str(PI_EXTENSION_EXPORT_HEAD);
    out.push_str("\n  pi.registerProvider(");
    out.push_str(&provider_id_lit);
    out.push_str(", ");
    for (idx, line) in json_pretty.lines().enumerate() {
        if idx > 0 {
            out.push_str("\n  ");
        }
        out.push_str(line);
    }
    out.push_str(");\n");
    out.push_str(hooks);
    close_extension(&mut out, mcp);
    Ok(out)
}

/// An MCP server that one launch registers from its generated extension.
#[derive(Clone, Copy, Debug)]
pub struct LaunchMcp<'a> {
    pub name: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
}

/// Ends the extension's function, after registering this launch's server in it.
/// The optional management server stays on native MCP. Image-only launches also
/// work on headless Pi and Oh My Pi.
///
/// The image lookup is returned, not awaited: both clients wait for a promise
/// from an extension's function, and neither extension declares its function
/// `async`.
pub(crate) fn close_extension(out: &mut String, mcp: Option<LaunchMcp<'_>>) {
    let Some(mcp) = mcp else {
        out.push_str("}\n");
        return;
    };
    let server = serde_json::json!({ "command": mcp.command, "args": mcp.args });
    let register = if mcp.name == "liftgate_images" {
        format!("  return registerLiftgateImages(pi, {server});")
    } else {
        let name = Value::from(mcp.name);
        format!(
            r#"  const server = {server};
  if (typeof pi.registerMcpServer === "function") {{
    pi.registerMcpServer({name}, server);
  }} else {{
    server.args.push("--images-only");
    return registerLiftgateImages(pi, server);
  }}"#
        )
    };
    out.push_str(&register);
    out.push_str("\n}\n");
    out.push_str(include_str!("images.ts"));
}
