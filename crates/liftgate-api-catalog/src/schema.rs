//! JSON Schemas of the operations' bodies.

use serde_json::{Value, json};

pub(crate) fn terminal_size() -> Value {
    json!({
        "type": "object",
        "properties": {
            "cols": {"type": "integer", "minimum": 2, "maximum": 500},
            "rows": {"type": "integer", "minimum": 2, "maximum": 300}
        },
        "required": ["cols", "rows"],
        "additionalProperties": false
    })
}

pub(crate) fn terminal_input() -> Value {
    json!({
        "type": "object",
        "properties": {
            "data": {"type": "string", "minLength": 1, "maxLength": 8192, "description": "1 to 8192 UTF-8 bytes, including control keys."}
        },
        "required": ["data"],
        "additionalProperties": false
    })
}

/// Every error class a transition can name.
pub(crate) const ERROR_CLASSES: &[&str] = &[
    "quota_exhausted",
    "rate_limited",
    "auth_failed",
    "model_unavailable",
    "context_overflow",
    "upstream_unavailable",
    "timeout",
    "connection",
    "protocol",
    "invalid_request",
    "slow_start",
    "any",
];

const DRIVERS: &[&str] = &[
    "agy_acp",
    "codex_app_server",
    "grok_acp",
    "claude_code",
    "codebuddy_acp",
    "grok_bot",
    "gemini_app",
    "pi_rpc",
    "omp_rpc",
    "openai_responses",
    "anthropic_messages",
    "google_gemini",
];

fn when() -> Value {
    json!({
        "type": "object",
        "description": "A transition: which failures move a request here (into a chain stage, or to another member of a pool), and how long the failed instance is passed over.",
        "properties": {
            "errors": {
                "type": "array",
                "items": { "type": "string", "enum": ERROR_CLASSES },
                "description": "Error classes taken; `any` takes every class."
            },
            "slow_start_ms": {
                "type": "integer",
                "description": "Also take attempts with no first byte after this many ms (as `slow_start`)."
            },
            "cooldown": {
                "description": "`auto` (by class: quota until its reset, rate limits by Retry-After, ...), `none`, or seconds.",
                "oneOf": [{ "type": "string", "enum": ["auto", "none"] }, { "type": "integer", "minimum": 0 }]
            },
            "cooldown_scope": {
                "type": "string",
                "enum": ["instance", "instance_model"],
                "description": "Pass over the whole instance (default) or only the model that failed."
            }
        }
    })
}

fn node() -> Value {
    json!({
        "type": "object",
        "description": "A node. `instance`: one instance (leaf). `pool`: members side by side (horizontal). `chain`: stages one below the other, each later stage taking the failures its `when` names (vertical). `route`: another graph in this place (its root and everything below it, as that graph is at the time). Ids are generated when left out.",
        "required": ["kind"],
        "properties": {
            "kind": { "type": "string", "enum": ["instance", "pool", "chain", "route"] },
            "id": { "type": "string", "description": "Node id, unique in the graph ([A-Za-z0-9][A-Za-z0-9_.:-]*, at most 64)." },
            "label": { "type": "string" },
            "weight": { "type": "integer", "minimum": 0, "description": "Share of new sessions in the parent pool (default 1; 0 takes none)." },
            "model_weights": { "type": "object", "additionalProperties": { "type": "integer", "minimum": 0 }, "description": "`weight` for one model." },
            "when": { "$ref": "#/$defs/when", "description": "In a chain: what moves a request into this stage (every stage but the first)." },
            "optimization": { "type": "object", "description": "Optimization policy for requests routed through this node." },
            "instance": { "type": "string", "description": "(instance) The instance id." },
            "route": { "type": "string", "description": "(route) The graph this node stands for; it may not refer back to the graph holding it." },
            "models": {
                "type": "object",
                "description": "(instance) Which models it offers: `only`, `except`, and `map` (requested → served; `*` maps any model it does not serve itself). `{\"only\": [\"m\"], \"map\": {\"*\": \"m\"}}` sends every request with `m`.",
                "properties": {
                    "only": { "type": "array", "items": { "type": "string" } },
                    "except": { "type": "array", "items": { "type": "string" } },
                    "map": { "type": "object", "additionalProperties": { "type": "string" } }
                }
            },
            "members": { "type": "array", "items": { "$ref": "#/$defs/node" }, "description": "(pool) Members." },
            "auto_members": { "type": "object", "description": "(pool) Every instance as a member: `{\"exclude\": [...], \"weights\": {\"id\": n}}`." },
            "select": { "type": "string", "enum": ["weighted", "priority", "least_busy", "quota"], "description": "(pool) How a member is picked (default weighted)." },
            "stick": { "type": "string", "enum": ["session", "request"], "description": "(pool) Keep a session on its member (default) or pick for every request." },
            "failover": { "$ref": "#/$defs/when", "description": "(pool) Move a failed request to another member on these failures." },
            "when_all_cooling": { "type": "string", "enum": ["soonest", "fail"], "description": "(pool) With every member cooling down: use the one recovering first (default), or take nothing." },
            "max_online": { "type": "integer", "minimum": 1, "maximum": 255, "description": "(pool) At most this many of its local CLI instances run at once (no limit when left out)." },
            "stages": { "type": "array", "items": { "$ref": "#/$defs/node" }, "description": "(chain) Stages, the first one first." },
            "return": { "type": "string", "enum": ["stay", "when_recovered"], "description": "(chain) Whether a session that fell to a later stage goes back up." },
            "max_attempts": { "type": "integer", "minimum": 1, "description": "(chain) Attempts per request (default 8); on a nested chain, also the moves inside it." },
            "max_failover_ms": { "type": "integer", "minimum": 0, "description": "(chain) No new attempt after this long (default 60000); on a nested chain, also the moves inside it." }
        }
    })
}

