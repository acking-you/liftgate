//! The harness's tools as the chat model sees them, and what happens when it calls one.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use liftgate_spill::HistorySpill;
use liftgate_tool_virtualizer::{
    LocalReplyKind, McpSessionCatalog, McpWireTool, READ_CONTEXT_SPILL_MCP_NAME,
    VirtualizedCallDecision, normalize_mcp_object_schema,
};
use liftgate_types::canonical::{CanonicalToolKind, CanonicalToolSpec};
use liftgate_xml_tools::ToolKind;
use serde_json::{Map, Value, json};

/// Bounds on what one tool listing may carry.
const MAX_TOOLS: usize = 256;
const MAX_TOOL_NAME_BYTES: usize = 255;
const MAX_DESCRIPTION_BYTES: usize = 32 * 1024;
const MAX_SCHEMA_BYTES: usize = 256 * 1024;

/// A tool as the chat model sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedTool {
    pub name: String,
    pub description: Option<String>,
    pub input_schema_json: String,
}

/// The harness's tools of one turn, and how a call to one is answered. The default has none.
#[derive(Default)]
pub struct ToolBridge {
    listed: Vec<ListedTool>,
    client_tools: Vec<CanonicalToolSpec>,
    catalog: Option<McpSessionCatalog>,
    history: Option<HistorySpill>,
}

/// What a tool call becomes.
pub enum ToolCallOutcome {
    /// Answered here at once (tool search, a disabled tool).
    Local(LocalReply),
    /// Handed to the harness; the model waits for its result.
    Client(ClientToolCall),
}

/// The answer to a tool call the harness never sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalReply {
    pub text: String,
    pub is_error: bool,
    pub kind: LocalReplyKind,
}

/// A tool call the harness runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientToolCall {
    pub call_id: String,
    pub name: String,
    /// JSON for a function, the raw input for a custom tool.
    pub arguments: String,
    pub is_custom: bool,
    pub patch_repaired: bool,
}

/// A local answer the model has yet to see, with the id its call was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAnswer {
    pub call_id: String,
    pub output: String,
    pub is_error: bool,
}

/// One reply's calls, resolved together.
#[derive(Debug, Default)]
pub struct Dispatch {
    /// Calls for the harness. Empty when a call of the batch was refused here: a valid sibling
    /// must not run before the model has corrected the rest.
    pub client: Vec<ClientToolCall>,
    pub local: Vec<LocalAnswer>,
    /// What was answered here, for telemetry.
    pub local_kinds: Vec<LocalReplyKind>,
}

