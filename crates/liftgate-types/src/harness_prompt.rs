//! Tool-signature-driven harness identification and version-resilient system prompt distillation.
//!
//! ### Core Design Invariants
//! 1. **Zero System-Prompt Sniffing for Identification**: [`detect_harness_by_tools`] inspects
//!    **only** normalized caller tool definitions ([`CanonicalToolSpec`] names, JSON schema
//!    properties, and tool-level Code Mode / URI metadata) — never `system` or `instructions`
//!    text, which changes across harness releases and could misclassify generic API callers.
//! 2. **Safe Generic Passthrough**: Callers without positive characteristic harness tools (such
//!    as raw OpenAI/Anthropic SDK scripts, zero-tool chats, `/compact` summarization turns, or
//!    unfamiliar third-party agents) yield `None` from [`detect_harness_by_tools`] and keep their
//!    original prompts untouched.
//! 3. **Protocol-Slot & Structural Distillation**: Once a known CLI harness is positively
//!    identified by its tools, multi-kilobyte built-in CLI prompts are replaced at the wire
//!    protocol slot boundary with a compact ACP-aligned harness contract (`~500–600B`) while
//!    deterministically preserving workspace environment blocks (`<env>`, `<environment_context>`,
//!    `gitStatus:`), project/user rules (`<project-context>`, `<repo-rules>`, `<INSTRUCTIONS>`,
//!    `Instructions from:`, `--append-system-prompt`, short custom subagent prompts), sandbox
//!    `<permissions instructions>`, active Plan Mode contracts, and compact skill path indexes.

use std::collections::BTreeSet;

pub use liftgate_prompt_compact::compact_dsh_ptc_ts_sdk;
use liftgate_prompt_compact::{
    clean_trailing_system_segment, compact_auxiliary_developer_tags,
    compact_claude_environment_block, compact_codex_app_context, compact_codex_skills_instructions,
    compact_collaboration_mode, compact_pi_docs_block, compact_system_reminder_skills_block,
    compact_xml_skills_block_with_tag, extract_all_tag_blocks, extract_all_tag_inners,
    extract_bounded_git_status, extract_dsh_ptc_ts_fence, extract_instructions_from_tail,
    transform_tag_blocks,
};

use crate::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalToolKind, CanonicalToolSpec, ProtocolDeveloperSlot,
    ProtocolDeveloperSlotKind,
};
use crate::session_key::{
    is_code_mode_custom_exec, is_codex_exec_orchestrator_tool, is_dsh_run_code_orchestrator_tool,
    is_omp_eval_orchestrator_tool, is_opencode_execute_orchestrator_tool,
    is_pi_codemode_orchestrator_tool, strip_billing_noise, wrap_developer_instructions_block,
};

/// Minimum UTF-8 byte length above which a harness's primary `system` / `instructions` slot is
/// treated as built-in CLI boilerplate and replaced unconditionally (preserving structured
/// workspace/rule blocks embedded within it), independent of version-specific prompt prose.
///
/// Shorter primary prompts (`< 1,500B`) that do not start with a known built-in CLI preamble
/// (for example, specialized `.claude/agents/*.md` subagent roles or explicit `--system-prompt`
/// overrides) are retained alongside the compact ACP formatting contract.
const BUILTIN_BASE_PROMPT_MIN_BYTES: usize = 1_500;

/// Persona-neutral Codex CLI & Codex App workspace contract (`< 900B`), delegating tool-routing
/// rules to `<api_gateway_bridge_rules>` while aligning live commentary + `update_plan` progress
/// and avoiding identity conflicts with host system prompts (`<identity>`).
pub const CODEX_DISTILLED_PROMPT: &str = "\
Workspace & response contract (be precise, safe, and concise):
- Resolve the user's request end-to-end; inspect the workspace directly (`rg`, `rg --files`) rather than guessing, and validate changes with targeted checks.
- Obey scoped `AGENTS.md` files (deeper overrides parent; user/developer instructions take precedence). Never commit or create git branches unless asked.
- Share concise 1-sentence progress commentary before starting tool work and when shifting phases or uncovering key findings (skip pleasantries/filler and unchanged repeats); for multi-step work when `update_plan` is available (never in `Plan Mode`), maintain a short 3-7 step plan with at most one `in_progress` step without repeating the checklist in prose.
- Keep your final answer self-contained in GitHub-flavored Markdown (earlier commentary collapses once the final answer renders), wrap identifiers/paths/commands in backticks, and format file references as inline `path/to/file:line` (never emit `file://` URIs, `【F:...】` citations, or host `<appDataDir>/brain` artifacts).";

/// Persona-neutral Claude Code (`claude`) workspace contract (`< 550B`).
pub const CLAUDE_CODE_DISTILLED_PROMPT: &str = "\
Workspace & response contract (be direct, accurate, and concise):
- Inspect files and code directly before editing; make minimal, targeted changes within scope and verify with relevant builds/tests.
- Honor `CLAUDE.md`, `AGENTS.md`, and active `<system-reminder>` / Plan Mode constraints. Never commit, push, or open PRs unless explicitly asked.
- Keep responses brief and scannable in Markdown; reference code as `path/to/file:line` (never emit `file://` URIs or write host `<appDataDir>/brain` artifacts).";

/// Persona-neutral OpenCode (`opencode`) workspace contract (`< 550B`).
pub const OPENCODE_DISTILLED_PROMPT: &str = "\
Workspace & response contract (be concise, precise, and direct):
- Inspect the workspace before making assumptions, keep edits minimal and idiomatic, and verify changes when appropriate.
- Follow any `AGENTS.md`, `CLAUDE.md`, project rules, and active mode constraints (`plan` / read-only vs build). Never commit or push unless asked.
- Keep replies terse in Markdown and cite locations as `path/to/file:line` (never emit `file://` URIs or host `<appDataDir>/brain` artifacts).";

/// Persona-neutral Oh My Pi (`omp`) workspace contract (`< 600B`).
pub const OMP_DISTILLED_PROMPT: &str = "\
Workspace & response contract (be terse, accurate, and evidence-first):
- Inspect code before editing, prefer simple zero-overhead designs, verify changes with targeted checks, and never commit or push unless asked.
- Honor `<project-context>`, `AGENTS.md`, and active mode constraints.
- When using `omp`'s `edit` tool with hashline anchors, always copy exact `LINE#TAG` anchors returned by `read` (never invent tags).
- Reference code as `path/to/file:line` (never emit `file://` URIs or host `<appDataDir>/brain` artifacts).";

/// Persona-neutral Pi (`pi` / `@earendil-works/pi-coding-agent`) workspace contract (`< 550B`).
pub const PI_DISTILLED_PROMPT: &str = "\
Workspace & response contract (be concise, direct, and accurate):
- Inspect files before editing, keep changes minimal and idiomatic, verify with targeted checks, and never commit or push unless asked.
- Honor `<project_context>`, `<project_instructions>`, `<addendum>`, `AGENTS.md`, `CLAUDE.md`, and active skills.
- When calling `edit`, pass exact literal `edits: [{ oldText, newText }]` slices from the current file.
- Format replies in Markdown and cite locations as `path/to/file:line` (never emit `file://` URIs or host `<appDataDir>/brain` artifacts).";

/// Persona-neutral DeepSeek Harness (`dsh` / `@deepseek-ai/dsh`) workspace contract (`< 600B`).
pub const DSH_DISTILLED_PROMPT: &str = "\
Workspace & response contract (be direct, accurate, and concise):
- Inspect workspace files before editing, fix root causes cleanly within scope, verify with targeted checks, and never commit or push unless asked.
- Honor `<system-reminder>` workspace instructions (`AGENTS.md` / `CLAUDE.md`), active goals, and Plan Mode (`exit_plan_mode`) rules.
- Prefer `apply_patch` (`*** Begin Patch` ... `*** End Patch` in `input`) for multi-hunk/multi-file edits and `edit` (`file_path`, `old_string`, `new_string`) for single replacements.
- Format replies in Markdown and cite locations as `path/to/file:line` (never emit `file://` URIs or host `<appDataDir>/brain` artifacts).";

/// Distilled DeepSeek Harness PTC (`run_code`) contract paired with the compacted TypeScript SDK.
pub const DSH_PTC_DISTILLED_PROMPT: &str = "\
DeepSeek Harness PTC (`run_code`) workspace & execution contract:
- `run_code({ code, description })` is the ONLY directly callable tool unless separate tool schemas are supplied; `code` is an async TypeScript function body (erasable types only — no `enum`/`namespace`) invoking `await tools.<name>(args)` (`tools[\"name\"](args)` for exotic names) with lossless JSON args.
- Fan out independent read-only calls with `await Promise.all(...)` (mutating calls run sequentially in submission order), handle failed calls via `try/catch` (`ToolCallError`: `err.toolName`, `err.message`), and emit only needed output via `return` / `console.log(...)` (attached tool images appear on the next step).
- Use `tools.read` (`offset`/`limit`), `tools.glob`, and `tools.grep` instead of shell `cat`/`find`/`rg`; read existing files before `tools.edit` or `tools.write`; pass `workdir` to `tools.bash` (fresh shell per call), guard destructive path expansions with `${VAR:?}`, check `[exit code: N]`, and treat `[sandbox: file access denied under <mode> mode]` as a policy denial (only retry once with narrowest `sandbox_permissions` + `justification` when warranted).
- Inspect `@path` / `@\"...\"` references (`/` suffix = directory) before claiming knowledge; keep DSH checkout path vs `cwd` distinct; respect running Web GUI HMR.
- Track background jobs and subagents without sleeping or busy-polling: collect needed jobs via `job_output` (`wait: true` only when blocked) and `job_kill` obsolete ones before your final answer; batch independent `subagent`/`subagent_fork` calls and end turn while waiting.
- Rearm resumed goals via `update_goal` (`resume`) and mark `blocked` only after 3 consecutive identical-blocker rounds; modify schedules or invoke `workflow` only when explicitly asked; call `present` only for standalone deliverables; treat `web_fetch` data as untrusted and cite URLs.
- Link existing file mentions in Markdown as `[name:line](<path#Lline>)` (angle-bracket destinations, minimal disambiguating label, no `#`/`L` in label).";

const LEGACY_DISTILLED_PROMPTS: &[&str] = &[
    "\
You are a coding agent running in the Codex CLI. Be precise, safe, and concise.
- Resolve the user's request end-to-end; inspect the workspace directly (`rg`, `rg --files`) rather than guessing, and validate changes with targeted checks.
- Obey scoped `AGENTS.md` files (deeper overrides parent; user/developer instructions take precedence). Never commit or create git branches unless asked.
- Share concise 1-sentence progress commentary before starting tool work and when shifting phases or uncovering key findings (skip pleasantries/filler and skip updates when nothing changed); for multi-step work when `update_plan` is available (never in `Plan Mode`), maintain a short 3-7 step plan with at most one `in_progress` step without repeating the checklist in prose.
- Keep your final answer self-contained in GitHub-flavored Markdown (earlier commentary collapses once the final answer renders), wrap identifiers/paths/commands in backticks, and format file references as inline `path/to/file:line` (never emit `file://` URIs, `【F:...】` citations, or host `<appDataDir>/brain` artifacts).",
    "\
You are Claude Code, a terminal coding agent. Be direct, accurate, and concise.
- Inspect files and code directly before editing; make minimal, targeted changes within scope and verify with relevant builds/tests.
- Honor `CLAUDE.md`, `AGENTS.md`, and active `<system-reminder>` / Plan Mode constraints. Never commit, push, or open PRs unless explicitly asked.
- Keep responses brief and scannable in Markdown; reference code as `path/to/file:line` (never emit `file://` URIs or write host `<appDataDir>/brain` artifacts).",
    "\
You are OpenCode, an interactive CLI coding agent. Be concise, precise, and direct.
- Inspect the workspace before making assumptions, keep edits minimal and idiomatic, and verify changes when appropriate.
- Follow any `AGENTS.md`, `CLAUDE.md`, project rules, and active mode constraints (`plan` / read-only vs build). Never commit or push unless asked.
- Keep replies terse in Markdown and cite locations as `path/to/file:line` (never emit `file://` URIs or host `<appDataDir>/brain` artifacts).",
    "\
You are Oh My Pi (`omp`), an evidence-first CLI coding agent. Be terse, accurate, and direct.
- Inspect code before editing, prefer simple zero-overhead designs, verify changes with targeted checks, and never commit or push unless asked.
- Honor `<project-context>`, `AGENTS.md`, and active mode constraints.
- When using `omp`'s `edit` tool with hashline anchors, always copy exact `LINE#TAG` anchors returned by `read` (never invent tags).
- Reference code as `path/to/file:line` (never emit `file://` URIs or host `<appDataDir>/brain` artifacts).",
];

