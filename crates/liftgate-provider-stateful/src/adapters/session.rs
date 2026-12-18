use super::*;

/// `thread/start.config` switches the gateway turns off: the caller harness brings its own
/// environment, permissions, apps, collaboration and skills context, and `codex app-server`'s own
/// versions describe the isolated gateway directory and its read-only sandbox instead.
pub const CODEX_SUPPRESSED_THREAD_CONTEXT: [&str; 5] = [
    "include_permissions_instructions",
    "include_environment_context",
    "include_apps_instructions",
    "include_collaboration_mode_instructions",
    "skills.include_instructions",
];

/// Grok host tools a gateway session never allows (`_meta.agentProfile.disallowedTools`).
pub const GROK_DISALLOWED_TOOLS: [&str; 13] = [
    "enter_plan_mode",
    "exit_plan_mode",
    "ask_user_question",
    "send_feedback",
    "memory_search",
    "memory_get",
    "send_subagent_message",
    "lsp",
    "image_gen",
    "image_edit",
    "image_to_video",
    "reference_to_video",
    "x_search",
];

/// Grok's web tools: disallowed without hosted web search, allowed with it.
pub const GROK_WEB_TOOLS: [&str; 2] = ["web_search", "web_fetch"];

/// Toolset ids Grok keeps its backend search under; the allowlist must name them beside
/// [`GROK_WEB_TOOLS`], since `WebSearch` / `WebFetch` alone silently drop search.
pub const GROK_WEB_TOOLSET_IDS: [&str; 2] = ["WebSearch", "WebFetch"];

/// Tools a gateway session allows Grok (`_meta.agentProfile.tools`): the loopback `lg` MCP server's,
/// and its web tools when hosted web search is on.
#[must_use]
pub fn grok_allowed_tools(enable_native_web_search: bool) -> Vec<&'static str> {
    let mut allowed = vec!["mcp__lg__*"];
    if enable_native_web_search {
        allowed.extend(GROK_WEB_TOOLSET_IDS);
        allowed.extend(GROK_WEB_TOOLS);
    }
    allowed
}

/// Tools a gateway session never allows Grok (`_meta.agentProfile.disallowedTools`).
#[must_use]
pub fn grok_disallowed_tools(enable_native_web_search: bool) -> Vec<&'static str> {
    let mut disallowed = GROK_DISALLOWED_TOOLS.to_vec();
    if !enable_native_web_search {
        disallowed.extend(GROK_WEB_TOOLS);
    }
    disallowed
}

/// Server-initiated JSON-RPC tool-call request held open across HTTP turns while the client executes the tool.
#[derive(Clone, Debug)]
pub struct PendingRpcToolCall {
    pub call_id: String,
    pub req_id: Value,
    pub tool_name: String,
}

/// Client-supplied tool execution result delivered back into a suspended stateful session.
#[derive(Clone, Debug)]
pub struct ResumedToolOutput {
    pub call_id: String,
    pub output: String,
    pub is_error: bool,
    pub images: Vec<StatefulInputImage>,
}

/// Live dialect session handle established after `initialize` + `thread/start` or `session/new`.
#[derive(Clone, Debug)]
pub enum DialectSessionHandle {
    Codex {
        thread_id: String,
        active_model: String,
        enable_native_web_search: bool,
        /// Last cumulative `tokenUsage.total` seen on this thread; per-turn usage is the delta.
        usage_baseline: AcpUsage,
    },
    GrokAcp {
        session_id: String,
        active_model: String,
        available_models: Vec<String>,
        effort_options: Vec<String>,
        effort_config_id: Option<&'static str>,
        active_effort: Option<ReasoningEffort>,
        used_meta_system_override: bool,
        /// `(model id, display name)` of the models the agent listed with a name.
        model_names: Vec<(String, String)>,
        /// CodeBuddy's models as it lists them, with their limits.
        codebuddy_models: Vec<crate::codebuddy::CodeBuddyModel>,
        /// Absent for Grok. Retained across a suspended ACP prompt.
        codebuddy_tools: Option<crate::codebuddy::McpTurn>,
        /// The model the agent had selected when the session opened: the one CodeBuddy's
        /// stand-in id (`codebuddy-default`) names.
        cli_model: Option<String>,
    },
    PiRpc {
        session_id: String,
        active_provider: String,
        active_model: String,
        available_models: Vec<liftgate_pi_catalog::PiRpcModelDescriptor>,
        /// The token and nonce `/lg_sync` needs.
        sync: PiSync,
        /// Whether the session's system prompt reached the bridge.
        synced_system: bool,
        /// The hash of the tool list the bridge last registered.
        synced_tools: u64,
    },
    OmpRpc {
        session_id: String,
        active_provider: String,
        active_model: String,
        available_models: Vec<liftgate_pi_catalog::PiRpcModelDescriptor>,
        /// The token and nonce `/lg_sync` needs.
        sync: PiSync,
        /// Whether the session's system prompt reached the bridge.
        synced_system: bool,
        /// The hash of the tool list `set_host_tools` last registered.
        synced_tools: u64,
        /// The id of the session's latest `prompt`, which the `prompt_result` that ends its run
        /// names.
        active_prompt: Option<String>,
    },
}

