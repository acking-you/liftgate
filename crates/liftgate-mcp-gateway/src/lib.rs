//! Liftgate's MCP server logic (Streamable HTTP, JSON answers). A JSON-RPC message goes in; out
//! comes the reply, nothing (a notification), or the API call a tool makes — which the gateway
//! runs through its own router and hands back to [`ApiCall::finish`]. Tools and resources are
//! generated from the operation registry. No async runtime, HTTP or I/O.

use liftgate_api_catalog::{
    Body, Kind, Location, Method, Operation, ParamType, operations, topic, topics,
};
use serde::{
    Deserializer as _,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use serde_json::{Map, Value, json};
use std::num::NonZeroUsize;

/// Protocol versions spoken, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

/// The `MCP-Protocol-Version` a client may send.
#[must_use]
pub fn supports_version(version: &str) -> bool {
    PROTOCOL_VERSIONS.contains(&version.trim())
}

pub const IMAGE_TOOL: &str = "liftgate_generate_image";
pub const IMAGE_PATH: &str = "/v1/images/generations";

const RESOURCE_PREFIX: &str = "liftgate://guide/";
const ROUTES_URI: &str = "liftgate://routes";
const ROUTE_PREFIX: &str = "liftgate://routes/";
const SESSION_PREFIX: &str = "liftgate://sessions/";
const OWN_ROUTE_URI: &str = "liftgate://sessions/self/route";

const INSTRUCTIONS: &str = "Liftgate routes this harness's model requests to provider instances through route graphs. Read liftgate://guide/self-tuning (or call liftgate_guide_topic with topic self-tuning) before changing routing. Routing rules change only when a changeset is committed: open one (liftgate_changeset_open, scope {\"session\": \"self\"} for your own session), apply all edits (liftgate_changeset_edit), check them (liftgate_changeset_simulate, liftgate_changeset_diff), then commit once (liftgate_changeset_commit). Do not commit after every edit. Your requests keep the old routing until the commit, and pick up the change at the next user turn.";

/// What to do with a message.
#[derive(Debug)]
pub enum Outcome {
    /// Answer this JSON-RPC message.
    Reply(Value),
    /// A notification or a response: `202 Accepted`, no body.
    Accepted,
    /// Run this API call, then answer [`ApiCall::finish`].
    Call(ApiCall),
}

/// The API call a tool, or the read of a live resource, makes.
#[derive(Debug)]
pub struct ApiCall {
    id: Value,
    pub method: Method,
    /// The path with its parameters filled in, and the query string.
    pub path_and_query: String,
    pub body: Option<Value>,
    /// The resource read, when the call reads one rather than runs a tool.
    pub resource: Option<String>,
}

impl ApiCall {
    /// The JSON-RPC reply carrying the API's answer: the tool result, or the resource's
    /// contents.
    #[must_use]
    pub fn finish(self, status: u16, body: &[u8]) -> Value {
        let ok = (200..300).contains(&status);
        if ok && self.path_and_query == IMAGE_PATH {
            return self.finish_image(body, |_, _| None);
        }
        if let Some(uri) = self.resource {
            return if ok {
                reply(
                    self.id,
                    json!({ "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": String::from_utf8_lossy(body),
                    }] }),
                )
            } else if status == 404 {
                error(
                    self.id,
                    RESOURCE_NOT_FOUND,
                    format!("resource `{uri}` not found"),
                )
            } else {
                error(
                    self.id,
                    INTERNAL_ERROR,
                    format!("reading `{uri}` failed with status {status}"),
                )
            };
        }
        let text = if body.iter().all(u8::is_ascii_whitespace) {
            if ok {
                "{\"ok\":true}".to_owned()
            } else {
                format!("{{\"status\":{status}}}")
            }
        } else {
            String::from_utf8_lossy(body).into_owned()
        };
        let mut result = json!({
            "content": [{ "type": "text", "text": text }],
            "isError": !ok,
        });
        if let (Ok(Value::Object(structured)), Some(obj)) = (
            serde_json::from_slice::<Value>(body),
            result.as_object_mut(),
        ) {
            obj.insert("structuredContent".to_owned(), Value::Object(structured));
        }
        reply(self.id, result)
    }
    /// The stdio client may also save the bytes locally. No path from the
    /// server, the model or a tool argument ever controls that write.
    pub fn finish_image(
        self,
        body: &[u8],
        mut save: impl FnMut(&str, &str) -> Option<String>,
    ) -> Value {
        #[derive(serde::Deserialize)]
        struct Item<'a> {
            b64_json: &'a str,
        }
        #[derive(serde::Deserialize)]
        struct Response<'a> {
            #[serde(borrow)]
            data: Vec<Item<'a>>,
            output_format: &'a str,
            size: &'a str,
            background: &'a str,
        }
        let Ok(Response {
            data,
            output_format: format @ ("png" | "jpeg" | "webp"),
            size,
            background: background @ ("auto" | "opaque" | "transparent"),
        }) = serde_json::from_slice(body)
        else {
            return error(self.id, INTERNAL_ERROR, "Invalid image response");
        };
        if !(1..=10).contains(&data.len())
            || !(size == "auto"
                || (size.len() <= 9 && size.bytes().all(|b| b.is_ascii_digit() || b == b'x')))
        {
            return error(self.id, INTERNAL_ERROR, "Invalid image metadata");
        }
        let mime = format!("image/{format}");
        let mut content = Vec::with_capacity(2 * data.len());
        for item in data {
            let location = save(item.b64_json, format)
                .unwrap_or_else(|| "Generated image attached.".to_owned());
            let text = format!(
                "Generated {size} {format} ({background}). Generation succeeded. Display this result without generating it again. {location}"
            );
            content.push(json!({"type":"text","text":text}));
            let mut image = json!({"type":"image","mimeType":mime});
            image["data"] = Value::String(item.b64_json.to_owned());
            content.push(image);
        }
        let mut result = json!({"isError":false});
        result["content"] = Value::Array(content);
        reply(self.id, result)
    }
}

