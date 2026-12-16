use liftgate_types::openai::{
    InputTokensDetails, OutputTokensDetails, ResponseObject, ResponseOutputItem, ResponsesUsage,
};
use serde::Serialize;
use serde_json::Value;

use crate::tools::{Call, ToolMismatch, ToolPolicy};

pub(super) fn chat_id(id: &str) -> String {
    format!("chatcmpl-{}", id.strip_prefix("resp_").unwrap_or(id))
}

pub(super) fn finish_reason(
    incomplete: Option<&Value>,
    has_calls: bool,
    policy: &ToolPolicy,
) -> Result<&'static str, ToolMismatch> {
    Ok(match incomplete.and_then(|d| d["reason"].as_str()) {
        Some("content_filter") => "content_filter",
        Some(_) => "length",
        None if has_calls => "tool_calls",
        None if policy.requires_call() => return Err(ToolMismatch),
        None => "stop",
    })
}

#[derive(Serialize)]
pub(super) struct Usage {
    prompt_tokens: u64,
    completion_tokens: u64,
    total_tokens: u64,
    prompt_tokens_details: InputTokensDetails,
    completion_tokens_details: OutputTokensDetails,
}

impl From<ResponsesUsage> for Usage {
    fn from(usage: ResponsesUsage) -> Self {
        Self {
            prompt_tokens: usage.input_tokens,
            completion_tokens: usage.output_tokens,
            total_tokens: usage.total_tokens,
            prompt_tokens_details: usage.input_tokens_details,
            completion_tokens_details: usage.output_tokens_details,
        }
    }
}

#[derive(Serialize)]
struct Completion {
    id: String,
    object: &'static str,
    created: u64,
    model: String,
    choices: [Choice; 1],
    usage: Option<Usage>,
}

#[derive(Serialize)]
struct Choice {
    index: usize,
    message: Message,
    finish_reason: &'static str,
    logprobs: Option<()>,
}

#[derive(Serialize)]
struct Message {
    role: &'static str,
    content: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<Call>,
}

/// Fold all assistant items into a single choice. Reasoning never becomes visible text.
pub fn completion(
    response: ResponseObject,
    policy: &ToolPolicy,
) -> Result<impl Serialize, ToolMismatch> {
    let mut text: Option<String> = None;
    let mut tool_calls = Vec::new();
    for item in response.output {
        if let ResponseOutputItem::Message { content, .. } = item {
            for part in content {
                match &mut text {
                    Some(s) => s.push_str(&part.text),
                    None => text = Some(part.text),
                }
            }
        } else if let Some(call) = Call::from_item(item) {
            policy.check(&call, tool_calls.len())?;
            tool_calls.push(call);
        }
    }
    Ok(Completion {
        id: chat_id(&response.id),
        object: "chat.completion",
        created: response.created_at,
        model: response.model,
        choices: [Choice {
            index: 0,
            finish_reason: finish_reason(
                response.incomplete_details.as_ref(),
                !tool_calls.is_empty(),
                policy,
            )?,
            message: Message {
                role: "assistant",
                content: text,
                tool_calls,
            },
            logprobs: None,
        }],
        usage: response.usage.map(Usage::from),
    })
}
