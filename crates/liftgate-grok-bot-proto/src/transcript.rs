//! Serde types and forward-compatible parsers for `GrokBotTranscriptEntry` UTF-8 JSON bodies
//! (`send-message`, `message`, `tool-call`, `event`, `notice`).

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use serde_json::{Map, Value};
use thiserror::Error;

/// Typed error returned when decoding a `GrokBotTranscriptEntry` JSON body.
#[derive(Debug, Error)]
pub enum TranscriptParseError {
    #[error("transcript entry {seq} omitted inline body (blob_hash={blob_hash:?})")]
    BodyOmitted { seq: u64, blob_hash: Option<String> },

    #[error("invalid transcript entry JSON")]
    InvalidJson {
        #[from]
        source: serde_json::Error,
    },
}

impl TranscriptParseError {
    /// Exhaustive retry classifier matching every variant with no `_` wildcard arm.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::BodyOmitted { .. } | Self::InvalidJson { .. } => false,
        }
    }
}

/// Inner payload of a `kind: "send-message"` transcript entry (`message` object).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptSendMessagePayload {
    #[serde(rename = "type", default)]
    pub message_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Assistant output row (`kind: "send-message"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptSendMessageEntry {
    #[serde(default)]
    pub id: String,
    #[serde(
        rename = "timestampMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub streaming: bool,
    #[serde(rename = "turnId", default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(rename = "replyToId", default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub message: TranscriptSendMessagePayload,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// User or inter-agent message row (`kind: "message"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptMessageEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default)]
    pub content: String,
    #[serde(rename = "richText", default, skip_serializing_if = "Option::is_none")]
    pub rich_text: Option<String>,
    #[serde(
        rename = "timestampMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(
        rename = "isStreaming",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_streaming: bool,
    #[serde(
        rename = "clientNonce",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub client_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed: Option<Value>,
    #[serde(rename = "fromAgent", default, skip_serializing_if = "Option::is_none")]
    pub from_agent: Option<Value>,
    #[serde(rename = "toAgent", default, skip_serializing_if = "Option::is_none")]
    pub to_agent: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Cloud/MCP tool-call row (`kind: "tool-call"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptToolCallEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(
        rename = "toolCallId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(
        rename = "timestampMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Inner payload of a `kind: "event"` transcript entry (`event` object).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptEventPayload {
    #[serde(rename = "type", default)]
    pub event_type: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Structured lifecycle event row (`kind: "event"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptEventEntry {
    #[serde(default)]
    pub id: String,
    #[serde(
        rename = "timestampMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default)]
    pub event: TranscriptEventPayload,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// System/agent notice row (`kind: "notice"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptNoticeEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(
        rename = "timestampMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Catch-all variant preserving unknown or auxiliary transcript row kinds
/// (`user-attachment`, `mcp-app`, `voice-call`, `feedback`, `labeler-question`, or future kinds).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptOtherEntry {
    #[serde(default)]
    pub id: String,
    pub kind: String,
    #[serde(
        rename = "timestampMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Parsed JSON body of a `GrokBotTranscriptEntry`.
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptEntryBody {
    SendMessage(TranscriptSendMessageEntry),
    Message(TranscriptMessageEntry),
    ToolCall(TranscriptToolCallEntry),
    Event(TranscriptEventEntry),
    Notice(TranscriptNoticeEntry),
    Other(TranscriptOtherEntry),
}

impl TranscriptEntryBody {
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::SendMessage(e) => &e.id,
            Self::Message(e) => &e.id,
            Self::ToolCall(e) => &e.id,
            Self::Event(e) => &e.id,
            Self::Notice(e) => &e.id,
            Self::Other(e) => &e.id,
        }
    }

    #[must_use]
    pub fn kind(&self) -> &str {
        match self {
            Self::SendMessage(_) => "send-message",
            Self::Message(_) => "message",
            Self::ToolCall(_) => "tool-call",
            Self::Event(_) => "event",
            Self::Notice(_) => "notice",
            Self::Other(e) => &e.kind,
        }
    }

    /// Returns the assistant plain-text payload if this row is a `send-message` with `message.type == "text"`.
    #[must_use]
    pub fn assistant_text(&self) -> Option<&str> {
        match self {
            Self::SendMessage(entry) if entry.message.message_type == "text" => {
                entry.message.content.as_deref()
            }
            _ => None,
        }
    }

    /// Returns `true` if this row represents an in-progress streaming entry.
    #[must_use]
    pub const fn is_streaming(&self) -> bool {
        match self {
            Self::SendMessage(entry) => entry.streaming,
            Self::Message(entry) => entry.is_streaming,
            Self::ToolCall(_) | Self::Event(_) | Self::Notice(_) | Self::Other(_) => false,
        }
    }
}