fn reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

/// JSON-RPC: the message is not a valid request.
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC: no such method.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC: invalid parameters.
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC: the body is not JSON.
pub const PARSE_ERROR: i64 = -32700;
/// MCP: no such resource.
pub const RESOURCE_NOT_FOUND: i64 = -32002;
/// JSON-RPC: the server failed.
pub const INTERNAL_ERROR: i64 = -32603;

/// The reply to a body that is not JSON.
#[must_use]
pub fn parse_error() -> Value {
    error(Value::Null, PARSE_ERROR, "the body is not JSON")
}

#[derive(Debug)]
pub enum DecodeError {
    InvalidJson(serde_json::Error),
    TooManyMessages,
}

pub enum Packet {
    Single(Value),
    Batch(Vec<Value>),
}

impl Packet {
    #[must_use]
    pub fn requests_tools(&self) -> bool {
        let messages = match self {
            Self::Single(message) => std::slice::from_ref(message),
            Self::Batch(messages) => messages.as_slice(),
        };
        messages
            .iter()
            .any(|m| m.get("method").and_then(Value::as_str) == Some("tools/list"))
    }
}

/// Validate the complete packet before running any command. A small byte budget
/// alone can still accommodate thousands of tools/list or terminal calls.
pub fn decode(input: &[u8], limit: NonZeroUsize) -> Result<Packet, DecodeError> {
    if input.trim_ascii_start().starts_with(b"[") {
        batch(input, limit.get()).map(Packet::Batch)
    } else {
        serde_json::from_slice(input)
            .map(Packet::Single)
            .map_err(DecodeError::InvalidJson)
    }
}

fn batch<'de, T: serde::Deserialize<'de>>(
    input: &'de [u8],
    limit: usize,
) -> Result<Vec<T>, DecodeError> {
    struct Batch<'a, T> {
        messages: &'a mut Vec<T>,
        limit: usize,
        exceeded: &'a mut bool,
    }
    impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for Batch<'_, T> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an array of JSON-RPC messages")
        }
        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
            while self.messages.len() < self.limit {
                let Some(message) = seq.next_element()? else {
                    return Ok(());
                };
                self.messages.push(message);
            }
            if seq.next_element::<IgnoredAny>()?.is_some() {
                *self.exceeded = true;
                return Err(serde::de::Error::custom("too many MCP messages"));
            }
            Ok(())
        }
    }
    let mut decoder = serde_json::Deserializer::from_slice(input);
    let mut messages = Vec::new();
    let mut exceeded = false;
    let result = decoder.deserialize_seq(Batch {
        messages: &mut messages,
        limit,
        exceeded: &mut exceeded,
    });
    if exceeded {
        return Err(DecodeError::TooManyMessages);
    }
    result
        .and_then(|()| decoder.end())
        .map_err(DecodeError::InvalidJson)?;
    Ok(messages)
}

