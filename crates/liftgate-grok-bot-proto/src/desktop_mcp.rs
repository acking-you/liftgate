//! The JSON of a desktop MCP request (`op_json`) and of liftgate's answer (`result_json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The one desktop MCP server liftgate serves: the harness's own tools.
pub const MCP_SERVER_ID: &str = "lg";

/// A request from the cloud bot, tagged by its `kind`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind")]
pub enum DesktopMcpOp {
    /// List the tools of the named servers.
    #[serde(rename = "load_and_list")]
    LoadAndList {
        #[serde(default)]
        servers: BTreeMap<String, Value>,
        #[serde(rename = "serverIdentifiers", default)]
        server_identifiers: Vec<String>,
    },
    #[serde(rename = "call_tool")]
    CallTool {
        #[serde(rename = "serverIdentifier")]
        server_identifier: String,
        /// The server's configuration, as given to `SetGrokBotAgentPlugins` or the message.
        #[serde(default)]
        server: Value,
        #[serde(rename = "toolName")]
        tool_name: String,
        #[serde(default)]
        args: Map<String, Value>,
        #[serde(rename = "toolCallId", default)]
        tool_call_id: Option<String>,
    },
    #[serde(rename = "read_resource")]
    ReadResource,
    #[serde(other)]
    Other,
}

/// The liftgate session a server configuration was written for (`args: ["--session", id]`).
#[must_use]
pub fn session_of(server: &Value) -> Option<&str> {
    if server.get("transport").and_then(Value::as_str) == Some("http") {
        return None;
    }
    let args = server.get("args")?.as_array()?;
    let at = args
        .iter()
        .position(|arg| arg.as_str() == Some("--session"))?;
    args.get(at.checked_add(1)?)?
        .as_str()
        .filter(|id| !id.trim().is_empty())
}

/// liftgate's answer, tagged by its `kind`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind")]
pub enum DesktopMcpResult {
    #[serde(rename = "listed")]
    Listed { servers: Vec<ListedServer> },
    #[serde(rename = "tool_success")]
    ToolSuccess {
        content: Vec<ContentBlock>,
        #[serde(rename = "isError", skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
    #[serde(rename = "tool_error")]
    ToolError { error: String },
    #[serde(rename = "resource_error")]
    ResourceError { error: String },
    #[serde(rename = "error")]
    Error { error: String },
}

impl DesktopMcpResult {
    /// A tool's text output.
    #[must_use]
    pub fn text(text: String, is_error: bool) -> Self {
        Self::ToolSuccess {
            content: vec![ContentBlock::Text { text }],
            is_error: is_error.then_some(true),
        }
    }

    /// The answer's text and whether it is an error.
    #[must_use]
    pub fn into_text(self) -> (String, bool) {
        match self {
            Self::ToolSuccess { content, is_error } => {
                let text = content
                    .into_iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text),
                        ContentBlock::Image { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (text, is_error.unwrap_or(false))
            }
            Self::Listed { .. } => (String::new(), false),
            Self::ToolError { error } | Self::ResourceError { error } | Self::Error { error } => {
                (error, true)
            }
        }
    }
}

/// One server in a [`DesktopMcpResult::Listed`] answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListedServer {
    #[serde(rename = "serverIdentifier")]
    pub server_identifier: String,
    pub status: ServerStatus,
    #[serde(rename = "statusDetail", skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    pub tools: Vec<ToolInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ServerStatus {
    #[serde(rename = "connected")]
    Connected,
    #[serde(rename = "error")]
    Error,
}

/// A tool as the bot sees it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ToolInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchemaJson")]
    pub input_schema_json: String,
}

/// A block of tool output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image {
        #[serde(rename = "dataBase64")]
        data_base64: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_requests_and_encodes_answers_like_the_desktop_app() {
        let op: DesktopMcpOp = serde_json::from_str(
            r#"{"kind":"call_tool","serverIdentifier":"lg","toolName":"read",
                "server":{"command":"liftgate","args":["--session","s1"]},
                "args":{"path":"a.rs"},"toolCallId":"call_1"}"#,
        )
        .expect("call_tool");
        let DesktopMcpOp::CallTool {
            server,
            args,
            tool_call_id,
            ..
        } = &op
        else {
            panic!("unexpected {op:?}");
        };
        assert_eq!(session_of(server), Some("s1"));
        assert_eq!(args.get("path"), Some(&Value::from("a.rs")));
        assert_eq!(tool_call_id.as_deref(), Some("call_1"));
        let other: DesktopMcpOp =
            serde_json::from_str(r#"{"kind":"elicit","x":1}"#).expect("unknown kind");
        assert_eq!(other, DesktopMcpOp::Other);

        let answer = serde_json::to_string(&DesktopMcpResult::text("ok".into(), true))
            .expect("serializable");
        assert_eq!(
            answer,
            r#"{"kind":"tool_success","content":[{"type":"text","text":"ok"}],"isError":true}"#
        );
    }
}
