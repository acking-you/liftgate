//! Code Mode orchestrator contracts, TypeScript declaration dehydration, and tool schema compaction.

use crate::canonical::{CanonicalToolKind, CanonicalToolSpec};

use super::spill::{
    TruncationSpillSink, compact_middle_chars, truncate_head_tail_lines_from_source,
};
use super::strip_tag_blocks;

/// A top-level function and its V8 binding are separate capabilities. In
/// hybrid mode the binding is declared on the function itself, in strict
/// mode on the enclosing exec tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexToolAccess {
    Unavailable,
    Direct,
    Nested,
    Both,
}

impl CodexToolAccess {
    #[must_use]
    pub const fn direct(self) -> bool {
        matches!(self, Self::Direct | Self::Both)
    }

    #[must_use]
    pub const fn nested(self) -> bool {
        matches!(self, Self::Nested | Self::Both)
    }
}

/// Only advertise built-ins which the caller exposed for this session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexExecTools {
    pub command: CodexToolAccess,
    pub stdin: CodexToolAccess,
    pub patch: CodexToolAccess,
    pub plan: CodexToolAccess,
    pub view_image: CodexToolAccess,
    /// Persistent browser and native-app REPL declared inside exec.
    pub nested_cua: bool,
    pub image: bool,
    pub wait: bool,
    pub storage: bool,
}

/// Explicit Code Mode or compound-I/O orchestration contract discovered by the active harness tool
/// profile and forwarded into `_meta.antigravity.systemPrompt.append` without name-based guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpOrchestratorContract<'a> {
    /// OpenAI Codex Code Mode (`exec` V8 isolate wrapping `tools.exec_command`, `tools.apply_patch`, etc.).
    CodexExec {
        /// Sanitized MCP tool name mounted on `lg` (e.g. `"exec"` -> `mcp_lg_exec`).
        mcp_name: &'a str,
        tools: CodexExecTools,
        /// The desktop host declares nested thread tools and the discovery API.
        has_thread_tools: bool,
        /// A tool documented inside exec, without a corresponding direct declaration.
        nested_image_tool: Option<&'static str>,
    },
    /// Anthropic Claude Code Bash-first compound I/O (`Bash` alongside `Read`/`Edit`/`Write`).
    ClaudeBashFirst {
        /// Sanitized MCP tool name for `Bash` (e.g. `"Bash"` -> `mcp_lg_Bash`).
        bash_mcp_name: &'a str,
        /// Optional dedicated file tools the caller declared, so the rules never name a tool
        /// the session lacks.
        file_tools: ClaudeFileTools,
    },
    /// Anthropic Claude Code Mode (`REPL` Bun sandbox with `$`, `view`, `edit`, `create` helpers
    /// and `allowed_callers` nested tools).
    ClaudeCodeRepl {
        /// Sanitized MCP tool name mounted on `lg` (e.g. `"REPL"` -> `mcp_lg_REPL`).
        mcp_name: &'a str,
    },
    /// OpenCode (`@opencode/codemode` / `@opencode-ai/codemode`) `execute` JavaScript runtime.
    OpenCodeExecute {
        /// Sanitized MCP tool name mounted on `lg` (e.g. `"execute"` -> `mcp_lg_execute`).
        mcp_name: &'a str,
        /// Whether OpenCode v2 `full_codemode` (`tools.read`, `tools.shell`, `tools.edit`,
        /// `tools.write`, `Bun.file`, `Bun.write`, `Bun.Glob`) is active inside `execute`.
        full_code_mode: bool,
    },
    /// Oh My Pi (`omp`) persistent polyglot `eval` (`py` / `js` kernels calling `tool.<name>(args)`
    /// and `mcp.evalNamespaces` globals by unprefixed client names).
    OmpPolyglotEval {
        /// Sanitized MCP tool name mounted on `lg` (e.g. `"eval"` -> `mcp_lg_eval`).
        mcp_name: &'a str,
        /// Whether subordinate read/shell/search tools were elided from top-level `wire_tools`
        /// and folded into `eval` (`tool.<name>(args)` / `sh(...)`), matching Codex Code Mode.
        elided_subordinate_tools: bool,
    },
    /// Pi (`@earendil-works/pi-coding-agent` / `@mariozechner/pi-coding-agent`) `codemode`
    /// QuickJS sandbox (`tools.<name>(args)`, `ALL_TOOLS`, `searchTools`, `text()`, `store`/`load`).
    PiCodemode {
        /// Sanitized MCP tool name mounted on `lg` (e.g. `"codemode"` -> `mcp_lg_codemode`).
        mcp_name: &'a str,
        /// `true` when `codemode.mode == "only"` hid direct workspace tools (`read`/`bash`/`edit`/`write`).
        only_mode: bool,
    },
    /// DeepSeek Harness (`@deepseek-ai/dsh`) PTC `run_code` async TypeScript orchestrator
    /// (`{ code, description }`, `await tools.<name>(args)`).
    DshRunCode {
        /// The active registry declares a TypeScript REPL with inspect output.
        repl: bool,
        /// Sanitized MCP tool name mounted on `lg` (e.g. `"run_code"` -> `mcp_lg_run_code`).
        mcp_name: &'a str,
    },
}