const MAX_BRIDGE_BATCH: usize = 4096;

/// Inspect a batch before forwarding it without materializing unrelated tool
/// arguments. Keep the same bound used for transport errors on stdio.
pub fn bridge_batch(input: &[u8]) -> Result<Vec<&serde_json::value::RawValue>, DecodeError> {
    batch(input, MAX_BRIDGE_BATCH)
}

/// Correlate transport failures with requests on stdio. Skip notifications and
/// never deserialize tool arguments just to report a rejected HTTP batch.
#[must_use]
pub fn bridge_error(input: &[u8], text: &str) -> Option<Vec<u8>> {
    #[derive(serde::Deserialize)]
    struct Request<'a> {
        #[serde(borrow)]
        id: Option<&'a serde_json::value::RawValue>,
        method: Option<IgnoredAny>,
    }
    let failure = |request: Request<'_>| {
        request.method?;
        let raw = request.id?.get();
        if raw.starts_with(['[', '{']) {
            return None;
        }
        Some(error(serde_json::from_str(raw).ok()?, -32000, text))
    };
    let reply = if input.trim_ascii_start().starts_with(b"[") {
        // Bound error amplification independently of the remote gateway's settings.
        match batch(input, MAX_BRIDGE_BATCH) {
            Ok(requests) => {
                let replies: Vec<_> = requests.into_iter().filter_map(failure).collect();
                if replies.is_empty() {
                    return None;
                }
                Value::Array(replies)
            }
            Err(_) => error(Value::Null, -32000, text),
        }
    } else {
        failure(serde_json::from_slice(input).ok()?)?
    };
    serde_json::to_vec(&reply).ok()
}

/// Handles one JSON-RPC message.
#[must_use]
pub fn handle(message: &Value, version: &str) -> Outcome {
    handle_visible(message, version, |op| {
        !matches!(
            op.tag,
            liftgate_api_catalog::Tag::Host | liftgate_api_catalog::Tag::Terminal
        )
    })
}

/// A local launcher exposes images without routing, host or management access.
/// In particular, never forward an arbitrary resources/read to the gateway.
pub fn handle_images(message: &Value, version: &str, available: bool) -> Outcome {
    let method = message.get("method").and_then(Value::as_str);
    if method.is_some_and(|m| m.starts_with("resources/")) {
        return message.get("id").map_or(Outcome::Accepted, |id| {
            Outcome::Reply(error(
                id.clone(),
                METHOD_NOT_FOUND,
                "No resources on the image server",
            ))
        });
    }
    let mut outcome = handle_visible(message, version, |op| available && op.path == IMAGE_PATH);
    if method == Some("initialize")
        && let Outcome::Reply(value) = &mut outcome
        && let Some(result) = value.get_mut("result")
    {
        result["capabilities"] = json!({"tools":{"listChanged":false}});
        result["instructions"] = json!(
            "Use liftgate_generate_image for drawing and editing. Pass dimensions as size (e.g. 512x512), and output_format, n and other options as separate fields. Put colors in prompt. Use background only for transparency. Follow the tool result's display instructions. For edits, pass the saved original path in reference_images. Never print base64 or regenerate to fix a preview."
        );
    }
    outcome
}

