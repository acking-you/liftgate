use super::*;
use liftgate_routing::Failure;

/// The environment a stateful provider child (`codex app-server`, `grok`) gets on top of the
/// gateway's: the profile's API key under the driver's variables (when it has one) and the
/// effective proxy. Quota probes use the same builder without a key, so they run the CLI exactly
/// as a turn does.
pub(crate) fn stateful_child_env(
    profile: &ProviderProfileConfig,
    api_key: Option<&str>,
    proxy: Option<&ProxyUrl>,
    data_dir: Option<&Path>,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(key) = api_key {
        for env_name in profile.driver.child_api_key_envs() {
            env.push(((*env_name).to_owned(), key.to_owned()));
        }
    }
    if matches!(profile.driver, ProviderDriverKind::OmpRpc) {
        // No `report_issue` tool, which Oh My Pi's own QA adds beside the caller's tools.
        env.push(("PI_AUTO_QA".to_owned(), "0".to_owned()));
    }
    if matches!(profile.driver, ProviderDriverKind::GrokAcp) {
        let fixed = liftgate_provider_stateful::grok::ENV.iter();
        env.extend(fixed.map(|&(name, value)| (name.to_owned(), value.to_owned())));
    }
    if let Some(dir) = data_dir {
        for var in liftgate_provider_instances::state_dir_vars(profile.driver) {
            env.push(((*var).to_owned(), dir.display().to_string()));
        }
    }
    if let Some(p) = proxy {
        env.push(("HTTPS_PROXY".to_owned(), p.as_str().to_owned()));
        env.push(("HTTP_PROXY".to_owned(), p.as_str().to_owned()));
    }
    env
}

/// The variables kept from the child of an instance that signs in in a directory of its own:
/// those that would point its CLI back at the user's own state, and, when it has no key of its
/// own, the driver's credential variables, so that it never runs on a key exported for another
/// instance or in the gateway's shell. The CLI's default state (the built-in instance) keeps the
/// user's environment, as the CLI would in their shell.
pub(crate) fn inherited_key_envs(
    profile: &ProviderProfileConfig,
    api_key: Option<&str>,
    data_dir: Option<&Path>,
) -> Vec<String> {
    if data_dir.is_none() {
        return Vec::new();
    }
    if api_key.is_none() {
        return liftgate_provider_instances::isolated_login_remove_vars(profile.driver)
            .map(str::to_owned)
            .collect();
    }
    liftgate_provider_instances::PARENT_SESSION_VARS
        .iter()
        .chain(liftgate_provider_instances::state_dir_remove_vars(
            profile.driver,
        ))
        .map(|&name| name.to_owned())
        .collect()
}

/// Upstream definition text of one HTTP wire tool: its grammar when sent as a freeform custom tool.
fn native_wire_definition(tool: &NativeWireTool) -> (ForwardedToolKind, String) {
    if tool.is_custom_freeform {
        let grammar = tool
            .custom_format
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_default();
        (ForwardedToolKind::Custom, grammar)
    } else {
        (ForwardedToolKind::Function, tool.input_schema.to_string())
    }
}

/// Mirrors upstream tool definitions 1:1 for full-context capture when no `lg` catalog was planned.
pub(super) fn plain_forwarded_tools(wire_tools: &[NativeWireTool]) -> Vec<CapturedForwardedTool> {
    wire_tools
        .iter()
        .map(|t| {
            let (kind, input_schema) = native_wire_definition(t);
            CapturedForwardedTool {
                bytes: t
                    .name
                    .len()
                    .saturating_add(t.description.as_deref().map_or(0, str::len))
                    .saturating_add(input_schema.len()),
                name: t.name.clone(),
                role: CatalogWireRole::Direct,
                kind,
                description: t.description.clone(),
                input_schema,
                serves: vec![t.name.clone()],
            }
        })
        .collect()
}

/// Rewrites captured catalog definitions that the HTTP codec sends as freeform custom tools.
pub(super) fn apply_native_wire_kinds(
    tools: &mut [CapturedForwardedTool],
    wire_tools: &[NativeWireTool],
) {
    let custom: HashMap<_, _> = wire_tools
        .iter()
        .filter(|w| w.is_custom_freeform)
        .map(|w| (w.name.as_str(), w))
        .collect();
    for tool in tools {
        if let Some(wire) = custom.get(tool.name.as_str()) {
            let old_schema_bytes = tool.input_schema.len();
            (tool.kind, tool.input_schema) = native_wire_definition(wire);
            tool.bytes = tool
                .bytes
                .saturating_sub(old_schema_bytes)
                .saturating_add(tool.input_schema.len());
        }
    }
}

