//! Zero-cost [`HarnessToolProfile`] specialized for DeepSeek Harness (`dsh` / `@deepseek-ai/dsh`).
//!
//! Models DeepSeek Harness's plugin-modular tool catalog (`packages/*/tool-*`) and PTC runtime:
//! - Tier 0: `@deepseek-ai/dsh-tool-registry-ptc` `run_code` (`{ code, description }`,
//!   `await tools.<name>(args)`, `inspect(...)` in the TypeScript REPL);
//! - Tier 1: Core coding & delegation tools (`bash` / `pwsh`, `read` / `read_image`, `edit` /
//!   `apply_patch` / `str_replace_editor`, `write`, `grep` / `glob` / `lsp`, `subagent` /
//!   `wait_agent`, `todo_write` / `ask_user_question` / `exit_plan_mode` / `skill`, `web_search` /
//!   `web_fetch`);
//! - Tier 2: Semantic `dsh` plugin capability families (`ns__subagents`, `ns__jobs`,
//!   `ns__terminal`, `ns__goals`, `ns__schedule`, `ns__team`, `ns__session`, `ns__stagehand`,
//!   `ns__im`, `ns__document`, `ns__worktree`, `ns__plugins`, `ns__mcp_resources`, and
//!   `mcp__<server>__<tool>` -> `ns__<server>`);
//! - V4A `apply_patch` preflight & repair: `dsh-tool-fs`'s `apply_patch` carries V4A hunks inside
//!   JSON `{ "input": "*** Begin Patch..." }`, mapped via `V4aPatchContract::JsonField("input")`.

use std::borrow::Cow;
use std::collections::HashMap;

use liftgate_types::{
    canonical::{CanonicalToolKind, CanonicalToolSpec},
    session_key::{
        McpOrchestratorContract, is_code_mode_orchestrator_tool, is_dsh_run_code_orchestrator_tool,
    },
};

use crate::profile::{
    HarnessToolProfile, ToolPlacement, V4aPatchContract, default_apply_patch_v4a_contract,
    json_schema_declares_property, normalize_namespace_slug, split_mcp_server_and_action,
};

/// Prepass counts for multi-action `dsh` plugin families so singleton tools stay standalone unless
/// at least 2 family members are declared.
#[derive(Clone, Debug, Default)]
pub struct DshCatalogPrepass {
    family_counts: HashMap<&'static str, usize>,
    custom_stems: HashMap<String, usize>,
}

fn classify_dsh_builtin_family(name: &str) -> Option<&'static str> {
    match name {
        "interrupt_agent"
        | "list_agents"
        | "send_message"
        | "list_subagent_models"
        | "subagent_oar" => Some("subagents"),
        "job_list" | "job_output" | "job_kill" => Some("jobs"),
        "terminal_open" | "terminal_read" | "terminal_send" | "terminal_close"
        | "terminal_list" | "terminal_signal" | "user_terminal_list" | "user_terminal_read" => {
            Some("terminal")
        }
        "create_goal" | "get_goal" | "update_goal" => Some("goals"),
        "schedule_create" | "schedule_edit" | "schedule_list" | "schedule_view" => Some("schedule"),
        "team_task_create" | "team_task_get" | "team_task_list" | "team_task_update" => {
            Some("team")
        }
        "list_session"
        | "list_workspace"
        | "session_event_read"
        | "session_event_search"
        | "session_event_trace"
        | "session_search"
        | "session_trace"
        | "session_send_message" => Some("session"),
        "document_convert" | "document_recalculate" | "document_render" => Some("document"),
        "enter_worktree" | "exit_worktree" => Some("worktree"),
        "plugin_manager" | "plugin_market" | "cordis_inspect" => Some("plugins"),
        "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource" => {
            Some("mcp_resources")
        }
        _ if name.starts_with("stagehand_") => Some("stagehand"),
        _ if name.starts_with("im_") => Some("im"),
        _ => None,
    }
}

/// Zero-sized compile-time profile optimized for DeepSeek Harness (`dsh`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DshToolProfile;

const _: () = assert!(
    std::mem::size_of::<DshToolProfile>() == 0,
    "DshToolProfile must remain a zero-sized type"
);

impl HarnessToolProfile for DshToolProfile {
    const ID: &'static str = "dsh";

    type Prepass = DshCatalogPrepass;

    fn build_prepass(self, tools: &[CanonicalToolSpec]) -> Self::Prepass {
        let mut prepass = DshCatalogPrepass::default();
        for spec in tools {
            let name = spec.name.as_str();
            if let Some(fam) = classify_dsh_builtin_family(name) {
                *prepass.family_counts.entry(fam).or_insert(0) += 1;
                continue;
            }
            if !name.starts_with("mcp__")
                && !name.contains('.')
                && let Some((stem, rest)) = name.split_once('_')
                && stem.len() >= 2
                && !rest.is_empty()
            {
                *prepass
                    .custom_stems
                    .entry(stem.to_ascii_lowercase())
                    .or_insert(0) += 1;
            }
        }
        prepass
    }