fn graph() -> Value {
    json!({
        "type": "object",
        "description": "A route graph document.",
        "required": ["id", "root"],
        "properties": {
            "id": { "type": "string" },
            "name": { "type": "string" },
            "preferred": { "type": "string", "description": "Instance that takes requests for models no member serves." },
            "on_unknown_model": { "type": "string", "enum": ["preferred", "reject"] },
            "catalog": {
                "type": "object",
                "properties": {
                    "listing": {
                        "type": "string",
                        "enum": ["split", "merged", "all"],
                        "description": "How harness model menus list the models: `split` (default) lists a model instances share side by side once per instance as `model@instance`, `merged` lists every model once, `all` both. Model groups are always listed."
                    },
                    "qualified": { "type": "boolean", "description": "Earlier versions' listing: `true` reads as `listing: all`." }
                }
            },
            "model_groups": {
                "type": "object",
                "description": "Models made of several instances' models, by the name requests use (no `@`). A request for the name goes to one member, by weight; a session keeps its member. The group takes the name over from instances that are not members.",
                "additionalProperties": { "$ref": "#/$defs/model_group" }
            },
            "root": { "$ref": "#/$defs/node" }
        }
    })
}

fn model_group() -> Value {
    json!({
        "type": "object",
        "required": ["members"],
        "properties": {
            "label": { "type": "string", "description": "What harness model menus call it." },
            "members": {
                "type": "array",
                "minItems": 1,
                "maxItems": 32,
                "items": {
                    "type": "object",
                    "required": ["instance"],
                    "properties": {
                        "instance": { "type": "string", "description": "Instance id; each instance once." },
                        "model": { "type": "string", "description": "The model the instance serves (default: the group's name)." },
                        "weight": { "type": "integer", "minimum": 0, "description": "Share of new sessions (default 1, 0 takes none)." }
                    }
                }
            }
        }
    })
}

fn defs() -> Value {
    json!({ "node": node(), "when": when(), "graph": graph(), "model_group": model_group() })
}

