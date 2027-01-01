use super::*;
use crate::host_prompt_trace::{
    CodeBuddyTurn, CodexTurn, GrokTurn, PiTurn, codebuddy_trace, codex_trace, grok_trace,
    omp_trace, pi_trace,
};
use crate::tool_calls::{ClientWaitLease, VerifiedWait};

/// One winner between dispatching a TUI submission and abandoning a
/// slow start. The old worker may still be alive when routing times out.
#[derive(Clone, Default)]
pub(super) struct Submission(Arc<std::sync::atomic::AtomicBool>);

impl Submission {
    pub(super) fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }
}

pub(super) struct ClaudeAccess {
    pub(super) installation: liftgate_claude_tui::Installation,
    pub(super) login: liftgate_claude_tui::SignIn,
}

impl ClaudeAccess {
    fn scope(&self, instance: &ProviderId) -> HistoryScope {
        self.login
            .owner()
            .map_or(HistoryScope::Unverified, |owner| HistoryScope::Account {
                instance: instance.clone(),
                owner,
            })
    }
}

impl ProviderRuntimeRegistry {
    /// A cold dashboard may match a private status-line snapshot to this
    /// instance via the CLI's existing auth check. No turn or PTY is opened.
    pub(crate) async fn claude_quota_owner(
        &self,
        id: &ProviderId,
        cache_only: bool,
        refresh: bool,
    ) -> Option<[u8; 32]> {
        let generation = self.catalog_generation(id);
        let login = self.stateful_pool.claude_login(id.as_str(), generation)?;
        let previous = login.verified_owner();
        if cache_only || (previous.is_some() && !refresh) {
            return previous;
        }
        let resolved = self
            .core
            .resolve_instance(
                id,
                liftgate_types::provider::ProviderRouteSource::Session,
                None,
                None,
            )
            .ok()?;
        if resolved.catalog_generation != generation
            || resolved.profile.driver != liftgate_types::provider::ProviderDriverKind::ClaudeCode
        {
            return None;
        }
        self.claude_access(&resolved).await.ok()?.login.owner()
    }

    /// Validate the selected account before hydrating gateway-held history,
    /// matching an idle process or resuming a pending tool operation.
    async fn claude_access(
        &self,
        resolved: &ResolvedRequestProvider,
    ) -> Result<ClaudeAccess, GatewayError> {
        let profile = &resolved.profile;
        let dir = self.checked_data_dir(profile)?;
        let (program, _) =
            stateful_command(resolved, StatefulDialect::ClaudeCode, false, false, None);
        let check = async {
            let login = self
                .stateful_pool
                .claude_login(profile.id.as_str(), resolved.catalog_generation)
                .ok_or(liftgate_claude_tui::Error::SignInChanged)?;
            if self.catalog_generation(&profile.id) != resolved.catalog_generation {
                return Err(liftgate_claude_tui::Error::SignInChanged);
            }
            let installation = liftgate_claude_tui::Installation::new(
                program,
                dir.as_deref(),
                resolved.effective_proxy.as_ref().map(ProxyUrl::as_str),
            )?;
            let login = login
                .verify(
                    &installation,
                    profile.id.as_str(),
                    || {
                        // A sign-in outside Liftgate has no reload notification. Do not
                        // display the old account's mode or rank by its quota.
                        if self.catalog_generation(&profile.id) == resolved.catalog_generation {
                            self.set_claude_session(&profile.id, resolved.catalog_generation, None);
                            self.publish_catalog(
                                &profile.id,
                                resolved.catalog_generation,
                                Vec::new(),
                            );
                            self.quota_cache().signed_in(profile.id.as_str());
                            self.routing().signed_in(&profile.id);
                        }
                    },
                    |support| {
                        let models = liftgate_types::provider::claude_code_models(
                            support.current_pair,
                            support.includes_fable,
                        );
                        self.publish_catalog(&profile.id, resolved.catalog_generation, models);
                    },
                )
                .await?;
            if self.catalog_generation(&profile.id) != resolved.catalog_generation
                || login.revoked()
            {
                return Err(liftgate_claude_tui::Error::SignInChanged);
            }
            Ok(ClaudeAccess {
                installation,
                login,
            })
        };
        check.await.map_err(|err| GatewayError::Acp {
            source: upstream_failure(
                liftgate_provider_stateful::claude::classify(&err),
                profile.default_model.as_str(),
                err.to_string(),
                None,
                crate::telemetry::unix_timestamp_ms(),
            ),
        })
    }

    pub(crate) async fn history_scope(
        &self,
        resolved: &ResolvedRequestProvider,
    ) -> Result<HistoryScope, GatewayError> {
        if resolved.profile.driver == ProviderDriverKind::ClaudeCode {
            return Ok(self
                .claude_access(resolved)
                .await?
                .scope(&resolved.profile.id));
        }
        Ok(HistoryScope::Shared)
    }
}

pub(super) struct StatefulAttempt {
    pub response_id: String,
    pub delivery: Option<Submission>,
}