    fn classify_tool<'a>(
        self,
        spec: &'a CanonicalToolSpec,
        prepass: &DshCatalogPrepass,
    ) -> ToolPlacement<'a> {
        let name = spec.name.as_str();

        if is_dsh_run_code_orchestrator_tool(spec) || is_code_mode_orchestrator_tool(spec) {
            return ToolPlacement::Orchestrator {
                custom_unwrap_key: None,
            };
        }

        match name {
            "bash" | "pwsh" => return ToolPlacement::CoreDirect { rank: 0 },
            "read" | "read_image" => return ToolPlacement::CoreDirect { rank: 1 },
            "edit" | "apply_patch" | "str_replace_editor" => {
                return ToolPlacement::CoreDirect { rank: 2 };
            }
            "write" => return ToolPlacement::CoreDirect { rank: 3 },
            "grep" | "glob" | "lsp" => return ToolPlacement::CoreDirect { rank: 4 },
            "subagent" | "wait_agent" => return ToolPlacement::CoreDirect { rank: 5 },
            "todo_write" | "ask_user_question" | "exit_plan_mode" | "skill" => {
                return ToolPlacement::CoreDirect { rank: 6 };
            }
            "web_search" | "web_fetch" => return ToolPlacement::CoreDirect { rank: 7 },
            _ => {}
        }

        if let Some(after_mcp) = name.strip_prefix("mcp__")
            && let Some((ns_raw, action_raw)) = split_mcp_server_and_action(after_mcp)
        {
            return ToolPlacement::Namespaced {
                namespace: normalize_namespace_slug(ns_raw),
                action: Cow::Borrowed(action_raw),
            };
        }

        if let Some(fam) = classify_dsh_builtin_family(name)
            && prepass.family_counts.get(fam).copied().unwrap_or(0) >= 2
        {
            return ToolPlacement::Namespaced {
                namespace: Cow::Borrowed(fam),
                action: Cow::Borrowed(name),
            };
        }

        if let Some((ns_raw, action_raw)) = name.split_once('.')
            && !ns_raw.is_empty()
            && !action_raw.is_empty()
        {
            return ToolPlacement::Namespaced {
                namespace: normalize_namespace_slug(ns_raw),
                action: Cow::Borrowed(action_raw),
            };
        }

        match name {
            "present" | "workflow" | "ralph" | "load_workspace_dependencies" => {
                return ToolPlacement::Standalone { backfill_rank: 12 };
            }
            _ => {}
        }

        if let Some((stem, rest)) = name.split_once('_')
            && stem.len() >= 2
            && !rest.is_empty()
        {
            let key = stem.to_ascii_lowercase();
            if prepass.custom_stems.get(&key).copied().unwrap_or(0) >= 3 {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Owned(key),
                    action: Cow::Borrowed(name),
                };
            }
        }

        ToolPlacement::Standalone { backfill_rank: 20 }
    }

    fn orchestrator_prompt_contract<'a>(
        self,
        spec: &CanonicalToolSpec,
        mcp_name: &'a str,
        _has_folded_tools: bool,
        _client_tools: &[CanonicalToolSpec],
    ) -> Option<McpOrchestratorContract<'a>> {
        is_dsh_run_code_orchestrator_tool(spec).then(|| McpOrchestratorContract::DshRunCode {
            mcp_name,
            repl: spec.description.as_deref().is_some_and(|desc| {
                desc.contains("inspect(")
                    && (desc.contains("REPL") || desc.contains("top-level return is not supported"))
            }),
        })
    }

    fn v4a_patch_contract(self, spec: &CanonicalToolSpec) -> Option<V4aPatchContract> {
        if spec.name == "apply_patch"
            && let CanonicalToolKind::Function { parameters_json } = &spec.kind
            && json_schema_declares_property(parameters_json, "input")
        {
            return Some(V4aPatchContract::JsonField("input"));
        }
        default_apply_patch_v4a_contract(spec)
    }

    fn search_aliases(self, _spec: &CanonicalToolSpec, namespace: Option<&str>) -> &'static str {
        match namespace {
            Some("subagents") => "agent delegate spawn interrupt parallel message",
            Some("jobs") => "background process stdout kill status",
            Some("terminal") => "pty shell interactive tty session",
            Some("session") => "history transcript trace events workspace",
            Some("stagehand") => "browser navigate click screenshot extract web",
            Some("goals") => "objective milestone long-running",
            Some("schedule") => "cron timer recurring",
            Some("team") => "swarm task board collaborate",
            _ => "",
        }
    }
}