/// Read the provider's own catalog through the official stdio protocol.
/// No login, thread creation, tool or inference calls. Publish only a complete
/// list so a failed refresh cannot replace a useful catalog with a partial one.
pub(super) async fn discover_codex_models(
    profile: &ProviderProfileConfig,
    program: &Path,
    proxy: Option<&ProxyUrl>,
    data_dir: Option<&Path>,
) -> Result<Vec<ProviderModelEntry>, StatefulRpcError> {
    use liftgate_codex_models::ModelPage;
    use liftgate_provider_stateful::adapters::initialize_codex;

    let peer = StdioRpcPeer::spawn(&StdioSpawnConfig {
        program: program.to_owned(),
        args: if profile.command_args.is_empty() {
            StatefulDialect::CodexAppServer.default_args_for_program(program, false)
        } else {
            profile.command_args.clone()
        },
        cwd: super::pi::session_cwd(),
        env: stateful_child_env(profile, None, proxy, data_dir),
        env_remove: inherited_key_envs(profile, None, data_dir),
        max_line_bytes: 4 * 1024 * 1024,
        framing: RpcFraming::JsonRpc,
    })?;
    initialize_codex(&peer).await?;
    let mut entries = Vec::new();
    let mut cursor = None::<String>;
    for _ in 0..16 {
        let page: ModelPage = peer.request("model/list", &serde_json::json!({
            "limit": 100, "includeHidden": false, "modelProvider": "openai", "cursor": cursor,
        })).await?;
        // Bound older servers that ignore the requested page size.
        if entries.len().saturating_add(page.data.len()) > 1_600 {
            return Ok(Vec::new());
        }
        for item in page.data {
            if item.hidden || ModelId::try_new(&item.id).is_err() {
                continue;
            }
            let native_efforts = item.levels().map(|levels| {
                levels
                    .filter_map(ReasoningEffort::from_effort_str)
                    .collect()
            });
            let (window, compact) = context_limits_for_driver(&item.id, profile.driver);
            entries.push(ProviderModelEntry {
                display_name: if item.display_name.trim().is_empty() {
                    item.id.clone()
                } else {
                    item.display_name
                },
                id: item.id,
                context_window_tokens: window,
                auto_compact_token_limit: compact,
                max_output_tokens: 32_768,
                supports_reasoning: true,
                native_efforts,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            });
        }
        let Some(next) = page.next_cursor.filter(|s| !s.is_empty()) else {
            return Ok(entries);
        };
        if cursor.as_ref() == Some(&next) {
            break;
        }
        cursor = Some(next);
    }
    Ok(Vec::new())
}

pub(super) fn discovered_to_entries(
    driver: ProviderDriverKind,
    models: Vec<DiscoveredHttpModel>,
) -> Vec<ProviderModelEntry> {
    models
        .into_iter()
        .map(|m| {
            let (window, compact) = match m.context_window_tokens {
                Some(window) => (window, window.saturating_mul(85) / 100),
                None => context_limits_for_driver(&m.id, driver),
            };
            ProviderModelEntry {
                display_name: m.display_name.unwrap_or_else(|| m.id.clone()),
                id: m.id,
                context_window_tokens: window,
                auto_compact_token_limit: compact,
                max_output_tokens: m.max_output_tokens.unwrap_or(32_768),
                supports_reasoning: true,
                native_efforts: None,
                supports_vision: true,
                harness_context_window_tokens: None,
                harness_auto_compact_token_limit: None,
            }
        })
        .collect()
}

/// Extracts `<provider_spec>` from `/p/<provider_spec>/...` paths.
#[must_use]
pub fn extract_url_provider_spec(uri_path: &str) -> Option<&str> {
    let rest = uri_path.strip_prefix("/p/")?;
    let (spec, _) = rest.split_once('/')?;
    let trimmed = spec.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// The `agy acp` backend `profile` runs on: its own isolated instance when it keeps its state
/// apart, started on first use.
pub(crate) async fn resolve_agy_instance<B: AcpBackend>(
    agy_backends: &crate::agy_instances::AgyBackendPool<B>,
    registry: &ProviderRuntimeRegistry,
    profile: &ProviderProfileConfig,
    proxy: Option<&ProxyUrl>,
) -> Result<Arc<B>, AcpError> {
    let data_dir =
        registry
            .checked_data_dir(profile)
            .map_err(|err| AcpError::UpstreamAgentTerminated {
                detail: err.to_string(),
            })?;
    agy_backends
        .resolve(profile, data_dir.as_deref(), proxy)
        .await
        .map_err(AcpError::from)
}

/// What every attempt of one turn shares.
struct TurnAttempts<'a, B: AcpBackend> {
    agy_backends: Option<Arc<crate::agy_instances::AgyBackendPool<B>>>,
    pool: Arc<SessionPool>,
    telemetry: &'a Arc<TelemetryHub>,
    cfg: &'a GatewayRuntimeConfig,
    protocol: TaskProtocol,
    response_id: String,
    client_keys: Vec<String>,
    /// A stateless harness's first user message, to remember its session by once turn 1 ends.
    first_user: Option<(
        ResentHistory,
        Option<liftgate_types::harness_prompt::DetectedHarness>,
        CanonicalMessage,
    )>,
}

/// An attempt that did not start streaming, and the class routing judges it by.
struct AttemptFailure {
    error: GatewayError,
    class: Option<ErrorClass>,
    /// How long the upstream asked to be left alone (`Retry-After`).
    retry_after_ms: Option<u64>,
    /// The upstream refused only the served model.
    model_only: bool,
}

impl From<GatewayError> for AttemptFailure {
    fn from(error: GatewayError) -> Self {
        Self {
            class: error.error_class(),
            retry_after_ms: error.retry_after_ms(),
            model_only: error.model_only(),
            error,
        }
    }
}

