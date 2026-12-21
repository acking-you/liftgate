//! Zero-cost [`HarnessToolProfile`] tuned for OpenAI Codex CLI & Codex App (`app-server`).

mod commands;
pub(crate) use commands::CommandBatch;

use std::borrow::Cow;
use std::collections::HashMap;

use liftgate_types::{
    canonical::CanonicalToolSpec,
    session_key::{
        CodexExecTools, CodexToolAccess, McpOrchestratorContract, is_code_mode_custom_exec,
        is_code_mode_orchestrator_tool, is_codex_exec_orchestrator_tool, is_codex_wait_tool,
        split_code_mode_ts_declaration,
    },
};

use crate::{
    budget::VirtualizerBudget,
    profile::{
        HarnessToolProfile, ToolPlacement, ascii_lowercase_cow, count_fallback_prefix_stems,
        normalize_namespace_slug, split_mcp_server_and_action,
    },
};

/// Zero-sized compile-time profile optimized for OpenAI Codex CLI & Codex App.
///
/// ### Codex-Specific Optimizations
/// 1. **Code Mode (`exec` + `wait`)**: Guaranteed Tier-0 Eager slots; raw JS `exec` unwrapped via
///    `"code"` and non-orchestrator `exec tool declaration:` TypeScript blocks dehydrated out of
///    wire `tools/list` while preserved verbatim in 0-RTT `search_client_tools`.
/// 2. **Core PTY & Workspace Pair**: `exec_command`, `write_stdin`, `local_shell` / `shell`
///    variants, `view_image`, `update_plan`, and `tool_search` stay 1:1 Direct Eager.
/// 3. **Codex Apps & Built-in Families**: Strips `mcp__codex_apps__` cleanly (`ns__github`,
///    `ns__linear`, `ns__slack`), groups `mcp__codex_tui` / `mcp__node_repl`, keeps
///    the desktop UI REPL direct when available,
///    and unifies both dotted (`multi_agent_v1.*`, `clock.*`) and top-level un-namespaced Codex
///    families (`spawn_agent`..`close_agent`, `request_user_input*`, `get_goal*`, `js_repl*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodexToolProfile;

const _: () = assert!(
    std::mem::size_of::<CodexToolProfile>() == 0,
    "CodexToolProfile must remain a zero-sized type"
);

impl HarnessToolProfile for CodexToolProfile {
    const ID: &'static str = "codex";
    const BUDGET: VirtualizerBudget = VirtualizerBudget::CODEX_AGY_ACP;
    type Prepass = HashMap<String, usize>;

    fn build_prepass(self, tools: &[CanonicalToolSpec]) -> Self::Prepass {
        count_fallback_prefix_stems(tools)
    }

