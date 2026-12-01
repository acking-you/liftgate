use super::*;

/// Built-in tools a `codex app-server` thread may register. Codex silently *skips* a dynamic tool
/// whose name is already registered (`ToolRegistry::register_external`), so a caller tool with
/// one of these names would be shadowed by the app-server's own sandboxed built-in.
const CODEX_BUILTIN_TOOL_NAMES: [&str; 27] = [
    "apply_patch",
    "exec",
    "exec_command",
    "write_stdin",
    "shell",
    "local_shell",
    "unified_exec",
    "update_plan",
    "view_image",
    "web_search",
    "tool_search",
    "request_user_input",
    "request_permissions",
    "spawn_agent",
    "send_message",
    "wait",
    "wait_agent",
    "list_agents",
    "interrupt_agent",
    "list_mcp_resources",
    "list_mcp_resource_templates",
    "read_mcp_resource",
    "get_context_remaining",
    "imagegen",
    "new_context",
    "wait_for_environment",
    "js_repl",
];

/// `codex app-server` dynamic tool names must match `^[a-zA-Z0-9_-]+$` (≤ 128 chars).
const CODEX_DYNAMIC_TOOL_NAME_MAX_LEN: usize = 128;

fn needs_codex_alias(name: &str) -> bool {
    name == "mcp"
        || name.starts_with("mcp__")
        || name.len() > CODEX_DYNAMIC_TOOL_NAME_MAX_LEN
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || CODEX_BUILTIN_TOOL_NAMES.contains(&name)
}

/// Renames caller tools that `codex app-server` would reject (`mcp`, `mcp__*`, invalid or overlong
/// identifiers) or shadow with a built-in (`apply_patch`, `update_plan`, …) to unique `lg_*`
/// aliases, in place. Returns `(alias, original)` pairs so calls can be mapped back.
pub fn alias_reserved_codex_tool_names(
    tools: &mut [StatefulClientToolSpec],
) -> Vec<(String, String)> {
    let mut taken: HashSet<String> = tools.iter().map(|t| t.name.clone()).collect();
    let mut aliases = Vec::new();
    for tool in tools.iter_mut() {
        if !needs_codex_alias(&tool.name) {
            continue;
        }
        let sanitized: String = tool
            .name
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .take(CODEX_DYNAMIC_TOOL_NAME_MAX_LEN - 8)
            .collect();
        let base = format!("lg_{sanitized}");
        let mut alias = base.clone();
        let mut n = 2usize;
        while taken.contains(&alias) {
            alias = format!("{base}_{n}");
            n = n.saturating_add(1);
        }
        taken.insert(alias.clone());
        aliases.push((alias.clone(), std::mem::replace(&mut tool.name, alias)));
    }
    aliases
}

/// Developer note mapping aliased caller tools back to the names the harness instructions use.
#[must_use]
pub fn codex_tool_alias_note(aliases: &[(String, String)]) -> Option<String> {
    if aliases.is_empty() {
        return None;
    }
    let list: Vec<String> = aliases
        .iter()
        .map(|(alias, original)| format!("`{alias}` is the caller's `{original}`"))
        .collect();
    Some(format!(
        "<caller_tool_aliases>\nSome caller tools are exposed under gateway aliases; call them by the alias wherever instructions mention the original name: {}.\n</caller_tool_aliases>",
        list.join(", ")
    ))
}

/// Returns `true` when `program` refers to xAI's official `grok` / `grok-build` CLI.
#[must_use]
pub fn is_grok_cli_program(program: &Path) -> bool {
    program
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.to_ascii_lowercase().starts_with("grok"))
}