impl ToolBridge {
    /// `client_tools` as the harness declared them, behind `catalog` when they were virtualized.
    /// `history` reads back the messages a turn left out.
    #[must_use]
    pub fn new(
        client_tools: Vec<CanonicalToolSpec>,
        catalog: Option<McpSessionCatalog>,
        history: Option<HistorySpill>,
    ) -> Self {
        // Reserve the reader before either the count cap or the XML byte cap. A direct catalog
        // may contain hundreds of tools.
        let is_reader =
            |tool: &McpWireTool| history.is_some() && tool.name == READ_CONTEXT_SPILL_MCP_NAME;
        let listed: Vec<ListedTool> = match &catalog {
            Some(cat) => cat
                .wire_tools
                .iter()
                .find(|tool| is_reader(tool))
                .into_iter()
                .chain(cat.wire_tools.iter().filter(|tool| !is_reader(tool)))
                .take(MAX_TOOLS)
                .filter_map(|tool| {
                    listed_tool(&tool.name, tool.description.as_deref(), &tool.input_schema)
                })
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
                    listed_tool(&spec.name, spec.description.as_deref(), &schema)
                })
                .collect(),
        };
        Self {
            listed,
            client_tools,
            catalog,
            history,
        }
    }

    /// The tools the model is told about.
    #[must_use]
    pub fn listed(&self) -> &[ListedTool] {
        &self.listed
    }

    /// The tools as the harness declared them.
    #[must_use]
    pub fn client_tools(&self) -> &[CanonicalToolSpec] {
        &self.client_tools
    }

    #[must_use]
    pub const fn catalog(&self) -> Option<&McpSessionCatalog> {
        self.catalog.as_ref()
    }

    #[must_use]
    pub const fn history(&self) -> Option<&HistorySpill> {
        self.history.as_ref()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.listed.is_empty()
    }

    fn lists(&self, name: &str) -> bool {
        self.listed.iter().any(|tool| tool.name == name)
    }

    /// A function with the same name still needs its object schema.
    #[must_use]
    pub fn has_custom(&self, name: &str) -> bool {
        self.lists(name)
            && self
                .client_tools
                .iter()
                .any(|t| t.name == name && matches!(t.kind, CanonicalToolKind::Custom { .. }))
    }

    #[must_use]
    pub fn xml_kind(&self, name: &str) -> ToolKind {
        if self.has_custom(name) {
            ToolKind::Custom
        } else if self.lists(name) {
            ToolKind::Function
        } else {
            ToolKind::Unavailable
        }
    }

    /// Changes when the tool names or schemas change.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        for tool in &self.listed {
            tool.name.hash(&mut hasher);
            tool.input_schema_json.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Resolves every call of one reply, keeping at most `max_local_bytes` of local output.
    pub async fn dispatch(
        &self,
        calls: impl IntoIterator<Item = (String, Map<String, Value>)>,
        max_local_bytes: usize,
    ) -> Dispatch {
        let mut batch = Dispatch::default();
        let mut refused = false;
        let mut bytes = 0usize;
        for (name, args) in calls {
            let request_id = uuid::Uuid::new_v4().simple().to_string();
            match self.evaluate(&request_id, &name, args, None).await {
                ToolCallOutcome::Client(call) => batch.client.push(call),
                ToolCallOutcome::Local(LocalReply {
                    text,
                    is_error,
                    kind,
                }) => {
                    batch.local_kinds.push(kind);
                    let call_id = format!("call_{request_id}");
                    bytes = bytes.saturating_add(text.len() + 128);
                    if bytes > max_local_bytes {
                        batch.local = vec![LocalAnswer {
                            call_id,
                            output: "Too much local output. Request fewer calls or smaller slices."
                                .to_owned(),
                            is_error: true,
                        }];
                        refused = true;
                        break;
                    }
                    refused |= is_error;
                    batch.local.push(LocalAnswer {
                        call_id,
                        output: text,
                        is_error,
                    });
                }
            }
        }
        if refused {
            batch.client.clear();
            if let Some(last) = batch.local.last_mut() {
                last.output.push_str(
                    "\nNo client calls in this batch ran. Correct the error before retrying.",
                );
            }
        }
        batch
    }

    /// Decides a call of `name`. `call_id` is the model's id for it, or one made from `request_id`.
    pub async fn evaluate(
        &self,
        request_id: &str,
        name: &str,
        args: Map<String, Value>,
        call_id: Option<&str>,
    ) -> ToolCallOutcome {
        let call_id = call_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map_or_else(|| format!("call_{request_id}"), str::to_owned);
        let args = Value::Object(args);
        let local = |text: String, is_error, kind| {
            ToolCallOutcome::Local(LocalReply {
                text,
                is_error,
                kind,
            })
        };
        if let Some(catalog) = &self.catalog {
            return match catalog
                .routing_table
                .resolve_call(name, &args, &self.client_tools)
            {
                VirtualizedCallDecision::LocalReply {
                    text,
                    is_error,
                    kind,
                } => local(text, is_error, kind),
                VirtualizedCallDecision::ReadContextSpill {
                    path,
                    start_line,
                    byte_offset,
                    max_lines,
                    query,
                } => {
                    let (text, is_error) = liftgate_spill::read_history(
                        self.history.as_ref(),
                        &path,
                        start_line,
                        byte_offset,
                        max_lines,
                        query,
                    )
                    .await;
                    local(text, is_error, LocalReplyKind::SpillRead)
                }
                VirtualizedCallDecision::ForwardToClient {
                    client_name,
                    arguments,
                    is_custom,
                    patch_repaired,
                } => ToolCallOutcome::Client(ClientToolCall {
                    call_id,
                    name: client_name,
                    arguments,
                    is_custom,
                    patch_repaired,
                }),
            };
        }
        let Some(spec) = self
            .client_tools
            .iter()
            .find(|t| t.name == name)
            .filter(|_| self.lists(name))
        else {
            return local(
                "Use one of the listed tools.".to_owned(),
                true,
                LocalReplyKind::DisabledTool,
            );
        };
        let is_custom = matches!(spec.kind, CanonicalToolKind::Custom { .. });
        let arguments = if is_custom {
            let input = args.get("input").or_else(|| {
                (name == "exec" && args.as_object().is_some_and(|m| m.len() == 1))
                    .then(|| args.get("code"))
                    .flatten()
            });
            let Some(text) = input.and_then(Value::as_str) else {
                return local(
                    "Provide the tool's string input.".to_owned(),
                    true,
                    LocalReplyKind::PreflightError,
                );
            };
            text.to_owned()
        } else {
            args.to_string()
        };
        ToolCallOutcome::Client(ClientToolCall {
            call_id,
            name: name.to_owned(),
            arguments,
            is_custom,
            patch_repaired: false,
        })
    }
}

fn listed_tool(name: &str, description: Option<&str>, schema: &Value) -> Option<ListedTool> {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_TOOL_NAME_BYTES {
        return None;
    }
    let schema = schema.to_string();
    Some(ListedTool {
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
    s.get(..s.floor_char_boundary(max)).unwrap_or_default()
}
