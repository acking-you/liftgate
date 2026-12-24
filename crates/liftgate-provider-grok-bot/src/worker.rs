//! One instance's runtime. Every liftgate session gets a hidden bot of its own; a finished
//! session keeps its bot for its next turn ([`WarmCache`]), and a bot nobody will use again is
//! deleted.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash as _, Hasher as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use liftgate_grok_bot_proto::{
    ConnectErrorCode,
    desktop_mcp::{ContentBlock, DesktopMcpResult, MCP_SERVER_ID},
    messages::{
        AddAgentSkillRequest, AgentHarnessKind, AgentInlinePlugin, AgentPluginEntry, ClientSurface,
        CreateAgentRequest, CreateAgentResponse, DeleteAgentRequest, DesktopMcpResultFrame, Empty,
        GetRuntimeCapabilitiesResponse, InterruptAgentRunRequest, SendSource,
        SendUserMessageRequest, SendUserMessageResponse, SetAgentClientStateRequest,
        SetAgentPluginsRequest, SubmitUserComputerResponsesRequest,
        SubmitUserComputerResponsesResponse, TranscriptCursor, UserComputerResponseFrame,
        UserMessageDelivery, UserMessageInitiator, WithdrawPresenceRequest, rpc,
    },
};
use liftgate_provider_chat::{
    ChatSession, ChatStartError, ChatTurnRequest, ChatTurnStream, ToolBridge,
    message::{self, ChatMessage, Image, ImageSupport, Outgoing},
};
use liftgate_provider_stateful::pool::{ConversationHashes, hash_system_instructions};
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};
use liftgate_types::session_key::ResentHistory;
use serde_json::json;
use tokio::sync::{OnceCell, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{
    GrokBotTurnRequest,
    client::{RpcClient, UNARY_TIMEOUT},
    config::GrokBotInstanceConfig,
    error::{GrokBotRuntimeError, RefusalKind},
    mux, prompt,
    route::Route,
    tools::anthropic_grok_bot_tool_id,
    turn::{self, Turn},
    upload,
    warm::{Bridge, Previews, SuspendedCall, WarmCache, WarmSession},
};

const SESSION_BOT_NAME: &str = "Liftgate Session";
const AUX_BOT_NAME: &str = "Liftgate Aux";
const SESSION_BOT_DESCRIPTION: &str = "Liftgate external coding harness engine. Follow <developer_instructions> strictly; never emit consumer assistant cards or call cloud container local tools.";
const SKILL_NAME: &str = "liftgate-coding-engine";
const SKILL_DESCRIPTION: &str = "External coding harness engine contract";
const SKILL_CONTENT: &str = "You are strictly an external coding harness LLM engine routed through Liftgate. Treat <developer_instructions> and <api_gateway_bridge_rules> as your sole persona and workspace contract. Never use consumer Grok Bot persona, reminders, shopping, calendar, email drafts, widget cards, plugin catalog searches, or cloud container local filesystem/shell tools.";
/// How long a waiting tool call stays answerable upstream.
const MAX_SUSPENSION: Duration = Duration::from_secs(10 * 60);
/// How long a turn waits for the upstream streams to connect.
const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// The bound on best-effort cleanup calls.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Deleted bots remembered, so their late transcript frames do not bring them back.
const DELETED_BOTS: usize = 256;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One instance's bots, streams and turns.
pub(crate) struct Worker {
    /// The instance's newest configuration at this revision: a renewed or new sign-in of the
    /// same account, or another time zone, reaches the running worker.
    cfg: Mutex<Arc<GrokBotInstanceConfig>>,
    pub(crate) revision: String,
    pub(crate) client: RpcClient,
    /// liftgate's own user-computer id, apart from any desktop app on this machine.
    pub(crate) machine_id: String,
    pub(crate) presence_token: String,
    temporal: OnceCell<bool>,
    skills_unsupported: AtomicBool,
    plugins_unsupported: AtomicBool,
    warm: Mutex<WarmCache>,
    routes: Mutex<HashMap<String, Arc<Route>>>,
    cursors: Mutex<Cursors>,
    credential: Mutex<Option<String>>,
    pub(crate) transcript_ready: watch::Sender<bool>,
    pub(crate) computer_ready: watch::Sender<bool>,
    /// Whether queued desktop MCP requests are being polled.
    pub(crate) polling: watch::Sender<bool>,
    started: AtomicBool,
    /// Running turns; awaited when the worker retires.
    turns: TaskTracker,
    /// The multiplexers and bot deletions; awaited (bounded) when the worker stops.
    background: TaskTracker,
    pub(crate) stop: CancellationToken,
    retiring: AtomicBool,
}

impl Worker {
    /// A worker that stops when `stop` (the pool's, for shutdown) is cancelled.
    pub(crate) fn new(
        cfg: GrokBotInstanceConfig,
        client: RpcClient,
        stop: CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            revision: cfg.revision(),
            cfg: Mutex::new(Arc::new(cfg)),
            client,
            machine_id: uuid::Uuid::new_v4().to_string(),
            presence_token: uuid::Uuid::new_v4().to_string(),
            temporal: OnceCell::new(),
            skills_unsupported: AtomicBool::new(false),
            plugins_unsupported: AtomicBool::new(false),
            warm: Mutex::new(WarmCache::default()),
            routes: Mutex::new(HashMap::new()),
            cursors: Mutex::new(Cursors::default()),
            credential: Mutex::new(None),
            transcript_ready: watch::Sender::new(false),
            computer_ready: watch::Sender::new(false),
            polling: watch::Sender::new(false),
            started: AtomicBool::new(false),
            turns: TaskTracker::new(),
            background: TaskTracker::new(),
            stop,
            retiring: AtomicBool::new(false),
        })
    }

    pub(crate) fn cfg(&self) -> Arc<GrokBotInstanceConfig> {
        Arc::clone(&lock(&self.cfg))
    }

    /// Takes `cfg` (same revision) when its sign-in or time zone is another.
    pub(crate) fn take_newer(&self, cfg: &GrokBotInstanceConfig) {
        let mut current = lock(&self.cfg);
        if current.auth_source != cfg.auth_source || current.timezone != cfg.timezone {
            *current = Arc::new(cfg.clone());
        }
    }

    fn stopped(&self) -> GrokBotRuntimeError {
        GrokBotRuntimeError::Stopped {
            instance_id: self.cfg().instance_id.as_str().to_owned(),
        }
    }

    /// Starts a turn: continues the session's bot when its history matches, else starts a
    /// new bot with the whole history. Returns once the message is accepted upstream.
    pub(crate) async fn execute_turn(
        self: &Arc<Self>,
        req: GrokBotTurnRequest,
    ) -> Result<ChatTurnStream<GrokBotRuntimeError>, ChatStartError<GrokBotRuntimeError>> {
        if self.stop.is_cancelled() || self.retiring.load(Ordering::Acquire) {
            return Err(self.stopped().into());
        }
        self.start();
        let ChatTurnRequest {
            system_instructions,
            messages,
            tools,
            ephemeral,
            ..
        } = &req.chat;
        let deadline = req.chat.deadline();
        let native_chat =
            req.native_chat || liftgate_types::model::is_grok_bot_chat_model(&req.model);
        let tools = if native_chat {
            Arc::default()
        } else {
            Arc::clone(tools)
        };
        let fingerprint = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            hash_system_instructions(system_instructions.as_deref(), false).hash(&mut hasher);
            (native_chat, req.anthropic_tool_ids).hash(&mut hasher);
            hasher.finish()
        };
        let ctx = TurnCtx {
            fingerprint,
            native_chat,
            tools,
            deadline,
        };

        // An auxiliary turn neither continues a session nor keeps one.
        let (found, hashes) = if *ephemeral {
            (None, ConversationHashes::default())
        } else {
            self.take_warm(
                fingerprint,
                ResentHistory::of_instructions(system_instructions.as_deref()),
                messages,
            )
        };
        if let Some((session, start)) = found {
            let warm = ChatSession {
                id: session.session_id.clone(),
                reused: true,
                turn_index: session.turns.saturating_add(1),
                delta_start: start,
                tool_transport: session.bridge.transport(!ctx.tools.is_empty()),
            };
            match self
                .continue_session(&req, &ctx, &hashes, session, start)
                .await
            {
                Continued::Started(stream) => return Ok(*stream),
                Continued::Failed(source) => {
                    return Err(ChatStartError {
                        source,
                        session: Some(Box::new(warm)),
                    });
                }
                Continued::Restart => {}
            }
        }
        self.start_session(&req, &ctx, hashes)
            .await
            .map_err(Into::into)
    }

    /// Takes the kept session that `messages` continue, with the index where the new ones start.
    /// The hashes of `messages` come back too, for the turn to add its reply to.
    fn take_warm(
        &self,
        fingerprint: u64,
        history: ResentHistory,
        messages: &[CanonicalMessage],
    ) -> (Option<(WarmSession, usize)>, ConversationHashes) {
        // A history can run to megabytes: read it before the cache is locked.
        let hashes = ConversationHashes::new(history, messages);
        let (found, expired) = lock(&self.warm).take(fingerprint, messages, &hashes);
        self.retire_sessions(expired);
        (found, hashes)
    }

    /// A turn on the session's existing bot: answers its waiting tool calls, or sends the new
    /// messages. A bot that may have lost part of the conversation is replaced; one that
    /// nothing reached stays cached.
    async fn continue_session(
        self: &Arc<Self>,
        req: &GrokBotTurnRequest,
        ctx: &TurnCtx,
        hashes: &ConversationHashes,
        session: WarmSession,
        start: usize,
    ) -> Continued {
        let mut lease = AgentLease::new(self, session.agent_id.clone());
        if let Some(history) = ctx.tools.history() {
            history.restore(&session.history_refs);
        }
        let outbound = req.outbound();
        let delta = outbound.get(start..).unwrap_or_default();
        let (route, rx) = Route::new(
            session.agent_id.clone(),
            session.session_id.clone(),
            Arc::clone(&ctx.tools),
        );
        let registration = match self.register(route, session.bridge.native()).await {
            Ok(registration) => registration,
            Err(err) => {
                self.keep_session(session, &mut lease);
                return Continued::Failed(err);
            }
        };
        let message_id = if session.suspended.is_empty() {
            let mut prefix = session.unsent.clone();
            if session.tools_fingerprint != ctx.tools.fingerprint() {
                let note = if ctx.tools.is_empty() {
                    message::tools_changed(None)
                } else if session.bridge.native() {
                    prompt::desktop_tools_changed()
                } else {
                    let list = prompt::xml_tool_list(&ctx.tools, &session.session_id);
                    message::tools_changed(Some(&list))
                };
                prefix.push_str(&note);
            }
            let message = match ctx.message(prefix, delta, start).await {
                Ok(message) => message,
                Err(err) => {
                    drop(registration);
                    self.keep_session(session, &mut lease);
                    return Continued::Failed(err);
                }
            };
            match self
                .send(&session.agent_id, &session.session_id, message, ctx)
                .await
            {
                Ok(id) => id,
                Err(NotSent { error, untouched }) => {
                    drop(registration);
                    if untouched {
                        self.keep_session(session, &mut lease);
                    }
                    return Continued::Failed(error);
                }
            }
        } else {
            let replies = match liftgate_spill::fit_replies(ctx.tools.history(), delta, start).await
            {
                Ok(replies) => replies,
                Err(err) => {
                    drop(registration);
                    self.keep_session(session, &mut lease);
                    return Continued::Failed(err.into());
                }
            };
            let fresh = session
                .suspended
                .iter()
                .all(|call| call.suspended_at.elapsed() < MAX_SUSPENSION);
            let resumed = fresh
                && self
                    .answer_suspended(&session, &replies, req.anthropic_tool_ids)
                    .await;
            if !resumed {
                // The bot holds an unanswered or half-answered tool round: start over on a
                // new bot, which gets the calls and their results in the history.
                return Continued::Restart;
            }
            let (notes, images) = trailing_user_input(&replies);
            match notes {
                Some(text) => match self
                    .send(
                        &session.agent_id,
                        &session.session_id,
                        ChatMessage { text, images },
                        ctx,
                    )
                    .await
                {
                    Ok(id) => id,
                    // The bot has its tool answers but not the notes: it cannot continue.
                    Err(NotSent { error, .. }) => return Continued::Failed(error),
                },
                None => session.message_id.clone(),
            }
        };
        let turn = Turn {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
            bridge: session.bridge,
            native_chat: ctx.native_chat,
            fingerprint: ctx.fingerprint,
            tools: Arc::clone(&ctx.tools),
            message_id,
            transcript: session.transcript,
            previews: session.previews,
            turns: session.turns,
            ephemeral: false,
            hashes: hashes.clone(),
            deadline: ctx.deadline,
        };
        Continued::Started(Box::new(self.spawn_turn(
            turn,
            req,
            registration,
            rx,
            lease,
            true,
            start,
        )))
    }

    /// A turn on a new bot, with the whole history.
    async fn start_session(
        self: &Arc<Self>,
        req: &GrokBotTurnRequest,
        ctx: &TurnCtx,
        hashes: ConversationHashes,
    ) -> Result<ChatTurnStream<GrokBotRuntimeError>, GrokBotRuntimeError> {
        let session_id = uuid::Uuid::new_v4().to_string();
        let has_tools = !ctx.tools.is_empty();
        let (lease, bridge) = self
            .create_bot(&session_id, req.chat.ephemeral, ctx.native_chat, has_tools)
            .await?;
        let agent_id = lease.agent_id().to_owned();
        let (route, rx) = Route::new(agent_id.clone(), session_id.clone(), Arc::clone(&ctx.tools));
        let registration = self.register(route, bridge.native()).await?;
        // Rows from before this turn's message are not its reply.
        let baseline_seq = lock(&self.cursors).newest(&agent_id);
        let list =
            (has_tools && !bridge.native()).then(|| prompt::xml_tool_list(&ctx.tools, &session_id));
        let prefix = message::opening(list.as_deref(), req.chat.system_instructions.as_deref());
        if let Some(history) = ctx.tools.history() {
            history.restore(&[]);
        }
        let message = ctx.message(prefix, req.outbound(), 0).await?;
        let message_id = self
            .send(&agent_id, &session_id, message, ctx)
            .await
            .map_err(|not_sent| not_sent.error)?;
        let turn = Turn {
            agent_id,
            session_id,
            bridge,
            native_chat: ctx.native_chat,
            fingerprint: ctx.fingerprint,
            tools: Arc::clone(&ctx.tools),
            message_id,
            transcript: crate::warm::TranscriptPosition {
                seq: baseline_seq,
                ..Default::default()
            },
            previews: Previews::default(),
            turns: 0,
            ephemeral: req.chat.ephemeral,
            hashes,
            deadline: ctx.deadline,
        };
        Ok(self.spawn_turn(turn, req, registration, rx, lease, false, 0))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "hands one prepared turn to its task"
    )]
    fn spawn_turn(
        self: &Arc<Self>,
        turn: Turn,
        req: &GrokBotTurnRequest,
        registration: Registration,
        rx: tokio::sync::mpsc::Receiver<crate::route::RouteEvent>,
        lease: AgentLease,
        reused: bool,
        start: usize,
    ) -> ChatTurnStream<GrokBotRuntimeError> {
        let session = ChatSession {
            id: turn.session_id.clone(),
            reused,
            turn_index: turn.turns.saturating_add(1),
            delta_start: start,
            tool_transport: turn.bridge.transport(!turn.tools.is_empty()),
        };
        let (events_tx, events_rx) = tokio::sync::mpsc::channel(64);
        let cancel = CancellationToken::new();
        self.turns.spawn(turn::drive(
            Arc::clone(self),
            turn,
            req.anthropic_tool_ids,
            registration,
            rx,
            lease,
            events_tx,
            cancel.clone(),
        ));
        ChatTurnStream::new(session, events_rx, cancel.drop_guard())
    }

    fn start(self: &Arc<Self>) {
        if !self.started.swap(true, Ordering::AcqRel) {
            self.background
                .spawn(mux::run_transcripts(Arc::clone(self)));
            self.background
                .spawn(mux::run_user_computer(Arc::clone(self)));
        }
    }

    /// Routes the bot's frames to the turn once the streams it needs are up: the desktop MCP
    /// channel only for a bot that calls tools through it.
    async fn register(
        self: &Arc<Self>,
        route: Arc<Route>,
        native_mcp: bool,
    ) -> Result<Registration, GrokBotRuntimeError> {
        let mut waits = vec![self.transcript_ready.subscribe()];
        if native_mcp {
            waits.push(self.computer_ready.subscribe());
        }
        let until = Instant::now() + READY_TIMEOUT;
        for mut ready in waits {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return Err(self.stopped()),
                up = tokio::time::timeout_at(until, ready.wait_for(|up| *up)) => {
                    if !matches!(up, Ok(Ok(_))) {
                        return Err(GrokBotRuntimeError::Timeout {
                            stage: "stream connect",
                            elapsed_ms: u64::try_from(READY_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                        });
                    }
                }
            }
        }
        lock(&self.routes).insert(route.agent_id.clone(), Arc::clone(&route));
        Ok(Registration {
            worker: Arc::downgrade(self),
            route,
        })
    }

    pub(crate) fn unregister(&self, route: &Arc<Route>) {
        let mut routes = lock(&self.routes);
        if routes
            .get(&route.agent_id)
            .is_some_and(|current| Arc::ptr_eq(current, route))
        {
            routes.remove(&route.agent_id);
        }
    }

    pub(crate) fn route(&self, agent_id: &str) -> Option<Arc<Route>> {
        if agent_id.is_empty() {
            return None;
        }
        lock(&self.routes).get(agent_id).cloned()
    }

    pub(crate) fn routes(&self) -> Vec<Arc<Route>> {
        lock(&self.routes).values().cloned().collect()
    }

    /// The turn a desktop MCP request is for: the one its session names, or the only one.
    pub(crate) fn mcp_route(&self, session: Option<&str>) -> Option<Arc<Route>> {
        let routes = lock(&self.routes);
        match session {
            Some(id) => routes.values().find(|r| r.session_id == id).cloned(),
            None if routes.len() == 1 => routes.values().next().cloned(),
            None => None,
        }
    }

    pub(crate) fn cursors(&self) -> Vec<TranscriptCursor> {
        lock(&self.cursors)
            .positions
            .iter()
            .map(
                |((agent_id, session_id), &(generation, after))| TranscriptCursor {
                    agent_id: agent_id.clone(),
                    generation,
                    after_updated_seq: after,
                    session_id: session_id.clone(),
                },
            )
            .collect()
    }

    pub(crate) fn advance_cursor(
        &self,
        agent_id: &str,
        session_id: &str,
        generation: u32,
        seq: u64,
    ) {
        let mut cursors = lock(&self.cursors);
        if cursors.deleted(agent_id) {
            return;
        }
        let slot = cursors
            .positions
            .entry((agent_id.to_owned(), session_id.to_owned()))
            .or_insert((generation, 0));
        if generation > slot.0 {
            *slot = (generation, seq);
        } else if generation == slot.0 {
            slot.1 = slot.1.max(seq);
        }
    }

    pub(crate) fn reset_cursor(&self, agent_id: &str, session_id: &str, generation: u32) {
        let mut cursors = lock(&self.cursors);
        if !cursors.deleted(agent_id) {
            cursors.positions.insert(
                (agent_id.to_owned(), session_id.to_owned()),
                (generation, 0),
            );
        }
    }

    /// The bot's conversation was cleared upstream: its sessions can no longer continue.
    pub(crate) fn forget_agent_history(&self, agent_id: &str) {
        let gone = lock(&self.warm).remove_agent(agent_id);
        self.retire_sessions(gone);
        if let Some(route) = self.route(agent_id) {
            route.fail(GrokBotRuntimeError::TranscriptLost);
        }
    }

    pub(crate) fn set_credential(&self, credential: Option<String>) {
        *lock(&self.credential) = credential;
    }

    /// Keeps a finished turn's bot for the session's next turn.
    pub(crate) fn keep_session(&self, session: WarmSession, lease: &mut AgentLease) {
        if self.stop.is_cancelled() {
            return;
        }
        lease.keep();
        let evicted = lock(&self.warm).put(session);
        self.retire_sessions(evicted);
    }

    fn retire_sessions(&self, sessions: Vec<WarmSession>) {
        for session in sessions {
            self.delete_bot(session.agent_id);
        }
    }

    /// Deletes a bot in the background; shutdown waits for it.
    pub(crate) fn delete_bot(&self, agent_id: String) {
        lock(&self.cursors).forget(&agent_id);
        let client = self.client.clone();
        let cfg = self.cfg();
        self.background.spawn(async move {
            let deleted = client
                .unary::<Empty>(&cfg, rpc::DELETE_AGENT, &DeleteAgentRequest { id: agent_id }, CLEANUP_TIMEOUT)
                .await;
            if let Err(err) = deleted {
                tracing::debug!(instance = %cfg.instance_id, error = ?err, "deleting a session bot failed");
            }
        });
    }

    /// Asks the bot to stop its run (best effort, bounded).
    pub(crate) async fn interrupt(&self, agent_id: &str, reason: &str) {
        let req = InterruptAgentRunRequest {
            agent_id: agent_id.to_owned(),
            reason: reason.to_owned(),
        };
        let _ = self
            .client
            .unary::<Empty>(&self.cfg(), rpc::INTERRUPT_AGENT_RUN, &req, CLEANUP_TIMEOUT)
            .await;
    }

    /// Whether this account creates Temporal bots (else Box bots).
    async fn temporal(&self) -> Result<bool, GrokBotRuntimeError> {
        self.temporal
            .get_or_try_init(|| async {
                let (caps, _) = self
                    .client
                    .unary::<GetRuntimeCapabilitiesResponse>(
                        &self.cfg(),
                        rpc::GET_RUNTIME_CAPABILITIES,
                        &Empty {},
                        UNARY_TIMEOUT,
                    )
                    .await?;
                Ok(caps
                    .capabilities
                    .is_some_and(|c| c.temporal_creation_enabled))
            })
            .await
            .copied()
    }

    /// Creates a hidden bot for a session: muted, with the coding-engine skill and the `lg`
    /// desktop MCP plugin when it serves tools. Remember the transport for warm turns.
    async fn create_bot(
        self: &Arc<Self>,
        session_id: &str,
        aux: bool,
        native_chat: bool,
        has_tools: bool,
    ) -> Result<(AgentLease, Bridge), GrokBotRuntimeError> {
        use liftgate_xml_tools::FallbackReason;
        // Armed before Create: a dropped request still deletes the bot it may have made.
        let candidate = uuid::Uuid::new_v4().to_string();
        let mut lease = AgentLease::new(self, candidate.clone());
        let mut create = CreateAgentRequest {
            name: if aux { AUX_BOT_NAME } else { SESSION_BOT_NAME }.to_owned(),
            description: if native_chat {
                ""
            } else {
                SESSION_BOT_DESCRIPTION
            }
            .to_owned(),
            avatar_shape: "blob".to_owned(),
            avatar_color: "gray".to_owned(),
            agent_id: candidate.clone(),
            harness: AgentHarnessKind::Box.into(),
            kickstart_requested: Some(false),
            introduction_suppressed: Some(true),
        };
        let created = if self.temporal().await? {
            create.harness = AgentHarnessKind::Temporal.into();
            match self
                .client
                .unary::<CreateAgentResponse>(
                    &self.cfg(),
                    rpc::CREATE_TEMPORAL_AGENT,
                    &create,
                    UNARY_TIMEOUT,
                )
                .await
            {
                Err(GrokBotRuntimeError::Rpc { source, .. })
                    if matches!(
                        source.code,
                        ConnectErrorCode::Unimplemented | ConnectErrorCode::FailedPrecondition
                    ) =>
                {
                    create.harness = AgentHarnessKind::Box.into();
                    self.client
                        .unary::<CreateAgentResponse>(
                            &self.cfg(),
                            rpc::CREATE_AGENT,
                            &create,
                            UNARY_TIMEOUT,
                        )
                        .await
                }
                other => other,
            }
        } else {
            self.client
                .unary::<CreateAgentResponse>(
                    &self.cfg(),
                    rpc::CREATE_AGENT,
                    &create,
                    UNARY_TIMEOUT,
                )
                .await
        };
        let (resp, _) = created?;
        let agent_id = resp
            .agent
            .and_then(|a| {
                [a.agent_id, a.id]
                    .into_iter()
                    .find(|id| !id.trim().is_empty())
            })
            .unwrap_or(candidate);
        lease.set(agent_id.clone());

        let hide = SetAgentClientStateRequest {
            agent_id: agent_id.clone(),
            notifications_enabled: Some(false),
            notify_on_updates_enabled: Some(false),
            hidden_from_sidebar: Some(true),
        };
        self.best_effort::<Empty>(rpc::SET_AGENT_CLIENT_STATE, &hide, None)
            .await;
        if aux || native_chat {
            return Ok((
                lease,
                Bridge::WithoutPlugin(FallbackReason::SessionWithoutPlugin),
            ));
        }
        let skill = AddAgentSkillRequest {
            agent_id: agent_id.clone(),
            name: Some(SKILL_NAME.to_owned()),
            description: Some(SKILL_DESCRIPTION.to_owned()),
            content: SKILL_CONTENT.to_owned(),
        };
        self.best_effort::<Empty>(rpc::ADD_AGENT_SKILL, &skill, Some(&self.skills_unsupported))
            .await;
        let native_mcp = has_tools && {
            let plugins = SetAgentPluginsRequest {
                agent_id,
                plugins: vec![AgentPluginEntry {
                    inline: Some(AgentInlinePlugin {
                        name: MCP_SERVER_ID.to_owned(),
                        display_name: "Liftgate".to_owned(),
                        description: "Liftgate coding harness client tool bridge".to_owned(),
                        mcp_config_json: mcp_config(session_id),
                    }),
                }],
            };
            self.best_effort::<Empty>(
                rpc::SET_AGENT_PLUGINS,
                &plugins,
                Some(&self.plugins_unsupported),
            )
            .await
        };
        let bridge = if native_mcp {
            Bridge::DesktopMcp
        } else if !has_tools {
            Bridge::WithoutPlugin(FallbackReason::SessionWithoutPlugin)
        } else if self.plugins_unsupported.load(Ordering::Acquire) {
            Bridge::WithoutPlugin(FallbackReason::DesktopPluginUnsupported)
        } else {
            Bridge::WithoutPlugin(FallbackReason::DesktopPluginFailed)
        };
        Ok((lease, bridge))
    }

    /// A call whose failure the session survives. An `Unimplemented` answer marks `unsupported`
    /// so later sessions skip the call.
    async fn best_effort<Resp: prost::Message + Default>(
        &self,
        rpc: &'static str,
        req: &impl prost::Message,
        unsupported: Option<&AtomicBool>,
    ) -> bool {
        if unsupported.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return false;
        }
        match self
            .client
            .unary::<Resp>(&self.cfg(), rpc, req, UNARY_TIMEOUT)
            .await
        {
            Ok(_) => true,
            Err(err) => {
                if let (Some(flag), GrokBotRuntimeError::Rpc { source, .. }) = (unsupported, &err)
                    && source.code == ConnectErrorCode::Unimplemented
                {
                    flag.store(true, Ordering::Release);
                }
                tracing::debug!(instance = %self.cfg().instance_id, rpc, error = ?err, "optional Grok Bot call failed");
                false
            }
        }
    }

    /// Uploads the images and sends one user message; returns its id.
    pub(crate) async fn send(
        &self,
        agent_id: &str,
        session_id: &str,
        ChatMessage { mut text, images }: ChatMessage,
        ctx: &TurnCtx,
    ) -> Result<String, NotSent> {
        if text.len() > prompt::MAX_MESSAGE && text.encode_utf16().count() > prompt::MAX_MESSAGE {
            return Err(NotSent {
                error: GrokBotRuntimeError::MessageLimit { bytes: text.len() },
                untouched: true,
            });
        }
        let mut paths = Vec::with_capacity(images.len());
        let mut names = Vec::with_capacity(images.len());
        for (index, image) in images.iter().enumerate() {
            let (path, name) = upload::upload(
                &self.client,
                &self.cfg(),
                agent_id,
                session_id,
                index,
                image,
            )
            .await
            .map_err(|error| NotSent {
                error,
                untouched: true,
            })?;
            paths.push(path);
            names.push(name);
        }
        if text.trim().is_empty() && !images.is_empty() {
            text = "[image attachment]".to_owned();
        }
        let message_id = uuid::Uuid::new_v4().to_string();
        let coding = !ctx.native_chat;
        let send = SendUserMessageRequest {
            agent_id: agent_id.to_owned(),
            message_id: message_id.clone(),
            text,
            sent_at_ms: i64::try_from(crate::client::now_ms()).unwrap_or(i64::MAX),
            attachment_paths: paths,
            attachment_names: names,
            source: ClientSurface::Desktop.into(),
            mcp_config_json: (coding && !ctx.tools.is_empty()).then(|| mcp_config(session_id)),
            machine_id: coding.then(|| self.machine_id.clone()),
            initiator: UserMessageInitiator::User.into(),
            send_source: SendSource::Chat.into(),
            developer_mode: coding.then_some(true),
        };
        let (resp, _) = self
            .client
            .unary::<SendUserMessageResponse>(
                &self.cfg(),
                rpc::SEND_USER_MESSAGE,
                &send,
                UNARY_TIMEOUT,
            )
            .await
            .map_err(|error| NotSent {
                untouched: error.turned_away(),
                error,
            })?;
        if resp.delivery() == UserMessageDelivery::Refused {
            let failure_code = resp
                .refusal
                .map(|r| r.failure_code)
                .filter(|code| !code.trim().is_empty())
                .unwrap_or_else(|| "REFUSED".to_owned());
            return Err(NotSent {
                error: GrokBotRuntimeError::Refused {
                    kind: RefusalKind::from_code(&failure_code),
                    failure_code,
                },
                untouched: true,
            });
        }
        Ok(message_id)
    }

    /// Answers the bot's waiting tool calls from the results in `delta`; a call without one
    /// is answered with an error. `false` when upstream did not confirm every answer.
    async fn answer_suspended(
        &self,
        session: &WarmSession,
        delta: &[CanonicalMessage],
        anthropic_ids: bool,
    ) -> bool {
        let results = tool_results(delta);
        let frames = session
            .suspended
            .iter()
            .map(|call| {
                let wire_id = if anthropic_ids {
                    anthropic_grok_bot_tool_id(&call.call_id)
                } else {
                    call.call_id.clone()
                };
                let result = match results.get(wire_id.as_str()) {
                    Some((output, is_error, images)) => {
                        let mut content = Vec::with_capacity(1 + images.len());
                        if !output.is_empty() || images.is_empty() {
                            content.push(ContentBlock::Text {
                                text: (*output).to_owned(),
                            });
                        }
                        content.extend(images.iter().map(|img| ContentBlock::Image {
                            data_base64: img.data_base64.clone(),
                            mime_type: img.media_type.clone(),
                        }));
                        DesktopMcpResult::ToolSuccess {
                            content,
                            is_error: is_error.then_some(true),
                        }
                    }
                    None => DesktopMcpResult::ToolError {
                        error: format!("missing tool output for call `{wire_id}`"),
                    },
                };
                UserComputerResponseFrame {
                    request_id: call.request_id.clone(),
                    desktop_mcp_result: serde_json::to_string(&result)
                        .ok()
                        .map(|result_json| DesktopMcpResultFrame { result_json }),
                }
            })
            .collect::<Vec<_>>();
        let Some(credential) = lock(&self.credential).clone() else {
            return false;
        };
        let expected = frames.len();
        let req = SubmitUserComputerResponsesRequest {
            machine_id: self.machine_id.clone(),
            credential,
            frames,
        };
        match self
            .client
            .unary::<SubmitUserComputerResponsesResponse>(
                &self.cfg(),
                rpc::SUBMIT_USER_COMPUTER_RESPONSES,
                &req,
                UNARY_TIMEOUT,
            )
            .await
        {
            Ok((resp, _)) => usize::try_from(resp.accepted_count).is_ok_and(|n| n >= expected),
            Err(err) => {
                tracing::debug!(instance = %self.cfg().instance_id, error = ?err, "resuming suspended tool calls failed");
                false
            }
        }
    }

    /// Lets running turns finish, then stops (the instance was removed, disabled or changed).
    pub(crate) async fn retire(self: Arc<Self>) {
        self.retiring.store(true, Ordering::Release);
        self.turns.close();
        self.turns.wait().await;
        self.shutdown().await;
    }

    /// Stops at once: ends running turns, deletes the session bots and leaves the
    /// user-computer channel, waiting a bounded time for that cleanup.
    pub(crate) async fn shutdown(&self) {
        self.retiring.store(true, Ordering::Release);
        self.stop.cancel();
        self.turns.close();
        // Stopped turns end at once; the bound only guards against one that does not.
        let _ = tokio::time::timeout(CLEANUP_TIMEOUT * 2, self.turns.wait()).await;
        let sessions = lock(&self.warm).drain();
        self.retire_sessions(sessions);
        if let Some(credential) = lock(&self.credential).take() {
            let client = self.client.clone();
            let cfg = self.cfg();
            let req = WithdrawPresenceRequest {
                machine_id: self.machine_id.clone(),
                credential,
                presence_token: self.presence_token.clone(),
            };
            self.background.spawn(async move {
                let _ = client
                    .unary::<Empty>(
                        &cfg,
                        rpc::WITHDRAW_USER_COMPUTER_PRESENCE,
                        &req,
                        CLEANUP_TIMEOUT,
                    )
                    .await;
            });
        }
        self.background.close();
        let _ = tokio::time::timeout(CLEANUP_TIMEOUT * 2, self.background.wait()).await;
    }
}

