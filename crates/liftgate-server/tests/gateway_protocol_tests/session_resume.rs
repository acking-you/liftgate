use super::*;

use liftgate_server::mcp_bridge::LoopbackMcpServer;

async fn state_with_resumable_store(
    backend: Arc<MockAcpBackend>,
    store_path: std::path::PathBuf,
    with_mcp: bool,
) -> AppState<MockAcpBackend> {
    let limits =
        GatewayLimits::try_new(16 * 1024 * 1024, 12 * 1024 * 1024, 64, 16, 64, 30).unwrap();
    let mcp_server = if with_mcp {
        Some(
            LoopbackMcpServer::bind(limits.max_body_bytes(), limits.channel_capacity())
                .await
                .unwrap(),
        )
    } else {
        None
    };
    AppState {
        backend: Arc::clone(&backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&backend),
        )),
        pool: Arc::new(SessionPool::with_resumable_store_path(limits, store_path)),
        telemetry: Arc::new(TelemetryHub::new()),
        config: GatewayRuntimeConfig {
            title_model_file: None,
            spill_dir: Some(std::env::temp_dir().join("liftgate-protocol-test-spills")),
            settings_path: None,
            default_model: ModelId::try_new("gemini-4-carbon-high").unwrap().into(),
            acp_mode: AcpModeId::try_new("auto").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(with_mcp)),
            mcp_server,
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    }
}

fn temp_resumable_store_path(label: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "liftgate-resumable-{label}-{}-{nanos}.json",
        std::process::id()
    ))
}

#[tokio::test]
async fn persisted_session_resumes_across_gateway_restart_with_mcp_and_delta_only() {
    let store_path = temp_resumable_store_path("restart-mcp");

    let tools = json!([{
        "name": "Bash",
        "description": "Run shell commands",
        "input_schema": {
            "type": "object",
            "properties": { "command": { "type": "string" } },
            "required": ["command"]
        }
    }]);

    // Gateway process #1: Turn 1 creates `sess_1` and persists its post-turn snapshot to disk.
    let backend1 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["First reply saved cleanly.".to_owned()],
    }]));
    backend1.enable_session_resume();
    let state1 = state_with_resumable_store(Arc::clone(&backend1), store_path.clone(), true).await;
    let pool1 = Arc::clone(&state1.pool);
    let app1 = build_router(state1);

    let resp1 = post_turn(
        &app1,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 256,
            "system": "Be concise.",
            "tools": tools,
            "messages": [
                { "role": "user", "content": "TURN1_SECRET_CANARY_111" }
            ]
        }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let _ = resp1.into_body().collect().await.unwrap();
    pool1.flush_resumable_sessions().await;

    let orig_system_append = backend1.recorded_system_appends.lock().unwrap()[0].clone();
    let orig_mcp_url = backend1.session_mcp_servers.lock().unwrap()[0].1[0]
        .url
        .clone()
        .unwrap();
    assert!(
        store_path.exists(),
        "resumable store file must be written on checkin"
    );

    // Simulate full gateway restart: fresh SessionPool (empty RAM) + fresh LoopbackMcpServer (new port).
    let backend2 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["Resumed reply from sess_1.".to_owned()],
    }]));
    backend2.enable_session_resume();
    let state2 = state_with_resumable_store(Arc::clone(&backend2), store_path.clone(), true).await;
    let telemetry2 = Arc::clone(&state2.telemetry);
    let app2 = build_router(state2);

    let resp2 = post_turn(
        &app2,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 256,
            "system": "Be concise.",
            "tools": tools,
            "messages": [
                { "role": "user", "content": "TURN1_SECRET_CANARY_111" },
                { "role": "assistant", "content": "First reply saved cleanly." },
                { "role": "user", "content": "TURN2_DELTA_ONLY_222" }
            ]
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let _ = resp2.into_body().collect().await.unwrap();

    // Verify `session/resume` was called with original session_id, verbatim system_append, and NEW MCP port.
    let resumes = backend2.recorded_resumes.lock().unwrap().clone();
    assert_eq!(
        resumes.len(),
        1,
        "Turn 2 after restart must invoke session/resume"
    );
    assert_eq!(resumes[0].0, "sess_1");
    assert_eq!(resumes[0].1, orig_system_append);
    let resumed_mcp_url = resumes[0].2[0].url.clone().unwrap();
    assert_ne!(
        resumed_mcp_url, orig_mcp_url,
        "resumed session must rebind to the new gateway's loopback MCP port"
    );

    // Verify `session/new` was NOT called, `set_session_model` WAS called, and only Turn 2 delta was sent.
    assert!(
        backend2.recorded_system_appends.lock().unwrap().is_empty(),
        "must not fall back to session/new when session/resume succeeds"
    );
    assert_eq!(
        backend2.recorded_models.lock().unwrap().as_slice(),
        &["gemini-4-carbon-high"]
    );
    let prompts = backend2.recorded_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].session_id, "sess_1");
    assert!(prompts[0].text_joined.contains("TURN2_DELTA_ONLY_222"));
    assert!(
        !prompts[0].text_joined.contains("TURN1_SECRET_CANARY_111"),
        "resumed session must send delta only, not cold-replay Turn 1"
    );

    // Verify telemetry marks the resumed turn as reused.
    let (_, _, _, recent_tasks) = telemetry2.snapshot_tasks();
    assert!(recent_tasks[0].session_reused);
    assert_eq!(recent_tasks[0].session_id.as_deref(), Some("sess_1"));

    let _ = std::fs::remove_file(&store_path);
}

