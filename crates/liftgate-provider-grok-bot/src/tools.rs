//! The harness's tools as the bot sees them, what happens when the bot calls one, and the
//! bot's own web activity.

use std::hash::{Hash as _, Hasher as _};

use base64::Engine as _;
use liftgate_grok_bot_proto::{
    desktop_mcp::{DesktopMcpResult, ToolInfo},
    messages::AgentLiveActivity,
    transcript::ToolCallEntry,
};
use liftgate_provider_stateful::adapters::HostedWebActivity;
use liftgate_tool_virtualizer::{
    LocalReplyKind, McpSessionCatalog, VirtualizedCallDecision, normalize_mcp_object_schema,
};
use liftgate_types::canonical::{CanonicalToolKind, CanonicalToolSpec};
use serde_json::{Map, Value, json};

/// Bounds on what one tool listing may carry.
const MAX_TOOLS: usize = 256;
const MAX_TOOL_NAME_BYTES: usize = 255;
const MAX_DESCRIPTION_BYTES: usize = 32 * 1024;
const MAX_SCHEMA_BYTES: usize = 256 * 1024;

/// The harness tools of one turn and how a call to one is answered.
pub(crate) struct ToolBridge {
    pub(crate) listed: Vec<ToolInfo>,
    client_tools: Vec<CanonicalToolSpec>,
    catalog: Option<McpSessionCatalog>,
    pub(crate) history: Option<liftgate_spill::HistorySpill>,
}

/// What a tool call becomes.
pub(crate) enum ToolCallOutcome {
    /// Answered here at once (tool search, a disabled tool).
    Local {
        result: DesktopMcpResult,
        kind: LocalReplyKind,
    },
    /// Handed to the harness; the bot waits for its result.
    Client(ClientToolCall),
}

/// A tool call the harness runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientToolCall {
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) arguments_json: String,
    pub(crate) is_custom: bool,
    pub(crate) patch_repaired: bool,
}

