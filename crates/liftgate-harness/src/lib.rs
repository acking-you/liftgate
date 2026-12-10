//! Synchronous harness adapters for Claude Code, OpenAI Codex, OpenCode, Oh My Pi (`omp`),
//! Pi (`pi`), and DeepSeek Harness (`dsh`).
//!
//! Owns configuration schemas, structure-preserving YAML/TOML/JSON surgical editors, displaced
//! provider/setting ledgers, and cross-platform executable & Windows shim discovery with zero
//! async runtime, HTTP, or server dependencies so it compiles in parallel with `liftgate-server`.

pub mod args_util;
pub mod claude;
pub mod codex;
pub mod dsh;
pub mod error;
pub mod fs_util;
pub mod ledger;
pub mod omp;
pub mod opencode;
pub mod pi;
pub mod resolve;
pub mod yaml_edit;

use liftgate_types::{
    acp::AvailableModel, config::ModelId, model::select_fastest_gemini_model,
    provider::harness_context_limits,
};
use serde::{Deserialize, Serialize};

pub use error::HarnessError;
pub use fs_util::{extract_url_host, merge_endpoint_no_proxy, merge_loopback_no_proxy};
pub use resolve::ResolvedCommand;

/// Model metadata discovered from `/v1/models` on a running Liftgate daemon.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    /// Provider's public context window.
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub auto_compact_token_limit: u64,
    /// Harness-facing window (1M+ models default to 500K); `0` on servers that predate it.
    #[serde(default)]
    pub harness_context_window: u64,
    #[serde(default)]
    pub harness_auto_compact_token_limit: u64,
    /// Longest reply the model writes; `0` on servers that predate it.
    #[serde(default)]
    pub max_output_tokens: u64,
}

impl DiscoveredModel {
    /// `(context_window, auto_compact_token_limit)` a launched harness should declare: the
    /// gateway's harness limits, else the public limits with the 1M+ -> 500K harness default,
    /// else a conservative per-model fallback for servers that report nothing usable.
    #[must_use]
    pub fn context_limits(&self) -> (u64, u64) {
        let valid = |window: u64, compact: u64| window > 0 && compact > 0 && compact <= window;
        if valid(
            self.harness_context_window,
            self.harness_auto_compact_token_limit,
        ) {
            return (
                self.harness_context_window,
                self.harness_auto_compact_token_limit,
            );
        }
        if self.context_window > 0
            && (self.auto_compact_token_limit == 0
                || valid(self.context_window, self.auto_compact_token_limit))
        {
            return harness_context_limits(
                self.context_window,
                self.auto_compact_token_limit,
                None,
                None,
            );
        }
        liftgate_types::model::context_limits(&self.id)
    }

    #[must_use]
    pub fn to_available_model(&self) -> AvailableModel {
        AvailableModel {
            model_id: self.id.clone(),
            name: if self.display_name.is_empty() {
                self.id.clone()
            } else {
                self.display_name.clone()
            },
        }
    }
}

/// Code Mode policy applied when generating Oh My Pi (`omp`) configuration or ephemeral overlays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OmpCodeModePolicy {
    /// Keep persistent `eval` (`py` + `js`) and `tools.commands` enabled with top-level/virtualized MCP tools.
    #[default]
    Standard,
    /// Mount MCP servers directly into `eval` global namespaces (`mcp.evalNamespaces: true`).
    FullEvalNamespaces,
    /// Disable `eval` Python/JS kernels (`eval.py: false`, `eval.js: false`, `mcp.evalNamespaces: false`).
    Disabled,
}

/// Shared gateway and model parameters supplied to per-harness configuration builders.
#[derive(Clone, Debug)]
pub struct HarnessSyncParams {
    pub gateway_base_url: String,
    pub api_key: String,
    pub primary_model: String,
    pub fast_model: String,
    pub no_bypass: bool,
    pub no_code_mode: bool,
    pub discovered_models: Vec<DiscoveredModel>,
}

impl HarnessSyncParams {
    pub(crate) fn gateway_models(&self) -> impl Iterator<Item = (&str, &str, u64)> {
        let mut seen = std::collections::HashSet::new();
        self.discovered_models
            .iter()
            .map(|model| {
                let id = strip_agy_provider_prefix(&model.id);
                let name = if model.display_name.is_empty() {
                    id
                } else {
                    &model.display_name
                };
                (id, name, model.context_limits().0)
            })
            .chain(
                [&self.primary_model, &self.fast_model]
                    .into_iter()
                    .map(|model| {
                        let id = strip_agy_provider_prefix(model);
                        (id, id, liftgate_types::model::context_limits(id).0)
                    }),
            )
            .filter(move |(id, _, _)| !id.is_empty() && seen.insert(*id))
    }
}

/// Strips an optional `agy/` provider prefix from a model selector (`agy/gemini-4-carbon-high` -> `gemini-4-carbon-high`).
#[must_use]
pub fn strip_agy_provider_prefix(model: &str) -> &str {
    model
        .trim()
        .strip_prefix("agy/")
        .unwrap_or_else(|| model.trim())
}

/// Selects the fast auxiliary model for harness background/subagent tasks, skipping Gemini 3.8 Flash.
#[must_use]
pub fn resolve_fast_model(
    explicit_fast: Option<&str>,
    primary_model: &str,
    discovered: &[DiscoveredModel],
) -> String {
    if let Some(exp) = explicit_fast.map(str::trim).filter(|s| !s.is_empty()) {
        return exp.to_owned();
    }
    let available: Vec<_> = discovered
        .iter()
        .map(DiscoveredModel::to_available_model)
        .collect();
    let fallback = ModelId::try_new(primary_model).unwrap_or_else(|_| ModelId::fallback_fast());
    select_fastest_gemini_model(&available, &fallback)
        .as_str()
        .to_owned()
}