#[tokio::test]
async fn persisted_session_resume_failure_falls_back_cleanly_to_cold_rebuild() {
    let store_path = temp_resumable_store_path("fallback");

    let backend1 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["Turn 1 ok.".to_owned()],
    }]));
    backend1.enable_session_resume();
    let state1 = state_with_resumable_store(Arc::clone(&backend1), store_path.clone(), false).await;
    let pool1 = Arc::clone(&state1.pool);
    let app1 = build_router(state1);

    let r1 = post_turn(
        &app1,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 128,
            "messages": [{ "role": "user", "content": "OLD_TURN_CANARY" }]
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let _ = r1.into_body().collect().await.unwrap();
    pool1.flush_resumable_sessions().await;

    // Restart with a backend whose `session/resume` returns an RPC error -> must silently fall back to cold rebuild.
    let backend2 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["Cold fallback ok.".to_owned()],
    }]));
    backend2.fail_session_resume();
    let app2 = build_router(
        state_with_resumable_store(Arc::clone(&backend2), store_path.clone(), false).await,
    );

    let r2 = post_turn(
        &app2,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 128,
            "messages": [
                { "role": "user", "content": "OLD_TURN_CANARY" },
                { "role": "assistant", "content": "Turn 1 ok." },
                { "role": "user", "content": "NEW_TURN_PROMPT" }
            ]
        }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::OK);
    let _ = r2.into_body().collect().await.unwrap();

    assert_eq!(backend2.recorded_resumes.lock().unwrap().len(), 1);
    assert_eq!(
        backend2.recorded_system_appends.lock().unwrap().len(),
        1,
        "failed session/resume must fall back to session/new"
    );
    let prompts = backend2.recorded_prompts.lock().unwrap();
    assert!(
        prompts[0].text_joined.contains("OLD_TURN_CANARY"),
        "cold fallback must include replayed prior history"
    );
    assert!(prompts[0].text_joined.contains("NEW_TURN_PROMPT"));

    let _ = std::fs::remove_file(&store_path);
}