impl DialectSessionHandle {
    #[must_use]
    pub fn remote_id(&self) -> &str {
        match self {
            Self::Codex { thread_id, .. } => thread_id,
            Self::GrokAcp { session_id, .. }
            | Self::PiRpc { session_id, .. }
            | Self::OmpRpc { session_id, .. } => session_id,
        }
    }

    /// The models an ACP agent listed for the session, with their names when it gave them.
    #[must_use]
    pub fn acp_models(&self) -> Vec<(String, Option<String>)> {
        match self {
            Self::Codex { .. } | Self::PiRpc { .. } | Self::OmpRpc { .. } => Vec::new(),
            Self::GrokAcp {
                available_models,
                model_names,
                ..
            } => available_models
                .iter()
                .map(|id| {
                    let name = model_names
                        .iter()
                        .find(|(named, _)| named == id)
                        .map(|(_, name)| name.clone());
                    (id.clone(), name)
                })
                .collect(),
        }
    }

    /// CodeBuddy's models as it listed them, and the one its CLI had selected.
    #[must_use]
    pub fn codebuddy_catalog(&self) -> (&[crate::codebuddy::CodeBuddyModel], Option<&str>) {
        match self {
            Self::GrokAcp {
                codebuddy_models,
                cli_model,
                ..
            } => (codebuddy_models, cli_model.as_deref()),
            Self::Codex { .. } | Self::PiRpc { .. } | Self::OmpRpc { .. } => (&[], None),
        }
    }

    #[must_use]
    pub fn active_model(&self) -> &str {
        match self {
            Self::Codex { active_model, .. }
            | Self::GrokAcp { active_model, .. }
            | Self::PiRpc { active_model, .. }
            | Self::OmpRpc { active_model, .. } => active_model,
        }
    }
}

/// Suspension state returned at the end of a turn step when the session remains warm.
#[derive(Debug)]
pub enum DialectTurnOutcome {
    /// Turn finished cleanly (`end_turn`, `max_tokens`, etc.); session is idle at a turn boundary.
    CompletedIdle,
    /// `codex app-server` is paused awaiting `DynamicToolCallResponse` on `pending` JSON-RPC request IDs.
    SuspendedCodexTools { pending: Vec<PendingRpcToolCall> },
    /// `grok-acp` `session/prompt` remains in flight awaiting loopback MCP or stdio tool replies.
    SuspendedAcpPrompt {
        prompt_rx: oneshot::Receiver<Result<Value, StatefulRpcError>>,
        pending_rpc: Vec<PendingRpcToolCall>,
    },
    /// `pi --mode rpc` is paused inside `ctx.ui.input("__liftgate_tool_call__", ...)` awaiting `extension_ui_response`.
    SuspendedPiTools { pending: Vec<PendingRpcToolCall> },
    /// `omp --mode rpc` waits for the `host_tool_result` of each `host_tool_call`.
    SuspendedOmpTools { pending: Vec<PendingRpcToolCall> },
}

/// Executes a single turn over a spawned stateful stdio peer, streaming events to events_tx.
pub async fn run_turn_on_spawned_peer(
    spawn_cfg: &StdioSpawnConfig,
    input: &StatefulTurnInput,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
) -> Result<(), StatefulRpcError> {
    run_turn_on_spawned_peer_with_handler(spawn_cfg, input, events_tx, |_, _| async {
        DynamicToolDisposition::SuspendToClient
    })
    .await
}

/// Executes a single turn over a spawned stateful stdio peer with a custom in-band tool handler.
pub async fn run_turn_on_spawned_peer_with_handler<F, Fut>(
    spawn_cfg: &StdioSpawnConfig,
    input: &StatefulTurnInput,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    mut on_tool_call: F,
) -> Result<(), StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let peer = StdioRpcPeer::spawn(spawn_cfg)?;
    run_turn_on_peer_with_handler(&peer, input, events_tx, &mut on_tool_call).await
}