impl ToolBridge {
    pub(crate) fn new(
        client_tools: Vec<CanonicalToolSpec>,
        catalog: Option<McpSessionCatalog>,
        history: Option<liftgate_spill::HistorySpill>,
    ) -> Self {
        // Reserve the reader before either the desktop count cap or the XML
        // byte cap. A direct catalog may contain hundreds of tools.
        let is_reader = |tool: &liftgate_tool_virtualizer::McpWireTool| {
            history.is_some() && tool.name == liftgate_tool_virtualizer::READ_CONTEXT_SPILL_MCP_NAME
        };
        let listed: Vec<ToolInfo> = match &catalog {
            Some(cat) => cat
                .wire_tools
                .iter()
                .find(|tool| is_reader(tool))
                .into_iter()
                .chain(cat.wire_tools.iter().filter(|tool| !is_reader(tool)))
                .take(MAX_TOOLS)
                .filter_map(|tool| tool_info(&tool.name, tool.description.as_deref(), &tool.input_schema))
                .collect(),
            None => client_tools
                .iter()
                .take(MAX_TOOLS)
                .filter_map(|spec| {
                    let schema = match &spec.kind {
                        CanonicalToolKind::Function { parameters_json } => {
                            normalize_mcp_object_schema(parameters_json)
                        }
                        CanonicalToolKind::Custom { .. } => json!({
                            "type": "object",
                            "properties": {
                                "input": { "type": "string", "description": "Raw freeform tool input text." }
                            },
                            "required": ["input"]
                        }),
                    };
                    tool_info(&spec.name, spec.description.as_deref(), &schema)
                })
                .collect(),
        };
        Self {
            history,
            listed,
            client_tools,
            catalog,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.listed.is_empty()
    }

    /// A function with the same name still needs its object schema.
    pub(crate) fn has_custom(&self, name: &str) -> bool {
        self.listed.iter().any(|t| t.name == name)
            && self
                .client_tools
                .iter()
                .any(|t| t.name == name && matches!(t.kind, CanonicalToolKind::Custom { .. }))
    }

    /// A literal script or patch is only valid for a declared custom tool.
    /// Keep the original object for ordinary functions with matching names.
    pub(crate) fn xml_arguments(
        &self,
        name: &str,
        arguments: String,
        raw: bool,
    ) -> Result<Map<String, Value>, &'static str> {
        let args = if raw {
            Map::from_iter([("input".to_owned(), Value::String(arguments))])
        } else {
            serde_json::from_str::<Map<String, Value>>(&arguments)
                .map_err(|_| "non-object tool arguments")?
        };
        if !matches!(name, "apply_patch" | "exec") {
            return Ok(args);
        }
        if !self.has_custom(name) {
            return if raw {
                Err("literal input for a function tool")
            } else {
                Ok(args)
            };
        }
        let unique = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| args.get(*key).and_then(Value::as_str))
                .filter(|s| args.len() == 1 && !s.trim().is_empty())
        };
        if name == "exec" {
            unique(&["input", "code"]).ok_or("an exec call without a unique script")?;
            return Ok(args);
        }
        let patch = unique(&["input", "patch", "diff", "content"])
            .ok_or("a patch without a unique body")?;
        let normalized = liftgate_tool_parser::normalize_apply_patch_text(patch);
        liftgate_tool_parser::validate_apply_patch_preflight(&normalized)
            .map_err(|_| "an invalid V4A patch")?;
        Ok(Map::from_iter([(
            "input".to_owned(),
            Value::String(normalized),
        )]))
    }

    /// Changes when the tool names or schemas change.
    pub(crate) fn fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for tool in &self.listed {
            tool.name.hash(&mut hasher);
            tool.input_schema_json.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Decides a call of `name`. `call_id` is the bot's id for it, or one made from `request_id`.
    pub(crate) async fn evaluate(
        &self,
        request_id: &str,
        name: &str,
        args: &Map<String, Value>,
        call_id: Option<&str>,
    ) -> ToolCallOutcome {
        let call_id = call_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map_or_else(|| format!("call_{request_id}"), str::to_owned);
        let args = Value::Object(args.clone());
        if let Some(catalog) = &self.catalog {
            return match catalog
                .routing_table
                .resolve_call(name, &args, &self.client_tools)
            {
                VirtualizedCallDecision::LocalReply {
                    text,
                    is_error,
                    kind,
                } => ToolCallOutcome::Local {
                    result: DesktopMcpResult::text(text, is_error),
                    kind,
                },
                VirtualizedCallDecision::ReadContextSpill {
                    path,
                    start_line,
                    byte_offset,
                    max_lines,
                    query,
                } => {
                    let (text, error) = liftgate_spill::read_history(
                        self.history.as_ref(),
                        &path,
                        start_line,
                        byte_offset,
                        max_lines,
                        query,
                    )
                    .await;
                    ToolCallOutcome::Local {
                        result: DesktopMcpResult::text(text, error),
                        kind: LocalReplyKind::SpillRead,
                    }
                }
                VirtualizedCallDecision::ForwardToClient {
                    client_name,
                    arguments,
                    is_custom,
                    patch_repaired,
                } => ToolCallOutcome::Client(ClientToolCall {
                    call_id,
                    name: client_name,
                    arguments_json: arguments,
                    is_custom,
                    patch_repaired,
                }),
            };
        }
        let Some(spec) = self
            .client_tools
            .iter()
            .find(|t| t.name == name)
            .filter(|_| self.listed.iter().any(|tool| tool.name == name))
        else {
            return ToolCallOutcome::Local {
                result: DesktopMcpResult::text("Use one of the listed tools.".to_owned(), true),
                kind: LocalReplyKind::DisabledTool,
            };
        };
        let is_custom = matches!(spec.kind, CanonicalToolKind::Custom { .. });
        let arguments_json = if is_custom {
            let input = args.get("input").or_else(|| {
                (name == "exec" && args.as_object().is_some_and(|m| m.len() == 1))
                    .then(|| args.get("code"))
                    .flatten()
            });
            let Some(text) = input.and_then(Value::as_str) else {
                return ToolCallOutcome::Local {
                    result: DesktopMcpResult::text(
                        "Provide the tool's string input.".to_owned(),
                        true,
                    ),
                    kind: LocalReplyKind::PreflightError,
                };
            };
            text.to_owned()
        } else {
            args.to_string()
        };
        ToolCallOutcome::Client(ClientToolCall {
            call_id,
            name: name.to_owned(),
            arguments_json,
            is_custom,
            patch_repaired: false,
        })
    }
}

