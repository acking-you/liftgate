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
    /// The reply text, when the message is plain text (`message.type` empty or `"text"`).
    pub text: Option<String>,
}

/// A `tool-call` entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCallEntry {
    pub id: String,
    pub name: String,
    pub tool_call_id: Option<String>,
    pub args: Option<Value>,
}

impl TranscriptBody {
    /// Parses an entry body; only invalid JSON is an error.
    pub fn parse(body: &[u8]) -> Result<Self, serde_json::Error> {
        let value: Value = serde_json::from_slice(body)?;
        let str_of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        Ok(match value.get("kind").and_then(Value::as_str) {
            Some("send-message") => {
                let message = value.get("message");
                let message_type = message.and_then(|m| m.get("type")).and_then(Value::as_str);
                let text = matches!(message_type, None | Some("" | "text"))
                    .then(|| message.and_then(|m| str_of(m, "content")))
                    .flatten();
                Self::SendMessage(SendMessageEntry {
                    id: str_of(&value, "id").unwrap_or_default(),
                    streaming: value
                        .get("streaming")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    text,
                })
            }
            Some("tool-call") => Self::ToolCall(ToolCallEntry {
                id: str_of(&value, "id").unwrap_or_default(),
                name: str_of(&value, "name").unwrap_or_default(),
                tool_call_id: str_of(&value, "toolCallId"),
                args: value.get("args").cloned(),
            }),
            _ => Self::Other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_replies_and_tool_calls_and_tolerates_drift() {
        let reply = TranscriptBody::parse(
            br#"{"kind":"send-message","id":"e1","streaming":false,
                "message":{"type":"text","content":"hi"},"extra":{"x":1}}"#,
        )
        .expect("valid JSON");
        assert_eq!(
            reply,
            TranscriptBody::SendMessage(SendMessageEntry {
                id: "e1".into(),
                streaming: false,
                text: Some("hi".into()),
            })
        );
        let card = TranscriptBody::parse(
            br#"{"kind":"send-message","id":null,"message":{"type":"card","content":{"a":1}}}"#,
        )
        .expect("valid JSON");
        assert_eq!(
            card,
            TranscriptBody::SendMessage(SendMessageEntry::default())
        );
        let search = TranscriptBody::parse(
            br#"{"kind":"tool-call","id":"t","name":"web_search","args":{"query":"q"}}"#,
        )
        .expect("valid JSON");
        let TranscriptBody::ToolCall(call) = search else {
            panic!("expected a tool call");
        };
        assert_eq!(call.name, "web_search");
        assert_eq!(
            TranscriptBody::parse(br#"{"kind":"voice-call"}"#).expect("valid JSON"),
            TranscriptBody::Other
        );
    }
}