/// Executes a single turn over an already-connected [`StdioRpcPeer`] (enabling deterministic duplex unit tests).
pub async fn run_turn_on_peer(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
) -> Result<(), StatefulRpcError> {
    run_turn_on_peer_with_handler(peer, input, events_tx, |_, _| async {
        DynamicToolDisposition::SuspendToClient
    })
    .await
}

/// Executes a single turn over an already-connected [`StdioRpcPeer`] with an in-band tool-call handler.
pub async fn run_turn_on_peer_with_handler<F, Fut>(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    mut on_tool_call: F,
) -> Result<(), StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    let custom_names: HashSet<String> = input
        .dynamic_tools
        .iter()
        .filter(|t| t.is_custom_freeform)
        .map(|t| t.name.clone())
        .collect();
    let mut handle = start_dialect_session(peer, input, true, false).await?;
    let (_never_tx, mut never_rx) = watch::channel(false);
    let outcome = execute_session_turn_step(
        peer,
        &mut handle,
        &custom_names,
        &input.model,
        input.effort,
        input.system_instructions.as_deref(),
        &input.prompt_text,
        &input.images,
        events_tx,
        &mut never_rx,
        &mut on_tool_call,
    )
    .await?;

    match outcome {
        DialectTurnOutcome::CompletedIdle => {}
        DialectTurnOutcome::SuspendedCodexTools { .. } => {
            let _ = peer
                .notify("turn/interrupt", &json!({ "threadId": handle.remote_id() }))
                .await;
        }
        DialectTurnOutcome::SuspendedAcpPrompt { .. } => {
            let _ = peer
                .notify(
                    "session/cancel",
                    &json!({ "sessionId": handle.remote_id() }),
                )
                .await;
        }
        DialectTurnOutcome::SuspendedPiTools { pending } => {
            pi::abandon_pi_tools(peer, pending).await;
        }
        DialectTurnOutcome::SuspendedOmpTools { pending } => {
            omp::abandon_omp_tools(peer, pending).await;
        }
    }
    Ok(())
}

fn build_codex_thread_config(
    mcp_servers: &[McpServerConfig],
    enable_native_web_search: bool,
) -> Value {
    let mut cfg = serde_json::Map::new();
    // Pin upstream model_provider to `openai` so `codex app-server` never loops back into
    // Liftgate when the user's global `~/.codex/config.toml` has `model_provider = "liftgate"`.
    cfg.insert(
        "model_provider".to_owned(),
        Value::String("openai".to_owned()),
    );
    // The app-server's own context made models refuse edits the caller's tools would perform.
    for key in CODEX_SUPPRESSED_THREAD_CONTEXT {
        cfg.insert(key.to_owned(), Value::Bool(false));
    }
    cfg.insert(
        "web_search".to_owned(),
        Value::String(
            if enable_native_web_search {
                "live"
            } else {
                "disabled"
            }
            .to_owned(),
        ),
    );
    let mut servers = serde_json::Map::new();
    for srv in mcp_servers {
        if let Some(ref url) = srv.url {
            servers.insert(srv.name.clone(), json!({ "url": url }));
        } else if let Some(ref command) = srv.command {
            servers.insert(
                srv.name.clone(),
                json!({
                    "command": command,
                    "args": srv.args,
                }),
            );
        }
    }
    if !servers.is_empty() {
        cfg.insert("mcp_servers".to_owned(), Value::Object(servers));
    }
    Value::Object(cfg)
}

pub(super) fn serialize_tool_arguments(args_val: &Value, is_custom: bool) -> String {
    if let Some(s) = args_val.as_str() {
        return s.to_owned();
    }
    if is_custom
        && let Some(obj) = args_val.as_object()
        && let Some(raw) = obj
            .get("input")
            .or_else(|| obj.get("code"))
            .or_else(|| obj.get("patch"))
            .and_then(Value::as_str)
    {
        return raw.to_owned();
    }
    args_val.to_string()
}

/// Start the public App Server protocol. Catalog probes stop before
/// account login, thread creation and tool registration.
pub async fn initialize_codex(peer: &StdioRpcPeer) -> Result<(), StatefulRpcError> {
    let _: Value = peer
        .request(
            "initialize",
            &json!({
                "clientInfo": {
                    "name": "liftgate",
                    "title": "Liftgate Multi-Provider Gateway",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "experimentalApi": true,
                },
            }),
        )
        .await?;
    peer.notify("initialized", &json!({})).await?;
    Ok(())
}

