//! What keeps Grok's own tools off the gateway's machine, and what Grok does not take whole.
//!
//! Grok gives its model a shell, file tools, subagents and the user's own MCP servers. Grok 2 no
//! longer heeds the tool list in `_meta.agentProfile`. Its permission rules do hold, whichever
//! mode it runs in. It reads them from the folder a session runs in, so Liftgate gives its Grok
//! sessions folders of their own.

use serde_json::Value;

/// The longest tool result Grok passes on. It puts a longer one into a file, and the rules keep
/// files from the model.
pub const MAX_RESULT_BYTES: usize = 40_000;

/// What every Grok process is started with.
pub const ENV: [(&str, &str); 17] = [
    // The rules count, whatever folders the user trusts.
    ("GROK_FOLDER_TRUST", "0"),
    // Tools that only Grok itself would use.
    ("GROK_SUBAGENTS", "0"),
    ("GROK_WORKFLOWS", "0"),
    ("GROK_WRITE_FILE", "0"),
    ("GROK_GOAL", "0"),
    ("GROK_MEMORY", "0"),
    ("GROK_DAEMON_FEEDBACK_DRAFTS", "0"),
    // What the user set up for other agents.
    ("GROK_CLAUDE_AGENTS_ENABLED", "0"),
    ("GROK_CLAUDE_HOOKS_ENABLED", "0"),
    ("GROK_CLAUDE_MCPS_ENABLED", "0"),
    ("GROK_CLAUDE_RULES_ENABLED", "0"),
    ("GROK_CLAUDE_SKILLS_ENABLED", "0"),
    ("GROK_CURSOR_AGENTS_ENABLED", "0"),
    ("GROK_CURSOR_HOOKS_ENABLED", "0"),
    ("GROK_CURSOR_MCPS_ENABLED", "0"),
    ("GROK_CURSOR_RULES_ENABLED", "0"),
    ("GROK_CURSOR_SKILLS_ENABLED", "0"),
];

/// The `.grok/config.toml` of a session's folder. A tool that it denies returns an error, and the
/// model goes on. Without `lg` the gateway's server is not in the session, and a server of that
/// name is one of the user's own.
#[must_use]
pub fn session_rules(web: bool, lg: bool) -> String {
    const WEB: [&str; 2] = ["WebSearch", "WebFetch"];
    let mut allow = Vec::new();
    let mut deny = vec!["Bash", "Read", "Edit", "Grep"];
    if lg {
        allow.push("MCPTool(lg__*)");
        // A deny rule has no exceptions. Together these match every server but `lg`.
        deny.extend(["MCPTool([!l]*)", "MCPTool(l[!g]*)"]);
        deny.extend(["MCPTool(lg[!_]*)", "MCPTool(lg_[!_]*)"]);
    } else {
        deny.push("MCPTool(*)");
    }
    if web { &mut allow } else { &mut deny }.extend(WEB);
    format!(
        "# Written by Liftgate for its Grok sessions. Only the client's tools may run.\n\
         [permission]\nallow = {allow:?}\ndeny = {deny:?}\n"
    )
}

/// Whether an ACP agent asks to call one of the client's tools. Everything else would run on the
/// gateway's machine.
pub(crate) fn asks_for_client_tool(call: &Value) -> bool {
    let text = |pointer| call.pointer(pointer).and_then(Value::as_str);
    let title = text("/title").or_else(|| text("/name")).unwrap_or_default();
    if text("/_meta/x.ai~1tool/namespace").is_some_and(|name| name.eq_ignore_ascii_case("mcp")) {
        return true;
    }
    match text("/_meta/x.ai~1tool/name") {
        Some("search_tool") => true,
        Some("use_tool") => {
            let tool = text("/rawInput/tool_name").unwrap_or(title);
            tool.starts_with("lg__") || tool == "use_tool"
        }
        // The title proves nothing here: a model can call a subagent `lg__exec`.
        Some(_) => false,
        None => {
            ["mcp_", "lg__", "lg:", "lg/"]
                .iter()
                .any(|prefix| title.starts_with(prefix))
                || matches!(title, "use_tool" | "search_tool")
        }
    }
}
