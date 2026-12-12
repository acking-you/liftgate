//! The ordinary gateway catalog, plus private, turn-scoped inspection tools.
//! No proxy URLs or arbitrary HTTP paths are accepted from the model.
use std::{collections::VecDeque, sync::atomic::Ordering, time::Duration};

use axum::{
    Json,
    body::{Bytes, to_bytes},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use liftgate_api_catalog::by_tool;
use liftgate_assistant_inspection::{PAGE_BYTES, Report, inspect_capture, page};
use liftgate_mcp_gateway::Outcome;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::{Pending, bridge::Context};

const MAX_READ: usize = 64 * 1024 * 1024;
const MAX_RESULTS: usize = 12;
const DIAGNOSE: &str = "liftgate_diagnose";
const HISTORY: &str = "liftgate_assistant_history";
const READ: &str = "liftgate_read_result";

#[derive(Default)]
pub(super) struct Results {
    saved: VecDeque<(Uuid, Bytes)>,
}

impl Results {
    fn save(&mut self, bytes: Bytes) -> Uuid {
        let id = Uuid::new_v4();
        self.saved.push_back((id, bytes));
        while self.saved.len() > MAX_RESULTS
            || self.saved.iter().map(|(_, b)| b.len()).sum::<usize>() > MAX_READ
        {
            self.saved.pop_front();
        }
        id
    }

    fn get(&self, id: Uuid) -> Option<Bytes> {
        self.saved
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, b)| b.clone())
    }
}

fn extra_tools() -> [Value; 3] {
    let tool = |name, title, description, properties, required| {
        json!({
            "name": name, "title": title, "description": description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":true,"destructiveHint":false}
        })
    };
    let offset = json!({"type":"integer","minimum":0,"description":"Use next_offset from the previous page."});
    [
        tool(
            DIAGNOSE,
            "Diagnose recent gateway errors",
            "Start here without arguments. Join failed requests, routing traces, tool failures and saved context, checking declared image formats against actual signatures. Includes identifiers for follow-up reads.",
            json!({"task_id":{"type":"string","description":"Optional. Inspect one known request, including a successful one."}}),
            json!([]),
        ),
        tool(
            HISTORY,
            "Read earlier assistant sessions",
            "Read this topic's previous user and assistant messages, including earlier harnesses. No arguments lists recent turns. Pass a turn number for the full text. Read only.",
            json!({"turn":{"type":"integer","minimum":1},"offset":offset}),
            json!([]),
        ),
        tool(
            READ,
            "Read more of a large tool response",
            "Page the original tool response in this turn. Optionally select a section by JSON Pointer, e.g. /payload/messages/0 or /payload/upstream_wire. Continue at next_offset until null.",
            json!({"result_id":{"type":"string"},"path":{"type":"string"},"offset":offset}),
            json!(["result_id"]),
        ),
    ]
}

fn reply(message: &Value, result: Result<Value, &'static str>) -> Response {
    let (failed, value) = match result {
        Ok(value) => (false, value),
        Err(message) => (true, json!({"error":message})),
    };
    Json(json!({"jsonrpc":"2.0","id":message.get("id"),"result":{
        "isError":failed,"content":[{"type":"text","text":value.to_string()}],"structuredContent":value
    }})).into_response()
}

pub(super) async fn handle(ctx: &Context, message: &Value) -> Response {
    let method = message.get("method").and_then(Value::as_str);
    let name = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if method == Some("tools/call")
        && message.get("id").is_some()
        && matches!(name, DIAGNOSE | HISTORY | READ)
    {
        let _ = ctx
            .events
            .try_send(json!({"kind":"tool","tool":name.trim_start_matches("liftgate_")}));
        let args = message.pointer("/params/arguments").unwrap_or(&Value::Null);
        let result = match name {
            DIAGNOSE => diagnose(ctx, args).await,
            HISTORY => history(ctx, args).await,
            _ => read_result(ctx, args).await,
        };
        return reply(message, result);
    }

    let call = match liftgate_mcp_gateway::handle(message, env!("CARGO_PKG_VERSION")) {
        Outcome::Accepted => return StatusCode::ACCEPTED.into_response(),
        Outcome::Reply(mut response) => {
            if method == Some("tools/list")
                && let Some(Value::Array(list)) = response.pointer_mut("/result/tools")
            {
                list.extend(extra_tools());
                ctx.ready.store(true, Ordering::Release);
                let _ = ctx
                    .events
                    .try_send(json!({"kind":"ready","count":list.len()}));
                let _ = ctx.events.try_send(json!({"kind":"working"}));
            }
            return Json(response).into_response();
        }
        Outcome::Call(call) => call,
    };
    let op = by_tool(name);
    if let Some(operation) = op {
        let _ = ctx
            .events
            .try_send(json!({"kind":"tool","tool":operation.id}));
    }
    // Use the gateway's own agent authorization, validation and changeset policy.
    let response = ctx
        .forward(
            call.method.as_str(),
            &call.path_and_query,
            call.body.as_ref(),
        )
        .await;
    let status = response.status();
    if let Some(operation) = op {
        let _ = ctx
            .events
            .try_send(json!({"kind":"outcome","tool":operation.id,
            "status":status.as_u16(),"awaiting":operation.id == "changeset_commit" && status == StatusCode::ACCEPTED}));
    }
    let Ok(bytes) = to_bytes(response.into_body(), MAX_READ).await else {
        return reply(
            message,
            Err(
                "Result exceeded the read budget. Narrow the query. For writes, inspect current state before retrying.",
            ),
        );
    };
    if bytes.len() <= PAGE_BYTES || call.resource.is_some() {
        return Json(call.finish(status.as_u16(), &bytes)).into_response();
    }
    // Keep raw bodies outside the prompt and page them without executing a write twice.
    let detail = name == "liftgate_context_capture_get";
    let saved = ctx.results.lock().await.save(bytes.clone());
    let summary = tokio::task::spawn_blocking(move || {
        let first = if detail { inspect_capture(&bytes) } else { page(&bytes, "", 0) };
        json!({"result_id":saved,"bytes":bytes.len(),"preview":first,
            "read_more":"Use liftgate_read_result with this result_id and optional path or offset."})
    }).await;
    let Ok(summary) = summary else {
        return reply(
            message,
            Err("Could not prepare a preview. Check state before retrying a write."),
        );
    };
    Json(call.finish(status.as_u16(), summary.to_string().as_bytes())).into_response()
}

