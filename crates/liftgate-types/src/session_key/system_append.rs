//! `_meta.antigravity.systemPrompt.append` builders and incremental `<client_tools_update>` deltas.

use crate::canonical::{CanonicalToolKind, CanonicalToolSpec};

use super::codemode::{
    MAX_CODE_MODE_TOOL_DESC_BYTES, MAX_SLIM_CODE_MODE_TOOL_DESC_BYTES, McpOrchestratorContract,
    collapse_tool_description, compact_code_mode_tool_description, compact_json_schema,
    compact_tool_description, is_code_mode_orchestrator_tool,
};
use super::prompt_plan::MAX_TOOL_DIRECTIVE_BYTES;
use super::spill::{
    NoopSpillSink, TruncationSpillSink, compact_middle_chars, truncate_head_tail_lines_with_spill,
};
use super::{strip_billing_noise, strip_tag_blocks};

/// Markdown tool list shared by the XML/MCP bridge prompts and the dashboard trace.
pub const AGY_FORBIDDEN_HOST_TOOLS: &str = "`read_file`, `write_file`, `edit_file`, `run_command`, \
    `manage_task`, `update_steps`, `ask_question`, `list_resources`, `read_resource`, \
    `invoke_subagent`, `define_subagent`, `manage_subagents`, `run_workflow`, `swarm`, \
    `schedule`, `send_message`";

/// Internal tool name used when OpenAI Codex declares built-in `{"type": "local_shell"}`.
pub const INTERNAL_CODEX_LOCAL_SHELL_TOOL: &str = "__codex_local_shell";

/// Canonical tool name used when OpenAI Codex declares built-in `{"type": "tool_search"}`.
pub const INTERNAL_CODEX_TOOL_SEARCH_TOOL: &str = "tool_search";

/// Server-executed web-tool mode flags passed into `build_session_system_append`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "groups the four orthogonal server-side web-search and web-fetch flags"
)]
pub struct WebToolBridgeConfig {
    pub enable_native_web_search: bool,
    pub force_native_web_search: bool,
    pub enable_native_web_fetch: bool,
    pub force_native_web_fetch: bool,
}

fn serialize_full_client_tools_catalog(tools: &[&CanonicalToolSpec]) -> String {
    let items: Vec<serde_json::Value> = tools
        .iter()
        .map(|tool| match &tool.kind {
            CanonicalToolKind::Function { parameters_json } => {
                let params = serde_json::from_str::<serde_json::Value>(parameters_json)
                    .unwrap_or_else(|_| serde_json::Value::String(parameters_json.clone()));
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "invocation": "xml_json_arguments",
                    "parameters": params,
                })
            }
            CanonicalToolKind::Custom { format_json } => {
                let fmt = format_json.as_deref().map(|raw| {
                    serde_json::from_str::<serde_json::Value>(raw)
                        .unwrap_or_else(|_| serde_json::Value::String(raw.to_owned()))
                });
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "invocation": "xml_freeform_input",
                    "format": fmt,
                })
            }
        })
        .collect();
    serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_owned())
}

fn compact_caller_system<S: TruncationSpillSink>(raw_sys: &str, spill: &mut S) -> String {
    let cleaned = strip_billing_noise(raw_sys);
    let trimmed = cleaned.trim();
    if trimmed.len() <= 24_000 {
        return trimmed.to_owned();
    }
    let without_examples = strip_tag_blocks(trimmed, "<examples>", "</examples>");
    let without_single = strip_tag_blocks(&without_examples, "<example>", "</example>");
    let compacted = without_single.trim();
    if compacted.len() < trimmed.len()
        && let Some(path) = spill.spill_truncated_content("caller system instructions", trimmed)
    {
        return format!(
            "{compacted}\n[Gateway omitted inline <example> blocks from caller system instructions; full original instructions saved locally at `{path}`.]"
        );
    }
    compacted.to_owned()
}

/// Wire tool descriptor serialized in MCP `tools/list` responses.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct McpWireTool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub input_schema: serde_json::Value,
}

/// Native loopback MCP bridge tool partition passed when constructing `_meta.antigravity.systemPrompt.append`.
#[derive(Clone, Copy, Debug, Default)]
pub struct McpBridgePromptSpec<'a> {
    /// A bare clock tool can also belong to an unrelated MCP client.
    pub is_codex: bool,
    /// The final catalog, after aliasing, wrapping and virtualizing tools.
    pub wire_tools: &'a [McpWireTool],
    /// `(client_tool_name, mcp_tool_name)` pairs exposed natively on the loopback MCP server.
    pub bridged_tools: &'a [(String, String)],
    /// `(hub_mcp_name, namespace_label, action_count)` summaries when adaptive namespace
    /// virtualization (`ns__*`) is active on the loopback MCP server.
    pub virtualized_hubs: &'a [(String, String, usize)],
    /// Whether `search_client_tools` and `call_client_tool` are mounted.
    pub has_virtualized_dispatch: bool,
    /// Whether gateway-local 0-RTT `read_context_spill` is mounted.
    pub has_context_spill_reader: bool,
    /// Active Code Mode orchestrator contract supplied by the selected harness tool profile.
    pub orchestrator: Option<McpOrchestratorContract<'a>>,
}

