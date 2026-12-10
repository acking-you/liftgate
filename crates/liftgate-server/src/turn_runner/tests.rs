use super::*;

#[tokio::test(start_paused = true)]
async fn idle_commentary_waits_for_the_rest_of_a_streamed_url() {
    let hub = Arc::new(TelemetryHub::new());
    let task = hub.begin_task(
        "resp_idle".into(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini".into(),
        None,
        &[],
    );
    let input = serde_json::from_value(
        serde_json::json!({"input": "Look this up", "stream": true, "tools": [{"type":"web_search"}]}),
    )
    .unwrap();
    let mut req = liftgate_types::openai::normalize_responses_request(&input).unwrap();
    req.interactive_codex_ui = true;
    let mut state = TurnStreamState::for_request(
        0,
        &req,
        TaskProtocol::OpenaiResponses,
        &task,
        &OptimizationPolicy::optimized(),
        Instant::now() + Duration::from_secs(10),
    );
    state.saw_web_search = true;
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    for chunk in ["Sources:\n", "https://", "example.org."] {
        assert!(emit_visible_text_delta(&req, &task, &mut state, &tx, chunk.into(), &cancel).await);
        if chunk == "https://" {
            assert!(state.commentary_idle_deadline.is_none());
            tokio::time::advance(Duration::from_secs(1)).await;
        } else {
            assert!(state.commentary_idle_deadline.is_some());
        }
    }
    assert!(matches!(rx.try_recv(), Ok(TurnEvent::TextDelta(text)) if text == "Sources:\n"));
    assert!(
        matches!(rx.try_recv(), Ok(TurnEvent::TextDelta(text)) if text == "https://example.org.")
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn text_only_replay_can_join_commentary_with_its_original_whitespace() {
    let mut state = TurnStreamState::new(0);
    for text in ["First. ", "\n", "\n Second."] {
        state.push_visible_text(text, false);
        state.flush_text_part();
    }
    let split = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: state.assistant_parts,
    };
    let merged = CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("First. \n\n Second.".into())],
    };
    let model = ModelId::try_new("gemini").unwrap();
    let web = WebToolBridgeConfig::default();
    assert_eq!(
        compute_merged_text_alt_hash(None, &[], web, &model, &[], &split),
        Some(hash_conversation_with_reply(
            None,
            &[],
            web,
            &model,
            &[],
            &merged
        ))
    );
}

#[test]
fn banner_filter_strips_multiline_malformed_call_and_leading_wrapper_tags() {
    let mut filter = AcpBannerFilter::new();
    let mut out = String::new();
    let chunks = [
        "</client_tool_res",
        "ult>\n\n</user>\n<assistant>\nChecking files.\n⚠ Your previous response contained an impro",
        "perly formatted function call\nPlease retry with a properly ",
        "formatted function call\nRetries remaining: 3\nReal answer line!\nYes, it works.",
    ];
    for c in chunks {
        filter.feed(c, &mut out);
    }
    filter.finish(&mut out);
    assert_eq!(out, "Checking files.\nReal answer line!\nYes, it works.");
    assert!(filter.take_malformed_retry());
    assert_eq!(filter.take_signal(), None);
}

#[test]
fn classifies_individual_quota_banner_distinct_from_transient_capacity_and_retry() {
    assert_eq!(
        classify_upstream_error_text(
            "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 48m36s."
        ),
        Some(UpstreamBannerSignal::QuotaExhausted)
    );
    assert_eq!(
        classify_upstream_error_text(
            "⚠ API error (attempt 1/8): RESOURCE_EXHAUSTED (code 429): No capacity available"
        ),
        Some(UpstreamBannerSignal::RateLimited)
    );
    assert_eq!(
        classify_upstream_error_text("⚠ API error (attempt 1): transient 503 — retrying in 1s..."),
        None
    );
    assert_eq!(
        classify_upstream_error_text(
            "⚠ Your previous response contained an improperly formatted function call: Malformed function call: Failed to parse function call: Function call is empty - no input to parse."
        ),
        None
    );
    assert_eq!(
        classify_upstream_error_text(
            "⚠ agent executor error: generating and executing: A response attempt was blocked by content safety filters: The prompt could not be submitted. The prompt contains sensitive words that violate Google's [Generative AI Prohibited Use policy](https://policies.google.com/terms/generative-ai/use-policy)."
        ),
        Some(UpstreamBannerSignal::ContentPolicyRejected)
    );
    assert_eq!(
        classify_upstream_error_text("PROHIBITED_CONTENT: request blocked"),
        Some(UpstreamBannerSignal::ContentPolicyRejected)
    );
    assert_eq!(
        classify_upstream_error_text(
            "The docs explain the prohibited use policy for generative models."
        ),
        None
    );
    assert_eq!(
        classify_upstream_error_text("Let's review how content safety filters are configured."),
        None
    );
    assert_eq!(
        classify_upstream_error_text("This test checks prompts blocked by content safety filters."),
        None
    );
    assert_eq!(
        classify_upstream_error_text("Handling prohibited_content in ordinary prose."),
        None
    );
}

