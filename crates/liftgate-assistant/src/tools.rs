//! Filter both discovery and execution, with a one-shot decision for the exact proposed
//! operation. The child sees the outcome, never the approval handle.
use std::{
    io::{self, Write},
    sync::atomic::Ordering,
    time::Duration,
};

use axum::{
    Json,
    body::to_bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use liftgate_api_catalog::{Kind, Operation, by_tool};
use liftgate_mcp_gateway::{ApiCall, Outcome};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{Pending, bridge::Context};

const REVIEW_LIMIT: Duration = Duration::from_secs(90);
const MAX_READ: usize = 2 * 1024 * 1024;

// The same serialization limit applies whether we keep a result for MCP or
// just measure a proposal. Stop at the limit without allocating a full copy.
struct Limited<W> {
    remaining: usize,
    output: W,
}

impl<W: Write> Write for Limited<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let written = self.output.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn bounded_json<W: Write>(value: &Value, remaining: usize, output: W) -> Option<W> {
    let mut writer = Limited { remaining, output };
    serde_json::to_writer(&mut writer, value).ok()?;
    Some(writer.output)
}

pub(super) fn allowed(name: &str) -> bool {
    by_tool(name).is_some_and(permitted)
}

pub(super) fn permitted(op: &Operation) -> bool {
    op.tool
        && matches!(
            op.id,
            "routes_list"
                | "route_get"
                | "route_catalog"
                | "routing_overview"
                | "routing_settings"
                | "changesets_list"
                | "changeset_get"
                | "changeset_open"
                | "changeset_edit"
                | "changeset_diff"
                | "changeset_validate"
                | "changeset_simulate"
                | "changeset_commit"
                | "pricing"
                | "pricing_set"
                | "settings_default_model"
                | "settings_default_model_set"
                | "providers_list"
                | "provider_set_active"
                | "provider_set_enabled"
                | "optimization_set"
                | "scheduler_get"
                | "scheduler_set"
                | "models_list"
                | "trace_get"
                | "traces_stats"
        )
}

fn denied(message: &Value, reason: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":message.get("id"),
        "error":{"code":-32602,"message":reason}}))
    .into_response()
}

pub(super) async fn handle(ctx: &Context, message: &Value) -> Response {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if method == "tools/list" {
        let mut list = liftgate_mcp_gateway::tools_matching(permitted);
        for tool in &mut list {
            let tool_name_is_routing = tool
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.starts_with("liftgate_changeset_"));
            if tool.pointer("/annotations/readOnlyHint") == Some(&Value::Bool(false))
                && let Some(Value::String(description)) = tool.get_mut("description")
            {
                description.push_str(" Requires a one-time dashboard decision before execution.");
                if tool_name_is_routing {
                    description.push_str(
                        " Dashboard assistant: config drafts only, no rebasing or session edits.",
                    );
                }
            }
        }
        ctx.ready.store(true, Ordering::Release);
        let _ = ctx
            .events
            .try_send(json!({"kind":"ready","count":list.len()}));
        return Json(json!({"jsonrpc":"2.0","id":message.get("id"),"result":{"tools":list}}))
            .into_response();
    }
    if matches!(method, "resources/list" | "resources/templates/list") {
        return Json(json!({"jsonrpc":"2.0","id":message.get("id"),"result":{"resources":[],"resourceTemplates":[]}})).into_response();
    }
    if !matches!(
        method,
        "initialize"
            | "notifications/initialized"
            | "notifications/cancelled"
            | "ping"
            | "tools/call"
    ) {
        return denied(message, "Unsupported method");
    }
    let call = match liftgate_mcp_gateway::handle(message, env!("CARGO_PKG_VERSION")) {
        Outcome::Accepted => return StatusCode::ACCEPTED.into_response(),
        Outcome::Reply(reply) => return Json(reply).into_response(),
        Outcome::Call(call) => call,
    };
    let name = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(op) = by_tool(name).filter(|op| permitted(op)) else {
        return denied(
            message,
            "This operation is not available to the dashboard assistant",
        );
    };
    let (status, result) = if op.kind == Kind::Read {
        let _ = ctx.events.try_send(json!({"kind":"tool","tool":op.id}));
        execute(ctx, &call, Kind::Read, None).await
    } else {
        let empty = json!({});
        let args = message.pointer("/params/arguments").unwrap_or(&empty);
        review(ctx, op, args, &call).await
    };
    // The server can include context about a local file on a failed call. Keep
    // that on the dashboard. Validation and graph conflicts are pure data.
    let value = if status >= 400 && !matches!(status, 403 | 409 | 412 | 413 | 422) {
        json!({"error":"Operation failed. Inspect the dashboard before retrying.","status":status})
    } else {
        project(op.id, result)
    };
    let Some(body) = bounded_json(&value, 384 * 1024, Vec::new()) else {
        let (code, summary) = omitted(op.kind, status);
        return Json(call.finish(code, summary.to_string().as_bytes())).into_response();
    };
    Json(call.finish(status, &body)).into_response()
}