fn op_item() -> Value {
    json!({
        "type": "object",
        "required": ["op"],
        "description": "One edit. In a config changeset, node edits name their graph with `route`; in a session changeset they edit the session's own graph and `route` is left out.",
        "properties": {
            "op": {
                "type": "string",
                "enum": [
                    "create_route", "delete_route", "set_route", "add", "remove", "move", "update",
                    "wrap", "unwrap", "paste", "replace", "set_model_group", "remove_model_group",
                    "set_default", "bind_harness", "rebind", "reset_overlay", "use_route",
                    "rebase_overlay"
                ],
                "description": "create_route {id, name?, from?, root?}; delete_route {id}; set_route {route?, set: {name?, preferred?, on_unknown_model?, listing?: split|merged|all}, clear?}; add {route?, parent, index?, node}; remove {route?, node}; move {route?, node, parent, index?}; update {route?, node, set: {<node fields>}, clear?: [field]}; wrap {route?, nodes, kind: pool|chain, id?}; unwrap {route?, node}; paste {route?, fragment | library, at?, axis: horizontal|vertical|inside}; replace {route?, document}; set_model_group {route?, name, group} (replaces the group of that name); remove_model_group {route?, name}; set_default {route}; bind_harness {harness, route|null}; (session) rebind {instance|null}; (session) reset_overlay; (session) use_route {route|null}; (session) rebase_overlay: make the tuned graph again from the current version of the graph it was copied from."
            },
            "route": { "type": ["string", "null"], "description": "Graph id." },
            "id": { "type": "string" },
            "name": { "type": "string", "description": "(create_route) The graph's name; (set_model_group, remove_model_group) the group's name." },
            "group": { "$ref": "#/$defs/model_group", "description": "(set_model_group) The group." },
            "from": { "type": "string", "description": "(create_route) Copy this graph." },
            "root": { "$ref": "#/$defs/node" },
            "parent": { "type": "string", "description": "Node id of the pool or chain." },
            "index": { "type": "integer", "minimum": 0 },
            "node": {
                "description": "(add) The node to add; (remove, move, update, unwrap) the node id.",
                "oneOf": [{ "type": "string" }, { "$ref": "#/$defs/node" }]
            },
            "nodes": { "type": "array", "items": { "type": "string" } },
            "kind": { "type": "string", "enum": ["pool", "chain"] },
            "set": { "type": "object", "description": "(update) Node fields to set; (set_route) graph settings." },
            "clear": { "type": "array", "items": { "type": "string" }, "description": "Fields to unset." },
            "fragment": { "type": "object", "description": "(paste) `{\"liftgate\": \"route-fragment\", \"version\": 1, \"nodes\": [node, ...]}`." },
            "library": { "type": "string", "description": "(paste) The name of a fragment saved in the fragment library, instead of `fragment`." },
            "at": { "type": "string", "description": "(paste) Node to paste beside (horizontal), below (vertical) or into (inside)." },
            "axis": { "type": "string", "enum": ["horizontal", "vertical", "inside"] },
            "document": { "$ref": "#/$defs/graph" },
            "harness": { "type": "string", "description": "codex, claude-code, claude-desktop, opencode, omp, pi, dsh, workbuddy or other." },
            "instance": { "type": ["string", "null"] }
        }
    })
}

pub(crate) fn open_body() -> Value {
    json!({
        "type": "object",
        "required": ["scope"],
        "properties": {
            "scope": {
                "description": "`config`, or `{\"session\": \"<ses_... or self>\"}`.",
                "oneOf": [
                    { "type": "string", "enum": ["config"] },
                    {
                        "type": "object",
                        "required": ["session"],
                        "properties": { "session": { "type": "string" } },
                        "additionalProperties": false
                    }
                ]
            },
            "from": {
                "type": "object",
                "required": ["route", "revision"],
                "description": "(config) Open the draft on a kept revision of a graph: a rollback, committed like any other change.",
                "properties": {
                    "route": { "type": "string" },
                    "revision": { "type": "integer", "minimum": 0 }
                }
            }
        }
    })
}

pub(crate) fn ops_body() -> Value {
    json!({
        "type": "object",
        "required": ["ops"],
        "properties": {
            "ops": { "type": "array", "minItems": 1, "items": op_item(), "description": "Edits, applied in order, all or nothing." }
        },
        "$defs": defs()
    })
}

pub(crate) fn simulate_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "model": { "type": "string", "description": "The requested model." },
            "harness": { "type": "string", "description": "Route as this harness's request." },
            "session": { "type": "string", "description": "Route as this session (its place in the graph); a session changeset's own by default." },
            "route": { "type": "string", "description": "Route with this draft graph instead of the harness's." },
            "failures": {
                "type": "array",
                "description": "Instances that fail, and how.",
                "items": {
                    "type": "object",
                    "required": ["instance", "error"],
                    "properties": {
                        "instance": { "type": "string" },
                        "error": { "type": "string", "enum": ERROR_CLASSES }
                    }
                }
            },
            "seed": { "type": "integer", "description": "Seed of weighted picks." },
            "new_user_turn": { "type": "boolean", "description": "The request starts a user turn (default true)." }
        }
    })
}