impl McpOrchestratorContract<'_> {
    /// Stable lowercase telemetry label describing the active orchestration strategy.
    #[must_use]
    pub const fn mode_id(&self) -> &'static str {
        match self {
            Self::CodexExec { .. } => "codex_exec",
            Self::ClaudeBashFirst { .. } => "claude_bash_first",
            Self::ClaudeCodeRepl { .. } => "claude_repl",
            Self::OpenCodeExecute {
                full_code_mode: true,
                ..
            } => "opencode_execute_full",
            Self::OpenCodeExecute {
                full_code_mode: false,
                ..
            } => "opencode_execute",
            Self::OmpPolyglotEval { .. } => "omp_eval",
            Self::PiCodemode {
                only_mode: true, ..
            } => "pi_codemode_only",
            Self::PiCodemode {
                only_mode: false, ..
            } => "pi_codemode",
            Self::DshRunCode { .. } => "dsh_run_code",
        }
    }

    /// Whether the orchestrator can batch workspace operations in one script.
    /// Hybrid Codex also exposes independent top-level commands.
    #[must_use]
    pub const fn batches_workspace_calls(&self) -> bool {
        match self {
            Self::CodexExec { tools, .. } => tools.command.nested(),
            Self::ClaudeCodeRepl { .. }
            | Self::OmpPolyglotEval { .. }
            | Self::PiCodemode { .. }
            | Self::DshRunCode { .. } => true,
            Self::OpenCodeExecute { full_code_mode, .. } => *full_code_mode,
            Self::ClaudeBashFirst { .. } => false,
        }
    }
}

/// Claude Code's optional dedicated file tools. Claude Code 2.1.3xx no longer declares `Grep`,
/// `Glob` or `MultiEdit` and searches through `Bash`, so bridge rules check this before naming
/// them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClaudeFileTools {
    /// The session declares `Grep`.
    pub grep: bool,
    /// The session declares `Glob`.
    pub glob: bool,
    /// The session declares `MultiEdit`.
    pub multi_edit: bool,
}

impl ClaudeFileTools {
    /// Reads which optional file tools `tools` declares.
    #[must_use]
    pub fn declared_in(tools: &[CanonicalToolSpec]) -> Self {
        let mut out = Self::default();
        for tool in tools {
            match tool.name.as_str() {
                "Grep" => out.grep = true,
                "Glob" => out.glob = true,
                "MultiEdit" => out.multi_edit = true,
                _ => {}
            }
        }
        out
    }

    /// `true` when `Grep` or `Glob` is declared; otherwise searches run inside `Bash`.
    #[must_use]
    pub const fn has_search_tools(self) -> bool {
        self.grep || self.glob
    }

    /// File tools a Bash-first turn issues in parallel: `Read` plus the declared search tools,
    /// each rendered as `` `{prefix}<name>` `` and joined by `/`.
    #[must_use]
    pub fn parallel_read_list(self, prefix: &str) -> String {
        let names: &[&str] = match (self.grep, self.glob) {
            (true, true) => &["Read", "Grep", "Glob"],
            (true, false) => &["Read", "Grep"],
            (false, true) => &["Read", "Glob"],
            (false, false) => &["Read"],
        };
        names
            .iter()
            .map(|name| format!("`{prefix}{name}`"))
            .collect::<Vec<_>>()
            .join("/")
    }
}