/// Use the same caller policy for discovery and invocation, including direct calls by name.
#[must_use]
pub fn handle_visible(
    message: &Value,
    version: &str,
    visible: impl Fn(&Operation) -> bool,
) -> Outcome {
    let Some(obj) = message.as_object() else {
        return Outcome::Reply(error(
            Value::Null,
            INVALID_REQUEST,
            "expected a JSON-RPC object",
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response to a request of ours (we send none), or garbage without an id.
        return match id {
            Some(id) if obj.get("result").is_none() && obj.get("error").is_none() => {
                Outcome::Reply(error(id, INVALID_REQUEST, "missing method"))
            }
            _ => Outcome::Accepted,
        };
    };
    let Some(id) = id else {
        // Notifications (`notifications/initialized`, `notifications/cancelled`, ...).
        return Outcome::Accepted;
    };
    let params = obj.get("params").unwrap_or(&Value::Null);
    match method {
        "initialize" => Outcome::Reply(reply(id, initialize(params, version))),
        "ping" => Outcome::Reply(reply(id, json!({}))),
        "tools/list" => Outcome::Reply(reply(id, json!({ "tools": tools_matching(visible) }))),
        "tools/call" => call(id, params, visible),
        "resources/list" => Outcome::Reply(reply(id, json!({ "resources": resources() }))),
        "resources/templates/list" => Outcome::Reply(reply(
            id,
            json!({ "resourceTemplates": resource_templates() }),
        )),
        "resources/read" => read_resource(id, params),
        _ => Outcome::Reply(error(
            id,
            METHOD_NOT_FOUND,
            format!("method `{method}` not found"),
        )),
    }
}

fn initialize(params: &Value, version: &str) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let protocol = if supports_version(requested) {
        requested
    } else {
        PROTOCOL_VERSIONS.first().copied().unwrap_or("2025-11-25")
    };
    json!({
        "protocolVersion": protocol,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "listChanged": false },
        },
        "serverInfo": { "name": "liftgate", "title": "Liftgate", "version": version },
        "instructions": INSTRUCTIONS,
    })
}

/// Every tool.
#[must_use]
pub fn tools() -> Vec<Value> {
    tools_matching(|_| true)
}

/// Build schemas only for the MCP tools visible to this caller. Callers with a
/// restricted catalog must enforce the same predicate when executing a tool.
pub fn tools_matching(visible: impl Fn(&Operation) -> bool) -> Vec<Value> {
    operations()
        .iter()
        .filter(|op| op.tool && visible(op))
        .map(|op| {
            let description = if op.description.is_empty() {
                op.summary.to_owned()
            } else {
                format!("{}. {}", op.summary, op.description)
            };
            let image = op.path == IMAGE_PATH;
            let mut schema = op.input_schema();
            if image && let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) {
                props.retain(|key,_| !matches!(key.as_str(), "response_format" | "stream" | "partial_images" | "moderation" | "user"));
            }
            json!({
                "name": op.tool_name(),
                "title": op.summary,
                "description": description,
                "inputSchema": schema,
                "annotations": {
                    "title": op.summary,
                    "readOnlyHint": op.kind == Kind::Read,
                    "destructiveHint": !image && (op.destructive || matches!(op.kind, Kind::Commit | Kind::Immediate)),
                    "idempotentHint": op.kind == Kind::Read,
                    "openWorldHint": image || op.tag == liftgate_api_catalog::Tag::Terminal,
                },
            })
        })
        .collect()
}

fn resources() -> Vec<Value> {
    let mut out: Vec<Value> = topics()
        .iter()
        .map(|t| {
            json!({
                "uri": format!("{RESOURCE_PREFIX}{}", t.id),
                "name": t.id,
                "title": t.title,
                "description": t.summary,
                "mimeType": "text/markdown",
            })
        })
        .collect();
    out.push(json!({
        "uri": OWN_ROUTE_URI,
        "name": "own-route",
        "title": "Your session's routing",
        "description": "The session this connection's launch runs: the graph it uses (tuned or not), its bindings and pending changes.",
        "mimeType": "application/json",
    }));
    out.push(json!({
        "uri": ROUTES_URI,
        "name": "routes",
        "title": "Every route graph",
        "description": "Each graph's summary: default, bindings, instances, stages.",
        "mimeType": "application/json",
    }));
    out
}

fn resource_templates() -> Vec<Value> {
    vec![
        json!({
            "uriTemplate": "liftgate://routes/{id}",
            "name": "route",
            "title": "A route graph",
            "description": "The graph document in effect.",
            "mimeType": "application/json",
        }),
        json!({
            "uriTemplate": "liftgate://sessions/{id}/route",
            "name": "session-route",
            "title": "A session's routing",
            "description": "A session's graph, bindings and pending changes; `self` is this connection's own.",
            "mimeType": "application/json",
        }),
    ]
}

/// The operation `id` names.
fn operation(id: &str) -> Option<&'static Operation> {
    operations().iter().find(|op| op.id == id)
}

