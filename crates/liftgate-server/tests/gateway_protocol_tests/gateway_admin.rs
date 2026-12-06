use super::*;

#[tokio::test]
async fn serves_embedded_ui_assets_and_enforces_admin_shutdown_token() {
    static MOCK_UI: &[EmbeddedUiAsset] = &[
        ("index.html", b"<!doctype html><title>Liftgate</title>"),
        ("assets/app.js", b"console.log('ready');"),
    ];

    let backend = Arc::new(MockAcpBackend::new(Vec::new()));
    let limits =
        GatewayLimits::try_new(16 * 1024 * 1024, 12 * 1024 * 1024, 64, 16, 64, 30).unwrap();
    let (shutdown_handle, shutdown_rx) = AdminShutdownHandle::new(Arc::from("secret-stop-token"));
    let telemetry = Arc::new(TelemetryHub::new());
    let app = build_router(AppState {
        backend: Arc::clone(&backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&backend),
        )),
        pool: Arc::new(SessionPool::new(limits)),
        telemetry: Arc::clone(&telemetry),
        config: GatewayRuntimeConfig {
            title_model_file: None,
            spill_dir: None,
            settings_path: None,
            default_model: ModelId::try_new("gemini-4-carbon-high").unwrap().into(),
            acp_mode: AcpModeId::try_new("auto").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            mcp_tool_bridge: Arc::new(AtomicBool::new(true)),
            mcp_server: None,
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: MOCK_UI,
        admin_shutdown: Some(shutdown_handle),
    });

    let root_resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(root_resp.status(), StatusCode::OK);
    assert_eq!(
        root_resp.headers().get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    // Only the dashboard's own origin may frame it.
    assert_eq!(
        root_resp.headers()["content-security-policy"],
        "frame-ancestors 'self'"
    );
    assert_eq!(root_resp.headers()["x-frame-options"], "SAMEORIGIN");

    let js_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(js_resp.status(), StatusCode::OK);
    assert_eq!(
        js_resp.headers().get("content-type").unwrap(),
        "application/javascript; charset=utf-8"
    );

    let unknown_api_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/nonexistent-endpoint")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unknown_api_resp.status(), StatusCode::NOT_FOUND);

    let bad_shutdown = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/shutdown")
                .header(ADMIN_SHUTDOWN_HEADER, "wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_shutdown.status(), StatusCode::UNAUTHORIZED);
    assert!(!*shutdown_rx.borrow());

    let ok_shutdown = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/shutdown")
                .header(ADMIN_SHUTDOWN_HEADER, "secret-stop-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_shutdown.status(), StatusCode::OK);
    assert!(*shutdown_rx.borrow());

    let sse_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/telemetry/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let sse_bytes = sse_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(sse_bytes.is_empty());
}

#[tokio::test]
async fn codex_responses_repairs_malformed_tool_escapes_raw_newlines_and_backtick_wrappers() {
    let backend = Arc::new(MockAcpBackend::new(vec![MockScript::Immediate {
        thoughts: Vec::new(),
        chunks_template: vec![
            "我现在更新 `routes.rs` 并检索会话记录。`<agy_tool_call_{NONCE}>\n\
             {\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n*** Update File: src/routes.rs\\n@@\\n+#[derive(Clone, Debug)]\n+pub struct Guard {}\\n*** End Patch\"}\n\
             </agy_tool_call_{NONCE}>`\n\
             <agy_tool_call_{NONCE}>\n\
             {\"name\": \"exec_command\", \"arguments\": {\"cmd\": \"if ($t -notmatch '^# AGENTS\\.md') { Write-Output \\\"ok\\\" }\", \"workdir\": \"D:\\\\rust_pro\\\\agy\"}}\n\
             </agy_tool_call_{NONCE}>"
                .to_owned(),
        ],
    }]));

    let app = test_app(Arc::clone(&backend), 30);
    let req = json!({
        "model": "gpt-5.4",
        "stream": false,
        "tools": [
            {
                "type": "custom",
                "name": "apply_patch",
                "description": "Apply patch"
            },
            {
                "type": "function",
                "name": "exec_command",
                "description": "Run command",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cmd": { "type": "string" },
                        "workdir": { "type": "string" }
                    },
                    "required": ["cmd"]
                }
            }
        ],
        "input": [
            { "type": "message", "role": "user", "content": "Update routes.rs and verify." }
        ]
    });

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let output = body["output"].as_array().unwrap();
    assert_eq!(output.len(), 3);

    assert_eq!(output[0]["type"], "message");
    let visible_text = output[0]["content"][0]["text"].as_str().unwrap();
    assert_eq!(visible_text, "我现在更新 `routes.rs` 并检索会话记录。");
    assert!(!visible_text.contains("agy_tool_call_"));

    assert_eq!(output[1]["type"], "custom_tool_call");
    assert_eq!(output[1]["name"], "apply_patch");
    assert!(
        output[1]["input"]
            .as_str()
            .unwrap()
            .contains("+#[derive(Clone, Debug)]\n+pub struct Guard {}")
    );

    assert_eq!(output[2]["type"], "function_call");
    assert_eq!(output[2]["name"], "exec_command");
    let parsed_args: Value = serde_json::from_str(output[2]["arguments"].as_str().unwrap())
        .expect("function_call arguments must be valid RFC-8259 JSON");
    assert!(
        parsed_args["cmd"]
            .as_str()
            .unwrap()
            .contains(r"'^# AGENTS\.md'")
    );
}

