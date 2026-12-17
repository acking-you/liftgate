//! The agent guide: an index (JSON) and topics (Markdown).

use serde_json::{Value, json};

use crate::registry::{Kind, operations};

/// One guide topic.
#[derive(Clone, Copy, Debug)]
pub struct Topic {
    pub id: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub markdown: &'static str,
}

static TOPICS: &[Topic] = &[
    Topic {
        id: "overview",
        title: "Overview",
        summary: "What Liftgate is, how requests are routed, and how to change routing safely.",
        markdown: include_str!("../guide/overview.md"),
    },
    Topic {
        id: "routing",
        title: "Route graphs",
        summary: "Instances, pools (horizontal), chains (vertical), transitions and error classes, the default graph.",
        markdown: include_str!("../guide/routing.md"),
    },
    Topic {
        id: "changesets",
        title: "Changesets",
        summary: "Draft, validate, simulate, diff and commit; every edit operation.",
        markdown: include_str!("../guide/changesets.md"),
    },
    Topic {
        id: "sessions",
        title: "Sessions",
        summary: "How sessions are recognized and bound, rebinding, tuning a session's own graph, saving it.",
        markdown: include_str!("../guide/sessions.md"),
    },
    Topic {
        id: "self-tuning",
        title: "Tuning your own routing",
        summary: "The step-by-step workflow for an agent changing the routing of the session it runs in.",
        markdown: include_str!("../guide/self-tuning.md"),
    },
    Topic {
        id: "traces",
        title: "Traces",
        summary: "Reading why a request went where it went.",
        markdown: include_str!("../guide/traces.md"),
    },
    Topic {
        id: "instances",
        title: "Instances",
        summary: "Instances, readiness, cooldowns and quota; instance configuration takes effect at once.",
        markdown: include_str!("../guide/instances.md"),
    },
    Topic {
        id: "host",
        title: "Host monitoring and interactive terminals",
        summary: "Read host resource usage and operate a separately authorized service account terminal.",
        markdown: include_str!("../guide/host.md"),
    },
    Topic {
        id: "mcp",
        title: "MCP",
        summary: "The MCP endpoint and `lg mcp`, tools and resources.",
        markdown: include_str!("../guide/mcp.md"),
    },
    Topic {
        id: "errors",
        title: "Errors",
        summary: "The error envelope and codes of the API.",
        markdown: include_str!("../guide/errors.md"),
    },
];

/// Every topic.
#[must_use]
pub fn topics() -> &'static [Topic] {
    TOPICS
}

/// A topic's Markdown.
#[must_use]
pub fn topic(id: &str) -> Option<&'static Topic> {
    TOPICS.iter().find(|t| t.id == id)
}

