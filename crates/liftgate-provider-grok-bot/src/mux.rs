//! The instance's two long-lived upstream streams, shared by its turns: transcripts
//! (`WatchGrokBotTranscripts`) and the reverse-MCP "user computer"
//! (`WatchGrokBotUserComputerRequests` + poll + submit). Frames go to the turn of the bot they
//! name; one slow turn never stalls the others.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use liftgate_provider_chat::{ChatError as _, ToolCallOutcome};
use tokio::time::Instant;

use crate::{
    client::UNARY_TIMEOUT,
    error::GrokBotRuntimeError,
    route::{Route, RouteEvent},
    tools::desktop_tools,
    worker::Worker,
};
use liftgate_grok_bot_proto::{
    desktop_mcp::{
        DesktopMcpOp, DesktopMcpResult, ListedServer, MCP_SERVER_ID, ServerStatus, session_of,
    },
    messages::{
        DesktopMcpResultFrame, IssueCredentialRequest, IssueCredentialResponse,
        PollUserComputerRequest, PollUserComputerResponse, SubmitUserComputerResponsesRequest,
        SubmitUserComputerResponsesResponse, TranscriptWatchFrame, TranscriptWatchPayload,
        UserComputerCapabilities, UserComputerEvent, UserComputerEventPayload, UserComputerHello,
        UserComputerRequestPayload, UserComputerResponseFrame, WatchTranscriptsRequest,
        WatchUserComputerRequest, rpc,
    },
};

/// Transcript bodies up to this size come inline in the watch stream.
const INLINE_BODY_MAX_BYTES: u32 = 256 * 1024;
const POLL_LIMIT: u32 = 32;
const SEEN_REQUESTS: usize = 512;
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(3);
const BACKOFF_FIRST: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(10);
/// How long running turns wait for a dropped transcript stream to come back.
const TRANSCRIPT_OUTAGE: Duration = Duration::from_secs(30);

/// Waits before reconnect attempt `attempt` (from 1), honouring a server `Retry-After`.
async fn backoff(worker: &Worker, attempt: u32, error: Option<&GrokBotRuntimeError>) {
    let exp = BACKOFF_FIRST.saturating_mul(1 << attempt.saturating_sub(1).min(8));
    let jitter = Duration::from_millis(crate::client::now_ms() % 250);
    let wait = error
        .and_then(GrokBotRuntimeError::retry_after_ms)
        .map(Duration::from_millis)
        .unwrap_or(exp)
        .min(BACKOFF_MAX)
        .saturating_add(jitter);
    tokio::select! {
        biased;
        () = worker.stop.cancelled() => {}
        () = tokio::time::sleep(wait) => {}
    }
}

/// Watches every bot's transcript until the worker stops. A reconnect resumes from the
/// cursors (and the server sends a live-state snapshot), so running turns continue; they fail
/// only when no frame arrives for longer than [`TRANSCRIPT_OUTAGE`].
pub(crate) async fn run_transcripts(worker: Arc<Worker>) {
    let mut attempt = 0u32;
    let mut down_since: Option<Instant> = None;
    loop {
        let req = WatchTranscriptsRequest {
            cursors: worker.cursors(),
            include_unlisted_agents: Some(true),
            inline_body_max_bytes: INLINE_BODY_MAX_BYTES,
            accept_reply_previews: Some(true),
        };
        let cfg = worker.cfg();
        let opened = tokio::select! {
            biased;
            () = worker.stop.cancelled() => return,
            opened = worker.client.stream::<TranscriptWatchFrame>(&cfg, rpc::WATCH_TRANSCRIPTS, &req) => opened,
        };
        let error = match opened {
            Ok(mut stream) => {
                let ended = loop {
                    let next = tokio::select! {
                        biased;
                        () = worker.stop.cancelled() => return,
                        next = stream.next() => next,
                    };
                    match next {
                        Ok(Some(frame)) => {
                            // Up once the server answers: a stream can open and fail at once.
                            attempt = 0;
                            down_since = None;
                            worker
                                .transcript_ready
                                .send_if_modified(|up| !std::mem::replace(up, true));
                            if let Some(payload) = frame.frame {
                                on_transcript(&worker, payload);
                            }
                        }
                        Ok(None) => break None,
                        Err(err) => break Some(err),
                    }
                };
                worker.transcript_ready.send_replace(false);
                ended
            }
            Err(err) => Some(err),
        };
        let since = *down_since.get_or_insert_with(Instant::now);
        if since.elapsed() > TRANSCRIPT_OUTAGE {
            for route in worker.routes() {
                route.fail(GrokBotRuntimeError::TranscriptLost);
            }
        }
        if let Some(err) = &error {
            tracing::debug!(instance = %worker.cfg().instance_id, error = ?err, "transcript watch ended");
        }
        attempt = attempt.saturating_add(1);
        backoff(&worker, attempt, error.as_ref()).await;
    }
}