#[tokio::test]
async fn ordinary_policy_prose_between_tool_calls_does_not_halt_turn() {
    let hub = Arc::new(TelemetryHub::new());
    let task = hub.begin_task(
        "resp_policy_bridge".into(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini".into(),
        None,
        &[],
    );
    let input = serde_json::from_value(serde_json::json!({
        "input": "Check both policy docs",
        "stream": true,
        "tools": [{
            "type": "function",
            "name": "read",
            "parameters": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        }]
    }))
    .unwrap();
    let req = liftgate_types::openai::normalize_responses_request(&input).unwrap();
    let mut state = TurnStreamState::for_request(
        0,
        &req,
        TaskProtocol::OpenaiResponses,
        &task,
        &OptimizationPolicy::optimized(),
        Instant::now() + Duration::from_secs(10),
    );
    let bridge = "Next I'll check the prohibited use policy and content safety filters doc.";
    assert!(
        bridge.chars().filter(|c| !c.is_whitespace()).count() <= MAX_POST_TOOL_BRIDGE_NON_WS_CHARS
    );
    state
        .parsed_buf
        .push(ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "read".to_owned(),
            arguments: r#"{"path":"policy.md"}"#.to_owned(),
            is_raw_input: false,
        }));
    state
        .parsed_buf
        .push(ParsedStreamItem::TextDelta(bridge.to_owned()));
    state
        .parsed_buf
        .push(ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "read".to_owned(),
            arguments: r#"{"path":"filters.md"}"#.to_owned(),
            is_raw_input: false,
        }));

    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    assert!(emit_parsed_items(&req, &task, &mut state, &tx, &cancel).await);
    assert!(!state.halted_post_tool_runaway);
    assert!(!state.tainted_session);

    let mut emitted_calls = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let TurnEvent::ClientToolCall {
            name, arguments, ..
        } = ev
        {
            emitted_calls.push((name, arguments));
        }
    }
    assert_eq!(
        emitted_calls,
        vec![
            ("read".to_owned(), r#"{"path":"policy.md"}"#.to_owned()),
            ("read".to_owned(), r#"{"path":"filters.md"}"#.to_owned()),
        ]
    );
}

#[test]
fn content_policy_banner_surfaces_invalid_request_error_immediately() {
    let banner = "⚠ agent executor error: generating and executing: A response attempt was blocked by content safety filters: The prompt contains sensitive words that violate Google's Generative AI Prohibited Use policy.";

    // Line-start banner is stripped from assistant output and raises `ContentPolicyRejected`.
    let mut filter = AcpBannerFilter::new();
    let mut out = String::new();
    filter.feed(banner, &mut out);
    filter.feed("\n", &mut out);
    filter.finish(&mut out);
    assert!(out.is_empty());
    let (sig, detail) = filter
        .take_signal()
        .expect("content safety banner must produce an immediate signal");
    assert_eq!(sig, UpstreamBannerSignal::ContentPolicyRejected);
    assert!(detail.contains("blocked by content safety filters"));

    // Mid-line banner right after a closing tool call tag is also detected.
    let mut mid = AcpBannerFilter::with_tool_nonce("abcd");
    let mut mid_out = String::new();
    mid.feed("</agy_tool_call_abcd>", &mut mid_out);
    mid.feed(banner, &mut mid_out);
    mid.finish(&mut mid_out);
    assert_eq!(mid_out, "</agy_tool_call_abcd>");
    assert!(matches!(
        mid.take_signal(),
        Some((UpstreamBannerSignal::ContentPolicyRejected, _))
    ));

    // A generic termination banner preceding the policy diagnostic upgrades to
    // `ContentPolicyRejected` instead of remaining `FatalAgentError` (502).
    let mut combined = AcpBannerFilter::new();
    let mut combined_out = String::new();
    combined.feed(
        "⚠ Agent execution terminated due to error.\n",
        &mut combined_out,
    );
    combined.feed(banner, &mut combined_out);
    combined.finish(&mut combined_out);
    assert!(combined_out.is_empty());
    assert!(matches!(
        combined.take_signal(),
        Some((UpstreamBannerSignal::ContentPolicyRejected, _))
    ));

    // Policy rejection still aborts the turn when native search or partial text preceded it,
    // while preserving an already-captured client tool call.
    let mut after_search = TurnStreamState::new(0);
    after_search.seen_search_ids.insert("search_1".to_owned());
    assert!(
        after_search.should_abort_on_banner_signal(UpstreamBannerSignal::ContentPolicyRejected, "")
    );
    let mut after_partial_text = TurnStreamState::new(0);
    after_partial_text.text_accumulator.push_str("Partial ");
    assert!(
        after_partial_text
            .should_abort_on_banner_signal(UpstreamBannerSignal::ContentPolicyRejected, "")
    );
    after_partial_text.emitted_client_tool = true;
    assert!(
        !after_partial_text
            .should_abort_on_banner_signal(UpstreamBannerSignal::ContentPolicyRejected, "")
    );

    // Signal maps to `AcpError::UpstreamFailed { class: InvalidRequest }` (HTTP 400).
    let model = ModelId::try_new("gemini-4-carbon-high").unwrap();
    let err = signal_to_acp_error(sig, &model, detail);
    assert!(matches!(
        err,
        AcpError::UpstreamFailed {
            class: liftgate_route_graph::ErrorClass::InvalidRequest,
            ..
        }
    ));
    let gw_err = GatewayError::from(err);
    assert_eq!(gw_err.status_code(), axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(
        gw_err.anthropic_status_code(),
        axum::http::StatusCode::BAD_REQUEST
    );
}

#[test]
fn reconciles_multi_subcall_cached_token_inflation_to_single_window_occupancy() {
    let summed_six_subcalls = AcpUsage {
        input_tokens: 58_432,
        output_tokens: 7_413,
        cached_read_tokens: 656_495,
        cached_write_tokens: 0,
        thought_tokens: 5_789,
        total_tokens: 722_340,
    };

    // 1. With `UsageUpdate` (`115_000` actual context occupancy): exact reconciliation.
    let mut state_with_upd = TurnStreamState::new(97_971);
    state_with_upd.observe_usage_update(115_000, 1_048_576);
    let rec = reconcile_turn_context_usage(summed_six_subcalls, &state_with_upd, 97_971, 30_000);
    assert_eq!(rec.total_tokens, 115_000);
    assert_eq!(rec.output_tokens, 7_413);
    assert_eq!(
        rec.input_tokens + rec.cached_read_tokens + rec.cached_write_tokens,
        107_587
    );
    assert!(rec.cached_read_tokens > 90_000 && rec.cached_read_tokens < 105_000);

    // 2. Without `UsageUpdate` (`turn_peak_context_used == 0`): heuristic subcall divisor
    //    still prevents the 722k billable sum from crossing Codex's 245k auto-compact limit.
    let state_no_upd = TurnStreamState::new(97_971);
    let rec_fallback =
        reconcile_turn_context_usage(summed_six_subcalls, &state_no_upd, 97_971, 30_000);
    assert!(rec_fallback.total_tokens < 200_000);
    assert!(rec_fallback.total_tokens >= 97_971);
}

#[test]
fn banner_filter_detects_post_tool_midline_banners_and_preserves_tool_and_prose_warnings() {
    // 1. Mid-line `⚠ Your previous response...` immediately after `</agy_tool_call_abcd>` (no `\n`)
    let mut f1 = AcpBannerFilter::with_tool_nonce("abcd");
    let mut out1 = String::new();
    f1.feed(
        "<agy_tool_call_abcd>{\"name\":\"Read\"}</agy_tool_call_abcd>⚠ Your previous",
        &mut out1,
    );
    f1.feed(
        " response contained an improperly formatted function call",
        &mut out1,
    );
    assert_eq!(
        out1,
        "<agy_tool_call_abcd>{\"name\":\"Read\"}</agy_tool_call_abcd>"
    );
    assert!(f1.take_malformed_retry());

    // 2. Mid-line transient 503 retry banner without trailing `\n` (including optional spaces)
    let mut f2 = AcpBannerFilter::with_tool_nonce("abcd");
    let mut out2 = String::new();
    f2.feed(
        "</agy_tool_call_abcd>  ⚠ API error (attempt 1): transient 503 — retrying in 1s...",
        &mut out2,
    );
    assert_eq!(out2, "</agy_tool_call_abcd>  ");
    assert!(f2.take_transient_retry());
    assert_eq!(f2.take_signal(), None);

    // 3. Mid-line 429 rate-limit banner surfaces `RateLimited` signal immediately
    let mut f3 = AcpBannerFilter::with_tool_nonce("abcd");
    let mut out3 = String::new();
    f3.feed(
        "</agy_tool_call_abcd>⚠ API error (attempt 1/8): RESOURCE_EXHAUSTED (code 429)",
        &mut out3,
    );
    assert_eq!(out3, "</agy_tool_call_abcd>");
    assert!(matches!(
        f3.take_signal(),
        Some((UpstreamBannerSignal::RateLimited, _))
    ));

    // 4. Ordinary assistant prose quoting `⚠ API error (...)` mid-line is preserved intact
    let mut f4 = AcpBannerFilter::with_tool_nonce("abcd");
    let mut out4 = String::new();
    f4.feed("Docs note: `⚠ API error (attempt 1)` retries", &mut out4);
    f4.feed(" automatically.\n", &mut out4);
    f4.finish(&mut out4);
    assert_eq!(
        out4,
        "Docs note: `⚠ API error (attempt 1)` retries automatically.\n"
    );
    assert!(!f4.take_malformed_retry());
    assert!(!f4.take_transient_retry());
    assert_eq!(f4.take_signal(), None);

    // 5. Tool payloads (`apply_patch` / `exec`) containing both mid-line and line-start
    //    `⚠ API error (...)` / `⚠ Individual quota` / `Retries remaining:` are preserved 100%
    //    across tiny 2-byte chunk splits without eating closing `</agy_tool_call_abcd>` tags!
    let mut f5 = AcpBannerFilter::with_tool_nonce("abcd");
    let mut out5 = String::new();
    let tool_stream = "<agy_tool_call_abcd>{\"name\":\"apply_patch\",\"input\":\"*** Begin Patch\\n+ \\\"⚠ API error (attempt 1): transient 503\\\"\\n⚠ Individual quota reached.\\nRetries remaining: 3\\n*** End Patch\"}</agy_tool_call_abcd>⚠ API error (attempt 1): transient 503 — retrying in 1s...";
    let chars: Vec<char> = tool_stream.chars().collect();
    for pair in chars.chunks(2) {
        let chunk: String = pair.iter().collect();
        f5.feed(&chunk, &mut out5);
    }
    f5.finish(&mut out5);
    assert_eq!(
        out5,
        "<agy_tool_call_abcd>{\"name\":\"apply_patch\",\"input\":\"*** Begin Patch\\n+ \\\"⚠ API error (attempt 1): transient 503\\\"\\n⚠ Individual quota reached.\\nRetries remaining: 3\\n*** End Patch\"}</agy_tool_call_abcd>"
    );
    assert!(f5.take_transient_retry());
    assert_eq!(f5.take_signal(), None);
}

#[test]
fn claude_edit_default_preserves_explicit_arguments_and_other_tool_contracts() {
    use liftgate_types::harness_prompt::DetectedHarness::ClaudeCode;
    let args = r#"{"file_path":"f","old_string":"A","new_string":"B"}"#;
    let explicit = r#"{"file_path":"f","old_string":"A","new_string":"B","replace_all":true}"#;
    let mut schema = serde_json::json!({
        "type":"object", "required":["file_path","old_string","new_string"],
        "properties":{"replace_all":{"type":"boolean","default":false}}
    });
    let edit = |schema: &serde_json::Value| CanonicalToolSpec {
        name: "Edit".into(),
        description: None,
        kind: CanonicalToolKind::Function {
            parameters_json: schema.to_string(),
        },
    };
    let optional = edit(&schema);
    assert_eq!(
        apply_claude_edit_default(Some(ClaudeCode), Some(&optional), explicit.into()),
        explicit
    );
    assert_eq!(
        apply_claude_edit_default(None, Some(&optional), args.into()),
        args
    );
    schema["required"]
        .as_array_mut()
        .unwrap()
        .push("replace_all".into());
    assert_eq!(
        apply_claude_edit_default(Some(ClaudeCode), Some(&edit(&schema)), args.into()),
        args
    );
}

#[test]
fn normalizes_null_args_and_coerces_stringified_array_and_object_fields_by_schema() {
    use liftgate_types::canonical::CanonicalToolSpec;

    let spec = CanonicalToolSpec {
        name: "apply_edits".to_owned(),
        description: Some("Batch edit files".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: serde_json::json!({
                "type": "object",
                "properties": {
                    "edits": { "type": "array" },
                    "options": { "type": ["object", "null"] },
                    "literal_json_text": { "type": "string" }
                },
                "required": ["edits"]
            })
            .to_string(),
        },
    };

    assert_eq!(
        normalize_emitted_tool_arguments("null".to_owned(), false, false, Some(&spec), &[]),
        "{}"
    );
    assert_eq!(
        normalize_emitted_tool_arguments(String::new(), false, false, Some(&spec), &[]),
        "{}"
    );

    let stringified = serde_json::json!({
        "edits": "[{\"path\":\"src/lib.rs\",\"target\":\"old\",\"replacement\":\"new\"}]",
        "options": "{\"dryRun\":true}",
        "literal_json_text": "[1, 2, 3]"
    })
    .to_string();
    let normalized = normalize_emitted_tool_arguments(stringified, false, false, Some(&spec), &[]);
    let parsed: serde_json::Value =
        serde_json::from_str(&normalized).expect("must remain valid json object");
    assert!(parsed["edits"].is_array());
    assert_eq!(parsed["edits"][0]["path"], "src/lib.rs");
    assert_eq!(parsed["options"]["dryRun"], true);
    assert_eq!(
        parsed["literal_json_text"], "[1, 2, 3]",
        "string-typed schema properties must never be coerced into arrays"
    );
}

#[test]
fn direct_custom_exec_keeps_tool_summary_declared_by_the_caller() {
    use liftgate_types::canonical::CanonicalToolSpec;

    let exec = CanonicalToolSpec {
        name: "exec".to_owned(),
        description: None,
        kind: CanonicalToolKind::Custom { format_json: None },
    };
    let nested = CanonicalToolSpec {
        name: "required_summary".to_owned(),
        description: None,
        kind: CanonicalToolKind::Function {
            parameters_json: serde_json::json!({
                "type": "object", "properties": {"toolSummary": {"type": "string"}},
                "required": ["toolSummary"]
            })
            .to_string(),
        },
    };
    let script = "await tools.required_summary({toolSummary: 'keep me'});";
    assert_eq!(
        normalize_emitted_tool_arguments(script.to_owned(), true, true, Some(&exec), &[nested],),
        script
    );
}

#[test]
fn mcp_step_and_final_usage_accounting_has_zero_cumulative_drift() {
    let hub = Arc::new(TelemetryHub::new());
    let auth_total = AcpUsage {
        input_tokens: 14_200,
        output_tokens: 950,
        cached_read_tokens: 23_800,
        cached_write_tokens: 0,
        thought_tokens: 310,
        total_tokens: 38_950,
    };

    // Cold Step 1 (`u_1 = 12_500`): `cached_read == 0`
    let step1 = estimate_step_mcp_usage(12_500, true, 0, 400, 120, 280);
    assert_eq!(step1.cached_read_tokens, 0);
    assert_eq!(step1.total_tokens, 12_500);
    assert_eq!(step1.input_tokens + step1.output_tokens, 12_500);
    let g1 = hub.begin_task(
        "resp_step1".to_owned(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini-4-carbon-high".to_owned(),
        None,
        &[],
    );
    g1.bind_session("sess_mcp_1", false, "gemini-4-carbon-high");
    g1.complete("tool_use".to_owned(), step1);

    // Warm Step 2 (`u_2 = 13_400`, `prev_prompt_tokens = step1.total_prompt_tokens()`)
    let step2 = estimate_step_mcp_usage(13_400, false, step1.total_prompt_tokens(), 320, 80, 240);
    assert!(step2.cached_read_tokens > 9_000);
    assert_eq!(step2.total_tokens, 13_400);
    let g2 = hub.begin_task(
        "resp_step2".to_owned(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini-4-carbon-high".to_owned(),
        None,
        &[],
    );
    g2.bind_session("sess_mcp_1", true, "gemini-4-carbon-high");
    g2.complete("tool_use".to_owned(), step2);

    // Final Step 3 (`u_3 = 14_600`) reconciled against `auth_total`
    let accounted_prior = step1.saturating_add(step2);
    let step3 = compute_final_mcp_step_usage(auth_total, accounted_prior, 14_600, 13_400);
    assert_eq!(step3.total_tokens, 14_600);
    let g3 = hub.begin_task(
        "resp_step3".to_owned(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini-4-carbon-high".to_owned(),
        None,
        &[],
    );
    g3.bind_session("sess_mcp_1", true, "gemini-4-carbon-high");
    g3.complete("end_turn".to_owned(), step3);

    hub.reconcile_cascade_usage_drift(
        "gemini-4-carbon-high",
        hub.usage_epoch(),
        accounted_prior.saturating_add(step3),
        auth_total,
        false,
    );

    let (metrics, cache_summary, _, _) = hub.snapshot_tasks();
    assert_eq!(metrics.total_input_tokens, auth_total.input_tokens);
    assert_eq!(metrics.total_output_tokens, auth_total.output_tokens);
    assert_eq!(metrics.total_thought_tokens, auth_total.thought_tokens);
    assert_eq!(metrics.total_cached_tokens, auth_total.cached_read_tokens);
    assert_eq!(
        cache_summary.total_prompt_tokens,
        auth_total.total_prompt_tokens()
    );
    assert_eq!(
        cache_summary.total_cached_read_tokens,
        auth_total.cached_read_tokens
    );

    // Over-estimated intermediate cached reads (e.g., ~96% heuristic vs 86% actual cascade hit)
    // must NOT clamp the final warm step to 0% or trigger a false `WarmCacheMiss`, while
    // genuine 0% upstream cache misses still record 0 cached tokens and reconciliation stays exact.
    let hub_over = Arc::new(TelemetryHub::new());
    let prior_over = AcpUsage {
        input_tokens: 4_000,
        cached_read_tokens: 96_000,
        output_tokens: 1_200,
        thought_tokens: 800,
        total_tokens: 101_200,
        ..AcpUsage::default()
    };
    let auth_86pct = AcpUsage {
        input_tokens: 21_000,
        cached_read_tokens: 129_000,
        output_tokens: 2_000,
        thought_tokens: 1_300,
        total_tokens: 152_000,
        ..AcpUsage::default()
    };
    // Even if `prior_over.cached_read_tokens` exceeded `auth.cached_read_tokens`:
    let auth_60pct = AcpUsage {
        input_tokens: 60_000,
        cached_read_tokens: 90_000,
        output_tokens: 2_000,
        thought_tokens: 1_300,
        total_tokens: 152_000,
        ..AcpUsage::default()
    };
    let final_86 = compute_final_mcp_step_usage(auth_86pct, prior_over, 50_800, 50_000);
    assert!(
        final_86.cached_read_tokens >= 42_000,
        "final step must reflect 86% cascade cache ratio instead of under-attributing: {final_86:?}"
    );
    let final_60 = compute_final_mcp_step_usage(auth_60pct, prior_over, 50_800, 50_000);
    assert_eq!(final_60.cached_read_tokens, 30_000);
    let unobserved = compute_final_mcp_step_usage(auth_60pct, prior_over, 0, 50_000);
    assert_eq!(unobserved.total_prompt_tokens(), 50_000);
    assert_eq!(unobserved.cached_read_tokens, final_60.cached_read_tokens);
    let g_prior = hub_over.begin_task(
        "resp_over_prior".to_owned(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini-4-carbon-high".to_owned(),
        None,
        &[],
    );
    g_prior.bind_session("sess_over", true, "gemini-4-carbon-high");
    g_prior.complete("tool_use".to_owned(), prior_over);
    let g_final = hub_over.begin_task(
        "resp_over_final".to_owned(),
        TaskProtocol::OpenaiResponses,
        true,
        "gemini-4-carbon-high".to_owned(),
        None,
        &[],
    );
    g_final.bind_session("sess_over", true, "gemini-4-carbon-high");
    g_final.record_zero_rtt_spill_read();
    g_final.complete("end_turn".to_owned(), final_60);
    hub_over.reconcile_cascade_usage_drift(
        "gemini-4-carbon-high",
        hub_over.usage_epoch(),
        prior_over.saturating_add(final_60),
        auth_60pct,
        true,
    );
    let low_report = hub_over.low_cache_hits();
    assert!(
        low_report.records.is_empty(),
        "60% warm cascade must not emit false 0% WarmCacheMiss: {:?}",
        low_report.records
    );
    assert_eq!(
        low_report.summary.total_cached_read_tokens,
        auth_60pct.cached_read_tokens
    );
    let (_, _, _, recent_over) = hub_over.snapshot_tasks();
    assert!(
        recent_over
            .iter()
            .find(|t| t.task_id == "resp_over_final")
            .and_then(|t| t.ttft_ms)
            .is_some(),
        "0-RTT spill read must stamp first-response TTFT"
    );

    let genuine_zero_auth = AcpUsage {
        input_tokens: 150_000,
        cached_read_tokens: 0,
        output_tokens: 2_000,
        total_tokens: 152_000,
        ..AcpUsage::default()
    };
    let final_zero = compute_final_mcp_step_usage(genuine_zero_auth, prior_over, 50_800, 50_000);
    assert_eq!(final_zero.cached_read_tokens, 0);
}

#[test]
fn sanitize_mcp_tool_result_appends_exec_json_parse_hint() {
    let err_out = "Script failed\nWall time 0.8 seconds\nOutput:\n\nScript error:\nSyntaxError: Unexpected non-whitespace character after JSON at position 26635 (line 1 column 26636)\n    at JSON.parse (<anonymous>)\n    at exec_main.mjs:21:23";
    let mut spill = None;
    let (sanitized, did_spill) = sanitize_mcp_tool_result_text(err_out, "exec", &mut spill);
    assert!(!did_spill);
    assert!(sanitized.contains("tools.exec_command(...).output"));
    assert!(sanitized.contains("2>/dev/null"));

    let syntax_out = "Script failed\nWall time 0.0 seconds\nOutput:\n\nScript error:\nSyntaxError: missing ) after argument list";
    let (sanitized_syn, _) = sanitize_mcp_tool_result_text(syntax_out, "exec", &mut spill);
    assert!(sanitized_syn.contains("unescaped backticks"));
    assert!(sanitized_syn.contains("mcp_lg_apply_patch"));

    let patch_out = "Script failed\nWall time 0.1 seconds\nOutput:\n\nScript error:\napply_patch verification failed: Failed to find expected lines in src/lib.rs:";
    let (sanitized_patch, _) = sanitize_mcp_tool_result_text(patch_out, "exec", &mut spill);
    assert!(sanitized_patch.contains("re-read the failed file's exact target line range"));
    assert!(sanitized_patch.contains("Promise.allSettled"));
}

#[test]
fn sanitize_apply_patch_error_compacts_the_client_hunk_without_reading_gateway_files() {
    let expected_hunk = "    expected changed line\n".repeat(350);
    let raw_failure = format!(
        "apply_patch verification failed: Failed to find expected lines in /client/sample.rs:\n{expected_hunk}"
    );
    let args =
        "*** Begin Patch\n*** Update File: sample.rs\n*** Delete File: unused.rs\n*** End Patch";
    let (sanitized, spilled) = sanitize_mcp_tool_result_text_with_policy(
        &raw_failure,
        "apply_patch",
        &mut None,
        &OptimizationPolicy::optimized(),
        Some(args),
    );
    assert!(!spilled);
    assert!(sanitized.contains("340 expected line(s) omitted"));
    assert!(sanitized.contains("sample.rs, unused.rs"));
    assert!(sanitized.len() < 1_000);
}

#[test]
fn observe_usage_update_ignores_out_of_window_spike() {
    let mut state = TurnStreamState::new(100_000);
    state.observe_usage_update(3_669_237, 1_048_576);
    assert_eq!(state.peak_context_used, 100_000);
    assert!(!state.tainted_session);

    state.observe_usage_update(231_102, 1_048_576);
    assert_eq!(state.peak_context_used, 231_102);
    assert!(!state.tainted_session);

    // Slight pre-compaction overrun (e.g. ~105% of advertised window) is still tracked.
    state.observe_usage_update(1_100_000, 1_048_576);
    assert_eq!(state.peak_context_used, 1_100_000);
    assert!(!state.tainted_session);

    // Genuine compaction drop (>50% drop from peak) still sets tainted_session.
    state.observe_usage_update(180_000, 1_048_576);
    assert!(state.tainted_session);
}

#[test]
fn first_activity_budget_scales_with_resident_context_up_to_its_ceilings() {
    let secs = |reused, outbound, resident, high| {
        acp_first_activity_budget(reused, outbound, resident, high).as_secs()
    };
    assert_eq!(secs(true, 0, 0, false), WARM_ACP_FIRST_ACTIVITY_BASE_SECS);
    assert_eq!(secs(false, 0, 0, false), COLD_ACP_FIRST_ACTIVITY_BASE_SECS);
    // 42k resident tokens on a high-reasoning model: 60 s + 30 s bonus + 20 s for the context.
    assert_eq!(secs(true, 0, 42_000, true), 110);
    // The bonus needs a context large enough to slow the first token.
    assert_eq!(
        secs(true, 0, 1_000, true),
        WARM_ACP_FIRST_ACTIVITY_BASE_SECS
    );
    // A fresh worker's prompt already is the whole conversation.
    assert_eq!(
        secs(false, 0, 1_000_000, false),
        COLD_ACP_FIRST_ACTIVITY_BASE_SECS
    );
    assert_eq!(
        secs(true, usize::MAX, u64::MAX, true),
        WARM_ACP_FIRST_ACTIVITY_MAX_SECS
    );
    assert_eq!(
        secs(false, usize::MAX, 0, true),
        COLD_ACP_FIRST_ACTIVITY_MAX_SECS
    );
}

/// The bare `lg` tool `extract_acp_lg_mcp_tool_name` reads from a notification whose `rawInput` and
/// `args` carry these JSON texts.
fn lg_tool_of(name: &str, raw_input: Option<&str>, args: Option<&str>) -> Option<String> {
    let raw_input = raw_input.map(|text| RawValue::from_string(text.to_owned()).unwrap());
    let args = args.map(|text| RawValue::from_string(text.to_owned()).unwrap());
    extract_acp_lg_mcp_tool_name(name, raw_input.as_deref(), args.as_deref())
        .map(std::borrow::Cow::into_owned)
}

#[test]
fn acp_lg_tool_name_reads_eager_prefix_and_agy_lazy_call_mcp_tool() {
    assert_eq!(
        lg_tool_of("mcp_lg_exec", None, None).as_deref(),
        Some("exec")
    );
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#"{"ServerName":"lg","ToolName":"read_context_spill","Arguments":{"path":"a"}}"#),
            None,
        )
        .as_deref(),
        Some("read_context_spill")
    );
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            None,
            Some(r#"{"ServerName":"lg","ToolName":"mcp_lg_exec","Arguments":{"code":"1"}}"#),
        )
        .as_deref(),
        Some("exec"),
        "a wire-prefixed `ToolName` names the bare tool"
    );
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#"{"ToolName":"mcp_lg_\u0065xec"}"#),
            None
        )
        .as_deref(),
        Some("exec"),
        "an escaped `ToolName` is unescaped before the prefix is stripped"
    );
    assert_eq!(
        lg_tool_of("call_mcp_tool", None, None).as_deref(),
        Some("call_mcp_tool"),
        "a lazy call whose arguments have not arrived yet still belongs to `lg`"
    );
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#"{"ServerName":"other","ToolName":"exec"}"#),
            None
        ),
        None
    );
    assert_eq!(lg_tool_of("search_web", None, None), None);
}