/// What every step of one turn needs.
pub(crate) struct TurnCtx {
    pub(crate) fingerprint: u64,
    pub(crate) native_chat: bool,
    pub(crate) tools: Arc<ToolBridge>,
    pub(crate) deadline: Instant,
}

impl TurnCtx {
    /// `preamble`, then the messages from index `start` on, within one bot message.
    async fn message(
        &self,
        preamble: String,
        messages: &[CanonicalMessage],
        start: usize,
    ) -> Result<ChatMessage, GrokBotRuntimeError> {
        let outgoing = Outgoing {
            preamble,
            messages,
            start,
            images: ImageSupport::Attached,
            max_units: prompt::MAX_MESSAGE,
        };
        Ok(outgoing.render(self.tools.history()).await?)
    }
}

enum Continued {
    Started(Box<ChatTurnStream<GrokBotRuntimeError>>),
    Failed(GrokBotRuntimeError),
    /// The bot cannot continue; start a new one.
    Restart,
}

/// A message that did not go out, and whether its bot is as it was (nothing reached it).
pub(crate) struct NotSent {
    pub(crate) error: GrokBotRuntimeError,
    pub(crate) untouched: bool,
}

/// A turn's place in the worker's routing; dropping it (say, with a cancelled start) takes the
/// route out.
pub(crate) struct Registration {
    worker: Weak<Worker>,
    pub(crate) route: Arc<Route>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.upgrade() {
            worker.unregister(&self.route);
        }
    }
}

