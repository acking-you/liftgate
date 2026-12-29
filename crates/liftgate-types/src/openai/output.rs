use super::*;

// ============================================================================
// Outgoing OpenAI `/v1/responses` Wire Objects & SSE Payloads
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResponseObject {
    pub id: String,
    pub object: Cow<'static, str>,
    pub created_at: u64,
    pub status: Cow<'static, str>,
    pub error: Option<ResponseInlineError>,
    pub incomplete_details: Option<Value>,
    pub instructions: Option<String>,
    pub max_output_tokens: Option<u64>,
    pub model: String,
    pub output: Vec<ResponseOutputItem>,
    pub parallel_tool_calls: bool,
    pub previous_response_id: Option<String>,
    pub store: bool,
    pub temperature: f64,
    pub text: ResponseTextFormatConfig,
    pub tool_choice: Value,
    pub tools: Vec<ResponseToolSpec>,
    pub top_p: f64,
    pub truncation: Cow<'static, str>,
    pub usage: Option<ResponsesUsage>,
    pub metadata: BTreeMap<String, Value>,
    /// `Some(false)` tells Codex the turn is not over, so it samples again (compacting first
    /// when `usage` fills its context window). Absent on ordinary responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_turn: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResponseInlineError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ResponseTextFormatConfig {
    pub format: ResponseFormatTag,
}

impl Default for ResponseTextFormatConfig {
    fn default() -> Self {
        Self {
            format: ResponseFormatTag {
                format_type: Cow::Borrowed("text"),
                options: Default::default(),
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResponseFormatTag {
    #[serde(rename = "type")]
    pub format_type: Cow<'static, str>,
    #[serde(flatten)]
    pub options: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseOutputItem {
    ImageGenerationCall {
        id: String,
        status: String,
        result: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_format: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<String>,
    },
    Reasoning {
        id: String,
        summary: Vec<ReasoningSummaryPart>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
    },
    WebSearchCall {
        id: String,
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<WebSearchAction>,
    },
    Message {
        id: String,
        status: String,
        role: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
        content: Vec<OutputMessageContentPart>,
    },
    FunctionCall {
        id: String,
        status: String,
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        arguments: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_function_args: Option<Vec<String>>,
    },
    CustomToolCall {
        id: String,
        status: String,
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        input: String,
    },
    ToolSearchCall {
        id: String,
        status: String,
        call_id: String,
        execution: String,
        arguments: Value,
    },
    LocalShellCall {
        id: String,
        status: String,
        call_id: String,
        action: LocalShellAction,
    },
}

impl ResponseOutputItem {
    /// A finished message of the model.
    #[must_use]
    pub fn message(id: String, phase: Option<&str>, text: String, annotations: Vec<Value>) -> Self {
        Self::Message {
            id,
            status: "completed".to_owned(),
            role: "assistant".to_owned(),
            phase: phase.map(str::to_owned),
            content: vec![OutputMessageContentPart {
                part_type: "output_text".to_owned(),
                text,
                annotations,
            }],
        }
    }

    /// Codex treats an omitted list as an opaque message on these three native
    /// calls. Liftgate emits plaintext arguments, including on streamed items.
    #[must_use]
    pub fn function_call(
        id: String,
        status: &str,
        call_id: String,
        namespace: Option<String>,
        name: String,
        arguments: String,
    ) -> Self {
        let plaintext_message = namespace.as_deref() == Some("collaboration")
            && matches!(
                name.as_str(),
                "spawn_agent" | "send_message" | "followup_task"
            );
        Self::FunctionCall {
            id,
            status: status.to_owned(),
            call_id,
            namespace,
            name,
            arguments,
            encrypted_function_args: plaintext_message.then(Vec::new),
        }
    }

    /// The ID of an item that the model gets again when the client sends it back.
    #[must_use]
    pub fn replayed_id(&self) -> Option<&str> {
        match self {
            Self::Message { id, .. }
            | Self::FunctionCall { id, .. }
            | Self::CustomToolCall { id, .. }
            | Self::ToolSearchCall { id, .. }
            | Self::LocalShellCall { id, .. } => Some(id),
            Self::Reasoning { .. }
            | Self::WebSearchCall { .. }
            | Self::ImageGenerationCall { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalShellAction {
    #[serde(rename = "type")]
    pub action_type: String,
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReasoningSummaryPart {
    #[serde(rename = "type")]
    pub part_type: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebSearchSource {
    #[serde(rename = "type")]
    pub source_type: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebSearchAction {
    #[serde(rename = "type")]
    pub action_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<WebSearchSource>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutputMessageContentPart {
    #[serde(rename = "type")]
    pub part_type: String,
    pub text: String,
    pub annotations: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ResponsesUsage {
    pub input_tokens: u64,
    pub input_tokens_details: InputTokensDetails,
    pub output_tokens: u64,
    pub output_tokens_details: OutputTokensDetails,
    pub total_tokens: u64,
}

impl From<AcpUsage> for ResponsesUsage {
    fn from(u: AcpUsage) -> Self {
        // Antigravity reports cache tokens separately from uncached input, while
        // OpenAI includes them in input_tokens. Its output already includes thinking.
        let input_tokens = u
            .input_tokens
            .saturating_add(u.cached_read_tokens)
            .saturating_add(u.cached_write_tokens);
        // A response that consumed nothing can still report the context size.
        let total_tokens = match input_tokens.saturating_add(u.output_tokens) {
            0 => u.total_tokens,
            spent => spent,
        };
        Self {
            input_tokens,
            input_tokens_details: InputTokensDetails {
                cached_tokens: u.cached_read_tokens,
                cache_write_tokens: u.cached_write_tokens,
                cache_creation: u.cache_creation,
            },
            output_tokens: u.output_tokens,
            output_tokens_details: OutputTokensDetails {
                reasoning_tokens: u.thought_tokens.min(u.output_tokens),
            },
            total_tokens,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct InputTokensDetails {
    pub cached_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_tokens")]
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "crate::acp::CacheCreation::is_empty")]
    pub cache_creation: crate::acp::CacheCreation,
}

fn is_zero_tokens(count: &u64) -> bool {
    *count == 0
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct OutputTokensDetails {
    pub reasoning_tokens: u64,
}