/// Initializes a newly-spawned `StdioRpcPeer` and opens a warm `codex app-server` thread or `grok-acp` session.
pub async fn start_dialect_session(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    enable_native_web_search: bool,
    is_grok_native: bool,
) -> Result<DialectSessionHandle, StatefulRpcError> {
    start_dialect_session_with_auth(
        peer,
        input,
        enable_native_web_search,
        is_grok_native,
        SessionCredentials::None,
    )
    .await
}

/// What opening a session needs beyond its input: a key to sign in with, or the token its
/// process was started with.
#[derive(Clone, Copy, Default)]
pub enum SessionCredentials<'a> {
    #[default]
    None,
    /// The API key `codex app-server` signs in with (`account/login/start`), held in memory.
    CodexApiKey(&'a str),
    /// The token Pi's and Oh My Pi's bridge extensions require on `/lg_sync`
    /// (`LIFTGATE_PI_SYNC_TOKEN`).
    PiSyncToken(&'a str),
}

impl std::fmt::Debug for SessionCredentials<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::CodexApiKey(_) => "CodexApiKey(<redacted>)",
            Self::PiSyncToken(_) => "PiSyncToken(<redacted>)",
        })
    }
}

/// Initializes a newly-spawned `StdioRpcPeer` and opens its session.
pub async fn start_dialect_session_with_auth(
    peer: &StdioRpcPeer,
    input: &StatefulTurnInput,
    enable_native_web_search: bool,
    is_grok_native: bool,
    credentials: SessionCredentials<'_>,
) -> Result<DialectSessionHandle, StatefulRpcError> {
    match input.dialect {
        StatefulDialect::CodexAppServer => {
            initialize_codex(peer).await?;
            if let SessionCredentials::CodexApiKey(key) = credentials
                && !key.trim().is_empty()
            {
                let key = key.trim();
                let _: Value = peer
                    .request(
                        "account/login/start",
                        &json!({
                            "type": "apiKey",
                            "apiKey": key,
                        }),
                    )
                    .await?;
            }

            let mut thread_params = json!({
                "model": input.model,
                "cwd": input.cwd.to_string_lossy(),
                "sandbox": "read-only",
                "approvalPolicy": "never",
                "ephemeral": true,
                "config": build_codex_thread_config(&input.mcp_servers, enable_native_web_search),
            });
            if let Some(obj) = thread_params.as_object_mut() {
                if let Some(sys) = input
                    .system_instructions
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    obj.insert(
                        "developerInstructions".to_owned(),
                        Value::String(sys.to_owned()),
                    );
                }
                if !input.dynamic_tools.is_empty() {
                    let specs: Vec<Value> = input
                        .dynamic_tools
                        .iter()
                        .map(|t| {
                            json!({
                                "type": "function",
                                "name": t.name,
                                "description": t.description,
                                "inputSchema": t.input_schema,
                            })
                        })
                        .collect();
                    obj.insert("dynamicTools".to_owned(), Value::Array(specs));
                }
            }

            let thread_res: Value = peer.request("thread/start", &thread_params).await?;
            let thread_id = thread_res
                .get("thread")
                .and_then(|t| t.get("id"))
                .or_else(|| thread_res.get("threadId"))
                .and_then(Value::as_str)
                .unwrap_or("thread_default")
                .to_owned();

            Ok(DialectSessionHandle::Codex {
                thread_id,
                active_model: input.model.clone(),
                enable_native_web_search,
                usage_baseline: AcpUsage::default(),
            })
        }
        StatefulDialect::GrokAcp | StatefulDialect::CodeBuddyAcp => {
            // CodeBuddy takes plain ACP: none of Grok's `_meta` session profile.
            let codebuddy = input.dialect == StatefulDialect::CodeBuddyAcp;
            let grok_native = is_grok_native && !codebuddy;
            let trimmed_sys = input
                .system_instructions
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let mut init_params = json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                },
                "clientInfo": {
                    "name": "liftgate",
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            if grok_native && let Some(init_obj) = init_params.as_object_mut() {
                let mut init_meta = serde_json::Map::new();
                init_meta.insert("startupHints".to_owned(), json!({ "nonInteractive": true }));
                if let Some(sys) = trimmed_sys {
                    init_meta.insert(
                        "systemPromptOverride".to_owned(),
                        Value::String(sys.to_owned()),
                    );
                }
                init_obj.insert("_meta".to_owned(), Value::Object(init_meta));
            }

            let init_res: Value = peer.request("initialize", &init_params).await?;
            let (mut available_models, mut current_model) = extract_acp_model_catalog(&init_res);
            let initial_target_model = select_supported_acp_model(
                &input.model,
                &available_models,
                current_model.as_deref(),
            );

            let disallowed_tools = grok_disallowed_tools(enable_native_web_search);
            let allowed_tools = grok_allowed_tools(enable_native_web_search);

            let mut meta = serde_json::Map::new();
            meta.insert("yoloMode".to_owned(), Value::Bool(true));
            meta.insert("askUserQuestion".to_owned(), Value::Bool(false));
            if !initial_target_model.is_empty() {
                meta.insert(
                    "modelId".to_owned(),
                    Value::String(initial_target_model.clone()),
                );
            }
            // Omit `toolConfig` so `grok-build` constructs its default toolset (which includes
            // `search_tool` + `use_tool` for MCP dispatch), then restrict via `tools: ["mcp__lg__*"]`
            // (`xai-grok-agent/src/tool_list.rs` keeps ONLY `search_tool` + `use_tool` and strips all
            // local host filesystem/shell/media tools).
            meta.insert(
                "agentProfile".to_owned(),
                json!({
                    "name": "liftgate-acp",
                    "description": "Liftgate API gateway session",
                    "discoverSkills": false,
                    "agentsMd": false,
                    "disallowedTools": disallowed_tools,
                    "tools": allowed_tools,
                }),
            );
            if let Some(sys) = trimmed_sys {
                meta.insert(
                    "systemPromptOverride".to_owned(),
                    Value::String(sys.to_owned()),
                );
            }

            let mut session_new_params = if codebuddy {
                json!({
                    "cwd": input.cwd.to_string_lossy(),
                    "mcpServers": input.mcp_servers,
                })
            } else {
                json!({
                    "cwd": input.cwd.to_string_lossy(),
                    "mcpServers": input.mcp_servers,
                    "_meta": Value::Object(meta),
                })
            };
            if !codebuddy
                && !input.dynamic_tools.is_empty()
                && input.mcp_servers.is_empty()
                && let Some(obj) = session_new_params.as_object_mut()
            {
                let tools_arr: Vec<Value> = input
                    .dynamic_tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "inputSchema": t.input_schema,
                        })
                    })
                    .collect();
                obj.insert("tools".to_owned(), Value::Array(tools_arr));
            }

            // ACP's "authentication required" code: the CLI is signed out.
            let new_res: Value = peer
                .request("session/new", &session_new_params)
                .await
                .map_err(|err| match err {
                    StatefulRpcError::Rpc { code, message }
                        if code == crate::stdio_rpc::ACP_AUTH_REQUIRED =>
                    {
                        StatefulRpcError::Upstream {
                            kind: crate::stdio_rpc::UpstreamFailure::AuthRequired,
                            message,
                            refusal: None,
                        }
                    }
                    other => other,
                })?;
            let session_id = new_res
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("sess_default")
                .to_owned();
            // CodeBuddy lists its models (and their limits) in a `config_option_update` it sends
            // before the answer, which waits in the queue.
            let mut effort_config = extract_acp_effort_options(&init_res);
            let mut listed = crate::codebuddy::CodeBuddyModels::default();
            if codebuddy {
                while let Some(msg) = peer.try_next_inbound().await {
                    if let Some(request) = msg.id {
                        // No turn runs yet to answer it: declined, so the CLI does not wait.
                        let declined = json!({ "outcome": { "outcome": "cancelled" } });
                        let _ = peer.respond(request, &declined).await;
                        continue;
                    }
                    listed.absorb(&msg.params);
                    effort_config = extract_acp_effort_options(&msg.params).or(effort_config);
                }
                listed.absorb(&new_res);
            }
            let crate::codebuddy::CodeBuddyModels {
                models: codebuddy_models,
                current: cb_current,
            } = listed;
            let (new_models, new_current) = extract_acp_model_catalog(&new_res);
            if !new_models.is_empty() {
                available_models = new_models;
            } else if !codebuddy_models.is_empty() {
                available_models = codebuddy_models.iter().map(|m| m.id.clone()).collect();
            }
            let mut model_names = extract_acp_model_names(&new_res);
            if model_names.is_empty() {
                model_names = extract_acp_model_names(&init_res);
            }
            if model_names.is_empty() && !codebuddy_models.is_empty() {
                model_names = codebuddy_models
                    .iter()
                    .filter_map(|m| Some((m.id.clone(), m.display_name.clone()?)))
                    .collect();
            }
            if new_current.is_some() {
                current_model = new_current;
            } else if current_model.is_none() {
                current_model = cb_current;
            }
            let (effort_config_id, effort_options) = extract_acp_effort_options(&new_res)
                .or(effort_config)
                .unzip();
            let mut effort_options: Vec<String> = effort_options.unwrap_or_default();
            let effective_model = select_supported_acp_model(
                &input.model,
                &available_models,
                current_model.as_deref(),
            );

            if !effective_model.is_empty() {
                peer.request::<_, Value>(
                    "session/set_model",
                    &json!({
                        "sessionId": session_id,
                        "modelId": effective_model,
                    }),
                )
                .await?;
            }
            let mut active_effort = None;
            if let (Some(config_id), Some(eff)) = (effort_config_id, input.effort) {
                let eff_val =
                    select_supported_acp_effort(eff.variant().as_suffix(), &effort_options);
                if let Ok(cfg_res) = peer
                    .request::<_, Value>(
                        "session/set_config_option",
                        &json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": eff_val,
                        }),
                    )
                    .await
                {
                    active_effort = Some(eff);
                    if let Some((_, updated_opts)) = extract_acp_effort_options(&cfg_res)
                        && !updated_opts.is_empty()
                    {
                        effort_options = updated_opts;
                    }
                }
            }

            let codebuddy_tools = codebuddy.then(|| {
                let session = input
                    .mcp_servers
                    .iter()
                    .any(|s| s.name == "lg")
                    .then(|| session_id.clone());
                crate::codebuddy::McpTurn::new(session)
            });
            Ok(DialectSessionHandle::GrokAcp {
                session_id,
                // With nothing set, the session runs on the model the agent had selected.
                active_model: if effective_model.is_empty() {
                    current_model.clone().unwrap_or_default()
                } else {
                    effective_model
                },
                available_models,
                effort_options,
                effort_config_id,
                active_effort,
                used_meta_system_override: grok_native && trimmed_sys.is_some(),
                model_names,
                codebuddy_models,
                codebuddy_tools,
                cli_model: current_model,
            })
        }
        StatefulDialect::PiRpc => {
            let SessionCredentials::PiSyncToken(token) = credentials else {
                return Err(crate::pi::pi_protocol_error(
                    "a pi session needs the sync token its process was started with",
                ));
            };
            pi::start_pi_session(peer, input, token).await
        }
        StatefulDialect::OmpRpc => {
            let SessionCredentials::PiSyncToken(token) = credentials else {
                return Err(crate::omp::omp_protocol_error(
                    "an omp session needs the sync token its process was started with",
                ));
            };
            omp::start_omp_session(peer, input, token).await
        }
    }
}

