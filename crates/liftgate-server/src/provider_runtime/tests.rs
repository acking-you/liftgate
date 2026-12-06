use super::*;
use liftgate_types::openai::normalize_responses_request;

#[test]
fn compaction_and_auxiliary_requests_start_no_user_turn() {
    let turn = |input: &str| {
        let raw = serde_json::from_value(json!({"model": "gpt-5.4", "input": input}))
            .expect("valid request");
        normalize_responses_request(&raw).expect("normalized")
    };
    assert!(routing::starts_user_turn(&turn("fix the parser")));
    // A harness's own compaction ends in a user-role summarization prompt.
    assert!(!routing::starts_user_turn(&turn(
        "Create a detailed summary of the conversation so far, paying attention to what was asked."
    )));
    // Nor does the request Codex carries the turn on with after compacting.
    assert!(!routing::starts_user_turn(&turn(&format!(
        "{} We were fixing the parser.",
        liftgate_types::session_key::CODEX_COMPACTION_SUMMARY_PREFIX
    ))));
}

#[test]
fn non_agy_model_resolution_strips_effort_and_window_tags() {
    let gemini = ProviderProfileConfig::builtin(
        ProviderId::try_new("gemini").expect("valid id"),
        ProviderDriverKind::GoogleGemini,
    );
    let raw_req = serde_json::from_value(json!({
        "model": "gemini-4-carbon-low[1m]",
        "input": "hello"
    }))
    .expect("valid request");
    let mut req = normalize_responses_request(&raw_req).expect("normalized");

    let (model, effort) = resolve_non_agy_model_and_effort(&gemini, None, &req);
    assert_eq!(model.as_str(), "gemini-4-carbon");
    assert_eq!(effort, Some(ReasoningEffort::Low));

    // Explicit request effort takes precedence over model suffix effort.
    req.requested_model = Some("gemini-4-carbon-low".to_owned());
    req.reasoning_effort = Some(ReasoningEffort::High);
    let (model_hi, effort_hi) = resolve_non_agy_model_and_effort(&gemini, None, &req);
    assert_eq!(model_hi.as_str(), "gemini-4-carbon");
    assert_eq!(effort_hi, Some(ReasoningEffort::High));

    // Foreign vendor slug falls back to the provider default while keeping suffix effort.
    req.requested_model = Some("claude-opus-5-5-medium".to_owned());
    req.reasoning_effort = None;
    let (fallback_model, fallback_eff) = resolve_non_agy_model_and_effort(&gemini, None, &req);
    assert_eq!(fallback_model, gemini.default_model);
    assert_eq!(fallback_eff, Some(ReasoningEffort::Medium));

    // Reversible Claude Desktop route IDs (`lg cd`) decode back to their target Gemini model.
    let desktop_id = liftgate_types::model::encode_claude_desktop_route_id("gemini-4-carbon-high");
    req.requested_model = Some(desktop_id);
    req.reasoning_effort = None;
    let (cd_model, cd_eff) = resolve_non_agy_model_and_effort(&gemini, None, &req);
    assert_eq!(cd_model.as_str(), "gemini-4-carbon");
    assert_eq!(cd_eff, Some(ReasoningEffort::High));
}

#[test]
fn native_tool_output_replay_keeps_a_stable_prefix_and_serves_the_omitted_middle() {
    let output = format!(
        "{}\nneedle in the middle\n{}",
        "head line\n".repeat(2000),
        "tail line\n".repeat(2000)
    );
    let old = CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::ToolResult {
            call_id: "c1".into(),
            output: output.clone(),
            is_error: false,
        }],
    };
    let limit = std::num::NonZeroUsize::new(16 * 1024).unwrap();
    let mut first = vec![old.clone()];
    let mut next = vec![
        old,
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("continue".into())],
        },
    ];
    let spills = compact_native_tool_results(&mut first, limit);
    assert_eq!(compact_native_tool_results(&mut next, limit), spills);
    assert_eq!(first[0], next[0]);
    let CanonicalPart::ToolResult {
        output: excerpt, ..
    } = &first[0].parts[0]
    else {
        panic!("expected a tool result")
    };
    let (path, source) = spills.iter().next().unwrap();
    assert!(excerpt.len() <= limit.get() && excerpt.contains(path) && !excerpt.contains("needle"));
    let slice = crate::spill_store::SpillStore::read_slice_from(
        source.as_bytes(),
        path,
        1,
        0,
        10,
        Some("needle"),
    )
    .unwrap();
    assert!(slice.contains("needle in the middle"));
    assert_eq!(*source, output);
}