fn on_transcript(worker: &Worker, payload: TranscriptWatchPayload) {
    match payload {
        TranscriptWatchPayload::Connected(_) => {}
        TranscriptWatchPayload::Rows(rows) => {
            let newest = rows
                .entries
                .iter()
                .map(|e| e.updated_seq.max(e.seq))
                .max()
                .unwrap_or(0);
            worker.advance_cursor(&rows.agent_id, &rows.session_id, rows.generation, newest);
            // Replayed rows catch a turn up after a reconnect; the turn skips rows from before
            // it started and text it already sent.
            if let Some(route) = worker.route(&rows.agent_id) {
                route.deliver(RouteEvent::Rows(rows));
            }
        }
        TranscriptWatchPayload::Cleared(cleared) => {
            worker.reset_cursor(
                &cleared.agent_id,
                &cleared.session_id,
                cleared.new_generation,
            );
            worker.forget_agent_history(&cleared.agent_id);
        }
        TranscriptWatchPayload::CursorTooOld(old) => {
            worker.reset_cursor(&old.agent_id, &old.session_id, old.generation);
            if let Some(route) = worker.route(&old.agent_id) {
                route.fail(GrokBotRuntimeError::TranscriptLost);
            }
        }
        TranscriptWatchPayload::AgentState(state) => {
            for live in state.live {
                if let Some(route) = worker.route(&live.agent_id) {
                    route.deliver(RouteEvent::Live(live));
                }
            }
        }
        TranscriptWatchPayload::TurnFailed(failed) => {
            if let Some(route) = worker.route(&failed.agent_id) {
                route.deliver(RouteEvent::TurnFailed(failed));
            }
        }
        TranscriptWatchPayload::ReplyPreview(preview) => {
            if let Some(route) = worker.route(&preview.agent_id) {
                route.offer(RouteEvent::Preview(preview));
            }
        }
    }
}

/// Serves desktop MCP requests for the harness tools until the worker stops.
pub(crate) async fn run_user_computer(worker: Arc<Worker>) {
    let mut attempt = 0u32;
    let mut poller = Poller::default();
    loop {
        let error = tokio::select! {
            biased;
            () = worker.stop.cancelled() => return,
            error = serve_user_computer(&worker, &mut poller, &mut attempt) => error,
        };
        worker.computer_ready.send_replace(false);
        tracing::debug!(instance = %worker.cfg().instance_id, error = ?error, "user-computer channel ended");
        attempt = attempt.saturating_add(1);
        backoff(&worker, attempt, Some(&error)).await;
    }
}

async fn serve_user_computer(
    worker: &Worker,
    poller: &mut Poller,
    attempt: &mut u32,
) -> GrokBotRuntimeError {
    let issued = worker
        .client
        .unary::<IssueCredentialResponse>(
            &worker.cfg(),
            rpc::ISSUE_USER_COMPUTER_CREDENTIAL,
            &IssueCredentialRequest {
                machine_id: worker.machine_id.clone(),
            },
            UNARY_TIMEOUT,
        )
        .await;
    let credential = match issued {
        Ok((resp, _)) if !resp.credential.trim().is_empty() => resp.credential,
        Ok(_) => {
            return GrokBotRuntimeError::Incomplete {
                rpc: rpc::ISSUE_USER_COMPUTER_CREDENTIAL,
                missing: "a credential",
            };
        }
        Err(err) => return err,
    };
    worker.set_credential(Some(credential.clone()));
    let watch = WatchUserComputerRequest {
        machine_id: worker.machine_id.clone(),
        credential: credential.clone(),
        hello: Some(UserComputerHello {
            label: "liftgate".to_owned(),
            supervised: true,
            server_authoritative: true,
            capabilities: Some(UserComputerCapabilities::desktop_mcp_only()),
        }),
        presence_token: worker.presence_token.clone(),
    };
    let mut stream = match worker
        .client
        .stream::<UserComputerEvent>(&worker.cfg(), rpc::WATCH_USER_COMPUTER_REQUESTS, &watch)
        .await
    {
        Ok(stream) => stream,
        Err(err) => return err,
    };
    loop {
        let event = match stream.next().await {
            Ok(Some(event)) => event,
            Ok(None) => {
                return GrokBotRuntimeError::StreamTruncated {
                    rpc: rpc::WATCH_USER_COMPUTER_REQUESTS,
                };
            }
            Err(err) => return err,
        };
        *attempt = 0;
        worker
            .computer_ready
            .send_if_modified(|up| !std::mem::replace(up, true));
        let poll = match event.event {
            Some(UserComputerEventPayload::Connected(_) | UserComputerEventPayload::Notify(_)) => {
                true
            }
            Some(UserComputerEventPayload::Heartbeat(hb)) => {
                hb.pending_request_count > 0 || !poller.acks.is_empty()
            }
            None => false,
        };
        if poll && let Err(err) = poller.drain(worker, &credential).await {
            return err;
        }
    }
}

