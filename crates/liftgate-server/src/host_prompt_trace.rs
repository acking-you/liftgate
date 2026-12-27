//! How each stateful CLI's own host prompt met a turn, as the [`ProviderHostPromptTrace`] a
//! full-context capture keeps: what the CLI brings, what the gateway turned off or forbade, and how
//! the session prompt reached it. The capture adds the session prompt itself
//! ([`crate::telemetry::ActiveTaskGuard::record_provider_host_prompt`]).

use liftgate_provider_stateful::adapters::{
    CODEX_SUPPRESSED_THREAD_CONTEXT, codex_disabled_features, grok_allowed_tools,
    grok_disallowed_tools,
};
use liftgate_types::{
    provider::ProviderDriverKind,
    session_key::AGY_FORBIDDEN_HOST_TOOLS,
    telemetry::{HostSystemPromptDisposition, ProviderHostPromptTrace},
};

/// The bridge rules an `agy acp` session's `systemPrompt.append` carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgyBridgeRules {
    /// For caller tools the loopback `lg` MCP server serves.
    Mcp,
    /// For caller tools described as `<client_tools>` XML blocks.
    Xml,
    /// None: passthrough sends only the caller's own instructions.
    Passthrough,
}

/// One `agy acp` turn, as [`agy_trace`] describes it.
pub(crate) struct AgyTurn<'a> {
    /// Agent name and version `agy` reported at `initialize`.
    pub(crate) agent_name: Option<String>,
    pub(crate) agent_version: Option<String>,
    /// Public registration name only, never the capability URL.
    pub(crate) mcp_server: Option<&'a str>,
    pub(crate) bridge_rules: AgyBridgeRules,
    /// `true` when the session came back through `session/resume` on this turn.
    pub(crate) resumed: bool,
    pub(crate) session_reused: bool,
    pub(crate) native_web_search: bool,
    /// `true` when the session's `systemPrompt.append` is not empty.
    pub(crate) has_session_prompt: bool,
    /// `true` for the client agent, without `agy`'s prompt sections. The general one has some.
    pub(crate) client_agent: bool,
}

/// `agy acp` keeps the prompt and tools of its main agent, one of the gateway's two, and appends the
/// session prompt after them.
pub(crate) fn agy_trace(turn: AgyTurn<'_>) -> ProviderHostPromptTrace {
    let forbidden = AGY_FORBIDDEN_HOST_TOOLS.replace('`', "");
    let sections = if turn.client_agent {
        "none"
    } else {
        "<user_information>, <mcp_servers>, <messaging>, <artifacts>, <skills>, <guidelines>, <communication_style>"
    };
    let mut host_components = vec![
        format!("Host prompt sections: {sections}"),
        "Host built-in tools: search_web, call_mcp_tool, list_resources, read_resource, manage_task"
            .to_owned(),
    ];
    if let Some(server) = turn.mcp_server {
        host_components.push(format!(
            "Loopback MCP server `{server}` in `mcpServers`. Direct tools use `mcp_{server}_*`. Lazy tools use `call_mcp_tool` with `ServerName={server}`."
        ));
    }
    let mcp_rule = match turn.bridge_rules {
        AgyBridgeRules::Mcp => {
            Some("calls to MCP servers other than the current Liftgate caller workspace")
        }
        AgyBridgeRules::Xml => Some("`call_mcp_tool` and every `mcp_*` tool"),
        AgyBridgeRules::Passthrough => None,
    };
    let mut suppressed_or_neutralized = vec![
        "MCP servers, plugins, rules, hooks and skills from the user's `~/.gemini/config` not loaded (`--gemini-dir`)".to_owned(),
        "Host commands, file tools, workflows and subagents left out (`--agent`)".to_owned(),
    ];
    if let Some(mcp_rule) = mcp_rule {
        suppressed_or_neutralized.push(format!(
            "Bridge rules forbid host tools {forbidden} and {mcp_rule}"
        ));
        suppressed_or_neutralized.push(
            "Bridge rules set aside host context: the `liftgate-*` working directory, `<appDataDir>/brain`, `~/.gemini/` `<skills>`, `<slash_commands>`, `<cli_overrides>` and `file://` / `conversation://` / `sidecar://` URIs"
                .to_owned(),
        );
        if !turn.native_web_search {
            suppressed_or_neutralized.push(
                "Bridge rules forbid host `search_web` (no hosted web search this turn)".to_owned(),
            );
        }
    }
    let method = if turn.resumed {
        "session/resume"
    } else {
        "session/new"
    };
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::AgyAcp,
        agent_name: turn.agent_name,
        agent_version: turn.agent_version,
        disposition: if turn.has_session_prompt {
            HostSystemPromptDisposition::RetainedWithAppend
        } else {
            HostSystemPromptDisposition::RetainedUnmodified
        },
        session_reused: turn.session_reused,
        session_wire_field: format!("{method} → _meta.antigravity.systemPrompt.append"),
        host_components,
        suppressed_or_neutralized,
        effective_system_prompt: None,
        effective_system_bytes: 0,
    }
}

