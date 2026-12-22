//! One Gemini App turn task: warm conversation reuse, `StreamGenerate` streaming,
//! incremental XML tool parsing, and timeout/backpressure handling.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex};

use liftgate_gemini_app_proto::request::{Conversation, GenerateRequest};
use liftgate_gemini_app_proto::stream::{StreamEvent, StreamParser};
use liftgate_types::canonical::CanonicalMessage;
use liftgate_xml_tools::{IncrementalToolParser, ParsedStreamItem, XmlBatch, XmlIssue};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::{GeminiAppClient, Utf8Stream};
use crate::config::GeminiAppInstanceConfig;
use crate::error::GeminiAppRuntimeError;
use crate::tools::ToolCatalog;
use crate::{GeminiAppStopReason, GeminiAppStreamEvent, GeminiAppTurnRequest, prompt};

const MAX_WARM_ENTRIES: usize = 64;
const WARM_TTL: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) struct WarmEntry {
    pub(crate) fingerprint: u64,
    pub(crate) sent_messages: Vec<CanonicalMessage>,
    pub(crate) conversation: Conversation,
    pub(crate) session_id: String,
    pub(crate) turns: u64,
    pub(crate) last_used: Instant,
}

pub(crate) struct TurnPrep {
    pub(crate) session_id: String,
    pub(crate) reused_conversation: bool,
    pub(crate) turn_index: u64,
    pub(crate) delta_start_index: usize,
    pub(crate) conversation: Conversation,
    pub(crate) prompt: String,
    pub(crate) catalog: ToolCatalog,
    pub(crate) fingerprint: u64,
}

pub(crate) fn prepare_turn(warm: &Mutex<Vec<WarmEntry>>, req: &GeminiAppTurnRequest) -> TurnPrep {
    let effective_tools = if req.native_chat {
        &[][..]
    } else {
        req.client_tools.as_slice()
    };
    let effective_sys = if req.native_chat {
        None
    } else {
        req.system_instructions.as_deref()
    };

    // Compute fingerprint using a temporary catalog for tool hashing.
    let temp_catalog = ToolCatalog::new(effective_tools, "lg000001");
    let mut hasher = DefaultHasher::new();
    req.native_chat.hash(&mut hasher);
    effective_sys.hash(&mut hasher);
    temp_catalog.fingerprint().hash(&mut hasher);
    let fingerprint = hasher.finish();

    let mut reused = None;
    if !req.ephemeral && !req.native_chat {
        let mut guard = warm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        guard.retain(|e| now.duration_since(e.last_used) < WARM_TTL);
        if let Some(pos) = guard.iter().position(|e| {
            e.fingerprint == fingerprint
                && req.messages.len() > e.sent_messages.len()
                && req.messages[..e.sent_messages.len()] == e.sent_messages
        }) {
            reused = Some(guard.swap_remove(pos));
        }
    }

    if let Some(entry) = reused {
        let delta_start_index = entry.sent_messages.len();
        let delta = &req.messages[delta_start_index..];
        let nonce = prompt::xml_nonce(&entry.session_id);
        let catalog = ToolCatalog::new(effective_tools, &nonce);
        let prompt = prompt::render_delta(delta);
        TurnPrep {
            session_id: entry.session_id,
            reused_conversation: true,
            turn_index: entry.turns + 1,
            delta_start_index,
            conversation: entry.conversation,
            prompt,
            catalog,
            fingerprint,
        }
    } else {
        let session_id = Uuid::new_v4().to_string();
        let nonce = prompt::xml_nonce(&session_id);
        let catalog = ToolCatalog::new(effective_tools, &nonce);
        let contract = prompt::contract(effective_sys, catalog.catalog.as_deref());
        let prompt = prompt::render_new_turn(&contract, &req.messages);
        TurnPrep {
            session_id,
            reused_conversation: false,
            turn_index: 1,
            delta_start_index: 0,
            conversation: Conversation::new(),
            prompt,
            catalog,
            fingerprint,
        }
    }
}