/// Marks the end of a drain, however it ends.
struct Polling<'a>(&'a tokio::sync::watch::Sender<bool>);

impl Drop for Polling<'_> {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

/// Polls queued requests, acknowledging each once and answering what is answered here.
#[derive(Default)]
struct Poller {
    acks: Vec<String>,
    seen: VecDeque<String>,
    seen_set: HashSet<String>,
}

impl Poller {
    async fn drain(
        &mut self,
        worker: &Worker,
        credential: &str,
    ) -> Result<(), GrokBotRuntimeError> {
        worker.polling.send_replace(true);
        let _polling = Polling(&worker.polling);
        loop {
            let ack_ids = std::mem::take(&mut self.acks);
            let req = PollUserComputerRequest {
                machine_id: worker.machine_id.clone(),
                credential: credential.to_owned(),
                ack_ids: ack_ids.clone(),
                limit: POLL_LIMIT,
            };
            let polled = worker
                .client
                .unary::<PollUserComputerResponse>(
                    &worker.cfg(),
                    rpc::POLL_USER_COMPUTER_REQUESTS,
                    &req,
                    UNARY_TIMEOUT,
                )
                .await;
            let resp = match polled {
                Ok((resp, _)) => resp,
                Err(err) => {
                    self.acks = ack_ids;
                    return Err(err);
                }
            };
            let full = resp.requests.len() >= POLL_LIMIT as usize;
            let mut answers = Vec::new();
            for queued in resp.requests {
                if !queued.id.is_empty() {
                    self.acks.push(queued.id.clone());
                    if !self.first_sight(queued.id) {
                        continue;
                    }
                }
                let Some(frame) = queued.frame.filter(|f| !f.request_id.trim().is_empty()) else {
                    continue;
                };
                let answer = match frame.frame {
                    Some(UserComputerRequestPayload::DesktopMcpOp(op)) => {
                        handle_mcp(worker, &frame.request_id, &op.op_json).await
                    }
                    Some(UserComputerRequestPayload::Cancel(_)) => {
                        for route in worker.routes() {
                            route.offer(RouteEvent::Cancelled {
                                request_id: frame.request_id.clone(),
                            });
                        }
                        None
                    }
                    // Shell, files, messages and URL transfers are off (`desktop_mcp_only`).
                    None => Some((
                        DesktopMcpResult::Error {
                            error: "liftgate serves only desktop MCP requests".to_owned(),
                        },
                        None,
                    )),
                };
                if let Some((result, owner)) = answer {
                    answers.push((frame.request_id, result, owner));
                }
            }
            if !answers.is_empty() {
                submit(worker, credential, answers).await;
            }
            // Otherwise poll once more: for the rest of a full batch, or to send the acks.
            if !full && self.acks.is_empty() {
                return Ok(());
            }
        }
    }

    fn first_sight(&mut self, id: String) -> bool {
        if self.seen_set.contains(&id) {
            return false;
        }
        if self.seen.len() >= SEEN_REQUESTS
            && let Some(old) = self.seen.pop_front()
        {
            self.seen_set.remove(&old);
        }
        self.seen_set.insert(id.clone());
        self.seen.push_back(id);
        true
    }
}