    fn classify_tool<'a>(
        self,
        spec: &'a CanonicalToolSpec,
        fallback_stem_counts: &HashMap<String, usize>,
    ) -> ToolPlacement<'a> {
        let name = spec.name.as_str();

        if is_code_mode_custom_exec(spec) {
            return ToolPlacement::Orchestrator {
                custom_unwrap_key: Some("code"),
            };
        }
        if is_codex_wait_tool(spec) || is_code_mode_orchestrator_tool(spec) {
            return ToolPlacement::Orchestrator {
                custom_unwrap_key: None,
            };
        }

        match name {
            "exec_command" => return ToolPlacement::CoreDirect { rank: 0 },
            "write_stdin" => return ToolPlacement::CoreDirect { rank: 1 },
            "apply_patch" => return ToolPlacement::CoreDirect { rank: 2 },
            "__codex_local_shell" | "shell" | "shell_command" | "container.exec" => {
                return ToolPlacement::CoreDirect { rank: 3 };
            }
            "view_image" => return ToolPlacement::CoreDirect { rank: 4 },
            "update_plan" => return ToolPlacement::CoreDirect { rank: 5 },
            "tool_search" | "__codex_tool_search" => {
                return ToolPlacement::CoreDirect { rank: 6 };
            }
            "list_agent_models" => return ToolPlacement::CoreDirect { rank: 9 },
            _ => {}
        }

        // Keep the native wait, collaboration and desktop schemas visible even
        // when a large collection of connectors is virtualized.
        if let Some((ns, action)) = name.split_once('.').or_else(|| name.rsplit_once("__")) {
            match (ns, action) {
                ("clock", "sleep") | ("codex_app" | "mcp__codex_app", "update_up_next") => {
                    return ToolPlacement::CoreDirect { rank: 6 };
                }
                // This persistent REPL owns the browser and app handles. A
                // namespace hub hides its first-call and permission contract.
                ("mcp__cua_repl", "js" | "js_reset") => {
                    return ToolPlacement::CoreDirect { rank: 7 };
                }
                (
                    "collaboration",
                    "spawn_agent" | "send_message" | "followup_task" | "wait_agent" | "list_agents"
                    | "interrupt_agent",
                ) => {
                    return ToolPlacement::CoreDirect { rank: 7 };
                }
                (
                    "codex_app" | "mcp__codex_app",
                    "list_threads"
                    | "read_thread"
                    | "create_thread"
                    | "send_message_to_thread"
                    | "wait_threads",
                ) => {
                    return ToolPlacement::CoreDirect { rank: 8 };
                }
                _ => {}
            }
        }

        if let Some(after_mcp) = name.strip_prefix("mcp__") {
            let trimmed = after_mcp
                .strip_prefix("codex_apps__")
                .or_else(|| after_mcp.strip_prefix("claude_ai_"))
                .unwrap_or(after_mcp);
            if let Some((ns_raw, action_raw)) = split_mcp_server_and_action(trimmed) {
                return ToolPlacement::Namespaced {
                    namespace: normalize_namespace_slug(ns_raw),
                    action: Cow::Borrowed(action_raw),
                };
            }
            if let Some((srv, action_raw)) = trimmed.split_once('_')
                && !srv.is_empty()
                && !action_raw.is_empty()
                && fallback_stem_counts
                    .get(&format!("mcp1:{}", srv.to_ascii_lowercase()))
                    .copied()
                    .unwrap_or(0)
                    >= 2
            {
                return ToolPlacement::Namespaced {
                    namespace: normalize_namespace_slug(srv),
                    action: Cow::Borrowed(action_raw),
                };
            }
        }

        if let Some((ns_raw, action_raw)) = name.split_once('.')
            && !ns_raw.is_empty()
            && !action_raw.is_empty()
        {
            return ToolPlacement::Namespaced {
                namespace: ascii_lowercase_cow(ns_raw),
                action: Cow::Borrowed(action_raw),
            };
        }

        match name {
            "list_agents" | "send_message" | "followup_task" | "interrupt_agent" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("collaboration"),
                    action: Cow::Borrowed(name),
                };
            }
            "get_context_remaining" | "new_context" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("context"),
                    action: Cow::Borrowed(name),
                };
            }
            "spawn_agent" | "send_input" | "wait_agent" | "resume_agent" | "close_agent" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("multi_agent_v1"),
                    action: Cow::Borrowed(name),
                };
            }
            "request_user_input" | "request_user_input_async" | "send_message_to_user_async" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("user_input"),
                    action: Cow::Borrowed(name),
                };
            }
            "get_goal" | "create_goal" | "update_goal" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("goals"),
                    action: Cow::Borrowed(name),
                };
            }
            "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("mcp_resources"),
                    action: Cow::Borrowed(name),
                };
            }
            "js_repl" | "js_repl_reset" => {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Borrowed("js_repl"),
                    action: Cow::Borrowed(name),
                };
            }
            _ => {}
        }

        if let Some((stem, rest)) = name.split_once('_')
            && stem.len() >= 3
            && !rest.is_empty()
        {
            let key = stem.to_ascii_lowercase();
            if fallback_stem_counts.get(&key).copied().unwrap_or(0) >= 3 {
                return ToolPlacement::Namespaced {
                    namespace: Cow::Owned(key),
                    action: Cow::Borrowed(name),
                };
            }
        }

        ToolPlacement::Standalone { backfill_rank: 16 }
    }

    fn orchestrator_prompt_contract<'a>(
        self,
        spec: &CanonicalToolSpec,
        mcp_name: &'a str,
        _has_folded_tools: bool,
        client_tools: &[CanonicalToolSpec],
    ) -> Option<McpOrchestratorContract<'a>> {
        is_codex_exec_orchestrator_tool(spec).then(|| McpOrchestratorContract::CodexExec {
            mcp_name,
            tools: exec_tools(
                spec.description.as_deref().unwrap_or_default(),
                client_tools,
            ),
            has_thread_tools: spec.description.as_deref().is_some_and(|description| {
                description.contains("ALL_TOOLS")
                    && description.contains("mcp__codex_app__list_threads")
            }),
            nested_image_tool: spec.description.as_deref().and_then(|description| {
                if client_tools
                    .iter()
                    .any(|t| liftgate_types::canonical::is_liftgate_image_tool(&t.name))
                {
                    return None;
                }
                [
                    "mcp__liftgate_images__liftgate_generate_image",
                    "mcp__liftgate__liftgate_generate_image",
                ]
                .into_iter()
                .find(|name| description.contains(name))
            }),
        })
    }

    fn compact_runtime_help(self, spec: &CanonicalToolSpec, description: &mut String) {
        // Match the published V8 preamble exactly, after blank lines have
        // been collapsed. Keep custom instructions and future helpers intact.
        const HEADER: &str = include_str!("codex_exec_v8.txt");
        let header = HEADER.trim_end();
        if is_codex_exec_orchestrator_tool(spec)
            && let Some(tail) = description.strip_prefix(header)
            && (tail.is_empty() || tail.starts_with('\n'))
        {
            description.replace_range(..header.len(), EXEC_HELP);
        }
    }

    fn search_aliases(self, _spec: &CanonicalToolSpec, namespace: Option<&str>) -> &'static str {
        match namespace {
            Some("github") => "pr pull request issue commit branch workflow actions review",
            Some("codex_app" | "thread_management" | "cloud_threads") => {
                "thread session chat history read create send message wait 会话 对话 消息"
            }
            Some("codex_tui") => "thread worktree fork archive",
            Some("multi_agent_v1" | "multi_agent_v2" | "collaboration") => {
                "subagent agent models spawn delegate followup interrupt wait status 子代理 协作"
            }
            Some("user_input") => "ask question clarify notify user message asynchronous",
            Some("context") => "tokens budget remaining window handoff",
            Some("clock") => "current time sleep timer wait duration",
            Some("goals") => "objective progress status completion",
            Some("mcp_resources") => "resource list template read server uri",
            Some("cua_repl") => {
                "computer desktop browser iab screenshot ui automation 浏览器 电脑操作 截图"
            }
            Some("node_repl" | "js_repl") => "javascript node repl eval",
            _ => "",
        }
    }
}