pub(super) const MAX_CODE_MODE_TOOL_DESC_BYTES: usize = 36_000;
pub(super) const MAX_SLIM_CODE_MODE_TOOL_DESC_BYTES: usize = 24_000;

const OMP_EVAL_FALLBACK_DESCRIPTION: &str = "\
Execute Python (\"py\") or JavaScript/Bun (\"js\") in persistent Code Mode kernels; top-level state persists across turns.\n\
<prelude>\n\
- `sh(command, cwd?, timeout?)` (JS: `await sh(command, { cwd?, timeout? })`): run shell commands synchronously to completion.\n\
- `await tool.<name>(args)`: invoke any session tool by its unprefixed client name (e.g. `await tool.read({\"path\": \"src/lib.rs:1-80\"})` for `[FILENAME#TAG]` hashline output, `await tool.grep(...)`, `await tool.glob(...)`, `await tool.todo(...)`).\n\
- `read(path, offset?, limit?)` / `write(path, content)` (JS: `await read(...)` / `await write(...)`): raw file & URI helpers.\n\
</prelude>";

/// Returns `true` when `tool` is a freeform JavaScript Code Mode tool (`CanonicalToolKind::Custom`
/// named `"exec"`, `"*.exec"`, `"execute"`, or `"codemode"`).
#[must_use]
pub fn is_code_mode_custom_exec(tool: &CanonicalToolSpec) -> bool {
    matches!(tool.kind, CanonicalToolKind::Custom { .. })
        && (matches!(tool.name.as_str(), "exec" | "execute" | "codemode")
            || tool.name.ends_with(".exec"))
}

/// Returns `true` when `tool` is OpenAI Codex's V8 JavaScript Code Mode `exec` orchestrator
/// (`"exec"` or `"*.exec"`, either `CanonicalToolKind::Custom` or carrying `declare const tools` /
/// `globalThis.tools` TypeScript declarations), excluding OpenCode's `"execute"` tool.
#[must_use]
pub fn is_codex_exec_orchestrator_tool(tool: &CanonicalToolSpec) -> bool {
    if tool.name != "exec" && !tool.name.ends_with(".exec") {
        return false;
    }
    is_code_mode_custom_exec(tool) || is_code_mode_orchestrator_tool(tool)
}

/// A generic `wait` tool may wait for a job or an agent instead of a V8 cell.
#[must_use]
pub fn is_codex_wait_tool(tool: &CanonicalToolSpec) -> bool {
    tool.name == "wait"
        && matches!(&tool.kind, CanonicalToolKind::Function { parameters_json }
            if serde_json::from_str::<serde_json::Value>(parameters_json)
                .is_ok_and(|schema| schema.pointer("/properties/cell_id").is_some()))
}

/// Returns `true` when `tool` is OpenCode's `@opencode/codemode` (`v2`) or `@opencode-ai/codemode`
/// (`v1`) `execute` JavaScript orchestrator.
///
/// Requires explicit OpenCode `execute` evidence in the description, freeform `Custom` contract,
/// or `{ code, timeout?, background? }` input schema so unrelated database/RPC `execute` tools are
/// never misidentified as Code Mode orchestrators.
#[must_use]
pub fn is_opencode_execute_orchestrator_tool(tool: &CanonicalToolSpec) -> bool {
    if tool.name != "execute" {
        return false;
    }
    if matches!(tool.kind, CanonicalToolKind::Custom { .. }) {
        return true;
    }
    let has_oc_desc = tool.description.as_deref().is_some_and(|desc| {
        desc.contains("Code Mode runtime")
            || desc.contains("Code Mode catalog")
            || desc.contains("Only Code Mode tools listed here")
            || desc.contains("confined orchestration script")
            || desc.contains("tools.$codemode.search")
            || desc.contains("Bun.file")
    });
    if has_oc_desc {
        return true;
    }
    match &tool.kind {
        CanonicalToolKind::Custom { .. } => true,
        CanonicalToolKind::Function { parameters_json } => {
            parameters_json.contains("\"code\"")
                && serde_json::from_str::<serde_json::Value>(parameters_json)
                    .ok()
                    .and_then(|val| {
                        val.get("properties")
                            .and_then(serde_json::Value::as_object)
                            .map(|props| {
                                props.contains_key("code")
                                    && props.keys().all(|k| {
                                        matches!(k.as_str(), "code" | "timeout" | "background")
                                    })
                            })
                    })
                    .unwrap_or(false)
        }
    }
}