impl<B: AcpBackend> TurnAttempts<'_, B> {
    /// Starts the turn on `resolved`.
    async fn start(
        &self,
        delivery: Option<Submission>,
        backend: Arc<B>,
        resolved: ResolvedRequestProvider,
        mut req: NormalizedTurnRequest,
    ) -> Result<ActiveTurnStream, GatewayError> {
        if resolved.profile.driver != ProviderDriverKind::ClaudeCode
            && req
                .referenced_scope
                .as_ref()
                .is_some_and(|scope| !scope.shared())
        {
            return Err(GatewayError::PreviousResponseNotFound {
                response_id: "item_reference".into(),
            });
        }
        if !resolved.optimization.prompt_distillation {
            req.allow_prompt_distillation = false;
        }
        if let Some(model) = &resolved.model_override {
            req.requested_model = Some(model.as_str().to_owned());
        }
        if let Err(err) = apply_tool_policy(&mut req, &resolved) {
            return Err(reject_before_task(
                self.telemetry,
                &resolved,
                self.protocol,
                &req,
                &self.response_id,
                err.into(),
            ));
        }
        self.dispatch(backend, resolved, req, delivery).await
    }

    /// Starts the turn and waits for its first event, at most `slow_start_ms`: a failure before
    /// it is the attempt's, so another instance can take the turn.
    async fn start_held(
        &self,
        delivery: Option<Submission>,
        backend: Arc<B>,
        resolved: ResolvedRequestProvider,
        req: NormalizedTurnRequest,
        slow_start_ms: Option<u64>,
    ) -> Result<(ActiveTurnStream, Option<TurnEvent>, u64), AttemptFailure> {
        let started = Instant::now();
        // One deadline covers starting the attempt (a cold upstream session, say) and its first
        // event. Dropping the start or the stream cancels the attempt, as a client that hangs
        // up would.
        let slow = |ms: u64| AttemptFailure {
            error: GatewayError::Acp {
                source: AcpError::TurnTimeout {
                    seconds: (ms / 1_000).max(1),
                },
            },
            class: Some(ErrorClass::SlowStart),
            retry_after_ms: None,
            model_only: false,
        };
        let (stream, first) = match slow_start_ms {
            Some(ms) => {
                let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
                let mut stream = match tokio::time::timeout_at(
                    deadline,
                    self.start(delivery, backend, resolved, req),
                )
                .await
                {
                    Ok(stream) => stream?,
                    Err(_) => return Err(slow(ms)),
                };
                match tokio::time::timeout_at(deadline, stream.rx.recv()).await {
                    Ok(first) => (stream, first),
                    Err(_) => return Err(slow(ms)),
                }
            }
            None => {
                let mut stream = self.start(delivery, backend, resolved, req).await?;
                let first = stream.rx.recv().await;
                (stream, first)
            }
        };
        if let Some(TurnEvent::Failed(source)) = first {
            return Err(GatewayError::SharedAcp { source }.into());
        }
        let first_byte_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok((stream, first, first_byte_ms))
    }

    /// Starts the turn on `resolved`'s driver.
    async fn dispatch(
        &self,
        backend: Arc<B>,
        resolved: ResolvedRequestProvider,
        req: NormalizedTurnRequest,
        delivery: Option<Submission>,
    ) -> Result<ActiveTurnStream, GatewayError> {
        let response_id = self.response_id.clone();
        match resolved.profile.driver {
            ProviderDriverKind::AgyAcp => {
                execute_normalized_turn_with_provider(
                    backend,
                    self.agy_backends.clone(),
                    Arc::clone(&self.pool),
                    self.telemetry,
                    self.cfg,
                    resolved.profile.id.as_str().to_owned(),
                    resolved.route,
                    resolved.optimization,
                    self.protocol,
                    req,
                    response_id,
                )
                .await
            }
            ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini => {
                let mut conversation_keys = self.client_keys.clone();
                if let Some(anchor) = first_message_anchor(req.detected_harness, &req.messages) {
                    conversation_keys.push(anchor);
                }
                execute_stateless_http_turn(
                    self.telemetry,
                    self.cfg,
                    resolved,
                    self.protocol,
                    req,
                    response_id,
                    &conversation_keys,
                )
                .await
            }
            ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp
            | ProviderDriverKind::ClaudeCode
            | ProviderDriverKind::CodeBuddyAcp
            | ProviderDriverKind::PiRpc
            | ProviderDriverKind::OmpRpc => {
                let slot = if ProviderRuntimeRegistry::single_cli() {
                    let permit = liftgate_resource_budget::Permit::wait_for_turn()
                        .await
                        .ok_or_else(GatewayError::gateway_busy)?;
                    // Resolve the matching session before deciding whether
                    // this request needs room for another CLI process.
                    let park = async {
                        if let Some(backends) = &self.agy_backends {
                            self.pool.park_one_idle_worker(backends).await;
                        }
                    };
                    Some((permit, park))
                } else {
                    None
                };
                execute_stateful_dialect_turn(
                    self.telemetry,
                    self.cfg,
                    resolved,
                    self.protocol,
                    req,
                    StatefulAttempt {
                        response_id,
                        delivery,
                    },
                    slot,
                )
                .await
            }
            ProviderDriverKind::GrokBot => {
                execute_chat_turn::<GrokBot>(
                    self.telemetry,
                    self.cfg,
                    resolved,
                    self.protocol,
                    req,
                    response_id,
                )
                .await
            }
            ProviderDriverKind::GeminiApp => {
                execute_chat_turn::<GeminiApp>(
                    self.telemetry,
                    self.cfg,
                    resolved,
                    self.protocol,
                    req,
                    response_id,
                )
                .await
            }
        }
    }

    /// Gives the attempt's account its place under the pool's limit, and then its backend, which
    /// can start its process.
    async fn come_online(
        &self,
        registry: &Arc<ProviderRuntimeRegistry>,
        routed: &mut Routed,
        pick: &Pick,
        resolved: &ResolvedRequestProvider,
        fallback: &Arc<B>,
    ) -> Result<(Arc<B>, liftgate_online_accounts::Turn), GatewayError> {
        let account = registry.begin_turn(routed, pick).await?;
        let backend = self.backend_for(resolved, Arc::clone(fallback)).await?;
        Ok((backend, account))
    }

    /// The backend an attempt's turn runs on: its own `agy` instance, or `fallback`.
    async fn backend_for(
        &self,
        resolved: &ResolvedRequestProvider,
        fallback: Arc<B>,
    ) -> Result<Arc<B>, GatewayError> {
        match (&self.agy_backends, resolved.profile.driver) {
            (None, ProviderDriverKind::AgyAcp) if resolved.profile.local_account.is_some() => {
                Err(ProviderRegistryError::LocalAccountUnavailable.into())
            }
            (Some(agy_backends), ProviderDriverKind::AgyAcp) => Ok(resolve_agy_instance(
                agy_backends,
                &self.telemetry.provider_registry(),
                &resolved.profile,
                resolved.effective_proxy.as_ref(),
            )
            .await?),
            (None, _)
            | (
                Some(_),
                ProviderDriverKind::OpenAiResponses
                | ProviderDriverKind::AnthropicMessages
                | ProviderDriverKind::GoogleGemini
                | ProviderDriverKind::CodexAppServer
                | ProviderDriverKind::GrokAcp
                | ProviderDriverKind::ClaudeCode
                | ProviderDriverKind::CodeBuddyAcp
                | ProviderDriverKind::PiRpc
                | ProviderDriverKind::OmpRpc
                | ProviderDriverKind::GrokBot
                | ProviderDriverKind::GeminiApp,
            ) => Ok(fallback),
        }
    }

    fn anchor(&self) -> Option<Turn1AnchorState> {
        self.first_user
            .clone()
            .map(|(history, harness, first_user)| Turn1AnchorState {
                history,
                harness,
                first_user,
                remember: None,
                session: None,
                acc_text: String::new(),
                acc_thought: String::new(),
                acc_calls: Vec::new(),
            })
    }

    /// Reports a failed attempt to routing, which cools its instance as the graph says, and
    /// returns the pick a transition moves the turn to.
    fn settle(
        &self,
        registry: &ProviderRuntimeRegistry,
        routed: &mut Routed,
        failure: &AttemptFailure,
    ) -> Option<Pick> {
        let class = failure.class?;
        let live = self
            .agy_backends
            .as_deref()
            .map(|pool| pool as &dyn LiveCatalogs);
        let dir = GatewayDirectory::current(registry, live, self.telemetry);
        let failure = Failure {
            class,
            retry_after_ms: failure.retry_after_ms,
            model_only: failure.model_only,
        };
        registry
            .routing()
            .failed(routed, failure, crate::telemetry::unix_timestamp_ms(), &dir)
    }

    /// Tags the turn's telemetry task with its graph, trace and session.
    fn tag(&self, routed: &Routed) {
        self.telemetry
            .tag_task_route(&self.response_id, Some(routed), None);
    }
}

