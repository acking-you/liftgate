//! Serde types and parsers for Grok Bot's `desktop_mcp_op` (`load_and_list`, `call_tool`,
//! `read_resource`) and `desktop_mcp_result` (`listed`, `tool_success`, `tool_error`,
//! `resource_success`, `resource_error`, `error`) reverse tool-bridge protocol.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use serde_json::{Map, Value};
use thiserror::Error;

/// Maximum desktop MCP servers per `load_and_list` / `listed` payload (`Og = 16` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_SERVERS: usize = 16;
/// Maximum tools returned per server in `listed` (`kg = 256` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_TOOLS_PER_SERVER: usize = 256;
/// Maximum tool or server identifier length (`$y = 255` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_IDENTIFIER_BYTES: usize = 255;
/// Maximum tool description length (`UQ = 32768` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_TOOL_DESCRIPTION_BYTES: usize = 32_768;
/// Maximum serialized `inputSchemaJson` length (`GQ = 262144` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_INPUT_SCHEMA_JSON_BYTES: usize = 262_144;
/// Maximum `statusDetail` string length (`vg = 4096` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_STATUS_DETAIL_BYTES: usize = 4_096;
/// Maximum `tool_error` / `resource_error` / `error` message length (`Bp = 16384` in `Grok Bot.app`).
pub const MAX_DESKTOP_MCP_ERROR_BYTES: usize = 16_384;

/// Default virtual `mcp_config_json` passed in `SendGrokBotUserMessageRequest` to route cloud tool
/// calls back into Liftgate's in-memory `desktop_mcp_op` handler (`lg` server identifier).
pub const DEFAULT_VIRTUAL_MCP_SERVER_ID: &str = "lg";
pub const DEFAULT_VIRTUAL_MCP_CONFIG_JSON: &str = r#"{"mcpServers":{"lg":{"command":"liftgate"}}}"#;

/// Typed error returned when parsing or serializing Desktop MCP JSON payloads.
#[derive(Debug, Error)]
pub enum DesktopMcpWireError {
    #[error("invalid desktop MCP JSON payload")]
    InvalidJson {
        #[from]
        source: serde_json::Error,
    },
}

impl DesktopMcpWireError {
    /// Exhaustive retry classifier matching every variant with no `_` wildcard arm.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::InvalidJson { .. } => false,
        }
    }
}

/// HTTP transport mode for localhost HTTP desktop MCP connectors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopMcpHttpMode {
    #[default]
    #[serde(rename = "http")]
    Http,
    #[serde(rename = "sse")]
    Sse,
    #[serde(other)]
    Unknown,
}

/// Stdio MCP server definition sent by `Grok Bot` (`transport` omitted or `"stdio"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DesktopMcpStdioServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(
        rename = "startupTimeoutSec",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub startup_timeout_sec: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// HTTP/SSE localhost MCP server definition sent by `Grok Bot` (`transport == "http"`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DesktopMcpHttpServerConfig {
    pub url: String,
    #[serde(rename = "httpMode", default, skip_serializing_if = "Option::is_none")]
    pub http_mode: Option<DesktopMcpHttpMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(
        rename = "startupTimeoutSec",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub startup_timeout_sec: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Desktop MCP server configuration (`stdio` when `transport` is omitted or `"stdio"`, `http` when `"http"`).
#[derive(Clone, Debug, PartialEq)]
pub enum DesktopMcpServerConfig {
    Stdio(DesktopMcpStdioServerConfig),
    Http(DesktopMcpHttpServerConfig),
}

impl Serialize for DesktopMcpServerConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Stdio(cfg) => cfg.serialize(serializer),
            Self::Http(cfg) => {
                let mut val = serde_json::to_value(cfg).map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = val {
                    m.insert("transport".to_owned(), Value::String("http".to_owned()));
                }
                val.serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for DesktopMcpServerConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(deserializer)?;
        let is_http = val
            .as_object()
            .and_then(|m| m.get("transport"))
            .and_then(Value::as_str)
            == Some("http");
        if is_http {
            serde_json::from_value(val)
                .map(Self::Http)
                .map_err(D::Error::custom)
        } else {
            serde_json::from_value(val)
                .map(Self::Stdio)
                .map_err(D::Error::custom)
        }
    }
}