#[tokio::test]
async fn persisted_session_resumes_for_compaction_and_retires_afterward() {
    let store_path = temp_resumable_store_path("compact-resume");

    let backend1 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["We fixed the clickhouse pipeline.".to_owned()],
    }]));
    backend1.enable_session_resume();
    let state1 = state_with_resumable_store(Arc::clone(&backend1), store_path.clone(), false).await;
    let pool1 = Arc::clone(&state1.pool);
    let app1 = build_router(state1);

    let r1 = post_turn(
        &app1,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 128,
            "system": "Coding assistant.",
            "messages": [{ "role": "user", "content": "Fix clickhouse pipeline" }]
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let _ = r1.into_body().collect().await.unwrap();
    pool1.flush_resumable_sessions().await;

    // Restart, then client immediately sends Claude Code `/compact` (different system prompt, no tools).
    let backend2 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["Summary: clickhouse pipeline fixed.".to_owned()],
    }]));
    backend2.enable_session_resume();
    let state2 = state_with_resumable_store(Arc::clone(&backend2), store_path.clone(), false).await;
    let pool2 = Arc::clone(&state2.pool);
    let app2 = build_router(state2);

    let r2 = post_turn(
        &app2,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 256,
            "system": "You are a helpful AI assistant tasked with summarizing conversations.",
            "messages": [
                { "role": "user", "content": "Fix clickhouse pipeline" },
                { "role": "assistant", "content": "We fixed the clickhouse pipeline." },
                { "role": "user", "content": "Your task is to create a detailed summary of the conversation so far." }
            ]
        }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::OK);
    let _ = r2.into_body().collect().await.unwrap();

    let resumes = backend2.recorded_resumes.lock().unwrap().clone();
    assert_eq!(
        resumes.len(),
        1,
        "/compact after restart must resume pre-compaction session"
    );
    assert_eq!(resumes[0].0, "sess_1");
    assert_eq!(
        backend2.aborted_count.load(Ordering::SeqCst),
        1,
        "resumed compaction session must be retired after delivering summary"
    );
    assert_eq!(pool2.idle_and_active_counts(), (0, 0));
    pool2.flush_resumable_sessions().await;

    // Verify retired compaction session is no longer stored on disk.
    let disk_raw = std::fs::read_to_string(&store_path).unwrap();
    assert!(
        !disk_raw.contains("sess_1"),
        "retired compaction session must be purged from resumable-sessions.json"
    );

    let _ = std::fs::remove_file(&store_path);
}

#[tokio::test]
async fn persisted_resumable_sessions_are_isolated_by_provider_id() {
    let store_path = temp_resumable_store_path("provider-isolation");
    let limits =
        GatewayLimits::try_new(16 * 1024 * 1024, 12 * 1024 * 1024, 64, 16, 64, 30).unwrap();
    let backend = Arc::new(MockAcpBackend::new(vec![]));
    let pool1 = Arc::new(SessionPool::with_resumable_store_path(
        limits,
        store_path.clone(),
    ));

    let hash_a = [11u8; 32];
    let hash_b = [22u8; 32];
    let lease_a = liftgate_server::session_pool::SessionLeaseGuard::new_fresh(
        SessionId::try_new("sess_agy_main").unwrap(),
        "agy".to_owned(),
        Arc::from("n1"),
        ModelId::try_new("gemini-4-carbon-high").unwrap(),
        Vec::new(),
        1,
        Arc::clone(&pool1),
        Arc::clone(&backend),
    );
    lease_a.commit(liftgate_server::session_pool::CommittedSessionTurn {
        post_turn_hash: hash_a,
        alt_post_turn_hash: None,
        post_turn_dialogue_hash: hash_a,
        declared_tools: Vec::new(),
        last_context_used: 1200,
        turn_prompt_tokens: 1200,
        turn_cached_read_tokens: 0,
        message_count: 2,
        last_response_id: None,
        accumulated_messages: Vec::new(),
        accumulated_developer_slots: Vec::new(),
    });

    let lease_b = liftgate_server::session_pool::SessionLeaseGuard::new_fresh(
        SessionId::try_new("sess_agy_2").unwrap(),
        "agy-2".to_owned(),
        Arc::from("n2"),
        ModelId::try_new("gemini-4-carbon-high").unwrap(),
        Vec::new(),
        1,
        Arc::clone(&pool1),
        Arc::clone(&backend),
    );
    lease_b.commit(liftgate_server::session_pool::CommittedSessionTurn {
        post_turn_hash: hash_b,
        alt_post_turn_hash: None,
        post_turn_dialogue_hash: hash_b,
        declared_tools: Vec::new(),
        last_context_used: 2400,
        turn_prompt_tokens: 2400,
        turn_cached_read_tokens: 0,
        message_count: 2,
        last_response_id: None,
        accumulated_messages: Vec::new(),
        accumulated_developer_slots: Vec::new(),
    });

    // Simulate restart with fresh pool reading the same disk store.
    pool1.flush_resumable_sessions().await;
    let pool2 = SessionPool::with_resumable_store_path(limits, store_path.clone());
    assert!(
        pool2.take_resumable_by_hash("agy-2", &hash_a).is_none(),
        "agy-2 must never resume a persisted session owned by agy"
    );
    assert!(
        pool2.take_resumable_by_hash("agy", &hash_b).is_none(),
        "agy must never resume a persisted session owned by agy-2"
    );

    // Removing `agy-2` forgets only `agy-2` records while preserving `agy`.
    pool2.forget_provider_resumable_sessions("agy-2");
    pool2.flush_resumable_sessions().await;
    assert!(pool2.take_resumable_by_hash("agy-2", &hash_b).is_none());
    let resumed_a = pool2
        .take_resumable_by_hash("agy", &hash_a)
        .expect("agy record must survive agy-2 purge");
    assert_eq!(resumed_a.session_id.as_str(), "sess_agy_main");
    assert_eq!(resumed_a.provider_id, "agy");

    let _ = std::fs::remove_file(&store_path);
}

