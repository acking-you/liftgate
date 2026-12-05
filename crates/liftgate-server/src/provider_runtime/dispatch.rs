use liftgate_provider_registry::RouteFailure;

use super::*;

/// The environment a stateful provider child (`codex app-server`, `grok`) gets on top of the
/// gateway's: the profile's API key under the driver's variables (when it has one), Codex's
/// upstream base URL, and the effective proxy. Quota probes use the same builder without a key,
/// so they run the CLI exactly as a turn does.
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
    if matches!(profile.driver, ProviderDriverKind::CodexAppServer) {
        let upstream_base = profile
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://api.openai.com/v1");
        env.push(("OPENAI_BASE_URL".to_owned(), upstream_base.to_owned()));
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

/// Unified multi-provider turn dispatcher supporting both Camp A stateful sessions and Camp B stateless HTTP APIs.
#[expect(
    clippy::too_many_arguments,
    reason = "turn entrypoint threads backend, pool, telemetry, runtime config, resolved provider, protocol, and normalized request"
)]
pub async fn execute_provider_aware_turn<B: AcpBackend>(
    backend: Arc<B>,
    pool: Arc<SessionPool>,
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    resolved: ResolvedRequestProvider,
    protocol: TaskProtocol,
    req: NormalizedTurnRequest,
    response_id: String,
) -> Result<ActiveTurnStream, GatewayError> {
    execute_provider_aware_turn_with_affinity(
        backend,
        None,
        pool,
        telemetry,
        cfg,
        resolved,
        protocol,
        req,
        response_id,
        &HeaderMap::new(),
        &[],
        None,
        false,
    )
    .await
}

/// The `agy acp` backend `profile` runs on: its own isolated instance when it keeps its state
/// apart, started on first use.
pub(crate) async fn resolve_agy_instance<B: AcpBackend>(
    agy_backends: &crate::agy_instances::AgyBackendPool<B>,
    registry: &ProviderRuntimeRegistry,
    profile: &ProviderProfileConfig,
    proxy: Option<&ProxyUrl>,
) -> Result<Arc<B>, AcpError> {
    let data_dir = registry.resolved_data_dir(profile);
    agy_backends
        .resolve(profile, data_dir.as_deref(), proxy)
        .await
        .map_err(AcpError::from)
}

/// Members a `route:<id>` request may try: the first and up to seven others.
const MAX_ROUTE_ATTEMPTS: usize = 8;

/// What every attempt of one turn shares.
struct TurnAttempts<'a, B: AcpBackend> {
    agy_backends: Option<Arc<crate::agy_instances::AgyBackendPool<B>>>,
    pool: Arc<SessionPool>,
    telemetry: &'a Arc<TelemetryHub>,
    cfg: &'a GatewayRuntimeConfig,
    protocol: TaskProtocol,
    response_id: String,
    client_keys: Vec<String>,
    /// A stateless harness's first user message, to anchor turn 2+ to this session's provider.
    first_user: Option<(
        Option<liftgate_types::harness_prompt::DetectedHarness>,
        CanonicalMessage,
    )>,
}

impl<B: AcpBackend> TurnAttempts<'_, B> {
    /// Runs one attempt on `resolved` and pins the session to it. A route's attempt holds its first
    /// event back: a failure there comes back as the error, so that another member can take the
    /// turn, and the session is pinned only once something else arrives. Any other request is
    /// pinned before it runs.
    async fn run(
        &self,
        backend: Arc<B>,
        resolved: ResolvedRequestProvider,
        mut req: NormalizedTurnRequest,
        overwrite_pin: bool,
    ) -> Result<ActiveTurnStream, GatewayError> {
        if !resolved.optimization.prompt_distillation {
            req.allow_prompt_distillation = false;
        }
        if let Some(model) = &resolved.pinned_model {
            req.requested_model = Some(model.as_str().to_owned());
        }
        if let Err(err) = apply_hosted_web_policy(&mut req, &resolved) {
            return Err(reject_before_task(
                self.telemetry,
                &resolved,
                self.protocol,
                &req,
                &self.response_id,
                err.into(),
            ));
        }
        let anchor = self
            .first_user
            .clone()
            .map(|(harness, first_user)| Turn1AnchorState {
                harness,
                first_user,
                pinned_resolved: resolved.clone(),
                overwrite_affinity: overwrite_pin,
                acc_text: String::new(),
                acc_thought: String::new(),
                acc_calls: Vec::new(),
            });
        let held_back = resolved.route_id.is_some().then(|| resolved.clone());
        if held_back.is_none() {
            self.pin(&resolved, overwrite_pin);
        }
        let mut stream = self.dispatch(backend, resolved, req).await?;
        let first_event = match held_back {
            Some(resolved) => match stream.rx.recv().await {
                Some(TurnEvent::Failed(source)) => return Err(GatewayError::SharedAcp { source }),
                first => {
                    self.pin(&resolved, overwrite_pin);
                    first
                }
            },
            None => None,
        };
        wrap_turn_stream_with_prefix_and_anchor(&mut stream, first_event, anchor, self.telemetry);
        Ok(stream)
    }

    fn pin(&self, resolved: &ResolvedRequestProvider, overwrite: bool) {
        if !self.client_keys.is_empty() {
            self.telemetry.provider_registry().record_session_affinity(
                &self.client_keys,
                resolved,
                overwrite,
            );
        }
    }

    /// Starts the turn on `resolved`'s driver.
    async fn dispatch(
        &self,
        backend: Arc<B>,
        resolved: ResolvedRequestProvider,
        req: NormalizedTurnRequest,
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
                if !response_id.trim().is_empty() {
                    let own = format!("resp:{}", response_id.trim());
                    if !conversation_keys.contains(&own) {
                        conversation_keys.push(own);
                    }
                }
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
            ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
                execute_stateful_dialect_turn(
                    self.telemetry,
                    self.cfg,
                    resolved,
                    self.protocol,
                    req,
                    response_id,
                )
            }
        }
    }

    /// The backend a failover member's turn runs on: its own `agy` instance, or `fallback`.
    async fn backend_for(
        &self,
        resolved: &ResolvedRequestProvider,
        fallback: Arc<B>,
    ) -> Result<Arc<B>, GatewayError> {
        match (&self.agy_backends, resolved.profile.driver) {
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
                | ProviderDriverKind::GrokAcp,
            ) => Ok(fallback),
        }
    }
}