/// Reports a turn's first event to routing when the gateway did not wait for it.
struct RouteObserver {
    registry: Arc<ProviderRuntimeRegistry>,
    /// The turn's instance, when its pool limits how many are online.
    limited: Option<ProviderId>,
    telemetry: Arc<TelemetryHub>,
    routed: Routed,
    optimization: OptimizationPolicy,
    started: Instant,
    response_id: String,
}

impl RouteObserver {
    /// The turn's first event (`None`: it ended without one). What to remember the session by,
    /// when it had no key yet.
    fn first_event(self, event: Option<&TurnEvent>) -> SessionOutcome {
        let now = crate::telemetry::unix_timestamp_ms();
        let routing = self.registry.routing();
        match event {
            Some(TurnEvent::Failed(source)) => {
                let class = crate::error::acp_error_class(source);
                let retry_after_ms = match source.as_ref() {
                    AcpError::UpstreamRateLimited { retry_after_ms, .. }
                    | AcpError::UpstreamQuotaExhausted { retry_after_ms, .. } => *retry_after_ms,
                    _ => None,
                };
                let mut routed = self.routed;
                if let Some(class) = class {
                    let dir = GatewayDirectory::current(&self.registry, None, &self.telemetry);
                    let failure = Failure {
                        class,
                        retry_after_ms,
                        model_only: source.model_only(),
                    };
                    let _ = routing.failed(&mut routed, failure, now, &dir);
                    if let Some(id) = self.limited.filter(|_| class.outlasts_session()) {
                        self.registry.retire_spent(&id);
                    }
                }
                routing.gave_up(routed, class, now);
                SessionOutcome {
                    session: None,
                    remember: None,
                }
            }
            None => {
                routing.gave_up(self.routed, None, now);
                SessionOutcome {
                    session: None,
                    remember: None,
                }
            }
            Some(_) => {
                let first_byte =
                    u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let outcome =
                    routing.succeeded(self.routed, Some(first_byte), now, Some(&self.optimization));
                if let Some(session) = &outcome.session {
                    self.telemetry
                        .tag_task_route(&self.response_id, None, Some(session));
                }
                outcome
            }
        }
    }
}