const EXEC_HELP: &str = "The code field runs raw JavaScript in a fresh async V8 module. No top-level return, require, Node, filesystem, network or console. Calls use await tools.name(objectOrString). Pending work is discarded on exit.
Optional first line `// @exec: {\"yield_time_ms\":30000,\"max_output_tokens\":10000}` (defaults).
text(value) appends text or JSON. image(item) and audio(item) accept matching MCP content blocks or base64 data URLs. generatedImage(result) accepts image_url and optional output_hint, no HTTP URLs.
store(key,value) persists JSON across cells in this session. load(key) returns undefined if absent. notify(value) sends immediate output. exit() ends the cell. Await timers set with setTimeout, cancel via clearTimeout. ALL_TOOLS lists names and descriptions. await yield_control() flushes output and continues.";

impl CodexToolProfile {
    /// A change to an exec declaration can add or remove a binding even
    /// though the list of top-level tool names stays exactly the same.
    pub fn append_binding_changes(
        self,
        out: &mut String,
        previous: &[CanonicalToolSpec],
        current: &[CanonicalToolSpec],
    ) {
        use std::fmt::Write as _;

        let bindings = |tools: &[CanonicalToolSpec]| {
            let exec = tools.iter().find(|t| is_codex_exec_orchestrator_tool(t))?;
            Some((
                exec_tools(exec.description.as_deref().unwrap_or_default(), tools),
                CommandBatch::detect(exec, tools).map(CommandBatch::summary),
            ))
        };
        let (Some((old, before)), Some((new, after))) = (bindings(previous), bindings(current))
        else {
            return;
        };
        // A change in required fields can remove the shorthand even if
        // the same tools remain callable from JavaScript.
        if before != after {
            out.push_str("Codex exec inputs changed. ");
            out.push_str(after.unwrap_or("Only JavaScript in `code` is available.\n"));
        }
        for (name, before, after) in [
            (
                "tools.exec_command",
                old.command.nested(),
                new.command.nested(),
            ),
            ("tools.write_stdin", old.stdin.nested(), new.stdin.nested()),
            ("tools.apply_patch", old.patch.nested(), new.patch.nested()),
            ("tools.update_plan", old.plan.nested(), new.plan.nested()),
            (
                "tools.view_image",
                old.view_image.nested(),
                new.view_image.nested(),
            ),
            ("tools.mcp__cua_repl__js", old.nested_cua, new.nested_cua),
            ("image()", old.image, new.image),
            ("store()/load()", old.storage, new.storage),
        ] {
            if before != after {
                let state = if after {
                    "now available"
                } else {
                    "no longer available"
                };
                let _ = writeln!(out, "Inside Codex exec, `{name}` is {state}.");
            }
        }
    }
}