pub(crate) fn commit_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "message": { "type": "string", "description": "What the commit does and why." },
            "apply": {
                "type": "string",
                "enum": ["next_user_turn", "next_request"],
                "description": "When running sessions take the change (default next_user_turn: a tool loop never changes instance half way)."
            },
            "rebase": { "type": "boolean", "description": "When others committed since the changeset was opened, replay its edits on top." },
            "expect_version": { "type": "integer", "description": "Commit only the draft at this version (as `If-Match: \"v<version>\"` does); 412 when it changed." }
        }
    })
}

pub(crate) fn routing_settings_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "agent_commits": {
                "type": "string",
                "enum": ["direct", "review"],
                "description": "`review`: an agent's commit waits until a person commits it from the dashboard or the CLI."
            }
        }
    })
}

pub(crate) fn fragment_body() -> Value {
    json!({
        "type": "object",
        "description": "The nodes to keep: `fragment`, or `from` (copies of nodes of a graph in effect).",
        "properties": {
            "description": { "type": "string" },
            "fragment": { "type": "object", "description": "`{\"liftgate\": \"route-fragment\", \"version\": 1, \"nodes\": [node, ...]}`." },
            "from": {
                "type": "object",
                "required": ["route", "nodes"],
                "properties": {
                    "route": { "type": "string" },
                    "nodes": { "type": "array", "items": { "type": "string" } }
                }
            }
        }
    })
}

pub(crate) fn default_model_body() -> Value {
    json!({
        "type": "object",
        "required": ["model"],
        "properties": {
            "model": { "type": "string", "description": "A model id a ready instance serves." },
            "force": { "type": "boolean", "description": "Set it even when no ready instance serves it now." }
        }
    })
}

pub(crate) fn proxy_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "proxy": {
                "type": ["string", "null"],
                "description": "`http://host:port`, `socks5://host:port`, `host:port` or a port (`7890`); null or `off` connects directly."
            }
        }
    })
}

pub(crate) fn proxy_create_body() -> Value {
    json!({
        "type": "object",
        "required": ["url"],
        "properties": {
            "name": { "type": "string", "description": "Display name." },
            "url": { "type": "string", "description": "`http://host:port`, `socks5://host:port`, `host:port` or a port (`7890`)." },
            "id": { "type": "string", "description": "Lowercase slug; made from `name` when absent." }
        }
    })
}

pub(crate) fn proxy_edit_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string" },
            "url": { "type": "string", "description": "New address. The masked address sent back unchanged keeps the stored credentials." }
        }
    })
}

pub(crate) fn proxy_default_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "proxy_id": { "type": ["string", "null"], "description": "A saved proxy's id, or null for no default." }
        }
    })
}

pub(crate) fn proxy_test_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "proxy_id": { "type": "string", "description": "A saved proxy." },
            "url": { "type": "string", "description": "An address to test instead; with `proxy_id`, its masked address keeps the stored credentials." }
        }
    })
}

pub(crate) fn provider_proxy_body() -> Value {
    json!({
        "type": "object",
        "required": ["mode"],
        "properties": {
            "mode": {
                "type": "string",
                "enum": ["default", "direct", "saved", "url"],
                "description": "`default` follows the default proxy, `direct` uses none, `saved` uses `proxy_id`, `url` uses `url`."
            },
            "proxy_id": { "type": "string" },
            "url": { "type": "string" }
        }
    })
}

pub(crate) fn save_as_body() -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "properties": {
            "id": { "type": "string", "description": "Id of the new graph." },
            "name": { "type": "string" },
            "switch_session": { "type": "boolean", "description": "Move the session onto the new graph (its tuned copy goes)." },
            "bind_harness": { "type": "string", "description": "Also bind this harness to the new graph." },
            "message": { "type": "string" }
        }
    })
}

pub(crate) fn provider_id_body() -> Value {
    json!({
        "type": "object",
        "required": ["provider_id"],
        "properties": { "provider_id": { "type": "string", "description": "Instance id." } }
    })
}

pub(crate) fn provider_enabled_body() -> Value {
    json!({
        "type": "object",
        "required": ["provider_id", "enabled"],
        "properties": {
            "provider_id": { "type": "string" },
            "enabled": { "type": "boolean" }
        }
    })
}

