//! Single-source Oh My Pi (`omp`) `providers.agy` data model shared across JSON/TS and `models.yml`.

use std::collections::HashSet;
use std::path::PathBuf;

use liftgate_types::{config::DEFAULT_TURN_TIMEOUT_SECS, model::context_limits};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::HarnessSyncParams;
use crate::error::HarnessError;
use crate::omp::{
    OMP_DEFAULT_MAX_OUTPUT_TOKENS, OMP_LOCAL_EXTENSION_FILENAME, OMP_MANAGED_EXTENSION_SENTINEL,
    OMP_PROVIDER_ID,
};
use crate::pi::provider::{LaunchMcp, close_extension};
use crate::strip_agy_provider_prefix;
use crate::yaml_edit::render_json_entry_as_yaml;

const OMP_EXTENSION_EXPORT_HEAD: &str = "export default function liftgateAgyProvider(pi: { registerProvider(name: string, config: Record<string, unknown>): void }): void {";

/// Canonical `providers.agy` configuration matching `@oh-my-pi/pi-coding-agent`'s
/// `ModelsConfigSchema` and `pi.registerProvider("agy", ...)`.
///
/// Both [`build_omp_provider_json`] (used for TypeScript extensions) and
/// [`render_omp_provider_agy_yaml_block_indented`] (used for `~/.omp/agent/models.yml`) derive
/// directly from this single struct so JSON and YAML schemas can never diverge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OmpProviderConfig {
    pub base_url: String,
    pub api_key: String,
    pub api: String,
    pub auth_header: bool,
    pub compat: OmpCompatConfig,
    pub models: Vec<OmpModelConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OmpCompatConfig {
    pub supports_store: bool,
    pub stateful_responses: bool,
    pub supports_developer_role: bool,
    pub supports_reasoning_effort: bool,
    pub supports_reasoning_summary: bool,
    pub supports_tool_choice: bool,
    pub stream_idle_timeout_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OmpModelConfig {
    pub id: String,
    pub name: String,
    pub api: String,
    pub reasoning: bool,
    pub thinking: OmpThinkingConfig,
    pub input: Vec<String>,
    pub cost: OmpCostConfig,
    pub context_window: u64,
    pub max_tokens: u64,
    pub prefer_websockets: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OmpThinkingConfig {
    pub mode: String,
    pub efforts: Vec<String>,
    pub default_level: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OmpCostConfig {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

pub(crate) fn omp_model_supports_images(model_id: &str) -> bool {
    !model_id.trim().to_ascii_lowercase().starts_with("gpt-oss")
}

fn omp_default_effort_for_model(model_id: &str) -> &'static str {
    let lower = model_id.trim().to_ascii_lowercase();
    if lower.ends_with("-low")
        || lower.contains("flash-low")
        || lower.contains("hydrogen-low")
        || lower.contains("neon-low")
        || lower.contains("haiku")
    {
        "low"
    } else if lower.ends_with("-medium") {
        "medium"
    } else {
        "high"
    }
}

pub(crate) fn build_omp_provider_model(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
) -> OmpProviderConfig {
    let base_v1_url = format!("{}/v1", params.gateway_base_url.trim_end_matches('/'));
    let timeout_ms = DEFAULT_TURN_TIMEOUT_SECS.saturating_mul(1_000);
    let api_key = api_key_override.unwrap_or(&params.api_key).to_owned();
    let primary = strip_agy_provider_prefix(&params.primary_model);
    let fast = strip_agy_provider_prefix(&params.fast_model);

    let mut seen: HashSet<String> = HashSet::new();
    let mut models: Vec<OmpModelConfig> = Vec::new();
    let mut push_model = |raw_id: &str, display_opt: Option<&str>, ctx_override: Option<u64>| {
        let id = raw_id.trim();
        if id.is_empty() || !seen.insert(id.to_owned()) {
            return;
        }
        let context_window = ctx_override.unwrap_or_else(|| context_limits(id).0);
        let name = display_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| id.to_owned(), str::to_owned);
        let input = if omp_model_supports_images(id) {
            vec!["text".to_owned(), "image".to_owned()]
        } else {
            vec!["text".to_owned()]
        };
        models.push(OmpModelConfig {
            id: id.to_owned(),
            name,
            api: "openai-responses".to_owned(),
            reasoning: true,
            thinking: OmpThinkingConfig {
                mode: "effort".to_owned(),
                efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                default_level: omp_default_effort_for_model(id).to_owned(),
            },
            input,
            cost: OmpCostConfig {
                input: 0,
                output: 0,
                cache_read: 0,
                cache_write: 0,
            },
            context_window,
            max_tokens: OMP_DEFAULT_MAX_OUTPUT_TOKENS,
            prefer_websockets: false,
        });
    };

    for dm in &params.discovered_models {
        let (ctx, _) = dm.context_limits();
        push_model(&dm.id, Some(&dm.display_name), Some(ctx));
    }
    push_model(primary, None, None);
    push_model(fast, None, None);

    OmpProviderConfig {
        base_url: base_v1_url,
        api_key,
        api: "openai-responses".to_owned(),
        auth_header: true,
        compat: OmpCompatConfig {
            supports_store: false,
            stateful_responses: false,
            supports_developer_role: true,
            supports_reasoning_effort: true,
            supports_reasoning_summary: true,
            supports_tool_choice: true,
            stream_idle_timeout_ms: timeout_ms,
        },
        models,
    }
}

/// Builds the JSON representation of Oh My Pi's `ProviderConfig` (`providers.agy`).
#[must_use]
pub fn build_omp_provider_json(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
) -> Value {
    let model = build_omp_provider_model(params, api_key_override);
    serde_json::to_value(model).unwrap_or(Value::Null)
}

/// Builds a self-contained Oh My Pi TypeScript extension registering the `agy` provider via
/// `pi.registerProvider("agy", ...)` (used by `lg omp` ephemeral launch and project `.omp/`).
/// `mcp` is for a single launch, never for a project's file.
pub fn build_omp_provider_extension_ts(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
    mcp: Option<LaunchMcp<'_>>,
) -> Result<String, HarnessError> {
    let provider_val = build_omp_provider_json(params, api_key_override);
    let pretty_json =
        serde_json::to_string_pretty(&provider_val).map_err(|source| HarnessError::Json {
            path: PathBuf::from(OMP_LOCAL_EXTENSION_FILENAME),
            source,
        })?;
    let mut out = format!(
        "{OMP_MANAGED_EXTENSION_SENTINEL}\n{OMP_EXTENSION_EXPORT_HEAD}\n  pi.registerProvider({OMP_PROVIDER_ID:?}, {pretty_json});\n"
    );
    close_extension(&mut out, mcp);
    Ok(out)
}

/// Renders `providers.agy` as a 2-space indented YAML block (`  agy:\n    ...`).
#[must_use]
pub fn render_omp_provider_agy_yaml_block(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
) -> String {
    render_omp_provider_agy_yaml_block_indented(params, api_key_override, 2, 2)
}

/// Renders `providers.agy` at arbitrary `key_indent` / `step_indent` (e.g. 4-space `models.yml`)
/// directly from `OmpProviderConfig`'s serialized JSON value so JSON and YAML schemas stay identical.
#[must_use]
pub fn render_omp_provider_agy_yaml_block_indented(
    params: &HarnessSyncParams,
    api_key_override: Option<&str>,
    key_indent: usize,
    step_indent: usize,
) -> String {
    let val = build_omp_provider_json(params, api_key_override);
    render_json_entry_as_yaml(OMP_PROVIDER_ID, &val, key_indent, step_indent)
}