/// One `codex app-server` turn, as [`codex_trace`] describes it.
pub(crate) struct CodexTurn<'a> {
    /// The arguments `codex` was started with.
    pub(crate) args: &'a [String],
    pub(crate) native_web_search: bool,
    pub(crate) session_reused: bool,
}

/// `codex app-server` keeps the model's base instructions, has its own context turned off and
/// takes the session prompt as developer instructions.
pub(crate) fn codex_trace(turn: CodexTurn<'_>) -> ProviderHostPromptTrace {
    let context_off = CODEX_SUPPRESSED_THREAD_CONTEXT.join("=false, ");
    let mut suppressed_or_neutralized = vec![
        format!("`thread/start.config` context off: {context_off}=false"),
        "MCP servers from the user's settings off (`thread/start.config.mcp_servers`)".to_owned(),
    ];
    let features_off = codex_disabled_features(turn.args);
    if !features_off.is_empty() {
        suppressed_or_neutralized.push(format!("Features off: {}", features_off.join(", ")));
    }
    if !turn.native_web_search {
        suppressed_or_neutralized.push(
            "Host web search off (`thread/start.config.web_search = \"disabled\"`)".to_owned(),
        );
    }
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::CodexAppServer,
        agent_name: None,
        agent_version: None,
        disposition: HostSystemPromptDisposition::BaseRetainedContextSuppressed,
        session_reused: turn.session_reused,
        session_wire_field: "thread/start → developerInstructions".to_owned(),
        host_components: vec![
            "Base instructions of the target model".to_owned(),
            "Built-in tools; caller tools named like one are sent under reversible `lg_*` aliases"
                .to_owned(),
        ],
        suppressed_or_neutralized,
        effective_system_prompt: None,
        effective_system_bytes: 0,
    }
}

/// One `codebuddy --acp` turn, as [`codebuddy_trace`] describes it.
#[derive(Clone, Copy)]
pub(crate) struct CodeBuddyTurn<'a> {
    pub(crate) args: &'a [String],
    pub(crate) loopback_mcp: bool,
    pub(crate) session_reused: bool,
    pub(crate) has_session_prompt: bool,
}

/// CodeBuddy Code keeps its own host prompt. Its workspace tools stay off,
/// and the session prompt goes into the first prompt.
pub(crate) fn codebuddy_trace(turn: CodeBuddyTurn<'_>) -> ProviderHostPromptTrace {
    let mut host_components = vec!["Base instructions of CodeBuddy Code".to_owned()];
    if turn.loopback_mcp {
        host_components.push(
            "Loopback MCP server `lg` in `session/new.mcpServers` with its `initialize` instructions"
                .to_owned(),
        );
    }
    let mut suppressed_or_neutralized = Vec::new();
    let tools = turn.args.windows(2).find_map(|pair| match pair {
        [flag, value] if flag == "--tools" => Some(value.as_str()),
        _ => None,
    });
    if tools == Some("") {
        suppressed_or_neutralized.push("Built-in tools off (`--tools \"\"`)".to_owned());
    } else if tools == Some(liftgate_provider_stateful::codebuddy::MCP_TOOLS) {
        host_components.push("Eager mcp__lg__ tools and WaitForMcpServers".to_owned());
        suppressed_or_neutralized.push("Built-in workspace tools off".to_owned());
    }
    if turn.args.iter().any(|a| a == "--strict-mcp-config") {
        suppressed_or_neutralized.push(
            "MCP servers from the user's settings ignored (`--strict-mcp-config`)".to_owned(),
        );
    }
    suppressed_or_neutralized
        .push("Only the lg MCP server can receive one-time tool permission".to_owned());
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::CodeBuddyAcp,
        agent_name: Some("codebuddy".to_owned()),
        agent_version: None,
        disposition: HostSystemPromptDisposition::RetainedUnmodified,
        session_reused: turn.session_reused,
        session_wire_field: if turn.has_session_prompt {
            "first session/prompt → <developer_instructions> block"
        } else {
            "session/new (default ACP host prompt)"
        }
        .to_owned(),
        host_components,
        suppressed_or_neutralized,
        effective_system_prompt: None,
        effective_system_bytes: 0,
    }
}

