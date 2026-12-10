//! One running turn: turns the bot's transcript, previews and tool calls into stream events,
//! and decides when the turn is over.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use liftgate_grok_bot_proto::{
    messages::{
        AgentLiveState, BoxStoreRead, ListTranscriptEntriesRequest, ListTranscriptEntriesResponse,
        PresignBoxStoreReadsRequest, PresignBoxStoreReadsResponse, TranscriptEntry, TranscriptRows,
        rpc,
    },
    transcript::TranscriptBody,
};
use liftgate_provider_stateful::adapters::HostedWebActivity;
use liftgate_tool_parser::{IncrementalToolParser, ParsedStreamItem};
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};
use serde_json::{Map, Value};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    GrokBotStopReason, GrokBotStreamEvent,
    client::UNARY_TIMEOUT,
    error::GrokBotRuntimeError,
    prompt,
    route::{Route, RouteEvent},
    tools::{
        ClientToolCall, ToolBridge, ToolCallOutcome, anthropic_grok_bot_tool_id,
        hosted_web_from_activity, hosted_web_from_row,
    },
    warm::{Previews, SuspendedCall, WarmSession},
    worker::{AgentLease, NotSent, Registration, Worker, suspended_call},
};

/// Parallel tool calls arrive together; the turn suspends this long after the first.
const TOOL_CALL_SETTLE: Duration = Duration::from_millis(15);
/// How long a suspending turn waits for a poll in flight, which may bring more of its calls.
const POLL_SETTLE: Duration = Duration::from_secs(2);
/// After the bot settles, how long the turn waits without news before it ends: rows of its
/// last message can arrive after the settlement.
const SETTLE_GRACE: Duration = Duration::from_millis(250);
/// How long a message still being written may keep a settled turn open.
const SETTLE_MAX: Duration = Duration::from_secs(3);
/// Rounds of XML tool calls answered locally before the turn returns.
const MAX_LOCAL_ROUNDS: u8 = 8;

/// A prepared turn.
pub(crate) struct Turn {
    pub(crate) agent_id: String,
    pub(crate) session_id: String,
    pub(crate) native_mcp: bool,
    pub(crate) native_chat: bool,
    pub(crate) fingerprint: u64,
    pub(crate) tools: Arc<ToolBridge>,
    /// The message whose settlement ends the turn.
    pub(crate) message_id: String,
    pub(crate) baseline_seq: u64,
    pub(crate) previews: Previews,
    pub(crate) turns: u64,
    pub(crate) ephemeral: bool,
    pub(crate) deadline: Instant,
}

type Events = mpsc::Sender<Result<GrokBotStreamEvent, GrokBotRuntimeError>>;

/// Why the turn stopped early.
enum End {
    /// The client went away.
    Client,
    /// The turn failed; `true` when the bot may still be running.
    Failed(GrokBotRuntimeError, bool),
}

/// Runs the turn to its end.
#[expect(
    clippy::too_many_arguments,
    reason = "the parts of one turn, moved into its task"
)]
pub(crate) async fn drive(
    worker: Arc<Worker>,
    turn: Turn,
    (history, anthropic_ids): (Vec<CanonicalMessage>, bool),
    registration: Registration,
    rx: mpsc::Receiver<RouteEvent>,
    lease: AgentLease,
    events: Events,
    cancel: CancellationToken,
) {
    // XML tool calls are parsed only where the bot has no `lg` plugin to call.
    let xml = (!turn.native_chat && !turn.native_mcp && !turn.tools.is_empty())
        .then(|| IncrementalToolParser::new(&prompt::xml_nonce(&turn.session_id), true));
    let mut driver = Driver {
        highest_seq: turn.baseline_seq,
        worker,
        turn,
        history,
        anthropic_ids,
        route: Arc::clone(&registration.route),
        _registration: registration,
        rx,
        lease,
        events,
        cancel,
        text: String::new(),
        calls: Vec::new(),
        suspended: Vec::new(),
        seen_web: HashSet::new(),
        xml,
        parsed: Vec::new(),
        local_results: Vec::new(),
        local_rounds: 0,
        busy: false,
        replied: false,
        streaming: false,
        settled: None,
        coalesce: None,
        grace: None,
        started: Instant::now(),
    };
    let outcome = driver.run().await;
    driver.worker.unregister(&driver.route);
    let last = match outcome {
        Ok(reason) => {
            driver.commit();
            Ok(GrokBotStreamEvent::Completed {
                stop_reason: reason,
            })
        }
        Err(End::Client) => {
            driver
                .worker
                .interrupt(&driver.turn.agent_id, "user_interrupt")
                .await;
            return;
        }
        Err(End::Failed(err, running)) => {
            if running {
                driver
                    .worker
                    .interrupt(&driver.turn.agent_id, "error")
                    .await;
            }
            Err(err)
        }
    };
    // A client that stopped reading must not hold the turn, or a shutdown, forever.
    if let Err(mpsc::error::TrySendError::Full(last)) = driver.events.try_send(last) {
        tokio::select! {
            biased;
            () = driver.cancel.cancelled() => {}
            () = driver.worker.stop.cancelled() => {}
            _ = driver.events.send(last) => {}
        }
    }
}