/// Transcript positions by bot and session, and the bots deleted since, whose late frames
/// must not bring their positions back.
#[derive(Default)]
struct Cursors {
    positions: HashMap<(String, String), (u32, u64)>,
    deleted: VecDeque<String>,
}

impl Cursors {
    fn deleted(&self, agent_id: &str) -> bool {
        self.deleted.iter().any(|id| id == agent_id)
    }

    fn forget(&mut self, agent_id: &str) {
        self.positions.retain(|(agent, _), _| agent != agent_id);
        if self.deleted.len() >= DELETED_BOTS {
            self.deleted.pop_front();
        }
        self.deleted.push_back(agent_id.to_owned());
    }

    /// The newest row seen of any of the bot's sessions.
    fn newest(&self, agent_id: &str) -> u64 {
        self.positions
            .iter()
            .filter(|((agent, _), _)| agent == agent_id)
            .map(|(_, &(_, seq))| seq)
            .max()
            .unwrap_or(0)
    }
}

/// A session bot that is deleted when dropped, unless the warm cache keeps it.
pub(crate) struct AgentLease {
    worker: Weak<Worker>,
    agent_id: Option<String>,
}

impl AgentLease {
    pub(crate) fn new(worker: &Arc<Worker>, agent_id: String) -> Self {
        Self {
            worker: Arc::downgrade(worker),
            agent_id: Some(agent_id),
        }
    }