#[test]
fn upstream_failures_are_classified_for_routing() {
    use liftgate_route_graph::ErrorClass;

    let acp = |source| GatewayError::Acp { source };
    let quota = AcpError::UpstreamQuotaExhausted {
        model: "m".to_owned(),
        detail: "d".to_owned(),
    };
    assert_eq!(acp(quota).error_class(), Some(ErrorClass::QuotaExhausted));
    let limited = AcpError::UpstreamRateLimited {
        model: "m".to_owned(),
        detail: "d".to_owned(),
        retry_after_ms: None,
    };
    assert_eq!(
        GatewayError::SharedAcp {
            source: Arc::new(limited)
        }
        .error_class(),
        Some(ErrorClass::RateLimited)
    );
    // An HTTP provider's quota and rate limit arrive as the same typed errors.
    let http_quota = PlatformApiError::QuotaExhausted {
        status: 402,
        message: "billing".to_owned(),
    };
    assert_eq!(
        map_platform_error_to_gateway(http_quota, "m").error_class(),
        Some(ErrorClass::QuotaExhausted)
    );
    let http_limited = PlatformApiError::RateLimited {
        status: 429,
        retry_after_ms: Some(600_000),
        message: "slow down".to_owned(),
    };
    let limited = map_platform_error_to_gateway(http_limited, "m");
    assert_eq!(limited.error_class(), Some(ErrorClass::RateLimited));
    // Its Retry-After reaches routing, which cools the instance that long.
    assert_eq!(limited.retry_after_ms(), Some(600_000));
    assert_eq!(
        acp(AcpError::ContextLengthExceeded {
            model: "m".to_owned(),
            detail: "too long".to_owned(),
        })
        .error_class(),
        Some(ErrorClass::ContextOverflow)
    );
    assert_eq!(
        map_platform_error_to_gateway(
            PlatformApiError::UpstreamServer {
                status: 503,
                message: "overloaded".to_owned(),
            },
            "m",
        )
        .error_class(),
        Some(ErrorClass::UpstreamUnavailable)
    );
    // What the gateway itself refused is never an upstream failure to route around.
    for err in [
        acp(AcpError::Cancelled),
        GatewayError::Unauthorized,
        GatewayError::NotFound {
            resource: "route:missing".to_owned(),
        },
    ] {
        assert_eq!(err.error_class(), None, "{err:?}");
    }
}

#[test]
fn typed_upstream_reasons_are_classified_and_keep_their_client_status() {
    use liftgate_route_graph::ErrorClass;

    let acp = |source| GatewayError::Acp { source };
    // ACP's "authentication required" from the agent: signed out.
    let signed_out = AcpError::Rpc {
        method: "session/new",
        code: -32000,
        message: "Authentication required".to_owned(),
    };
    assert_eq!(acp(signed_out).error_class(), Some(ErrorClass::AuthFailed));
    // The gateway's own errors never look like the agent's.
    let local = AcpError::Rpc {
        method: "stateful_stdio",
        code: -32000,
        message: "x".to_owned(),
    };
    assert_eq!(acp(local).error_class(), None);
    let missing = AcpError::AgentNotInstalled {
        method: "session/new",
        message: "Antigravity CLI (`agy`) is not installed",
    };
    let missing = acp(missing);
    assert_eq!(missing.error_class(), Some(ErrorClass::Connection));
    assert_eq!(missing.stable_kind(), ("api_error", "acp_rpc_error"));
    let rejected = acp(AcpError::UpstreamFailed {
        class: ErrorClass::InvalidRequest,
        detail: "bad".to_owned(),
    });
    assert_eq!(rejected.error_class(), Some(ErrorClass::InvalidRequest));
    assert_eq!(
        rejected.stable_kind(),
        ("invalid_request_error", "upstream_rejected")
    );
}
