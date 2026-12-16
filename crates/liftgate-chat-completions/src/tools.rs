use std::collections::HashMap;
use std::sync::Arc;

use liftgate_types::canonical::{ClientToolChoice, ClientToolKind, ToolCallConstraints};
use liftgate_types::openai::{ResponseInputItem, ResponseOutputItem, ResponseToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use thiserror::Error;

use crate::{RequestError, invalid};

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Call {
    Function { id: String, function: FunctionCall },
    Custom { id: String, custom: CustomCall },
}

#[derive(Deserialize, Serialize)]
pub(super) struct FunctionCall {
    name: String,
    arguments: String,
}

#[derive(Deserialize, Serialize)]
pub(super) struct CustomCall {
    name: String,
    input: String,
}

impl Call {
    pub(super) fn into_item(self) -> Result<ResponseInputItem, RequestError> {
        let (id, name, kind, arguments, input) = match self {
            Self::Function { id, function } => (
                id,
                function.name,
                "function_call",
                Some(Value::String(function.arguments)),
                None,
            ),
            Self::Custom { id, custom } => (
                id,
                custom.name,
                "custom_tool_call",
                None,
                Some(custom.input),
            ),
        };
        if id.trim().is_empty() || name.trim().is_empty() {
            return Err(invalid(
                "messages.tool_calls",
                "Tool calls require an ID and a name.",
            ));
        }
        Ok(ResponseInputItem {
            item_type: Some(kind.to_owned()),
            call_id: Some(id),
            name: Some(name),
            arguments,
            input,
            ..Default::default()
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Tool {
    #[serde(rename = "type")]
    kind: String,
    function: Option<Definition>,
    custom: Option<Definition>,
}

#[derive(Deserialize)]
struct Definition {
    name: String,
    description: Option<String>,
    strict: Option<bool>,
    parameters: Option<Box<RawValue>>,
    format: Option<Box<RawValue>>,
}

impl Tool {
    fn into_spec(
        self,
        allowed: &mut HashMap<String, ClientToolKind>,
    ) -> Result<ResponseToolSpec, RequestError> {
        let (definition, kind) = match (self.kind.as_str(), self.function, self.custom) {
            ("function", Some(f), _) => {
                // Chat's default is best effort. Responses may infer strict mode if omitted.
                let strict = f.strict.unwrap_or(false);
                (f, ClientToolKind::Function { strict })
            }
            ("custom", _, Some(c)) if c.strict != Some(true) => (c, ClientToolKind::Custom),
            _ => {
                return Err(invalid(
                    "tools",
                    "Expected a function or freeform custom tool.",
                ));
            }
        };
        if definition.name.trim().is_empty() {
            return Err(invalid("tools", "Expected a tool name."));
        }
        if allowed.insert(definition.name.clone(), kind).is_some() {
            return Err(invalid("tools", "Tool names must be unique."));
        }
        Ok(ResponseToolSpec {
            tool_type: self.kind,
            name: Some(definition.name),
            description: definition.description,
            parameters: definition.parameters,
            format: definition.format,
            ..Default::default()
        })
    }
}

fn full_name(namespace: Option<String>, name: String) -> String {
    match namespace {
        Some(ns) => format!("{ns}.{name}"),
        None => name,
    }
}

impl Call {
    pub(super) fn from_item(item: ResponseOutputItem) -> Option<Self> {
        match item {
            ResponseOutputItem::FunctionCall {
                call_id,
                namespace,
                name,
                arguments,
                ..
            } => Some(Self::Function {
                id: call_id,
                function: FunctionCall {
                    name: full_name(namespace, name),
                    arguments,
                },
            }),
            ResponseOutputItem::CustomToolCall {
                call_id,
                namespace,
                name,
                input,
                ..
            } => Some(Self::Custom {
                id: call_id,
                custom: CustomCall {
                    name: full_name(namespace, name),
                    input,
                },
            }),
            ResponseOutputItem::Message { .. }
            | ResponseOutputItem::Reasoning { .. }
            | ResponseOutputItem::WebSearchCall { .. }
            | ResponseOutputItem::ToolSearchCall { .. }
            | ResponseOutputItem::LocalShellCall { .. } => None,
        }
    }
}

/// Check provider output before exposing calls to the client. A Responses
/// backend may only support automatic selection, even when given one tool.
pub struct ToolPolicy(Option<Arc<ToolCallConstraints>>);

#[derive(Debug, Error)]
#[error("The provider did not honor the declared tools, tool_choice or parallel_tool_calls.")]
pub struct ToolMismatch;

impl ToolPolicy {
    pub(super) fn translate(
        declarations: Vec<Tool>,
        choice: &mut Option<Value>,
        parallel: Option<bool>,
    ) -> Result<(Vec<ResponseToolSpec>, Self), RequestError> {
        let mut allowed = HashMap::with_capacity(declarations.len());
        let mut tools = declarations
            .into_iter()
            .map(|tool| tool.into_spec(&mut allowed))
            .collect::<Result<Vec<_>, _>>()?;
        let err = || {
            invalid(
                "tool_choice",
                "Expected auto, none, required or a declared tool.",
            )
        };
        let selection = match choice.as_mut() {
            None => ClientToolChoice::Auto,
            Some(c) if c == "auto" => ClientToolChoice::Auto,
            Some(c) if c == "none" => return Ok((tools, Self(None))),
            Some(c) if c == "required" && !tools.is_empty() => ClientToolChoice::Required,
            Some(c) => {
                let kind = match c["type"].as_str() {
                    Some("function") => "function",
                    Some("custom") => "custom",
                    _ => return Err(err()),
                };
                let name = c[kind]["name"].as_str().ok_or_else(err)?.to_owned();
                tools.retain(|t| t.tool_type == kind && t.name.as_ref() == Some(&name));
                if tools.is_empty() {
                    return Err(err());
                }
                allowed.retain(|key, _| key == &name);
                *c = json!({"type": kind, "name": name});
                ClientToolChoice::Named(name)
            }
        };
        let constraints = (!tools.is_empty()).then(|| {
            Arc::new(ToolCallConstraints {
                choice: selection,
                parallel: parallel.unwrap_or(true),
                tools: allowed,
            })
        });
        Ok((tools, Self(constraints)))
    }

    /// Carry the same contract to the native encoder and the output guard.
    #[must_use]
    pub fn constraints(&self) -> Option<Arc<ToolCallConstraints>> {
        self.0.clone()
    }

    pub(super) fn check(&self, call: &Call, index: usize) -> Result<(), ToolMismatch> {
        let constraints = self.0.as_ref().ok_or(ToolMismatch)?;
        if !constraints.parallel && index > 0 {
            return Err(ToolMismatch);
        }
        let allowed = match call {
            Call::Function { function, .. } => matches!(
                constraints.tools.get(&function.name),
                Some(ClientToolKind::Function { .. })
            ),
            Call::Custom { custom, .. } => {
                constraints.tools.get(&custom.name) == Some(&ClientToolKind::Custom)
            }
        };
        allowed.then_some(()).ok_or(ToolMismatch)
    }

    pub(super) fn requires_call(&self) -> bool {
        self.0.as_ref().is_some_and(|rules| {
            matches!(
                rules.choice,
                ClientToolChoice::Required | ClientToolChoice::Named(_)
            )
        })
    }
}