pub(super) async fn execute_stateful_dialect_turn(
    telemetry: &Arc<TelemetryHub>,
    cfg: &GatewayRuntimeConfig,
    resolved: ResolvedRequestProvider,
    protocol: TaskProtocol,
    mut req: NormalizedTurnRequest,
    attempt: StatefulAttempt,
    slot: Option<(
        liftgate_resource_budget::Permit,
        impl std::future::Future<Output = ()>,
    )>,
) -> Result<ActiveTurnStream, GatewayError> {
    let StatefulAttempt {
        response_id,
        delivery,
    } = attempt;
    let claude = if resolved.profile.driver == ProviderDriverKind::ClaudeCode {
        Some(
            telemetry
                .provider_registry()
                .claude_access(&resolved)
                .await
                .map_err(|err| {
                    reject_before_task(telemetry, &resolved, protocol, &req, &response_id, err)
                })?,
        )
    } else {
        None
    };
    use liftgate_recovery::Failure;
    let mut recovery = if claude.is_some() {
        let model = req
            .requested_model
            .as_deref()
            .filter(|s| {
                s.len() <= 128
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._ +/:@".contains(&b))
            })
            .unwrap_or_else(|| resolved.profile.default_model.as_str());
        let turn = liftgate_recovery::Turn {
            link: req.recovery.as_ref(),
            request: &req,
            instance: resolved.profile.id.as_str(),
            model,
            protocol: match protocol {
                TaskProtocol::AnthropicMessages => "anthropic_messages",
                TaskProtocol::OpenaiResponses => "openai_responses",
            },
        };
        Some(
            telemetry
                .provider_registry()
                .recovery()
                .begin(turn)
                .map_err(|_| GatewayError::gateway_busy())?,
        )
    } else {
        None
    };
    let scope = claude.as_ref().map_or(HistoryScope::Shared, |access| {
        liftgate_recovery::scope_account(access.scope(&resolved.profile.id), req.recovery.as_ref())
    });
    if let (Some(link), Some(trace)) = (&req.recovery, recovery.as_ref()) {
        let conflict = match link.ownership.as_str() {
            "mixed" => Some(Failure::MixedSource),
            "conflict" => Some(Failure::ScopeConflict),
            _ if scope == HistoryScope::Unverified => Some(Failure::UnverifiedLogin),
            _ => None,
        };
        if let Some(reason) = conflict {
            trace.fail(reason);
            return Err(reject_before_task(
                telemetry,
                &resolved,
                protocol,
                &req,
                &response_id,
                GatewayError::Acp {
                    source: AcpError::UpstreamFailed {
                        class: ErrorClass::InvalidRequest,
                        detail: format!("Claude Code history ownership rejected ({reason})"),
                    },
                },
            ));
        }
        // This digest also partitions idle pool lookup and the native
        // recovery index. Never trust a client's bare conversation ID.
        req.codex_thread = Some(Arc::from(format!("lg-service/{}", link.scope)));
    }
    if let Some(trace) = &recovery
        && let Some((delay, limit)) = crate::quota::claude_retry_after_ms(
            &telemetry.provider_registry(),
            resolved.profile.id.as_str(),
            claude.as_ref().map(|a| &a.login),
        )
    {
        trace.fail_with_reset(
            limit,
            Some(crate::telemetry::unix_timestamp_ms().saturating_add(delay)),
        );
        return Err(reject_before_task(
            telemetry,
            &resolved,
            protocol,
            &req,
            &response_id,
            GatewayError::Acp {
                source: AcpError::UpstreamRateLimited {
                    model: resolved.profile.default_model.as_str().to_owned(),
                    detail: "Claude Code subscription window exhausted before submission".into(),
                    retry_after_ms: Some(delay),
                    model_only: false,
                },
            },
        ));
    }
    prepare_driver_request(
        telemetry,
        &resolved,
        protocol,
        &mut req,
        &response_id,
        &scope,
    )
    .inspect_err(|_| {
        if let Some(trace) = &recovery {
            trace.fail(Failure::InvalidReference);
        }
    })?;
    if scope == HistoryScope::Unverified
        && (!req.client_tools.is_empty()
            || req
                .messages
                .iter()
                .flat_map(|m| &m.parts)
                .any(|p| matches!(p, CanonicalPart::ToolResult { .. })))
    {
        if let Some(trace) = &recovery {
            trace.fail(Failure::UnverifiedLogin);
        }
        let err = GatewayError::Acp {
            source: AcpError::UpstreamFailed {
                class: ErrorClass::InvalidRequest,
                detail: "Claude Code must report a stable account to continue tool calls. \
                         Check the instance login or start a text-only turn."
                    .into(),
            },
        };
        return Err(reject_before_task(
            telemetry,
            &resolved,
            protocol,
            &req,
            &response_id,
            err,
        ));
    }

    let dialect = match resolved.profile.driver {
        ProviderDriverKind::CodexAppServer => StatefulDialect::CodexAppServer,
        ProviderDriverKind::GrokAcp => StatefulDialect::GrokAcp,
        ProviderDriverKind::ClaudeCode => StatefulDialect::ClaudeCode,
        ProviderDriverKind::CodeBuddyAcp => StatefulDialect::CodeBuddyAcp,
        ProviderDriverKind::PiRpc => StatefulDialect::PiRpc,
        ProviderDriverKind::OmpRpc => StatefulDialect::OmpRpc,
        _ => {
            let err = GatewayError::NotFound {
                resource: resolved.profile.id.as_str().to_owned(),
            };
            return Err(reject_before_task(
                telemetry,
                &resolved,
                protocol,
                &req,
                &response_id,
                err,
            ));
        }
    };

    let base_url = resolved
        .profile
        .codex_base_url()
        .map(std::borrow::Cow::into_owned);
    let key = resolved.api_key.as_deref().map(str::trim);
    if base_url.is_some() && key.is_none_or(str::is_empty) {
        let id = resolved.profile.id.as_str();
        let missing = PlatformApiError::MissingCredentials {
            provider_id: id.to_owned(),
            hint: format!(
                "its address needs a key of its own, because a ChatGPT sign-in is only for OpenAI. Run `lg provider login {id}`, or remove the address"
            ),
        };
        let model = req.requested_model.clone().unwrap_or_default();
        let err = map_platform_error_to_gateway(missing, &model);
        return Err(reject_before_task(
            telemetry,
            &resolved,
            protocol,
            &req,
            &response_id,
            err,
        ));
    }

    let raw_tool_count = req.client_tools.len();
    let raw_tool_bytes = estimate_raw_tool_bytes(&req.client_tools);
    let detected_harness = req
        .detected_harness
        .or_else(|| detect_harness_by_tools(&req.client_tools));
    let auxiliary_history = claude.is_some() && claude_input::auxiliary_history(&mut req);

    // Claude Code's WebSearch / WebFetch are deferred tools a running Codex thread cannot load;
    // give `codex app-server` its own live web search (which also opens pages) instead.
    let (caller_search, caller_fetch) =
        liftgate_types::canonical::declared_web_tools(&req.client_tools);
    let is_passthrough = matches!(resolved.optimization.mode(), OptimizationMode::Passthrough);
    let codex_hosted_web = !is_passthrough
        && matches!(dialect, StatefulDialect::CodexAppServer)
        && (caller_search || caller_fetch);
    let effective_native_web_search =
        (req.enable_native_web_search || req.enable_native_web_fetch || codex_hosted_web)
            && resolved.capabilities.supports_native_web_search;
    // Grok puts the middle of a long prompt into a file, and its rules keep files from the model.
    // Liftgate shortens the prompt instead. The rest is read through `lg`, also without tools.
    let is_claude = dialect == StatefulDialect::ClaudeCode;
    let is_grok = dialect == StatefulDialect::GrokAcp;
    let needs_reader = is_grok && grok::is_long(&req);
    // Grok and CodeBuddy have the client's tools from `lg` alone, also when the bridge that is
    // optional for agy is off. Their own workspace tools stay off.
    let use_loopback_mcp = dialect.uses_loopback_mcp()
        && (!req.client_tools.is_empty() || needs_reader)
        && cfg.mcp_server.is_some();
    let (program, args) = stateful_command(
        &resolved,
        dialect,
        effective_native_web_search,
        use_loopback_mcp,
        telemetry.provider_registry().state_root().as_deref(),
    );
    let live_catalog = telemetry
        .provider_registry()
        .catalog_for(&resolved.profile.id);
    let (resolved_model, resolved_effort) =
        resolve_non_agy_model_and_effort(&resolved.profile, live_catalog.as_deref(), &req);
    if claude
        .as_ref()
        .is_some_and(|access| !access.login.includes_fable())
        && liftgate_types::provider::is_claude_fable(resolved_model.as_str())
    {
        let err = GatewayError::Acp {
            source: AcpError::UpstreamFailed {
                class: ErrorClass::InvalidRequest,
                detail: "Fable is not included in this Claude Code subscription. Select a model from the instance catalog.".into(),
            },
        };
        return Err(reject_before_task(
            telemetry,
            &resolved,
            protocol,
            &req,
            &response_id,
            err,
        ));
    }
    if let Some(trace) = &recovery {
        trace.target(resolved_model.as_str());
    }
    let requested_label = req
        .requested_model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| resolved_model.as_str().to_owned());
    let opt_mode = resolved.optimization.mode();
    let provider_id_str = resolved.profile.id.as_str().to_owned();

    let task_guard = telemetry.begin_task(
        response_id.clone(),
        protocol,
        req.stream,
        requested_label,
        req.auxiliary_task,
        &req.messages,
    );
    task_guard.set_provider_and_optimization(&provider_id_str, resolved.route, opt_mode);
    let sess_label = format!("stateful:{}:{}", provider_id_str, resolved_model.as_str());
    task_guard.bind_session(&sess_label, false, resolved_model.as_str());

    let rendered = req.render_messages_for_outbound(0, None);
    let (mut sys_blocks, conv_msgs, indices) = split_system_and_conversation_messages(
        &rendered,
        resolved.optimization.strip_billing_noise,
    );
    let harness_sys_block_count = sys_blocks.len();

    let history_spill = task_guard.history_spill(
        cfg,
        &provider_id_str,
        &resolved.optimization,
        req.auxiliary_task.is_none()
            && !req.client_tools.is_empty()
            && (!dialect.uses_loopback_mcp() || use_loopback_mcp),
        is_grok && use_loopback_mcp,
    );

    let data_dir = telemetry
        .provider_registry()
        .checked_data_dir(&resolved.profile)?;
    if !is_claude
        && resolved.profile.local_account.is_none()
        && let Some(ref dir) = data_dir
        && let Err(err) = crate::agy_instances::ensure_instance_dir(dir)
    {
        tracing::warn!(
            provider_id = %provider_id_str,
            path = %dir.display(),
            %err,
            "failed to create isolated provider data_dir"
        );
    }

    let env = stateful_child_env(
        &resolved.profile,
        resolved.api_key.as_deref(),
        resolved.effective_proxy.as_ref(),
        data_dir.as_deref(),
    );
    let env_remove = inherited_key_envs(
        &resolved.profile,
        resolved.api_key.as_deref(),
        data_dir.as_deref(),
    );

    let isolated_cwd = || {
        let cwd = cfg.isolated_session_cwd.clone();
        cwd.unwrap_or_else(std::env::temp_dir)
    };
    let (cwd, session_cwd) = if is_grok {
        let root = telemetry.provider_registry().state_root();
        let root = root.unwrap_or_else(isolated_cwd);
        let id = resolved.profile.id.as_str();
        // Only the session's folder depends on the request, so that one process serves both kinds.
        (
            grok::session_folder(&root, id, false, true)?,
            grok::session_folder(&root, id, effective_native_web_search, use_loopback_mcp)?,
        )
    } else {
        (isolated_cwd(), isolated_cwd())
    };
    let spawn_cfg = StdioSpawnConfig {
        program,
        args,
        cwd,
        env,
        env_remove,
        max_line_bytes: cfg.limits.max_line_bytes().get(),
        framing: if matches!(dialect, StatefulDialect::PiRpc | StatefulDialect::OmpRpc) {
            RpcFraming::PiJsonl
        } else {
            RpcFraming::JsonRpc
        },
    };

    let proto_hint = match protocol {
        TaskProtocol::OpenaiResponses => ProtocolHint::OpenAiResponses,
        TaskProtocol::AnthropicMessages => ProtocolHint::AnthropicMessages,
    };
    let mut noop_spill = NoopSpillSink;
    let mut fresh_mcp_catalog: Option<McpSessionCatalog> = None;
    let mut dynamic_catalog: Option<McpSessionCatalog> = None;
    let mut dynamic_tools = Vec::new();
    let mut bridge_rules_for_mcp: Option<String> = None;

    if use_loopback_mcp {
        let catalog = partition_tools_with_config(
            proto_hint,
            &req.client_tools,
            VirtualizerPlanConfig {
                session: McpSessionOptions {
                    enable_context_spill_reader: history_spill.is_some(),
                },
                target_mode: VirtualizationTargetMode::AcpLoopbackMcp,
                budget_override: None,
                enable_lazy_schemas: false,
                disable_virtualization: !resolved.optimization.tool_virtualization,
                disable_code_mode_enhancements: !resolved.optimization.code_mode_enhancements,
            },
            &mut noop_spill,
        );
        if !req.client_tools.is_empty()
            && !matches!(resolved.optimization.mode(), OptimizationMode::Passthrough)
        {
            let rules = if is_claude {
                // Claude starts only after tools/list and has no WaitForMcpServers.
                build_native_api_bridge_rules(
                    &resolved.capabilities,
                    catalog.orchestrator_contract(),
                    &catalog.virtualized_hubs,
                    catalog.has_virtualized_dispatch,
                )
                .unwrap_or_default()
            } else if dialect == StatefulDialect::CodeBuddyAcp {
                build_codebuddy_acp_bridge_rules(
                    "lg",
                    &resolved.capabilities,
                    catalog.orchestrator_contract(),
                    &catalog.virtualized_hubs,
                    catalog.has_virtualized_dispatch,
                )
            } else {
                let mut rules = build_grok_acp_bridge_rules(
                    "lg",
                    catalog.orchestrator_contract(),
                    &catalog.virtualized_hubs,
                    catalog.has_virtualized_dispatch,
                );
                if catalog.direct_name("collaboration.spawn_agent").is_some() {
                    rules.push_str("\n<caller_tool_aliases>Codex owns collaboration. Use the exact lg names for spawn_agent, wait_agent and followup_task. Use the requested Codex model ID, including any @instance suffix, and reasoning_effort. The caller's list_agent_models describes that picker.</caller_tool_aliases>");
                }
                rules
            };
            if !rules.trim().is_empty() {
                bridge_rules_for_mcp = Some(rules.clone());
                sys_blocks.push(rules);
            }
        }
        fresh_mcp_catalog = Some(catalog);
    } else if !req.client_tools.is_empty() {
        if history_spill.is_some()
            || resolved.optimization.tool_virtualization
            || resolved.optimization.code_mode_enhancements
        {
            let cat = partition_tools_with_config(
                proto_hint,
                &req.client_tools,
                VirtualizerPlanConfig {
                    session: McpSessionOptions {
                        enable_context_spill_reader: history_spill.is_some(),
                    },
                    target_mode: VirtualizationTargetMode::NativeApiTools,
                    budget_override: Some(VirtualizerBudget::NATIVE_PLATFORM_API),
                    enable_lazy_schemas: false,
                    disable_virtualization: !resolved.optimization.tool_virtualization,
                    disable_code_mode_enhancements: !resolved.optimization.code_mode_enhancements,
                },
                &mut noop_spill,
            );
            if !matches!(resolved.optimization.mode(), OptimizationMode::Passthrough) {
                match dialect {
                    StatefulDialect::CodexAppServer => {
                        let rules = build_codex_app_server_bridge_rules(
                            &resolved.capabilities,
                            cat.orchestrator_contract(),
                            &cat.virtualized_hubs,
                            cat.has_virtualized_dispatch,
                        );
                        if !rules.trim().is_empty() {
                            sys_blocks.push(rules);
                        }
                    }
                    StatefulDialect::GrokAcp
                    | StatefulDialect::ClaudeCode
                    | StatefulDialect::CodeBuddyAcp
                    | StatefulDialect::PiRpc
                    | StatefulDialect::OmpRpc => {
                        if let Some(rules) = build_native_api_bridge_rules(
                            &resolved.capabilities,
                            cat.orchestrator_contract(),
                            &cat.virtualized_hubs,
                            cat.has_virtualized_dispatch,
                        ) {
                            sys_blocks.push(rules);
                        }
                    }
                }
            }
            dynamic_tools = cat
                .wire_tools
                .iter()
                .map(|wt| {
                    let orig_spec = cat
                        .lookup(&wt.name)
                        .and_then(|b| req.client_tools.iter().find(|s| s.name == b.client_name));
                    StatefulClientToolSpec {
                        name: wt.name.clone(),
                        description: wt.description.clone().unwrap_or_default(),
                        input_schema: wt.input_schema.clone(),
                        is_custom_freeform: orig_spec
                            .is_some_and(|s| matches!(s.kind, CanonicalToolKind::Custom { .. })),
                    }
                })
                .collect();
            dynamic_catalog = Some(cat);
        } else {
            dynamic_tools = req
                .client_tools
                .iter()
                .map(|t| match &t.kind {
                    CanonicalToolKind::Function { parameters_json } => StatefulClientToolSpec {
                        name: t.name.clone(),
                        description: t.description.clone().unwrap_or_default(),
                        input_schema: normalize_mcp_object_schema(parameters_json),
                        is_custom_freeform: false,
                    },
                    CanonicalToolKind::Custom { .. } => StatefulClientToolSpec {
                        name: t.name.clone(),
                        description: t.description.clone().unwrap_or_default(),
                        input_schema: json!({
                            "type": "object",
                            "properties": {
                                "input": { "type": "string", "description": "Raw tool input text." }
                            },
                            "required": ["input"]
                        }),
                        is_custom_freeform: true,
                    },
                })
                .collect();
        }
    }

    if codex_hosted_web && effective_native_web_search {
        // Only callers with deferred tools (Claude Code's `ToolSearch`) need the warning; for
        // OpenCode `webfetch` is an ordinary tool and stays usable.
        let defers_tools = req
            .client_tools
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case("ToolSearch"));
        sys_blocks.push(if defers_tools {
            "<web_tools>\n- For web lookups use your built-in web search (it can also open a page by URL). The caller's deferred WebSearch / WebFetch tools cannot be loaded in this session, so do not call ToolSearch for them.\n</web_tools>"
                .to_owned()
        } else {
            "<web_tools>\n- For web search use your built-in web search (it can also open a page by URL); do not answer web questions from memory.\n</web_tools>"
                .to_owned()
        });
    } else if !is_passthrough
        && matches!(dialect, StatefulDialect::GrokAcp)
        && effective_native_web_search
    {
        // Our system prompt replaces Grok's default one (and bridge rules forbid Grok host
        // tools), so explicitly authorize Grok's built-in WebSearch / WebFetch tools here.
        sys_blocks.push(
            "<web_tools>\n- Use the built-in `WebSearch` tool for anything that needs current web results and `WebFetch` to read a specific URL (top-level built-in tools, not inside `eval` or Code Mode scripts); do not answer such requests from memory.\n</web_tools>"
                .to_owned(),
        );
    } else if !is_passthrough && req.gateway_web_search_injected && effective_native_web_search {
        sys_blocks.push(HOSTED_WEB_NOTE.to_owned());
    }
    // `codex app-server` rejects `mcp__*` names and silently shadows caller tools that share a
    // built-in's name (`apply_patch`, `update_plan`, …): expose those under reversible aliases.
    let codex_aliases = if matches!(dialect, StatefulDialect::CodexAppServer) {
        alias_reserved_codex_tool_names(&mut dynamic_tools)
    } else {
        Vec::new()
    };
    if let Some(note) = codex_tool_alias_note(&codex_aliases) {
        sys_blocks.push(note);
    }
    let alias_to_client: Arc<HashMap<String, String>> =
        Arc::new(codex_aliases.iter().cloned().collect());
    let forwarded_tool_count = if let Some(ref c) = fresh_mcp_catalog {
        c.wire_tools.len()
    } else {
        dynamic_tools.len()
    };
    let forwarded_tool_bytes = if let Some(ref c) = fresh_mcp_catalog {
        c.wire_tool_bytes
    } else {
        dynamic_tools.iter().fold(0usize, |acc, t| {
            acc.saturating_add(t.name.len())
                .saturating_add(t.description.len())
                .saturating_add(t.input_schema.to_string().len())
        })
    };
    let harness_id = fresh_mcp_catalog
        .as_ref()
        .map(|c| c.profile_id)
        .or_else(|| dynamic_catalog.as_ref().map(|c| c.profile_id))
        .or_else(|| detected_harness.map(|h| h.id()))
        .unwrap_or("generic");
    let orch_mode = fresh_mcp_catalog
        .as_ref()
        .and_then(|c| c.orchestrator_contract().map(|o| o.mode_id()))
        .or_else(|| {
            dynamic_catalog
                .as_ref()
                .and_then(|c| c.orchestrator_contract().map(|o| o.mode_id()))
        });

    // The blocks the gateway adds to the caller's system prompt; the loopback MCP server's
    // instructions reach the model through `grok`'s `<mcp_servers>` section.
    let injected_system_blocks = || {
        sys_blocks
            .get(harness_sys_block_count..)
            .unwrap_or_default()
            .iter()
            .map(String::as_str)
            .chain(use_loopback_mcp.then_some(
                if matches!(
                    dialect,
                    StatefulDialect::ClaudeCode | StatefulDialect::CodeBuddyAcp
                ) {
                    crate::mcp_bridge::CODEBUDDY_MCP_INSTRUCTIONS
                } else {
                    crate::mcp_bridge::GROK_MCP_INSTRUCTIONS
                },
            ))
    };
    if task_guard.captures_context() {
        let catalog = fresh_mcp_catalog.as_ref().or(dynamic_catalog.as_ref());
        let mut forwarded = catalog.map_or_else(Vec::new, |cat| {
            forwarded_tools_from_description(&cat.routing_table.describe(cat))
        });
        if fresh_mcp_catalog.is_none() {
            // `dynamic_tools` carries the final (possibly `lg_*`-aliased) names sent upstream.
            forwarded = dynamic_tools
                .iter()
                .map(|t| {
                    let original = alias_to_client
                        .get(&t.name)
                        .map_or(t.name.as_str(), String::as_str);
                    let described = forwarded.iter().find(|f| f.name == original);
                    CapturedForwardedTool {
                        name: t.name.clone(),
                        role: described.map_or(CatalogWireRole::Direct, |f| f.role),
                        kind: ForwardedToolKind::Function,
                        description: (!t.description.is_empty()).then(|| t.description.clone()),
                        input_schema: t.input_schema.to_string(),
                        bytes: t
                            .name
                            .len()
                            .saturating_add(t.description.len())
                            .saturating_add(t.input_schema.to_string().len()),
                        serves: described
                            .map_or_else(|| vec![original.to_owned()], |f| f.serves.clone()),
                    }
                })
                .collect();
        }
        task_guard.record_forwarded_context(forwarded, injected_system_blocks());
    }
    let forwarded_system_bytes = injected_system_blocks()
        .map(str::len)
        .fold(0, usize::saturating_add);

    let joined_system_instructions = (!sys_blocks.is_empty()).then(|| sys_blocks.join("\n\n"));
    let system_fp = hash_system_instructions(
        joined_system_instructions.as_deref(),
        effective_native_web_search,
    );
    let tools_fp = hash_tool_specs(
        &dynamic_tools,
        fresh_mcp_catalog.as_ref().map_or(&[], |c| &c.wire_tools),
    );
    // A paused Claude operation owns the original MCP catalog. Let its
    // results through when the catalog changes, then require a new CLI for
    // further prompts. Model, effort and caller instructions must still match.
    let (system_fp, tools_fp) = if is_claude {
        use std::hash::{Hash, Hasher};
        let mut identity = std::hash::DefaultHasher::new();
        for block in sys_blocks.iter().take(harness_sys_block_count) {
            hash_system_instructions(Some(block), false).hash(&mut identity);
        }
        claude
            .as_ref()
            .and_then(|access| access.login.owner())
            .hash(&mut identity);
        if let Some(link) = &req.recovery {
            link.scope.hash(&mut identity);
        }
        resolved.profile.native_code_mode().hash(&mut identity);
        resolved_effort.map(|e| e.as_suffix()).hash(&mut identity);
        let mut catalog = std::hash::DefaultHasher::new();
        (tools_fp, system_fp, &req.client_tools).hash(&mut catalog);
        (identity.finish(), catalog.finish())
    } else {
        (system_fp, tools_fp)
    };
    let tools_fixed = !dialect.takes_new_tools()
        && !fresh_mcp_catalog
            .as_ref()
            .or(dynamic_catalog.as_ref())
            .is_some_and(|c| c.has_virtualized_dispatch);
    // An auxiliary turn neither continues a session nor keeps one.
    let (checkout, mut conv_hashes) = if auxiliary_history {
        // P2 validates the entire call/result history as data. A recap can
        // neither claim the parent's pending handles nor mark them received.
        (
            StatefulCheckout::ExternalToolHistory,
            ConversationHashes::default(),
        )
    } else if req.auxiliary_task.is_some() || scope == HistoryScope::Unverified {
        (StatefulCheckout::ColdNew, ConversationHashes::default())
    } else {
        telemetry
            .provider_registry()
            .stateful_pool()
            .checkout(StatefulLookup {
                provider_id: &provider_id_str,
                account_generation: resolved.catalog_generation,
                dialect,
                model: resolved_model.as_str(),
                request: &req,
                conv_msgs: &conv_msgs,
                system_fingerprint: system_fp,
                tools_fingerprint: tools_fp,
                tools_fixed,
            })
            .await
    };
    // A bare call ID is not evidence of a reply. Checkout has now verified
    // the entire batch, scope, history and model, including late handoffs.
    if is_claude {
        let batch = match &checkout {
            StatefulCheckout::ResumedSuspended { session, .. } => session
                .attached_state
                .as_ref()
                .and_then(|a| a.downcast_ref::<AttachedGrokMcpState>())
                .and_then(|a| a.client_wait.as_ref())
                .map(VerifiedWait::Live),
            StatefulCheckout::ExpiredToolHistory(_) => req
                .recovery
                .as_ref()
                .and_then(|link| link.source_usage_id.as_deref())
                .map(VerifiedWait::Retired),
            StatefulCheckout::ColdNew
            | StatefulCheckout::ExternalToolHistory
            | StatefulCheckout::WarmIdle { .. }
            | StatefulCheckout::Ambiguous
            | StatefulCheckout::Rejected(_) => None,
        };
        if let Some(batch) = batch {
            task_guard.receive_client_batch(batch, &conv_msgs);
        }
    }
    let is_grok_native = is_grok_cli_program(&spawn_cfg.program);
    // A process belongs to one sign-in. Its sessions keep the conversations of that account apart.
    let shared_process = (dialect == StatefulDialect::CodexAppServer
        || (dialect == StatefulDialect::GrokAcp && is_grok_native))
        .then(|| ProcessKey {
            provider_id: provider_id_str.clone(),
            account_generation: resolved.catalog_generation,
            launch: spawn_cfg.clone(),
        });
    // The parent and its child may alternate several times. Waking an
    // existing CLI needs no new worker. Keep its peer warm for the next
    // message unless we need the memory or a cold start is unavoidable.
    let slot = if let Some((permit, park)) = slot {
        if checkout.is_cold() || ProviderRuntimeRegistry::cli_under_pressure() {
            park.await;
            telemetry
                .provider_registry()
                .release_idle_cli(shared_process.as_ref())
                .await;
        }
        Some(permit)
    } else {
        None
    };
    let (initial_label, initial_reused, initial_turn_idx, initial_delta) = match &checkout {
        StatefulCheckout::ResumedSuspended {
            session,
            delta_start,
            ..
        }
        | StatefulCheckout::WarmIdle {
            session,
            delta_start,
        } => {
            if let Some(history) = &history_spill {
                history.restore(&session.history_refs);
            }
            (
                session.session_label.clone(),
                true,
                session.turn_count.saturating_add(1),
                *delta_start,
            )
        }
        StatefulCheckout::ColdNew
        | StatefulCheckout::ExternalToolHistory
        | StatefulCheckout::ExpiredToolHistory(_)
        | StatefulCheckout::Ambiguous
        | StatefulCheckout::Rejected(_) => (sess_label.clone(), false, 1u64, 0),
    };
    task_guard.bind_session(&initial_label, initial_reused, resolved_model.as_str());
    task_guard.set_tool_context(harness_id, orch_mode, initial_turn_idx);
    task_guard.set_tool_transport(if use_loopback_mcp {
        ClientToolTransport::Mcp
    } else if dynamic_tools.is_empty() {
        ClientToolTransport::None
    } else {
        ClientToolTransport::Native
    });

    let mcp_server_for_worker = cfg.mcp_server.clone();
    let enable_native_web_search = effective_native_web_search;
    let client_emits_web_search = req.caller_web_search();
    let client_emits_web_fetch = req.caller_web_fetch();
    let upstream_wire = UpstreamWireSummary {
        provider_id: provider_id_str.clone(),
        driver: resolved.profile.driver,
        wire_protocol: resolved.capabilities.wire_protocol,
        optimization_mode: opt_mode,
        isomorphic_wire: false,
        raw_system_bytes: 0,
        forwarded_system_bytes,
        raw_tool_count,
        raw_tool_bytes,
        forwarded_tool_count,
        forwarded_tool_bytes,
        spill_enabled: history_spill.is_some(),
        cache_breakpoints_aligned: 0,
        zero_rtt_continuations: 0,
    };
    if task_guard.captures_context() {
        // Set now so a turn that fails before it completes keeps it too.
        task_guard.set_upstream_wire_summary(upstream_wire.clone());
        let session_prompt = joined_system_instructions.as_deref().map_or("", str::trim);
        let trace = match dialect {
            StatefulDialect::CodexAppServer => codex_trace(CodexTurn {
                args: &spawn_cfg.args,
                native_web_search: effective_native_web_search,
                session_reused: initial_reused,
            }),
            StatefulDialect::GrokAcp => grok_trace(GrokTurn {
                native: is_grok_native,
                loopback_mcp: use_loopback_mcp,
                native_web_search: effective_native_web_search,
                session_reused: initial_reused,
                has_session_prompt: !session_prompt.is_empty(),
            }),
            StatefulDialect::ClaudeCode => crate::host_prompt_trace::claude_trace(
                liftgate_claude_tui::Mode::resolve(
                    resolved.profile.native_code_mode(),
                    resolved_model.as_str(),
                ),
                initial_reused,
                use_loopback_mcp,
            ),
            StatefulDialect::CodeBuddyAcp => codebuddy_trace(CodeBuddyTurn {
                args: &spawn_cfg.args,
                loopback_mcp: use_loopback_mcp,
                session_reused: initial_reused,
                has_session_prompt: !session_prompt.is_empty(),
            }),
            StatefulDialect::PiRpc => pi_trace(PiTurn {
                session_reused: initial_reused,
                has_session_prompt: !session_prompt.is_empty(),
            }),
            StatefulDialect::OmpRpc => omp_trace(PiTurn {
                session_reused: initial_reused,
                has_session_prompt: !session_prompt.is_empty(),
            }),
        };
        task_guard.record_provider_host_prompt(trace, session_prompt);
    }

    let cap = cfg.limits.channel_capacity().get();
    let (events_tx, events_rx) = mpsc::channel::<TurnEvent>(cap);
    let turn_cancel = CancellationToken::new();
    let cancel_child = turn_cancel.clone();
    let cancel_guard = turn_cancel.drop_guard();
    let resolved_model_worker = resolved_model.clone();
    let response_id_for_store = response_id.clone();
    let telemetry_for_worker = Arc::clone(telemetry);
    let timeout_secs = cfg.limits.turn_timeout_secs().get();
    let custom_tool_names: std::collections::HashSet<String> = req
        .client_tools
        .iter()
        .filter(|t| matches!(t.kind, CanonicalToolKind::Custom { .. }))
        .map(|t| t.name.clone())
        .collect();

    let stream_scope = scope.clone();
    let worker = tokio::spawn(async move {
        let held_slot = slot;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        let (st_tx, mut st_rx) =
            mpsc::channel::<Result<StatefulStreamEvent, StatefulRpcError>>(128);
        let (mcp_suspend_tx, mcp_suspend_rx) = watch::channel(false);
        let (mcp_gen_tx, mut mcp_gen_rx) = watch::channel(0u64);
        let shared_mcp_handle: Arc<Mutex<Option<Arc<McpSessionHandle>>>> =
            Arc::new(Mutex::new(None));
        let shared_mcp_for_run = Arc::clone(&shared_mcp_handle);
        let stateful_pool = telemetry_for_worker.provider_registry();
        let any_client_event_emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let any_emitted_for_run = Arc::clone(&any_client_event_emitted);

        // Resolve after both layers of renaming. ACP loopback names are only known
        // after registering the actual session and are resolved by the step driver.
        let dynamic_name = req
            .tool_constraints
            .as_deref()
            .and_then(|rules| rules.named())
            .and_then(|name| {
                let wire = match &dynamic_catalog {
                    Some(catalog) => catalog.direct_name(name)?,
                    None => name,
                };
                let active = codex_aliases
                    .iter()
                    .find_map(|(alias, original)| (original == wire).then_some(alias.as_str()))
                    .unwrap_or(wire);
                dynamic_tools
                    .iter()
                    .find(|tool| tool.name == active)
                    .map(|tool| tool.name.as_str())
            });

        let dyn_cat_for_peer = dynamic_catalog.as_ref();
        let tools_for_peer = req.client_tools.as_slice();
        let dyn_searches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dyn_heals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dyn_searches_c = Arc::clone(&dyn_searches);
        let dyn_heals_c = Arc::clone(&dyn_heals);
        let conv_msgs_for_run = if is_claude {
            // Select attachments only after deciding which delta this CLI needs.
            std::borrow::Cow::Owned(conv_msgs)
        } else {
            retain_outbound_media(std::borrow::Cow::Owned(conv_msgs), &resolved.optimization)
        };
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let cold_attempt = std::sync::atomic::AtomicBool::new(!initial_reused);
        let provider_id_for_run = provider_id_str.clone();
        let effort_for_run = resolved_effort;
        let mut custom_names_for_run = custom_tool_names.clone();
        for (alias, original) in &codex_aliases {
            if custom_tool_names.contains(original) {
                custom_names_for_run.insert(alias.clone());
            }
        }
        let aliases_for_peer = Arc::clone(&alias_to_client);

        // MCP calls stay on the original bounded channel until the client
        // answers the previous one. Keep a serial turn serial across HTTP
        // continuations even if a result omits the original tool choice.
        let serial = is_claude
            && (req.tool_constraints.as_ref().is_some_and(|r| !r.parallel)
                || matches!(&checkout, StatefulCheckout::ResumedSuspended { session, .. }
                if session.attached_state.as_ref()
                    .and_then(|state| state.downcast_ref::<AttachedGrokMcpState>())
                    .is_some_and(|state| state.serial)));
        let claude_stop = claude
            .as_ref()
            .map(|access| checkout.claude_stop(&access.login));
        let run_fut = async {
            let st_tx = st_tx;
            let mut on_tool_call = |wire_name: String, args_val: Value| {
                let wire_name = aliases_for_peer
                    .get(&wire_name)
                    .cloned()
                    .unwrap_or(wire_name);
                let searches = Arc::clone(&dyn_searches_c);
                let heals = Arc::clone(&dyn_heals_c);
                let history = history_spill.as_ref();
                let reads = &reads;
                async move {
                    if let Some(cat) = dyn_cat_for_peer {
                        match cat
                            .routing_table
                            .resolve_call(&wire_name, &args_val, tools_for_peer)
                        {
                            VirtualizedCallDecision::LocalReply {
                                text,
                                is_error,
                                kind,
                            } => {
                                match kind {
                                    LocalReplyKind::Search => {
                                        searches.fetch_add(1, Ordering::Relaxed);
                                    }
                                    LocalReplyKind::PreflightError
                                    | LocalReplyKind::DisabledTool => {
                                        heals.fetch_add(1, Ordering::Relaxed);
                                    }
                                    LocalReplyKind::SpillRead => {}
                                }
                                return DynamicToolDisposition::LocalReply { text, is_error };
                            }
                            VirtualizedCallDecision::ReadContextSpill {
                                path,
                                start_line,
                                byte_offset,
                                max_lines,
                                query,
                            } => {
                                let (text, is_error) = liftgate_spill::read_history(
                                    history,
                                    &path,
                                    start_line,
                                    byte_offset,
                                    max_lines,
                                    query,
                                )
                                .await;
                                reads.fetch_add(1, Ordering::Relaxed);
                                return DynamicToolDisposition::LocalReply { text, is_error };
                            }
                            VirtualizedCallDecision::ForwardToClient { .. } => {}
                        }
                    }
                    DynamicToolDisposition::SuspendToClient
                }
            };

            let drive = drive_stateful_session_step(
                checkout,
                recovery.as_ref(),
                stateful_pool.stateful_pool(),
                shared_process.as_ref(),
                &spawn_cfg,
                &session_cwd,
                base_url.as_deref(),
                dialect,
                &provider_id_for_run,
                resolved.catalog_generation,
                &resolved_model_worker,
                effort_for_run,
                joined_system_instructions.as_deref(),
                system_fp,
                tools_fp,
                &dynamic_tools,
                &req,
                &task_guard,
                dynamic_name,
                &custom_names_for_run,
                &conv_msgs_for_run,
                history_spill.as_ref(),
                enable_native_web_search,
                is_grok_native,
                resolved.optimization.code_mode_enhancements,
                resolved.profile.native_code_mode(),
                claude.as_ref(),
                claude_stop.as_ref(),
                delivery.as_ref(),
                Arc::downgrade(&telemetry_for_worker),
                mcp_server_for_worker.as_ref(),
                fresh_mcp_catalog,
                bridge_rules_for_mcp.as_deref(),
                &shared_mcp_for_run,
                &mcp_gen_tx,
                mcp_suspend_rx,
                &any_emitted_for_run,
                &cold_attempt,
                &st_tx,
                &mut on_tool_call,
            );
            tokio::pin!(drive);
            match tokio::time::timeout_at(deadline, &mut drive).await {
                Ok(result) => result,
                Err(_) => {
                    if let Some(stop) = &claude_stop {
                        stop.cancel();
                        let _ = tokio::time::timeout(Duration::from_millis(1200), &mut drive).await;
                    }
                    Err(StatefulRpcError::Timeout {
                        elapsed_ms: timeout_secs.saturating_mul(1_000),
                    })
                }
            }
        };
        // Keep the session driver out of the worker's state machine so
        // its resources and task borrow end as soon as polling stops.
        let mut run_fut = Box::pin(run_fut);

        let mut run_done = false;
        let mut run_outcome: Option<StatefulStepCompletion> = None;
        // Per-call deltas summed (a turn may span several calls: gateway-local 0-RTT tool
        // replies, Grok tool loops), the latest snapshot of each keyed call, else the
        // whole-prompt totals.
        let mut turn_usage = liftgate_provider_stateful::adapters::TurnUsage::default();
        // CodeBuddy credits: the latest report of each model call (message id, else request
        // id), summed, plus reports that name none.
        let mut credits_by_request: HashMap<String, u64> = HashMap::new();
        let mut credits_unkeyed = 0u64;
        let mut stop_reason = "end_turn".to_owned();
        let mut rpc_err: Option<StatefulRpcError> = None;
        let mut assistant_reasoning = String::new();
        let mut saw_claude_text = false;
        let mut assistant_text = String::new();
        let mut final_parts = Vec::new();
        let mut assistant_tool_calls: Vec<CanonicalPart> = Vec::new();
        let mut parked_mcp_calls: Vec<ParkedMcpCall> = Vec::new();
        let mut native_usage_ids = Vec::new();
        let mut mcp_coalesce_deadline: Option<tokio::time::Instant> = None;
        // A Claude turn can issue MCP calls before its preceding text has arrived.
        // Once sealed, leave any later requests on this session's channel.
        let mut deferred_calls = Vec::new();
        let mut sealed = false;
        let mut batch_limit = None;
        let mut mcp_call_seq = 0u64;
        let mut web = HostedWebCalls::default();
        let mut zero_rtt_count = 0usize;
        let resp_stem = response_id_stem(&response_id_for_store).to_owned();

        // Both loopback MCP and native dynamic tools can translate a small
        // model input into a much larger client script. Identify the tool
        // after routing, preserving both inputs for the inspector.
        let mut client_wait = None;
        let mut record_call = |id: &str,
                               wire_name: String,
                               wire_arguments: String,
                               name: &str,
                               args: &str,
                               custom: bool,
                               repaired: bool| {
            let spec = req.client_tools.iter().find(|tool| tool.name == name);
            let is_orchestrator = spec.is_some_and(is_code_mode_orchestrator_tool);
            task_guard.record_client_tool(name);
            if is_claude && client_wait.is_none() {
                client_wait = Some(ClientWaitLease::new(
                    req.recovery.as_ref().map(|link| link.usage_id.as_str()),
                ));
            }
            task_guard.begin_bound_call(
                ToolCallStart {
                    call_id: id.to_owned(),
                    route: ToolCallRoute::ClientRoundtrip,
                    wire_tool_name: wire_name,
                    client_tool_name: Some(name.to_owned()),
                    is_orchestrator,
                    code_language: if is_orchestrator {
                        crate::tool_calls::script_language(custom, args)
                    } else {
                        None
                    },
                    client_arguments: (wire_arguments != args).then(|| args.to_owned()),
                    wire_arguments,
                    v4a_auto_repaired: repaired,
                },
                client_wait.as_ref(),
            );
            spec.is_some_and(|tool| req.is_codex_cell_tool(tool))
        };

        loop {
            let cur_mcp_handle = match shared_mcp_handle.lock() {
                Ok(g) => g.clone(),
                Err(p) => p.into_inner().clone(),
            };
            let has_mcp =
                cur_mcp_handle.is_some() && !sealed && (!serial || deferred_calls.is_empty());
            let mcp_recv_fut = async {
                match cur_mcp_handle.as_ref() {
                    Some(handle) => {
                        let mut rx_guard = handle.call_rx().lock().await;
                        rx_guard.recv().await
                    }
                    None => std::future::pending().await,
                }
            };
            let coalesce_sleep_fut = async {
                match mcp_coalesce_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                () = cancel_child.cancelled() => {
                    if let Some(stop) = &claude_stop {
                        stop.cancel();
                        if !run_done {
                            let _ = tokio::time::timeout(Duration::from_millis(1200), &mut run_fut).await;
                        }
                    }
                    return;
                },
                () = coalesce_sleep_fut, if mcp_coalesce_deadline.is_some() => {
                    if is_claude {
                        if let Some(limit) = batch_limit
                            && tokio::time::Instant::now() < limit
                            && cur_mcp_handle.as_ref().and_then(|h| h.claude_observations.as_ref())
                                .is_some_and(liftgate_claude_tui::ToolObservations::pending) {
                            mcp_coalesce_deadline = Some(limit);
                            continue;
                        }
                        sealed = true;
                    }
                    mcp_coalesce_deadline = None;
                    let _ = mcp_suspend_tx.send(true);
                }
                // A dead peer may replace a still-referenced handle. Refresh
                // the receiver on every new registration, including retries.
                Ok(()) = mcp_gen_rx.changed(), if !run_done => {}
                Some(mut incoming) = mcp_recv_fut, if has_mcp => {
                    let Some(ref handle) = cur_mcp_handle else { continue };
                    let native_usage_id = incoming.claude_usage_id.take();
                    match handle.resolve_incoming_call(incoming, &req.client_tools) {
                        ResolvedMcpIncoming::ImmediateLocalReply { reply_tx, mut reply, kind } => {
                            zero_rtt_count = zero_rtt_count.saturating_add(1);
                            match kind {
                                LocalReplyKind::Search => task_guard.record_zero_rtt_search(),
                                LocalReplyKind::PreflightError | LocalReplyKind::DisabledTool => {
                                    task_guard.record_zero_rtt_preflight_heal();
                                }
                                LocalReplyKind::SpillRead => {}
                            }
                            if is_grok {
                                reply.content = grok::fit_content(history_spill.as_ref(), reply.content).await;
                            }
                            let _ = reply_tx.send(reply);
                        }
                        ResolvedMcpIncoming::ReadContextSpill { path, start_line, byte_offset, max_lines, query, reply_tx } => {
                            let (text, is_error) = liftgate_spill::read_history(
                                history_spill.as_ref(), &path, start_line, byte_offset, max_lines, query
                            ).await;
                            reads.fetch_add(1, Ordering::Relaxed);
                            let _ = reply_tx.send(McpToolCallReply {
                                content: vec![McpContentItem::Text { text }],
                                is_error,
                            });
                        }
                        ResolvedMcpIncoming::ForwardToClient {
                            wire_name,
                            wire_arguments,
                            client_name,
                            arguments,
                            is_custom,
                            patch_repaired,
                            reply_tx,
                        } => {
                            if recovery.as_ref().is_some_and(|r| r.already_completed(&client_name,&arguments,native_usage_id.as_deref())){
                                let _=reply_tx.send(McpToolCallReply{
                                    content:vec![McpContentItem::Text{text:"This call already completed in the imported history. Use its existing result. No new execution was requested.".into()}],
                                    is_error:true,
                                });
                                continue;
                            }
                            if let Some(id) = native_usage_id {
                                native_usage_ids.push(id);
                            }
                            any_client_event_emitted.store(true, Ordering::Release);
                            mcp_call_seq = mcp_call_seq.saturating_add(1);
                            let call_id = format!("call_{resp_stem}_{mcp_call_seq}");
                            let codex = record_call(&call_id, wire_name, wire_arguments.to_string(),
                                &client_name, &arguments, is_custom, patch_repaired);
                            assistant_tool_calls.push(CanonicalPart::ToolCall {
                                call_id: call_id.clone(),
                                name: client_name.clone(),
                                arguments: arguments.clone(),
                                is_custom,
                            });
                            parked_mcp_calls.push(ParkedMcpCall {
                                call_id: call_id.clone(),
                                tool_name: client_name.clone(),
                                cell: (codex && resolved.optimization.code_mode_enhancements)
                                    .then(|| CodexReply::from_input(wire_arguments, is_custom)),
                                reply_tx,
                            });
                            stop_reason = "tool_use".to_owned();
                            let call = TurnEvent::ClientToolCall {
                                call_id, name:client_name, arguments, is_custom,
                            };
                            let now = tokio::time::Instant::now();
                            if is_claude {
                                deferred_calls.push(call);
                                let limit = *batch_limit.get_or_insert(now + Duration::from_millis(600));
                                mcp_coalesce_deadline = Some(if deferred_calls.len() >= 32 {
                                    batch_limit = Some(now);
                                    now
                                } else {
                                    (now + Duration::from_millis(220)).min(limit)
                                });
                            } else {
                                let _ = events_tx.send(call).await;
                                mcp_coalesce_deadline.get_or_insert(now + Duration::from_millis(15));
                            }
                        }
                    }
                }
                maybe_ev = st_rx.recv() => {
                    match maybe_ev {
                        Some(Ok(ev)) => match ev {
                            StatefulStreamEvent::ClaudeSubmitted => {
                                if let Some(trace)=&recovery {trace.accepted().await;}
                            }
                            StatefulStreamEvent::ReasoningDelta(_) | StatefulStreamEvent::ClaudeFinalSummary(_) | StatefulStreamEvent::TextDelta(_) | StatefulStreamEvent::ClaudeText(..)
                                if recovery.as_ref().is_some_and(|r|r.pending_read()) => {},
                            ev @ (StatefulStreamEvent::ReasoningDelta(_) | StatefulStreamEvent::ClaudeFinalSummary(_)) => {
                                let (d,after_answer) = match ev {
                                    StatefulStreamEvent::ReasoningDelta(d) => (d,false),
                                    StatefulStreamEvent::ClaudeFinalSummary(d) => (d,true),
                                    _ => unreachable!("matched reasoning event"),
                                };
                                if after_answer {
                                    // Keep the visible answer final, not commentary. A late
                                    // summary has its own block and never splits body text.
                                    let _ = events_tx.send(TurnEvent::AnswerComplete).await;
                                }
                                if !d.is_empty() && assistant_reasoning.is_empty() && let Some(trace)=&recovery {trace.first_output(None);}
                                any_client_event_emitted.store(true, Ordering::Release);
                                // Responses closes the current commentary item on a
                                // thought. Codex replays each item as a separate text
                                // part. Keep those boundaries in the committed prefix.
                                if !after_answer && req.stream && matches!(protocol, TaskProtocol::OpenaiResponses)
                                    && !d.is_empty() && !assistant_text.trim().is_empty()
                                {
                                    final_parts.push(CanonicalPart::Text(std::mem::take(&mut assistant_text)));
                                }
                                assistant_reasoning.push_str(&d);
                                task_guard.record_thought(&d);
                                let _ = events_tx.send(TurnEvent::ThoughtDelta(d)).await;
                            }
                            event @ (StatefulStreamEvent::TextDelta(_) | StatefulStreamEvent::ClaudeText(..)) => {
                                let d=match event {
                                    StatefulStreamEvent::ClaudeText(d,source)=>{
                                        if !saw_claude_text && !d.is_empty() && let Some(trace)=&recovery {trace.first_output(Some(source));saw_claude_text=true;}
                                        d
                                    }
                                    StatefulStreamEvent::TextDelta(d)=>d,
                                    _=>unreachable!("matched text event"),
                                };
                                if let Some(limit) = batch_limit && !sealed {
                                    mcp_coalesce_deadline = Some((tokio::time::Instant::now() + Duration::from_millis(220)).min(limit));
                                }
                                any_client_event_emitted.store(true, Ordering::Release);
                                assistant_text.push_str(&d);
                                task_guard.record_text(&d);
                                let _ = events_tx.send(TurnEvent::TextDelta(d)).await;
                            }
                            StatefulStreamEvent::ToolCall {
                                id,
                                name: wire_name,
                                arguments_json: raw_args,
                                is_custom: raw_is_custom,
                            } => {
                                any_client_event_emitted.store(true, Ordering::Release);
                                let original_name = wire_name;
                                let wire_name = alias_to_client
                                    .get(&original_name)
                                    .unwrap_or(&original_name);
                                let (client_name, client_args, is_custom, patch_repaired) =
                                    if let Some(ref cat) = dynamic_catalog {
                                        let parsed = if raw_is_custom {
                                            json!({ "code": raw_args, "patch": raw_args, "input": raw_args })
                                        } else {
                                            serde_json::from_str::<Value>(&raw_args)
                                                .unwrap_or_else(|_| json!({}))
                                        };
                                        match cat.routing_table.resolve_call(
                                            wire_name,
                                            &parsed,
                                            &req.client_tools,
                                        ) {
                                            VirtualizedCallDecision::ForwardToClient {
                                                client_name,
                                                arguments,
                                                is_custom,
                                                patch_repaired,
                                            } => (client_name, arguments, is_custom, patch_repaired),
                                            _ => (
                                                wire_name.clone(),
                                                raw_args.clone(),
                                                raw_is_custom
                                                    || custom_tool_names.contains(wire_name),
                                                false,
                                            ),
                                        }
                                    } else {
                                        (
                                            wire_name.clone(),
                                            raw_args.clone(),
                                            raw_is_custom || custom_tool_names.contains(wire_name),
                                            false,
                                        )
                                    };
                                record_call(&id, original_name, raw_args, &client_name,
                                    &client_args, is_custom, patch_repaired);
                                assistant_tool_calls.push(CanonicalPart::ToolCall {
                                    call_id: id.clone(),
                                    name: client_name.clone(),
                                    arguments: client_args.clone(),
                                    is_custom,
                                });
                                stop_reason = "tool_use".to_owned();
                                let _ = events_tx
                                    .send(TurnEvent::ClientToolCall {
                                        call_id: id,
                                        name: client_name,
                                        arguments: client_args,
                                        is_custom,
                                    })
                                    .await;
                            }
                            StatefulStreamEvent::ProviderTool(tool) => {
                                web.update(&task_guard, &events_tx, &resp_stem, tool).await;
                            }
                            StatefulStreamEvent::HostedWeb(activity, report) => {
                                let emits_to_client = match &activity {
                                    HostedWebActivity::Search { .. } => client_emits_web_search,
                                    HostedWebActivity::Fetch { .. } => client_emits_web_fetch
                                        || (matches!(protocol, TaskProtocol::OpenaiResponses)
                                            && client_emits_web_search),
                                };
                                if emits_to_client {
                                    any_client_event_emitted.store(true, Ordering::Release);
                                }
                                web.record(&task_guard, &events_tx, &resp_stem, activity, report, None).await;
                            }
                            ev @ (StatefulStreamEvent::Usage { .. }
                            | StatefulStreamEvent::CallUsage { .. }
                            | StatefulStreamEvent::PromptUsageTotals(_)) => {
                                turn_usage.record(&ev);
                            }
                            StatefulStreamEvent::Credits {
                                request_id,
                                credits_milli,
                            } => match request_id {
                                Some(id) => {
                                    credits_by_request.insert(id, credits_milli);
                                }
                                None => {
                                    credits_unkeyed = credits_unkeyed.saturating_add(credits_milli);
                                }
                            },
                            StatefulStreamEvent::Completed { stop_reason: sr } => {
                                stop_reason = sr;
                            }
                        },
                        Some(Err(e)) => {
                            rpc_err = Some(e);
                            break;
                        }
                        None => {
                            if !run_done {
                                match (&mut run_fut).await {
                                    Ok(fin) => run_outcome = Some(fin),
                                    Err(e) => rpc_err = Some(e),
                                }
                            }
                            break;
                        }
                    }
                }
                res = &mut run_fut, if !run_done => {
                    run_done = true;
                    match res {
                        Ok(fin) => run_outcome = Some(fin),
                        Err(e) => {
                            rpc_err = Some(e);
                            break;
                        }
                    }
                }
            }
        }

        drop(run_fut);
        let missing_read = recovery
            .as_ref()
            .is_some_and(|r| r.pending_read() && !r.acknowledged());
        if missing_read {
            rpc_err.get_or_insert_with(|| StatefulRpcError::Upstream {
                kind: liftgate_provider_stateful::stdio_rpc::UpstreamFailure::InvalidRequest,
                message: "Claude Code did not confirm all history fragments".into(),
                refusal: None,
            });
        }
        if claude.as_ref().is_some_and(|access| {
            access.login.revoked()
                || telemetry_for_worker
                    .provider_registry()
                    .catalog_generation(&resolved.profile.id)
                    != resolved.catalog_generation
        }) {
            // A canceled login is not an upstream connectivity failure. In
            // particular a route must not repeat its prompt on a new account.
            if let Some(gate) = &delivery {
                gate.claim();
            }
            rpc_err = Some(liftgate_provider_stateful::claude::failure(
                liftgate_claude_tui::Error::SignInChanged,
            ));
        }
        if !deferred_calls.is_empty() && rpc_err.is_none() {
            if run_outcome
                .as_ref()
                .is_some_and(|fin| matches!(fin.outcome, DialectTurnOutcome::SuspendedClaude))
                && parked_mcp_calls.iter().all(|p| !p.reply_tx.is_closed())
            {
                for call in deferred_calls {
                    if events_tx.send(call).await.is_err() {
                        return;
                    }
                }
            } else {
                rpc_err = Some(liftgate_provider_stateful::claude::failure(
                    liftgate_claude_tui::Error::Incomplete,
                ));
            }
        }
        // Credits the upstream reported are charged whether or not the turn then completes.
        let credits_milli = credits_by_request
            .values()
            .fold(credits_unkeyed, |sum, c| sum.saturating_add(*c));
        if credits_milli > 0 {
            task_guard.set_credits_milli(credits_milli);
        }
        // The MCP reply goes back to the client before the CLI's Stop hook.
        // Read the same prompt cursor here, before parking or retiring the PTY.
        let mut shared_usage = None;
        let mut late_usage = None;
        if rpc_err.is_none()
            && let Some(fin) = run_outcome.as_ref()
            && matches!(fin.outcome, DialectTurnOutcome::SuspendedClaude)
            && let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                usage_tap,
                ..
            } = &fin.session.handle
        {
            if native_usage_ids.len() != parked_mcp_calls.len() {
                native_usage_ids.clear();
            }
            let sample = tokio::select! {
                biased;
                () = cancel_child.cancelled() => return,
                sample = usage_tap.for_tools(native_usage_ids) => sample,
            };
            match sample {
                Some(liftgate_claude_tui::UsageSample::New(usage)) => {
                    turn_usage.record(&StatefulStreamEvent::Usage {
                        spent: usage.total,
                        context: Some(usage.last),
                    });
                }
                Some(liftgate_claude_tui::UsageSample::Shared(usage)) => shared_usage = Some(usage),
                Some(liftgate_claude_tui::UsageSample::Pending(rx)) => {
                    late_usage = Some((rx, recovery.as_ref().map(|trace| trace.reporter())));
                }
                None => {}
            }
        }
        let usage = turn_usage.total();

        let local_reads = reads.load(Ordering::Relaxed);
        for _ in 0..local_reads {
            task_guard.record_zero_rtt_spill_read();
        }
        zero_rtt_count = zero_rtt_count.saturating_add(local_reads);
        if let Some(err) = rpc_err {
            let refused_model = matches!(
                &err,
                StatefulRpcError::Upstream {
                    kind: liftgate_provider_stateful::stdio_rpc::UpstreamFailure::ModelUnavailable,
                    ..
                }
            );
            for _ in 0..dyn_searches.load(Ordering::Relaxed) {
                task_guard.record_zero_rtt_search();
            }
            for _ in 0..dyn_heals.load(Ordering::Relaxed) {
                task_guard.record_zero_rtt_preflight_heal();
            }
            let mut acp_err = match err {
                StatefulRpcError::RateLimited { message, .. } => AcpError::UpstreamRateLimited {
                    model: resolved_model_worker.as_str().to_owned(),
                    detail: message,
                    retry_after_ms: None,
                    model_only: false,
                },
                StatefulRpcError::Timeout { elapsed_ms } => AcpError::TurnTimeout {
                    seconds: (elapsed_ms / 1_000).max(1),
                },
                StatefulRpcError::Upstream {
                    kind,
                    message,
                    refusal,
                } => {
                    if let Some(refusal) = &refusal {
                        crate::quota::observe_refusal(
                            &telemetry_for_worker,
                            &telemetry_for_worker.provider_registry(),
                            &provider_id_for_run,
                            refusal,
                        );
                    }
                    upstream_failure(
                        kind,
                        resolved_model_worker.as_str(),
                        message,
                        refusal.as_deref(),
                        crate::telemetry::unix_timestamp_ms(),
                    )
                }
                other => AcpError::Rpc {
                    method: "stateful_stdio",
                    code: -32000,
                    message: other.to_string(),
                },
            };
            if let Some(trace) = &recovery {
                let mut reset = None;
                let reason = if let AcpError::UpstreamRateLimited {
                    retry_after_ms,
                    model_only: false,
                    ..
                } = &mut acp_err
                    && let Some(access) = &claude
                    && let Some((delay, limit)) = crate::quota::claude_retry_after_ms(
                        &telemetry_for_worker.provider_registry(),
                        &provider_id_for_run,
                        Some(&access.login),
                    ) {
                    *retry_after_ms = Some(delay);
                    reset = Some(crate::telemetry::unix_timestamp_ms().saturating_add(delay));
                    limit
                } else if refused_model || trace.acknowledged() {
                    Failure::Upstream
                } else if missing_read {
                    Failure::IncompleteRead
                } else {
                    Failure::NotAcknowledged
                };
                trace.fail_with_reset(reason, reset);
            }
            // A dead peer can force a cold replay before the first event.
            let cold = cold_attempt.load(Ordering::Relaxed);
            if cold && initial_reused {
                task_guard.bind_session(&sess_label, false, resolved_model_worker.as_str());
                task_guard.set_tool_context(harness_id, orch_mode, 1);
            }
            task_guard.fail_with_context(
                acp_err.to_string(),
                Some(TurnCompletionDiagnostics {
                    delta_start_index: if cold {
                        0
                    } else {
                        indices.delta(initial_delta)
                    },
                    session_turn_index: if cold { 1 } else { initial_turn_idx },
                    routing_strategy: if cold {
                        LowCacheRoutingStrategy::ColdNewSession
                    } else {
                        LowCacheRoutingStrategy::PrefixHash
                    },
                    ..TurnCompletionDiagnostics::for_failure(&req, None)
                }),
            );
            let _ = events_tx.send(TurnEvent::Failed(Arc::new(acp_err))).await;
            return;
        }

        if !assistant_reasoning.is_empty() {
            final_parts.insert(0, CanonicalPart::Reasoning(assistant_reasoning));
        }
        if !assistant_text.is_empty() {
            final_parts.push(CanonicalPart::Text(assistant_text));
        }
        final_parts.extend(assistant_tool_calls);

        let reply = (!final_parts.is_empty()).then_some(CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: final_parts,
        });
        if let Some(reply) = &reply {
            conv_hashes.push(reply);
        }

        let current = claude.as_ref().is_none_or(|access| {
            !access.login.revoked()
                && telemetry_for_worker
                    .provider_registry()
                    .catalog_generation(&resolved.profile.id)
                    == resolved.catalog_generation
        });
        if req.retain_response_history && current && scope != HistoryScope::Unverified {
            let mut accumulated = req.messages.clone();
            accumulated.extend(reply.clone());
            telemetry_for_worker
                .provider_registry()
                .responses()
                .save_for(
                    response_id_for_store.clone(),
                    req.previous_response_id.as_deref(),
                    Conversation {
                        messages: accumulated,
                        developer_slots: req.developer_slots.clone(),
                        client_tools: req.client_tools.clone(),
                        detected_harness,
                    },
                    scope.clone(),
                );
        }

        let mut final_routing_strategy = LowCacheRoutingStrategy::ColdNewSession;
        let mut final_delta_start = 0usize;
        let mut final_turn_index = 1u64;
        let mut final_idle_ms: Option<u64> = None;

        if let Some(mut fin) = run_outcome {
            if dialect.is_acp() && !fin.reused {
                let (models, cli_model) = fin.session.handle.acp_catalog();
                super::acp::publish(
                    &telemetry_for_worker.provider_registry(),
                    &resolved.profile,
                    resolved.catalog_generation,
                    models,
                    cli_model,
                );
            }
            final_delta_start = fin.delta_start;
            final_idle_ms = fin.idle_ms;
            if fin.reused {
                final_routing_strategy = LowCacheRoutingStrategy::PrefixHash;
            }
            fin.session.turn_count = fin.session.turn_count.saturating_add(1);
            final_turn_index = fin.session.turn_count;
            // The requested model may be a harness alias absent from the
            // ACP catalog. Record the model the session actually used.
            let selected = fin.session.handle.active_model();
            let served = if dialect.is_acp() && !selected.is_empty() {
                selected
            } else {
                resolved_model_worker.as_str()
            };
            task_guard.bind_session(&fin.session.session_label, fin.reused, served);
            task_guard.set_tool_context(harness_id, orch_mode, final_turn_index);

            let mut pending_ids: Vec<String> = match &fin.outcome {
                DialectTurnOutcome::CompletedIdle | DialectTurnOutcome::SuspendedClaude => {
                    Vec::new()
                }
                DialectTurnOutcome::SuspendedCodexTools { pending }
                | DialectTurnOutcome::SuspendedPiTools { pending }
                | DialectTurnOutcome::SuspendedOmpTools { pending } => {
                    pending.iter().map(|p| p.call_id.clone()).collect()
                }
                DialectTurnOutcome::SuspendedAcpPrompt { pending_rpc, .. } => {
                    pending_rpc.iter().map(|p| p.call_id.clone()).collect()
                }
            };
            for pm in &parked_mcp_calls {
                if !pending_ids.contains(&pm.call_id) {
                    pending_ids.push(pm.call_id.clone());
                }
            }

            let active_mcp = match shared_mcp_handle.lock() {
                Ok(g) => g.clone(),
                Err(p) => p.into_inner().clone(),
            };
            let waiting = recovery.take().and_then(|trace| {
                trace.finish_accounted(
                    !pending_ids.is_empty() && current,
                    (usage.total_tokens > 0).then_some(usage),
                    shared_usage,
                )
            });
            fin.session.attached_state = active_mcp.map(|handle| {
                if current
                    && !parked_mcp_calls.is_empty()
                    && let Some(tools) = &handle.claude_observations
                {
                    tools.client_progress(tokio::time::Instant::now());
                }
                if let Some(lease) = &client_wait {
                    task_guard.park_client_calls(
                        lease,
                        &pending_ids,
                        &fin.session.session_label,
                        final_turn_index,
                        stateful_pool.stateful_pool().claude_tool_wait(),
                    );
                }
                Box::new(AttachedGrokMcpState {
                    handle,
                    parked_calls: parked_mcp_calls,
                    waiting,
                    client_wait,
                    serial,
                }) as Box<dyn std::any::Any + Send + Sync>
            });
            if let Some(history) = &history_spill {
                fin.session.history_refs = history.references();
            }
            if !is_claude {
                fin.session.tools_fingerprint = tools_fp;
            }
            fin.session.last_response_id = Some(response_id_for_store);
            fin.session.codex_thread.clone_from(&req.codex_thread);
            fin.session.codex_wait = if pending_ids.len() == 1 {
                reply.as_ref().and_then(|reply| {
                    liftgate_types::session_key::CodexWait::pending(
                        &req,
                        resolved_model_worker.as_str(),
                        &req.messages,
                        reply,
                    )
                })
            } else {
                None
            };
            fin.session.pending_tool_call_ids = pending_ids;
            fin.session.suspension = fin.outcome;
            (fin.session.conversation_len, fin.session.conversation_hash) = conv_hashes.resent();
            fin.session
                .remember_pending_history(req.recovery.as_ref(), reply.as_ref());

            let registry = telemetry_for_worker.provider_registry();
            if req.auxiliary_task.is_none()
                && current
                && scope != HistoryScope::Unverified
                && registry.catalog_generation(&resolved.profile.id) == resolved.catalog_generation
            {
                if let liftgate_provider_stateful::adapters::DialectSessionHandle::ClaudeCode {
                    version,
                    active_model,
                    mode,
                    checkpoint,
                    ..
                } = &fin.session.handle
                {
                    if !fin.session.is_suspended()
                        && fin.session.pending_tool_call_ids.is_empty()
                        && fin.session.tools_fingerprint == tools_fp
                        && fin.session.history_refs.is_empty()
                        && !cancel_child.is_cancelled()
                        && let (Some(checkpoint), Some(reply), Some(response)) =
                            (checkpoint, &reply, fin.session.last_response_id.as_deref())
                    {
                        let prefix = liftgate_types::session_key::hash_conversation_with_reply(
                            None,
                            &req.client_tools,
                            WebToolBridgeConfig::default(),
                            &resolved_model_worker,
                            &req.messages,
                            reply,
                        );
                        checkpoint
                            .save(prefix, response, fin.session.turn_count)
                            .await;
                    }
                    if claude
                        .as_ref()
                        .is_some_and(|access| !access.login.revoked())
                    {
                        registry.set_claude_session(
                            &resolved.profile.id,
                            resolved.catalog_generation,
                            Some(liftgate_types::telemetry::ClaudeCodeStatus {
                                version: version.clone(),
                                model: active_model.clone(),
                                code_mode: mode.enabled(),
                            }),
                        );
                    }
                }
                let pool = registry.stateful_pool();
                // Leave at most one completed idle CLI after the parent
                // finishes. Suspended calls continue to pin their sessions.
                if held_slot.is_some()
                    && !fin.session.is_suspended()
                    && fin.session.pending_tool_call_ids.is_empty()
                {
                    pool.retire_idle(shared_process.as_ref());
                }
                pool.checkin(fin.session);
            }
        }

        let ds = dyn_searches.load(Ordering::Relaxed);
        let dh = dyn_heals.load(Ordering::Relaxed);
        for _ in 0..ds {
            task_guard.record_zero_rtt_search();
        }
        for _ in 0..dh {
            task_guard.record_zero_rtt_preflight_heal();
        }
        zero_rtt_count = zero_rtt_count.saturating_add(ds + dh);

        task_guard.set_upstream_wire_summary(UpstreamWireSummary {
            zero_rtt_continuations: zero_rtt_count,
            ..upstream_wire
        });

        let web_cfg = WebToolBridgeConfig::default();
        let base_hash = format_conversation_hash_hex(&hash_conversation_state(
            None,
            &req.client_tools,
            web_cfg,
            &resolved_model_worker,
            &req.messages,
        ));
        let diag = TurnCompletionDiagnostics {
            routing_strategy: final_routing_strategy,
            delta_start_index: indices.delta(final_delta_start),
            session_turn_index: final_turn_index,
            session_idle_ms: final_idle_ms,
            previous_session_context_tokens: 0,
            model_switched: false,
            previous_model: None,
            previous_response_id: req.previous_response_id.as_deref(),
            prefix_hash_hex: None,
            base_state_hash_hex: &base_hash,
            reasoning_effort: resolved_effort,
            web_cfg,
            acp_system_append: None,
            tools_delta_xml: None,
            outbound_acp_blocks: &[],
            messages: &req.messages,
            client_tools: &req.client_tools,
            distill_harness: req.distillation_harness(),
            developer_slots: &req.developer_slots,
        };
        let billable = (!is_claude || usage != Default::default()).then_some(usage);
        let pending = late_usage
            .filter(|_| billable.is_none())
            .map(|(rx, reporter)| (rx, reporter, task_guard.shared_projection()));
        task_guard.complete_accounted(stop_reason.clone(), billable, shared_usage, Some(diag));
        if let Some((rx, reporter, project)) = pending {
            // This leg is complete. A later, matched native reading may only
            // annotate the row, never send more wire events or bill it again.
            tokio::spawn(async move {
                if let Ok(Ok(usage)) = tokio::time::timeout(Duration::from_secs(600), rx).await {
                    if let Some(reporter) = reporter {
                        reporter.shared_usage(usage);
                    }
                    project(usage);
                }
            });
        }
        let _ = events_tx
            .send(TurnEvent::Completed {
                usage: turn_usage.context(),
                stop_reason,
            })
            .await;
    });

    let mut stream =
        ActiveTurnStream::from_parts(resolved_model, response_id, events_rx, cancel_guard, worker);
    stream.history_scope = stream_scope;
    Ok(stream)
}