struct Turn1AnchorState {
    history: ResentHistory,
    harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
    first_user: CanonicalMessage,
    /// What to remember the session by, once its first exchange gives it a key.
    remember: Option<Remember>,
    /// The session the turn created or used (a Responses turn creates one by its response id):
    /// its first exchange becomes a key of it too, for a client that sends no key of its own.
    session: Option<liftgate_routing::SessionId>,
    acc_text: String,
    acc_thought: String,
    acc_calls: Vec<CanonicalPart>,
}
impl Turn1AnchorState {
    fn observe(&mut self, ev: &TurnEvent, telemetry: &TelemetryHub) {
        match ev {
            TurnEvent::TextDelta(d) => self.acc_text.push_str(d),
            TurnEvent::ThoughtDelta(d) => self.acc_thought.push_str(d),
            TurnEvent::ClientToolCall {
                call_id,
                name,
                arguments,
                is_custom,
            } => {
                self.acc_calls.push(CanonicalPart::ToolCall {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                    is_custom: *is_custom,
                });
            }
            TurnEvent::Completed { .. } => {
                let mut parts = Vec::new();
                if !self.acc_thought.is_empty() {
                    parts.push(CanonicalPart::Reasoning(std::mem::take(
                        &mut self.acc_thought,
                    )));
                }
                if !self.acc_text.is_empty() {
                    parts.push(CanonicalPart::Text(std::mem::take(&mut self.acc_text)));
                }
                parts.extend(std::mem::take(&mut self.acc_calls));
                if !parts.is_empty()
                    && (self.session.is_some() || self.remember.is_some())
                    && let Some(anchor) = compute_conversation_anchor_from_pair(
                        self.history,
                        self.harness,
                        &self.first_user,
                        &CanonicalMessage {
                            role: CanonicalRole::Assistant,
                            parts,
                        },
                    )
                {
                    let registry = telemetry.provider_registry();
                    let now = crate::telemetry::unix_timestamp_ms();
                    match (&self.session, self.remember.take()) {
                        (Some(session), _) => {
                            registry.routing().add_keys(session, &[anchor], now);
                        }
                        (None, Some(remember)) => {
                            registry.routing().remember(&remember, &[anchor], now);
                        }
                        (None, None) => {}
                    }
                }
            }
            TurnEvent::ThoughtSignature(_)
            | TurnEvent::RedactedThinking(_)
            | TurnEvent::WebSearch { .. }
            | TurnEvent::WebFetchStart { .. }
            | TurnEvent::WebFetchComplete { .. }
            | TurnEvent::CommentaryBoundary
            | TurnEvent::AnswerComplete
            | TurnEvent::ClientToolCallStart { .. }
            | TurnEvent::ClientToolCallDelta { .. }
            | TurnEvent::Failed(_) => {}
        }
    }
}

/// Relays the turn's events (`first_event`, held back by an attempt that could have failed
/// over, ahead of the rest), so that `observer` reports the first event to routing and
/// `anchor` sees the first exchange. One slot: the turn's own channel already buffers.
fn relay_turn(
    turn_stream: &mut ActiveTurnStream,
    first_event: Option<TurnEvent>,
    anchor: Option<Turn1AnchorState>,
    observer: Option<RouteObserver>,
    telemetry: &Arc<TelemetryHub>,
) {
    if first_event.is_none() && anchor.is_none() && observer.is_none() {
        return;
    }
    let mut inner_rx = std::mem::replace(&mut turn_stream.rx, {
        let (_tx, rx) = mpsc::channel(1);
        rx
    });
    let (proxy_tx, proxy_rx) = mpsc::channel(1);
    turn_stream.rx = proxy_rx;
    let telemetry = Arc::clone(telemetry);
    tokio::spawn(async move {
        let mut anchor = anchor;
        let mut observer = observer;
        let mut open = true;
        if let Some(ev) = first_event {
            if let Some(state) = anchor.as_mut() {
                state.observe(&ev, &telemetry);
            }
            open = proxy_tx.send(ev).await.is_ok();
        }
        while open && let Some(ev) = inner_rx.recv().await {
            if let Some(first) = observer.take() {
                let outcome = first.first_event(Some(&ev));
                if let Some(state) = anchor.as_mut() {
                    state.remember = outcome.remember;
                    state.session = outcome.session;
                }
            }
            if let Some(state) = anchor.as_mut() {
                state.observe(&ev, &telemetry);
            }
            open = proxy_tx.send(ev).await.is_ok();
        }
        if let Some(first) = observer.take() {
            first.first_event(None);
        }
    });
}