struct Turn1AnchorState {
    harness: Option<liftgate_types::harness_prompt::DetectedHarness>,
    first_user: CanonicalMessage,
    pinned_resolved: ResolvedRequestProvider,
    overwrite_affinity: bool,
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
                    && let Some(anchor) = compute_conversation_anchor_from_pair(
                        self.harness,
                        &self.first_user,
                        &CanonicalMessage {
                            role: CanonicalRole::Assistant,
                            parts,
                        },
                    )
                {
                    telemetry.provider_registry().record_session_affinity(
                        &[anchor],
                        &self.pinned_resolved,
                        self.overwrite_affinity,
                    );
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

/// Relays the turn's events (`first_event`, held back by a route attempt, ahead of the rest)
/// so that `turn1_anchor` sees them. One slot: the turn's own channel already buffers.
fn wrap_turn_stream_with_prefix_and_anchor(
    turn_stream: &mut ActiveTurnStream,
    first_event: Option<TurnEvent>,
    turn1_anchor: Option<Turn1AnchorState>,
    telemetry: &Arc<TelemetryHub>,
) {
    if first_event.is_none() && turn1_anchor.is_none() {
        return;
    }
    let mut inner_rx = std::mem::replace(&mut turn_stream.rx, {
        let (_tx, rx) = mpsc::channel(1);
        rx
    });
    let (proxy_tx, proxy_rx) = mpsc::channel(1);
    turn_stream.rx = proxy_rx;
    let telemetry_ref = Arc::clone(telemetry);
    tokio::spawn(async move {
        let mut anchor = turn1_anchor;
        if let Some(ev) = first_event {
            if let Some(state) = anchor.as_mut() {
                state.observe(&ev, &telemetry_ref);
            }
            if proxy_tx.send(ev).await.is_err() {
                return;
            }
        }
        while let Some(ev) = inner_rx.recv().await {
            if let Some(state) = anchor.as_mut() {
                state.observe(&ev, &telemetry_ref);
            }
            if proxy_tx.send(ev).await.is_err() {
                break;
            }
        }
    });
}

#[expect(
    clippy::too_many_arguments,
    reason = "top-level turn entrypoint binds per-session provider affinity before dispatching to the selected driver"
)]
pub async fn execute_provider_aware_turn_with_affinity<B: AcpBackend>(
    backend: Arc<B>,
    agy_backends: Option<Arc<crate::agy_instances::AgyBackendPool<B>>>,
    pool: Arc<SessionPool>,
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    resolved: ResolvedRequestProvider,
    protocol: TaskProtocol,
    req: NormalizedTurnRequest,
    response_id: String,
    req_headers: &HeaderMap,
    body_session_keys: &[String],
    conv_anchor: Option<&str>,
    is_explicit_override: bool,
) -> Result<ActiveTurnStream, GatewayError> {
    let mut client_keys = collect_all_session_lookup_keys(
        req_headers,
        body_session_keys,
        req.previous_response_id.as_deref(),
        conv_anchor,
    );
    let has_explicit_client_id = !client_keys.is_empty();
    if matches!(protocol, TaskProtocol::OpenaiResponses) && !response_id.trim().is_empty() {
        client_keys.push(format!("resp:{}", response_id.trim()));
    }
    // For stateless multi-turn harnesses that send neither session headers nor metadata IDs
    // (e.g. Claude Desktop), capture `(User_1, Assistant_1)` at the end of Turn 1 so Turn 2+
    // stays deterministically pinned to this session's provider.
    let first_user =
        (!has_explicit_client_id && conv_anchor.is_none() && req.auxiliary_task.is_none())
            .then(|| first_conversational_user_message(&req.messages).cloned())
            .flatten()
            .map(|first_user| (req.detected_harness, first_user));
    let attempts = TurnAttempts {
        agy_backends,
        pool,
        telemetry,
        cfg,
        protocol,
        response_id,
        client_keys,
        first_user,
    };

    // A `route:<id>` request may move to another member when its member fails before its first
    // byte, on a condition its route lists; any other request makes one attempt.
    let (mut backend, mut resolved, mut tried) = (backend, resolved, Vec::<ProviderId>::new());
    loop {
        let overwrite_pin = is_explicit_override || !tried.is_empty();
        let route_id = resolved.route_id.clone();
        let Some(route_id) = route_id.filter(|_| tried.len() + 1 < MAX_ROUTE_ATTEMPTS) else {
            // The last attempt takes the request itself.
            return attempts.run(backend, resolved, req, overwrite_pin).await;
        };
        let err = match attempts
            .run(
                Arc::clone(&backend),
                resolved.clone(),
                req.clone(),
                overwrite_pin,
            )
            .await
        {
            Ok(stream) => return Ok(stream),
            Err(err) => err,
        };
        let Some(reason) = err.fallback_condition() else {
            return Err(err);
        };
        let session_key = attempts.client_keys.first().map_or("", String::as_str);
        let failure = RouteFailure {
            provider: &resolved.profile.id,
            model: resolved.pinned_model.as_ref(),
            reason,
            session_key,
        };
        let Some(next) = telemetry
            .provider_registry()
            .resolve_route_fallback(&route_id, &failure, &tried, &resolved)
        else {
            return Err(err);
        };
        tracing::warn!(
            route = %route_id,
            from = %resolved.profile.id,
            to = %next.profile.id,
            %reason,
            "route member failed before its first byte; moving to another member"
        );
        telemetry.notify_change();
        backend = attempts.backend_for(&next, backend).await?;
        tried.push(std::mem::replace(&mut resolved, next).profile.id);
    }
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
    if let Some(raw_meta) = headers
        .get("x-codex-turn-metadata")
        .and_then(|v| v.to_str().ok())
        && raw_meta.len() <= 16_384
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_meta)
    {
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
    compute_conversation_anchor_from_pair(harness, first_user, first_assistant)
}