/// The gateway error for a turn a stateful CLI failed with a typed reason. A refusal that names
/// only some models (a CodeBuddy `quota` with its model, used up or not) stays scoped to the served
/// model, with its own reset as the retry time, so routing cools that model alone.
pub(super) fn upstream_failure(
    kind: liftgate_provider_stateful::stdio_rpc::UpstreamFailure,
    model: &str,
    detail: String,
    refusal: Option<&liftgate_provider_stateful::codebuddy::QuotaRefusal>,
    now_ms: u64,
) -> AcpError {
    use liftgate_provider_stateful::stdio_rpc::UpstreamFailure;
    use liftgate_route_graph::ErrorClass;

    // A reset already past (stale, or a clock apart) says nothing: the default cooldown applies.
    let retry_after_ms = refusal
        .and_then(|r| r.resets_at_unix_ms)
        .filter(|&at| at > now_ms)
        .map(|at| at.saturating_sub(now_ms));
    let model_only = refusal.is_some_and(liftgate_provider_quota::observed::model_scoped);
    match kind {
        UpstreamFailure::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
            model: model.to_owned(),
            detail,
            model_only,
            retry_after_ms: retry_after_ms.filter(|_| model_only),
        },
        UpstreamFailure::RateLimited => AcpError::UpstreamRateLimited {
            model: model.to_owned(),
            detail,
            retry_after_ms,
            model_only,
        },
        UpstreamFailure::ContextOverflow => AcpError::ContextLengthExceeded {
            model: model.to_owned(),
            detail,
        },
        UpstreamFailure::AuthRequired => AcpError::UpstreamFailed {
            class: ErrorClass::AuthFailed,
            detail,
        },
        UpstreamFailure::InvalidRequest => AcpError::UpstreamFailed {
            class: ErrorClass::InvalidRequest,
            detail,
        },
        UpstreamFailure::Unavailable => AcpError::UpstreamFailed {
            class: ErrorClass::UpstreamUnavailable,
            detail,
        },
        UpstreamFailure::Connection => AcpError::UpstreamFailed {
            class: ErrorClass::Connection,
            detail,
        },
        UpstreamFailure::ModelUnavailable => AcpError::UpstreamFailed {
            class: ErrorClass::ModelUnavailable,
            detail,
        },
    }
}