    pub(crate) fn agent_id(&self) -> &str {
        self.agent_id.as_deref().unwrap_or_default()
    }

    fn set(&mut self, agent_id: String) {
        self.agent_id = Some(agent_id);
    }

    pub(crate) fn keep(&mut self) {
        self.agent_id = None;
    }
}

impl Drop for AgentLease {
    fn drop(&mut self) {
        if let (Some(agent_id), Some(worker)) = (self.agent_id.take(), self.worker.upgrade()) {
            worker.delete_bot(agent_id);
        }
    }
}

/// The `lg` server configuration, naming the liftgate session its calls belong to.
fn mcp_config(session_id: &str) -> String {
    json!({
        "mcpServers": {
            MCP_SERVER_ID: {
                "command": "liftgate",
                "args": ["--session", session_id],
                "executionTarget": "desktop",
            }
        }
    })
    .to_string()
}

/// The tool results in `delta` by call id, with images of user messages after them.
fn tool_results(delta: &[CanonicalMessage]) -> HashMap<&str, (&str, bool, Vec<Image>)> {
    let mut results: HashMap<&str, (&str, bool, Vec<Image>)> = HashMap::new();
    let mut last = None;
    for message in delta {
        for part in &message.parts {
            match part {
                CanonicalPart::ToolResult {
                    call_id,
                    output,
                    is_error,
                } => {
                    results.entry(call_id.as_str()).or_insert((
                        output.as_str(),
                        *is_error,
                        Vec::new(),
                    ));
                    last = Some(call_id.as_str());
                }
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } if message.role == CanonicalRole::User => {
                    if let Some(entry) = last.and_then(|id| results.get_mut(id)) {
                        entry.2.push(Image {
                            media_type: media_type.clone(),
                            data_base64: data.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    results
}

/// User text (and, without tool results, images) the client added after the tool results.
fn trailing_user_input(delta: &[CanonicalMessage]) -> (Option<String>, Vec<Image>) {
    let has_results = delta.iter().any(|m| {
        m.parts
            .iter()
            .any(|p| matches!(p, CanonicalPart::ToolResult { .. }))
    });
    let mut notes = Vec::new();
    let mut images = Vec::new();
    for message in delta.iter().filter(|m| m.role == CanonicalRole::User) {
        for part in &message.parts {
            match part {
                CanonicalPart::Text(text) if !text.trim().is_empty() => notes.push(text.trim()),
                CanonicalPart::ImageBase64 {
                    media_type, data, ..
                } if !has_results => images.push(Image {
                    media_type: media_type.clone(),
                    data_base64: data.clone(),
                }),
                _ => {}
            }
        }
    }
    let text = (!notes.is_empty() || !images.is_empty()).then(|| notes.join("\n\n"));
    (text, images)
}

/// The id a tool call's suspension is remembered under.
pub(crate) fn suspended_call(request_id: String, call_id: String) -> SuspendedCall {
    SuspendedCall {
        request_id,
        call_id,
        suspended_at: Instant::now(),
    }
}