/// Runs a routed turn. A pick that could fail over holds its first event back: a failure before
/// it moves the turn to the instance the graph names next, and only a first event commits the
/// session to the instance. Any other pick streams at once and reports its first event to routing
/// as it passes.
#[expect(
    clippy::too_many_arguments,
    reason = "the turn entrypoint threads backends, pools, telemetry, runtime config and the routed turn"
)]
pub async fn execute_provider_aware_turn_with_affinity<B: AcpBackend>(
    backend: Arc<B>,
    agy_backends: Option<Arc<crate::agy_instances::AgyBackendPool<B>>>,
    pool: Arc<SessionPool>,
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    turn: RoutedTurn,
    protocol: TaskProtocol,
    req: NormalizedTurnRequest,
    response_id: String,
) -> Result<ActiveTurnStream, GatewayError> {
    let RoutedTurn {
        mut routed,
        resolved,
        pick,
        requested_policy,
        caller_keys,
        anchored,
    } = turn;
    if matches!(protocol, TaskProtocol::OpenaiResponses) && !response_id.trim().is_empty() {
        routed.add_keys([format!("resp:{}", response_id.trim())]);
    }
    routed.task = Some(response_id.clone());
    // For stateless multi-turn harnesses that send neither session headers nor metadata IDs
    // (e.g. Claude Desktop), the session is remembered by `(User_1, Assistant_1)` once turn 1
    // ends, so turn 2+ finds it.
    let first_user = (!caller_keys && !anchored && req.auxiliary_task.is_none())
        .then(|| first_conversational_user_message(&req.messages).cloned())
        .flatten()
        .map(|first_user| {
            (
                ResentHistory::of(&req.messages),
                req.detected_harness,
                first_user,
            )
        });
    let attempts = TurnAttempts {
        agy_backends,
        pool,
        telemetry,
        cfg,
        protocol,
        response_id: response_id.clone(),
        client_keys: routed.keys.clone(),
        first_user,
    };
    let registry = telemetry.provider_registry();
    let (mut resolved, mut pick) = (Ok(resolved), pick);
    let returning_tools = req
        .messages
        .iter()
        .rev()
        .take_while(|m| m.role != CanonicalRole::Assistant)
        .any(|m| {
            m.parts
                .iter()
                .any(|p| matches!(p, CanonicalPart::ToolResult { .. }))
        });
    loop {
        let mut can_retry = pick.can_fail_over;
        // Starting the pick's instance (an `agy` instance's own backend) is part of its attempt:
        // an instance that cannot start fails over like one that answered with an error.
        let failure = match resolved {
            Err(error) => AttemptFailure::from(error),
            Ok(current) => match attempts
                .come_online(&registry, &mut routed, &pick, &current, &backend)
                .await
            {
                Err(error) => AttemptFailure::from(error),
                // A result belongs to one specific pending MCP request.
                Ok((instance, account))
                    if !pick.can_fail_over
                        || (current.profile.driver == ProviderDriverKind::ClaudeCode
                            && returning_tools) =>
                {
                    let optimization = current.optimization.clone();
                    return match attempts.start(None, instance, current, req).await {
                        Ok(mut stream) => {
                            attempts.tag(&routed);
                            stream.hold(account);
                            let observer = RouteObserver {
                                registry: Arc::clone(&registry),
                                limited: pick.online.is_some().then(|| pick.instance.clone()),
                                telemetry: Arc::clone(telemetry),
                                routed,
                                optimization,
                                started: Instant::now(),
                                response_id: response_id.clone(),
                            };
                            relay_turn(
                                &mut stream,
                                None,
                                attempts.anchor(),
                                Some(observer),
                                telemetry,
                            );
                            Ok(stream)
                        }
                        Err(error) => {
                            let failure = AttemptFailure::from(error);
                            let _ = attempts.settle(&registry, &mut routed, &failure);
                            if pick.online.is_some()
                                && failure.class.is_some_and(ErrorClass::outlasts_session)
                            {
                                registry.retire_spent(&pick.instance);
                            }
                            registry.routing().gave_up(
                                routed,
                                failure.class,
                                crate::telemetry::unix_timestamp_ms(),
                            );
                            Err(failure.error)
                        }
                    };
                }
                Ok((instance, account)) => {
                    let optimization = current.optimization.clone();
                    let delivery = (current.profile.driver == ProviderDriverKind::ClaudeCode)
                        .then(Submission::default);
                    match attempts
                        .start_held(
                            delivery.clone(),
                            instance,
                            current,
                            req.clone(),
                            pick.slow_start_ms,
                        )
                        .await
                    {
                        Ok((mut stream, first, first_byte_ms)) => {
                            attempts.tag(&routed);
                            stream.hold(account);
                            let now = crate::telemetry::unix_timestamp_ms();
                            let outcome = registry.routing().succeeded(
                                routed,
                                Some(first_byte_ms),
                                now,
                                Some(&optimization),
                            );
                            if let Some(session) = &outcome.session {
                                telemetry.tag_task_route(&response_id, None, Some(session));
                            }
                            let mut anchor = attempts.anchor();
                            if let Some(state) = anchor.as_mut() {
                                state.remember = outcome.remember;
                                state.session = outcome.session;
                            }
                            relay_turn(&mut stream, first, anchor, None, telemetry);
                            return Ok(stream);
                        }
                        Err(failure) => {
                            // Even a timeout must atomically exclude the old
                            // worker before the route starts a second attempt.
                            can_retry &= delivery.is_none_or(|gate| gate.claim());
                            failure
                        }
                    }
                }
            },
        };
        let next = attempts.settle(&registry, &mut routed, &failure);
        if pick.online.is_some() && failure.class.is_some_and(ErrorClass::outlasts_session) {
            registry.retire_spent(&pick.instance);
        }
        let Some((class, next)) = failure.class.zip(next).filter(|_| can_retry) else {
            registry.routing().gave_up(
                routed,
                failure.class,
                crate::telemetry::unix_timestamp_ms(),
            );
            return Err(failure.error);
        };
        tracing::warn!(
            route = %routed.graph.id,
            from = %pick.instance,
            to = %next.instance,
            error = %class,
            "a route instance failed before its first byte; moving on"
        );
        telemetry.notify_change();
        resolved = registry.resolve_pick(&routed, &next, requested_policy.clone());
        pick = next;
    }
}

