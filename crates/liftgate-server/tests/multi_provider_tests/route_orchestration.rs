use super::*;

#[derive(Clone)]
enum MockPromptBehavior {
    Succeed(String),
    FailBeforeFirstByte(MockFailureKind),
    /// A prompt that says `hold` succeeds once released. Any other fails.
    HoldOrFail(Arc<tokio::sync::Notify>),
    EmitThenFail {
        chunk: String,
        failure: MockFailureKind,
    },
}

#[derive(Clone, Copy)]
enum MockFailureKind {
    QuotaExhausted,
}

impl MockFailureKind {
    fn into_acp_error(self) -> AcpError {
        match self {
            Self::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
                model: "gemini-4-carbon-high".to_owned(),
                detail: "account quota exhausted".to_owned(),
                model_only: false,
                retry_after_ms: None,
            },
        }
    }
}

struct RouteMockBackend {
    tag: String,
    behavior: MockPromptBehavior,
    sessions_created: AtomicUsize,
    prompt_calls: Arc<AtomicUsize>,
    /// Its process: a session starts it, parking ends it.
    online: AtomicBool,
    /// How long parking takes.
    ends_after: std::time::Duration,
}

impl RouteMockBackend {
    fn new(tag: &str, behavior: MockPromptBehavior, prompt_calls: Arc<AtomicUsize>) -> Self {
        Self {
            tag: tag.to_owned(),
            behavior,
            sessions_created: AtomicUsize::new(0),
            prompt_calls,
            online: AtomicBool::new(false),
            ends_after: std::time::Duration::from_secs(if tag == SLOW_TO_END { 20 } else { 0 }),
        }
    }
}

impl liftgate_server::agy_instances::ManagedAgyBackend for RouteMockBackend {}

impl AcpBackend for RouteMockBackend {
    fn available_models(&self) -> Vec<AvailableModel> {
        ["gemini-4-carbon-high", "claude-opus-5-5-high"]
            .map(|id| AvailableModel {
                model_id: id.to_owned(),
                name: id.to_owned(),
            })
            .to_vec()
    }

    fn running(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }

    async fn park_if_idle(&self, on_park: impl FnOnce() + Send) {
        if self.online.load(Ordering::SeqCst) {
            on_park();
            tokio::time::sleep(self.ends_after).await;
            self.online.store(false, Ordering::SeqCst);
        }
    }

    async fn create_session(&self, _system_append: &str) -> Result<SessionNewResult, AcpError> {
        self.online.store(true, Ordering::SeqCst);
        let n = self.sessions_created.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(SessionNewResult {
            tier_name: None,
            session_id: SessionId::try_new(format!("{}_sess_{n}", self.tag)).unwrap(),
            modes: ModesCatalog::default(),
            models: ModelsCatalog {
                available_models: self.available_models(),
                current_model_id: Some("gemini-4-carbon-high".to_owned()),
            },
        })
    }

    async fn set_session_mode(
        &self,
        _session_id: &SessionId,
        _mode_id: &AcpModeId,
    ) -> Result<(), AcpError> {
        Ok(())
    }

    async fn set_session_model(
        &self,
        _session_id: &SessionId,
        _model_id: &ModelId,
    ) -> Result<(), AcpError> {
        Ok(())
    }