#[tokio::test]
async fn launcher_inventory_requires_dashboard_origin_and_gateway_auth() {
    let state = test_state(
        Arc::new(MockAcpBackend::new(Vec::new())),
        30,
        Some("dashboard-key"),
    );
    let app = liftgate_server::routes::build_router_with_launchers(state, |local_titles| {
        assert!(!local_titles);
        Some(liftgate_launcher_history::LauncherInventory {
            command_prefix: "lg".into(),
            directories: vec![],
            more_profiles: false,
        })
    });
    for (origin, token, expected) in [
        ("http://127.0.0.1:8787", "wrong", StatusCode::UNAUTHORIZED),
        (
            "https://example.org",
            "dashboard-key",
            StatusCode::FORBIDDEN,
        ),
        ("http://127.0.0.1:8787", "dashboard-key", StatusCode::OK),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/telemetry/launchers")
                    .header("host", "127.0.0.1:8787")
                    .header("origin", origin)
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), expected);
        assert_eq!(resp.headers()["cache-control"], "no-store");
    }
}

#[tokio::test]
async fn forking_an_instance_shares_its_sign_in_and_never_returns_the_key()
-> Result<(), Box<dyn std::error::Error>> {
    use liftgate_types::provider::{
        ApiKeySource, ProviderDriverKind, ProviderId, ProviderProfileConfig,
    };
    let state = test_state(
        Arc::new(MockAcpBackend::new(Vec::new())),
        30,
        Some("test-key"),
    );
    let root = std::env::temp_dir().join(format!("lg-fork-route-{}", uuid::Uuid::new_v4()));
    let registry = Arc::new(
        liftgate_server::provider_runtime::ProviderRuntimeRegistry::load_from_dir(
            &root,
            &ModelId::fallback_primary(),
            None,
        )?,
    );
    let mut corp = ProviderProfileConfig::builtin(
        ProviderId::try_new("corp")?,
        ProviderDriverKind::AnthropicMessages,
    );
    corp.auth = ApiKeySource::Stored;
    registry.upsert_provider(corp, Some("sk-test-only".into()))?;
    state.telemetry.set_provider_registry(Arc::clone(&registry));
    let app = build_router(state);
    let origin = "http://127.0.0.1:8787";
    for (source, from, body, status) in [
        ("corp", "https://example.org", "{}", StatusCode::FORBIDDEN),
        ("missing", origin, "{}", StatusCode::NOT_FOUND),
        (
            "corp",
            origin,
            r#"{"new_id":"Not An Id"}"#,
            StatusCode::BAD_REQUEST,
        ),
        ("corp", origin, "{}", StatusCode::CREATED),
        (
            "corp",
            origin,
            r#"{"new_id":"corp-fork"}"#,
            StatusCode::CONFLICT,
        ),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/api/telemetry/providers/{source}/fork"))
            .header("host", "127.0.0.1:8787")
            .header("origin", from)
            .header("authorization", "Bearer test-key")
            .header("content-type", "application/json")
            .body(Body::from(body))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), status, "{source} {body}");
        let text = response.into_body().collect().await?.to_bytes();
        assert!(!String::from_utf8_lossy(&text).contains("sk-test-only"));
    }
    let fork = ProviderId::try_new("corp-fork")?;
    assert!(registry.has_stored_key(&fork));
    let shared = registry.snapshot().providers;
    assert!(
        shared
            .iter()
            .any(|p| p.id == "corp" && p.shares_sign_in_with == ["corp-fork"])
    );
    std::fs::remove_dir_all(root)?;
    Ok(())
}