pub(super) fn codex_turn_metadata(headers: &HeaderMap) -> Option<serde_json::Map<String, Value>> {
    let raw = headers.get("x-codex-turn-metadata")?.to_str().ok()?;
    if raw.len() > 16_384 {
        return None;
    }
    serde_json::from_str(raw).ok()
}

/// Extracts ordered session/thread keys from HTTP request headers across Codex CLI/App,
/// Claude Code, OpenCode, Oh My Pi (`omp`), and custom API clients.
#[must_use]
pub fn extract_header_session_keys(headers: &HeaderMap) -> Vec<String> {
    let mut out = Vec::new();
    for (hdr, prefix) in [
        ("x-liftgate-session-id", "sess:id:"),
        ("x-liftgate-session", "sess:id:"),
        ("x-codex-parent-thread-id", "sess:thread:"),
    ] {
        if let Some(val) = headers.get(hdr).and_then(|v| v.to_str().ok()) {
            push_affinity_key(&mut out, prefix, val);
        }
    }
    if let Some(map) = codex_turn_metadata(headers) {
        for (field, prefix) in [
            ("parent_thread_id", "sess:thread:"),
            ("thread_id", "sess:thread:"),
            ("session_id", "sess:id:"),
        ] {
            if let Some(s) = map.get(field).and_then(Value::as_str) {
                push_affinity_key(&mut out, prefix, s);
            }
        }
    }
    for (hdr, prefix) in [
        ("thread-id", "sess:thread:"),
        ("thread_id", "sess:thread:"),
        ("session-id", "sess:id:"),
        ("session_id", "sess:id:"),
        ("x-opencode-session", "sess:id:"),
        ("x-opencode-session-id", "sess:id:"),
        ("x-omp-session", "sess:id:"),
        ("x-omp-session-id", "sess:id:"),
        ("x-pi-session-id", "sess:id:"),
        ("x-dsh-session-id", "sess:id:"),
        ("x-session-affinity", "sess:id:"),
        ("x-claude-session-id", "sess:id:"),
        ("x-session-id", "sess:id:"),
        ("conversation-id", "sess:id:"),
        ("conversation_id", "sess:id:"),
        ("x-conversation-id", "sess:id:"),
    ] {
        if let Some(val) = headers.get(hdr).and_then(|v| v.to_str().ok()) {
            push_affinity_key(&mut out, prefix, val);
        }
    }
    out
}

/// Computes a deterministic `(User_1, Assistant_1)` conversation anchor key when `messages`
/// contains at least one prior assistant turn, binding headerless multi-turn clients (such as
/// Claude Desktop) to their initial provider without colliding across distinct new chats.
#[must_use]
pub fn compute_conversation_anchor_key(
    harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
    messages: &[CanonicalMessage],
) -> Option<String> {
    let (u0_idx, first_user) = messages
        .iter()
        .enumerate()
        .find(|(_, m)| is_conversational_anchor_user_message(m))?;
    let first_assistant = messages
        .get(u0_idx + 1..)?
        .iter()
        .find(|m| m.role == CanonicalRole::Assistant && !m.parts.is_empty())?;
    compute_conversation_anchor_from_pair(
        ResentHistory::of(messages),
        harness,
        first_user,
        first_assistant,
    )
}

fn compute_conversation_anchor_from_pair(
    history: ResentHistory,
    harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
    first_user: &CanonicalMessage,
    first_assistant: &CanonicalMessage,
) -> Option<String> {
    let harness_tag = match harness {
        Some(liftgate_types::harness_prompt::DetectedHarness::Codex) => "anchor-codex",
        Some(liftgate_types::harness_prompt::DetectedHarness::ClaudeCode) => "anchor-claude",
        Some(liftgate_types::harness_prompt::DetectedHarness::OpenCode) => "anchor-opencode",
        Some(liftgate_types::harness_prompt::DetectedHarness::Omp) => "anchor-omp",
        Some(liftgate_types::harness_prompt::DetectedHarness::Pi) => "anchor-pi",
        Some(liftgate_types::harness_prompt::DetectedHarness::Dsh) => "anchor-dsh",
        Some(liftgate_types::harness_prompt::DetectedHarness::Generic) | None => "anchor-generic",
    };
    let tag_model = ModelId::try_new(harness_tag).ok()?;
    let pair = [first_user.clone(), first_assistant.clone()];
    let digest = hash_dialogue_excerpt(history, &tag_model, &pair);
    Some(format!(
        "conv:{}",
        liftgate_types::session_key::format_conversation_hash_hex(&digest)
    ))
}