fn tool_info(name: &str, description: Option<&str>, schema: &Value) -> Option<ToolInfo> {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_TOOL_NAME_BYTES {
        return None;
    }
    let schema = schema.to_string();
    Some(ToolInfo {
        name: name.to_owned(),
        description: description
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| truncate(d, MAX_DESCRIPTION_BYTES).to_owned()),
        input_schema_json: if schema.len() <= MAX_SCHEMA_BYTES {
            schema
        } else {
            r#"{"type":"object"}"#.to_owned()
        },
    })
}

fn truncate(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    s.get(..end).unwrap_or_default()
}

const ANTHROPIC_TOOL_ID_PREFIX: &str = "toolu_lg_gb_v1_";

/// The id an Anthropic client sees for a Grok Bot tool call: a fixed prefix and the original id
/// in URL-safe Base64, so any id becomes a valid, reversible `toolu_` id.
#[must_use]
pub fn anthropic_grok_bot_tool_id(original: &str) -> String {
    format!(
        "{ANTHROPIC_TOOL_ID_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(original)
    )
}

const WEB_FETCH_TOOLS: [&str; 6] = [
    "web_fetch",
    "webfetch",
    "fetch_url",
    "open_page",
    "browse",
    "browse_page",
];
const WEB_SEARCH_TOOLS: [&str; 6] = [
    "web_search",
    "websearch",
    "x_search",
    "xsearch",
    "search_web",
    "internet_search",
];

fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// The bot's web search or fetch, from its live activity.
pub(crate) fn hosted_web_from_activity(act: &AgentLiveActivity) -> Option<HostedWebActivity> {
    let kind = act.kind.trim().to_ascii_lowercase();
    let tool = act.tool.trim().to_ascii_lowercase();
    let (target, detail) = (act.target.trim(), act.detail.trim());
    let id = |fallback: String| {
        let call_id = act.call_id.trim();
        if call_id.is_empty() {
            fallback
        } else {
            call_id.to_owned()
        }
    };
    let is_fetch = WEB_FETCH_TOOLS.contains(&tool.as_str())
        || matches!(kind.as_str(), "fetch" | "web_fetch" | "browse")
        || ((kind == "web" || tool.contains("web")) && is_url(target));
    if is_fetch {
        let url = if is_url(target) || !is_url(detail) {
            target
        } else {
            detail
        };
        if url.is_empty() {
            return None;
        }
        return Some(HostedWebActivity::Fetch {
            id: id(format!("web_fetch:{url}")),
            url: url.to_owned(),
            pattern: (!detail.is_empty() && detail != url).then(|| detail.to_owned()),
        });
    }
    let is_search = WEB_SEARCH_TOOLS.contains(&tool.as_str())
        || matches!(kind.as_str(), "search" | "web_search" | "x_search");
    is_search.then(|| {
        let query = [target, detail].into_iter().find(|s| !s.is_empty());
        HostedWebActivity::Search {
            id: id(format!("web_search:{}", query.unwrap_or("live"))),
            query: query.map(str::to_owned),
        }
    })
}

/// The bot's web search or fetch, from a transcript `tool-call` row.
pub(crate) fn hosted_web_from_row(call: &ToolCallEntry, seq: u64) -> Option<HostedWebActivity> {
    let name = call.name.trim().to_ascii_lowercase();
    let arg = |key: &str| {
        call.args
            .as_ref()
            .and_then(|args| args.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let id = call
        .tool_call_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| (!call.id.trim().is_empty()).then_some(call.id.as_str()))
        .map_or_else(|| format!("web-row-{seq}"), str::to_owned);
    if WEB_SEARCH_TOOLS.contains(&name.as_str()) {
        return Some(HostedWebActivity::Search {
            id,
            query: arg("query").or_else(|| arg("q")),
        });
    }
    if WEB_FETCH_TOOLS.contains(&name.as_str()) {
        return Some(HostedWebActivity::Fetch {
            id,
            url: arg("url").or_else(|| arg("href"))?,
            pattern: arg("pattern").or_else(|| arg("prompt")),
        });
    }
    None
}
