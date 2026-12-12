//! The JSON body of a transcript entry. Only the kinds and fields liftgate acts on are read,
//! and leniently: a field of an unexpected type reads as absent instead of failing the row.

use serde_json::Value;

/// A transcript entry body.
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptBody {
    /// Assistant output (`kind: "send-message"`).
    SendMessage(SendMessageEntry),
    /// A tool the bot ran in the cloud, such as a web search (`kind: "tool-call"`).
    ToolCall(ToolCallEntry),
    /// User messages, events, notices and kinds added later.
    Other,
}

/// A `send-message` entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendMessageEntry {
    pub id: String,
    /// `true` while the reply is still being written.
    pub streaming: bool,
    /// Text or markdown sent as the reply. Other message types remain opaque.
    pub text: Option<String>,
}

/// A `tool-call` entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCallEntry {
    pub id: String,
    pub name: String,
    pub tool_call_id: Option<String>,
    pub args: Option<Value>,
    pub status: Option<String>,
    pub failed: bool,
    pub output: Option<Value>,
}

impl TranscriptBody {
    /// Parses an entry body; only invalid JSON is an error.
    pub fn parse(body: &[u8]) -> Result<Self, serde_json::Error> {
        let mut value: Value = serde_json::from_slice(body)?;
        let str_of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        Ok(match value.get("kind").and_then(Value::as_str) {
            Some("send-message") => {
                let message = value.get("message");
                let message_type = message.and_then(|m| m.get("type")).and_then(Value::as_str);
                let text = message
                    .filter(|_| matches!(message_type, None | Some("" | "text" | "markdown")))
                    .and_then(|m| str_of(m, "content").or_else(|| str_of(m, "text")));
                Self::SendMessage(SendMessageEntry {
                    id: str_of(&value, "id").unwrap_or_default(),
                    streaming: value
                        .get("streaming")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    text,
                })
            }
            Some("tool-call") => {
                let error = value
                    .get_mut("error")
                    .filter(|v| !v.is_null() && v.as_bool() != Some(false))
                    .map(Value::take);
                Self::ToolCall(ToolCallEntry {
                    id: str_of(&value, "id").unwrap_or_default(),
                    name: str_of(&value, "name").unwrap_or_default(),
                    tool_call_id: str_of(&value, "toolCallId"),
                    args: value.get_mut("args").map(Value::take),
                    status: str_of(&value, "status"),
                    failed: error.is_some()
                        || value.get("isError").and_then(Value::as_bool) == Some(true),
                    output: error.or_else(|| {
                        ["result", "output"].into_iter().find_map(|key| {
                            value.get_mut(key).filter(|v| !v.is_null()).map(Value::take)
                        })
                    }),
                })
            }
            _ => Self::Other,
        })
    }
}