/// Optional ingress wire-protocol hint supplied by the HTTP route or virtualizer layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProtocolHint {
    #[default]
    Unknown,
    OpenAiResponses,
    AnthropicMessages,
}

/// Closed set of statically dispatched built-in harness profiles.
///
/// Exhaustive `match` blocks without `_` wildcards ensure compile-time completeness across
/// tool virtualization and system prompt distillation whenever a new harness is added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DetectedHarness {
    Codex,
    ClaudeCode,
    OpenCode,
    Omp,
    Pi,
    Dsh,
    Generic,
}

impl DetectedHarness {
    /// Stable lowercase identifier matching `HarnessToolProfile::ID`.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::OpenCode => "opencode",
            Self::Omp => "omp",
            Self::Pi => "pi",
            Self::Dsh => "dsh",
            Self::Generic => "generic",
        }
    }
}

/// Returns the compact distilled base system prompt for a known CLI harness, or `None` for
/// [`DetectedHarness::Generic`].
#[must_use]
pub const fn distilled_harness_system_prompt(harness: DetectedHarness) -> Option<&'static str> {
    match harness {
        DetectedHarness::Codex => Some(CODEX_DISTILLED_PROMPT),
        DetectedHarness::ClaudeCode => Some(CLAUDE_CODE_DISTILLED_PROMPT),
        DetectedHarness::OpenCode => Some(OPENCODE_DISTILLED_PROMPT),
        DetectedHarness::Omp => Some(OMP_DISTILLED_PROMPT),
        DetectedHarness::Pi => Some(PI_DISTILLED_PROMPT),
        DetectedHarness::Dsh => Some(DSH_DISTILLED_PROMPT),
        DetectedHarness::Generic => None,
    }
}

/// Returns `true` when `parameters_json` is a JSON Schema object declaring `prop_name` under `"properties"`.
#[must_use]
pub fn json_schema_declares_property(parameters_json: &str, prop_name: &str) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(parameters_json) else {
        return false;
    };
    val.get("properties")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|props| props.contains_key(prop_name))
}

/// Returns `true` when a tool named `patch` carries OpenCode's V4A `patchText` / `*** Begin Patch`
/// contract rather than a generic unified-diff or JSON-Patch schema.
#[must_use]
pub fn is_opencode_v4a_patch_spec(spec: &CanonicalToolSpec) -> bool {
    if spec.name != "patch" {
        return false;
    }
    let desc_has_v4a = spec
        .description
        .as_deref()
        .is_some_and(|d| d.contains("*** Begin Patch"));
    match &spec.kind {
        CanonicalToolKind::Function { parameters_json } => {
            json_schema_declares_property(parameters_json, "patchText")
                || (desc_has_v4a && json_schema_declares_property(parameters_json, "patch"))
        }
        CanonicalToolKind::Custom { format_json } => {
            let grammar_has_v4a = format_json
                .as_deref()
                .is_some_and(|g| g.contains("*** Begin Patch"));
            desc_has_v4a || grammar_has_v4a
        }
    }
}

/// Returns `true` when an `edit` tool carries Oh My Pi (`omp`)'s `{ input: string }` or custom
/// Lark grammar shape (`hashline` / `sloppy` / `magic` / `apply_patch`).
#[must_use]
pub fn is_omp_input_edit_spec(spec: &CanonicalToolSpec) -> bool {
    if spec.name != "edit" {
        return false;
    }
    match &spec.kind {
        CanonicalToolKind::Custom { .. } => true,
        CanonicalToolKind::Function { parameters_json } => {
            json_schema_declares_property(parameters_json, "input")
                && !json_schema_declares_property(parameters_json, "oldString")
                && !json_schema_declares_property(parameters_json, "old_string")
        }
    }
}

#[must_use]
fn is_omp_distinctive_bash_or_todo_spec(spec: &CanonicalToolSpec) -> bool {
    let CanonicalToolKind::Function { parameters_json } = &spec.kind else {
        return false;
    };
    match spec.name.as_str() {
        "bash" => {
            json_schema_declares_property(parameters_json, "pty")
                && json_schema_declares_property(parameters_json, "ready")
        }
        "todo" => {
            json_schema_declares_property(parameters_json, "op")
                && json_schema_declares_property(parameters_json, "items")
        }
        _ => false,
    }
}

/// Runtime context signal tags preserved verbatim when distilling a harness's primary base
/// prompt (`AGENTS.md`: forwarded to the model intact and normalized only inside
/// `session_key::strip_unstable_harness_noise` for deterministic prefix hashing).
const RUNTIME_CONTEXT_SIGNAL_TAGS: &[(&str, &str)] = &[
    ("<system-reminder>", "</system-reminder>"),
    ("<total_tokens>", "</total_tokens>"),
    ("<budget:token_budget>", "</budget:token_budget>"),
    ("<context_window>", "</context_window>"),
    ("<context_window_reminder>", "</context_window_reminder>"),
    ("<rollout_budget>", "</rollout_budget>"),
    ("<current_time>", "</current_time>"),
    ("<current_time_reminder>", "</current_time_reminder>"),
    ("<current_time_unavailable>", "</current_time_unavailable>"),
    ("<current_date>", "</current_date>"),
    ("<timestamp>", "</timestamp>"),
];

/// Distinguishes OpenAI Codex's array-command `shell` tool (`command: string[]` + `workdir`)
/// from OpenCode v2's string-command `shell` tool (`command: string`).
#[must_use]
fn is_codex_array_shell_spec(spec: &CanonicalToolSpec) -> bool {
    if spec.name != "shell" {
        return false;
    }
    let CanonicalToolKind::Function { parameters_json } = &spec.kind else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(parameters_json) else {
        return false;
    };
    let Some(props) = val.get("properties").and_then(serde_json::Value::as_object) else {
        return false;
    };
    props
        .get("command")
        .and_then(|cmd| cmd.get("type"))
        .and_then(serde_json::Value::as_str)
        == Some("array")
}

#[must_use]
fn is_opencode_string_shell_spec(spec: &CanonicalToolSpec) -> bool {
    if spec.name != "shell" {
        return false;
    }
    let CanonicalToolKind::Function { parameters_json } = &spec.kind else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(parameters_json) else {
        return false;
    };
    let Some(props) = val.get("properties").and_then(serde_json::Value::as_object) else {
        return false;
    };
    props
        .get("command")
        .and_then(|cmd| cmd.get("type"))
        .and_then(serde_json::Value::as_str)
        == Some("string")
}

/// Parameter-naming convention of a lowercase `read` / `write` / `edit` file tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileToolConvention {
    /// OpenCode's camelCase `filePath` / `oldString`.
    OpenCode,
    /// Pi (`@earendil-works/pi-coding-agent` / `@mariozechner/pi-coding-agent`):
    /// `path` plus `edits: [{ oldText, newText }]`.
    Pi,
    /// DeepSeek Harness (`@deepseek-ai/dsh`) or snake_case file tools: `file_path` / `old_string`.
    Dsh,
    /// An edit shape shared by callers with no positive harness identification.
    Foreign,
}

/// Classifies a lowercase file tool by its parameter names; `None` when the tool is not a file
/// tool or its schema carries no harness-specific naming (such as a bare `path`).
#[must_use]
fn file_tool_convention(spec: &CanonicalToolSpec) -> Option<FileToolConvention> {
    if !matches!(spec.name.as_str(), "read" | "write" | "edit") {
        return None;
    }
    let CanonicalToolKind::Function { parameters_json } = &spec.kind else {
        return None;
    };
    let schema = serde_json::from_str::<serde_json::Value>(parameters_json).ok()?;
    let props = schema.get("properties")?.as_object()?;
    if props.contains_key("filePath") || props.contains_key("oldString") {
        Some(FileToolConvention::OpenCode)
    } else if spec.name == "edit"
        && props
            .get("edits")
            .and_then(|edits| edits.pointer("/items/properties"))
            .and_then(serde_json::Value::as_object)
            .is_some_and(|fields| fields.contains_key("oldText") && fields.contains_key("newText"))
    {
        Some(FileToolConvention::Pi)
    } else if props.contains_key("file_path") || props.contains_key("old_string") {
        Some(FileToolConvention::Dsh)
    } else if props.contains_key("edits") || props.contains_key("oldText") {
        Some(FileToolConvention::Foreign)
    } else {
        None
    }
}

