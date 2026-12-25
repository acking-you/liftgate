use std::borrow::Cow;
use std::collections::BTreeMap;

/// The planner can supply a prompt, never a file path, provider or output count.
pub const HOSTED_IMAGE_TOOL: &str = "liftgate_hosted_image";

use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};

use crate::acp::{AcpUsage, AvailableModel};
use crate::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, CanonicalToolKind, CanonicalToolSpec,
    NormalizedTurnRequest, ProtocolDeveloperSlot, ProtocolDeveloperSlotKind, ReasoningEffort,
    detect_auxiliary_task, parse_base64_data_url,
};
use crate::error::ProtocolError;
use crate::session_key::{
    INTERNAL_CODEX_LOCAL_SHELL_TOOL, INTERNAL_CODEX_TOOL_SEARCH_TOOL,
    is_compaction_instructions_prompt, strip_billing_noise,
    wrap_developer_instructions_block_with_options,
};

/// Incoming `POST /v1/responses` request body.
#[derive(Debug, Deserialize)]
pub struct CreateResponseRequest {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub input: Option<ResponseInput>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub previous_response_id: Option<String>,
    #[serde(default)]
    pub tools: Vec<ResponseToolSpec>,
    #[serde(default)]
    pub tool_choice: Option<Value>,
    #[serde(default)]
    pub parallel_tool_calls: Option<bool>,
    #[serde(default)]
    pub reasoning: Option<ResponseReasoningConfig>,
    #[serde(default)]
    pub text: Option<ResponseTextFormatConfig>,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub top_p: Option<f64>,
    #[serde(default)]
    pub store: Option<bool>,
    #[serde(default)]
    pub prompt_cache_key: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub metadata: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub client_metadata: Option<CodexClientMetadata>,
}

/// Codex repeats the thread headers here. Ignore installation identifiers,
/// turn telemetry and other fields that have no place in a routing key.
#[derive(Debug, Default, Deserialize)]
pub struct CodexClientMetadata {
    pub thread_id: Option<String>,
    pub session_id: Option<String>,
    #[serde(rename = "x-openai-subagent")]
    pub subagent: Option<String>,
}

/// Extracts ordered, sanitized client session keys from a `/v1/responses` body across
/// Codex, OpenCode, Oh My Pi (`omp`), and generic OpenAI Responses SDK callers.
#[must_use]
pub fn extract_openai_body_session_keys(req: &CreateResponseRequest) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(meta) = &req.client_metadata {
        if let Some(thread) = &meta.thread_id {
            push_clean_session_key(&mut out, "sess:thread:", thread);
        }
        if meta.subagent.as_deref() == Some("collab_spawn") {
            return out;
        }
        if let Some(session) = &meta.session_id {
            push_clean_session_key(&mut out, "sess:id:", session);
        }
    }
    if let Some(meta) = &req.metadata {
        for (field, prefix) in [
            ("parent_thread_id", "sess:thread:"),
            ("thread_id", "sess:thread:"),
            ("session_id", "sess:id:"),
            ("conversation_id", "sess:id:"),
            ("opencode_session_id", "sess:id:"),
            ("omp_session_id", "sess:id:"),
        ] {
            if let Some(raw) = meta.get(field).and_then(Value::as_str) {
                push_clean_session_key(&mut out, prefix, raw);
            }
        }
        if let Some(uid_val) = meta.get("user_id") {
            push_user_id_session_key(&mut out, uid_val);
        }
    }
    if let Some(pck) = req.prompt_cache_key.as_deref().map(str::trim)
        && !pck.is_empty()
    {
        // Codex formats internal sub-requests as `<source>:<parent_thread_id>`; bind to the
        // parent thread first so title/memory/compaction sub-requests inherit the parent session.
        if let Some((_src, parent_id)) = pck.rsplit_once(':')
            && parent_id.len() >= 8
        {
            push_clean_session_key(&mut out, "sess:thread:", parent_id);
            push_clean_session_key(&mut out, "sess:pck:", parent_id);
        }
        push_clean_session_key(&mut out, "sess:pck:", pck);
    }
    if let Some(u) = req.user.as_deref()
        && let Some(sid) = extract_embedded_session_id_from_str(u)
    {
        push_clean_session_key(&mut out, "sess:id:", &sid);
    }
    out
}