pub(crate) async fn run_turn(
    cfg: GeminiAppInstanceConfig,
    client: Arc<GeminiAppClient>,
    warm: Arc<Mutex<Vec<WarmEntry>>>,
    req: GeminiAppTurnRequest,
    prep: TurnPrep,
    tx: mpsc::Sender<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>,
    cancel: CancellationToken,
) {
    let started = Instant::now();
    let deadline = started + req.timeout;
    let timeout_ms = req.timeout.as_millis() as u64;

    let res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        out = tokio::time::timeout_at(deadline, execute_inner(
            &cfg,
            &client,
            &warm,
            &req,
            prep,
            &tx,
            deadline,
        )) => out,
    };

    match res {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            let _ = tx.try_send(Err(err));
        }
        Err(_) => {
            let _ = tx.try_send(Err(GeminiAppRuntimeError::Timeout {
                stage: "turn",
                elapsed_ms: timeout_ms,
            }));
        }
    }
}

async fn execute_inner(
    cfg: &GeminiAppInstanceConfig,
    client: &GeminiAppClient,
    warm: &Mutex<Vec<WarmEntry>>,
    req: &GeminiAppTurnRequest,
    mut prep: TurnPrep,
    tx: &mpsc::Sender<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>,
    deadline: Instant,
) -> Result<(), GeminiAppRuntimeError> {
    let cookie = cfg.cookie_header()?;
    let boot = client.bootstrap(cfg, &cookie).await?;

    let req_uuid = Uuid::new_v4().to_string().to_uppercase();
    let mut gen_req = if prep.reused_conversation {
        GenerateRequest::continuing(&prep.prompt, &cfg.language, &req_uuid, &prep.conversation)
    } else {
        GenerateRequest::new(&prep.prompt, &cfg.language, &req_uuid)
    };
    gen_req.streaming = true;
    gen_req.extended_thinking = false;

    let mut stream = client
        .open_generate(cfg, &cookie, &boot, &gen_req, deadline)
        .await?;

    let tools_active = !req.native_chat && !prep.catalog.is_empty();
    let nonce = prompt::xml_nonce(&prep.session_id);
    let mut xml_parser = IncrementalToolParser::new(&nonce, true);
    let mut batch = XmlBatch::default();
    let mut utf8 = Utf8Stream::default();
    let mut stream_parser = StreamParser::new();
    let mut saw_text_or_tool = false;
    let mut saw_completed = false;

    while let Some(chunk_text) = stream.next_text(&mut utf8).await? {
        for ev in stream_parser.feed(&chunk_text) {
            match ev {
                StreamEvent::TextDelta { delta, .. } if !delta.is_empty() => {
                    saw_text_or_tool = true;
                    if tools_active {
                        let mut items = Vec::new();
                        xml_parser.feed(&delta, &mut items);
                        process_xml_items(items, &prep.catalog, &mut batch, tx)?;
                    } else {
                        emit(tx, GeminiAppStreamEvent::TextDelta(delta))?;
                    }
                }
                StreamEvent::TextDelta { .. } | StreamEvent::ThoughtDelta { .. } => {}
                StreamEvent::Conversation { metadata, rcid } => {
                    prep.conversation.merge(&metadata, &rcid);
                }
                StreamEvent::Error(code) => {
                    return Err(GeminiAppRuntimeError::Refused { code });
                }
                StreamEvent::Completed => {
                    saw_completed = true;
                }
            }
        }
    }

    for ev in stream_parser.finish() {
        match ev {
            StreamEvent::TextDelta { delta, .. } if !delta.is_empty() => {
                saw_text_or_tool = true;
                if tools_active {
                    let mut items = Vec::new();
                    xml_parser.feed(&delta, &mut items);
                    process_xml_items(items, &prep.catalog, &mut batch, tx)?;
                } else {
                    emit(tx, GeminiAppStreamEvent::TextDelta(delta))?;
                }
            }
            StreamEvent::TextDelta { .. } | StreamEvent::ThoughtDelta { .. } => {}
            StreamEvent::Conversation { metadata, rcid } => {
                prep.conversation.merge(&metadata, &rcid);
            }
            StreamEvent::Error(code) => {
                return Err(GeminiAppRuntimeError::Refused { code });
            }
            StreamEvent::Completed => {
                saw_completed = true;
            }
        }
    }

    if tools_active {
        let mut items = Vec::new();
        xml_parser.finish(&mut items);
        process_xml_items(items, &prep.catalog, &mut batch, tx)?;
    }

    if !saw_completed {
        // The upstream closed the stream before its end-of-stream frame. Whatever arrived
        // before that is a partial reply: it must not be booked as a finished turn, nor kept
        // as warm conversation state for the next one.
        if saw_text_or_tool || !batch.is_empty() || batch.issue().is_some() {
            return Err(GeminiAppRuntimeError::StreamTruncated {
                rpc: "StreamGenerate",
            });
        }
        return Err(GeminiAppRuntimeError::EmptyReply);
    }

    if let Some(issue) = batch.issue() {
        return Err(GeminiAppRuntimeError::InvalidToolBatch {
            reason: issue.reason(),
        });
    }

    let mut emitted_tools = false;
    for (idx, (name, args_map)) in batch.into_calls().enumerate() {
        emitted_tools = true;
        let is_custom = prep.catalog.has_custom(&name);
        let arguments_json = serde_json::to_string(&args_map).unwrap_or_else(|_| "{}".to_owned());
        let id = format!("call_{}_{}", prep.turn_index, idx + 1);
        emit(
            tx,
            GeminiAppStreamEvent::ToolCall {
                id,
                name,
                arguments_json,
                is_custom,
            },
        )?;
    }

    let stop_reason = if emitted_tools {
        GeminiAppStopReason::ToolUse
    } else {
        GeminiAppStopReason::EndTurn
    };

    if !req.ephemeral && !req.native_chat {
        let mut guard = warm
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        guard.retain(|e| now.duration_since(e.last_used) < WARM_TTL);
        if guard.len() >= MAX_WARM_ENTRIES
            && let Some((oldest_idx, _)) = guard.iter().enumerate().min_by_key(|(_, e)| e.last_used)
        {
            guard.swap_remove(oldest_idx);
        }
        guard.push(WarmEntry {
            fingerprint: prep.fingerprint,
            sent_messages: req.messages.clone(),
            conversation: prep.conversation,
            session_id: prep.session_id,
            turns: prep.turn_index,
            last_used: now,
        });
    }

    emit(tx, GeminiAppStreamEvent::Completed { stop_reason })?;
    Ok(())
}