/// Strictly identifies a known CLI coding harness from characteristic tool signatures alone.
///
/// Returns `None` when `client_tools` is empty or lacks distinctive harness-owned tools, ensuring
/// generic SDK callers and unknown third-party agents never have their system prompts rewritten.
/// Generic single-word tool names (`shell`, `execute`, `question`, `skill`, `subagent`, `Bash`,
/// `Agent`) never establish harness identity on their own without harness-specific metadata or
/// companion harness tools. Lowercase `read` / `write` / `edit` / `bash` sets, which pi and dsh
/// share with OpenCode, only count as OpenCode alongside OpenCode's camelCase file schema or a
/// v2 marker tool, and another harness's file schema rules out OpenCode and Codex companion
/// matches entirely.
#[must_use]
pub fn detect_harness_by_tools(client_tools: &[CanonicalToolSpec]) -> Option<DetectedHarness> {
    let mut has_codex_strong_identity = false;
    let mut codex_companion_count: u32 = 0;
    let mut codex_score: u32 = 0;

    let mut has_claude_strong_identity = false;
    let mut claude_companion_count: u32 = 0;
    let mut claude_score: u32 = 0;

    let mut has_opencode_strong_identity = false;
    let mut has_opencode_v2_marker = false;
    let mut has_opencode_file_schema = false;
    let mut has_foreign_file_schema = false;
    let mut opencode_companion_count: u32 = 0;
    let mut opencode_score: u32 = 0;

    let mut has_omp_identity = false;
    let mut omp_primary_score: u32 = 0;
    let mut omp_secondary_score: u32 = 0;

    let mut has_pi_strong_identity = false;
    let mut has_pi_file_schema = false;
    let mut pi_score: u32 = 0;

    let mut has_dsh_strong_identity = false;
    let mut has_dsh_file_schema = false;
    let mut has_dsh_distinct_companion = false;
    let mut dsh_score: u32 = 0;

    for spec in client_tools {
        let name = spec.name.as_str();
        match file_tool_convention(spec) {
            Some(FileToolConvention::OpenCode) => has_opencode_file_schema = true,
            Some(FileToolConvention::Pi) => {
                has_pi_file_schema = true;
                has_pi_strong_identity = true;
                has_foreign_file_schema = true;
                pi_score = pi_score.saturating_add(5);
            }
            Some(FileToolConvention::Dsh) => {
                has_dsh_file_schema = true;
                has_foreign_file_schema = true;
                dsh_score = dsh_score.saturating_add(2);
            }
            Some(FileToolConvention::Foreign) => has_foreign_file_schema = true,
            None => {}
        }
        if (is_code_mode_custom_exec(spec) && !matches!(name, "execute" | "codemode"))
            || is_codex_exec_orchestrator_tool(spec)
            || matches!(
                name,
                "exec_command"
                    | "write_stdin"
                    | "__codex_local_shell"
                    | "__codex_tool_search"
                    | "request_user_input_async"
                    | "send_message_to_user_async"
                    | "send_user_message_async"
                    | "js_repl"
                    | "js_repl_reset"
            )
            || name.starts_with("mcp__codex_apps__")
            || name.starts_with("mcp__codex_tui")
            || name.starts_with("mcp__node_repl")
            || name.starts_with("mcp__cua_repl")
            || name.starts_with("multi_agent_v1.")
            || (name == "apply_patch" && matches!(spec.kind, CanonicalToolKind::Custom { .. }))
            || spec
                .description
                .as_deref()
                .is_some_and(|d| d.contains("exec tool declaration:"))
        {
            has_codex_strong_identity = true;
            codex_score = codex_score.saturating_add(4);
        } else if is_codex_array_shell_spec(spec)
            || matches!(
                name,
                "shell_command"
                    | "apply_patch"
                    | "view_image"
                    | "update_plan"
                    | "request_user_input"
                    | "spawn_agent"
                    | "wait_agent"
                    | "close_agent"
                    | "resume_agent"
            )
            || name.starts_with("clock.")
        {
            codex_companion_count = codex_companion_count.saturating_add(1);
            codex_score = codex_score.saturating_add(2);
        }

        if matches!(
            name,
            "MultiEdit"
                | "NotebookEdit"
                | "TodoWrite"
                | "TaskCreate"
                | "TaskUpdate"
                | "TaskGet"
                | "TaskList"
                | "TaskOutput"
                | "TaskStop"
                | "BashOutput"
                | "KillShell"
                | "EnterPlanMode"
                | "ExitPlanMode"
                | "EnterWorktree"
                | "ExitWorktree"
                | "Workflow"
                | "AskUserQuestion"
                | "SlashCommand"
                | "ToolSearch"
                | "DeferredToolPlaceholder"
                | "ReportFindings"
                | "ListAgents"
                | "TeamCreate"
                | "TeamDelete"
                | "CronCreate"
                | "CronDelete"
                | "CronList"
                | "ScheduleWakeup"
                | "PushNotification"
                | "RemoteTrigger"
                | "ListMcpResourcesTool"
                | "ReadMcpResourceTool"
        ) || name.starts_with("mcp__claude_ai_")
            || name.starts_with("mcp__plugin_")
        {
            has_claude_strong_identity = true;
            claude_score = claude_score.saturating_add(4);
        } else if matches!(
            name,
            "Bash"
                | "PowerShell"
                | "REPL"
                | "Agent"
                | "Skill"
                | "SendMessage"
                | "Monitor"
                | "Read"
                | "Edit"
                | "Write"
                | "Glob"
                | "Grep"
                | "LS"
                | "LSP"
                | "WebFetch"
                | "WebSearch"
        ) {
            claude_companion_count = claude_companion_count.saturating_add(1);
            let weight = if matches!(name, "Bash" | "PowerShell" | "REPL" | "Agent" | "Skill") {
                4
            } else {
                2
            };
            claude_score = claude_score.saturating_add(weight);
        }

        if matches!(
            name,
            "webfetch" | "websearch" | "todowrite" | "todoread" | "codesearch" | "multiedit"
        ) || is_opencode_v4a_patch_spec(spec)
            || is_opencode_execute_orchestrator_tool(spec)
            || name.starts_with("opencode_")
            || name.starts_with("opencode.")
            || spec
                .description
                .as_deref()
                .is_some_and(|d| d.contains("Code Mode runtime") || d.contains("Code Mode catalog"))
        {
            has_opencode_strong_identity = true;
            opencode_score = opencode_score.saturating_add(4);
        } else if is_opencode_string_shell_spec(spec)
            || matches!(name, "question" | "batch")
            || name.starts_with("automation_")
            || name.starts_with("machine_")
        {
            has_opencode_v2_marker = true;
            opencode_companion_count = opencode_companion_count.saturating_add(1);
            opencode_score = opencode_score.saturating_add(4);
        } else if matches!(
            name,
            "bash"
                | "read"
                | "edit"
                | "write"
                | "glob"
                | "grep"
                | "lsp"
                | "execute"
                | "skill"
                | "subagent"
        ) {
            opencode_companion_count = opencode_companion_count.saturating_add(1);
            opencode_score = opencode_score.saturating_add(2);
        }

        if is_omp_eval_orchestrator_tool(spec)
            || is_omp_input_edit_spec(spec)
            || is_omp_distinctive_bash_or_todo_spec(spec)
            || matches!(
                name,
                "ast_edit"
                    | "ast_grep"
                    | "context_notes"
                    | "new_context"
                    | "manage_skill"
                    | "memory_edit"
            )
            || name.starts_with("hindsight_")
            || name.starts_with("mnemopi_")
            || spec.description.as_deref().is_some_and(|d| {
                d.contains("help://")
                    || d.contains("omp://")
                    || d.contains("Copy `[FILENAME#TAG]`")
                    || d.contains("Copy [FILENAME#TAG]")
                    || d.contains("Put line ranges in `path`")
            })
        {
            has_omp_identity = true;
            omp_primary_score = omp_primary_score.saturating_add(5);
        } else if matches!(
            name,
            "checkpoint"
                | "rewind"
                | "security_scan"
                | "ask"
                | "web_search"
                | "retain"
                | "recall"
                | "reflect"
                | "learn"
                | "find"
                | "debug"
                | "yield"
                | "bash"
                | "read"
                | "edit"
                | "write"
                | "glob"
                | "grep"
                | "lsp"
                | "task"
                | "todo"
        ) || name.starts_with("irc_")
        {
            omp_secondary_score = omp_secondary_score.saturating_add(2);
        }

        if is_pi_codemode_orchestrator_tool(spec)
            || spec.description.as_deref().is_some_and(|d| {
                d.contains("PI_SESSION_ID")
                    || d.contains("PI_CODING_AGENT")
                    || d.contains("https://pi.dev/")
            })
        {
            has_pi_strong_identity = true;
            pi_score = pi_score.saturating_add(5);
        } else if matches!(
            name,
            "read"
                | "bash"
                | "powershell"
                | "edit"
                | "write"
                | "grep"
                | "find"
                | "ls"
                | "tool_search"
        ) {
            pi_score = pi_score.saturating_add(2);
        }

        if is_dsh_run_code_orchestrator_tool(spec)
            || matches!(
                name,
                "cordis_inspect"
                    | "plugin_manager"
                    | "plugin_market"
                    | "list_subagent_models"
                    | "subagent_oar"
                    | "session_event_read"
                    | "session_event_search"
                    | "session_event_trace"
                    | "user_terminal_list"
                    | "user_terminal_read"
            )
        {
            has_dsh_strong_identity = true;
            dsh_score = dsh_score.saturating_add(5);
        } else if matches!(
            name,
            "pwsh"
                | "read_image"
                | "todo_write"
                | "ask_user_question"
                | "exit_plan_mode"
                | "job_list"
                | "job_output"
                | "job_kill"
                | "present"
                | "interrupt_agent"
                | "list_agents"
                | "create_goal"
                | "get_goal"
                | "update_goal"
                | "schedule_create"
                | "schedule_edit"
                | "schedule_list"
                | "schedule_view"
                | "team_task_create"
                | "team_task_get"
                | "team_task_list"
                | "team_task_update"
                | "terminal_open"
                | "terminal_read"
                | "terminal_send"
                | "terminal_close"
                | "terminal_list"
                | "terminal_signal"
                | "list_session"
                | "list_workspace"
                | "session_search"
                | "session_trace"
                | "session_send_message"
                | "enter_worktree"
                | "exit_worktree"
                | "document_convert"
                | "document_recalculate"
                | "document_render"
        ) || name.starts_with("stagehand_")
            || name.starts_with("im_")
        {
            has_dsh_distinct_companion = true;
            dsh_score = dsh_score.saturating_add(3);
        } else if matches!(
            name,
            "read"
                | "write"
                | "edit"
                | "apply_patch"
                | "glob"
                | "grep"
                | "bash"
                | "lsp"
                | "skill"
                | "subagent"
                | "send_message"
                | "wait_agent"
                | "web_search"
                | "web_fetch"
                | "workflow"
        ) {
            dsh_score = dsh_score.saturating_add(1);
        }
    }

    let omp_effective = if has_omp_identity {
        omp_primary_score.saturating_add(omp_secondary_score)
    } else {
        0
    };
    let pi_effective = if !has_omp_identity && !has_dsh_file_schema && has_pi_strong_identity {
        pi_score
    } else {
        0
    };
    let dsh_effective = if !has_omp_identity
        && !has_claude_strong_identity
        && (has_dsh_strong_identity
            || (has_dsh_file_schema && !has_pi_file_schema && has_dsh_distinct_companion))
    {
        dsh_score
    } else {
        0
    };
    let opencode_effective = if has_opencode_strong_identity
        || (!has_omp_identity
            && !has_foreign_file_schema
            && ((has_opencode_file_schema && opencode_companion_count >= 4)
                || (has_opencode_v2_marker && opencode_companion_count >= 3)))
    {
        opencode_score
    } else {
        0
    };
    let codex_effective =
        if has_codex_strong_identity || (codex_companion_count >= 2 && !has_foreign_file_schema) {
            codex_score
        } else {
            0
        };
    let claude_effective = if has_claude_strong_identity || claude_companion_count >= 2 {
        claude_score
    } else {
        0
    };

    let candidates = [
        (omp_effective, DetectedHarness::Omp),
        (pi_effective, DetectedHarness::Pi),
        (dsh_effective, DetectedHarness::Dsh),
        (opencode_effective, DetectedHarness::OpenCode),
        (codex_effective, DetectedHarness::Codex),
        (claude_effective, DetectedHarness::ClaudeCode),
    ];
    let mut winner: Option<(u32, DetectedHarness)> = None;
    for (score, harness) in candidates {
        if score > 0 && winner.is_none_or(|(best, _)| score > best) {
            winner = Some((score, harness));
        }
    }
    winner.map(|(_, harness)| harness)
}

/// Detects the active caller harness from tool signatures, falling back to `hint` for MCP tool
/// virtualization when a caller declares only generic/custom tools.
#[must_use]
pub fn detect_harness(hint: ProtocolHint, client_tools: &[CanonicalToolSpec]) -> DetectedHarness {
    detect_harness_by_tools(client_tools).unwrap_or(match hint {
        ProtocolHint::OpenAiResponses => DetectedHarness::Codex,
        ProtocolHint::AnthropicMessages => DetectedHarness::ClaudeCode,
        ProtocolHint::Unknown => DetectedHarness::Generic,
    })
}

/// Distills a single raw `system` / `instructions` string for a positively identified `harness`,
/// preserving embedded workspace metadata (`<env>`, `<project-context>`, `Instructions from:`,
/// `gitStatus:`, compacted `<skills>`) and short custom role overrides.
#[must_use]
pub fn distill_harness_base_prompt(harness: DetectedHarness, raw_system: &str) -> String {
    let cleaned = strip_billing_noise(raw_system);
    let trimmed = cleaned.trim();
    if trimmed.starts_with(DSH_PTC_DISTILLED_PROMPT) {
        return trimmed.to_owned();
    }
    // DSH PTC provides the callable TypeScript SDK in the primary prompt: replace verbose prose
    // with `DSH_PTC_DISTILLED_PROMPT` while losslessly compacting `ToolArgsMap` / `ToolOutputMap`.
    if harness == DetectedHarness::Dsh
        && trimmed.contains("Writing code for run_code")
        && trimmed.contains("declare const tools")
    {
        return distill_dsh_ptc_prompt(trimmed);
    }
    let Some(base_prompt) = distilled_harness_system_prompt(harness) else {
        return trimmed.to_owned();
    };
    if trimmed.is_empty() {
        return base_prompt.to_owned();
    }
    // Idempotence: already distilled on an earlier pass.
    if trimmed.starts_with(base_prompt) {
        return trimmed.to_owned();
    }

    let normalized_short = strip_legacy_distilled_prefix(trimmed);
    if normalized_short.len() == trimmed.len() && trimmed.len() >= BUILTIN_BASE_PROMPT_MIN_BYTES {
        let mut sections = vec![base_prompt.to_owned()];
        append_extracted_structured_sections(&mut sections, normalized_short);
        return sections.join("\n\n");
    }

    let compacted_custom = compact_auxiliary_developer_tags(normalized_short);
    let custom_trimmed = compacted_custom.trim();
    if custom_trimmed.is_empty() || is_exact_identity_banner(custom_trimmed) {
        base_prompt.to_owned()
    } else {
        format!("{base_prompt}\n\n{custom_trimmed}")
    }
}