/// One `grok agent stdio` (or other ACP CLI) turn, as [`grok_trace`] describes it.
#[derive(Clone, Copy)]
pub(crate) struct GrokTurn {
    /// `true` for the `grok` CLI itself, which honours `_meta.systemPromptOverride`.
    pub(crate) native: bool,
    pub(crate) loopback_mcp: bool,
    pub(crate) native_web_search: bool,
    pub(crate) session_reused: bool,
    pub(crate) has_session_prompt: bool,
}

/// Describe the profile sent to the CLI. Actual built-ins vary by host version.
pub(crate) fn grok_trace(turn: GrokTurn) -> ProviderHostPromptTrace {
    let overridden = turn.native && turn.has_session_prompt;
    let mut host_components = vec![
        "ACP MCP dispatch via GetDynamicTools / CallDynamicTool or search_tool / use_tool"
            .to_owned(),
    ];
    if turn.loopback_mcp {
        host_components.push(
            "Loopback MCP server `lg` in `session/new.mcpServers` with its `initialize` instructions"
                .to_owned(),
        );
    }
    if turn.native_web_search {
        host_components.push("Built-in web tools: WebSearch, WebFetch".to_owned());
    }
    let mut suppressed_or_neutralized = Vec::new();
    if overridden {
        suppressed_or_neutralized.push(
            "Default host prompt replaced (`_meta.systemPromptOverride` on `session/new`)"
                .to_owned(),
        );
    }
    suppressed_or_neutralized.push(format!(
        "Rules in the session's folder deny commands, file access and MCP servers other than `lg`{}",
        if turn.native_web_search { "" } else { ", WebSearch and WebFetch" }
    ));
    if turn.native {
        suppressed_or_neutralized.push(
            "MCP servers from the user's settings off (`.grok/config.toml` in the session's folder)"
                .to_owned(),
        );
    }
    suppressed_or_neutralized
        .push("`_meta.agentProfile` requests discoverSkills=false, agentsMd=false".to_owned());
    suppressed_or_neutralized.push(format!(
        "`_meta.agentProfile` requested allowlist {} and exclusions {}",
        grok_allowed_tools(turn.native_web_search).join(", "),
        grok_disallowed_tools(turn.native_web_search).join(", ")
    ));
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::GrokAcp,
        agent_name: Some(if turn.native { "grok" } else { "acp" }.to_owned()),
        agent_version: None,
        disposition: if overridden {
            HostSystemPromptDisposition::OverriddenByGateway
        } else {
            HostSystemPromptDisposition::RetainedUnmodified
        },
        session_reused: turn.session_reused,
        session_wire_field: if overridden {
            "session/new → _meta.systemPromptOverride"
        } else if turn.has_session_prompt {
            "first session/prompt → <developer_instructions> block"
        } else {
            "session/new (default ACP host prompt)"
        }
        .to_owned(),
        host_components,
        suppressed_or_neutralized,
        effective_system_prompt: None,
        effective_system_bytes: 0,
    }
}

/// One `pi --mode rpc` turn, as [`pi_trace`] describes it.
#[derive(Clone, Copy)]
pub(crate) struct PiTurn {
    pub(crate) session_reused: bool,
    pub(crate) has_session_prompt: bool,
}