struct Driver {
    worker: Arc<Worker>,
    turn: Turn,
    history: Vec<CanonicalMessage>,
    anthropic_ids: bool,
    route: Arc<Route>,
    /// Takes the route out if the turn's task is dropped.
    _registration: Registration,
    rx: mpsc::Receiver<RouteEvent>,
    lease: AgentLease,
    events: Events,
    cancel: CancellationToken,
    text: String,
    calls: Vec<ClientToolCall>,
    suspended: Vec<SuspendedCall>,
    seen_web: HashSet<String>,
    highest_seq: u64,
    xml: Option<IncrementalToolParser>,
    parsed: Vec<ParsedStreamItem>,
    local_results: Vec<(String, String, bool)>,
    local_rounds: u8,
    /// The bot ran during this turn.
    busy: bool,
    /// A message was finished since the bot last ran.
    replied: bool,
    /// A message is still being written.
    streaming: bool,
    /// When the run of this turn's message settled.
    settled: Option<Instant>,
    coalesce: Option<Instant>,
    /// When the settled turn ends, unless more arrives first.
    grace: Option<Instant>,
    started: Instant,
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

impl Driver {
    async fn run(&mut self) -> Result<GrokBotStopReason, End> {
        loop {
            let event = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Err(End::Client),
                () = self.worker.stop.cancelled() => return Err(self.stopped()),
                () = self.route.failed().cancelled() => return Err(self.route_failure()),
                () = tokio::time::sleep_until(self.turn.deadline) => return Err(self.timed_out()),
                () = until(self.coalesce) => return self.suspend().await,
                () = until(self.grace) => {
                    // News queued while the timer ran is read first: it may not be quiet yet.
                    if !self.handle_queued().await?
                        && let Some(reason) = self.settle().await?
                    {
                        return Ok(reason);
                    }
                    continue;
                }
                event = self.rx.recv() => event,
            };
            let Some(event) = event else {
                return Err(End::Failed(GrokBotRuntimeError::TranscriptLost, true));
            };
            self.handle(event).await?;
        }
    }

    /// Handles the events already queued; whether there were any.
    async fn handle_queued(&mut self) -> Result<bool, End> {
        let mut any = false;
        while let Ok(event) = self.rx.try_recv() {
            any = true;
            self.handle(event).await?;
        }
        Ok(any)
    }

    fn stopped(&self) -> End {
        End::Failed(
            GrokBotRuntimeError::Stopped {
                instance_id: self.worker.cfg().instance_id.as_str().to_owned(),
            },
            false,
        )
    }

    fn route_failure(&self) -> End {
        End::Failed(
            self.route
                .take_failure()
                .unwrap_or(GrokBotRuntimeError::TranscriptLost),
            true,
        )
    }

    fn timed_out(&self) -> End {
        End::Failed(
            GrokBotRuntimeError::Timeout {
                stage: "turn",
                elapsed_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            },
            true,
        )
    }