/// Distills an ordered list of Anthropic `system` blocks for a positively identified `harness`,
/// replacing the built-in CLI system prompt while retaining `<env>`, `Instructions from:`,
/// `gitStatus:`, and user `--append-system-prompt` segments.
#[must_use]
pub fn distill_anthropic_system_prompt(
    harness: DetectedHarness,
    raw_segments: &[String],
) -> Option<String> {
    if raw_segments.is_empty() {
        return None;
    }
    let Some(base_prompt) = distilled_harness_system_prompt(harness) else {
        let joined = raw_segments
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        return (!joined.is_empty()).then_some(joined);
    };

    let meaningful: Vec<&str> = raw_segments
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut remaining = meaningful.as_slice();
    while let Some((&head, rest)) = remaining.split_first() {
        if is_exact_identity_banner(head) {
            remaining = rest;
        } else {
            break;
        }
    }

    let Some((&first, tail)) = remaining.split_first() else {
        return Some(base_prompt.to_owned());
    };

    let mut out_parts = vec![distill_harness_base_prompt(harness, first)];
    let primary_has_env = out_parts
        .first()
        .is_some_and(|p| p.contains("<env>") && p.contains("</env>"));

    for &seg in tail {
        let cleaned_seg = clean_trailing_system_segment(seg, primary_has_env);
        let seg_trimmed = cleaned_seg.trim();
        if !seg_trimmed.is_empty() {
            out_parts.push(seg_trimmed.to_owned());
        }
    }

    Some(out_parts.join("\n\n"))
}

/// Result of distilling one protocol developer slot's text.
enum SlotDistillation {
    /// The slot does not apply to this text (not a wrapped developer block); keep it verbatim.
    Keep,
    /// Forward this text instead.
    Replace(String),
    /// Forward nothing for this part.
    Drop,
}

/// Marks the base prompt as consumed by a slot lying before the rendered range.
fn note_slot_outside_range(kind: &ProtocolDeveloperSlotKind, consumed_base_slot: &mut bool) {
    match kind {
        ProtocolDeveloperSlotKind::PrimaryBase
        | ProtocolDeveloperSlotKind::AnthropicSystem { .. } => {
            *consumed_base_slot = true;
        }
        ProtocolDeveloperSlotKind::DeveloperItem {
            allow_standalone_base,
        } => {
            if *allow_standalone_base {
                *consumed_base_slot = true;
            }
        }
    }
}

/// Distills the text of one protocol developer slot; the single source of truth shared by
/// [`apply_developer_slots_to_slice`] and [`explain_developer_slot_rewrites`].
fn distill_slot_text(
    harness: DetectedHarness,
    kind: &ProtocolDeveloperSlotKind,
    text: &str,
    consumed_base_slot: &mut bool,
) -> SlotDistillation {
    let wrapped_or_drop = |body: &str| {
        wrap_developer_instructions_block(body)
            .map_or(SlotDistillation::Drop, SlotDistillation::Replace)
    };
    match kind {
        ProtocolDeveloperSlotKind::PrimaryBase => {
            *consumed_base_slot = true;
            let Some(inner) = unwrap_developer_instructions(text) else {
                return SlotDistillation::Keep;
            };
            wrapped_or_drop(&distill_harness_base_prompt(harness, inner))
        }
        ProtocolDeveloperSlotKind::AnthropicSystem {
            segments,
            json_schema_directive,
        } => {
            *consumed_base_slot = true;
            let mut distilled_parts = Vec::new();
            if let Some(distilled) = distill_anthropic_system_prompt(harness, segments) {
                distilled_parts.push(distilled);
            }
            if let Some(directive) = json_schema_directive {
                distilled_parts.push(directive.clone());
            }
            wrapped_or_drop(&distilled_parts.join("\n\n"))
        }
        ProtocolDeveloperSlotKind::DeveloperItem {
            allow_standalone_base,
        } => {
            let Some(inner) = unwrap_developer_instructions(text) else {
                return SlotDistillation::Keep;
            };
            if !*consumed_base_slot
                && *allow_standalone_base
                && looks_like_standalone_base_prompt(inner)
            {
                *consumed_base_slot = true;
                wrapped_or_drop(&distill_harness_base_prompt(harness, inner))
            } else {
                distill_harness_developer_item(harness, inner)
                    .map_or(SlotDistillation::Drop, |item| wrapped_or_drop(&item))
            }
        }
    }
}

/// Applies outbound prompt distillation strictly to protocol-originated developer/system slots in
/// `slice` (representing `messages[range_start..]`).
///
/// Conversational `user` and `assistant` parts are never listed in `slots`, so literal
/// `<developer_instructions>` text emitted by the assistant or user is preserved verbatim.
pub fn apply_developer_slots_to_slice(
    harness: DetectedHarness,
    slots: &[ProtocolDeveloperSlot],
    range_start: usize,
    slice: &mut Vec<CanonicalMessage>,
) {
    if distilled_harness_system_prompt(harness).is_none() || slots.is_empty() || slice.is_empty() {
        return;
    }

    let mut consumed_base_slot = false;
    let mut dropped_coords: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut touched_msgs: BTreeSet<usize> = BTreeSet::new();

    for slot in slots {
        let Some(rel_msg_idx) = slot.msg_index.checked_sub(range_start) else {
            note_slot_outside_range(&slot.kind, &mut consumed_base_slot);
            continue;
        };
        let Some(msg) = slice.get_mut(rel_msg_idx) else {
            continue;
        };
        let Some(CanonicalPart::Text(text)) = msg.parts.get_mut(slot.part_index) else {
            continue;
        };
        match distill_slot_text(harness, &slot.kind, text, &mut consumed_base_slot) {
            SlotDistillation::Keep => {}
            SlotDistillation::Replace(next) => *text = next,
            SlotDistillation::Drop => {
                dropped_coords.insert((rel_msg_idx, slot.part_index));
                touched_msgs.insert(rel_msg_idx);
            }
        }
    }

    if !dropped_coords.is_empty() {
        for &rel_msg_idx in &touched_msgs {
            if let Some(msg) = slice.get_mut(rel_msg_idx) {
                let mut part_idx = 0usize;
                msg.parts.retain(|_| {
                    let keep = !dropped_coords.contains(&(rel_msg_idx, part_idx));
                    part_idx = part_idx.saturating_add(1);
                    keep
                });
            }
        }
        let mut msg_idx = 0usize;
        slice.retain(|msg| {
            let drop_empty = touched_msgs.contains(&msg_idx) && msg.parts.is_empty();
            msg_idx = msg_idx.saturating_add(1);
            !drop_empty
        });
    }
}

/// One protocol developer slot whose forwarded text differs from what the harness sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeveloperSlotRewrite<'a> {
    pub msg_index: usize,
    pub part_index: usize,
    pub slot: &'static str,
    /// The harness's text as held in `messages`.
    pub original: &'a str,
    /// The forwarded text; `None` when the part was dropped.
    pub rewritten: Option<String>,
}

/// Stable wire label of a developer slot kind.
#[must_use]
pub const fn developer_slot_label(kind: &ProtocolDeveloperSlotKind) -> &'static str {
    match kind {
        ProtocolDeveloperSlotKind::PrimaryBase => "primary_base",
        ProtocolDeveloperSlotKind::AnthropicSystem { .. } => "anthropic_system",
        ProtocolDeveloperSlotKind::DeveloperItem { .. } => "developer_item",
    }
}

/// Lists, for the whole of `messages`, every developer slot that outbound distillation rewrites
/// or drops, using the exact per-slot logic of [`apply_developer_slots_to_slice`] (rendering from
/// any `range_start` distills each slot identically, so this also describes earlier turns).
#[must_use]
pub fn explain_developer_slot_rewrites<'a>(
    harness: DetectedHarness,
    slots: &[ProtocolDeveloperSlot],
    messages: &'a [CanonicalMessage],
) -> Vec<DeveloperSlotRewrite<'a>> {
    if distilled_harness_system_prompt(harness).is_none() {
        return Vec::new();
    }
    let mut consumed_base_slot = false;
    let mut out = Vec::new();
    for slot in slots {
        let Some(CanonicalPart::Text(text)) = messages
            .get(slot.msg_index)
            .and_then(|msg| msg.parts.get(slot.part_index))
        else {
            continue;
        };
        let rewritten = match distill_slot_text(harness, &slot.kind, text, &mut consumed_base_slot)
        {
            SlotDistillation::Keep => continue,
            SlotDistillation::Replace(next) if next == *text => continue,
            SlotDistillation::Replace(next) => Some(next),
            SlotDistillation::Drop => None,
        };
        out.push(DeveloperSlotRewrite {
            msg_index: slot.msg_index,
            part_index: slot.part_index,
            slot: developer_slot_label(&slot.kind),
            original: text,
            rewritten,
        });
    }
    out
}

/// Distills a single `role: "developer" | "system"` message item (outside the primary
/// `instructions` / `system` base slot) for `harness`, returning `None` when the item contains
/// only redundant harness-internal tool boilerplate.
#[must_use]
pub fn distill_harness_developer_item(harness: DetectedHarness, raw_inner: &str) -> Option<String> {
    let trimmed = raw_inner.trim();
    if trimmed.is_empty() {
        return None;
    }

    if harness == DetectedHarness::Omp && is_omp_internal_prelude_item(trimmed) {
        return None;
    }

    let mut processed = compact_auxiliary_developer_tags(trimmed);
    if harness == DetectedHarness::ClaudeCode {
        processed = compact_claude_environment_block(&processed);
    }
    if harness == DetectedHarness::Omp && processed.contains("</project-context>") {
        processed = transform_tag_blocks(&processed, "<critical>", "</critical>", |_| None);
    }

    let final_trimmed = processed.trim();
    if final_trimmed.is_empty() {
        None
    } else {
        Some(final_trimmed.to_owned())
    }
}

fn unwrap_developer_instructions(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix("<developer_instructions>")?
        .strip_suffix("</developer_instructions>")?;
    Some(inner.trim())
}

fn is_exact_identity_banner(text: &str) -> bool {
    let normalized = text.trim().trim_end_matches('.');
    normalized.eq_ignore_ascii_case("You are Claude Code")
        || normalized.eq_ignore_ascii_case("You are Claude Code, Anthropic's official CLI for Claude")
        || normalized.eq_ignore_ascii_case("You are a Claude agent, built on Anthropic's Claude Agent SDK")
        || normalized.eq_ignore_ascii_case("The assistant is Claude, created by Anthropic")
        || normalized.eq_ignore_ascii_case("You are Claude, created by Anthropic")
        || normalized.eq_ignore_ascii_case("You are an agent working with the user toward their goals, using your own judgment along the way")
        || normalized.eq_ignore_ascii_case("You are a coding agent assisting the user via their CLI harness")
        || normalized.eq_ignore_ascii_case(
            "You are OpenCode, an interactive CLI tool that helps users with software engineering tasks",
        )
        || normalized.eq_ignore_ascii_case(
            "You are opencode, an interactive CLI agent specializing in software engineering tasks",
        )
        || normalized.eq_ignore_ascii_case("You are omp's trusted coding assistant")
        || normalized.eq_ignore_ascii_case(
            "You are a coding assistant running inside pi, a coding agent harness. Help users inspect files, run commands, and modify code",
        )
        || normalized.eq_ignore_ascii_case("You are an AI agent powered by DeepSeek Harness")
        || (normalized.starts_with("You are a coding agent powered by the ")
            && normalized.ends_with(" model"))
        || normalized.eq_ignore_ascii_case(
            "You are a coding agent running in the Codex CLI, a terminal-based coding assistant. Be precise, safe, and helpful",
        )
}