#[test]
fn acp_lg_tool_name_reads_the_server_from_both_fields_before_the_tool() {
    // `rawInput` names only the tool, `args` names another server: the call is not `lg`'s.
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#"{"ToolName":"exec"}"#),
            Some(r#"{"ServerName":"other","ToolName":"exec","Arguments":{}}"#),
        ),
        None
    );
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#"{"ServerName":"other"}"#),
            Some(r#"{"ToolName":"exec"}"#),
        ),
        None
    );
    // Either field may name `lg` while the other names the tool.
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#"{"ToolName":"apply_patch"}"#),
            Some(r#"{"ServerName":"lg"}"#),
        )
        .as_deref(),
        Some("apply_patch")
    );
    // A field that is not a JSON object decides nothing.
    assert_eq!(
        lg_tool_of(
            "call_mcp_tool",
            Some(r#""exec""#),
            Some(r#"{"ServerName":"lg","ToolName":"exec"}"#),
        )
        .as_deref(),
        Some("exec")
    );
}

#[test]
fn sanitize_mcp_tool_result_appends_heredoc_hint_on_double_quoted_backtick_expansion() {
    let mut spill = None;
    let expanded_out = "Script completed\nWall time 1.2 seconds\nOutput:\nzsh:1: command not found: GoogleGemini\nzsh:1: command not found: OpenAiResponses\n[main 1234567] commit";
    let (sanitized, _) = sanitize_mcp_tool_result_text(expanded_out, "exec", &mut spill);
    assert!(sanitized.contains("<<'EOF'"));
    assert!(sanitized.contains("JSON.stringify"));

    // A single genuinely missing CLI command must not trigger the Markdown backtick hint.
    let single_missing = "zsh:1: command not found: non_existent_binary";
    let (plain, _) = sanitize_mcp_tool_result_text(single_missing, "exec_command", &mut spill);
    assert!(!plain.contains("<<'EOF'"));
}

#[test]
fn sanitize_mcp_tool_result_heals_pi_omp_opencode_claude_and_dsh_failures() {
    let mut spill = None;

    // 1. Pi QuickJS `codemode` Node global error (`Code execution error:` envelope).
    let (pi_healed, _) = sanitize_mcp_tool_result_text(
        "Code execution error: ReferenceError: Buffer is not defined",
        "codemode",
        &mut spill,
    );
    assert!(pi_healed.contains("Pi QuickJS `codemode`"));
    assert!(pi_healed.contains("btoa(...)"));

    // 2. Wire-prefix leak (`mcp_lg_*`) inside OpenCode / OMP / Pi / DSH Code Mode scripts.
    let (prefix_healed, _) = sanitize_mcp_tool_result_text(
        "TypeError: tools.mcp_lg_read is not a function",
        "execute",
        &mut spill,
    );
    assert!(prefix_healed.contains("unprefixed client names"));
    assert!(prefix_healed.contains("mcp_lg_"));

    // 3. OMP hashline `edit` `unseen_lines` rejection.
    let (omp_healed, _) = sanitize_mcp_tool_result_text(
        "Error: unseen_lines: target anchor src/lib.rs#AB12 was not read in this session",
        "edit",
        &mut spill,
    );
    assert!(omp_healed.contains("LINE#TAG"));
    assert!(omp_healed.contains("tool.read"));

    // 4. Cross-harness `edit` / `Edit` target mismatch.
    let (edit_healed, _) = sanitize_mcp_tool_result_text(
        "Error: oldText not found in src/main.rs",
        "edit",
        &mut spill,
    );
    assert!(edit_healed.contains("2-4 unique surrounding context lines"));

    // 5. DSH `run_code` TypeScript syntax error.
    let (dsh_healed, _) = sanitize_mcp_tool_result_text(
        "SyntaxError: Unexpected token '```'",
        "run_code",
        &mut spill,
    );
    assert!(dsh_healed.contains("erasable TypeScript"));

    // 6. Double-quoted backtick shell expansion inside Pi `codemode` / OpenCode `shell`.
    let (shell_healed, _) = sanitize_mcp_tool_result_text(
        "bash: line 1: FooType: command not found\nbash: line 1: BarTrait: command not found",
        "shell",
        &mut spill,
    );
    assert!(shell_healed.contains("<<'EOF'"));
}