/// Only project the fields needed by the assistant. In particular provider profiles
/// may name local data directories and the environment variables used for login.
fn project(id: &str, mut value: Value) -> Value {
    if id == "providers_list"
        && let Some(Value::Array(providers)) = value.get_mut("providers")
    {
        for provider in providers {
            if let Some(fields) = provider.as_object_mut() {
                fields.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "id" | "driver"
                            | "enabled"
                            | "display_name"
                            | "active"
                            | "default_model"
                            | "family"
                    )
                });
            }
        }
    }
    if matches!(id, "scheduler_get" | "scheduler_set")
        && let Some(config) = value.pointer("/wheel/config")
    {
        return json!({"config":config,"warmup":value.get("warmup"),"invalid":value.get("invalid")});
    }
    value
}

// A successful write may return the whole price book or routing draft. Its
// response can exceed either limit after the change has already taken effect.
// Preserve the outcome so a client never retries a write to get a smaller reply.
fn omitted(kind: Kind, status: u16) -> (u16, Value) {
    if kind != Kind::Read && (200..300).contains(&status) {
        return (
            status,
            json!({"status":status,"awaiting_review":status == 202,
            "message":"Details omitted. Check the dashboard and do not repeat the operation."}),
        );
    }
    let code = if status >= 400 { status } else { 413 };
    (
        code,
        json!({"error":"Response unavailable. Narrow the request or check the dashboard."}),
    )
}

async fn execute(ctx: &Context, call: &ApiCall, kind: Kind, version: Option<u64>) -> (u16, Value) {
    let response = ctx
        .forward(
            call.method.as_str(),
            &call.path_and_query,
            call.body.as_ref(),
            version,
        )
        .await;
    let status = response.status().as_u16();
    match to_bytes(response.into_body(), MAX_READ).await {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => (status, value),
            Err(_) => omitted(kind, status),
        },
        Err(_) => omitted(kind, status),
    }
}

async fn read(ctx: &Context, id: &str, args: Value) -> Option<Value> {
    let message = json!({"jsonrpc":"2.0","method":"tools/call","id":1,
        "params":{"name":format!("liftgate_{id}"),"arguments":args}});
    let Outcome::Call(call) = liftgate_mcp_gateway::handle(&message, env!("CARGO_PKG_VERSION"))
    else {
        return None;
    };
    let (status, value) = execute(ctx, &call, Kind::Read, None).await;
    (status == 200).then(|| project(id, value))
}