fn process_xml_items(
    items: Vec<ParsedStreamItem>,
    catalog: &ToolCatalog,
    batch: &mut XmlBatch,
    tx: &mpsc::Sender<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>,
) -> Result<(), GeminiAppRuntimeError> {
    for item in items {
        match item {
            ParsedStreamItem::TextDelta(t) => {
                if !t.is_empty() {
                    emit(tx, GeminiAppStreamEvent::TextDelta(t))?;
                }
            }
            ParsedStreamItem::ToolCall(call) => {
                let kind = catalog.kind(&call.name);
                batch.push(call, kind);
            }
            ParsedStreamItem::ToolCallAborted { error, .. } => {
                batch.reject(XmlIssue::from(error));
            }
            ParsedStreamItem::ToolCallStart { .. } | ParsedStreamItem::ToolCallDelta { .. } => {}
        }
    }
    Ok(())
}

fn emit(
    tx: &mpsc::Sender<Result<GeminiAppStreamEvent, GeminiAppRuntimeError>>,
    event: GeminiAppStreamEvent,
) -> Result<(), GeminiAppRuntimeError> {
    match tx.try_send(Ok(event)) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => Err(GeminiAppRuntimeError::Backpressure),
        Err(TrySendError::Closed(_)) => Ok(()),
    }
}