fn strip_legacy_distilled_prefix(trimmed: &str) -> &str {
    for &legacy in LEGACY_DISTILLED_PROMPTS {
        if let Some(rest) = trimmed.strip_prefix(legacy) {
            return rest.trim();
        }
    }
    trimmed
}

fn looks_like_standalone_base_prompt(inner: &str) -> bool {
    let inner_trimmed = inner.trim();
    if is_exact_identity_banner(inner_trimmed)
        || inner_trimmed.starts_with("You are omp's trusted coding assistant")
        || inner_trimmed.starts_with("You are opencode, an interactive CLI")
        || inner_trimmed.starts_with("You are OpenCode, an interactive CLI")
        || LEGACY_DISTILLED_PROMPTS
            .iter()
            .any(|legacy| inner_trimmed.starts_with(legacy))
        || [
            CODEX_DISTILLED_PROMPT,
            CLAUDE_CODE_DISTILLED_PROMPT,
            OPENCODE_DISTILLED_PROMPT,
            OMP_DISTILLED_PROMPT,
            PI_DISTILLED_PROMPT,
            DSH_DISTILLED_PROMPT,
            DSH_PTC_DISTILLED_PROMPT,
        ]
        .into_iter()
        .any(|distilled| inner_trimmed.starts_with(distilled))
    {
        return true;
    }
    if inner.len() < BUILTIN_BASE_PROMPT_MIN_BYTES {
        return false;
    }
    // Do not mistake Codex/Claude's structured `<app-context>` / `# Environment` /
    // `<skills_instructions>` / `<permissions instructions>` / `<project-context>` developer item
    // for a primary `instructions` slot when `instructions` was omitted.
    !inner_trimmed.starts_with("<app-context>")
        && !inner_trimmed.starts_with("# Environment\n")
        && !inner_trimmed.starts_with("# Environment\r\n")
        && !inner_trimmed.starts_with("<skills_instructions>")
        && !inner_trimmed.starts_with("<available_skills>")
        && !inner_trimmed.starts_with("<permissions instructions>")
        && !inner_trimmed.starts_with("<collaboration_mode>")
        && !inner_trimmed.starts_with("<project-context>")
        && !inner_trimmed.starts_with("<project_context>")
        && !inner_trimmed.starts_with("<project_instructions")
        && !inner_trimmed.starts_with("<addendum>")
        && !inner_trimmed.starts_with("<cwd>")
        && !inner_trimmed.starts_with("<system-reminder>")
        && !inner_trimmed.starts_with("<INSTRUCTIONS>")
        && !inner_trimmed.starts_with("<env>")
        && !inner_trimmed.starts_with("<environment_context>")
}

fn is_omp_internal_prelude_item(trimmed: &str) -> bool {
    if trimmed.contains("<project-context>")
        || trimmed.contains("<repo-rules>")
        || trimmed.contains("<user-rules>")
        || trimmed.contains("<INSTRUCTIONS>")
        || trimmed.contains("<env>")
        || trimmed.contains("<environment_context>")
    {
        return false;
    }
    trimmed.contains("help://eval/")
        || trimmed.contains("eval `commit` namespace")
        || (trimmed.starts_with("# Browser user sessions") && trimmed.contains("Tern block"))
}

fn append_extracted_structured_sections(sections: &mut Vec<String>, raw: &str) {
    let mut outside_containers = transform_tag_blocks(
        raw,
        "<claude_background_info>",
        "</claude_background_info>",
        |_| None,
    );

    for (open_tag, close_tag) in [
        ("<env>", "</env>"),
        ("<environment_context>", "</environment_context>"),
        ("<project-context>", "</project-context>"),
        ("<project_context>", "</project_context>"),
        ("<addendum>", "</addendum>"),
        ("<cwd>", "</cwd>"),
        ("<system-reminder>", "</system-reminder>"),
        ("<INSTRUCTIONS>", "</INSTRUCTIONS>"),
        ("<permissions instructions>", "</permissions instructions>"),
    ] {
        for block in extract_all_tag_blocks(raw, open_tag, close_tag) {
            let trimmed_block = block.trim();
            if open_tag == "<system-reminder>" && trimmed_block.contains("<available_skills>") {
                sections.push(compact_system_reminder_skills_block(trimmed_block));
            } else {
                sections.push(trimmed_block.to_owned());
            }
        }
        outside_containers =
            transform_tag_blocks(&outside_containers, open_tag, close_tag, |_| None);
    }

    if !raw.contains("<project_context>") {
        for block in extract_all_tag_blocks(
            &outside_containers,
            "<project_instructions",
            "</project_instructions>",
        ) {
            sections.push(block.trim().to_owned());
        }
        outside_containers = transform_tag_blocks(
            &outside_containers,
            "<project_instructions",
            "</project_instructions>",
            |_| None,
        );
    }

    for app_inner in extract_all_tag_inners(raw, "<app-context>", "</app-context>") {
        if let Some(compacted) = compact_codex_app_context(app_inner) {
            sections.push(transform_tag_blocks(
                &compacted,
                "<skills_instructions>",
                "</skills_instructions>",
                compact_codex_skills_instructions,
            ));
        }
    }
    outside_containers = transform_tag_blocks(
        &outside_containers,
        "<app-context>",
        "</app-context>",
        |_| None,
    );

    for collab_inner in extract_all_tag_inners(raw, "<collaboration_mode>", "</collaboration_mode>")
    {
        sections.push(compact_collaboration_mode(collab_inner));
    }
    outside_containers = transform_tag_blocks(
        &outside_containers,
        "<collaboration_mode>",
        "</collaboration_mode>",
        |_| None,
    );

    if !raw.contains("<project-context>") {
        for (open_tag, close_tag) in [
            ("<repo-rules>", "</repo-rules>"),
            ("<user-rules>", "</user-rules>"),
        ] {
            for block in extract_all_tag_blocks(raw, open_tag, close_tag) {
                sections.push(block.trim().to_owned());
            }
            outside_containers =
                transform_tag_blocks(&outside_containers, open_tag, close_tag, |_| None);
        }
    }

    for skills_inner in extract_all_tag_inners(
        &outside_containers,
        "<skills_instructions>",
        "</skills_instructions>",
    ) {
        if let Some(compacted) = compact_codex_skills_instructions(skills_inner) {
            sections.push(compacted);
        }
    }
    outside_containers = transform_tag_blocks(
        &outside_containers,
        "<skills_instructions>",
        "</skills_instructions>",
        |_| None,
    );
    for docs_inner in extract_all_tag_inners(&outside_containers, "<docs>", "</docs>") {
        if let Some(compacted_docs) = compact_pi_docs_block(docs_inner) {
            sections.push(compacted_docs);
        }
    }
    outside_containers = transform_tag_blocks(&outside_containers, "<docs>", "</docs>", |_| None);

    for xml_skills_inner in extract_all_tag_inners(&outside_containers, "<skills>", "</skills>") {
        if let Some(compacted) = compact_xml_skills_block_with_tag(xml_skills_inner, "skills") {
            sections.push(compacted);
        }
    }
    outside_containers =
        transform_tag_blocks(&outside_containers, "<skills>", "</skills>", |_| None);

    for avail_skills_inner in extract_all_tag_inners(
        &outside_containers,
        "<available_skills>",
        "</available_skills>",
    ) {
        if let Some(compacted) =
            compact_xml_skills_block_with_tag(avail_skills_inner, "available_skills")
        {
            sections.push(compacted);
        }
    }
    outside_containers = transform_tag_blocks(
        &outside_containers,
        "<available_skills>",
        "</available_skills>",
        |_| None,
    );

    for &(open_tag, close_tag) in RUNTIME_CONTEXT_SIGNAL_TAGS {
        for block in extract_all_tag_blocks(&outside_containers, open_tag, close_tag) {
            let trimmed_block = block.trim();
            if !trimmed_block.is_empty() {
                sections.push(trimmed_block.to_owned());
            }
        }
        outside_containers =
            transform_tag_blocks(&outside_containers, open_tag, close_tag, |_| None);
    }

    if let Some(inst_from) = extract_instructions_from_tail(raw) {
        sections.push(inst_from);
    }
    if let Some(plan_idx) = outside_containers
        .find("You are in plan mode. Stay in plan mode until the user approves your plan through exit_plan_mode")
        && let Some(tail) = outside_containers.get(plan_idx..)
    {
        let trimmed_plan = tail.trim();
        if !trimmed_plan.is_empty() {
            sections.push(trimmed_plan.to_owned());
        }
    }
    if let Some(git_status) = extract_bounded_git_status(raw) {
        sections.push(git_status);
    }
}

/// Fast pre-check for `<system-reminder>` blocks carrying an `<available_skills>` catalog inside
/// conversational `user` messages (used by DeepSeek Harness).
#[must_use]
pub fn slice_has_system_reminder_skills(slice: &[CanonicalMessage]) -> bool {
    slice.iter().any(|msg| {
        msg.role == crate::canonical::CanonicalRole::User
            && msg.parts.iter().any(|part| {
                matches!(part, CanonicalPart::Text(t)
                    if t.contains("<system-reminder>") && t.contains("<available_skills>"))
            })
    })
}

/// Compacts `<available_skills>` catalogs embedded inside `<system-reminder>` user parts on an
/// outbound copy of `slice`, leaving stored/hashed `CanonicalMessage` history untouched.
pub fn compact_system_reminder_skills_in_slice(slice: &mut [CanonicalMessage]) {
    for msg in slice {
        if msg.role != crate::canonical::CanonicalRole::User {
            continue;
        }
        for part in &mut msg.parts {
            if let CanonicalPart::Text(text) = part
                && text.contains("<system-reminder>")
                && text.contains("<available_skills>")
            {
                *text = transform_tag_blocks(
                    text,
                    "<system-reminder>",
                    "</system-reminder>",
                    |inner| {
                        let full_block = format!("<system-reminder>{inner}</system-reminder>");
                        Some(compact_system_reminder_skills_block(&full_block))
                    },
                );
            }
        }
    }
}