/// Answers one desktop MCP request, or hands a tool call to its turn (no answer yet).
async fn handle_mcp(
    worker: &Worker,
    request_id: &str,
    op_json: &str,
) -> Option<(DesktopMcpResult, Option<Arc<Route>>)> {
    let op = match serde_json::from_str::<DesktopMcpOp>(op_json) {
        Ok(op) => op,
        Err(_) => {
            return Some((
                DesktopMcpResult::Error {
                    error: "invalid desktop_mcp_op JSON".to_owned(),
                },
                None,
            ));
        }
    };
    match op {
        DesktopMcpOp::LoadAndList {
            servers,
            server_identifiers,
        } => {
            let route = worker.mcp_route(servers.get(MCP_SERVER_ID).and_then(session_of));
            let ids = if server_identifiers.is_empty() {
                servers.into_keys().collect::<Vec<_>>()
            } else {
                server_identifiers
            };
            let ids = if ids.is_empty() {
                vec![MCP_SERVER_ID.to_owned()]
            } else {
                ids
            };
            let servers = ids
                .into_iter()
                .take(16)
                .map(|id| {
                    if id == MCP_SERVER_ID {
                        ListedServer {
                            server_identifier: id,
                            status: ServerStatus::Connected,
                            status_detail: None,
                            tools: route
                                .as_ref()
                                .map_or_else(Vec::new, |r| desktop_tools(&r.tools)),
                        }
                    } else {
                        ListedServer {
                            server_identifier: id,
                            status: ServerStatus::Error,
                            status_detail: Some(format!("only `{MCP_SERVER_ID}` is served")),
                            tools: Vec::new(),
                        }
                    }
                })
                .collect();
            Some((DesktopMcpResult::Listed { servers }, route))
        }
        DesktopMcpOp::CallTool {
            server_identifier,
            server,
            tool_name,
            args,
            tool_call_id,
        } => {
            if server_identifier != MCP_SERVER_ID {
                return Some((
                    DesktopMcpResult::ToolError {
                        error: format!("unknown desktop MCP server `{server_identifier}`"),
                    },
                    None,
                ));
            }
            let Some(route) = worker.mcp_route(session_of(&server)) else {
                return Some((
                    DesktopMcpResult::ToolError {
                        error: "no liftgate turn is waiting for this tool call".to_owned(),
                    },
                    None,
                ));
            };
            match route
                .tools
                .evaluate(request_id, &tool_name, args, tool_call_id.as_deref())
                .await
            {
                ToolCallOutcome::Local(reply) => {
                    route.offer(RouteEvent::LocalTool(reply.kind));
                    Some((
                        DesktopMcpResult::text(reply.text, reply.is_error),
                        Some(route),
                    ))
                }
                ToolCallOutcome::Client(call) => {
                    let queued = route.deliver(RouteEvent::ToolCall {
                        request_id: request_id.to_owned(),
                        call,
                    });
                    (!queued).then(|| {
                        (
                            DesktopMcpResult::ToolError {
                                error: "the liftgate turn could not take this tool call".to_owned(),
                            },
                            None,
                        )
                    })
                }
            }
        }
        DesktopMcpOp::ReadResource => Some((
            DesktopMcpResult::ResourceError {
                error: "MCP resources are not served".to_owned(),
            },
            None,
        )),
        DesktopMcpOp::Other => Some((
            DesktopMcpResult::Error {
                error: "unsupported desktop MCP request".to_owned(),
            },
            None,
        )),
    }
}

/// Submits answers once. A reply that may not have arrived fails the turn waiting on it
/// instead of being sent again, which could run a tool's effect twice.
async fn submit(
    worker: &Worker,
    credential: &str,
    answers: Vec<(String, DesktopMcpResult, Option<Arc<Route>>)>,
) {
    let mut frames = Vec::with_capacity(answers.len());
    let mut owners = Vec::new();
    for (request_id, result, owner) in answers {
        let Ok(result_json) = serde_json::to_string(&result) else {
            continue;
        };
        frames.push(UserComputerResponseFrame {
            request_id,
            desktop_mcp_result: Some(DesktopMcpResultFrame { result_json }),
        });
        owners.extend(owner);
    }
    let expected = frames.len();
    let req = SubmitUserComputerResponsesRequest {
        machine_id: worker.machine_id.clone(),
        credential: credential.to_owned(),
        frames,
    };
    let outcome = worker
        .client
        .unary::<SubmitUserComputerResponsesResponse>(
            &worker.cfg(),
            rpc::SUBMIT_USER_COMPUTER_RESPONSES,
            &req,
            SUBMIT_TIMEOUT,
        )
        .await;
    let confirmed = match &outcome {
        Ok((resp, _)) => usize::try_from(resp.accepted_count).is_ok_and(|n| n >= expected),
        Err(_) => false,
    };
    if !confirmed {
        tracing::warn!(instance = %worker.cfg().instance_id, outcome = ?outcome.map(|(r, _)| r.accepted_count), "desktop MCP answers not confirmed");
        for owner in owners {
            owner.fail(GrokBotRuntimeError::ToolAnswerUnconfirmed);
        }
    }
}