/// Inbound `GrokBotUserComputerDesktopMcpOp.op_json` request from cloud Grok Bot runtime.
#[derive(Clone, Debug, PartialEq)]
pub enum DesktopMcpOp {
    LoadAndList {
        servers: BTreeMap<String, DesktopMcpServerConfig>,
        server_identifiers: Vec<String>,
        reconcile: Option<bool>,
    },
    CallTool {
        server_identifier: String,
        server: DesktopMcpServerConfig,
        tool_name: String,
        args: Map<String, Value>,
        tool_call_id: Option<String>,
    },
    ReadResource {
        server_identifier: String,
        server: DesktopMcpServerConfig,
        uri: String,
    },
    Unknown {
        kind: String,
        extra: Map<String, Value>,
    },
}

#[derive(Serialize, Deserialize)]
struct RawLoadAndListOp {
    #[serde(default)]
    servers: BTreeMap<String, DesktopMcpServerConfig>,
    #[serde(rename = "serverIdentifiers", default)]
    server_identifiers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reconcile: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct RawCallToolOp {
    #[serde(rename = "serverIdentifier")]
    server_identifier: String,
    server: DesktopMcpServerConfig,
    #[serde(rename = "toolName")]
    tool_name: String,
    #[serde(default)]
    args: Map<String, Value>,
    #[serde(
        rename = "toolCallId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    tool_call_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RawReadResourceOp {
    #[serde(rename = "serverIdentifier")]
    server_identifier: String,
    server: DesktopMcpServerConfig,
    uri: String,
}

impl Serialize for DesktopMcpOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let val = match self {
            Self::LoadAndList {
                servers,
                server_identifiers,
                reconcile,
            } => {
                let mut v = serde_json::to_value(RawLoadAndListOp {
                    servers: servers.clone(),
                    server_identifiers: server_identifiers.clone(),
                    reconcile: *reconcile,
                })
                .map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("load_and_list".to_owned()));
                }
                v
            }
            Self::CallTool {
                server_identifier,
                server,
                tool_name,
                args,
                tool_call_id,
            } => {
                let mut v = serde_json::to_value(RawCallToolOp {
                    server_identifier: server_identifier.clone(),
                    server: server.clone(),
                    tool_name: tool_name.clone(),
                    args: args.clone(),
                    tool_call_id: tool_call_id.clone(),
                })
                .map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("call_tool".to_owned()));
                }
                v
            }
            Self::ReadResource {
                server_identifier,
                server,
                uri,
            } => {
                let mut v = serde_json::to_value(RawReadResourceOp {
                    server_identifier: server_identifier.clone(),
                    server: server.clone(),
                    uri: uri.clone(),
                })
                .map_err(serde::ser::Error::custom)?;
                if let Value::Object(ref mut m) = v {
                    m.insert("kind".to_owned(), Value::String("read_resource".to_owned()));
                }
                v
            }
            Self::Unknown { kind, extra } => {
                let mut m = extra.clone();
                m.insert("kind".to_owned(), Value::String(kind.clone()));
                Value::Object(m)
            }
        };
        val.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DesktopMcpOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map = Map::<String, Value>::deserialize(deserializer)?;
        let kind = match map.remove("kind") {
            Some(Value::String(s)) => s,
            Some(_) => return Err(D::Error::custom("desktop_mcp_op `kind` must be a string")),
            None => return Err(D::Error::missing_field("kind")),
        };
        match kind.as_str() {
            "load_and_list" => {
                let raw: RawLoadAndListOp =
                    serde_json::from_value(Value::Object(map)).map_err(D::Error::custom)?;
                Ok(Self::LoadAndList {
                    servers: raw.servers,
                    server_identifiers: raw.server_identifiers,
                    reconcile: raw.reconcile,
                })
            }
            "call_tool" => {
                let raw: RawCallToolOp =
                    serde_json::from_value(Value::Object(map)).map_err(D::Error::custom)?;
                Ok(Self::CallTool {
                    server_identifier: raw.server_identifier,
                    server: raw.server,
                    tool_name: raw.tool_name,
                    args: raw.args,
                    tool_call_id: raw.tool_call_id,
                })
            }
            "read_resource" => {
                let raw: RawReadResourceOp =
                    serde_json::from_value(Value::Object(map)).map_err(D::Error::custom)?;
                Ok(Self::ReadResource {
                    server_identifier: raw.server_identifier,
                    server: raw.server,
                    uri: raw.uri,
                })
            }
            _ => Ok(Self::Unknown { kind, extra: map }),
        }
    }
}