impl Serialize for TranscriptEntryBody {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut obj = match self {
            Self::SendMessage(e) => {
                let mut v = serde_json::to_value(e).map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("send-message".to_owned()));
                }
                v
            }
            Self::Message(e) => {
                let mut v = serde_json::to_value(e).map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("message".to_owned()));
                }
                v
            }
            Self::ToolCall(e) => {
                let mut v = serde_json::to_value(e).map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("tool-call".to_owned()));
                }
                v
            }
            Self::Event(e) => {
                let mut v = serde_json::to_value(e).map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("event".to_owned()));
                }
                v
            }
            Self::Notice(e) => {
                let mut v = serde_json::to_value(e).map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("notice".to_owned()));
                }
                v
            }
            Self::Other(e) => serde_json::to_value(e).map_err(serde::ser::Error::custom)?,
        };
        let _ = &mut obj;
        obj.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TranscriptEntryBody {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map = Map::<String, Value>::deserialize(deserializer)?;
        let kind = match map.remove("kind") {
            Some(Value::String(s)) => s,
            Some(_) => return Err(D::Error::custom("transcript entry `kind` must be a string")),
            None => return Err(D::Error::missing_field("kind")),
        };
        let val = Value::Object(map);
        match kind.as_str() {
            "send-message" => serde_json::from_value(val)
                .map(Self::SendMessage)
                .map_err(D::Error::custom),
            "message" => serde_json::from_value(val)
                .map(Self::Message)
                .map_err(D::Error::custom),
            "tool-call" => serde_json::from_value(val)
                .map(Self::ToolCall)
                .map_err(D::Error::custom),
            "event" => serde_json::from_value(val)
                .map(Self::Event)
                .map_err(D::Error::custom),
            "notice" => serde_json::from_value(val)
                .map(Self::Notice)
                .map_err(D::Error::custom),
            _ => {
                let Value::Object(mut rest) = val else {
                    return Err(D::Error::custom("expected JSON object"));
                };
                rest.insert("kind".to_owned(), Value::String(kind));
                serde_json::from_value(Value::Object(rest))
                    .map(Self::Other)
                    .map_err(D::Error::custom)
            }
        }
    }
}

/// Parses raw UTF-8 JSON bytes from `GrokBotTranscriptEntry.body` into a [`TranscriptEntryBody`].
pub fn parse_transcript_entry_body(
    bytes: &[u8],
) -> Result<TranscriptEntryBody, TranscriptParseError> {
    serde_json::from_slice(bytes).map_err(TranscriptParseError::from)
}

/// Parses a UTF-8 JSON string into a [`TranscriptEntryBody`].
pub fn parse_transcript_entry_str(raw: &str) -> Result<TranscriptEntryBody, TranscriptParseError> {
    serde_json::from_str(raw).map_err(TranscriptParseError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_five_transcript_entry_kinds_and_preserves_unknown_kinds() {
        let send_msg = parse_transcript_entry_str(
            r#"{"id":"e1","kind":"send-message","streaming":false,"timestampMs":1700000000,"message":{"type":"text","content":"Hello from Grok Bot!","cards":[]}}"#,
        )
        .expect("send-message");
        assert_eq!(send_msg.id(), "e1");
        assert_eq!(send_msg.kind(), "send-message");
        assert!(!send_msg.is_streaming());
        assert_eq!(send_msg.assistant_text(), Some("Hello from Grok Bot!"));

        let user_msg = parse_transcript_entry_str(
            r#"{"id":"m1","kind":"message","role":"user","content":"Run cargo test","clientNonce":"nonce-1","isStreaming":false}"#,
        )
        .expect("message");
        assert!(matches!(
            &user_msg,
            TranscriptEntryBody::Message(m) if m.content == "Run cargo test" && m.client_nonce.as_deref() == Some("nonce-1")
        ));

        let tool_call = parse_transcript_entry_str(
            r#"{"id":"tc1","kind":"tool-call","name":"lg__bash","status":"pending","args":{"cmd":"ls"}}"#,
        )
        .expect("tool-call");
        assert!(matches!(
            &tool_call,
            TranscriptEntryBody::ToolCall(tc) if tc.name == "lg__bash" && tc.status.as_deref() == Some("pending")
        ));

        let event = parse_transcript_entry_str(
            r#"{"id":"ev1","kind":"event","event":{"type":"mcp-call","server":"lg"}}"#,
        )
        .expect("event");
        assert!(matches!(
            &event,
            TranscriptEntryBody::Event(ev) if ev.event.event_type == "mcp-call"
        ));

        let notice = parse_transcript_entry_str(
            r#"{"id":"n1","kind":"notice","text":"A background task was stopped "}"#,
        )
        .expect("notice");
        assert!(matches!(
            &notice,
            TranscriptEntryBody::Notice(n) if n.text.starts_with("A background task was stopped")
        ));

        let unknown =
            parse_transcript_entry_str(r#"{"id":"u1","kind":"future-widget-v2","foo":"bar"}"#)
                .expect("future unknown kind must not fail stream");
        assert_eq!(unknown.kind(), "future-widget-v2");
        assert_eq!(unknown.id(), "u1");
    }
}
