//! The OpenAPI 3.1 document.

use serde_json::{Map, Value, json};

use crate::registry::{Kind, Location, operations};

/// The OpenAPI document of every operation, served from `base_url`.
#[must_use]
pub fn openapi(version: &str, base_url: &str) -> Value {
    openapi_with_auth(version, base_url, false)
}

/// Describe the active transport. The HTTPS listener only accepts paired devices
/// or signed-in browsers, even when the private loopback listener has no key.
#[must_use]
pub fn openapi_with_auth(version: &str, base_url: &str, keyed: bool) -> Value {
    let protected = base_url.starts_with("https://");
    let security = if protected {
        json!([{"bearer": []}, {"webDevice": []}])
    } else if keyed {
        json!([{"bearer": []}, {"apiKey": []}])
    } else {
        json!([{}])
    };
    let mut terminal_security = security.clone();
    if let Some(options) = terminal_security.as_array_mut() {
        for option in options.iter_mut().filter_map(Value::as_object_mut) {
            option.insert("terminalGrant".to_owned(), json!([]));
        }
    }
    let mut paths: Map<String, Value> = Map::new();
    let mut defs: Map<String, Value> = Map::new();
    for op in operations() {
        let parameters: Vec<Value> = op
            .params
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "in": match p.location { Location::Path => "path", Location::Query => "query" },
                    "required": p.required,
                    "description": p.description,
                    "schema": { "type": p.schema().get("type").cloned().unwrap_or(Value::Null) },
                })
            })
            .collect();
        let mut operation = json!({
            "operationId": op.id,
            "summary": op.summary,
            "description": op.description,
            "tags": [op.tag.as_str()],
            "parameters": parameters,
            "responses": {
                "200": { "description": "OK", "content": { "application/json": { "schema": {} } } },
                "4XX": { "description": "Refused: `{\"error\": {\"type\", \"code\", \"message\"}}`." }
            },
            "x-liftgate-kind": op.kind.as_str(),
        });
        if let Some(obj) = operation.as_object_mut() {
            if op.tag == crate::Tag::Terminal {
                obj.insert("security".to_owned(), terminal_security.clone());
            }
            if op.tool {
                obj.insert("x-mcp-tool".to_owned(), json!(op.tool_name()));
            }
            if let Some(mut schema) = op.body_schema() {
                if let Some(d) = schema.as_object_mut().and_then(|o| o.remove("$defs"))
                    && let Some(d) = d.as_object()
                {
                    for (k, v) in d {
                        defs.insert(k.clone(), v.clone());
                    }
                }
                obj.insert(
                    "requestBody".to_owned(),
                    json!({
                        "required": true,
                        "content": { "application/json": { "schema": schema } }
                    }),
                );
            }
            if op.kind != Kind::Read && !op.description.is_empty() {
                obj.insert(
                    "x-liftgate-effect".to_owned(),
                    json!(match op.kind {
                        Kind::Draft =>
                            "Edits a draft; routing changes only when its changeset is committed.",
                        Kind::Commit => "Routing rules change.",
                        Kind::Immediate | Kind::Read => "Takes effect at once.",
                    }),
                );
            }
        }
        let entry = paths
            .entry(op.path.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(entry) = entry.as_object_mut() {
            entry.insert(op.method.as_str().to_ascii_lowercase(), operation);
        }
    }
    // Body schemas refer to `#/$defs/...`; OpenAPI keeps them under components.
    let text = Value::Object(paths)
        .to_string()
        .replace("#/$defs/", "#/components/schemas/");
    let paths: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let defs_text = Value::Object(defs)
        .to_string()
        .replace("#/$defs/", "#/components/schemas/");
    let schemas: Value = serde_json::from_str(&defs_text).unwrap_or(Value::Null);
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Liftgate",
            "version": version,
            "description": "The Liftgate gateway's API. Read the guide first: GET /api/guide. Routing rules change only when a changeset is committed.",
        },
        "servers": [{ "url": base_url }],
        "security": security,
        "components": {
            "securitySchemes": {
                "bearer": { "type": "http", "scheme": "bearer", "description": if protected { "A paired device token." } else { "The gateway key, when it has one." } },
                "apiKey": { "type": "apiKey", "in": "header", "name": "x-api-key" },
                "webDevice": { "type": "apiKey", "in": "cookie", "name": "__Host-lg_session" },
                "terminalGrant": { "type": "apiKey", "in": "header", "name": "x-liftgate-terminal-key", "description": "Short-lived key issued locally by lg terminal grant. The key alone is accepted only on a keyless loopback gateway." }
            },
            "schemas": schemas,
        },
        "paths": paths,
    })
}