/// Returns `true` when `tool` is OpenCode v2's `execute` tool running under `full_codemode`
/// (`FullInput` with `timeout` + `background` and `Bun.file` / built-in file & shell tools).
#[must_use]
pub fn is_opencode_full_code_mode_exec(tool: &CanonicalToolSpec) -> bool {
    if !is_opencode_execute_orchestrator_tool(tool) {
        return false;
    }
    if tool
        .description
        .as_deref()
        .is_some_and(|desc| desc.contains("Bun.file") || desc.contains("work with files and data"))
    {
        return true;
    }
    match &tool.kind {
        CanonicalToolKind::Custom { format_json } => format_json
            .as_deref()
            .is_some_and(|fmt| fmt.contains("timeout") && fmt.contains("background")),
        CanonicalToolKind::Function { parameters_json } => {
            parameters_json.contains("\"timeout\"")
                && parameters_json.contains("\"background\"")
                && serde_json::from_str::<serde_json::Value>(parameters_json)
                    .ok()
                    .and_then(|val| {
                        val.get("properties")
                            .and_then(serde_json::Value::as_object)
                            .map(|props| {
                                props.contains_key("timeout") && props.contains_key("background")
                            })
                    })
                    .unwrap_or(false)
        }
    }
}

/// Returns `true` when `tool` is Oh My Pi (`omp`)'s persistent polyglot `eval` Code Mode
/// orchestrator (`py` / `js` kernels with `tool.<name>(args)`, `mcp.evalNamespaces`, and preludes).
///
/// Requires explicit OMP orchestration evidence in either the description or the `{ language, code }`
/// schema so generic `eval` tools (e.g. expression calculators) never receive OMP kernel rules.
#[must_use]
pub fn is_omp_eval_orchestrator_tool(tool: &CanonicalToolSpec) -> bool {
    if tool.name != "eval" {
        return false;
    }
    let has_omp_desc = tool.description.as_deref().is_some_and(|desc| {
        desc.contains("<prelude>")
            || desc.contains("await tool.")
            || desc.contains("persistent kernels")
            || desc.contains("top-level state persists")
    });
    if has_omp_desc {
        return true;
    }
    match &tool.kind {
        CanonicalToolKind::Custom { format_json } => format_json.as_deref().is_some_and(|fmt| {
            fmt.contains("<prelude>")
                || fmt.contains("persistent kernels")
                || (fmt.contains("language") && fmt.contains("code"))
        }),
        CanonicalToolKind::Function { parameters_json } => {
            parameters_json.contains("\"code\"")
                && parameters_json.contains("\"language\"")
                && serde_json::from_str::<serde_json::Value>(parameters_json)
                    .ok()
                    .and_then(|val| {
                        val.get("properties")
                            .and_then(serde_json::Value::as_object)
                            .map(|props| {
                                props.contains_key("code") && props.contains_key("language")
                            })
                    })
                    .unwrap_or(false)
        }
    }
}

/// Splits a tool description into its primary prose and an optional trailing Codex Code Mode
/// TypeScript signature footer (`exec tool declaration:\n```ts\ndeclare const tools: ...`).
#[must_use]
pub fn split_code_mode_ts_declaration(raw_desc: &str) -> (&str, Option<&str>) {
    let trimmed = raw_desc.trim();
    if trimmed.starts_with("exec tool declaration:") {
        return ("", Some(trimmed));
    }
    if let Some(idx) = trimmed.find("\nexec tool declaration:")
        && let Some((prose, footer)) = trimmed.split_at_checked(idx)
    {
        return (prose.trim_end(), Some(footer.trim()));
    }
    (trimmed, None)
}