/// The desktop host accepts a send before the destination finishes. A queued
/// worktree returns a temporary client ID instead of the normal host/thread pair.
const CODEX_THREAD_RULES: &str = "For declared desktop chat tools use `list_threads({mode:'history',hostId})` and `read_thread({hostId,threadId,includeTurns:true})`. Only on explicit user request, `create_thread({target,prompt})` starts a chat and `send_message_to_thread({hostId,threadId,prompt})` sends to an existing one. Put the text in `prompt`. A receipt confirms submission only. Use `wait_threads({targets:[{hostId,threadId}]})` with 1-8 distinct other targets. Pass a prior cursor as afterCursor, or use a queued clientThreadId alone. On timeout or error verify turnId via read_thread before retrying. Never duplicate a send.";

/// Render once for ACP, native HTTP and the dashboard, using the caller's tool names.
#[must_use]
pub fn orchestrator_contract_rules(contract: McpOrchestratorContract<'_>) -> String {
    let mut out = String::with_capacity(512);
    contract.append_rules(&mut out, "");
    out
}

impl McpOrchestratorContract<'_> {
    pub(crate) fn append_rules(self, out: &mut String, prefix: &str) {
        use std::fmt::Write as _;

        match self {
            Self::CodexExec {
                mcp_name,
                tools,
                has_thread_tools,
                nested_image_tool,
            } => {
                let _ = write!(
                    out,
                    "- Codex `{prefix}{mcp_name}` takes raw JavaScript in `code` (fresh V8, no Node, shell source or fences). Await declared `tools.<name>` calls. Emit with text(...) or image(...)."
                );
                if tools.command.nested() {
                    let _ = write!(
                        out,
                        "\n- Use one short `{prefix}{mcp_name}` cell for related reads, lookups and computation. Start at supplied paths. `const run = cmd => tools.exec_command({{cmd}})` (optional workdir, max_output_tokens) returns {{output:string, exit_code?:number, session_id?:number}}. Independent reads: `await Promise.all(cmds.map(run))`. Follow safe references in the same cell. Filter large data at source. Only parse complete successful output (a low cap can truncate JSON). Compute from r.output once. Emit just the answer, supporting facts or errors via text(), one excerpt per call."
                    );
                    if tools.storage {
                        out.push_str(" If the shape is unclear, store(key, data), show one sample and reuse load(key) next cell.");
                    }
                    if tools.command.direct() {
                        let _ = write!(
                            out,
                            " Prefer direct `{prefix}exec_command` for a standalone command, long build or interactive session."
                        );
                    }
                }
                if tools.plan.nested() {
                    out.push_str("\n- When planning is useful and allowed outside Plan Mode, include `await tools.update_plan({plan})` in work cells. For a short check, start with the first read and finish after verification in the same cell if possible. Use brief {step,status} items with at most one in_progress, others pending or completed. Skip redundant updates and acknowledgements.");
                } else if tools.plan.direct() {
                    let _ = write!(
                        out,
                        " For substantial work outside Plan Mode keep `{prefix}update_plan` current when allowed. Use at most one in_progress step and close verified steps."
                    );
                }
                if tools.wait {
                    let _ = write!(
                        out,
                        " Resume a yielded cell via `{prefix}wait` with cell_id."
                    );
                }
                if tools.stdin.direct() {
                    let _ = write!(
                        out,
                        " Poll a running command via `{prefix}write_stdin` with session_id."
                    );
                } else if tools.stdin.nested() {
                    out.push_str(" Poll a running command inside a cell with await tools.write_stdin({session_id, chars:''}).");
                }
                if tools.patch.direct() {
                    let _ = write!(out, " Edit with the direct `{prefix}apply_patch` schema.");
                } else if tools.patch.nested() {
                    out.push_str(
                        " For edits await tools.apply_patch(patch) with a raw patch string.",
                    );
                }
                if let Some(tool) = nested_image_tool {
                    let _ = write!(
                        out,
                        " For image generation pass size as WIDTHxHEIGHT, background as auto/opaque/transparent (colors go in prompt), output_format, n and reference_images for edits. Use `const r = await tools.{tool}(args); for (const c of r.content) {{ if (c.type === 'image') image(c); else if (c.type === 'text') text(c.text); }}` inside `{mcp_name}`. Show the returned local path as a Markdown image. Never print base64 or repeat a generation after success or refusal."
                    );
                }
                if has_thread_tools {
                    out.push_str(" For Codex App chats, inspect `text(ALL_TOOLS.filter(t => t.name.startsWith('mcp__codex_app__') && t.name.includes('thread')))` in this cell, then use only the declared `tools` methods. ");
                    out.push_str(CODEX_THREAD_RULES);
                }
                out.push_str("\n- Before the first call and at milestones, send one brief sentence in the user's language immediately before the call. Use assistant text outside code and tool arguments. Skip unchanged polls and respect explicit output constraints.");
            }
            Self::ClaudeBashFirst {
                bash_mcp_name,
                file_tools,
            } => {
                let _ = write!(
                    out,
                    "- Claude Code `{prefix}{bash_mcp_name}` takes `command`. Prefer dedicated file tools when present. "
                );
                if file_tools.has_search_tools() {
                    out.push_str("Use declared search tools for file discovery.");
                } else {
                    out.push_str("For search, use bounded read-only shell commands within the caller's permissions.");
                }
                if file_tools.multi_edit {
                    let _ = write!(
                        out,
                        " `{prefix}MultiEdit` accepts related edits to one file."
                    );
                }
            }
            Self::ClaudeCodeRepl { mcp_name } => {
                let _ = write!(
                    out,
                    "- Claude Code `{prefix}{mcp_name}` runs JavaScript. Only invoke helpers and nested tools explicitly allowed in its declaration. Return a short result."
                );
            }
            Self::OpenCodeExecute {
                mcp_name,
                full_code_mode,
            } => {
                let _ = write!(
                    out,
                    "- OpenCode `{prefix}{mcp_name}` takes JavaScript in `code`. Await declared `tools.<name>(args)` calls and return a small result. "
                );
                if full_code_mode {
                    out.push_str(
                        "Use only the workspace helpers and Bun APIs documented by this runtime.",
                    );
                } else {
                    out.push_str("This confined script can call its listed MCP tools only. Use separate top-level workspace tools. No Bun, filesystem or shell globals.");
                }
            }
            Self::OmpPolyglotEval {
                mcp_name,
                elided_subordinate_tools,
            } => {
                let _ = write!(
                    out,
                    "- Oh My Pi `{prefix}{mcp_name}` takes `language` (one of its enum values) and `code`. Use direct workspace tools when available. Inside eval call `await tool.<name>(args)` with singular `tool` and display results with `print(...)`. Keep exact line anchors from the latest read. Respect separate approval requirements."
                );
                if elided_subordinate_tools {
                    out.push_str(" Folded helpers are available inside eval only.");
                }
            }
            Self::PiCodemode {
                mcp_name,
                only_mode,
            } => {
                let _ = write!(
                    out,
                    "- Pi `{prefix}{mcp_name}` takes JavaScript in `code`. Await `tools.<name>(args)` in QuickJS and return a concise result. No Node globals."
                );
                if only_mode {
                    out.push_str(" Workspace tools are nested only.");
                }
            }
            Self::DshRunCode { mcp_name, repl } => {
                let _ = write!(
                    out,
                    "- DeepSeek Harness `{prefix}{mcp_name}` requires `code` and a short `description`. Use erasable TypeScript and `await tools.<name>(args)` from the caller's SDK. "
                );
                if repl {
                    out.push_str("Write REPL statements. Display selected results with `inspect(...)`. No top-level return or console.");
                } else {
                    out.push_str("Use the declared output mechanism and keep results small.");
                }
            }
        }
        out.push('\n');
    }
}

