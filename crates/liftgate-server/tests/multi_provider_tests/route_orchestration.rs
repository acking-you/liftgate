use super::*;

#[derive(Clone)]
enum MockPromptBehavior {
    Succeed(String),
    FailBeforeFirstByte(MockFailureKind),
    EmitThenFail {
        chunk: String,
        failure: MockFailureKind,
    },
}

#[derive(Clone, Copy)]
enum MockFailureKind {
    QuotaExhausted,
    RateLimited,
}

impl MockFailureKind {
    fn into_acp_error(self) -> AcpError {
        match self {
            Self::QuotaExhausted => AcpError::UpstreamQuotaExhausted {
                model: "gemini-4-carbon-high".to_owned(),
                detail: "account quota exhausted".to_owned(),
            },
            Self::RateLimited => AcpError::UpstreamRateLimited {
                model: "gemini-4-carbon-high".to_owned(),
                detail: "429 capacity exhausted".to_owned(),
            },
        }
    }
}

struct RouteMockBackend {
    tag: String,
    behavior: MockPromptBehavior,
    sessions_created: AtomicUsize,
    prompt_calls: Arc<AtomicUsize>,
}

impl RouteMockBackend {
    fn new(tag: &str, behavior: MockPromptBehavior, prompt_calls: Arc<AtomicUsize>) -> Self {
        Self {
            tag: tag.to_owned(),
            behavior,
            sessions_created: AtomicUsize::new(0),
            prompt_calls,
        }
    }
}

impl liftgate_server::agy_instances::ManagedAgyBackend for RouteMockBackend {}

impl AcpBackend for RouteMockBackend {
    fn available_models(&self) -> Vec<AvailableModel> {
        vec![AvailableModel {
            model_id: "gemini-4-carbon-high".to_owned(),
            name: "Gemini 4 Carbon (High)".to_owned(),
        }]
    }