/// Single tool descriptor returned inside [`DesktopMcpListedServer`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopMcpToolInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        rename = "inputSchemaJson",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub input_schema_json: Option<String>,
    #[serde(
        rename = "readOnlyHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub read_only_hint: Option<bool>,
    #[serde(
        rename = "destructiveHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub destructive_hint: Option<bool>,
    #[serde(
        rename = "idempotentHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub idempotent_hint: Option<bool>,
    #[serde(
        rename = "openWorldHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub open_world_hint: Option<bool>,
}

/// Connection status reported for a listed Desktop MCP server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopMcpServerStatus {
    #[default]
    #[serde(rename = "connected")]
    Connected,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "loading")]
    Loading,
    #[serde(other)]
    Unknown,
}

/// Per-server tool inventory entry returned inside [`DesktopMcpResult::Listed`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopMcpListedServer {
    #[serde(rename = "serverIdentifier")]
    pub server_identifier: String,
    pub status: DesktopMcpServerStatus,
    #[serde(
        rename = "statusDetail",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub status_detail: Option<String>,
    #[serde(default)]
    pub tools: Vec<DesktopMcpToolInfo>,
}

/// Tool output content block inside [`DesktopMcpResult::ToolSuccess`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DesktopMcpContentBlock {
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

/// Outbound `GrokBotUserComputerDesktopMcpResult.result_json` payload sent via
/// `SubmitGrokBotUserComputerResponses`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum DesktopMcpResult {
    #[serde(rename = "listed")]
    Listed {
        servers: Vec<DesktopMcpListedServer>,
    },
    #[serde(rename = "tool_success")]
    ToolSuccess {
        content: Vec<DesktopMcpContentBlock>,
        #[serde(rename = "isError", default, skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
        #[serde(
            rename = "structuredContent",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        structured_content: Option<Value>,
    },
    #[serde(rename = "tool_error")]
    ToolError { error: String },
    #[serde(rename = "resource_success")]
    ResourceSuccess {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
    },
    #[serde(rename = "resource_error")]
    ResourceError { error: String },
    #[serde(rename = "error")]
    Error { error: String },
}

/// Parses `GrokBotUserComputerDesktopMcpOp.op_json` into a typed [`DesktopMcpOp`].
pub fn parse_desktop_mcp_op(op_json: &str) -> Result<DesktopMcpOp, DesktopMcpWireError> {
    serde_json::from_str(op_json).map_err(DesktopMcpWireError::from)
}

