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
    parameters: Option<Box<RawValue>>,
    format: Option<Box<RawValue>>,
}

impl Tool {
    pub(super) fn into_spec(self) -> Result<ResponseToolSpec, RequestError> {
        let definition = match self.kind.as_str() {
            "function" => self.function,
            "custom" => self.custom,
            _ => None,
        }
        .filter(|d| !d.name.trim().is_empty())
        .ok_or_else(|| invalid("tools", "Expected a named function or custom tool."))?;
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
pub struct ToolPolicy {
    choice: Selection,
    parallel: bool,
}

enum Selection {
    Auto,
    None,
    Required,
    Named { kind: &'static str, name: String },
}

#[derive(Debug, Error)]
#[error("The provider did not honor tool_choice or parallel_tool_calls.")]
pub struct ToolMismatch;

impl ToolPolicy {
    pub(super) fn translate(
        choice: &mut Option<Value>,
        parallel: Option<bool>,
        tools: &mut Vec<ResponseToolSpec>,
    ) -> Result<Self, RequestError> {
        let err = || {
            invalid(
                "tool_choice",
                "Expected auto, none, required or a declared tool.",
            )
        };
        let selection = match choice.as_mut() {
            None if tools.is_empty() => Selection::None,
            None => Selection::Auto,
            Some(c) if c == "auto" => Selection::Auto,
            Some(c) if c == "none" => Selection::None,
            Some(c) if c == "required" && !tools.is_empty() => Selection::Required,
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
                *c = json!({"type": kind, "name": name});
                Selection::Named { kind, name }
            }
        };
        Ok(Self {
            choice: selection,
            parallel: parallel.unwrap_or(true),
        })
    }

    pub(super) fn check(&self, call: &Call, index: usize) -> Result<(), ToolMismatch> {
        if !self.parallel && index > 0 {
            return Err(ToolMismatch);
        }
        let (actual_kind, actual_name) = match call {
            Call::Function { function, .. } => ("function", &function.name),
            Call::Custom { custom, .. } => ("custom", &custom.name),
        };
        match &self.choice {
            Selection::Auto | Selection::Required => Ok(()),
            Selection::Named { kind, name } if *kind == actual_kind && name == actual_name => {
                Ok(())
            }
            Selection::None | Selection::Named { .. } => Err(ToolMismatch),
        }
    }

    pub(super) fn requires_call(&self) -> bool {
        matches!(self.choice, Selection::Required | Selection::Named { .. })
    }
}
