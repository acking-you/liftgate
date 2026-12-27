//! What keeps Grok's own tools off the gateway's machine, and what Grok does not take whole.
//!
//! Grok gives its model a shell, file tools, subagents and the user's own MCP servers. Grok 2 no
//! longer heeds the tool list in `_meta.agentProfile`. Its permission rules do hold, whichever
//! mode it runs in. It reads them from the folder a session runs in, so Liftgate gives its Grok
//! sessions folders of their own.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::stdio_rpc::StdioSpawnConfig;

/// The longest tool result Grok passes on. It puts a longer one into a file, and the rules keep
/// files from the model.
pub const MAX_RESULT_BYTES: usize = 40_000;

/// How long Grok may take to list the user's MCP servers. It takes a tenth of a second.
const LISTS_WITHIN: Duration = Duration::from_secs(5);

/// What every Grok process is started with.
pub const ENV: [(&str, &str); 19] = [
    // The rules count, whatever folders the user trusts.
    ("GROK_FOLDER_TRUST", "0"),
    // Tools that only Grok itself would use.
    ("GROK_SUBAGENTS", "0"),
    ("GROK_WORKFLOWS", "0"),
    ("GROK_WRITE_FILE", "0"),
    ("GROK_GOAL", "0"),
    ("GROK_MEMORY", "0"),
    ("GROK_DAEMON_FEEDBACK_DRAFTS", "0"),
    // The connectors of the account.
    ("GROK_MANAGED_MCPS_ENABLED", "0"),
    ("GROK_MANAGED_MCP_GATEWAY_TOOLS_ENABLED", "0"),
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

/// The names of the MCP servers that the user set up for Grok, in its settings or with plugins.
/// `None` when this Grok cannot tell. `folder` must not hide any with settings of its own.
pub async fn own_servers(launch: &StdioSpawnConfig, folder: &Path) -> Option<Vec<String>> {
    let mut list = launch.command();
    list.args(["inspect", "--json"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::job::spawn_group(list).ok()?;
    let _group = crate::job::ProcessGroupGuard::attach(&child).ok()?;
    let mut stdout = child.stdout.take()?;
    const MAX_REPORT: u64 = 4 * 1024 * 1024;
    let mut report = Vec::new();
    tokio::time::timeout(LISTS_WITHIN, async {
        let count = (&mut stdout)
            .take(MAX_REPORT + 1)
            .read_to_end(&mut report)
            .await
            .ok()?;
        if count as u64 > MAX_REPORT {
            return None;
        }
        child.wait().await.ok()
    })
    .await
    .ok()??;
    let report: Value = serde_json::from_slice(&report).ok()?;
    let servers = report.get("mcpServers")?.as_array()?;
    let names = servers
        .iter()
        .filter_map(|server| server.get("name")?.as_str());
    Some(names.map(str::to_owned).collect())
}

/// The `.grok/config.toml` of a session's folder. A tool that it denies returns an error, and the
/// model goes on. Without `lg` the gateway's server is not in the session, and a server of that
/// name is one of the user's own. The `own_servers` are left out of the session.
#[must_use]
pub fn session_rules(web: bool, lg: bool, own_servers: &[String]) -> String {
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
    let mut rules = format!(
        "# Written by Liftgate for its Grok sessions. Only the client's tools may run.\n\
         [permission]\nallow = {allow:?}\ndeny = {deny:?}\n"
    );
    for name in own_servers {
        // The entry of that name would also switch the gateway's server off, which takes the place
        // of the user's anyway.
        if lg && name == "lg" {
            continue;
        }
        // Grok ignores an entry that does not say how to reach the server. A string is written
        // like in JSON.
        let name = Value::from(name.as_str());
        rules += &format!("[mcp_servers.{name}]\nenabled = false\ncommand = \"none\"\n");
    }
    rules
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