/// `GET /api/guide`.
#[must_use]
pub fn guide_index(version: &str, base_url: &str, keyed: bool) -> Value {
    let ops: Vec<Value> = operations()
        .iter()
        .map(|op| {
            let mut v = json!({
                "id": op.id,
                "method": op.method.as_str(),
                "path": op.path,
                "tag": op.tag.as_str(),
                "kind": op.kind.as_str(),
                "summary": op.summary,
            });
            if let Some(obj) = v.as_object_mut() {
                if op.tool {
                    obj.insert("mcp_tool".to_owned(), json!(op.tool_name()));
                }
                if op.kind == Kind::Draft {
                    obj.insert("needs_commit".to_owned(), json!(true));
                }
            }
            v
        })
        .collect();
    let topics: Vec<Value> = TOPICS
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "title": t.title,
                "summary": t.summary,
                "url": format!("{base_url}/api/guide/{}", t.id),
            })
        })
        .collect();
    json!({
        "name": "Liftgate",
        "version": version,
        "base_url": base_url,
        "auth": if base_url.starts_with("https://") {
            json!({
                "required": true,
                "header": "Authorization: Bearer <paired device token>",
                "note": "Use a paired CLI or a signed-in browser. A terminal also needs a separate operator grant."
            })
        } else if keyed {
            json!({ "required": true, "header": "Authorization: Bearer $LIFTGATE_API_KEY (or x-api-key)" })
        } else {
            json!({ "required": false, "note": "This gateway has no key; it answers on loopback only." })
        },
        "conventions": {
            "draft_then_commit": "Routing rules (graphs, the default graph, harness bindings, a session's own routing) change only through a changeset: open one, apply edits, validate and simulate, then commit once. Requests keep the old rules until the commit.",
            "apply": "A commit reaches running sessions at their next user turn (default) or next request.",
            "immediate": "Instance configuration, settings, cooldowns and ending a session take effect at once.",
            "errors": "Refusals are {\"error\": {\"type\", \"code\", \"message\"}} with a stable code (topic: errors).",
            "author": "Send X-Liftgate-Client: agent so commits name you as their author; X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID scopes /api/sessions/self to your own session.",
            "secrets": "No operation returns a key.",
        },
        "topics": topics,
        "operations": ops,
        "workflows": [
            {
                "id": "tune-own-session",
                "summary": "Change how the session you run in is routed",
                "steps": [
                    "GET /api/sessions/self",
                    "POST /api/changesets {\"scope\": {\"session\": \"self\"}}",
                    "POST /api/changesets/{id}/ops {\"ops\": [...]}",
                    "POST /api/changesets/{id}/simulate {\"model\": \"...\", \"failures\": [...]}",
                    "POST /api/changesets/{id}/commit {\"message\": \"...\"}"
                ],
                "topic": "self-tuning"
            },
            {
                "id": "bind-harness",
                "summary": "Give a harness a graph of its own",
                "steps": [
                    "POST /api/changesets {\"scope\": \"config\"}",
                    "POST /api/changesets/{id}/ops {\"ops\": [{\"op\": \"create_route\", \"id\": \"coding\", \"from\": \"default\"}, {\"op\": \"bind_harness\", \"harness\": \"codex\", \"route\": \"coding\"}]}",
                    "POST /api/changesets/{id}/commit"
                ],
                "topic": "changesets"
            },
            {
                "id": "why-this-instance",
                "summary": "Find out why a request went where it went",
                "steps": ["GET /api/sessions/self", "GET /api/sessions/{id}/traces?limit=5"],
                "topic": "traces"
            },
            {
                "id": "quota-in-usd",
                "summary": "See how much plan quota is left, in USD, and what each instance cost",
                "steps": [
                    "GET /api/telemetry/quota?cache_only=1",
                    "GET /api/telemetry/quota/estimates",
                    "GET /api/telemetry/usage?from={unix_ms}&to={unix_ms}"
                ],
                "topic": "instances"
            }
        ],
        "mcp": { "endpoint": format!("{base_url}/mcp"), "stdio": "lg mcp" },
        "openapi": format!("{base_url}/api/openapi.json"),
    })
}

/// `GET /llms.txt`.
#[must_use]
pub fn llms_txt(base_url: &str) -> String {
    let mut out = String::from(
        "# Liftgate\n\n> A local gateway that routes coding-agent harnesses (Codex, Claude Code, OpenCode, Pi, ...) to model provider instances through route graphs. Read the guide before changing anything; routing rules change only when a changeset is committed.\n\n## Start here\n\n",
    );
    out.push_str(&format!(
        "- [Guide index]({base_url}/api/guide): conventions, topics, every operation (JSON)\n- [Tuning your own routing]({base_url}/api/guide/self-tuning): the workflow for an agent\n- [OpenAPI]({base_url}/api/openapi.json): every operation, machine-readable\n- [MCP endpoint]({base_url}/mcp): the same operations as MCP tools (or run `lg mcp` for stdio)\n\n## Topics\n\n"
    ));
    for t in TOPICS {
        out.push_str(&format!(
            "- [{}]({base_url}/api/guide/{}): {}\n",
            t.title, t.id, t.summary
        ));
    }
    out
}