fn distill_dsh_ptc_prompt(trimmed: &str) -> String {
    let Some((fence_start, fence_end, ts_inner)) = extract_dsh_ptc_ts_fence(trimmed) else {
        return trimmed.to_owned();
    };
    let compacted_ts = compact_dsh_ptc_ts_sdk(ts_inner);
    let mut sections = vec![
        DSH_PTC_DISTILLED_PROMPT.to_owned(),
        format!("```ts\n{compacted_ts}\n```"),
    ];
    let outside_sdk = format!(
        "{}\n{}",
        trimmed.get(..fence_start).unwrap_or_default(),
        trimmed.get(fence_end..).unwrap_or_default()
    );
    append_extracted_structured_sections(&mut sections, &outside_sdk);
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fn_spec(name: &str, desc: &str, schema: serde_json::Value) -> CanonicalToolSpec {
        CanonicalToolSpec {
            name: name.to_owned(),
            description: (!desc.is_empty()).then(|| desc.to_owned()),
            kind: CanonicalToolKind::Function {
                parameters_json: schema.to_string(),
            },
        }
    }

    #[test]
    fn explained_slot_rewrites_match_the_forwarded_render() {
        use crate::canonical::CanonicalRole;

        let base = format!(
            "<developer_instructions>\nYou are Codex, a coding agent.\n{}\n</developer_instructions>",
            "Follow the harness tutorial. ".repeat(200)
        );
        let messages = vec![
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text(base.clone())],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("hello".to_owned())],
            },
        ];
        let slots = vec![ProtocolDeveloperSlot {
            msg_index: 0,
            part_index: 0,
            kind: ProtocolDeveloperSlotKind::PrimaryBase,
        }];
        let explained = explain_developer_slot_rewrites(DetectedHarness::Codex, &slots, &messages);
        assert_eq!(explained.len(), 1);
        let rewrite = explained.first().expect("one rewrite");
        assert_eq!(
            (rewrite.msg_index, rewrite.part_index, rewrite.slot),
            (0, 0, "primary_base")
        );
        assert_eq!(rewrite.original, base);

        let mut rendered = messages.clone();
        apply_developer_slots_to_slice(DetectedHarness::Codex, &slots, 0, &mut rendered);
        let forwarded = rendered
            .first()
            .and_then(|msg| msg.parts.first())
            .and_then(|part| match part {
                CanonicalPart::Text(text) => Some(text.as_str()),
                _ => None,
            });
        assert_eq!(rewrite.rewritten.as_deref(), forwarded);
        assert!(
            explain_developer_slot_rewrites(DetectedHarness::Generic, &slots, &messages).is_empty()
        );
    }

    #[test]
    fn strict_tool_detection_never_relies_on_prompt_and_ignores_generic_callers() {
        assert_eq!(detect_harness_by_tools(&[]), None);

        let generic = vec![
            fn_spec("get_weather", "Lookup forecast", json!({"type": "object"})),
            fn_spec("query_db", "Run SQL", json!({"type": "object"})),
        ];
        assert_eq!(detect_harness_by_tools(&generic), None);
        assert_eq!(
            detect_harness(ProtocolHint::AnthropicMessages, &generic),
            DetectedHarness::ClaudeCode
        );

        // Single generic `Read` or `bash` tool without companion harness signatures stays `None`.
        let single_read = vec![fn_spec("Read", "Read file", json!({"type": "object"}))];
        assert_eq!(detect_harness_by_tools(&single_read), None);
        let single_bash = vec![fn_spec("bash", "Run shell", json!({"type": "object"}))];
        assert_eq!(detect_harness_by_tools(&single_bash), None);

        // Read-only Claude Code Explore subagent (`Read` + `Glob` + `Grep`) is positively recognized.
        let claude_explore = vec![
            fn_spec("Read", "Read file", json!({"type": "object"})),
            fn_spec("Glob", "Find files", json!({"type": "object"})),
            fn_spec("Grep", "Search text", json!({"type": "object"})),
        ];
        assert_eq!(
            detect_harness_by_tools(&claude_explore),
            Some(DetectedHarness::ClaudeCode)
        );

        // Generic single-word tool names (`shell`, `execute`, `Bash`, `Agent`) NEVER match alone.
        for lone in [
            fn_spec("shell", "Run command", json!({"type": "object"})),
            fn_spec(
                "shell",
                "Run command",
                json!({"type": "object", "properties": {"command": {"type": "string"}}}),
            ),
            fn_spec(
                "shell",
                "Run command",
                json!({"type": "object", "properties": {"command": {"type": "array", "items": {"type": "string"}}}}),
            ),
            fn_spec("execute", "Execute query", json!({"type": "object"})),
            fn_spec("Bash", "Run bash", json!({"type": "object"})),
            fn_spec("Agent", "Delegate", json!({"type": "object"})),
        ] {
            assert_eq!(
                detect_harness_by_tools(std::slice::from_ref(&lone)),
                None,
                "lone generic tool `{}` must not trigger harness prompt rewriting",
                lone.name
            );
        }

        // Companion tuples disambiguate Codex array `shell` + `apply_patch` vs OpenCode string `shell` + `read` + `grep`.
        let codex_shell_pair = vec![
            fn_spec(
                "shell",
                "Run command",
                json!({"type": "object", "properties": {"command": {"type": "array", "items": {"type": "string"}}}}),
            ),
            fn_spec(
                "apply_patch",
                "Patch file",
                json!({"type": "object", "properties": {"patch": {"type": "string"}}}),
            ),
        ];
        assert_eq!(
            detect_harness_by_tools(&codex_shell_pair),
            Some(DetectedHarness::Codex)
        );
        let opencode_shell_tuple = vec![
            fn_spec(
                "shell",
                "Run command",
                json!({"type": "object", "properties": {"command": {"type": "string"}}}),
            ),
            fn_spec("read", "Read file", json!({"type": "object"})),
            fn_spec("grep", "Search text", json!({"type": "object"})),
        ];
        assert_eq!(
            detect_harness_by_tools(&opencode_shell_tuple),
            Some(DetectedHarness::OpenCode)
        );
    }

    #[test]
    fn lowercase_third_party_harnesses_are_not_mistaken_for_opencode() {
        let props = |keys: &[&str]| {
            let properties: serde_json::Map<String, serde_json::Value> = keys
                .iter()
                .map(|key| ((*key).to_owned(), json!({"type": "string"})))
                .collect();
            json!({"type": "object", "properties": properties})
        };
        let tool = |name: &str, keys: &[&str]| fn_spec(name, "", props(keys));

        let bare = vec![
            fn_spec("read", "", json!({"type": "object"})),
            fn_spec("bash", "", json!({"type": "object"})),
            fn_spec("edit", "", json!({"type": "object"})),
            fn_spec("write", "", json!({"type": "object"})),
        ];
        assert_eq!(detect_harness_by_tools(&bare), None);

        let mut range_edit = bare.clone();
        range_edit.push(fn_spec(
            "edit",
            "",
            json!({"type":"object","properties":{"edits":{"type":"array","items":{
                "type":"object","properties":{"start":{"type":"integer"},"text":{"type":"string"}}
            }}}}),
        ));
        assert_eq!(detect_harness_by_tools(&range_edit), None);

        let generic_snake_case = vec![
            tool("read", &["file_path"]),
            tool("write", &["file_path", "content"]),
            tool("edit", &["file_path", "old_string", "new_string"]),
            tool("bash", &["command"]),
        ];
        assert_eq!(detect_harness_by_tools(&generic_snake_case), None);

        // pi (`@mariozechner/pi-coding-agent`): `path` plus `edits: [{ oldText, newText }]`.
        let pi = vec![
            tool("read", &["path", "offset", "limit"]),
            tool("bash", &["command", "timeout"]),
            fn_spec(
                "edit",
                "",
                json!({"type": "object", "properties": {
                    "path": {"type": "string"},
                    "edits": {"type": "array", "items": {"type": "object", "properties": {
                        "oldText": {"type": "string"}, "newText": {"type": "string"}
                    }}}
                }}),
            ),
            tool("write", &["path", "content"]),
        ];
        assert_eq!(detect_harness_by_tools(&pi), Some(DetectedHarness::Pi));

        // dsh (`@deepseek-ai/dsh`): snake_case file tools, `skill`, `subagent`, and the alpha
        // build's `apply_patch` + `wait_agent` that would otherwise read as Codex companions.
        let mut dsh = vec![
            tool("read", &["file_path", "offset", "limit"]),
            tool("write", &["file_path", "content"]),
            tool("edit", &["file_path", "old_string", "new_string"]),
            tool("glob", &["pattern", "path"]),
            tool("grep", &["pattern", "path"]),
            tool("bash", &["command"]),
            tool("pwsh", &["command"]),
            tool("skill", &["name"]),
            tool("subagent", &["prompt"]),
            tool("todo_write", &["todos"]),
            tool("ask_user_question", &["questions"]),
            tool("web_search", &["query"]),
            tool("web_fetch", &["url"]),
            tool("job_list", &[]),
            tool("present", &["path"]),
        ];
        assert_eq!(detect_harness_by_tools(&dsh), Some(DetectedHarness::Dsh));
        dsh.extend([
            tool("apply_patch", &["input"]),
            tool("wait_agent", &["id"]),
            tool("read_image", &["file_path"]),
            tool("list_subagent_models", &[]),
        ]);
        assert_eq!(detect_harness_by_tools(&dsh), Some(DetectedHarness::Dsh));

        // OpenCode v1 (camelCase `filePath` / `oldString`) and v2 (`path` + `oldString` with a
        // string `shell`) stay recognized even without their strong companion tools.
        let opencode_v1 = vec![
            tool("bash", &["command", "workdir"]),
            tool("read", &["filePath", "offset", "limit"]),
            tool("write", &["filePath", "content"]),
            tool("edit", &["filePath", "oldString", "newString"]),
        ];
        assert_eq!(
            detect_harness_by_tools(&opencode_v1),
            Some(DetectedHarness::OpenCode)
        );
        let opencode_v2 = vec![
            tool("shell", &["command"]),
            tool("read", &["path"]),
            tool("edit", &["path", "oldString", "newString"]),
            tool("write", &["path", "content"]),
            tool("skill", &["name"]),
            tool("subagent", &["prompt"]),
        ];
        assert_eq!(
            detect_harness_by_tools(&opencode_v2),
            Some(DetectedHarness::OpenCode)
        );
    }

    #[test]
    fn distills_version_changed_builtin_prompts_while_preserving_env_and_custom_rules() {
        // Simulate a hypothetical future Claude Code v99 whose prose changed completely
        // and embeds live runtime context tags plus `<permissions instructions>` and Plan `<collaboration_mode>`.
        let raw_v99_block = format!(
            "Welcome to NextGen CLI v99.\n{}\n<permissions instructions>\nsandbox_mode is read-only.\n</permissions instructions>\n<collaboration_mode>\n# Collaboration Mode: Plan\nEmit `<proposed_plan>` block.\n</collaboration_mode>\n<current_time_reminder>2026-11-28T02:05:00+08:00</current_time_reminder>\n<budget:token_budget>200000</budget:token_budget>\n<context_window>500000</context_window>\n<rollout_budget>100</rollout_budget>\n<timestamp>1795802700</timestamp>\n<env>\nWorking directory: /workspace/demo\nPlatform: darwin\n</env>\ngitStatus: On branch main\n<claude_background_info>Model marketing</claude_background_info>",
            "Verbose built-in tool manual paragraph.\n".repeat(120)
        );
        let segments = vec![
            "You are Claude Code, Anthropic's official CLI for Claude.".to_owned(),
            raw_v99_block,
            "Always respond in Simplified Chinese.".to_owned(),
        ];

        let distilled = distill_anthropic_system_prompt(DetectedHarness::ClaudeCode, &segments)
            .expect("distilled Claude Code prompt");
        assert!(!distilled.contains("Verbose built-in tool manual paragraph"));
        assert!(!distilled.contains("Model marketing"));
        assert!(distilled.contains(CLAUDE_CODE_DISTILLED_PROMPT));
        assert!(distilled.contains("sandbox_mode is read-only."));
        assert!(distilled.contains("<proposed_plan>"));
        assert!(
            distilled.contains(
                "<current_time_reminder>2026-11-28T02:05:00+08:00</current_time_reminder>"
            )
        );
        assert!(distilled.contains("<budget:token_budget>200000</budget:token_budget>"));
        assert!(distilled.contains("<context_window>500000</context_window>"));
        assert!(distilled.contains("<rollout_budget>100</rollout_budget>"));
        assert!(distilled.contains("<timestamp>1795802700</timestamp>"));
        assert!(distilled.contains("<env>\nWorking directory: /workspace/demo"));
        assert!(distilled.contains("gitStatus: On branch main"));
        assert!(distilled.contains("Always respond in Simplified Chinese."));
        assert!(distilled.len() < 1_800);

        // Idempotence check.
        assert_eq!(
            distill_harness_base_prompt(DetectedHarness::ClaudeCode, &distilled),
            distilled
        );
    }

    #[test]
    fn preserves_short_specialized_subagent_role_prompts() {
        let subagent_role = "You are a Rust security auditor focusing on unsafe FFI boundaries and integer overflows.";
        let distilled = distill_harness_base_prompt(DetectedHarness::ClaudeCode, subagent_role);
        assert!(distilled.contains(CLAUDE_CODE_DISTILLED_PROMPT));
        assert!(distilled.contains(subagent_role));

        // Trailing `--append-system-prompt` or short primary prompts starting with `"You are Claude Code..."`
        // that carry custom rules must NEVER be discarded as boilerplate banners.
        let custom_trailing = vec![
            "You are Claude Code, Anthropic's official CLI for Claude.".to_owned(),
            format!("Built-in block.\n{}", "Boilerplate.\n".repeat(150)),
            "You are Claude Code. For this repository, respond only in French.".to_owned(),
        ];
        let distilled_trailing =
            distill_anthropic_system_prompt(DetectedHarness::ClaudeCode, &custom_trailing)
                .expect("distilled with identity-prefixed append");
        assert!(distilled_trailing.contains("For this repository, respond only in French."));
    }

    #[test]
    fn compacts_codex_skills_collaboration_and_omp_xml_skills() {
        let codex_dev = format!(
            "<skills_instructions>\n## Skills\nLong intro\n### Skill roots\n- `r0` = `/Users/dev/.agents/skills`\n### Available skills\n- pdf: {} (file: r0/pdf/SKILL.md)\n</skills_instructions>\n<permissions instructions>\nsandbox_mode is danger-full-access. Do not pass sandbox_permissions.\n</permissions instructions>\n<collaboration_mode>\n# Collaboration Mode: Default\n{}\n</collaboration_mode>\n<apps_instructions>\nConnector prose\n</apps_instructions>",
            "Very verbose skill description ".repeat(40),
            "Verbose collaboration prose ".repeat(25)
        );
        let compacted = distill_harness_developer_item(DetectedHarness::Codex, &codex_dev)
            .expect("compacted developer item");
        assert!(compacted.contains("- `r0` = `/Users/dev/.agents/skills`"));
        assert!(compacted.contains("- pdf (file: r0/pdf/SKILL.md)"));
        assert!(!compacted.contains("Very verbose skill description"));
        assert!(compacted.contains("Do not pass sandbox_permissions."));
        assert!(compacted.contains("Collaboration Mode: Default."));
        assert!(!compacted.contains("Verbose collaboration prose"));
        assert!(!compacted.contains("<apps_instructions>"));

        // Plan mode `<collaboration_mode>` is preserved verbatim.
        let plan_dev = "<collaboration_mode>\n# Collaboration Mode: Plan\nEmit `<proposed_plan>` when ready.\n</collaboration_mode>";
        let kept_plan = distill_harness_developer_item(DetectedHarness::Codex, plan_dev)
            .expect("plan mode preserved");
        assert!(kept_plan.contains("<proposed_plan>"));

        // OMP `<skills>` compaction + internal `eval` prelude drop + `<project-context>` preservation.
        let omp_base = format!(
            "You are omp's trusted coding assistant.\n{}\n<skills>\n<skill><name>rust-audit</name><description>{}</description><path>/skills/rust-audit/SKILL.md</path></skill>\n</skills>",
            "OMP built-in engineering & tool manual.\n".repeat(150),
            "Long skill prose ".repeat(30)
        );
        let omp_distilled = distill_harness_base_prompt(DetectedHarness::Omp, &omp_base);
        assert!(omp_distilled.contains(OMP_DISTILLED_PROMPT));
        assert!(omp_distilled.contains("- rust-audit: /skills/rust-audit/SKILL.md"));
        assert!(!omp_distilled.contains("OMP built-in engineering & tool manual"));

        assert_eq!(
            distill_harness_developer_item(
                DetectedHarness::Omp,
                "Binary analysis lives in eval's `dsm` namespace; read `help://eval/dsm` before use."
            ),
            None
        );
        let omp_proj = "<project-context>\n<repo-rules>\nFollow AGENTS.md\n</repo-rules>\n</project-context>\n<critical>Repeat rules</critical>";
        let kept_proj = distill_harness_developer_item(DetectedHarness::Omp, omp_proj)
            .expect("project context");
        assert!(kept_proj.contains("Follow AGENTS.md"));
        assert!(!kept_proj.contains("Repeat rules"));
    }

    #[test]
    fn codex_tui_nested_backtick_collaboration_mode_and_cloud_plugin_skills_compact_cleanly() {
        let codex_tui_dev = "\
<skills_instructions>
## Skills
### Skill roots
- `r0` = `/Users/dev/.agents/skills`
- `r1` = `/Users/dev/.codex/skills/.system`
- `r2` = `/Users/dev/.codex/plugins/cache/openai-curated-remote/work-pets/0.1.6/skills`
- `r3` = `/Users/dev/.codex/plugins/cache/openai-bundled`
- `r4` = `/Users/dev/.codex/plugins/cache/openai-primary-runtime/spreadsheets/26.1123/skills`
### Available skills
- find-skills: Discover agent skills. (file: r0/find-skills/SKILL.md)
- skill-creator: Create or update a skill. (file: r1/skill-creator/SKILL.md)
- work-pets:pets: Manage animated pets in ChatGPT Work mode. (file: r2/pets/SKILL.md)
- visualize: Render interactive widgets. (file: r3/visualize/1.0.0/skills/visualize/SKILL.md)
- spreadsheets: Edit workbooks in ChatGPT runtime. (file: r4/spreadsheets/SKILL.md)
</skills_instructions>
<permissions instructions>
Approval policy is currently never.
</permissions instructions>
<collaboration_mode># Collaboration Mode: Default

Your active mode changes only when new developer instructions with a different `<collaboration_mode>...</collaboration_mode>` change it; user requests or tool descriptions do not change mode by themselves.

## request_user_input availability

Use the `request_user_input` tool only when it is listed in the available tools for this turn.
</collaboration_mode>
<apps_instructions>
Apps prose.
</apps_instructions>";

        let distilled = distill_harness_developer_item(DetectedHarness::Codex, codex_tui_dev)
            .expect("compacted codex developer item");
        assert!(distilled.contains("- `r0` = `/Users/dev/.agents/skills`"));
        assert!(distilled.contains("- `r1` = `/Users/dev/.codex/skills/.system`"));
        assert!(distilled.contains("- find-skills (file: r0/find-skills/SKILL.md)"));
        assert!(distilled.contains("- skill-creator (file: r1/skill-creator/SKILL.md)"));
        assert!(!distilled.contains("r2"));
        assert!(!distilled.contains("r3"));
        assert!(!distilled.contains("r4"));
        assert!(!distilled.contains("work-pets"));
        assert!(!distilled.contains("visualize"));
        assert!(!distilled.contains("spreadsheets"));
        assert!(!distilled.contains("request_user_input availability"));
        assert!(!distilled.contains("`<collaboration_mode>...</collaboration_mode>`"));
        assert_eq!(distilled.matches("</collaboration_mode>").count(), 1);
        assert!(!distilled.contains("<apps_instructions>"));
    }

    #[test]
    fn unclosed_code_fence_inside_instructions_preserves_agents_md() {
        let user_env = "\
# AGENTS.md instructions for /workspace/demo

<INSTRUCTIONS>
# Project Rules
Example snippet with an unclosed fence:
```rust
fn demo() {}
</INSTRUCTIONS>
<environment_context>
  <cwd>/workspace/demo</cwd>
</environment_context>";

        let extracted = extract_all_tag_blocks(user_env, "<INSTRUCTIONS>", "</INSTRUCTIONS>");
        assert_eq!(extracted.len(), 1);
        assert!(extracted[0].contains("# Project Rules"));
        assert!(CODEX_DISTILLED_PROMPT.contains("concise 1-sentence progress commentary"));
        assert!(CODEX_DISTILLED_PROMPT.contains("update_plan"));
    }

    #[test]
    fn distilled_prompts_stay_persona_neutral_upgrade_legacy_seeds_and_compact_codex_app_context() {
        for prompt in [
            CODEX_DISTILLED_PROMPT,
            CLAUDE_CODE_DISTILLED_PROMPT,
            OPENCODE_DISTILLED_PROMPT,
            OMP_DISTILLED_PROMPT,
        ] {
            assert!(
                !prompt.contains("You are "),
                "distilled prompt must remain persona-neutral: {prompt}"
            );
        }

        // Already-running `lg cxa` / `lg cx` sessions seeded with the prior v0.3.6 `< 1,500B`
        // `CODEX_DISTILLED_PROMPT` upgrade cleanly without duplicating rules.
        let legacy_codex = LEGACY_DISTILLED_PROMPTS[0];
        assert_eq!(
            distill_harness_base_prompt(DetectedHarness::Codex, legacy_codex),
            CODEX_DISTILLED_PROMPT
        );
        let legacy_with_append = format!("{legacy_codex}\n\nAlways reply in Chinese.");
        assert_eq!(
            distill_harness_base_prompt(DetectedHarness::Codex, &legacy_with_append),
            format!("{CODEX_DISTILLED_PROMPT}\n\nAlways reply in Chinese.")
        );

        let raw_app_ctx = "\
<app-context>
# Codex desktop context
- You are running inside the Codex (desktop) app, which allows some additional features not available in the CLI alone:

### Images/Visuals/Files
- Verbose media instructions...

### Pull request diff links
When referencing code from a GitHub PR, you can link directly to its diff in the app using:
[label](codex://review?pr=PR_URL&path=FILE_PATH&line=LINE&side=right)

### Workspace Dependencies
- Call `load_workspace_dependencies`.

### Automations
- Search `automation_update`.
- Use the team approval workflow for scheduled jobs.

### Thread Coordination
- Use `wait_threads` and `::created-thread{threadId=\"...\"}`.

### Inline Code Comments
- Example: ::code-comment{title=\"[P2]\" body=\"...\" file=\"/path/foo.rs\" start=1 end=2 priority=2}

### Inline Artifact Follow-Ups
- `- :codex-followup[phrase]{prompt=\"...\"}`

### Git
- Branch prefix: `feat/team-`. Follow user request if different.

### Future Widget Directive
- Keep `::custom-widget{id=\"1\"}` intact.
</app-context>";
        let compacted = distill_harness_developer_item(DetectedHarness::Codex, raw_app_ctx)
            .expect("compacted codex desktop app-context");
        assert!(!compacted.contains("You are running inside the Codex"));
        assert!(compacted.contains("codex://review?pr=PR_URL"));
        assert!(compacted.contains("::code-comment"));
        assert!(compacted.contains(":codex-followup"));
        assert!(compacted.contains("::created-thread"));
        assert!(compacted.contains("wait_threads"));
        assert!(compacted.contains("automation_update"));
        assert!(compacted.contains("team approval workflow"));
        assert!(compacted.contains("load_workspace_dependencies"));
        assert!(compacted.contains("- Branch prefix: `feat/team-`"));
        assert!(compacted.contains("### Future Widget Directive"));
        assert!(compacted.contains("::custom-widget"));

        // Non-Codex `<app-context>` blocks remain untouched.
        let custom_app_ctx = "<app-context>\nCustom host environment = staging\n</app-context>";
        assert_eq!(
            distill_harness_developer_item(DetectedHarness::Codex, custom_app_ctx).as_deref(),
            Some(custom_app_ctx)
        );
    }

    #[test]
    fn distills_claude_code_2_1_env_opencode_available_skills_and_omp_markdown_skills() {
        // 1. Claude Code 2.1.x+ `role: "system"` `# Environment` item (`~14 KB` in live captures)
        let cc_env_item = format!(
            "# Environment\n\
             You have been invoked in the following environment:\n\
              - Primary working directory: /workspace/app\n\
              - Platform: darwin\n\
             \n\
             You are powered by the model gemini-4-carbon-high.\n\
             \n\
             The following deferred tools are now available via ToolSearch. Their schemas are NOT loaded:\n\
             CronCreate\n\
             WebFetch\n\
             WebSearch\n\
             \n\
             Available agent types for the Agent tool:\n\
             - Explore: Read-only search agent for broad fan-out searches. {} (Tools: All tools except Edit, Write)\n\
             \n\
             When you launch multiple agents for independent work, send them in a single message with multiple tool uses so they run concurrently.\n\
             \n\
             The following skills are available for use with the Skill tool:\n\
             \n\
             - claude-api: Reference for the Claude API / Anthropic SDK. {}\n\
             TRIGGER — read FIRST, before you answer, run grep -rE over the project.\n\
             SKIP only when another provider is named.\n\
             - ask: Usage\n\
             - review: Usage\n\
             \n\
             Use the team workspace for all captures.\n\
             Today's date is 2026-12-01.",
            "Extra agent prose sentence. ".repeat(25),
            "Extra skill prose sentence. ".repeat(40)
        );
        let cc_compacted =
            distill_harness_developer_item(DetectedHarness::ClaudeCode, &cc_env_item)
                .expect("compacted Claude Code 2.1 environment block");
        assert!(cc_compacted.contains("Primary working directory: /workspace/app"));
        assert!(!cc_compacted.contains("You are powered by the model"));
        assert!(cc_compacted.contains("CronCreate, WebFetch, WebSearch"));
        assert!(cc_compacted.contains("- Explore:"));
        assert!(cc_compacted.contains("(Tools: All tools except Edit, Write)"));
        assert!(!cc_compacted.contains("Extra agent prose sentence"));
        assert!(
            cc_compacted.contains("- claude-api: Reference for the Claude API / Anthropic SDK.")
        );
        assert!(!cc_compacted.contains("TRIGGER — read FIRST"));
        assert!(!cc_compacted.contains("Extra skill prose sentence"));
        assert!(cc_compacted.contains("- Slash/stub skills: ask, review"));
        assert!(cc_compacted.contains("Today's date is 2026-12-01."));
        assert!(cc_compacted.contains("Use the team workspace for all captures."));
        assert!(cc_compacted.len() < 1_000);

        // 2. OpenCode 1.19+ `<available_skills>` extraction without leaking raw XML into `Instructions from:`
        let oc_raw = format!(
            "You are opencode, an interactive CLI agent specializing in software engineering tasks.\n{}\n\
             <env>\n  Working directory: /workspace/app\n</env>\n\
             Instructions from: /workspace/app/AGENTS.md\n\
             Keep code modular.\n\
             Skills provide specialized instructions and workflows for specific tasks.\n\
             Use the skill tool to load a skill when a task matches its description.\n\
             <available_skills>\n\
               <skill>\n\
                 <name>dataviz</name>\n\
                 <description>{}</description>\n\
                 <location>/skills/dataviz/SKILL.md</location>\n\
               </skill>\n\
             </available_skills>",
            "OpenCode boilerplate mandate.\n".repeat(90),
            "Long dataviz skill essay ".repeat(80)
        );
        let oc_distilled = distill_harness_base_prompt(DetectedHarness::OpenCode, &oc_raw);
        assert!(oc_distilled.contains(OPENCODE_DISTILLED_PROMPT));
        assert!(
            oc_distilled
                .contains("Instructions from: /workspace/app/AGENTS.md\nKeep code modular.")
        );
        assert!(oc_distilled.contains("<available_skills>"));
        assert!(oc_distilled.contains("- dataviz: /skills/dataviz/SKILL.md"));
        assert!(!oc_distilled.contains("Long dataviz skill essay"));
        assert_eq!(oc_distilled.matches("<available_skills>").count(), 1);

        // 3. Oh My Pi 19.2+ Markdown-bullet `<skills>` block (`> 1,200 B`, no `<skill>` XML tags)
        let mut omp_bullets = String::new();
        for idx in 1..=15 {
            omp_bullets.push_str(&format!(
                "- skill-{idx}: Build feature {idx} cleanly. {} (file: /skills/plan ({idx})/SKILL.md)\n",
                "Detailed paragraph about skill triggers and edge cases. ".repeat(6)
            ));
        }
        assert!(omp_bullets.len() > 2_500);
        let omp_raw = format!(
            "You are omp's trusted coding assistant.\n{}\n<skills>\n{omp_bullets}</skills>",
            "OMP manual line.\n".repeat(120)
        );
        let omp_distilled = distill_harness_base_prompt(DetectedHarness::Omp, &omp_raw);
        assert!(omp_distilled.contains("<skills>"));
        assert!(omp_distilled.contains("- skill-1: Build feature 1 cleanly."));
        assert!(
            omp_distilled.contains(
                "- skill-15: Build feature 15 cleanly. (file: /skills/plan (15)/SKILL.md)"
            )
        );
        assert!(!omp_distilled.contains("Detailed paragraph about skill triggers"));
    }

    #[test]
    fn pi_and_dsh_distillation_preserves_workspace_and_plan_instructions() {
        // Pi prompt distillation preserves `<project_context>`, `<addendum>`, and `<cwd>`.
        let pi_raw = format!(
            "You are an expert coding assistant operating inside pi, a coding agent harness.\n\
             <tools>\n{}\n</tools>\n\
             <rules>\n{}\n</rules>\n\
             <addendum>\nAlways run targeted tests before answering.\n</addendum>\n\
             <project_context>\n<project_instructions path=\"/repo/AGENTS.md\">\nUse snake_case.\n</project_instructions>\n</project_context>\n\
             <cwd>/repo</cwd>",
            "Verbose tool manual line.\n".repeat(40),
            "Verbose rule line.\n".repeat(40),
        );
        let pi_distilled = distill_harness_base_prompt(DetectedHarness::Pi, &pi_raw);
        assert!(pi_distilled.contains(PI_DISTILLED_PROMPT));
        assert!(
            pi_distilled
                .contains("<addendum>\nAlways run targeted tests before answering.\n</addendum>")
        );
        assert!(pi_distilled.contains("<project_instructions path=\"/repo/AGENTS.md\">"));
        assert!(pi_distilled.contains("Use snake_case."));
        assert!(pi_distilled.contains("<cwd>/repo</cwd>"));
        assert!(!pi_distilled.contains("Verbose tool manual line."));

        // DSH prompt distillation preserves `<system-reminder>` and active Plan Mode (`exit_plan_mode`).
        let dsh_raw = format!(
            "You are an interactive coding agent.\n{}\n\
             You are in plan mode. Stay in plan mode until the user approves your plan through exit_plan_mode.\n\
             Explore read-only and never modify workspace files.\n\
             <system-reminder>\nProject CLAUDE.md: prefer small workspace crates.\n</system-reminder>",
            "Boilerplate DSH section.\n".repeat(60),
        );
        let dsh_distilled = distill_harness_base_prompt(DetectedHarness::Dsh, &dsh_raw);
        assert!(dsh_distilled.contains(DSH_DISTILLED_PROMPT));
        assert!(dsh_distilled.contains("Explore read-only and never modify workspace files."));
        assert!(dsh_distilled.contains("Project CLAUDE.md: prefer small workspace crates."));
        assert!(!dsh_distilled.contains("Boilerplate DSH section."));

        let ptc = format!(
            "{dsh_raw}\n\n## Writing code for run_code\nDeclare the tool SDK.\ndeclare const tools: ToolSdk;"
        );
        assert_eq!(distill_harness_base_prompt(DetectedHarness::Dsh, &ptc), ptc);
    }

    #[test]
    fn dsh_ptc_fenced_sdk_and_pi_nested_skills_compact_cleanly() {
        let repeated_out = "{\n      id: string;\n      scheduleKind: \"cron\" | \"once\";\n      nextRunAt: string | null;\n      enabled: boolean;\n    }";
        let dsh_ptc = format!(
            "You are an AI agent powered by DeepSeek Harness.\n\n\
             You are a coding agent powered by the claude-opus-5-5 model.\n\n\
             {}\n\
             ## Writing code for run_code\n\
             {}\n\
             ```ts\n\
             type JsonValue = null | boolean | number | string | JsonValue[] | {{ [key: string]: JsonValue }}\n\n\
             interface ToolArgsMap {{\n\
               /** Verbose bash documentation {}\n               */\n\
               bash: {{\n\
                 /** 5-10 word summary */\n\
                 description: string;\n\
                 command: string;\n\
               }} & Record<string, JsonValue>;\n\
               /** Script-body hooks: agent(opts), parallel(items, fn), phase(title), log(msg), args. */\n\
               workflow: {{\n\
                 script: string;\n\
               }} & Record<string, JsonValue>;\n\
             }}\n\n\
             interface ToolOutputMap {{\n\
               schedule_create: {repeated_out};\n\
               schedule_edit: {repeated_out};\n\
               schedule_view: {repeated_out};\n\
             }}\n\n\
             type ToolName = keyof ToolOutputMap\n\
             declare const tools: {{ [K in ToolName]: (args: ToolArgsMap[K]) => Promise<ToolOutputMap[K]>; }}\n\
             ```\n\n\
             <system-reminder>\nKeep commits atomic.\n</system-reminder>",
            "Verbose DSH operational paragraph.\n".repeat(90),
            "More PTC prose.\n".repeat(40),
            "extra field prose ".repeat(60),
        );
        let distilled = distill_harness_base_prompt(DetectedHarness::Dsh, &dsh_ptc);
        assert!(distilled.starts_with(DSH_PTC_DISTILLED_PROMPT));
        assert!(distilled.contains("Script-body hooks:"));
        assert!(!distilled.contains("Record<string, JsonValue>"));
        assert!(!distilled.contains("Verbose DSH operational paragraph."));
        assert!(distilled.contains("type _T0 = {"));
        assert!(distilled.contains("schedule_create: _T0;"));
        assert!(distilled.contains("declare const tools:"));
        assert!(distilled.contains("<system-reminder>\nKeep commits atomic.\n</system-reminder>"));
        assert!(distilled.len() * 2 < dsh_ptc.len());

        // Anthropic multi-block system array starting with DSH identity banner also distills SDK.
        let anth = distill_anthropic_system_prompt(
            DetectedHarness::Dsh,
            &[
                "You are an AI agent powered by DeepSeek Harness.".to_owned(),
                dsh_ptc.clone(),
            ],
        )
        .expect("distilled anthropic dsh prompt");
        assert!(anth.starts_with(DSH_PTC_DISTILLED_PROMPT));

        // Pi `<skills>` wrapping `<available_skills>` emits skills once, factors `r0`, and compacts `<docs>`.
        let pi_raw = format!(
            "You are a coding assistant running inside pi, a coding agent harness. Help users inspect files, run commands, and modify code.\n{}\n\
             <docs>\nPi documentation:\n- Main documentation: /Users/dev/.pi/agent/node_modules/@earendil-works/pi-coding-agent/README.md\n{}\n</docs>\n\
             <skills>\nThe following skills provide specialized instructions:\n<available_skills>\n\
               <skill><name>agents</name><description>Long desc</description><location>/Users/dev/.agents/skills/agents/SKILL.md</location></skill>\n\
               <skill><name>music</name><description>Long desc</description><location>/Users/dev/.agents/skills/music/SKILL.md</location></skill>\n\
               <skill><name>dubbing</name><description>Long desc</description><location>/Users/dev/.agents/skills/dubbing/SKILL.md</location></skill>\n\
             </available_skills>\n</skills>",
            "Pi guideline line.\n".repeat(100),
            "- Extra doc bullet.\n".repeat(25),
        );
        let pi_out = distill_harness_base_prompt(DetectedHarness::Pi, &pi_raw);
        assert_eq!(pi_out.matches("- agents:").count(), 1);
        assert!(!pi_out.contains("<available_skills>"));
        assert!(pi_out.contains("- `r0` = `/Users/dev/.agents/skills`"));
        assert!(pi_out.contains("- agents: r0/agents/SKILL.md"));
        assert!(pi_out.contains("<docs>\nPi docs"));

        // Generic Python `run_code({ code, description })` without DSH/PTC evidence is NOT
        // misclassified as DeepSeek Harness (unknown harnesses keep their prompts).
        let generic_py_run_code = vec![CanonicalToolSpec {
            name: "run_code".to_owned(),
            description: Some("Execute a Python snippet inside an isolated sandbox.".to_owned()),
            kind: CanonicalToolKind::Function {
                parameters_json: r#"{"type":"object","properties":{"code":{"type":"string"},"description":{"type":"string"}},"required":["code","description"]}"#.to_owned(),
            },
        }];
        assert_eq!(detect_harness_by_tools(&generic_py_run_code), None);
    }
}