#[tokio::test]
async fn passthrough_mode_skips_optimized_persisted_session_without_deleting_it() {
    let store_path = temp_resumable_store_path("passthrough-preserve");

    let tools = json!([{
        "name": "Bash",
        "description": "Run shell commands",
        "input_schema": {
            "type": "object",
            "properties": { "command": { "type": "string" } },
            "required": ["command"]
        }
    }]);

    let backend1 = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: vec![],
        chunks_template: vec!["Optimized reply 1.".to_owned()],
    }]));
    backend1.enable_session_resume();
    let state1 = state_with_resumable_store(Arc::clone(&backend1), store_path.clone(), true).await;
    let pool1 = Arc::clone(&state1.pool);
    let app1 = build_router(state1);

    let r1 = post_turn(
        &app1,
        "/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 128,
            "tools": tools,
            "messages": [{ "role": "user", "content": "CANARY_TURN_1" }]
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let _ = r1.into_body().collect().await.unwrap();
    pool1.flush_resumable_sessions().await;

    // Restart: first send a `/p/@passthrough/v1/messages` turn with the same prefix.
    // It must NOT resume `sess_1` (wrong system_append bridge contract) and must NOT delete `sess_1`.
    let backend2 = Arc::new(MockAcpBackend::new(vec![
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Passthrough cold reply.".to_owned()],
        },
        MockScript::Immediate {
            thoughts: vec![],
            chunks_template: vec!["Optimized resumed reply.".to_owned()],
        },
    ]));
    backend2.next_session_num.store(100, Ordering::SeqCst);
    backend2.enable_session_resume();
    let state2 = state_with_resumable_store(Arc::clone(&backend2), store_path.clone(), true).await;
    let app2 = build_router(state2);

    let r_pass = post_turn(
        &app2,
        "/p/@passthrough/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 128,
            "tools": tools,
            "messages": [
                { "role": "user", "content": "CANARY_TURN_1" },
                { "role": "assistant", "content": "Optimized reply 1." },
                { "role": "user", "content": "PASSTHROUGH_BRANCH" }
            ]
        }),
    )
    .await;
    assert_eq!(r_pass.status(), StatusCode::OK);
    let _ = r_pass.into_body().collect().await.unwrap();
    assert!(
        backend2.recorded_resumes.lock().unwrap().is_empty(),
        "passthrough turn must not resume an optimized session"
    );

    // Subsequent optimized continuation on the original prefix still finds and resumes `sess_1`.
    let r_opt = post_turn(
        &app2,
        "/p/@optimized/v1/messages",
        json!({
            "model": "gemini-4-carbon-high",
            "max_tokens": 128,
            "tools": tools,
            "messages": [
                { "role": "user", "content": "CANARY_TURN_1" },
                { "role": "assistant", "content": "Optimized reply 1." },
                { "role": "user", "content": "OPTIMIZED_BRANCH" }
            ]
        }),
    )
    .await;
    assert_eq!(r_opt.status(), StatusCode::OK);
    let _ = r_opt.into_body().collect().await.unwrap();
    let resumes = backend2.recorded_resumes.lock().unwrap().clone();
    assert_eq!(resumes.len(), 1);
    assert_eq!(resumes[0].0, "sess_1");

    let _ = std::fs::remove_file(&store_path);
}