    async fn start_prompt(
        &self,
        _session_id: &SessionId,
        prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> Result<PromptTurnResult, AcpError> {
        self.prompt_calls.fetch_add(1, Ordering::SeqCst);
        let held = MockPromptBehavior::Succeed("held".to_owned());
        let behavior = match &self.behavior {
            MockPromptBehavior::HoldOrFail(release) if format!("{prompt:?}").contains("hold") => {
                release.notified().await;
                &held
            }
            MockPromptBehavior::HoldOrFail(_) => {
                return Err(MockFailureKind::QuotaExhausted.into_acp_error());
            }
            behavior => behavior,
        };
        match behavior {
            MockPromptBehavior::HoldOrFail(_) => unreachable!("settled above"),
            MockPromptBehavior::Succeed(reply) => {
                let _ = updates_tx
                    .send(SessionUpdatePayload::AgentMessageChunk {
                        content: liftgate_types::acp::AcpChunkContent {
                            content_type: "text".to_owned(),
                            text: reply.clone(),
                        },
                    })
                    .await;
                Ok(PromptTurnResult {
                    stop_reason: "end_turn".to_owned(),
                    usage: liftgate_types::acp::AcpUsage::default(),
                    error: None,
                })
            }
            MockPromptBehavior::FailBeforeFirstByte(kind) => Err(kind.into_acp_error()),
            MockPromptBehavior::EmitThenFail { chunk, failure } => {
                let _ = updates_tx
                    .send(SessionUpdatePayload::AgentMessageChunk {
                        content: liftgate_types::acp::AcpChunkContent {
                            content_type: "text".to_owned(),
                            text: chunk.clone(),
                        },
                    })
                    .await;
                // Yield briefly so the turn runner forwards the chunk before the failure arrives.
                tokio::task::yield_now().await;
                Err(failure.into_acp_error())
            }
        }
    }

    fn abort_session_nonblocking(&self, _session_id: &SessionId) {}

    async fn close_session(&self, _session_id: &SessionId) -> Result<(), AcpError> {
        Ok(())
    }

    fn process_telemetry(&self, default_model: &str, acp_mode: &str) -> AcpProcessTelemetry {
        DummyAcpBackend.process_telemetry(default_model, acp_mode)
    }
}

/// The backend with this tag takes longer to end than a request may wait.
const SLOW_TO_END: &str = "slow-to-end";

/// Two agy instances, `agy` and `agy-backup`, each behaving as told; the calls each one got.
fn build_two_instance_router(
    primary_behavior: MockPromptBehavior,
    fallback_behavior: MockPromptBehavior,
) -> (
    axum::Router,
    Arc<TelemetryHub>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    build_tagged_router("agy", primary_behavior, fallback_behavior)
}

fn build_tagged_router(
    primary_tag: &str,
    primary_behavior: MockPromptBehavior,
    fallback_behavior: MockPromptBehavior,
) -> (
    axum::Router,
    Arc<TelemetryHub>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let mut cfg = ProviderRegistryConfig::default();
    let backup_id = ProviderId::try_new("agy-backup").unwrap();
    let mut backup = ProviderProfileConfig::builtin(backup_id, ProviderDriverKind::AgyAcp);
    // Another account: a home of its own.
    backup.data_dir = Some("/agy-backup".into());
    cfg.upsert(backup);
    let registry = ProviderRuntimeRegistry::in_memory(cfg, None);

    let telemetry = Arc::new(TelemetryHub::with_telemetry_config(TelemetryConfig {
        cache: CacheTelemetryConfig::default(),
        tool_calls: ToolCallLimits::default(),
        context_capture: ContextCaptureConfig::default(),
        pricing_path: None,
        usage_path: None,
        ..Default::default()
    }));
    telemetry.set_provider_registry(Arc::new(registry));

    let primary_calls = Arc::new(AtomicUsize::new(0));
    let fallback_calls = Arc::new(AtomicUsize::new(0));
    let primary_backend = Arc::new(RouteMockBackend::new(
        primary_tag,
        primary_behavior,
        Arc::clone(&primary_calls),
    ));
    let fallback_backend = Arc::new(RouteMockBackend::new(
        "agy-backup",
        fallback_behavior,
        Arc::clone(&fallback_calls),
    ));
    let p_clone = Arc::clone(&primary_backend);
    let f_clone = Arc::clone(&fallback_backend);
    let factory: liftgate_server::agy_instances::AgyBackendFactory<RouteMockBackend> =
        Arc::new(move |profile, _data_dir, _proxy| {
            let b = if profile.id.as_str() == "agy-backup" {
                Arc::clone(&f_clone)
            } else {
                Arc::clone(&p_clone)
            };
            Box::pin(async move { Ok(b) })
        });
    let agy_backends = Arc::new(
        liftgate_server::agy_instances::AgyBackendPool::with_factory(
            Arc::clone(&primary_backend),
            factory,
        ),
    );
    let limits = GatewayLimits::default();
    let state = AppState {
        backend: Arc::clone(&primary_backend),
        agy_backends,
        pool: Arc::new(SessionPool::new(limits)),
        telemetry: Arc::clone(&telemetry),
        config: GatewayRuntimeConfig {
            resources: None,
            title_model_file: None,
            spill_dir: None,
            settings_path: None,
            default_model: ModelId::fallback_primary().into(),
            acp_mode: AcpModeId::try_new("agent").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(true)),
            mcp_server: None,
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    };
    (
        build_router(state),
        telemetry,
        primary_calls,
        fallback_calls,
    )
}

/// `coding`: `agy` first, then `agy-backup` on the failures `errors` names.
async fn create_coding_chain(router: &axum::Router, errors: Value) {
    commit_ops(
        router,
        json!([
            {"op": "create_route", "id": "coding"},
            {"op": "replace", "route": "coding", "document": {
                "id": "coding",
                "root": {"kind": "chain", "id": "root", "stages": [
                    {"kind": "pool", "id": "main", "members": [
                        {"kind": "instance", "id": "main.agy", "instance": "agy"}
                    ]},
                    {"kind": "pool", "id": "backup", "when": {"errors": errors}, "members": [
                        {"kind": "instance", "id": "backup.agy", "instance": "agy-backup"}
                    ]}
                ]}
            }}
        ]),
    )
    .await;
}

async fn turn(
    router: &axum::Router,
    uri: &str,
    session: Option<&str>,
    input: &str,
    stream: bool,
) -> (StatusCode, String) {
    turn_with(router, uri, session, "gemini-4-carbon-high", input, stream).await
}

async fn turn_with(
    router: &axum::Router,
    uri: &str,
    session: Option<&str>,
    model: &str,
    input: &str,
    stream: bool,
) -> (StatusCode, String) {
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(session) = session {
        req = req.header("x-liftgate-session-id", session);
    }
    let resp = router
        .clone()
        .oneshot(
            req.body(Body::from(
                json!({ "model": model, "input": input, "stream": stream }).to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body =
        String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    (status, body)
}

#[tokio::test]
async fn a_chain_fails_over_before_the_first_byte_and_the_session_stays_below() {
    let (router, telemetry, primary_calls, fallback_calls) = build_two_instance_router(
        MockPromptBehavior::FailBeforeFirstByte(MockFailureKind::QuotaExhausted),
        MockPromptBehavior::Succeed("hello from backup".to_owned()),
    );
    create_coding_chain(&router, json!(["quota_exhausted"])).await;

    let (status, body) = turn(
        &router,
        "/p/route:coding/v1/responses",
        Some("sess-chain-1"),
        "hi",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        parsed["output"][0]["content"][0]["text"],
        "hello from backup"
    );
    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);

    // The trace shows the failed attempt, the move down the chain and where it ended.
    let (status, traces) = api(&router, "GET", "/api/traces?route=coding", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let trace = &traces[0];
    assert_eq!(trace["result"]["status"], "ok", "{trace}");
    assert_eq!(trace["result"]["instance"], "agy-backup");
    let recent = telemetry.snapshot_tasks().3;
    let served = recent
        .iter()
        .find(|t| t.provider_id == "agy-backup" && t.task_id == parsed["id"])
        .unwrap();
    assert_eq!(served.route_trace.as_deref(), trace["id"].as_str());
    let steps = trace["steps"].as_array().unwrap();
    assert!(steps.iter().any(|s| s["step"] == "failover"
        && s["via"] == "chain"
        && s["error"] == "quota_exhausted"));
    assert!(
        steps
            .iter()
            .any(|s| s["step"] == "attempt" && s["instance"] == "agy" && s["outcome"] == "failed")
    );

    // The quota failure cooled `agy` down; clearing it does not move the session back up.
    let (_, instances) = api(&router, "GET", "/api/instances", None, None).await;
    let agy = instances
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "agy")
        .unwrap();
    assert_eq!(agy["cooldowns"][0]["error"], "quota_exhausted", "{agy}");
    let (status, cleared) = api(
        &router,
        "DELETE",
        "/api/instances/agy/cooldowns",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["cleared"], true);

    let (status, _) = turn(
        &router,
        "/p/route:coding/v1/responses",
        Some("sess-chain-1"),
        "again",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        primary_calls.load(Ordering::SeqCst),
        1,
        "the session stays where it moved"
    );
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 2);

    // Both instances now advertise the same model. A task's accepted owner
    // cannot change with graph order, cooldowns or an instance disappearing.
    let (router, _, primary, fallback) = build_two_instance_router(
        MockPromptBehavior::FailBeforeFirstByte(MockFailureKind::QuotaExhausted),
        MockPromptBehavior::Succeed("backup".to_owned()),
    );
    create_coding_chain(&router, json!(["quota_exhausted"])).await;
    for (owner, expected) in [("agy-backup", true), ("agy", false), ("removed", false)] {
        let url = format!("/l/codex/testing/p/route:coding/delegate/{owner}/v1/responses");
        let (status, body) = turn(&router, &url, None, "check", false).await;
        assert_eq!(status.is_success(), expected, "{owner} {status} {body}");
    }
    assert_eq!(primary.load(Ordering::SeqCst), 1);
    assert_eq!(fallback.load(Ordering::SeqCst), 1);
}

/// `turns`: `first`, then `second` when a quota runs out, one of them online at a time.
async fn create_turns(router: &axum::Router, first: &str, second: &str) {
    commit_ops(
        router,
        json!([{"op": "create_route", "id": "turns", "root": {
        "kind": "pool", "id": "root", "select": "priority", "max_online": 1,
        "failover": {"errors": ["quota_exhausted", "upstream_unavailable"]},
        "members": [
            {"kind": "instance", "id": "one", "instance": first},
            {"kind": "instance", "id": "two", "instance": second}
        ]}}]),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_limit_on_accounts_holds_for_every_model_and_within_the_queue_timeout() {
    let uri = "/p/route:turns/v1/responses";
    let hello = || MockPromptBehavior::Succeed("hello from backup".to_owned());

    // `agy` has no Gemini quota left, but a Claude turn still runs there.
    let release = Arc::new(tokio::sync::Notify::new());
    let (router, _telemetry, _, backup_calls) = build_two_instance_router(
        MockPromptBehavior::HoldOrFail(Arc::clone(&release)),
        hello(),
    );
    create_turns(&router, "agy", "agy-backup").await;
    let claude = tokio::spawn({
        let router = router.clone();
        async move {
            turn_with(
                &router,
                uri,
                Some("held"),
                "claude-opus-5-5-high",
                "hold",
                false,
            )
            .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let (status, body) = turn(&router, uri, Some("gemini"), "hi", false).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("accounts_busy"), "{body}");
    assert_eq!(backup_calls.load(Ordering::SeqCst), 0);
    // The backup was never asked, so the wait is not held against it.
    let (_, instances) = api(&router, "GET", "/api/instances", None, None).await;
    let all = instances.as_array().unwrap();
    let backup = all.iter().find(|i| i["id"] == "agy-backup").unwrap();
    assert_eq!(backup["cooldowns"], json!([]));
    release.notify_one();
    let (status, body) = claude.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = turn(&router, uri, Some("gemini"), "hi", false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(backup_calls.load(Ordering::SeqCst), 1);

    // `agy` is idle, but its process takes longer to end than a request may wait.
    let (router, _telemetry, _, backup_calls) = build_tagged_router(
        SLOW_TO_END,
        MockPromptBehavior::Succeed("hi".to_owned()),
        hello(),
    );
    create_turns(&router, "agy-backup", "agy").await;
    let (status, body) = turn(&router, "/p/agy/v1/responses", None, "hi", false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = tokio::time::Instant::now();
    let (status, body) = turn(&router, uri, Some("late"), "hi", false).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("accounts_busy"), "{body}");
    assert!(asked.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(backup_calls.load(Ordering::SeqCst), 0);
    // The process still ends, and then there is room.
    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
    let (status, body) = turn(&router, uri, Some("late"), "hi", false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test(start_paused = true)]
async fn an_account_out_of_quota_goes_offline_and_the_next_one_takes_over() {
    let (router, _telemetry, primary_calls, backup_calls) = build_two_instance_router(
        MockPromptBehavior::FailBeforeFirstByte(MockFailureKind::QuotaExhausted),
        MockPromptBehavior::Succeed("hello from backup".to_owned()),
    );
    commit_ops(
        &router,
        json!([
            {"op": "create_route", "id": "turns", "root": {
                "kind": "pool", "id": "root", "select": "priority",
                "failover": {"errors": ["quota_exhausted"]},
                "members": [
                    {"kind": "instance", "id": "one", "instance": "agy"},
                    {"kind": "instance", "id": "two", "instance": "agy-backup"}
                ]}},
            {"op": "update", "route": "turns", "node": "root", "set": {"max_online": 1}}
        ]),
    )
    .await;
    let uri = "/p/route:turns/v1/responses";
    let (status, body) = turn(&router, uri, Some("sess-turns-1"), "hi", false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("hello from backup"), "{body}");

    // The first account's process ends once its turn is over.
    let mut presence = Value::Null;
    for _ in 0..50 {
        let (_, instances) = api(&router, "GET", "/api/instances", None, None).await;
        let of = |id: &str| {
            let all = instances.as_array().unwrap();
            all.iter().find(|i| i["id"] == id).unwrap()["presence"].clone()
        };
        presence = json!([of("agy"), of("agy-backup")]);
        if presence == json!(["offline", "idle"]) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(presence, json!(["offline", "idle"]));

    // Neither that session nor a new one asks the first account again.
    for session in ["sess-turns-1", "sess-turns-2"] {
        let (status, body) = turn(&router, uri, Some(session), "again", false).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(backup_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn nothing_fails_over_after_the_first_byte() {
    let (router, _telemetry, primary_calls, fallback_calls) = build_two_instance_router(
        MockPromptBehavior::EmitThenFail {
            chunk: "hello ".to_owned(),
            failure: MockFailureKind::QuotaExhausted,
        },
        MockPromptBehavior::Succeed("fallback should not run".to_owned()),
    );
    create_coding_chain(&router, json!(["quota_exhausted"])).await;

    let (status, body) = turn(&router, "/p/route:coding/v1/responses", None, "hi", true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("hello "),
        "expected the streamed first byte: {body}"
    );
    assert!(!body.contains("fallback should not run"), "{body}");
    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
}