/// Serializes a [`DesktopMcpResult`] into the `result_json` string expected by
/// `GrokBotUserComputerDesktopMcpResult`.
pub fn encode_desktop_mcp_result(result: &DesktopMcpResult) -> Result<String, DesktopMcpWireError> {
    serde_json::to_string(result).map_err(DesktopMcpWireError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_mcp_ops_and_results_roundtrip_matching_sand_zod_schema() {
        let load_json = r#"{
            "kind": "load_and_list",
            "servers": {
                "lg": { "command": "liftgate", "args": ["--mcp"] },
                "local_http": { "transport": "http", "url": "http://127.0.0.1:9000/mcp", "httpMode": "http" }
            },
            "serverIdentifiers": ["lg"],
            "reconcile": true
        }"#;
        let op = parse_desktop_mcp_op(load_json).expect("parse load_and_list");
        match &op {
            DesktopMcpOp::LoadAndList {
                servers,
                server_identifiers,
                reconcile,
            } => {
                assert_eq!(servers.len(), 2);
                assert!(matches!(
                    servers.get("lg"),
                    Some(DesktopMcpServerConfig::Stdio(s)) if s.command == "liftgate"
                ));
                assert!(matches!(
                    servers.get("local_http"),
                    Some(DesktopMcpServerConfig::Http(h)) if h.url == "http://127.0.0.1:9000/mcp"
                ));
                assert_eq!(server_identifiers, &["lg".to_owned()]);
                assert_eq!(*reconcile, Some(true));
            }
            other => panic!("unexpected op: {other:?}"),
        }

        let call_json = r#"{
            "kind": "call_tool",
            "serverIdentifier": "lg",
            "server": { "command": "liftgate" },
            "toolName": "bash",
            "args": { "command": "cargo test" },
            "toolCallId": "call_99"
        }"#;
        let call_op = parse_desktop_mcp_op(call_json).expect("parse call_tool");
        assert!(matches!(
            call_op,
            DesktopMcpOp::CallTool {
                ref server_identifier,
                ref tool_name,
                ref tool_call_id,
                ..
            } if server_identifier == "lg" && tool_name == "bash" && tool_call_id.as_deref() == Some("call_99")
        ));

        let read_json = r#"{
            "kind": "read_resource",
            "serverIdentifier": "lg",
            "server": { "command": "liftgate" },
            "uri": "liftgate://routes"
        }"#;
        let read_op = parse_desktop_mcp_op(read_json).expect("parse read_resource");
        assert!(matches!(
            read_op,
            DesktopMcpOp::ReadResource { ref uri, .. } if uri == "liftgate://routes"
        ));

        // Verify all 6 DesktopMcpResult variants serialize with exact camelCase keys.
        let listed = DesktopMcpResult::Listed {
            servers: vec![DesktopMcpListedServer {
                server_identifier: "lg".to_owned(),
                status: DesktopMcpServerStatus::Connected,
                status_detail: None,
                tools: vec![DesktopMcpToolInfo {
                    name: "bash".to_owned(),
                    description: Some("Run command".to_owned()),
                    input_schema_json: Some(r#"{"type":"object"}"#.to_owned()),
                    read_only_hint: Some(false),
                    destructive_hint: None,
                    idempotent_hint: None,
                    open_world_hint: None,
                }],
            }],
        };
        let listed_json = encode_desktop_mcp_result(&listed).expect("encode listed");
        assert!(listed_json.contains(r#""kind":"listed""#));
        assert!(listed_json.contains(r#""serverIdentifier":"lg""#));
        assert!(listed_json.contains(r#""inputSchemaJson":"{\"type\":\"object\"}""#));
        assert_eq!(
            serde_json::from_str::<DesktopMcpResult>(&listed_json).expect("roundtrip listed"),
            listed
        );

        let tool_ok = DesktopMcpResult::ToolSuccess {
            content: vec![
                DesktopMcpContentBlock::Text {
                    text: "ok".to_owned(),
                },
                DesktopMcpContentBlock::Image {
                    data_base64: "AAEC".to_owned(),
                    mime_type: "image/png".to_owned(),
                },
            ],
            is_error: Some(false),
            structured_content: None,
        };
        let tool_ok_json = encode_desktop_mcp_result(&tool_ok).expect("encode tool_success");
        assert!(tool_ok_json.contains(r#""kind":"tool_success""#));
        assert!(tool_ok_json.contains(r#""dataBase64":"AAEC""#));
        assert!(tool_ok_json.contains(r#""mimeType":"image/png""#));

        for res in [
            DesktopMcpResult::ToolError {
                error: "boom".to_owned(),
            },
            DesktopMcpResult::ResourceSuccess {
                text: Some("doc".to_owned()),
                mime_type: Some("text/plain".to_owned()),
            },
            DesktopMcpResult::ResourceError {
                error: "not found".to_owned(),
            },
            DesktopMcpResult::Error {
                error: "host error".to_owned(),
            },
        ] {
            let s = encode_desktop_mcp_result(&res).expect("encode");
            let back: DesktopMcpResult = serde_json::from_str(&s).expect("decode");
            assert_eq!(back, res);
        }
    }
}