/// `pi --mode rpc` runs with all host built-in tools, extensions, MCP servers, skills, templates,
/// and `AGENTS.md`/`CLAUDE.md` discovery disabled, replacing the system prompt via `before_agent_start`
/// and exposing caller tools directly through `pi.registerTool(...)`.
pub(crate) fn pi_trace(turn: PiTurn) -> ProviderHostPromptTrace {
    let mut suppressed_or_neutralized = vec![
        "CLI flags off: --no-session, --no-builtin-tools, --no-extensions, --no-mcp, --no-skills, --no-prompt-templates, --no-context-files, --no-themes, --no-approve".to_owned(),
    ];
    if turn.has_session_prompt {
        suppressed_or_neutralized.push(
            "Default Pi coding-assistant prompt replaced (`before_agent_start` → `systemPrompt`)"
                .to_owned(),
        );
    }
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::PiRpc,
        agent_name: Some("pi".to_owned()),
        agent_version: None,
        disposition: if turn.has_session_prompt {
            HostSystemPromptDisposition::OverriddenByGateway
        } else {
            HostSystemPromptDisposition::BaseRetainedContextSuppressed
        },
        session_reused: turn.session_reused,
        session_wire_field: if turn.has_session_prompt {
            "/lg_sync + before_agent_start → systemPrompt"
        } else {
            "pi --mode rpc (default minimal prompt)"
        }
        .to_owned(),
        host_components: vec![
            "Liftgate RPC tool bridge extension (`pi.registerTool` + `ctx.ui.input` suspension)"
                .to_owned(),
        ],
        suppressed_or_neutralized,
        effective_system_prompt: None,
        effective_system_bytes: 0,
    }
}

/// `omp --mode rpc` runs as Pi does ([`pi_trace`]), with its own tools, LSP, PTY, extensions,
/// skills, rules, context files, title generation, prewalk and `report_issue` off, the system
/// prompt replaced through the bridge and the caller's tools registered with `set_host_tools`.
/// What it still adds is its date and working-directory reminder before the first user turn.
pub(crate) fn omp_trace(turn: PiTurn) -> ProviderHostPromptTrace {
    let mut suppressed_or_neutralized = vec![
        "CLI flags off: --no-session, --tools \"\", --no-lsp, --no-pty, --no-extensions, --no-skills, --no-rules, --no-context-files, --no-title, --no-prewalk, PI_AUTO_QA=0".to_owned(),
        "Settings off for the run (`--config`): magic keywords, retries and model fallback, cache warming, idle compaction, MCP servers from the user's settings".to_owned(),
        "Prompt text escaped: no slash command runs, no `@path` is read into the prompt".to_owned(),
    ];
    if turn.has_session_prompt {
        suppressed_or_neutralized.push(
            "Default Oh My Pi coding-assistant prompt replaced (`before_agent_start` → `systemPrompt`)"
                .to_owned(),
        );
    }
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::OmpRpc,
        agent_name: Some("omp".to_owned()),
        session_wire_field: if turn.has_session_prompt {
            "/lg_sync + before_agent_start → systemPrompt"
        } else {
            "omp --mode rpc (default prompt)"
        }
        .to_owned(),
        host_components: vec![
            "Native RPC host tools (`set_host_tools` + `host_tool_call` / `host_tool_result`)"
                .to_owned(),
            "Date and working-directory reminder (`<system-reminder>` before the first user turn)"
                .to_owned(),
        ],
        suppressed_or_neutralized,
        ..pi_trace(turn)
    }
}

pub(crate) fn claude_trace(
    mode: liftgate_claude_tui::Mode,
    session_reused: bool,
    tools: bool,
) -> ProviderHostPromptTrace {
    use liftgate_claude_tui::Mode;
    let mut host_components = vec![
        match mode {
            Mode::Enabled => {
                "Native Code Mode requested. Requires REPL confirmation in Claude Code."
            }
            Mode::Disabled => "Native Code Mode disabled by this instance.",
            Mode::UnsupportedModel => {
                "Native Code Mode requested. Using ordinary mode because the model is unsupported."
            }
        }
        .to_owned(),
    ];
    if tools {
        host_components.push("Client tools from loopback MCP server lg".to_owned());
    }
    ProviderHostPromptTrace {
        driver: ProviderDriverKind::ClaudeCode,
        agent_name: Some("claude".into()),
        agent_version: None,
        disposition: HostSystemPromptDisposition::OverriddenByGateway,
        session_reused,
        session_wire_field: "--system-prompt-file".into(),
        host_components,
        suppressed_or_neutralized: vec![
            "Built-in workspace tools, inherited settings and user MCP servers disabled".into(),
        ],
        effective_system_prompt: None,
        effective_system_bytes: 0,
    }
}