/// Returns `true` when `tool` is a Code Mode orchestrator (`exec` custom tool, `REPL`, or TypeScript
/// `declare const tools` runtime wrapper).
///
/// Ordinary nested tools whose descriptions merely carry a trailing `exec tool declaration:`
/// signature block from Codex `code_mode_host` are excluded so they are not misclassified as
/// top-tier orchestrators.
#[must_use]
pub fn is_pi_codemode_orchestrator_tool(tool: &CanonicalToolSpec) -> bool {
    if tool.name != "codemode" {
        return false;
    }
    if matches!(tool.kind, CanonicalToolKind::Custom { .. }) {
        return true;
    }
    let has_pi_desc = tool.description.as_deref().is_some_and(|desc| {
        desc.contains("ALL_TOOLS")
            || desc.contains("// @options:")
            || desc.contains("searchTools(")
            || desc.contains("describeTool(")
            || desc.contains("QuickJS")
            || desc.contains("Script completed")
    });
    if has_pi_desc {
        return true;
    }
    match &tool.kind {
        CanonicalToolKind::Custom { .. } => true,
        CanonicalToolKind::Function { parameters_json } => {
            parameters_json.contains("\"code\"")
                && serde_json::from_str::<serde_json::Value>(parameters_json)
                    .ok()
                    .and_then(|val| {
                        val.get("properties")
                            .and_then(serde_json::Value::as_object)
                            .map(|props| {
                                props.contains_key("code")
                                    && props.keys().all(|k| matches!(k.as_str(), "code"))
                            })
                    })
                    .unwrap_or(false)
        }
    }
}

/// Returns `true` when `tool` is DeepSeek Harness (`@deepseek-ai/dsh`)'s PTC `run_code`
/// TypeScript orchestrator (`{ code, description }`, `await tools.<name>(args)`, `return` / `console.log`).
#[must_use]
pub fn is_dsh_run_code_orchestrator_tool(tool: &CanonicalToolSpec) -> bool {
    if tool.name != "run_code" {
        return false;
    }
    let desc_matches = tool.description.as_deref().is_some_and(|desc| {
        desc.contains("await tools.")
            || desc.contains("erasable syntax")
            || desc.contains("erasable TypeScript")
            || desc.contains("TypeScript program against the available tools")
            || desc.contains("BODY of an async function")
            || desc.contains("ToolArgsMap")
            || desc.contains("ToolCallError")
            || desc.contains("inspect(")
            || desc.contains("TypeScript REPL statements")
    });
    match &tool.kind {
        CanonicalToolKind::Custom { format_json } => {
            desc_matches
                || format_json
                    .as_deref()
                    .is_some_and(|fmt| fmt.contains("tools.") || fmt.contains("inspect("))
        }
        CanonicalToolKind::Function { parameters_json } => {
            if !desc_matches || !parameters_json.contains("\"code\"") {
                return false;
            }
            let Ok(val) = serde_json::from_str::<serde_json::Value>(parameters_json) else {
                return false;
            };
            let Some(props) = val.get("properties").and_then(serde_json::Value::as_object) else {
                return false;
            };
            props.contains_key("code")
        }
    }
}

#[must_use]
pub fn is_code_mode_orchestrator_tool(tool: &CanonicalToolSpec) -> bool {
    if tool.name == "REPL" {
        return true;
    }
    if is_code_mode_custom_exec(tool)
        || is_opencode_execute_orchestrator_tool(tool)
        || is_omp_eval_orchestrator_tool(tool)
        || is_pi_codemode_orchestrator_tool(tool)
        || is_dsh_run_code_orchestrator_tool(tool)
    {
        return true;
    }
    tool.description.as_deref().is_some_and(|desc| {
        let (prose, _) = split_code_mode_ts_declaration(desc);
        prose.contains("declare const tools")
            || prose.contains("globalThis.tools")
            || prose.contains("Tool TypeScript declarations:")
            || prose.contains("// @exec:")
    })
}

/// Compacts a tool description for native loopback MCP `tools/list` while preserving full
/// Code Mode TypeScript `declare const tools` declarations up to `max_bytes` (spilling to disk if larger).
///
/// For non-orchestrator tools, redundant trailing `exec tool declaration:` TypeScript blocks are
/// stripped from wire `tools/list` prose because the MCP wire entry already carries `inputSchema`
/// (and the extracted TypeScript signature remains queryable via `search_client_tools`).
#[must_use]
pub fn compact_mcp_tool_description<S: TruncationSpillSink>(
    tool: &CanonicalToolSpec,
    max_bytes: usize,
    spill: &mut S,
) -> Option<String> {
    let raw_desc = tool
        .description
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if raw_desc.is_empty() {
        if is_omp_eval_orchestrator_tool(tool) {
            return Some(OMP_EVAL_FALLBACK_DESCRIPTION.to_owned());
        }
        return None;
    }
    if is_code_mode_orchestrator_tool(tool) {
        let (desc, _) = compact_code_mode_tool_description(raw_desc, max_bytes, spill);
        (!desc.is_empty()).then_some(desc)
    } else {
        let (prose, _) = split_code_mode_ts_declaration(raw_desc);
        let source_desc = if prose.is_empty() { raw_desc } else { prose };
        let collapsed = collapse_tool_description(source_desc);
        let bounded = if collapsed.len() > max_bytes {
            truncate_head_tail_lines_from_source(
                &collapsed,
                source_desc,
                None,
                max_bytes,
                "MCP tool description",
                spill,
            )
        } else {
            collapsed
        };
        (!bounded.is_empty()).then_some(bounded)
    }
}