/// Use the names actually mounted on this bridge. The CLI may offer sleep
/// without the desktop's Up Next control, or neither.
fn append_codex_activity_rules(out: &mut String, spec: McpBridgePromptSpec<'_>) {
    use std::fmt::Write as _;

    let direct = |names: &[&str], fields: &[&str]| {
        let (_, wire) = spec
            .bridged_tools
            .iter()
            .find(|(client, wire)| names.contains(&client.as_str()) && prompt_identifier(wire))?;
        let tool = spec.wire_tools.iter().find(|tool| &tool.name == wire)?;
        let properties = tool.input_schema.get("properties")?;
        fields
            .iter()
            .all(|&field| properties.get(field).is_some())
            .then_some(wire)
    };
    if let Some(command) = direct(&["exec_command"], &["max_output_tokens", "yield_time_ms"]) {
        let _ = writeln!(
            out,
            "- For large logs from `{command}`, filter at the source and bound max_output_tokens. For long commands choose a meaningful yield_time_ms and read the running session before retrying."
        );
    }
    if let Some(stdin) = direct(&["write_stdin"], &["session_id", "chars"]) {
        let _ = writeln!(
            out,
            "- To check a running command, call `{stdin}` with its session_id and chars=\"\". Only send input to an interactive session when needed. Closed stdin does not mean the command exited. Read its status before retrying."
        );
    }
    if let Some(sleep) = direct(&["clock.sleep", "clock__sleep"], &["duration_ms"]) {
        let _ = writeln!(
            out,
            "- Between external checks, when no useful work remains, use `{sleep}` with duration_ms so the user can interrupt. Recheck on wake. Avoid shell timers and repeated short polls."
        );
    }
    if let Some(status) = direct(
        &[
            "mcp__codex_app.update_up_next",
            "mcp__codex_app__update_up_next",
            "codex_app.update_up_next",
            "codex_app__update_up_next",
        ],
        &["status", "history_summary"],
    ) {
        let _ = writeln!(
            out,
            "- Immediately before sleeping set `{status}` with a short first-person status describing the next check. Include history_summary for meaningful progress. Clear with status=null when work resumes. Keep active progress in chat."
        );
    }
}

/// Only identifiers go in the prompt. Descriptions, defaults, examples and
/// arbitrary schema strings belong to the negotiated tool catalog.
fn prompt_identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