async fn read_result(ctx: &Context, args: &Value) -> Result<Value, &'static str> {
    let id = args
        .get("result_id")
        .and_then(Value::as_str)
        .and_then(|v| Uuid::try_parse(v).ok())
        .ok_or("Provide result_id")?;
    let bytes = ctx
        .results
        .lock()
        .await
        .get(id)
        .ok_or("Result expired. Repeat the original read, never a write.")?;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let offset = usize::try_from(offset).map_err(|_| "Invalid offset")?;
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    tokio::task::spawn_blocking(move || page(&bytes, &path, offset))
        .await
        .map_err(|_| "Read interrupted")?
        .ok_or("Invalid JSON Pointer or offset")
}

async fn read(ctx: &Context, path: &str) -> Bytes {
    let response = ctx.forward("GET", path, None).await;
    if !response.status().is_success() {
        return Bytes::new();
    }
    to_bytes(response.into_body(), MAX_READ)
        .await
        .unwrap_or_default()
}

async fn diagnose(ctx: &Context, args: &Value) -> Result<Value, &'static str> {
    let task = args
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (snapshot, failed, rejected, captures, failures) = tokio::join!(
        read(ctx, "/api/telemetry/snapshot"),
        read(ctx, "/api/traces?status=failed&limit=32"),
        read(ctx, "/api/traces?status=rejected&limit=32"),
        read(ctx, "/api/telemetry/context-captures"),
        read(ctx, "/api/telemetry/tool-failures"),
    );
    let report = tokio::task::spawn_blocking(move || {
        Report::collect(
            &snapshot,
            [failed.as_ref(), rejected.as_ref()],
            &captures,
            &failures,
            task.as_deref(),
        )
    })
    .await
    .map_err(|_| "Could not correlate requests")?;
    let capture = if let Some(task) = report.captured_task() {
        let bytes = read(ctx, &format!("/api/telemetry/context-captures/{task}")).await;
        tokio::task::spawn_blocking(move || inspect_capture(&bytes))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    Ok(
        json!({"version":env!("CARGO_PKG_VERSION"),"recent":report,"capture":capture,
        "next":"Use liftgate_trace_get with a trace_id, liftgate_context_capture_get with a task_id, or search liftgate_traces_list, liftgate_context_captures and liftgate_tool_failures for more."}),
    )
}

/// Read prior messages on demand from the active browser. Never import another
/// topic or give a client the ability to take over a different native thread.
async fn history(ctx: &Context, args: &Value) -> Result<Value, &'static str> {
    let _permit = ctx.history.acquire().await.map_err(|_| "History closed")?;
    let id = Uuid::new_v4();
    let turn = args.get("turn").and_then(Value::as_u64);
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let (page, receiver) = oneshot::channel();
    *ctx.owner.history.lock().await = Some(Pending { id, page });
    let event = json!({"kind":"history","id":id,"turn":turn,"offset":offset});
    ctx.events
        .send(event)
        .await
        .map_err(|_| "History disconnected")?;
    let response = tokio::select! {
        biased;
        () = ctx.stop.cancelled() => Err("History disconnected"),
        result = tokio::time::timeout(Duration::from_secs(12),receiver) => {
            result.ok().and_then(Result::ok).ok_or("Browser did not return the requested page")
        }
    };
    ctx.owner.history.lock().await.take_if(|p| p.id == id);
    response
}