/// Extracts an embedded session identifier from strings such as Claude Code's
/// `"user_<hash>_account_<uuid>_session_<uuid>"` or JSON `'{"session_id":"..."}'`.
#[must_use]
pub fn extract_embedded_session_id_from_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2_048 {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        for key in ["session_id", "sessionId", "conversation_id", "thread_id"] {
            if let Some(s) = map.get(key).and_then(Value::as_str) {
                let clean = s.trim();
                if !clean.is_empty() && clean.len() <= 256 {
                    return Some(clean.to_owned());
                }
            }
        }
    }
    for marker in ["_session_", ":session:", "session=", "session:"] {
        if let Some((_prefix, rest)) = trimmed.rsplit_once(marker) {
            let candidate = rest
                .split(['&', ';', ',', ' ', '\t', '\n'])
                .next()
                .unwrap_or("")
                .trim();
            if candidate.len() >= 6 && candidate.len() <= 256 {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

pub(crate) fn push_user_id_session_key(out: &mut Vec<String>, uid_val: &Value) {
    match uid_val {
        Value::String(s) => {
            if let Some(sid) = extract_embedded_session_id_from_str(s) {
                push_clean_session_key(out, "sess:id:", &sid);
            }
        }
        Value::Object(map) => {
            for key in ["session_id", "sessionId", "conversation_id", "thread_id"] {
                if let Some(s) = map.get(key).and_then(Value::as_str) {
                    push_clean_session_key(out, "sess:id:", s);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn push_clean_session_key(out: &mut Vec<String>, prefix: &str, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.len() < 4 || trimmed.len() > 256 {
        return;
    }
    if trimmed.chars().any(char::is_control) {
        return;
    }
    let key = format!("{prefix}{trimmed}");
    if !out.contains(&key) {
        out.push(key);
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ResponseInput {
    Text(String),
    Items(Vec<ResponseInputItem>),
}

/// Flexible input item supporting OpenAI Responses API message items, function calls,
/// custom tool calls (`apply_patch`, Code Mode `exec`), `tool_search_call` / `tool_search_output`,
/// `additional_tools`, `configuration_update`, Codex `local_shell_call` / `apply_patch_call`,
/// tool outputs, references to earlier output items, and echoed reasoning/compaction items.
#[derive(Debug, Default, Deserialize)]
pub struct ResponseInputItem {
    #[serde(rename = "type", default)]
    pub item_type: Option<String>,
    /// Only a reference needs it. Clients may send IDs of their own that are no strings.
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub recipient: Option<String>,
    #[serde(default)]
    pub content: Option<ResponseMessageContent>,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<Value>,
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub execution: Option<String>,
    #[serde(default)]
    pub tools: Vec<Value>,
    #[serde(default)]
    pub reasoning: Option<ResponseReasoningConfig>,
    #[serde(default)]
    pub action: Option<Value>,
    #[serde(default)]
    pub output: Option<Value>,
}

impl ResponseInputItem {
    /// The ID of the earlier answer or tool call that this item only refers to. The model does not
    /// get thoughts, searches and pictures again, so a reference to one of these does not count.
    #[must_use]
    pub fn reference(&self) -> Option<&str> {
        let refers = match self.item_type.as_deref() {
            Some(kind) => kind == "item_reference",
            None => self.role.is_none() && self.content.is_none(),
        };
        let replayed = |id: &&str| {
            !["rs_", "ws_", "ig_"]
                .iter()
                .any(|kind| id.starts_with(kind))
        };
        let id = self.id.as_ref().filter(|_| refers)?;
        id.as_str().filter(replayed)
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ResponseMessageContent {
    Text(String),
    Parts(Vec<ResponseContentPart>),
}

#[derive(Debug, Deserialize)]
pub struct ResponseContentPart {
    #[serde(rename = "type", default)]
    pub part_type: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub image_url: Option<ImageUrlField>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ImageUrlField {
    Direct(String),
    Object { url: String },
}

impl ImageUrlField {
    #[must_use]
    pub fn as_url(&self) -> &str {
        match self {
            Self::Direct(s) => s,
            Self::Object { url } => url,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResponseReasoningConfig {
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

fn response_format_directive(text_cfg: Option<&ResponseTextFormatConfig>) -> Option<String> {
    let fmt = &text_cfg?.format;
    match fmt.format_type.as_ref() {
        "json_schema" => {
            let schema = fmt.options.get("schema")?;
            let schema_json = serde_json::to_string(schema).ok()?;
            Some(format!(
                "For this response only, respond with raw valid JSON (no markdown code fences or prose) conforming strictly to this JSON schema:\n{schema_json}"
            ))
        }
        "json_object" => Some(
            "For this response only, respond with a raw valid JSON object (no markdown code fences or prose)."
                .to_owned(),
        ),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ResponseToolSpec {
    #[serde(rename = "type")]
    pub tool_type: String,
    /// Validated on the image path only. Do not retain arbitrary extension
    /// fields (including possible credentials) on unrelated tool types.
    #[serde(flatten, default, skip_deserializing)]
    pub image_options: Option<Box<serde_json::Map<String, Value>>>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub parameters: Option<Box<RawValue>>,
    #[serde(default)]
    pub format: Option<Box<RawValue>>,
    #[serde(default)]
    pub function: Option<NestedFunctionDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer_loading: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ResponseToolSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_web_access: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<WebSearchToolFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_domains: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct WebSearchToolFilters {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_domains: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NestedFunctionDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub parameters: Option<Box<RawValue>>,
}

#[cfg(test)]
mod tests;

mod normalize;
pub use normalize::*;

mod input_tools;
pub use input_tools::*;

mod output;
pub use output::*;

mod catalog;
pub use catalog::*;