/// Starts a new turn (`turn/start` or `session/prompt`) on an initialized [`DialectSessionHandle`].
#[expect(
    clippy::too_many_arguments,
    reason = "explicit dialect turn state keeps hot path allocation-free"
)]
pub async fn execute_session_turn_step<F, Fut>(
    peer: &StdioRpcPeer,
    handle: &mut DialectSessionHandle,
    custom_tool_names: &HashSet<String>,
    model: &str,
    effort: Option<ReasoningEffort>,
    first_turn_system_fallback: Option<&str>,
    prompt_text: &str,
    images: &[StatefulInputImage],
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    external_mcp_suspend: &mut watch::Receiver<bool>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    match handle {
        DialectSessionHandle::Codex {
            thread_id,
            active_model,
            enable_native_web_search,
            usage_baseline,
        } => {
            let mut input_items: Vec<Value> = Vec::with_capacity(1 + images.len());
            if !prompt_text.is_empty() || images.is_empty() {
                input_items.push(json!({
                    "type": "text",
                    "text": prompt_text,
                }));
            }
            for img in images {
                input_items.push(json!({
                    "type": "image",
                    "url": format!("data:{};base64,{}", img.media_type, img.data),
                }));
            }
            let mut turn_params = json!({
                "threadId": thread_id,
                "input": input_items,
                "sandboxPolicy": {
                    "type": "readOnly",
                    "networkAccess": *enable_native_web_search,
                },
            });
            if let Some(obj) = turn_params.as_object_mut() {
                if !model.trim().is_empty() && model != active_model {
                    obj.insert("model".to_owned(), Value::String(model.to_owned()));
                    active_model.clear();
                    active_model.push_str(model);
                }
                if let Some(eff) = effort {
                    obj.insert(
                        "effort".to_owned(),
                        Value::String(eff.as_suffix().to_owned()),
                    );
                }
            }
            let _: Value = peer.request("turn/start", &turn_params).await?;
            pump_codex_turn_stream(
                peer,
                custom_tool_names,
                usage_baseline,
                events_tx,
                on_tool_call,
            )
            .await
        }
        DialectSessionHandle::GrokAcp {
            session_id,
            active_model,
            available_models,
            effort_options,
            effort_config_id,
            active_effort,
            used_meta_system_override,
            cli_model,
            codebuddy_tools,
            ..
        } => {
            // CodeBuddy's stand-in id goes back to the model the CLI had selected, also after an
            // earlier turn moved the session to another.
            let requested = if model.trim() == liftgate_types::provider::CODEBUDDY_DEFAULT_MODEL {
                cli_model.as_deref().unwrap_or_default()
            } else {
                model
            };
            let target_model = select_supported_acp_model(
                requested,
                available_models,
                Some(active_model.as_str()),
            );
            if !target_model.is_empty() && target_model != *active_model {
                peer.request::<_, Value>(
                    "session/set_model",
                    &json!({
                        "sessionId": session_id,
                        "modelId": target_model,
                    }),
                )
                .await?;
                active_model.clear();
                active_model.push_str(&target_model);
                // The new model starts at its own default effort.
                *active_effort = None;
            }
            if let (Some(config_id), Some(eff)) = (*effort_config_id, effort)
                && *active_effort != Some(eff)
            {
                let eff_val =
                    select_supported_acp_effort(eff.variant().as_suffix(), effort_options);
                if peer
                    .request::<_, Value>(
                        "session/set_config_option",
                        &json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": eff_val,
                        }),
                    )
                    .await
                    .is_ok()
                {
                    *active_effort = Some(eff);
                }
            }

            let full_prompt = if !*used_meta_system_override
                && let Some(sys) = first_turn_system_fallback
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                format!(
                    "<developer_instructions>\n{sys}\n</developer_instructions>\n\n{prompt_text}"
                )
            } else {
                prompt_text.to_owned()
            };

            let mut prompt_blocks: Vec<Value> = Vec::with_capacity(1 + images.len());
            if !full_prompt.is_empty() || images.is_empty() {
                prompt_blocks.push(json!({
                    "type": "text",
                    "text": full_prompt,
                }));
            }
            for img in images {
                prompt_blocks.push(json!({
                    "type": "image",
                    "data": img.data,
                    "mimeType": img.media_type,
                }));
            }
            let prompt_params = json!({
                "sessionId": session_id,
                "prompt": prompt_blocks,
            });
            let prompt_rx = peer.start_request("session/prompt", &prompt_params).await?;
            if let Some(tools) = codebuddy_tools {
                tools.reset();
            }
            pump_acp_turn_stream(
                peer,
                codebuddy_tools.as_mut(),
                custom_tool_names,
                prompt_rx,
                events_tx,
                external_mcp_suspend,
                on_tool_call,
            )
            .await
        }
        DialectSessionHandle::PiRpc { .. } => {
            pi::run_pi_turn(
                peer,
                handle,
                custom_tool_names,
                model,
                effort,
                first_turn_system_fallback,
                prompt_text,
                images,
                events_tx,
                on_tool_call,
            )
            .await
        }
        DialectSessionHandle::OmpRpc { .. } => {
            omp::run_omp_turn(
                peer,
                handle,
                custom_tool_names,
                model,
                effort,
                first_turn_system_fallback,
                prompt_text,
                images,
                events_tx,
                on_tool_call,
            )
            .await
        }
    }
}