/// Stable conversation key from the harness and its first conversational user message, for
/// clients that send neither session ids nor `previous_response_id`.
fn first_message_anchor(
    harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
    messages: &[CanonicalMessage],
) -> Option<String> {
    let first_user = first_conversational_user_message(messages)?;
    let tag = ModelId::try_new(match harness {
        Some(h) => h.id(),
        None => "generic",
    })
    .ok()?;
    let digest = hash_dialogue_excerpt(
        ResentHistory::of(messages),
        &tag,
        std::slice::from_ref(first_user),
    );
    Some(format!("first:{}", format_conversation_hash_hex(&digest)))
}

pub(super) const HOSTED_WEB_NOTE: &str = "<web_tools>Use the provider’s built-in web tools for current information. Invoke them directly, not through the workspace orchestrator.</web_tools>";

pub(super) fn response_id_stem(response_id: &str) -> &str {
    response_id
        .strip_prefix("resp_")
        .or_else(|| response_id.strip_prefix("msg_"))
        .unwrap_or(response_id)
}

fn first_conversational_user_message(messages: &[CanonicalMessage]) -> Option<&CanonicalMessage> {
    messages
        .iter()
        .find(|m| is_conversational_anchor_user_message(m))
}

fn is_conversational_anchor_user_message(msg: &CanonicalMessage) -> bool {
    if msg.role != CanonicalRole::User {
        return false;
    }
    msg.parts.iter().any(|p| match p {
        CanonicalPart::Text(t) => {
            let trimmed = t.trim();
            !trimmed.is_empty() && extract_pure_developer_block(trimmed).is_none()
        }
        CanonicalPart::ImageBase64 { .. } => true,
        CanonicalPart::Reasoning(_)
        | CanonicalPart::SignedThinking { .. }
        | CanonicalPart::RedactedThinking { .. }
        | CanonicalPart::ToolCall { .. }
        | CanonicalPart::ToolResult { .. } => false,
    })
}

pub(super) fn collect_all_session_lookup_keys(
    headers: &HeaderMap,
    body_session_keys: &[String],
    previous_response_id: Option<&str>,
) -> Vec<String> {
    let mut out = extract_header_session_keys(headers);
    for k in body_session_keys {
        if !out.contains(k) {
            out.push(k.clone());
        }
    }
    if let Some(prev) = previous_response_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_affinity_key(&mut out, "resp:", prev);
    }
    out
}

pub(super) fn stateful_command(
    resolved: &ResolvedRequestProvider,
    dialect: StatefulDialect,
    effective_native_web_search: bool,
    use_loopback_mcp: bool,
    state_root: Option<&Path>,
) -> (PathBuf, Vec<String>) {
    let program = if matches!(dialect, StatefulDialect::PiRpc) {
        liftgate_executable_path::resolve_pi_binary(resolved.profile.command.as_deref())
            .unwrap_or_else(|| PathBuf::from("pi"))
    } else if matches!(dialect, StatefulDialect::OmpRpc) {
        liftgate_executable_path::resolve_omp_binary(resolved.profile.command.as_deref())
            .unwrap_or_else(|| PathBuf::from("omp"))
    } else {
        resolved
            .profile
            .command
            .clone()
            .or_else(|| {
                resolved
                    .profile
                    .driver
                    .default_binary_name()
                    .and_then(which_in_path)
            })
            .unwrap_or_else(|| {
                PathBuf::from(
                    resolved
                        .profile
                        .driver
                        .default_binary_name()
                        .unwrap_or("codex"),
                )
            })
    };
    let mut args = if !resolved.profile.command_args.is_empty() {
        resolved.profile.command_args.clone()
    } else if dialect == StatefulDialect::CodeBuddyAcp && use_loopback_mcp {
        liftgate_provider_stateful::codebuddy::codebuddy_mcp_args()
    } else {
        dialect.default_args_for_program(&program, effective_native_web_search)
    };
    if resolved.profile.command_args.is_empty()
        && matches!(dialect, StatefulDialect::CodexAppServer)
        && resolved
            .api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    {
        // Store explicit provider API keys strictly in child memory (`AuthCredentialsStoreMode::Ephemeral`),
        // never mutating the caller's `~/.codex/auth.json` or OS keyring.
        args.push("-c".to_owned());
        args.push("cli_auth_credentials_store=\"ephemeral\"".to_owned());
    }
    if matches!(dialect, StatefulDialect::PiRpc) {
        // Custom arguments too: without the bridge the caller's tools never reach the model.
        args.extend(super::pi::bridge_args(state_root));
    }
    if matches!(dialect, StatefulDialect::OmpRpc) {
        args.extend(super::omp::session_args(state_root));
    }

    (program, args)
}