    /// Runs `fut` unless the turn ends first.
    async fn guarded<T>(&self, fut: impl Future<Output = T>) -> Result<T, End> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(End::Client),
            () = self.worker.stop.cancelled() => Err(self.stopped()),
            () = self.route.failed().cancelled() => Err(self.route_failure()),
            () = tokio::time::sleep_until(self.turn.deadline) => Err(self.timed_out()),
            value = fut => Ok(value),
        }
    }

    async fn emit(&self, event: GrokBotStreamEvent) -> Result<(), End> {
        match self.guarded(self.events.send(Ok(event))).await? {
            Ok(()) => Ok(()),
            Err(_) => Err(End::Client),
        }
    }

    async fn handle(&mut self, event: RouteEvent) -> Result<(), End> {
        match event {
            RouteEvent::Preview(preview) => {
                if let Some(delta) = self.turn.previews.preview(
                    &preview.entry_id,
                    preview.seq,
                    &preview.text,
                    preview.withdrawn,
                ) {
                    self.quiet();
                    self.text_delta(delta).await?;
                }
                Ok(())
            }
            RouteEvent::Rows(rows) => self.rows(rows).await,
            RouteEvent::Live(live) => self.live(&live).await,
            RouteEvent::TurnFailed(failed) => Err(End::Failed(
                GrokBotRuntimeError::TurnFailed {
                    code: failed.code(),
                    detail: failed.error_details.map(|d| d.error()),
                },
                false,
            )),
            RouteEvent::ToolCall { request_id, call } => {
                // The bot waits on the call: the turn suspends, it does not settle.
                self.grace = None;
                self.suspended
                    .push(suspended_call(request_id, call.call_id.clone()));
                self.coalesce
                    .get_or_insert_with(|| Instant::now() + TOOL_CALL_SETTLE);
                self.client_call(call).await
            }
            RouteEvent::LocalTool(kind) => {
                self.quiet();
                self.emit(GrokBotStreamEvent::ZeroRttLocalTool { kind })
                    .await
            }
            RouteEvent::Cancelled { request_id } => {
                self.suspended.retain(|call| call.request_id != request_id);
                if self.suspended.is_empty() {
                    self.coalesce = None;
                    // A settlement that came while the call waited still ends the turn.
                    self.quiet();
                }
                Ok(())
            }
        }
    }

    /// News after the settlement: the turn waits for a quiet moment again.
    fn quiet(&mut self) {
        if self.settled.is_some() && self.suspended.is_empty() {
            self.grace = Some(Instant::now() + SETTLE_GRACE);
        }
    }

    async fn rows(&mut self, rows: TranscriptRows) -> Result<(), End> {
        for entry in &rows.entries {
            if entry.seq <= self.turn.baseline_seq {
                continue;
            }
            self.quiet();
            self.highest_seq = self.highest_seq.max(entry.updated_seq.max(entry.seq));
            let body = self.guarded(self.body(&rows, entry)).await?;
            let body = match body {
                Ok(Some(body)) => body,
                Ok(None) => continue,
                Err(err) => return Err(End::Failed(err, true)),
            };
            let parsed = TranscriptBody::parse(&body)
                .map_err(|source| End::Failed(GrokBotRuntimeError::Transcript { source }, true))?;
            match parsed {
                TranscriptBody::SendMessage(message) => {
                    let entry_id = [
                        message.id.as_str(),
                        entry.entry_id.as_deref().unwrap_or_default(),
                    ]
                    .into_iter()
                    .find(|id| !id.trim().is_empty())
                    .unwrap_or_default()
                    .to_owned();
                    if let Some(text) = message.text.as_deref()
                        && let Some(delta) =
                            self.turn.previews.row(&entry_id, text, !message.streaming)
                    {
                        self.text_delta(delta).await?;
                    }
                    self.streaming = message.streaming;
                    self.replied |= !message.streaming;
                }
                TranscriptBody::ToolCall(call) => {
                    if let Some(web) = hosted_web_from_row(&call) {
                        self.hosted_web(web).await?;
                    }
                }
                TranscriptBody::Other => {}
            }
        }
        Ok(())
    }

    /// An entry's JSON body: inline, fetched by sequence when omitted, or from blob storage.
    async fn body(
        &self,
        rows: &TranscriptRows,
        entry: &TranscriptEntry,
    ) -> Result<Option<Bytes>, GrokBotRuntimeError> {
        if let Some(body) = entry.body.as_ref().filter(|b| !b.is_empty()) {
            return Ok(Some(body.clone()));
        }
        let nonempty = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let mut blob = nonempty(&entry.blob_hash);
        let (client, cfg) = (&self.worker.client, self.worker.cfg());
        if blob.is_none() && entry.body_omitted {
            let list = ListTranscriptEntriesRequest {
                agent_id: rows.agent_id.clone(),
                generation: (rows.generation > 0).then_some(rows.generation),
                before_seq: Some(entry.seq.saturating_add(1)),
                limit: 1,
                session_id: rows.session_id.clone(),
            };
            let (listed, _) = client
                .unary::<ListTranscriptEntriesResponse>(
                    &cfg,
                    rpc::LIST_TRANSCRIPT_ENTRIES,
                    &list,
                    UNARY_TIMEOUT,
                )
                .await?;
            if let Some(found) = listed.entries.into_iter().find(|e| e.seq == entry.seq) {
                if let Some(body) = found.body.filter(|b| !b.is_empty()) {
                    return Ok(Some(body));
                }
                blob = nonempty(&found.blob_hash);
            }
        }
        let Some(hash) = blob else {
            return if entry.body_omitted {
                Err(GrokBotRuntimeError::Incomplete {
                    rpc: rpc::LIST_TRANSCRIPT_ENTRIES,
                    missing: "the omitted transcript body",
                })
            } else {
                Ok(None)
            };
        };
        let rel_path = if hash.starts_with("blobs/") {
            hash
        } else {
            format!("blobs/{hash}")
        };
        let (presigned, _) = client
            .unary::<PresignBoxStoreReadsResponse>(
                &cfg,
                rpc::PRESIGN_BOX_STORE_READS,
                &PresignBoxStoreReadsRequest {
                    rel_paths: vec![rel_path.clone()],
                },
                UNARY_TIMEOUT,
            )
            .await?;
        let url = presigned
            .instructions
            .iter()
            .find(|read| read.rel_path == rel_path)
            .or_else(|| presigned.instructions.first())
            .map(|read: &BoxStoreRead| read.url.clone())
            .ok_or(GrokBotRuntimeError::Incomplete {
                rpc: rpc::PRESIGN_BOX_STORE_READS,
                missing: "a read URL",
            })?;
        client.get_presigned(&cfg, &url).await.map(Some)
    }

    async fn live(&mut self, live: &AgentLiveState) -> Result<(), End> {
        if let Some(web) = live.activity.as_ref().and_then(hosted_web_from_activity) {
            self.hosted_web(web).await?;
        }
        if live.is_running || live.is_composing_message || live.is_retrying {
            self.busy = true;
            self.replied = false;
            self.settled = None;
            self.grace = None;
            return Ok(());
        }
        // The settlement names the message whose run ended. Without that nonce, a run this
        // turn saw going idle counts.
        let ours = match live.last_turn_settlement.as_ref() {
            Some(s) if !s.client_nonce.is_empty() => s.client_nonce == self.turn.message_id,
            Some(_) | None => self.busy || self.replied,
        };
        if ours && self.settled.is_none() {
            self.settled = Some(Instant::now());
            self.quiet();
        }
        Ok(())
    }

    /// The settled turn has been quiet: it ends, unless a message is still being written.
    async fn settle(&mut self) -> Result<Option<GrokBotStopReason>, End> {
        if self.streaming && self.settled.is_some_and(|at| at.elapsed() < SETTLE_MAX) {
            self.grace = Some(Instant::now() + SETTLE_GRACE);
            return Ok(None);
        }
        self.finish().await
    }

    async fn hosted_web(&mut self, web: HostedWebActivity) -> Result<(), End> {
        if self.seen_web.insert(web.id().to_owned()) {
            self.emit(GrokBotStreamEvent::HostedWeb(web)).await?;
        }
        Ok(())
    }

    async fn text_delta(&mut self, delta: String) -> Result<(), End> {
        let Some(parser) = self.xml.as_mut() else {
            self.text.push_str(&delta);
            return self.emit(GrokBotStreamEvent::TextDelta(delta)).await;
        };
        self.parsed.clear();
        parser.feed(&delta, &mut self.parsed);
        self.flush_parsed().await
    }

    /// Handles what the XML parser recognised: text, and tool calls written as XML.
    async fn flush_parsed(&mut self) -> Result<(), End> {
        for item in std::mem::take(&mut self.parsed) {
            match item {
                ParsedStreamItem::TextDelta(text) => {
                    self.text.push_str(&text);
                    self.emit(GrokBotStreamEvent::TextDelta(text)).await?;
                }
                ParsedStreamItem::ToolCall(call) => {
                    let args = if call.is_raw_input {
                        Map::from_iter([("input".to_owned(), Value::String(call.arguments))])
                    } else {
                        serde_json::from_str::<Map<String, Value>>(&call.arguments)
                            .unwrap_or_default()
                    };
                    let request_id = uuid::Uuid::new_v4().simple().to_string();
                    match self
                        .turn
                        .tools
                        .evaluate(&request_id, &call.name, &args, None)
                    {
                        ToolCallOutcome::Local { result, kind } => {
                            self.emit(GrokBotStreamEvent::ZeroRttLocalTool { kind })
                                .await?;
                            let (text, is_error) = result.into_text();
                            self.local_results
                                .push((format!("call_{request_id}"), text, is_error));
                        }
                        ToolCallOutcome::Client(call) => self.client_call(call).await?,
                    }
                }
                ParsedStreamItem::ToolCallStart { .. }
                | ParsedStreamItem::ToolCallDelta(_)
                | ParsedStreamItem::ToolCallAborted { .. } => {}
            }
        }
        Ok(())
    }

    async fn client_call(&mut self, call: ClientToolCall) -> Result<(), End> {
        self.calls.push(call.clone());
        self.emit(GrokBotStreamEvent::ToolCall {
            id: call.call_id,
            name: call.name,
            arguments_json: call.arguments_json,
            is_custom: call.is_custom,
            patch_repaired: call.patch_repaired,
        })
        .await
    }

    /// The bot settled. Answers XML tool calls served here with another message, else ends
    /// the turn. With client calls too, those answers wait for the client's (see `commit`).
    async fn finish(&mut self) -> Result<Option<GrokBotStopReason>, End> {
        self.grace = None;
        if let Some(parser) = self.xml.as_mut() {
            self.parsed.clear();
            parser.finish(&mut self.parsed);
            self.flush_parsed().await?;
        }
        if self.local_results.is_empty()
            || !self.calls.is_empty()
            || self.local_rounds >= MAX_LOCAL_ROUNDS
        {
            return Ok(Some(self.stop_reason()));
        }
        self.local_rounds = self.local_rounds.saturating_add(1);
        let text = prompt::local_answers(&std::mem::take(&mut self.local_results));
        let ctx = crate::worker::TurnCtx {
            fingerprint: self.turn.fingerprint,
            native_chat: self.turn.native_chat,
            tools: Arc::clone(&self.turn.tools),
            deadline: self.turn.deadline,
        };
        let sent = self
            .guarded(
                self.worker
                    .send(&self.turn.agent_id, &self.turn.session_id, text, &[], &ctx),
            )
            .await?;
        self.turn.message_id = sent.map_err(|NotSent { error, .. }| End::Failed(error, false))?;
        self.xml = Some(IncrementalToolParser::new(
            &prompt::xml_nonce(&self.turn.session_id),
            true,
        ));
        self.busy = false;
        self.replied = false;
        self.streaming = false;
        self.settled = None;
        Ok(None)
    }

    fn stop_reason(&self) -> GrokBotStopReason {
        if self.calls.is_empty() {
            GrokBotStopReason::EndTurn
        } else {
            GrokBotStopReason::ToolUse
        }
    }

    /// The bot waits on tool calls: stop routing, take the calls already queued, and keep
    /// the bot for the turn that brings their results.
    async fn suspend(&mut self) -> Result<GrokBotStopReason, End> {
        // Calls the bot made together can come in the poll after the first one; a poll that
        // hangs holds the turn only so long.
        let mut polling = self.worker.polling.subscribe();
        let polled = async move {
            let _ = polling.wait_for(|busy| !*busy).await;
        };
        let _ = self
            .guarded(tokio::time::timeout(POLL_SETTLE, polled))
            .await?;
        self.worker.unregister(&self.route);
        self.rx.close();
        while let Some(event) = self.rx.recv().await {
            self.handle(event).await?;
        }
        // Text the XML parser still holds back belongs to this turn too.
        if let Some(parser) = self.xml.as_mut() {
            self.parsed.clear();
            parser.finish(&mut self.parsed);
            self.flush_parsed().await?;
        }
        Ok(GrokBotStopReason::ToolUse)
    }

    /// Keeps the bot for the session's next turn (not for auxiliary turns).
    fn commit(&mut self) {
        if self.turn.ephemeral {
            return;
        }
        let mut conversation = std::mem::take(&mut self.history);
        let mut parts = Vec::new();
        if !self.text.trim().is_empty() {
            parts.push(CanonicalPart::Text(std::mem::take(&mut self.text)));
        }
        parts.extend(self.calls.iter().map(|call| CanonicalPart::ToolCall {
            call_id: if self.anthropic_ids {
                anthropic_grok_bot_tool_id(&call.call_id)
            } else {
                call.call_id.clone()
            },
            name: call.name.clone(),
            arguments: call.arguments_json.clone(),
            is_custom: call.is_custom,
        }));
        if conversation.is_empty() {
            return;
        }
        if !parts.is_empty() {
            conversation.push(CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts,
            });
        }
        let session = WarmSession::new(
            self.turn.agent_id.clone(),
            self.turn.session_id.clone(),
            self.turn.native_mcp,
            self.turn.fingerprint,
            self.turn.tools.fingerprint(),
            &conversation,
            self.turn.message_id.clone(),
            self.highest_seq,
            std::mem::take(&mut self.suspended),
            prompt::local_answers(&self.local_results),
            std::mem::take(&mut self.turn.previews),
            self.turn.turns.saturating_add(1),
        );
        self.worker.keep_session(session, &mut self.lease);
    }
}
