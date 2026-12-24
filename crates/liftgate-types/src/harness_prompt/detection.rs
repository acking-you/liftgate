use super::*;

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
pub(super) const RUNTIME_CONTEXT_SIGNAL_TAGS: &[(&str, &str)] = &[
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

    // WrongStack shares dsh's `plugin_manager` and its snake_case file tools.
    let has_wrongstack_tools = client_tools
        .iter()
        .any(|spec| matches!(spec.name.as_str(), "tool_use" | "codebase-search"));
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
                    | "get_context_remaining"
                    | "list_agent_models"
                    | "send_user_message_async"
                    | "js_repl"
                    | "js_repl_reset"
            )
            || name.starts_with("mcp__codex_apps__")
            || name.starts_with("mcp__codex_app.")
            || name.starts_with("mcp__codex_app__")
            || name.starts_with("codex_app.")
            || name.starts_with("mcp__codex_tui")
            || name.starts_with("mcp__node_repl")
            || name.starts_with("mcp__cua_repl")
            || name.starts_with("multi_agent_v1.")
            || name.starts_with("multi_agent_v2.")
            || name.starts_with("collaboration.")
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
        && !has_wrongstack_tools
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
