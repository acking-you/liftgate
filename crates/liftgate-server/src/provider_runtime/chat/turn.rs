//! A running chat turn as the gateway reports it: to the client in events, to telemetry as a task.

use liftgate_provider_chat::{ChatEnd, ChatEvent, ChatSession, ClientToolCall};

use super::*;

pub(super) struct ChatTurn {
    pub(super) telemetry: Arc<TelemetryHub>,
    pub(super) task: ActiveTaskGuard,
    /// The provider and instance, which name the session in telemetry.
    pub(super) label: String,
    pub(super) req: NormalizedTurnRequest,
    pub(super) response_id: String,
    pub(super) model: ModelId,
    pub(super) timeout: Duration,
    pub(super) tools: ToolPlan,
    /// Where the messages sent stand in the request.
    pub(super) indices: ConversationIndices,
}

/// What the client was given so far.
#[derive(Default)]
struct Given {
    text: String,
    calls: Vec<CanonicalPart>,
    /// Everything the model wrote, its thoughts included.
    bytes: usize,
}

impl ChatTurn {
    /// Relays the events of `stream` to the client in a task of its own.
    pub(super) fn run<E: ChatError>(
        self,
        stream: ChatTurnStream<E>,
        channel_capacity: usize,
    ) -> ActiveTurnStream {
        self.bind(&stream.session);
        let (events, events_rx) = mpsc::channel(channel_capacity);
        let cancel = CancellationToken::new();
        let (model, response_id) = (self.model.clone(), self.response_id.clone());
        let worker = tokio::spawn(self.relay(stream, events, cancel.clone()));
        ActiveTurnStream::from_parts(model, response_id, events_rx, cancel.drop_guard(), worker)
    }

    /// Records a turn that failed before its stream was there.
    pub(super) fn not_started<E: ChatError>(self, failed: ChatStartError<E>) -> GatewayError {
        let err = GatewayError::Acp {
            source: acp_error(&failed.source, &self.model, self.timeout),
        };
        if let Some(session) = &failed.session {
            self.bind(session);
        }
        self.task.fail_with_context(
            err.client_message(),
            Some(diagnostics(
                &self.req,
                &self.indices,
                failed.session.as_deref(),
            )),
        );
        err
    }

    fn bind(&self, session: &ChatSession) {
        self.task.bind_session(
            &format!("{}:{}", self.label, session.id),
            session.reused,
            self.model.as_str(),
        );
        self.tools.attribute(&self.task, session.turn_index);
        self.task.set_tool_transport(session.tool_transport);
    }