pub(crate) fn provider_upsert_body() -> Value {
    json!({
        "type": "object",
        "required": ["profile"],
        "properties": {
            "profile": { "type": "object", "description": "The instance profile, as `providers_list` shows it." },
            "api_key": { "type": "string", "description": "Write-only: absent keeps the stored key, empty removes it." },
            "create": { "type": "boolean", "description": "Refuse when the id exists." }
        }
    })
}

pub(crate) fn provider_remove_body() -> Value {
    json!({
        "type": "object",
        "required": ["provider_id"],
        "properties": {
            "provider_id": { "type": "string" },
            "purge": { "type": "boolean", "description": "Also delete the instance's own state directory (its sign-in)." }
        }
    })
}

pub(crate) fn add_instance_body() -> Value {
    json!({
        "type": "object",
        "required": ["driver"],
        "properties": {
            "driver": { "type": "string", "enum": DRIVERS },
            "provider_id": { "type": "string", "description": "A free id is chosen when absent." }
        }
    })
}

pub(crate) fn fork_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "new_id": { "type": "string", "description": "`<source>-fork` (or the next free number) when absent." },
            "display_name": { "type": "string" }
        }
    })
}

pub(crate) fn login_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "provider_id": { "type": "string" },
            "driver": { "type": "string", "enum": DRIVERS, "description": "Sign in a new instance of this driver." },
            "method": {
                "type": "string",
                "enum": ["cli_oauth", "cli_device_code", "api_key", "env_var"],
                "description": "Sign-in method selected in the Web UI."
            },
            "upstream_provider": {
                "type": "string",
                "description": "Upstream auth provider ID (for `pi_rpc` or `omp_rpc`, e.g. `google-ai-ultra`, `openai-codex`, `github-copilot`; for `grok_acp`, `grok` or `cursor`; for `codebuddy_acp`, `internal`, `external`, `iOA`, or `selfhosted`)."
            },
            "api_key": {
                "type": "string",
                "description": "Write-only API key when signing in directly with a stored key."
            },
            "env_var": {
                "type": "string",
                "description": "Environment variable name when `method` is `env_var`."
            }
        }
    })
}

pub(crate) fn login_input_body() -> Value {
    json!({
        "type": "object",
        "required": ["value"],
        "properties": {
            "prompt_seq": {
                "type": "integer",
                "minimum": 1,
                "description": "Sequence number of the active prompt being answered."
            },
            "value": {
                "type": "string",
                "description": "Write-only user input (authorization code, callback URL, selected option ID, or secret)."
            }
        }
    })
}

pub(crate) fn cli_install_body() -> Value {
    json!({
        "type": "object",
        "required": ["driver", "method"],
        "properties": {
            "driver": {
                "type": "string",
                "enum": ["codex_app_server", "grok_acp", "codebuddy_acp", "pi_rpc", "omp_rpc"]
            },
            "method": {
                "type": "string",
                "enum": ["npm", "bun", "brew", "script"],
                "description": "One of the methods `cli-setup` lists for the driver."
            },
            "provider_id": {
                "type": "string",
                "description": "The instance it is for, whose proxy the install goes through."
            }
        }
    })
}

pub(crate) fn pi_logout_body() -> Value {
    json!({
        "type": "object",
        "required": ["provider_id", "upstream_provider"],
        "properties": {
            "provider_id": { "type": "string" },
            "upstream_provider": { "type": "string" }
        }
    })
}

pub(crate) fn optimization_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "mode": { "type": "string", "enum": ["optimized", "passthrough"] },
            "policy": {
                "type": "object",
                "properties": {
                    "prompt_distillation": { "type": "boolean" },
                    "tool_virtualization": { "type": "boolean" },
                    "code_mode_enhancements": { "type": "boolean" },
                    "strip_billing_noise": { "type": "boolean" },
                    "spill_truncation": { "type": "boolean" },
                    "media_retention": { "type": "boolean" }
                }
            }
        }
    })
}

pub(crate) fn enabled_body() -> Value {
    json!({
        "type": "object",
        "required": ["enabled"],
        "properties": { "enabled": { "type": "boolean" } }
    })
}

pub(crate) fn cache_config_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "max_low_cache_records": { "type": "integer", "minimum": 0 },
            "low_cache_threshold_bps": { "type": "integer", "minimum": 0, "maximum": 10000 },
            "low_cache_threshold_pct": { "type": "integer", "minimum": 0, "maximum": 100 },
            "capture_request_details": { "type": "boolean" }
        }
    })
}