fn exec_tools(exec: &str, client_tools: &[CanonicalToolSpec]) -> CodexExecTools {
    let access = |name: &str| {
        let direct = client_tools.iter().find(|t| t.name == name);
        let footer = tool_declaration(direct);
        let nested =
            footer.is_some_and(|ts| declares_binding(ts, name)) || declares_binding(exec, name);
        match (direct.is_some(), nested) {
            (true, true) => CodexToolAccess::Both,
            (true, false) => CodexToolAccess::Direct,
            (false, true) => CodexToolAccess::Nested,
            (false, false) => CodexToolAccess::Unavailable,
        }
    };
    CodexExecTools {
        command: access("exec_command"),
        stdin: access("write_stdin"),
        patch: access("apply_patch"),
        plan: access("update_plan"),
        view_image: access("view_image"),
        nested_cua: exec
            .lines()
            .any(|line| method_args(line, "mcp__cua_repl__js").is_some()),
        image: exec.contains("`image("),
        wait: client_tools.iter().any(is_codex_wait_tool),
        storage: exec.contains("`store(") && exec.contains("`load("),
    }
}

fn tool_declaration(spec: Option<&CanonicalToolSpec>) -> Option<&str> {
    spec.and_then(|t| t.description.as_deref())
        .and_then(|desc| split_code_mode_ts_declaration(desc).1)
}

fn method_args<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.trim_start()
        .strip_prefix("declare const tools: { ")?
        .strip_prefix(name)?
        .strip_prefix('(')
}

// The generic exec prologue shows an example even when a tool isn't enabled.
// Read declarations, never a substring in an example or a similarly named MCP tool.
fn declares_binding(desc: &str, name: &str) -> bool {
    desc.lines().any(|line| {
        let line = line.trim();
        line.strip_prefix("### `").and_then(|s| s.strip_suffix('`')) == Some(name)
            || method_args(line, name).is_some()
    })
}