async fn snapshot(ctx: &Context, op: &Operation, args: &Value) -> Option<Value> {
    match op.id {
        "pricing_set" => {
            let report = read(ctx, "pricing", json!({})).await?;
            let entry = report.get("entries")?.as_array()?.iter().find(|e| {
                e.get("key").and_then(Value::as_str)
                    == args.get("key").and_then(Value::as_str).map(str::trim)
            });
            Some(
                json!({"revision":report.get("revision")?,"entry":entry,"currency":"USD / 1M tokens"}),
            )
        }
        "changeset_open" => {
            (args.get("scope").and_then(Value::as_str) == Some("config")).then_some(Value::Null)
        }
        "changeset_edit" | "changeset_commit" => {
            let id = json!({"changeset_id":args.get("changeset_id")?});
            let draft = read(ctx, "changeset_get", id.clone()).await?;
            let version = draft.get("version")?.as_u64()?;
            // Replaying edits on a new base could commit a diff the person never saw.
            // The REST API accepts an explicit expected version in preference to If-Match.
            if draft.get("scope")?.as_str()? != "config"
                || draft.get("stale")?.as_bool()?
                || args.get("rebase").and_then(Value::as_bool).unwrap_or(false)
                || args
                    .get("expect_version")
                    .is_some_and(|v| !v.is_null() && v.as_u64() != Some(version))
            {
                return None;
            }
            let diff = read(ctx, "changeset_diff", id).await?;
            Some(json!({"version":version,"validation":draft.get("report"),"diff":diff}))
        }
        "provider_set_enabled" | "provider_set_active" | "optimization_set" => {
            read(ctx, "providers_list", json!({})).await
        }
        "settings_default_model_set" => read(ctx, "settings_default_model", json!({})).await,
        "scheduler_set" => read(ctx, "scheduler_get", json!({})).await,
        _ => None,
    }
}

async fn review(ctx: &Context, op: &Operation, args: &Value, call: &ApiCall) -> (u16, Value) {
    let Ok(_permit) = ctx.review.try_acquire() else {
        return (
            409,
            json!({"error":"Wait for the current review. Only one proposal at a time."}),
        );
    };
    let Some(before) = snapshot(ctx, op, args).await else {
        return (
            409,
            json!({"error":"Could not verify current state. No change made."}),
        );
    };
    if bounded_json(&before, 96 * 1024, io::sink()).is_none()
        || bounded_json(args, 48 * 1024, io::sink()).is_none()
    {
        return (
            413,
            json!({"error":"Proposal too large. Split into smaller changes."}),
        );
    }
    let mut random = [0; 16];
    if getrandom::fill(&mut random).is_err() {
        return (503, json!({"error":"Review not available"}));
    }
    let id = format!("{:032x}", u128::from_ne_bytes(random));
    let (decision, response) = oneshot::channel();
    {
        let mut pending = ctx.owner.decisions.lock().await;
        if ctx.stop.is_cancelled() {
            return (410, Value::Null);
        }
        *pending = Some(Pending {
            id: id.clone(),
            decision,
        });
    }
    let event = json!({"kind":"review","id":id,"tool":op.id,"effect":op.kind.as_str(),
        "before":before,"args":args,"seconds":REVIEW_LIMIT.as_secs()});
    let approved = tokio::select! {
        biased;
        () = ctx.stop.cancelled() => false,
        result = tokio::time::timeout(REVIEW_LIMIT, async {
            ctx.events.send(event).await.is_ok() && matches!(response.await,Ok(true))
        }) => result.unwrap_or(false),
    };
    ctx.owner
        .decisions
        .lock()
        .await
        .take_if(|pending| pending.id == id);
    let (status, value) = if !approved || ctx.events.is_closed() {
        (
            403,
            json!({"error":"Declined or expired. No change made. Do not retry."}),
        )
    } else if snapshot(ctx, op, args).await.as_ref() != Some(&before) {
        (
            412,
            json!({"error":"State changed during review. Compare again before making a new proposal."}),
        )
    } else {
        let version = before
            .get("version")
            .or_else(|| before.get("revision"))
            .and_then(Value::as_u64);
        execute(ctx, call, op.kind, version).await
    };
    let after = if (200..300).contains(&status) && op.kind == Kind::Immediate {
        snapshot(ctx, op, args).await
    } else {
        None
    };
    let outcome = json!({"kind":"outcome","id":id,"tool":op.id,"status":status,"after":after,
        "awaiting":status==202 || value.get("awaiting_review")==Some(&Value::Bool(true))});
    let _ = ctx.events.send(outcome).await;
    (status, value)
}
