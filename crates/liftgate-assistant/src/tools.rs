//! The ordinary gateway catalog, plus private, turn-scoped inspection tools.
//! No proxy URLs or arbitrary HTTP paths are accepted from the model.
use std::{collections::VecDeque, sync::atomic::Ordering};

use axum::{
    Json,
    body::{Bytes, to_bytes},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use liftgate_api_catalog::by_tool;
use liftgate_assistant_inspection::{PAGE_BYTES, Report, inspect_capture, page};
use liftgate_mcp_gateway::Outcome;
use liftgate_route_graph::{RouteTrace, TraceStep};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    Gateway,
    Update::{Live, Receipt},
    bridge::Context,
};

const MAX_READ: usize = 64 * 1024 * 1024;
const MAX_RESULTS: usize = 12;
const DIAGNOSE: &str = "liftgate_diagnose";
const HISTORY: &str = "liftgate_assistant_history";
const FILE_ISSUE: &str = "liftgate_file_issue";
const PROGRESS: &str = "liftgate_issue_progress";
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

fn extra_tools(filing_disabled: bool) -> Vec<Value> {
    let tool = |name, title, description, properties, required| {
        json!({
            "name": name, "title": title, "description": description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":true,"destructiveHint":false}
        })
    };
    let offset = json!({"type":"integer","minimum":0,"description":"Use next_offset from the previous page."});
    let mut tools = vec![
        tool(
            DIAGNOSE,
            "Diagnose recent gateway errors",
            "Start here without arguments. Join failed requests, routing traces, tool failures and saved context, checking declared image formats against actual signatures. Includes identifiers for follow-up reads.",
            json!({"task_id":{"type":"string","description":"Optional. Inspect one known request, including a successful one."}}),
            json!([]),
        ),
        tool(
            PROGRESS,
            "Show GitHub issue progress",
            "Announce each issue step to the local user as it starts. This does not create an issue or authorize any operation.",
            json!({"stage":{"type":"string","enum":["duplicates","draft"]}}),
            json!(["stage"]),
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
    ];
    if !filing_disabled {
        tools.push(json!({
            "name": FILE_ISSUE, "title":"File a public Liftgate issue with diagnostics",
            "description":"Only on an explicit user request to publish. After checking for related issues, file once in acking-you/liftgate. Attaches one sanitized Markdown artifact with your detailed findings and the gateway evidence for all matching task_ids, then verifies both. Never include secrets, private text, images, paths or raw logs.",
            "inputSchema":{"type":"object","properties":{
                "title":{"type":"string","maxLength":256},
                "body":{"type":"string","description":"Concise public issue with reproduction, expected and actual behavior."},
                "findings":{"type":"string","description":"Detailed sanitized analysis, including gaps, for the diagnostic file."},
                "task_ids":{"type":"array","maxItems":8,"items":{"type":"string"},"description":"Only the related requests, including retries. Empty for an issue without gateway requests."}
            },"required":["title","body","findings","task_ids"],"additionalProperties":false},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true}
        }));
    }
    tools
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
        && matches!(name, DIAGNOSE | HISTORY | READ | PROGRESS | FILE_ISSUE)
    {
        let args = message.pointer("/params/arguments").unwrap_or(&Value::Null);
        if matches!(name, FILE_ISSUE | PROGRESS) {
            // A concurrent call or late announcement cannot replace the
            // actual outcome in the dashboard with a new stage or failure.
            let Ok(mut attempted) = ctx.filing.try_lock() else {
                return reply(message, Err("An issue submission is already in progress."));
            };
            if *attempted {
                return reply(
                    message,
                    Err("Filing already attempted. Check GitHub before any further action."),
                );
            }
            if name == PROGRESS {
                let stage = match args.get("stage").and_then(Value::as_str) {
                    Some("duplicates") => "issue_duplicates",
                    Some("draft") => "issue_draft",
                    _ => return reply(message, Err("Unknown issue stage")),
                };
                let _ = ctx
                    .events
                    .send(Live(json!({"kind":"tool","tool":stage})))
                    .await;
                return reply(message, Ok(json!({"announced":true})));
            }
            if ctx.history.filing_disabled() {
                return reply(
                    message,
                    Err("Filing disabled for this request. Do not publish."),
                );
            }
            let result = ctx
                .stop
                .run_until_cancelled(file_issue(ctx, args, &mut attempted))
                .await
                .unwrap_or(Err("Turn ended. Check GitHub before any retry."));
            if result.is_err() {
                let _ = ctx
                    .events
                    .send(Live(json!({"kind":"tool","tool":"issue_failed"})))
                    .await;
            }
            return reply(message, result);
        }
        let tool = name.trim_start_matches("liftgate_");
        let task = args
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|id| valid_id(id));
        let _ = ctx
            .events
            .send(Live(json!({"kind":"tool","tool":tool, "task_id":task})))
            .await;
        let result = match name {
            DIAGNOSE => {
                if args.get("task_id").is_some() && task.is_none() {
                    Err("Invalid task_id")
                } else {
                    let indexes = Indexes::read(&ctx.owner, &ctx.scope).await;
                    diagnose(&ctx.owner, &ctx.scope, indexes, task).await
                }
            }
            HISTORY => history(ctx, args),
            _ => read_result(ctx, args).await,
        };
        let _ = ctx.events.send(Live(json!({"kind":"outcome","tool":tool,"task_id":task,"status":if result.is_ok() {200} else {400}}))).await;
        return reply(message, result);
    }

    let call = match liftgate_mcp_gateway::handle(message, env!("CARGO_PKG_VERSION")) {
        Outcome::Accepted => return StatusCode::ACCEPTED.into_response(),
        Outcome::Reply(mut response) => {
            if method == Some("tools/list")
                && let Some(Value::Array(list)) = response.pointer_mut("/result/tools")
            {
                list.extend(extra_tools(ctx.history.filing_disabled()));
                ctx.ready.store(true, Ordering::Release);
                let _ = ctx
                    .events
                    .try_send(Live(json!({"kind":"ready","count":list.len()})));
                let _ = ctx.events.try_send(Live(json!({"kind":"working"})));
            }
            return Json(response).into_response();
        }
        Outcome::Call(call) => call,
    };
    let op = by_tool(name);
    if let Some(operation) = op {
        let task = message
            .pointer("/params/arguments/task_id")
            .and_then(Value::as_str)
            .filter(|id| valid_id(id));
        let _ = ctx.events.try_send(Live(
            json!({"kind":"tool","tool":operation.id,"task_id":task}),
        ));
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
            .try_send(Live(json!({"kind":"outcome","tool":operation.id,
            "status":status.as_u16(),"awaiting":operation.id == "changeset_commit" && status == StatusCode::ACCEPTED})));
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

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

async fn read(owner: &Gateway, scope: &str, path: &str) -> Bytes {
    let response = owner.forward(scope, "GET", path, None).await;
    if !response.status().is_success() {
        return Bytes::new();
    }
    to_bytes(response.into_body(), MAX_READ)
        .await
        .unwrap_or_default()
}

// One consistent set of indexes per investigation. A report covering all
// retries should not refetch the whole dashboard for each captured request.
#[derive(Clone)]
struct Indexes {
    snapshot: Bytes,
    failed: Bytes,
    rejected: Bytes,
    captures: Bytes,
    failures: Bytes,
}

impl Indexes {
    async fn read(owner: &Gateway, scope: &str) -> Self {
        let (snapshot, failed, rejected, captures, failures) = tokio::join!(
            read(owner, scope, "/api/telemetry/snapshot"),
            read(owner, scope, "/api/traces?status=failed&limit=32"),
            read(owner, scope, "/api/traces?status=rejected&limit=32"),
            read(owner, scope, "/api/telemetry/context-captures"),
            read(owner, scope, "/api/telemetry/tool-failures?limit=500"),
        );
        Self {
            snapshot,
            failed,
            rejected,
            captures,
            failures,
        }
    }
}

async fn diagnose(
    owner: &Gateway,
    scope: &str,
    indexes: Indexes,
    selected: Option<&str>,
) -> Result<Value, &'static str> {
    let task = selected.map(str::to_owned);
    let report = tokio::task::spawn_blocking(move || {
        Report::collect(
            &indexes.snapshot,
            [indexes.failed.as_ref(), indexes.rejected.as_ref()],
            &indexes.captures,
            &indexes.failures,
            task.as_deref(),
        )
    })
    .await
    .map_err(|_| "Could not correlate requests")?;
    let capture = if let Some(task) = report.captured_task() {
        let bytes = read(
            owner,
            scope,
            &format!("/api/telemetry/context-captures/{task}"),
        )
        .await;
        tokio::task::spawn_blocking(move || inspect_capture(&bytes))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    // Only a specifically selected task can contribute an issue trace.
    // Omit session aliases and do not substitute a neighbouring request.
    let trace = if let Some(task) = selected
        && let Some(id) = report.trace_id(task).filter(|id| valid_id(id))
    {
        let bytes = read(owner, scope, &format!("/api/traces/{id}")).await;
        serde_json::from_slice::<RouteTrace>(&bytes).ok()
            .filter(|v| v.task.as_deref() == Some(task) && v.id == id)
            .map(|v| json!({"id":v.id,"graph":v.graph,"result":v.result,
                "steps":v.steps.into_iter().filter(|s| matches!(s,TraceStep::Attempt{..} | TraceStep::Failover{..} | TraceStep::Cooldown{..})).take(32).collect::<Vec<_>>() }))
    } else {
        None
    };
    let capture = capture
        .filter(|v| selected.is_none() || v.get("task_id").and_then(Value::as_str) == selected);
    Ok(
        json!({"version":env!("CARGO_PKG_VERSION"),"recent":report,"capture":capture,"trace":trace,
        "next":"Use liftgate_trace_get with a trace_id, liftgate_context_capture_get with a task_id, or search liftgate_traces_list, liftgate_context_captures and liftgate_tool_failures for more."}),
    )
}

async fn file_issue(
    ctx: &Context,
    args: &Value,
    attempted: &mut bool,
) -> Result<Value, &'static str> {
    let mut request: liftgate_assistant_issues::Request = serde_json::from_value(args.clone())
        .map_err(|_| "Provide title, body, findings and matching task_ids")?;
    let mut source = ctx.history.target();
    // Never broadcast the recent-failure index. Use the specific request IDs
    // selected by the agent, falling back only to the clicked message.
    if let Some(Value::Object(fields)) = &mut source
        && let Some(Value::Array(ids)) = fields.remove("task_ids")
        && request.task_ids.is_empty()
    {
        request.task_ids.extend(
            ids.into_iter()
                .filter_map(|id| id.as_str().map(str::to_owned)),
        );
    }
    if request.task_ids.len() > 8 || request.task_ids.iter().any(|id| !valid_id(id)) {
        return Err("Use up to eight matching request IDs.");
    }
    let _ = ctx
        .events
        .send(Live(json!({"kind":"tool","tool":"issue_bundle"})))
        .await;
    let mut records = Vec::new();
    request.task_ids.sort_unstable();
    request.task_ids.dedup();
    if !request.task_ids.is_empty() {
        let indexes = Indexes::read(&ctx.owner, &ctx.scope).await;
        for id in &request.task_ids {
            let mut record = diagnose(&ctx.owner, &ctx.scope, indexes.clone(), Some(id)).await?;
            if let Value::Object(map) = &mut record {
                map.remove("next");
                map.remove("version");
                map.insert("task_id".into(), Value::String(id.clone()));
                if let Some(Value::Object(capture)) = map.get_mut("capture") {
                    capture.remove("next");
                }
            }
            records.push(record);
        }
    }
    let diagnostics = json!({"version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "source":source,"requests":records});
    let submission = request.prepare(
        diagnostics,
        &[&ctx.token, ctx.owner.key.as_deref().unwrap_or_default()],
    )?;
    // Reserve the write once, even if the CLI loses its MCP connection mid-call.
    *attempted = true;
    let _ = ctx
        .events
        .send(Live(json!({"kind":"tool","tool":"issue_duplicates"})))
        .await;
    submission
        .file(|stage, issue, artifact| async move {
            let event = json!({"kind":"tool","tool":stage,"issue":issue,"artifact":artifact});
            let (saved, ack) = tokio::sync::oneshot::channel();
            ctx.events.send(Receipt(event, saved)).await.is_ok() && ack.await.unwrap_or(false)
        })
        .await
}

fn history(ctx: &Context, args: &Value) -> Result<Value, &'static str> {
    let index = |field: &str| {
        args.get(field)
            .filter(|value| !value.is_null())
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or("Invalid history index")
            })
            .transpose()
    };
    ctx.history
        .page(index("turn")?, index("offset")?.unwrap_or(0))
}