type Launched = Arc<std::sync::Mutex<Vec<liftgate_server::routes::LoginLaunch>>>;

/// A loopback gateway whose dashboard sign-ins are recorded instead of opening a terminal.
async fn login_gateway(
    root: &std::path::Path,
) -> Result<
    (
        std::net::SocketAddr,
        Launched,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ),
    Box<dyn std::error::Error>,
> {
    let state = test_state(
        Arc::new(MockAcpBackend::new(Vec::new())),
        30,
        Some("test-key"),
    );
    let registry = liftgate_server::provider_runtime::ProviderRuntimeRegistry::load_from_dir(
        root,
        &ModelId::fallback_primary(),
        None,
    )?;
    state.telemetry.set_provider_registry(Arc::new(registry));
    let launched: Launched = Arc::default();
    let record = Arc::clone(&launched);
    let app =
        liftgate_server::routes::DashboardLogin::install(build_router(state), move |launch| {
            record.lock().map(|mut l| l.push(launch)).is_ok()
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(liftgate_server::routes::serve_router(
        listener,
        app,
        async {
            let _ = stopped.await;
        },
    ));
    Ok((addr, launched, stop, task))
}

/// One dashboard request to `/api/telemetry/providers/{path}` over a fresh connection.
async fn dashboard_call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    origin: &str,
    key: &str,
    body: &str,
) -> Result<String, std::io::Error> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = tokio::net::TcpStream::connect(addr).await?;
    tcp.write_all(format!("{method} /api/telemetry/providers/{path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nAuthorization: Bearer {key}\r\nX-Liftgate-Client: dashboard\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await?;
    let mut response = String::new();
    tcp.take(16 * 1024).read_to_string(&mut response).await?;
    Ok(response)
}

#[tokio::test]
async fn native_instance_login_requires_local_origin_auth_and_fixed_arguments()
-> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("lg-dashboard-login-{}", uuid::Uuid::new_v4()));
    let (addr, launched, stop, task) = login_gateway(&root).await?;
    let origin = format!("http://{addr}");
    // An agy instance signs in on its own only where a home keeps its sign-in apart; a Codex
    // instance does everywhere.
    let (driver, id) = if liftgate_provider_instances::ISOLATES_SIGN_IN {
        ("agy_acp", "agy-2")
    } else {
        ("codex_app_server", "codex-app-server-2")
    };
    let new = format!(r#"{{"driver":"{driver}"}}"#);
    let created = dashboard_call(addr, "POST", "instances", &origin, "test-key", &new).await?;
    assert!(
        created.starts_with("HTTP/1.1 201") && created.contains(id),
        "{created}"
    );
    let login = format!(r#"{{"provider_id":"{id}"}}"#);
    let login = login.as_str();
    let mut accepted = String::new();
    for (from, key, body, status) in [
        ("https://example.org", "test-key", login, "403"),
        ("http://localhost:1", "test-key", login, "403"),
        (origin.as_str(), "wrong", login, "401"),
        (
            origin.as_str(),
            "test-key",
            r#"{"provider_id":"agy","args":["--other"]}"#,
            "400",
        ),
        (
            origin.as_str(),
            "test-key",
            r#"{"provider_id":"openai"}"#,
            "422",
        ),
        (origin.as_str(), "test-key", login, "202"),
        (origin.as_str(), "test-key", login, "429"),
    ] {
        let response = dashboard_call(addr, "POST", "login", from, key, body).await?;
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status}")),
            "{response}"
        );
        if status == "202" {
            accepted = response;
        }
    }
    let launch = launched
        .lock()
        .map_err(|_| "poisoned")?
        .pop()
        .ok_or("nothing launched")?;
    assert_eq!(launch.provider_id.as_str(), id);
    assert!(launch.new_driver.is_none());
    let session = format!("login/{}", launch.session.as_str());
    assert!(accepted.contains(launch.session.as_str()));

    // The page follows the session and may cancel it.
    let status = dashboard_call(addr, "GET", &session, &origin, "test-key", "").await?;
    assert!(
        status.starts_with("HTTP/1.1 200") && status.contains("\"waiting\""),
        "{status}"
    );
    let cancelled = dashboard_call(addr, "DELETE", &session, &origin, "test-key", "").await?;
    assert!(cancelled.contains("\"cancelled\""), "{cancelled}");
    let unknown = "login/0123456789abcdef0123456789abcdef";
    let other = dashboard_call(addr, "GET", unknown, &origin, "test-key", "").await?;
    assert!(other.starts_with("HTTP/1.1 404"), "{other}");
    let _ = stop.send(());
    task.await??;
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[tokio::test]
async fn a_dashboard_sign_in_creates_a_new_instance_only_through_its_own_run()
-> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("lg-dashboard-new-{}", uuid::Uuid::new_v4()));
    let (addr, launched, stop, task) = login_gateway(&root).await?;
    let origin = format!("http://{addr}");
    // An ID another driver uses is taken.
    let taken = r#"{"provider_id":"agy","driver":"codex_app_server"}"#;
    let taken = dashboard_call(addr, "POST", "login", &origin, "test-key", taken).await?;
    assert!(taken.starts_with("HTTP/1.1 409"), "{taken}");
    let new = r#"{"provider_id":"codex-9","driver":"codex_app_server"}"#;
    let started = dashboard_call(addr, "POST", "login", &origin, "test-key", new).await?;
    assert!(
        started.starts_with("HTTP/1.1 202") && started.contains("\"new_instance\":true"),
        "{started}"
    );
    let launch = launched
        .lock()
        .map_err(|_| "poisoned")?
        .pop()
        .ok_or("nothing launched")?;
    assert_eq!(
        launch.new_driver,
        Some(liftgate_types::provider::ProviderDriverKind::CodexAppServer)
    );
    // Nothing exists until the terminal's run signs in; a cancel removes the directory that run
    // made once it started signing in.
    let providers = dashboard_call(addr, "GET", "", &origin, "test-key", "").await?;
    assert!(!providers.contains("codex-9"), "{providers}");
    let dir = root.join("providers").join("codex-9");
    std::fs::create_dir_all(&dir)?;
    {
        use liftgate_server::provider_runtime::login::{self, LoginState};
        let waiting = login::load(&root, &launch.session).ok_or("no session")?;
        login::save(
            &root,
            &launch.session,
            &waiting.at(LoginState::SigningIn, None),
        )?;
    }
    let session = format!("login/{}", launch.session.as_str());
    let cancelled = dashboard_call(addr, "DELETE", &session, &origin, "test-key", "").await?;
    assert!(cancelled.contains("\"cancelled\""), "{cancelled}");
    assert!(!dir.exists());
    let _ = stop.send(());
    task.await??;
    std::fs::remove_dir_all(root)?;
    Ok(())
}
