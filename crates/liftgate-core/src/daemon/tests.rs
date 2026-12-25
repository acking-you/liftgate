use super::*;

#[test]
fn managed_daemon_api_key_takes_precedence_over_ambient_env_unless_explicitly_overridden() {
    let listen: SocketAddr = "127.0.0.1:18789".parse().unwrap();
    let daemon = DaemonState {
        phase: Default::default(),
        pid: std::process::id(),
        listen,
        ui_listen: None,
        web_origin: None,
        default_model: "gemini-4-carbon-high".to_owned(),
        acp_mode: "auto".to_owned(),
        api_key: Some("daemon-secret".to_owned()),
        agy_bin: None,
        acp_cwd: None,
        agy_client_workspace: None,
        ui_dir: None,
        agy_proxy: None,
        lg_auto_update: true,
        agy_auto_update: true,
        vision_offload: false,
        mcp_tool_bridge: true,
        max_low_cache_records: liftgate_types::config::LowCacheRecordLimit::default(),
        low_cache_threshold_bps: liftgate_types::config::CacheHitThresholdBps::default(),
        capture_low_cache_request_details: true,
        capture_full_context: false,
        max_context_captures: liftgate_types::config::ContextCaptureRecordLimit::default(),
        max_context_capture_mib: liftgate_types::config::ContextCaptureDiskMib::default(),
        command_line: None,
        resources: None,
        max_line_bytes: liftgate_types::config::DEFAULT_MAX_LINE_BYTES,
        max_body_bytes: liftgate_types::config::DEFAULT_MAX_BODY_BYTES,
        channel_capacity: liftgate_types::config::DEFAULT_CHANNEL_CAPACITY,
        max_idle_sessions: liftgate_types::config::DEFAULT_MAX_IDLE_SESSIONS,
        max_stored_responses: liftgate_types::config::DEFAULT_MAX_STORED_RESPONSES,
        turn_timeout_secs: liftgate_types::config::DEFAULT_TURN_TIMEOUT_SECS,
        shutdown_token: "tok".to_owned(),
        started_at_unix_ms: 1,
        log_file: Path::new("gateway.log").to_path_buf(),
    };
    assert!(!format!("{daemon:?}").contains("daemon-secret"));
    assert_eq!(
        resolve_client_api_key(None, Some(&daemon), listen).as_deref(),
        Some("daemon-secret")
    );
    assert_eq!(
        resolve_client_api_key(Some("cli-override"), Some(&daemon), listen).as_deref(),
        Some("cli-override")
    );
    assert_eq!(
        resolve_client_api_key(Some("local-agy"), None, listen),
        None
    );
}