fn compute_conversation_anchor_from_pair(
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
    let digest = liftgate_types::session_key::hash_dialogue_state(&tag_model, &pair);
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
    let digest =
        liftgate_types::session_key::hash_dialogue_state(&tag, std::slice::from_ref(first_user));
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
    conv_anchor: Option<&str>,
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
    if let Some(anchor) = conv_anchor.map(str::trim).filter(|s| !s.is_empty()) {
        let owned = anchor.to_owned();
        if !out.contains(&owned) {
            out.push(owned);
        }
    }
    out
}

pub(super) fn stateful_command(
    resolved: &ResolvedRequestProvider,
    dialect: StatefulDialect,
    effective_native_web_search: bool,
) -> (PathBuf, Vec<String>) {
    let program = resolved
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
        });
    let mut args = if resolved.profile.command_args.is_empty() {
        dialect.default_args_for_program(&program, effective_native_web_search)
    } else {
        resolved.profile.command_args.clone()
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

    (program, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use liftgate_types::provider::{ProviderDriverKind, ProviderId, ProviderProfileConfig};
    use std::path::Path;

    #[test]
    fn stateful_child_env_sets_codex_home_only_for_isolated_instances() {
        let builtin = ProviderProfileConfig::builtin(
            ProviderId::try_new("codex-app-server").unwrap(),
            ProviderDriverKind::CodexAppServer,
        );
        let env_builtin = stateful_child_env(&builtin, None, None, None);
        assert!(
            !env_builtin.iter().any(|(k, _)| k == "CODEX_HOME"),
            "built-in codex-app-server without data_dir must not override CODEX_HOME"
        );

        let isolated = ProviderProfileConfig::builtin(
            ProviderId::try_new("codex-app-server-2").unwrap(),
            ProviderDriverKind::CodexAppServer,
        );
        let custom_dir = Path::new("/tmp/codex-work");
        let env_isolated = stateful_child_env(&isolated, None, None, Some(custom_dir));
        assert!(
            env_isolated
                .iter()
                .any(|(k, v)| k == "CODEX_HOME" && v == &custom_dir.display().to_string()),
            "isolated codex instance must set CODEX_HOME"
        );
    }
}
