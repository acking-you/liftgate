use std::collections::BTreeMap;
use std::num::NonZeroU64;

use liftgate_types::openai::{
    CreateResponseRequest, ResponseFormatTag, ResponseInput, ResponseInputItem,
    ResponseMessageContent, ResponseReasoningConfig, ResponseTextFormatConfig,
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

use crate::tools::{Call, Tool, ToolPolicy};
use crate::{RequestError, invalid};

/// A translated turn and the Chat options needed to render its result.
pub struct ChatRequest {
    pub request: CreateResponseRequest,
    pub include_usage: bool,
    pub policy: ToolPolicy,
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    model: String,
    #[serde(default)]
    messages: Vec<Message>,
    tools: Option<Vec<Tool>>,
    tool_choice: Option<Value>,
    parallel_tool_calls: Option<bool>,
    reasoning_effort: Option<String>,
    response_format: Option<ResponseFormatTag>,
    stream: Option<bool>,
    stream_options: Option<StreamOptions>,
    #[serde(alias = "max_tokens")]
    max_completion_tokens: Option<NonZeroU64>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    store: Option<bool>,
    prompt_cache_key: Option<String>,
    user: Option<String>,
    metadata: Option<BTreeMap<String, Value>>,
    n: Option<u32>,
    modalities: Option<Vec<String>>,
    logprobs: Option<bool>,
    web_search_options: Option<IgnoredAny>,
    stop: Option<Value>,
    functions: Option<IgnoredAny>,
    function_call: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct StreamOptions {
    include_usage: Option<bool>,
}

impl ChatRequest {
    /// Decode directly to Responses types, moving message text, images and schemas.
    pub fn parse(bytes: &[u8]) -> Result<Self, RequestError> {
        let req: Request = serde_json::from_slice(bytes)?;
        if req.model.trim().is_empty() {
            return Err(invalid("model", "A model ID is required."));
        }
        if req.messages.is_empty() {
            return Err(invalid("messages", "At least one message is required."));
        }
        if req.n.is_some_and(|n| n != 1) {
            return Err(invalid("n", "Only one choice (n=1) is supported."));
        }
        if req
            .modalities
            .as_ref()
            .is_some_and(|m| m.iter().any(|v| v != "text"))
        {
            return Err(invalid("modalities", "Only text output is supported."));
        }
        if req.web_search_options.is_some() {
            return Err(invalid(
                "web_search_options",
                "Use the Responses web_search tool for hosted search.",
            ));
        }
        if req.logprobs == Some(true) {
            return Err(invalid(
                "logprobs",
                "Token log probabilities are unavailable.",
            ));
        }
        if req
            .stop
            .is_some_and(|s| !s.as_array().is_some_and(Vec::is_empty))
        {
            return Err(invalid("stop", "Custom stop sequences are unsupported."));
        }
        if req.functions.is_some() || req.function_call.is_some() {
            return Err(invalid(
                "functions",
                "Use tools and tool_choice for function calling.",
            ));
        }

        let mut input = Vec::with_capacity(req.messages.len());
        for message in req.messages {
            message.append_to(&mut input)?;
        }
        let mut tools = req
            .tools
            .unwrap_or_default()
            .into_iter()
            .map(Tool::into_spec)
            .collect::<Result<Vec<_>, _>>()?;
        let mut tool_choice = req.tool_choice;
        let policy = ToolPolicy::translate(&mut tool_choice, req.parallel_tool_calls, &mut tools)?;
        let request = CreateResponseRequest {
            model: Some(req.model),
            input: Some(ResponseInput::Items(input)),
            instructions: None,
            previous_response_id: None,
            tools,
            tool_choice,
            parallel_tool_calls: req.parallel_tool_calls,
            reasoning: req.reasoning_effort.map(|effort| ResponseReasoningConfig {
                effort: Some(effort),
                summary: None,
            }),
            text: req.response_format.map(text_format).transpose()?,
            include: Vec::new(),
            stream: req.stream,
            max_output_tokens: req.max_completion_tokens.map(NonZeroU64::get),
            temperature: req.temperature,
            top_p: req.top_p,
            store: Some(req.store.unwrap_or(false)),
            prompt_cache_key: req.prompt_cache_key,
            user: req.user,
            metadata: req.metadata,
        };
        Ok(Self {
            request,
            policy,
            include_usage: req
                .stream_options
                .and_then(|o| o.include_usage)
                .unwrap_or(false),
        })
    }
}

fn text_format(mut format: ResponseFormatTag) -> Result<ResponseTextFormatConfig, RequestError> {
    match format.format_type.as_ref() {
        "text" | "json_object" => {}
        "json_schema" => {
            let Some(Value::Object(options)) = format.options.remove("json_schema") else {
                return Err(invalid(
                    "response_format.json_schema",
                    "Expected a JSON schema object.",
                ));
            };
            if !options.contains_key("schema") {
                return Err(invalid(
                    "response_format.json_schema.schema",
                    "Missing schema.",
                ));
            }
            format.options = options;
        }
        _ => {
            return Err(invalid(
                "response_format",
                "Expected text, json_object or json_schema.",
            ));
        }
    }
    Ok(ResponseTextFormatConfig { format })
}

#[derive(Deserialize)]
struct Message {
    role: String,
    content: Option<ResponseMessageContent>,
    tool_calls: Option<Vec<Call>>,
    tool_call_id: Option<String>,
    function_call: Option<IgnoredAny>,
}

impl Message {
    fn append_to(self, input: &mut Vec<ResponseInputItem>) -> Result<(), RequestError> {
        let calls = self.tool_calls.unwrap_or_default();
        if self.function_call.is_some() || (!calls.is_empty() && self.role != "assistant") {
            return Err(invalid("messages", "Use tool_calls on assistant messages."));
        }
        let mut content = self.content;
        if let Some(ResponseMessageContent::Parts(parts)) = &mut content {
            if parts.is_empty() && calls.is_empty() {
                return Err(invalid(
                    "messages.content",
                    "Expected at least one content part.",
                ));
            }
            for part in parts {
                let kind = match part.part_type.as_str() {
                    "text" if part.text.is_some() => {
                        if self.role == "assistant" {
                            "output_text"
                        } else {
                            "input_text"
                        }
                    }
                    "image_url" if self.role == "user" && part.image_url.is_some() => "input_image",
                    _ => {
                        return Err(invalid(
                            "messages.content",
                            "Expected text or a user image_url with inline image data.",
                        ));
                    }
                };
                part.part_type = kind.to_owned();
            }
        }
        match self.role.as_str() {
            "tool" => {
                let id = self
                    .tool_call_id
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(|| {
                        invalid(
                            "messages.tool_call_id",
                            "A tool result requires a tool_call_id.",
                        )
                    })?;
                let output = match content {
                    Some(ResponseMessageContent::Text(text)) => text,
                    Some(ResponseMessageContent::Parts(parts)) => parts
                        .into_iter()
                        .filter_map(|p| p.text)
                        .reduce(|mut joined, text| {
                            joined.push('\n');
                            joined.push_str(&text);
                            joined
                        })
                        .unwrap_or_default(),
                    None => {
                        return Err(invalid(
                            "messages.content",
                            "A tool result requires content.",
                        ));
                    }
                };
                input.push(ResponseInputItem {
                    item_type: Some("function_call_output".into()),
                    call_id: Some(id),
                    output: Some(Value::String(output)),
                    ..Default::default()
                });
            }
            "user" | "system" | "developer" | "assistant" => {
                if content.is_some() {
                    input.push(ResponseInputItem {
                        role: Some(self.role),
                        content,
                        ..Default::default()
                    });
                } else if calls.is_empty() {
                    return Err(invalid(
                        "messages.content",
                        "Expected message content or assistant tool calls.",
                    ));
                }
                for call in calls {
                    input.push(call.into_item()?);
                }
            }
            _ => return Err(invalid("messages.role", "Unsupported message role.")),
        }
        Ok(())
    }
}