    /// Runs to the turn's end or until the client is gone. The stream lives here: dropping it ends
    /// the turn upstream.
    async fn relay<E: ChatError>(
        self,
        mut stream: ChatTurnStream<E>,
        events: mpsc::Sender<TurnEvent>,
        cancel: CancellationToken,
    ) {
        let mut given = Given::default();
        let mut web = HostedWebCalls::default();
        let stem = response_id_stem(&self.response_id).to_owned();
        let ended = loop {
            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                event = stream.next() => event,
            };
            let shown = match event {
                Some(Ok(ChatEvent::Thought(delta))) => {
                    given.bytes += delta.len();
                    self.task.record_thought(&delta);
                    TurnEvent::ThoughtDelta(delta)
                }
                Some(Ok(ChatEvent::Text(delta))) => {
                    given.bytes += delta.len();
                    given.text.push_str(&delta);
                    self.task.record_text(&delta);
                    TurnEvent::TextDelta(delta)
                }
                Some(Ok(ChatEvent::ToolCall(call))) => self.client_call(call, &mut given),
                Some(Ok(ChatEvent::LocalTool(kind))) => {
                    self.local_tool(kind);
                    continue;
                }
                Some(Ok(ChatEvent::HostedWeb(activity, report))) => {
                    web.record(&self.task, &events, &stem, activity, report, None)
                        .await;
                    continue;
                }
                Some(Ok(ChatEvent::Xml(event))) => {
                    self.task.record_xml(event);
                    continue;
                }
                Some(Ok(ChatEvent::Completed(end))) => break Ok(end),
                Some(Err(err)) => break Err(acp_error(&err, &self.model, self.timeout)),
                None => break Err(AcpError::TransportClosed),
            };
            if events.send(shown).await.is_err() {
                return;
            }
        };
        let last = match ended {
            Ok(end) => self.complete(end, given, &stream.session),
            Err(err) => {
                self.task.fail_with_context(
                    err.to_string(),
                    Some(diagnostics(&self.req, &self.indices, Some(&stream.session))),
                );
                TurnEvent::Failed(Arc::new(err))
            }
        };
        let _ = events.send(last).await;
    }

    /// Hands a call to the harness. Its id is the one the client sees, here and in the history.
    fn client_call(&self, call: ClientToolCall, given: &mut Given) -> TurnEvent {
        let ClientToolCall {
            call_id,
            name,
            arguments,
            is_custom,
            patch_repaired,
        } = call;
        given.bytes += name.len() + arguments.len();
        let is_orchestrator = self
            .req
            .client_tools
            .iter()
            .find(|t| t.name == name)
            .is_some_and(is_code_mode_orchestrator_tool);
        self.task.record_client_tool(&name);
        self.task.begin_tool_call(ToolCallStart {
            call_id: call_id.clone(),
            route: ToolCallRoute::ClientRoundtrip,
            wire_tool_name: name.clone(),
            client_tool_name: Some(name.clone()),
            is_orchestrator,
            code_language: is_orchestrator
                .then(|| crate::tool_calls::script_language(is_custom, &arguments))
                .flatten(),
            wire_arguments: arguments.clone(),
            client_arguments: Some(arguments.clone()),
            v4a_auto_repaired: patch_repaired,
        });
        given.calls.push(CanonicalPart::ToolCall {
            call_id: call_id.clone(),
            name: name.clone(),
            arguments: arguments.clone(),
            is_custom,
        });
        TurnEvent::ClientToolCall {
            call_id,
            name,
            arguments,
            is_custom,
        }
    }

    fn local_tool(&self, kind: LocalReplyKind) {
        match kind {
            LocalReplyKind::Search => self.task.record_zero_rtt_search(),
            LocalReplyKind::PreflightError | LocalReplyKind::DisabledTool => {
                self.task.record_zero_rtt_preflight_heal();
            }
            LocalReplyKind::SpillRead => self.task.record_zero_rtt_spill_read(),
        }
    }

    /// Records the end of the turn. Chats report no token counts and the record has none: an
    /// estimate only goes to the client.
    fn complete(self, end: ChatEnd, given: Given, session: &ChatSession) -> TurnEvent {
        let stop_reason = end.stop.as_str().to_owned();
        let usage = end
            .context_bytes
            .map(|context| estimated_usage(context, given.bytes))
            .unwrap_or_default();
        self.save_continuation(given);
        let base_hash = format_conversation_hash_hex(&hash_conversation_state(
            None,
            &self.req.client_tools,
            WebToolBridgeConfig::default(),
            &self.model,
            &self.req.messages,
        ));
        let diagnostics = TurnCompletionDiagnostics {
            base_state_hash_hex: &base_hash,
            reasoning_effort: None,
            web_cfg: WebToolBridgeConfig::default(),
            ..diagnostics(&self.req, &self.indices, Some(session))
        };
        self.task.complete_with_diagnostics(
            stop_reason.clone(),
            AcpUsage::default(),
            Some(diagnostics),
        );
        TurnEvent::Completed {
            replay: None,
            usage,
            stop_reason,
        }
    }

    /// Stores the history a Responses client continues with `previous_response_id`.
    fn save_continuation(&self, given: Given) {
        if self.req.auxiliary_task.is_some() || !self.req.retain_response_history {
            return;
        }
        let mut parts = Vec::with_capacity(given.calls.len().saturating_add(1));
        if !given.text.trim().is_empty() {
            parts.push(CanonicalPart::Text(given.text));
        }
        parts.extend(given.calls);
        let mut messages = self.req.messages.clone();
        if !parts.is_empty() {
            messages.push(CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts,
            });
        }
        self.telemetry.provider_registry().save_continuation(
            self.response_id.clone(),
            StoredResponseContinuation {
                messages,
                developer_slots: self.req.developer_slots.clone(),
                client_tools: self.tools.bridge.client_tools().to_vec(),
                detected_harness: self.tools.detected_harness,
            },
        );
    }
}

/// What telemetry keeps of the request, and of the `session` it reached.
fn diagnostics<'a>(
    req: &'a NormalizedTurnRequest,
    indices: &ConversationIndices,
    session: Option<&ChatSession>,
) -> TurnCompletionDiagnostics<'a> {
    let request = TurnCompletionDiagnostics::for_failure(req, None);
    match session {
        Some(session) => TurnCompletionDiagnostics {
            routing_strategy: if session.reused {
                LowCacheRoutingStrategy::PrefixHash
            } else {
                LowCacheRoutingStrategy::ColdNewSession
            },
            delta_start_index: indices.delta(session.delta_start),
            session_turn_index: session.turn_index,
            ..request
        },
        None => request,
    }
}

/// Token counts from text lengths. A harness that sees no counts never compacts.
fn estimated_usage(context_bytes: usize, output_bytes: usize) -> AcpUsage {
    let tokens = |bytes: usize| u64::try_from(bytes.div_ceil(4)).unwrap_or(u64::MAX);
    AcpUsage {
        input_tokens: tokens(context_bytes),
        output_tokens: tokens(output_bytes),
        total_tokens: tokens(context_bytes.saturating_add(output_bytes)),
        ..AcpUsage::default()
    }
}