/// Resumes a suspended [`DialectTurnOutcome`] by delivering client tool outputs directly on the warm stdio stream.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit suspended continuation state keeps resumption cancel-safe"
)]
pub async fn resume_suspended_session_step<F, Fut>(
    peer: &StdioRpcPeer,
    handle: &mut DialectSessionHandle,
    custom_tool_names: &HashSet<String>,
    suspended: DialectTurnOutcome,
    tool_outputs: &[ResumedToolOutput],
    trailing_user_note: Option<&str>,
    dynamic_tools: &[StatefulClientToolSpec],
    events_tx: &mpsc::Sender<Result<StatefulStreamEvent, StatefulRpcError>>,
    external_mcp_suspend: &mut watch::Receiver<bool>,
    on_tool_call: &mut F,
) -> Result<DialectTurnOutcome, StatefulRpcError>
where
    F: FnMut(String, Value) -> Fut + Send,
    Fut: Future<Output = DynamicToolDisposition> + Send,
{
    match suspended {
        DialectTurnOutcome::CompletedIdle => Ok(DialectTurnOutcome::CompletedIdle),
        DialectTurnOutcome::SuspendedCodexTools { pending } => {
            let total_pending = pending.len();
            for (idx, item) in pending.into_iter().enumerate() {
                let matched = find_matching_tool_output(tool_outputs, &item.call_id);
                let (mut text, is_error, extra_imgs) = match matched {
                    Some(out) => (out.output.clone(), out.is_error, out.images.as_slice()),
                    None => (
                        format!("Tool call `{}` was not executed by caller.", item.tool_name),
                        true,
                        &[][..],
                    ),
                };
                if idx + 1 == total_pending
                    && let Some(note) = trailing_user_note.map(str::trim).filter(|s| !s.is_empty())
                {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str("[User follow-up]: ");
                    text.push_str(note);
                }
                let mut content_items = Vec::with_capacity(1 + extra_imgs.len());
                content_items.push(json!({
                    "type": "inputText",
                    "text": text,
                }));
                for img in extra_imgs {
                    content_items.push(json!({
                        "type": "inputImage",
                        "imageUrl": format!("data:{};base64,{}", img.media_type, img.data),
                    }));
                }
                peer.respond(
                    item.req_id,
                    &json!({
                        "contentItems": content_items,
                        "success": !is_error,
                    }),
                )
                .await?;
            }
            let mut scratch = AcpUsage::default();
            let baseline = match handle {
                DialectSessionHandle::Codex { usage_baseline, .. } => usage_baseline,
                DialectSessionHandle::GrokAcp { .. }
                | DialectSessionHandle::PiRpc { .. }
                | DialectSessionHandle::OmpRpc { .. } => &mut scratch,
            };
            pump_codex_turn_stream(peer, custom_tool_names, baseline, events_tx, on_tool_call).await
        }
        DialectTurnOutcome::SuspendedPiTools { pending } => {
            pi::resume_pi_tools(
                peer,
                handle,
                pending,
                tool_outputs,
                trailing_user_note,
                dynamic_tools,
                custom_tool_names,
                events_tx,
                on_tool_call,
            )
            .await
        }
        DialectTurnOutcome::SuspendedOmpTools { pending } => {
            omp::resume_omp_tools(
                peer,
                handle,
                pending,
                tool_outputs,
                trailing_user_note,
                dynamic_tools,
                custom_tool_names,
                events_tx,
                on_tool_call,
            )
            .await
        }
        DialectTurnOutcome::SuspendedAcpPrompt {
            prompt_rx,
            pending_rpc,
        } => {
            for item in pending_rpc {
                let (text, is_error) = match find_matching_tool_output(tool_outputs, &item.call_id)
                {
                    Some(out) => (out.output.clone(), out.is_error),
                    None => (
                        format!("Tool call `{}` was not executed by caller.", item.tool_name),
                        true,
                    ),
                };
                peer.respond(
                    item.req_id,
                    &json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": is_error,
                    }),
                )
                .await?;
            }
            let mut tools = if let DialectSessionHandle::GrokAcp {
                codebuddy_tools, ..
            } = handle
            {
                codebuddy_tools.as_mut()
            } else {
                None
            };
            if let Some(tools) = tools.as_deref_mut() {
                tools.called();
            }
            pump_acp_turn_stream(
                peer,
                tools,
                custom_tool_names,
                prompt_rx,
                events_tx,
                external_mcp_suspend,
                on_tool_call,
            )
            .await
        }
    }
}

/// Matches a client tool result against a provider `call_id` (handling `call_` <-> `toolu_` cross-protocol stems).
#[must_use]
pub fn normalize_tool_call_stem(call_id: &str) -> &str {
    call_id
        .strip_prefix("toolu_")
        .or_else(|| call_id.strip_prefix("call_"))
        .unwrap_or(call_id)
}

pub(super) fn find_matching_tool_output<'a>(
    outputs: &'a [ResumedToolOutput],
    target_call_id: &str,
) -> Option<&'a ResumedToolOutput> {
    if let Some(exact) = outputs.iter().find(|o| o.call_id == target_call_id) {
        return Some(exact);
    }
    let stem = normalize_tool_call_stem(target_call_id);
    outputs
        .iter()
        .find(|o| normalize_tool_call_stem(&o.call_id) == stem)
}
