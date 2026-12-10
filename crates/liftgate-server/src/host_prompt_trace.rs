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
pub(crate) struct AgyTurn {
    /// Agent name and version `agy` reported at `initialize`.
    pub(crate) agent_name: Option<String>,
    pub(crate) agent_version: Option<String>,
    /// `true` when the session mounts the loopback `lg` MCP server.
    pub(crate) loopback_mcp: bool,
    pub(crate) bridge_rules: AgyBridgeRules,
    /// `true` when the session came back through `session/resume` on this turn.
    pub(crate) resumed: bool,
    pub(crate) session_reused: bool,
    pub(crate) native_web_search: bool,
    /// `true` when the session's `systemPrompt.append` is not empty.
    pub(crate) has_session_prompt: bool,
}

/// `agy acp` keeps its own host prompt and tools and appends the session prompt after them.
pub(crate) fn agy_trace(turn: AgyTurn) -> ProviderHostPromptTrace {
    let forbidden = AGY_FORBIDDEN_HOST_TOOLS.replace('`', "");
    let mut host_components = vec![
        "Host prompt sections: <identity>, <artifacts>, <conversation_transcript>, <guidelines>, <communication_style>, <slash_commands>, <messaging>, <mcp_servers>, <subagents>, <skills>, <cli_overrides>, <user_information>".to_owned(),
        format!("Host built-in tools: {forbidden}, call_mcp_tool, search_web"),
    ];
    if turn.loopback_mcp {
        host_components.push(
            "Loopback MCP server `lg` in `mcpServers` with its `initialize` instructions: eager `mcp_lg_*` tools, or `call_mcp_tool` with `ServerName: \"lg\"` where `agy` 1.5.28+ lists it under `Lazy:`"
                .to_owned(),
        );
    }
    let mcp_rule = match turn.bridge_rules {
        AgyBridgeRules::Mcp => Some(
            "`call_mcp_tool` for any `ServerName` but `lg` and `mcp_*` tools outside `mcp_lg_*`",
        ),
        AgyBridgeRules::Xml => Some("`call_mcp_tool` and every `mcp_*` tool"),
        AgyBridgeRules::Passthrough => None,
    };
    let mut suppressed_or_neutralized = Vec::new();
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
    let mut suppressed_or_neutralized = vec![format!(
        "`thread/start.config` context off: {context_off}=false"
    )];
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

/// CodeBuddy Code keeps its own host prompt; its built-in tools are turned off on its command
/// line and the session prompt goes into the first prompt.
pub(crate) fn codebuddy_trace(turn: CodeBuddyTurn<'_>) -> ProviderHostPromptTrace {
    let mut host_components = vec!["Base instructions of CodeBuddy Code".to_owned()];
    if turn.loopback_mcp {
        host_components.push(
            "Loopback MCP server `lg` in `session/new.mcpServers` with its `initialize` instructions"
                .to_owned(),
        );
    }
    let mut suppressed_or_neutralized = Vec::new();
    let tools_off = turn
        .args
        .windows(2)
        .any(|pair| pair[0] == "--tools" && pair[1].is_empty());
    if tools_off {
        suppressed_or_neutralized.push("Built-in tools off (`--tools \"\"`)".to_owned());
    }
    if turn.args.iter().any(|a| a == "--strict-mcp-config") {
        suppressed_or_neutralized.push(
            "MCP servers from the user's settings ignored (`--strict-mcp-config`)".to_owned(),
        );
    }
    suppressed_or_neutralized
        .push("Permission prompts answered by the gateway: MCP tools only".to_owned());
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

/// `grok` has its default host prompt replaced by the session prompt and its tools restricted by
/// `_meta.agentProfile`.
pub(crate) fn grok_trace(turn: GrokTurn) -> ProviderHostPromptTrace {
    let overridden = turn.native && turn.has_session_prompt;
    let mut host_components = vec!["ACP MCP dispatch tools: search_tool, use_tool".to_owned()];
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
            "Default host prompt replaced (`_meta.systemPromptOverride` on `initialize` and `session/new`)"
                .to_owned(),
        );
    }
    suppressed_or_neutralized.push(
        "`_meta.agentProfile` workspace discovery off: discoverSkills=false, agentsMd=false"
            .to_owned(),
    );
    suppressed_or_neutralized.push(format!(
        "`_meta.agentProfile` allows only {}; disallows {}",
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
            "initialize + session/new → _meta.systemPromptOverride"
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

#[cfg(test)]
mod tests {
    use liftgate_types::session_key::{
        McpBridgePromptSpec, NoopSpillSink, WebToolBridgeConfig,
        build_session_system_append_for_mcp_with_spill_sink,
        build_session_system_append_with_spill_sink,
    };

    use super::*;

    fn agy_turn(loopback_mcp: bool, bridge_rules: AgyBridgeRules) -> AgyTurn {
        AgyTurn {
            agent_name: None,
            agent_version: None,
            loopback_mcp,
            bridge_rules,
            resumed: false,
            session_reused: false,
            native_web_search: false,
            has_session_prompt: true,
        }
    }

    #[test]
    fn agy_trace_lists_exactly_the_host_tools_the_bridge_rules_forbid() {
        let bridged = vec![("exec".to_owned(), "exec".to_owned())];
        let mcp_spec = McpBridgePromptSpec {
            bridged_tools: &bridged,
            virtualized_hubs: &[],
            has_virtualized_dispatch: false,
            has_context_spill_reader: false,
            orchestrator: None,
        };
        let web_cfg = WebToolBridgeConfig::default();
        let (mcp_rules, _) = build_session_system_append_for_mcp_with_spill_sink(
            None,
            mcp_spec,
            web_cfg,
            "nonce",
            &mut NoopSpillSink,
        );
        let (xml_rules, _) = build_session_system_append_with_spill_sink(
            None,
            &[],
            web_cfg,
            "nonce",
            &mut NoopSpillSink,
        );
        for rules in [&mcp_rules, &xml_rules] {
            for tool in AGY_FORBIDDEN_HOST_TOOLS.split(", ") {
                assert!(rules.contains(tool), "{tool} missing from {rules}");
            }
            for context in [
                "`liftgate-*`",
                "~/.gemini/",
                "<slash_commands>",
                "<cli_overrides>",
                "sidecar://",
            ] {
                assert!(rules.contains(context), "{context} missing from {rules}");
            }
            assert!(rules.contains("do not invoke `search_web`"));
        }
        assert!(mcp_rules.contains("`call_mcp_tool` for any `ServerName` other than `\"lg\"`"));
        assert!(xml_rules.contains("`call_mcp_tool`, `mcp_*`"));

        let mcp = agy_trace(agy_turn(true, AgyBridgeRules::Mcp));
        assert_eq!(
            mcp.disposition,
            HostSystemPromptDisposition::RetainedWithAppend
        );
        assert_eq!(
            mcp.session_wire_field,
            "session/new → _meta.antigravity.systemPrompt.append"
        );
        assert_eq!(mcp.suppressed_or_neutralized.len(), 3);
        assert!(
            mcp.host_components
                .iter()
                .any(|c| c.contains("Loopback MCP server"))
        );
        let passthrough = agy_trace(AgyTurn {
            has_session_prompt: false,
            resumed: true,
            ..agy_turn(true, AgyBridgeRules::Passthrough)
        });
        assert_eq!(
            passthrough.disposition,
            HostSystemPromptDisposition::RetainedUnmodified
        );
        assert!(passthrough.session_wire_field.starts_with("session/resume"));
        assert!(passthrough.suppressed_or_neutralized.is_empty());
        let xml = agy_trace(agy_turn(false, AgyBridgeRules::Xml));
        assert!(
            !xml.host_components
                .iter()
                .any(|c| c.contains("Loopback MCP server"))
        );
        assert!(
            xml.suppressed_or_neutralized
                .first()
                .is_some_and(|rule| rule.ends_with("`call_mcp_tool` and every `mcp_*` tool"))
        );
    }

    #[test]
    fn codex_and_grok_traces_follow_their_spawn_settings() {
        let args =
            liftgate_provider_stateful::adapters::StatefulDialect::CodexAppServer.default_args();
        let codex = codex_trace(CodexTurn {
            args: &args,
            native_web_search: false,
            session_reused: true,
        });
        assert!(codex.session_reused);
        assert!(
            codex
                .suppressed_or_neutralized
                .iter()
                .any(|s| s.contains("include_permissions_instructions=false"))
        );
        assert!(
            codex
                .suppressed_or_neutralized
                .iter()
                .any(|s| s.contains("browser_annotation_api"))
        );
        assert!(
            codex
                .suppressed_or_neutralized
                .iter()
                .any(|s| s.contains("web_search = \"disabled\""))
        );
        let custom = codex_trace(CodexTurn {
            args: &[],
            native_web_search: true,
            session_reused: false,
        });
        assert_eq!(
            custom.suppressed_or_neutralized.len(),
            1,
            "a custom command turns no feature off"
        );

        let grok = GrokTurn {
            native: true,
            loopback_mcp: true,
            native_web_search: true,
            session_reused: false,
            has_session_prompt: true,
        };
        let overridden = grok_trace(grok);
        assert_eq!(
            overridden.disposition,
            HostSystemPromptDisposition::OverriddenByGateway
        );
        assert!(
            overridden
                .suppressed_or_neutralized
                .iter()
                .any(|s| s.contains("allows only mcp__lg__*, WebSearch"))
        );
        let other_acp = grok_trace(GrokTurn {
            native: false,
            native_web_search: false,
            ..grok
        });
        assert_eq!(
            other_acp.disposition,
            HostSystemPromptDisposition::RetainedUnmodified
        );
        assert!(
            other_acp
                .suppressed_or_neutralized
                .iter()
                .any(|s| s.ends_with("x_search, web_search, web_fetch"))
        );
    }
}