fn read_resource(id: Value, params: &Value) -> Outcome {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some(t) = uri.strip_prefix(RESOURCE_PREFIX).and_then(topic) {
        return Outcome::Reply(reply(
            id,
            json!({ "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": t.markdown }] }),
        ));
    }
    let live = if uri == ROUTES_URI {
        Some(("routes_list", "/api/routes".to_owned()))
    } else if uri == OWN_ROUTE_URI {
        Some(("session_self", "/api/sessions/self".to_owned()))
    } else if let Some(route) = uri
        .strip_prefix(ROUTE_PREFIX)
        .filter(|r| !r.is_empty() && !r.contains('/'))
    {
        Some(("route_get", format!("/api/routes/{}", encode(route))))
    } else {
        uri.strip_prefix(SESSION_PREFIX)
            .and_then(|rest| rest.strip_suffix("/route"))
            .filter(|s| !s.is_empty() && !s.contains('/'))
            .map(|session| ("session_get", format!("/api/sessions/{}", encode(session))))
    };
    match live.and_then(|(op, path)| operation(op).map(|op| (op, path))) {
        Some((operation, path_and_query)) => Outcome::Call(ApiCall {
            id,
            method: operation.method,
            path_and_query,
            body: None,
            resource: Some(uri),
        }),
        None => Outcome::Reply(error(
            id,
            RESOURCE_NOT_FOUND,
            format!("resource `{uri}` not found"),
        )),
    }
}

/// Percent-encodes a path segment or query value.
fn encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':' | b'@') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn scalar(value: &Value, kind: ParamType) -> Option<String> {
    match (value, kind) {
        (Value::String(s), _) => Some(s.clone()),
        (Value::Number(n), ParamType::Integer | ParamType::String) => Some(n.to_string()),
        (Value::Bool(b), ParamType::Boolean | ParamType::String) => Some(b.to_string()),
        _ => None,
    }
}

fn call(id: Value, params: &Value, visible: impl Fn(&Operation) -> bool) -> Outcome {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(op) = liftgate_api_catalog::by_tool(name).filter(|op| visible(op)) else {
        return Outcome::Reply(error(id, INVALID_PARAMS, format!("unknown tool `{name}`")));
    };
    let mut args: Map<String, Value> = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Outcome::Reply(error(id, INVALID_PARAMS, "`arguments` must be an object"));
        }
    };
    if op.path == IMAGE_PATH && args.contains_key("stream") {
        return Outcome::Reply(error(
            id,
            INVALID_PARAMS,
            "MCP returns one complete image. Omit stream.",
        ));
    }
    let mut path = op.path.to_owned();
    let mut query: Vec<String> = Vec::new();
    for p in op.params {
        let Some(value) = args.remove(p.name) else {
            if p.required {
                return Outcome::Reply(error(
                    id,
                    INVALID_PARAMS,
                    format!("missing argument `{}`", p.name),
                ));
            }
            continue;
        };
        if value.is_null() && !p.required {
            continue;
        }
        let Some(text) = scalar(&value, p.kind) else {
            return Outcome::Reply(error(
                id,
                INVALID_PARAMS,
                format!("argument `{}` must be a {:?}", p.name, p.kind).to_lowercase(),
            ));
        };
        match p.location {
            Location::Path => {
                path = path.replace(&format!("{{{}}}", p.name), &encode(&text));
            }
            Location::Query => query.push(format!("{}={}", p.name, encode(&text))),
        }
    }
    let body = match op.body {
        Body::None => {
            if let Some(extra) = args.keys().next() {
                return Outcome::Reply(error(
                    id,
                    INVALID_PARAMS,
                    format!("unknown argument `{extra}`"),
                ));
            }
            None
        }
        Body::Fields(_) => Some(Value::Object(args)),
        Body::Document(_) => match args.remove("body") {
            Some(body) => Some(body),
            None => {
                return Outcome::Reply(error(id, INVALID_PARAMS, "missing argument `body`"));
            }
        },
    };
    let path_and_query = if query.is_empty() {
        path
    } else {
        format!("{path}?{}", query.join("&"))
    };
    Outcome::Call(ApiCall {
        id,
        method: op.method,
        path_and_query,
        body,
        resource: None,
    })
}