pub(crate) fn context_capture_body() -> Value {
    json!({
        "type": "object",
        "properties": {
            "enabled": { "type": "boolean" },
            "capture_failures": { "type": "boolean" },
            "max_records": { "type": "integer", "minimum": 1 },
            "max_total_mib": { "type": "integer", "minimum": 1 }
        }
    })
}

pub(crate) fn job_body() -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "properties": { "id": { "type": "string", "description": "Job id, from `scheduler_get`." } }
    })
}

pub(crate) fn reset_totals_body() -> Value {
    json!({
        "type": "object",
        "properties": { "reset_totals": { "type": "boolean" } }
    })
}

pub(crate) fn price_body() -> Value {
    let rate = json!({ "type": "number", "minimum": 0, "maximum": 10_000 });
    json!({
        "type": "object",
        "required": ["key"],
        "properties": {
            "key": { "type": "string", "description": "Model (pricing key)." },
            "price": {
                "type": "object",
                "description": "USD per million tokens. Omit the object to clear a custom price.",
                "required": ["input", "cached_input", "cache_write", "output"],
                "properties": {
                    "input": rate,
                    "cached_input": rate,
                    "cache_write": rate,
                    "cache_write_1h": rate,
                    "output": rate
                }
            }
        }
    })
}

pub(crate) fn any_object() -> Value {
    json!({ "type": "object", "additionalProperties": true })
}

pub(crate) fn image_generation() -> Value {
    json!({
        "type":"object",
        "required":["prompt"],
        "properties":{
            "prompt":{"type":"string","minLength":1,"maxLength":32000,"description":"Describe the picture, composition and exact text to draw. Prompt, style and negative_prompt share a 32,000-byte budget."},
            "model":{"type":"string","default":"auto","description":"Image model from /v1/images/models. Auto selects the route's default (Nano Banana on agy)."},
            "n":{"type":"integer","minimum":1,"maximum":10,"default":1,"description":"Number of independent images. Each consumes quota. At most 16,777,216 pixels total."},
            "size":{"type":"string","default":"auto","description":"WIDTHxHEIGHT, e.g. 1536x1024, 64–4096 pixels per side, or auto."},
            "aspect_ratio":{"type":"string","default":"auto","description":"W:H such as 16:9, 9:16, 3:2, 1:1 or 21:9, up to 8:1. Must agree with size."},
            "image_size":{"type":"string","enum":["auto","512px","1K","2K","4K"],"default":"auto","description":"Set the delivered long edge to 512, 1024, 2048 or 4096 pixels. Native resolution depends on the provider."},
            "fit":{"type":"string","enum":["cover","contain","stretch"],"default":"cover","description":"For a different aspect ratio, center crop, pad, or rescale the entire image."},
            "style":{"type":"string","description":"Optional style direction, e.g. watercolor, vivid or natural."},
            "negative_prompt":{"type":"string","description":"Describe elements to avoid. This is a prompt hint."},
            "reference_images":{"type":"array","items":{"type":"string"},"maxItems":14,"description":"Inline base64 or data URLs for PNG, JPEG or WebP references. Up to 16 MiB encoded and 16,777,216 pixels total. The stdio bridge also accepts its own saved image paths."},
            "quality":{"type":"string","enum":["auto","low","medium","high"],"default":"auto","description":"Requested visual detail. A prompt hint for agy."},
            "background":{"type":"string","enum":["auto","opaque","transparent"],"default":"auto","description":"Set opacity here and describe the background color in prompt. Transparent requires PNG or WebP and a provider result with alpha."},
            "output_format":{"type":"string","enum":["png","jpeg","webp"],"default":"png"},
            "output_compression":{"type":"integer","minimum":0,"maximum":100,"description":"JPEG or WebP encoding quality, default 100. WebP at 100 is lossless."},
            "response_format":{"type":"string","enum":["b64_json"],"default":"b64_json"},
            "stream":{"type":"boolean","default":false,"description":"Emit one image_generation.completed event per output."},
            "partial_images":{"type":"integer","enum":[0],"default":0},
            "moderation":{"type":"string","enum":["auto"],"default":"auto"},
            "user":{"type":"string","description":"Optional client identifier. Not sent to agy."}
        },
        "additionalProperties":false
    })
}
