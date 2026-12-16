//! Translate the gateway's in-process, already framed Responses events. Only
//! the creation metadata and the mapping of open tool indices survive a frame.

use std::collections::HashMap;

use liftgate_types::openai::{
    OpenAiErrorEnvelope, ResponseInlineError, ResponseOutputItem, ResponsesUsage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use thiserror::Error;

use crate::response::{Usage, chat_id, finish_reason};
use crate::tools::{Call, ToolMismatch, ToolPolicy};

#[derive(Debug, Error)]
pub enum StreamError {
    #[error("unexpected Responses event sequence")]
    UnexpectedEvent,
    #[error(transparent)]
    Tool(#[from] ToolMismatch),
    #[error("invalid Responses event payload")]
    Json(#[from] serde_json::Error),
}

#[derive(Deserialize)]
struct Envelope<T> {
    response: T,
}

#[derive(Deserialize)]
struct Header {
    id: String,
    created_at: u64,
    model: String,
}

// Skip the terminal response's replay of the entire transcript and tool schemas.
#[derive(Deserialize)]
struct Terminal {
    usage: Option<ResponsesUsage>,
    incomplete_details: Option<Value>,
    error: Option<ResponseInlineError>,
}

#[derive(Deserialize)]
struct Added {
    output_index: usize,
    item: ResponseOutputItem,
}

#[derive(Deserialize)]
struct Delta<'a> {
    output_index: usize,
    #[serde(borrow)]
    delta: &'a RawValue,
}

#[derive(Serialize)]
struct Content<'a> {
    content: &'a RawValue,
}

#[derive(Serialize)]
struct Choice<T> {
    index: usize,
    delta: T,
    logprobs: Option<()>,
    finish_reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Chunk<'a, T> {
    id: &'a str,
    object: &'static str,
    created: u64,
    model: &'a str,
    choices: &'a [Choice<T>],
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Option<Usage>>,
}

pub struct ChatStream {
    include_usage: bool,
    policy: ToolPolicy,
    header: Option<Header>,
    tool_indices: HashMap<usize, usize>,
    finished: bool,
}

impl ChatStream {
    #[must_use]
    pub fn new(include_usage: bool, policy: ToolPolicy) -> Self {
        Self {
            include_usage,
            policy,
            header: None,
            tool_indices: HashMap::new(),
            finished: false,
        }
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Convert one event from the Responses renderer. An empty output skips a
    /// private or redundant event. A terminal event can yield multiple records.
    pub fn frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, StreamError> {
        let frame = std::str::from_utf8(frame).map_err(|_| StreamError::UnexpectedEvent)?;
        let (event, data) = frame
            .strip_prefix("event: ")
            .and_then(|s| s.split_once("\ndata: "))
            .ok_or(StreamError::UnexpectedEvent)?;
        let mut out = Vec::new();
        match event {
            "response.created" => {
                let mut header = serde_json::from_str::<Envelope<Header>>(data)?.response;
                header.id = chat_id(&header.id);
                self.header = Some(header);
                self.delta(&mut out, json!({"role":"assistant","content":""}), None)?;
            }
            "response.output_text.delta" => {
                let delta: Delta<'_> = serde_json::from_str(data)?;
                self.delta(
                    &mut out,
                    Content {
                        content: delta.delta,
                    },
                    None,
                )?;
            }
            "response.output_item.added" => {
                let added: Added = serde_json::from_str(data)?;
                if let Some(call) = Call::from_item(added.item) {
                    // Responses counts reasoning and text too. Chat counts only tools.
                    let index = self.tool_indices.len();
                    self.policy.check(&call, index)?;
                    self.tool_indices.insert(added.output_index, index);
                    let mut tool = serde_json::to_value(call)?;
                    tool["index"] = Value::from(index);
                    self.delta(&mut out, json!({"tool_calls":[tool]}), None)?;
                }
            }
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                let delta: Delta<'_> = serde_json::from_str(data)?;
                let index = self
                    .tool_indices
                    .get(&delta.output_index)
                    .ok_or(StreamError::UnexpectedEvent)?;
                let tool = if event == "response.function_call_arguments.delta" {
                    json!({"index":index,"function":{"arguments":delta.delta}})
                } else {
                    json!({"index":index,"custom":{"input":delta.delta}})
                };
                self.delta(&mut out, json!({"tool_calls":[tool]}), None)?;
            }
            "response.completed" | "response.incomplete" => {
                let terminal = serde_json::from_str::<Envelope<Terminal>>(data)?.response;
                let reason = finish_reason(
                    terminal.incomplete_details.as_ref(),
                    !self.tool_indices.is_empty(),
                    &self.policy,
                )?;
                self.delta(&mut out, json!({}), Some(reason))?;
                if self.include_usage {
                    self.chunk::<()>(&mut out, &[], terminal.usage.map(Usage::from))?;
                }
                out.extend_from_slice(b"data: [DONE]\n\n");
                self.finished = true;
            }
            "response.failed" => {
                let error = serde_json::from_str::<Envelope<Terminal>>(data)?
                    .response
                    .error
                    .ok_or(StreamError::UnexpectedEvent)?;
                write_record(
                    &mut out,
                    &json!({"error":{
                        "type":"server_error", "code":error.code, "message":error.message, "param":null
                    }}),
                )?;
                self.finished = true;
            }
            // Reasoning is private. Item and argument done events repeat prior deltas.
            _ => {}
        }
        Ok(out)
    }

    /// Never turn a truncated or undecodable stream into a successful completion.
    pub fn failure(&mut self, error: StreamError) -> Vec<u8> {
        self.finished = true;
        if let StreamError::Tool(err) = error {
            let mut out = Vec::new();
            if write_record(&mut out, &OpenAiErrorEnvelope::from(err)).is_ok() {
                return out;
            }
        }
        b"data: {\"error\":{\"type\":\"server_error\",\"code\":\"stream_interrupted\",\"message\":\"The response stream was interrupted.\",\"param\":null}}\n\n".to_vec()
    }

    fn delta(
        &self,
        out: &mut Vec<u8>,
        delta: impl Serialize,
        finish_reason: Option<&'static str>,
    ) -> Result<(), StreamError> {
        self.chunk(
            out,
            &[Choice {
                index: 0,
                delta,
                logprobs: None,
                finish_reason,
            }],
            None,
        )
    }

    fn chunk<T: Serialize>(
        &self,
        out: &mut Vec<u8>,
        choices: &[Choice<T>],
        usage: Option<Usage>,
    ) -> Result<(), StreamError> {
        let header = self.header.as_ref().ok_or(StreamError::UnexpectedEvent)?;
        write_record(
            out,
            &Chunk {
                id: &header.id,
                object: "chat.completion.chunk",
                created: header.created_at,
                model: &header.model,
                choices,
                usage: self.include_usage.then_some(usage),
            },
        )?;
        Ok(())
    }
}

fn write_record(out: &mut Vec<u8>, data: &impl Serialize) -> serde_json::Result<()> {
    out.extend_from_slice(b"data: ");
    serde_json::to_writer(&mut *out, data)?;
    out.extend_from_slice(b"\n\n");
    Ok(())
}