pub(super) fn collapse_tool_description(raw_desc: &str) -> String {
    let s1 = strip_tag_blocks(raw_desc, "<example>", "</example>");
    let s2 = strip_tag_blocks(&s1, "<examples>", "</examples>");
    let s3 = strip_tag_blocks(&s2, "<commentary>", "</commentary>");
    let mut collapsed = String::with_capacity(s3.len());
    let mut prev_blank = false;
    for line in s3.lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.trim().is_empty() {
            if !prev_blank && !collapsed.is_empty() {
                collapsed.push('\n');
                prev_blank = true;
            }
        } else {
            if !collapsed.is_empty() && !collapsed.ends_with('\n') {
                collapsed.push('\n');
            }
            collapsed.push_str(trimmed_end);
            prev_blank = false;
        }
    }
    collapsed.trim().to_owned()
}

pub(super) fn had_tool_boilerplate_tags(raw_desc: &str) -> bool {
    raw_desc.contains("<example>")
        || raw_desc.contains("<examples>")
        || raw_desc.contains("<commentary>")
}

pub(super) fn compact_tool_description(raw_desc: &str) -> (String, bool) {
    let collapsed = collapse_tool_description(raw_desc);
    let (compacted, truncated) = compact_middle_chars(&collapsed, 600);
    (compacted, truncated || had_tool_boilerplate_tags(raw_desc))
}

pub(super) fn compact_code_mode_tool_description<S: TruncationSpillSink>(
    raw_desc: &str,
    max_bytes: usize,
    spill: &mut S,
) -> (String, bool) {
    let collapsed = collapse_tool_description(raw_desc);
    let stripped_tags = had_tool_boilerplate_tags(raw_desc);
    if collapsed.len() <= max_bytes {
        if stripped_tags {
            if let Some(path) =
                spill.spill_for_budget("Code Mode tool declarations", raw_desc, max_bytes)
            {
                let with_note = format!(
                    "{collapsed}\n  [Full unstripped Code Mode tool description saved locally at `{path}`.]"
                );
                if with_note.len() <= max_bytes {
                    return (with_note, true);
                }
            }
            (collapsed, true)
        } else {
            (collapsed, false)
        }
    } else {
        (
            truncate_head_tail_lines_from_source(
                &collapsed,
                raw_desc,
                None,
                max_bytes,
                "Code Mode tool declarations",
                spill,
            ),
            true,
        )
    }
}

pub(super) fn compact_json_schema(raw_schema: &str) -> (String, bool) {
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw_schema) else {
        return (raw_schema.trim().to_owned(), false);
    };
    let mut truncated_any = false;
    slim_schema_value(&mut val, &mut truncated_any);
    let serialized = serde_json::to_string(&val).unwrap_or_else(|_| raw_schema.trim().to_owned());
    (serialized, truncated_any)
}

pub(super) fn slim_schema_value(val: &mut serde_json::Value, truncated_any: &mut bool) {
    match val {
        serde_json::Value::Object(map) => {
            let _ = map.remove("$schema");
            let _ = map.remove("additionalProperties");
            if let Some(serde_json::Value::String(desc)) = map.get_mut("description")
                && desc.chars().count() > 140
            {
                let (short, _) = compact_middle_chars(desc, 140);
                *desc = short;
                *truncated_any = true;
            }
            for child in map.values_mut() {
                slim_schema_value(child, truncated_any);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                slim_schema_value(item, truncated_any);
            }
        }
        _ => {}
    }
}