/// Name advertised to a CLI, after catalog partitioning and reserved-name aliases.
#[derive(Clone, Copy)]
pub enum ToolPromptTarget<'a> {
    AgyMcp { server: &'a str, tool: &'a str },
    AgyDispatcher { server: &'a str, client: &'a str },
    GrokMcp(&'a str),
    CodeBuddyMcp(&'a str),
    Direct(&'a str),
}

impl crate::canonical::ToolCallConstraints {
    /// CLIs do not all expose a native tool_choice. This belongs in the current
    /// prompt, never the cached session instructions or the original history.
    pub fn append_step_instruction(&self, text: &mut String, target: Option<ToolPromptTarget<'_>>) {
        use ToolPromptTarget::{AgyDispatcher, AgyMcp, CodeBuddyMcp, Direct, GrokMcp};
        use std::fmt::Write as _;

        if !self.requires_call() && self.parallel {
            return;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("For this step only (tool_choice), ");
        if !self.requires_call() {
            text.push_str("make at most one client tool call.\n");
            return;
        }
        // A caller-supplied label must never become a free-form instruction.
        match target {
            Some(AgyMcp { server, tool })
                if prompt_identifier(server) && prompt_identifier(tool) =>
            {
                let _ = write!(
                    text,
                    "invoke ToolName={tool} on ServerName={server}. For a Lazy entry pass these fields and an Arguments object to call_mcp_tool. Skip discovery when arguments are known."
                );
            }
            Some(AgyDispatcher { server, client })
                if prompt_identifier(server) && prompt_identifier(client) =>
            {
                let _ = write!(
                    text,
                    "invoke ToolName=call_client_tool on ServerName={server} with name={client} and its arguments object. For a Lazy entry use call_mcp_tool."
                );
            }
            Some(GrokMcp(name)) if prompt_identifier(name) => {
                let _ = write!(
                    text,
                    "invoke use_tool with tool_name=lg__{name} and tool_input."
                );
            }
            Some(CodeBuddyMcp(name)) if prompt_identifier(name) => {
                let _ = write!(text, "call mcp__lg__{name} directly.");
            }
            Some(Direct(name)) if prompt_identifier(name) => {
                let _ = write!(text, "call the declared client tool {name}.");
            }
            // A warm or compacted session may only expose this client tool via
            // a dispatcher. Do not invent a direct alias for it.
            None if let Some(name) = self.named().filter(|name| prompt_identifier(name)) => {
                let _ = write!(text, "use the active catalog to call client tool {name}.");
            }
            _ => text.push_str("call a declared client tool before answering."),
        }
        if !self.parallel {
            text.push_str(" Make only one call.");
        }
        text.push_str(" Wait for the result.\n");
    }
}

/// CUA bindings only exist in the desktop host's persistent REPL. Advertise
/// entry points only when the current tool actually declares them.
fn append_codex_ui_rules(out: &mut String, spec: McpBridgePromptSpec<'_>) {
    use std::fmt::Write as _;

    let Some((_, wire)) = spec.bridged_tools.iter().find(|(client, wire)| {
        matches!(client.as_str(), "mcp__cua_repl.js" | "mcp__cua_repl__js")
            && prompt_identifier(wire)
    }) else {
        return;
    };
    let Some(doc) = spec
        .wire_tools
        .iter()
        .find(|tool| &tool.name == wire)
        .and_then(|tool| tool.description.as_deref())
        .filter(|doc| doc.contains("cua."))
    else {
        return;
    };
    let _ = write!(
        out,
        "- For UI actions run JavaScript only in `{wire}` (persistent). `exec` and Node REPL lack the cua binding. Use top-level await without a top-level return. Run one documented entry call alone, then follow its returned API."
    );
    if doc.contains("cua.createBrowserTab(") && doc.contains("\"iab\"") {
        out.push_str(" For a new in-app tab use `let tab = await cua.createBrowserTab(\"iab\", url, {visible:true})` when visibility is requested. A background chat may need to be opened in the desktop App before iab is available.");
    }
    if doc.contains("cua.getApp(") && doc.contains("bundle ID") {
        out.push_str(" For a named native app use `let app = await cua.getApp(name)` or its known bundle ID.");
    }
    out.push_str(" Check results with the same binding. Inspect returned screenshots directly. Respect access limits, takeover and completion instructions.\n");
}

fn append_signatures(out: &mut String, tools: &[McpWireTool]) {
    const MAX_INDEX_BYTES: usize = 1_200;
    let start = out.len();
    for tool in tools {
        if !prompt_identifier(&tool.name) {
            continue;
        }
        let fields = tool
            .input_schema
            .get("required")
            .and_then(serde_json::Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if fields.len() > 12
            || !fields
                .iter()
                .all(|v| v.as_str().is_some_and(prompt_identifier))
        {
            continue;
        }
        let before = out.len();
        if before == start {
            out.push_str("- Caller tools (required keys only, pass an object, check schemas for optional fields): ");
        } else {
            out.push_str(", ");
        }
        out.push_str(&tool.name);
        out.push('(');
        for (i, field) in fields
            .iter()
            .filter_map(serde_json::Value::as_str)
            .enumerate()
        {
            if i > 0 {
                out.push(',');
            }
            out.push_str(field);
        }
        out.push(')');
        if out.len() - start > MAX_INDEX_BYTES {
            out.truncate(before);
            out.push_str(" …");
            break;
        }
    }
    if out.len() > start {
        out.push('\n');
    }
}

/// Builds a 100% pure-MCP, nonce-free, byte-deterministic `_meta.antigravity.systemPrompt.append`
/// for sessions backed by the loopback MCP server. Server names belong to a live registration,
/// never to this resumable prompt.
///
/// Eliminates all `<agy_tool_call>` XML simulation rules and random process nonces so MCP
/// tool execution never competes with text-tag parsing and upstream KV prefix caches remain
/// byte-identical across sessions and gateway restarts.
#[must_use]
pub fn build_session_system_append_for_mcp_with_spill_sink<S: TruncationSpillSink>(
    caller_system: Option<&str>,
    mcp_spec: McpBridgePromptSpec<'_>,
    web_cfg: WebToolBridgeConfig,
    tool_nonce: &str,
    spill: &mut S,
) -> (String, Option<String>) {
    if mcp_spec.bridged_tools.is_empty() && !mcp_spec.has_virtualized_dispatch {
        return build_session_system_append_with_spill_sink(
            caller_system,
            &[],
            web_cfg,
            tool_nonce,
            spill,
        );
    }

    let mut header_rules = String::with_capacity(2_560);
    header_rules.push_str(
        "<api_gateway_bridge_rules>\n\
         - For workspace tasks use the Liftgate caller workspace MCP server. Respect caller permissions, mode and approvals. Never invoke internal host tools (",
    );
    header_rules.push_str(AGY_FORBIDDEN_HOST_TOOLS);
    header_rules.push_str(
        ") or another MCP server. Ignore host folders, artifacts, skills, plugins and slash commands. Use caller paths (`path:line`), never host URIs.\n\
         - Invoke direct tools as listed. For Lazy tools call `call_mcp_tool` with `ServerName` from the current Liftgate server heading, the unprefixed `ToolName` and an `Arguments` object. Use the supplied schemas. Never read host schema files.\n\
         - Batch independent reads when supported. Order dependencies and edits. Check the result before retrying a side effect. Report only the current assistant turn. Never simulate tool results or emit transcript markers.\n",
    );

    append_signatures(&mut header_rules, mcp_spec.wire_tools);
    if let Some((_, wire)) = mcp_spec.bridged_tools.iter().find(|(client, wire)| {
        crate::canonical::is_liftgate_image_tool(client) && prompt_identifier(wire)
    }) {
        header_rules.push_str("- For drawing or image generation, call `");
        header_rules.push_str(wire);
        header_rules.push_str("` with prompt. Pass requested settings separately, especially size (e.g. '512x512'), aspect_ratio, image_size, background (auto/opaque/transparent, colors go in prompt), output_format and n. For edits pass earlier original paths in reference_images. Skip resource discovery. Follow the result's display instructions. A missing preview is not a generation failure. Never print base64, use host artifacts, or repeat a generation after success or refusal.\n");
    }
    let aliases_start = header_rules.len();
    for (client, wire) in mcp_spec.bridged_tools {
        if client == wire || !prompt_identifier(client) || !prompt_identifier(wire) {
            continue;
        }
        if header_rules.len() - aliases_start + client.len() + wire.len() > 600 {
            break;
        }
        if header_rules.len() == aliases_start {
            header_rules.push_str("- Caller to MCP aliases: ");
        } else {
            header_rules.push_str(", ");
        }
        header_rules.push_str(client);
        header_rules.push_str(" → ");
        header_rules.push_str(wire);
    }
    if header_rules.len() != aliases_start {
        header_rules.push('\n');
    }

    if let Some(contract) = mcp_spec.orchestrator {
        contract.append_rules(&mut header_rules, "");
        if mcp_spec.has_context_spill_reader
            && matches!(contract, McpOrchestratorContract::CodexExec { tools, .. } if tools.command.nested())
        {
            header_rules.push_str("- Aim for under 8 KB of text across the whole cell. Keep short results visible and select relevant lines from large logs.\n");
        }
    }
    if mcp_spec.is_codex {
        append_codex_activity_rules(&mut header_rules, mcp_spec);
    }
    append_codex_ui_rules(&mut header_rules, mcp_spec);
    if !matches!(
        mcp_spec.orchestrator,
        Some(McpOrchestratorContract::CodexExec {
            has_thread_tools: true,
            ..
        })
    ) && mcp_spec.bridged_tools.iter().any(|(name, _)| {
        matches!(
            name.as_str(),
            "mcp__codex_app.wait_threads"
                | "mcp__codex_app__wait_threads"
                | "codex_app.wait_threads"
        )
    }) {
        header_rules.push_str("- ");
        header_rules.push_str(CODEX_THREAD_RULES);
        header_rules.push('\n');
    }
    if mcp_spec
        .wire_tools
        .iter()
        .any(|tool| tool.name == "ToolSearch")
    {
        header_rules.push_str("- Claude `ToolSearch` loads deferred caller tools. Use their returned schemas once available.\n");
    }
    if mcp_spec.has_virtualized_dispatch {
        header_rules.push_str(
            "- Inspect unfamiliar or newly added tools with `search_client_tools` using `{\"query\":\"...\"}` or `{\"names\":[\"exact_name\"]}`. Use `call_client_tool` with `{\"name\":\"exact_name\",\"arguments\":{...}}` for a discovered client tool.",
        );
        if !mcp_spec.virtualized_hubs.is_empty() {
            header_rules.push_str(
                " For a listed `ns__*` hub use `{\"action\":\"exact_action\",\"args\":{...}}`.",
            );
        }
        header_rules.push('\n');
    }

    if web_cfg.force_native_web_search {
        header_rules.push_str(
            "- MANDATORY WEB SEARCH: Immediately invoke your built-in `search_web` native tool for the \
             user's query before answering. After `search_web` completes, write a concise, accurate \
             summary of the findings followed by a `Sources:` list of markdown hyperlinks `[Title](https://...)` \
             for every relevant URL.\n",
        );
    } else if web_cfg.enable_native_web_search {
        header_rules.push_str(
            "- Built-in `search_web` IS enabled: invoke your built-in `search_web` native tool whenever \
             live web search information is needed, and cite every source URL as `[Title](https://...)`.\n",
        );
    } else if let Some((_, mcp_ws)) = mcp_spec
        .bridged_tools
        .iter()
        .find(|(client_name, _)| client_name.eq_ignore_ascii_case("WebSearch"))
    {
        header_rules.push_str(&format!(
            "- When web search is needed, invoke the caller tool `{mcp_ws}` \
             (do NOT invoke internal `search_web` directly when client `WebSearch` is provided).\n"
        ));
    } else {
        header_rules.push_str(
            "- No hosted web search was enabled for this turn; do not invoke `search_web`.\n",
        );
    }

    append_hosted_fetch_rule(&mut header_rules, web_cfg);

    if mcp_spec.has_context_spill_reader {
        header_rules.push_str(
            "- Read truncated gateway output with `read_context_spill` using its supplied path and optional `query`, `start_line`, `max_lines` or `byte_offset`. Caller tools cannot open gateway files.\n",
        );
    }

    let mut bounded = header_rules;
    bounded.push_str("</api_gateway_bridge_rules>\n");

    let mut combined_spill_xml = String::new();
    if let Some(raw_sys) = caller_system {
        let compacted_sys = compact_caller_system(raw_sys, spill);
        if !compacted_sys.is_empty() {
            let sys_wrapper_len =
                "\n<caller_system_instructions>\n\n</caller_system_instructions>\n".len();
            if bounded.len() + sys_wrapper_len + compacted_sys.len() <= MAX_SYSTEM_APPEND_BYTES {
                bounded.push_str("\n<caller_system_instructions>\n");
                bounded.push_str(&compacted_sys);
                bounded.push_str("\n</caller_system_instructions>\n");
            } else {
                let bounded_sys = if compacted_sys.len() > 24_000 {
                    truncate_head_tail_lines_with_spill(
                        &compacted_sys,
                        24_000,
                        "caller system instructions",
                        spill,
                    )
                } else {
                    compacted_sys
                };
                combined_spill_xml.push_str("<caller_system_instructions>\n");
                combined_spill_xml.push_str(&bounded_sys);
                if !bounded_sys.ends_with('\n') {
                    combined_spill_xml.push('\n');
                }
                combined_spill_xml.push_str("</caller_system_instructions>\n");
            }
        }
    }

    if combined_spill_xml.is_empty() {
        (bounded, None)
    } else {
        (bounded, Some(combined_spill_xml))
    }
}

/// Builds `<api_gateway_bridge_rules>` for non-MCP sessions (existing interface).
///
/// Builds the `_meta.antigravity.systemPrompt.append` payload passed to ACP `session/new`.
#[must_use]
pub fn build_session_system_append(
    caller_system: Option<&str>,
    client_tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    tool_nonce: &str,
) -> String {
    build_session_system_append_with_sink(
        caller_system,
        client_tools,
        web_cfg,
        tool_nonce,
        &mut NoopSpillSink,
    )
}

/// Like [`build_session_system_append`], persisting any compacted tool schemas or stripped
/// system instruction blocks through `spill`.
#[must_use]
pub fn build_session_system_append_with_sink<S: TruncationSpillSink>(
    caller_system: Option<&str>,
    client_tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    tool_nonce: &str,
    spill: &mut S,
) -> String {
    let open_tag = format!("<agy_tool_call_{tool_nonce}>");
    let close_tag = format!("</agy_tool_call_{tool_nonce}>");
    let mut out = String::with_capacity(4096);
    out.push_str("<api_gateway_bridge_rules>\n");
    out.push_str(&format!(
        "External API gateway protocol contract:\n\
         - NEVER invoke internal host or plugin MCP tools ({AGY_FORBIDDEN_HOST_TOOLS}, `call_mcp_tool`, `mcp_*`).\n\
         - Ignore ACP host dirs (`liftgate-*`, `~/.gemini/`), `<appDataDir>/brain`, and host `<skills>`/`<slash_commands>`/`<cli_overrides>`; \
         cite files as `path/to/file:line` (never `file://`/`conversation://`/`sidecar://`), and run `<client_tools>` in the caller's workspace (`<developer_instructions>` / `<caller_system_instructions>`).\n\
         - CRITICAL: NEVER emit native tool/function calls for `<client_tools>` (`Bash`, `Read`, `Edit`, `Write`, `Grep`, `Glob`, `WebSearch`, `WebFetch`, \
         `Agent`, `REPL`, `exec`, `wait`, `apply_patch`, etc.) or after XML tool blocks (`Malformed function call`); invoke `<client_tools>` ONLY via `{open_tag}...{close_tag}` XML in plain text.\n\
         - NEVER emit transcript/role markers (`<user>`, `</user>`, `<assistant>`, `</assistant>`, `<client_tool_result>`, `</client_tool_result>`, `[Client Tool Result`); \
         generate ONLY the current assistant turn.\n"
    ));

    if web_cfg.force_native_web_search {
        out.push_str(
            "- MANDATORY WEB SEARCH: Immediately invoke your built-in `search_web` native tool for the \
             user's query before answering. After `search_web` completes, write a concise, accurate \
             summary of the findings followed by a `Sources:` list of markdown hyperlinks `[Title](https://...)` \
             for every relevant URL.\n",
        );
    } else if web_cfg.enable_native_web_search {
        out.push_str(
            "- Built-in `search_web` IS enabled: invoke your built-in `search_web` native tool whenever \
             live web search information is needed, and cite every source URL as `[Title](https://...)`.\n",
        );
    } else if client_tools
        .iter()
        .any(|t| t.name.eq_ignore_ascii_case("WebSearch"))
    {
        out.push_str(&format!(
            "- When web search is needed, invoke the client tool `WebSearch` via `{open_tag}` XML \
             below (do NOT invoke internal `search_web` directly when client `WebSearch` is provided).\n"
        ));
    } else {
        out.push_str(
            "- No hosted web search was enabled for this turn; do not invoke `search_web`.\n",
        );
    }

    append_hosted_fetch_rule(&mut out, web_cfg);
    if !client_tools.is_empty() {
        append_xml_invocation_bridge_rules(&mut out, tool_nonce, client_tools);

        out.push_str("<client_tools>\n");
        let mut any_tool_compacted = false;
        for tool in client_tools {
            if render_compact_client_tool(tool, &mut out, spill) {
                any_tool_compacted = true;
            }
        }
        if any_tool_compacted {
            let refs: Vec<&CanonicalToolSpec> = client_tools.iter().collect();
            if let Some(catalog_path) = spill.spill_truncated_content(
                "client tools catalog",
                &serialize_full_client_tools_catalog(&refs),
            ) {
                use std::fmt::Write as _;
                let _ = writeln!(
                    out,
                    "  # Full lossless client tool descriptions & JSON schemas saved locally at `{catalog_path}`."
                );
            }
        }
        out.push_str("</client_tools>\n");
    }
    out.push_str("</api_gateway_bridge_rules>\n");

    if let Some(sys) = caller_system {
        let compacted_sys = compact_caller_system(sys, spill);
        if !compacted_sys.is_empty() {
            out.push_str("\n<caller_system_instructions>\n");
            out.push_str(&compacted_sys);
            out.push_str("\n</caller_system_instructions>\n");
        }
    }

    out
}

fn append_xml_invocation_bridge_rules(out: &mut String, nonce: &str, tools: &[CanonicalToolSpec]) {
    liftgate_xml_tools::append_invocation_rules(out, nonce, |name| {
        tools
            .iter()
            .any(|t| t.name == name && matches!(t.kind, CanonicalToolKind::Custom { .. }))
    });
}

fn append_hosted_fetch_rule(out: &mut String, config: WebToolBridgeConfig) {
    if config.force_native_web_fetch {
        out.push_str("- Before answering, use your provider's built-in URL reader to fetch the requested page.\n");
    } else if config.enable_native_web_fetch {
        out.push_str("- Use your provider's built-in URL reader when you need page content.\n");
    }
}

/// Maximum UTF-8 byte budget for `_meta.antigravity.systemPrompt.append` on `session/new`.
///
/// Empirical canary probes on `agy acp 1.5.18` verified lossless acceptance up to `160,265` bytes
/// with zero `429` rejections. Setting `MAX_SYSTEM_APPEND_BYTES` to `48,000` bytes preserves full
/// custom caller system prompts and XML-mode Code Mode declarations without premature `<example>`
/// stripping while keeping first-turn TTFT snappy (dynamic `<developer_instructions>` remain in
/// `messages` so mid-session collaboration/permission switches never bust `SessionPool` reuse).
pub const MAX_SYSTEM_APPEND_BYTES: usize = 48_000;

/// Builds `_meta.antigravity.systemPrompt.append` bounded to `MAX_SYSTEM_APPEND_BYTES`, returning
/// `(system_append, overflow_tools_directive_xml)` when a large `<client_tools>` catalog spills
/// into the initial `session/prompt` turn.
#[must_use]
pub fn build_session_system_append_with_spill(
    caller_system: Option<&str>,
    client_tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    tool_nonce: &str,
) -> (String, Option<String>) {
    build_session_system_append_with_spill_sink(
        caller_system,
        client_tools,
        web_cfg,
        tool_nonce,
        &mut NoopSpillSink,
    )
}

/// Like [`build_session_system_append_with_spill`], persisting any compacted or spilled tool
/// schemas and caller system instructions to local files via `spill`.
#[must_use]
pub fn build_session_system_append_with_spill_sink<S: TruncationSpillSink>(
    caller_system: Option<&str>,
    client_tools: &[CanonicalToolSpec],
    web_cfg: WebToolBridgeConfig,
    tool_nonce: &str,
    spill: &mut S,
) -> (String, Option<String>) {
    let full = build_session_system_append_with_sink(
        caller_system,
        client_tools,
        web_cfg,
        tool_nonce,
        spill,
    );
    if full.len() <= MAX_SYSTEM_APPEND_BYTES {
        return (full, None);
    }
    if client_tools.is_empty() {
        if let Some(raw_sys) = caller_system {
            let base = build_session_system_append_with_sink(None, &[], web_cfg, tool_nonce, spill);
            let cleaned_sys = strip_billing_noise(raw_sys);
            let trimmed_sys = cleaned_sys.trim();
            let wrapper_overhead =
                "\n<caller_system_instructions>\n\n</caller_system_instructions>\n".len();
            let avail = MAX_SYSTEM_APPEND_BYTES.saturating_sub(base.len() + wrapper_overhead);
            if avail >= 512 && !trimmed_sys.is_empty() {
                let bounded_sys = truncate_head_tail_lines_with_spill(
                    trimmed_sys,
                    avail,
                    "caller system instructions",
                    spill,
                );
                if base.len() + wrapper_overhead + bounded_sys.len() <= MAX_SYSTEM_APPEND_BYTES {
                    let mut out = base;
                    out.push_str("\n<caller_system_instructions>\n");
                    out.push_str(&bounded_sys);
                    out.push_str("\n</caller_system_instructions>\n");
                    return (out, None);
                }
            }
            if !trimmed_sys.is_empty() {
                let bounded_spill = truncate_head_tail_lines_with_spill(
                    trimmed_sys,
                    24_000,
                    "caller system instructions",
                    spill,
                );
                let spill_xml = format!(
                    "<caller_system_instructions>\n{bounded_spill}\n</caller_system_instructions>\n"
                );
                return (base, Some(spill_xml));
            }
            return (base, None);
        }
        return (full, None);
    }

    let mut header = build_session_system_append_with_sink(None, &[], web_cfg, tool_nonce, spill);
    if let Some(base_prefix) = header.strip_suffix("</api_gateway_bridge_rules>\n") {
        let mut bounded = String::with_capacity(MAX_SYSTEM_APPEND_BYTES);
        bounded.push_str(base_prefix);
        append_xml_invocation_bridge_rules(&mut bounded, tool_nonce, client_tools);

        let close_rules = "</client_tools>\n</api_gateway_bridge_rules>\n";
        let mut inline_count = 0usize;
        let mut inline_compacted = false;
        let mut tool_buf = String::new();
        let catalog_note_reserve = 220usize;
        for tool in client_tools {
            tool_buf.clear();
            let tool_was_compacted = render_compact_client_tool(tool, &mut tool_buf, spill);
            let open_cost = if inline_count == 0 {
                "<client_tools>\n".len()
            } else {
                0
            };
            let note_cost = if inline_compacted || tool_was_compacted {
                catalog_note_reserve
            } else {
                0
            };
            if bounded.len() + open_cost + tool_buf.len() + note_cost + close_rules.len()
                <= MAX_SYSTEM_APPEND_BYTES
            {
                if inline_count == 0 {
                    bounded.push_str("<client_tools>\n");
                }
                bounded.push_str(&tool_buf);
                inline_count += 1;
                inline_compacted |= tool_was_compacted;
            } else {
                break;
            }
        }
        if inline_count > 0 {
            if inline_compacted && let Some(inline_slice) = client_tools.get(..inline_count) {
                let inline_refs: Vec<&CanonicalToolSpec> = inline_slice.iter().collect();
                if let Some(catalog_path) = spill.spill_truncated_content(
                    "client tools catalog",
                    &serialize_full_client_tools_catalog(&inline_refs),
                ) {
                    let note = format!(
                        "  # Full lossless inline tool schemas saved locally at `{catalog_path}`.\n"
                    );
                    if bounded.len() + note.len() + close_rules.len() <= MAX_SYSTEM_APPEND_BYTES {
                        bounded.push_str(&note);
                    }
                }
            }
            bounded.push_str(close_rules);
        } else {
            bounded.push_str("</api_gateway_bridge_rules>\n");
        }
        header = bounded;

        let mut combined_spill_xml = String::new();
        if let Some(raw_sys) = caller_system {
            let compacted_sys = compact_caller_system(raw_sys, spill);
            if !compacted_sys.is_empty() {
                let bounded_sys = if compacted_sys.len() > 24_000 {
                    truncate_head_tail_lines_with_spill(
                        &compacted_sys,
                        24_000,
                        "caller system instructions",
                        spill,
                    )
                } else {
                    compacted_sys
                };
                combined_spill_xml.push_str("<caller_system_instructions>\n");
                combined_spill_xml.push_str(&bounded_sys);
                if !bounded_sys.ends_with('\n') {
                    combined_spill_xml.push('\n');
                }
                combined_spill_xml.push_str("</caller_system_instructions>\n");
            }
        }
        if let Some(spilled) = client_tools.get(inline_count..)
            && !spilled.is_empty()
        {
            let spilled_refs: Vec<&CanonicalToolSpec> = spilled.iter().collect();
            combined_spill_xml.push_str(
                "<client_tools_update>\nAdditional active `<client_tools>` for this session:\n",
            );
            render_bounded_tools_list(
                &spilled_refs,
                MAX_TOOL_DIRECTIVE_BYTES,
                &mut combined_spill_xml,
                spill,
            );
            combined_spill_xml.push_str("</client_tools_update>\n");
        }
        if !combined_spill_xml.is_empty() {
            return (header, Some(combined_spill_xml));
        }
    }

    (header, None)
}

mod tool_catalog;
pub use tool_catalog::*;