    async fn create_session(&self, _system_append: &str) -> Result<SessionNewResult, AcpError> {
        let n = self.sessions_created.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(SessionNewResult {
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
        _prompt: &[AcpPromptBlock],
        updates_tx: mpsc::Sender<SessionUpdatePayload>,
    ) -> Result<PromptTurnResult, AcpError> {
        self.prompt_calls.fetch_add(1, Ordering::SeqCst);
        match &self.behavior {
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
    let mut cfg = ProviderRegistryConfig::default();
    let backup_id = ProviderId::try_new("agy-backup").unwrap();
    cfg.upsert(ProviderProfileConfig::builtin(
        backup_id,
        ProviderDriverKind::AgyAcp,
    ));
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
        "agy",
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
            title_model_file: None,
            spill_dir: None,
            settings_path: None,
            default_model: ModelId::fallback_primary(),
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

/// One API call: status and JSON answer (`null` when not JSON).
async fn api(
    router: &axum::Router,
    method: &str,
    uri: &str,
    origin: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:8787");
    if let Some(origin) = origin {
        req = req.header("origin", origin);
    }
    let req = match body {
        Some(body) => req
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Opens a config changeset, applies `ops` and commits it; the commit's answer.
async fn commit_ops(router: &axum::Router, ops: Value) -> Value {
    let (status, opened) = api(
        router,
        "POST",
        "/api/changesets",
        None,
        Some(json!({"scope": "config"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let id = opened["id"].as_str().unwrap().to_owned();
    let (status, applied) = api(
        router,
        "POST",
        &format!("/api/changesets/{id}/ops"),
        None,
        Some(json!({ "ops": ops })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let (status, committed) = api(
        router,
        "POST",
        &format!("/api/changesets/{id}/commit"),
        None,
        Some(json!({ "message": "test" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{committed}");
    committed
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
                json!({ "model": "gemini-4-carbon-high", "input": input, "stream": stream })
                    .to_string(),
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
    let (router, _telemetry, primary_calls, fallback_calls) = build_two_instance_router(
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
}

#[tokio::test]
async fn a_failure_no_transition_names_reaches_the_client() {
    let (router, _telemetry, primary_calls, fallback_calls) = build_two_instance_router(
        MockPromptBehavior::FailBeforeFirstByte(MockFailureKind::RateLimited),
        MockPromptBehavior::Succeed("should not be used".to_owned()),
    );
    create_coding_chain(&router, json!(["quota_exhausted"])).await;

    let (status, _) = turn(&router, "/p/route:coding/v1/responses", None, "hi", false).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);
    let (_, traces) = api(&router, "GET", "/api/traces", None, None).await;
    assert_eq!(traces[0]["result"]["status"], "failed", "{traces}");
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

#[tokio::test]
async fn rule_changes_wait_for_their_commit_and_writes_keep_the_origin_guard() {
    let (router, _telemetry, _p, _f) = build_two_instance_router(
        MockPromptBehavior::Succeed("a".to_owned()),
        MockPromptBehavior::Succeed("b".to_owned()),
    );

    // A write from another web origin is refused.
    let (status, _) = api(
        &router,
        "POST",
        "/api/changesets",
        Some("https://evil.example"),
        Some(json!({"scope": "config"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A draft changes nothing until it is committed.
    let (status, opened) = api(
        &router,
        "POST",
        "/api/changesets",
        Some("http://127.0.0.1:8787"),
        Some(json!({"scope": "config"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let cs = opened["id"].as_str().unwrap().to_owned();
    let (status, applied) = api(
        &router,
        "POST",
        &format!("/api/changesets/{cs}/ops"),
        None,
        Some(json!({"ops": [
            {"op": "create_route", "id": "coding", "from": "default"},
            {"op": "bind_harness", "harness": "codex", "route": "coding"}
        ]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let (_, routes) = api(&router, "GET", "/api/routes", None, None).await;
    assert!(
        routes
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["id"] != "coding"),
        "{routes}"
    );
    let (_, harnesses) = api(&router, "GET", "/api/harnesses", None, None).await;
    let codex = harnesses
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "codex")
        .unwrap();
    assert!(codex.get("route").is_none(), "{codex}");

    let (status, diff) = api(
        &router,
        "GET",
        &format!("/api/changesets/{cs}/diff"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(diff["config"].is_object(), "{diff}");

    let (status, committed) = api(
        &router,
        "POST",
        &format!("/api/changesets/{cs}/commit"),
        None,
        Some(json!({"message": "codex gets its own graph"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{committed}");
    assert_eq!(committed["committed"], true);
    let (_, routes) = api(&router, "GET", "/api/routes", None, None).await;
    assert!(
        routes
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == "coding")
    );
    let (_, harnesses) = api(&router, "GET", "/api/harnesses", None, None).await;
    let codex = harnesses
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "codex")
        .unwrap();
    assert_eq!(codex["route"], "coding");
    let (_, history) = api(&router, "GET", "/api/routing/history", None, None).await;
    assert_eq!(
        history[0]["message"], "codex gets its own graph",
        "{history}"
    );

    // Two drafts of the same graph: the second commit sees a conflict until it rebases.
    let open = || async {
        let (_, v) = api(
            &router,
            "POST",
            "/api/changesets",
            None,
            Some(json!({"scope": "config"})),
        )
        .await;
        v["id"].as_str().unwrap().to_owned()
    };
    let first = open().await;
    let second = open().await;
    for (cs, name) in [(&first, "One"), (&second, "Two")] {
        let (status, body) = api(
            &router,
            "POST",
            &format!("/api/changesets/{cs}/ops"),
            None,
            Some(json!({"ops": [{"op": "set_route", "route": "coding", "set": {"name": name}}]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, _) = api(
        &router,
        "POST",
        &format!("/api/changesets/{first}/commit"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, conflict) = api(
        &router,
        "POST",
        &format!("/api/changesets/{second}/commit"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"]["code"], "conflict");
    let (status, rebased) = api(
        &router,
        "POST",
        &format!("/api/changesets/{second}/commit"),
        None,
        Some(json!({"rebase": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rebased}");
    let (_, coding) = api(&router, "GET", "/api/routes/coding", None, None).await;
    assert_eq!(coding["name"], "Two");

    // A draft naming an unknown instance does not commit.
    let bad = open().await;
    let (status, _) = api(
        &router,
        "POST",
        &format!("/api/changesets/{bad}/ops"),
        None,
        Some(
            json!({"ops": [{"op": "add", "route": "coding", "parent": "root",
            "node": {"kind": "instance", "instance": "nobody"}}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, refused) = api(
        &router,
        "POST",
        &format!("/api/changesets/{bad}/commit"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["error"]["code"], "invalid_draft");
}

#[tokio::test]
async fn a_session_change_waits_for_its_commit() {
    let (router, _telemetry, agy_calls, backup_calls) = build_two_instance_router(
        MockPromptBehavior::Succeed("from agy".to_owned()),
        MockPromptBehavior::Succeed("from backup".to_owned()),
    );
    // Codex sessions route with a pool of both, agy first.
    commit_ops(
        &router,
        json!([
            {"op": "create_route", "id": "duo", "root": {"kind": "pool", "id": "root", "select": "priority", "members": [
                {"kind": "instance", "id": "root.agy", "instance": "agy"},
                {"kind": "instance", "id": "root.backup", "instance": "agy-backup"}
            ]}},
            {"op": "bind_harness", "harness": "codex", "route": "duo"}
        ]),
    )
    .await;

    // A launch scope names the harness and the launch.
    let uri = "/l/codex/l_test1/v1/responses";
    let (status, body) = turn(&router, uri, Some("sess-tune-1"), "hi", false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("from agy"));

    let launch = [("x-liftgate-launch", "codex/l_test1")];
    let get_self = || async {
        let mut req = Request::builder().method("GET").uri("/api/sessions/self");
        for (k, v) in launch {
            req = req.header(k, v);
        }
        let resp = router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let own = get_self().await;
    let session = own["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(own["session"]["harness"], "codex", "{own}");
    assert_eq!(own["session"]["graph"]["id"], "duo");

    // Rebind the session to agy-backup in a draft: nothing moves yet.
    let (status, opened) = api(
        &router,
        "POST",
        "/api/changesets",
        None,
        Some(json!({"scope": {"session": session}})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let cs = opened["id"].as_str().unwrap().to_owned();
    let (status, _) = api(
        &router,
        "POST",
        &format!("/api/changesets/{cs}/ops"),
        None,
        Some(json!({"ops": [{"op": "rebind", "instance": "agy-backup"}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = turn(&router, uri, Some("sess-tune-1"), "still agy", false).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("from agy"), "{body}");

    let (status, committed) = api(
        &router,
        "POST",
        &format!("/api/changesets/{cs}/commit"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{committed}");
    let (status, body) = turn(&router, uri, Some("sess-tune-1"), "now backup", false).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("from backup"), "{body}");
    assert_eq!(agy_calls.load(Ordering::SeqCst), 2);
    assert_eq!(backup_calls.load(Ordering::SeqCst), 1);

    // Another session of the same harness is not affected.
    let (status, body) = turn(&router, uri, Some("sess-tune-2"), "hello", false).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("from agy"), "{body}");
}

#[tokio::test]
async fn mcp_tools_run_the_gateway_operations() {
    let (router, _telemetry, _p, _f) = build_two_instance_router(
        MockPromptBehavior::Succeed("a".to_owned()),
        MockPromptBehavior::Succeed("b".to_owned()),
    );
    let rpc = |body: Value, origin: Option<&'static str>| {
        let router = router.clone();
        async move {
            let mut req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:8787")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream");
            if let Some(origin) = origin {
                req = req.header("origin", origin);
            }
            let resp = router
                .oneshot(req.body(Body::from(body.to_string())).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), 4 << 20).await.unwrap();
            (
                status,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            )
        }
    };
    let (status, init) = rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "liftgate");
    let (status, _) = rpc(
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (status, _) = rpc(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        Some("https://evil.example"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, listed) = rpc(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        None,
    )
    .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"liftgate_changeset_commit"));

    let (_, opened) = rpc(
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
        "name": "liftgate_changeset_open", "arguments": {"scope": "config"}}}),
        None,
    )
    .await;
    assert_eq!(opened["result"]["isError"], false, "{opened}");
    let cs = opened["result"]["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, edited) = rpc(
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
        "name": "liftgate_changeset_edit", "arguments": {"changeset_id": cs, "ops": [
            {"op": "create_route", "id": "from-mcp", "from": "default"}]}}}),
        None,
    )
    .await;
    assert_eq!(edited["result"]["isError"], false, "{edited}");
    let (_, committed) = rpc(json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {
        "name": "liftgate_changeset_commit", "arguments": {"changeset_id": cs, "message": "via mcp"}}}), None).await;
    assert_eq!(committed["result"]["isError"], false, "{committed}");
    let (_, history) = api(&router, "GET", "/api/routing/history", None, None).await;
    assert_eq!(history[0]["author"]["kind"], "agent", "{history}");

    // A refused operation is a tool error carrying the API's envelope.
    let (_, missing) = rpc(
        json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
        "name": "liftgate_route_get", "arguments": {"route_id": "nope"}}}),
        None,
    )
    .await;
    assert_eq!(missing["result"]["isError"], true, "{missing}");
}

#[tokio::test]
async fn the_guide_documents_and_llms_txt_are_served() {
    let (router, _telemetry, _p, _f) = build_two_instance_router(
        MockPromptBehavior::Succeed("a".to_owned()),
        MockPromptBehavior::Succeed("b".to_owned()),
    );
    let (status, guide) = api(&router, "GET", "/api/guide", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(guide["base_url"], "http://127.0.0.1:8787");
    assert!(guide["operations"].as_array().unwrap().len() > 40);
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/guide/self-tuning")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let text =
        String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(text.starts_with("# Tuning your own routing"));
    let (status, openapi) = api(&router, "GET", "/api/openapi.json", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(openapi["openapi"], "3.1.0");
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/llms.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

/// Every `/api` route the gateway mounts is declared in the operation registry, so the guide,
/// the OpenAPI document and the MCP tools cover all of them.
#[test]
fn every_api_route_is_in_the_operation_registry() {
    let source = include_str!("../../src/routes.rs");
    let dashboard = include_str!("../../src/routes/dashboard.rs");
    let mut mounted: Vec<String> = source
        .split(".route(")
        .skip(1)
        .filter_map(|rest| {
            let rest = rest.trim_start();
            let path = rest.strip_prefix('"')?.split('"').next()?;
            Some(path.to_owned())
        })
        .filter(|p| p.starts_with("/api/") && !p.starts_with("/api/event_logging"))
        .collect();
    for (name, value) in dashboard.lines().filter_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("pub(super) const ")?;
        let (name, rest) = rest.split_once(": &str = \"")?;
        Some((name.to_owned(), rest.trim_end_matches("\";").to_owned()))
    }) {
        if source.contains(&format!(".route({name},"))
            || source.contains(&format!(".route(\n            {name},"))
        {
            mounted.push(value);
        }
    }
    assert!(mounted.len() > 40, "{mounted:?}");
    for path in mounted {
        assert!(
            liftgate_api_catalog::operations()
                .iter()
                .any(|op| op.path == path),
            "{path} is mounted but not in the operation registry"
        );
    }
}
