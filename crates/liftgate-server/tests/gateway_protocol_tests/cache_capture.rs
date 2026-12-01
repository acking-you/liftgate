use super::*;

#[tokio::test]
async fn auxiliary_turns_excluded_and_low_cache_full_payload_capture_toggles_cleanly() {
    use liftgate_types::telemetry::{
        LowCacheDiagnosticCause, LowCacheHitsResponse, LowCachePayloadDetailResponse,
        LowCacheRoutingStrategy,
    };

    let tmp_dir = std::env::temp_dir().join(format!(
        "liftgate-cache-payload-detail-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let persist_path = tmp_dir.join("cache-telemetry.json");
    let settings_path = tmp_dir.join("settings.json");
    let payload_dir = tmp_dir.join("low-cache-payloads");

    let scripts = vec![
        // 1. Ephemeral background title task -> 0 / 12_000 (MUST NOT dilute primary cache hit rate or enter low_cache_records)
        MockScript::ImmediateWithExactUsage {
            usage: AcpUsage {
                input_tokens: 12_000,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                output_tokens: 12,
                thought_tokens: 0,
                total_tokens: 12_012,
            },
            reply: "Inspect cache telemetry".to_owned(),
        },
        // 2. Interactive turn 1 (with instructions + tool) -> 0 / 4_000 (ColdSessionStart -> full payload captured)
        MockScript::ImmediateWithExactUsage {
            usage: AcpUsage {
                input_tokens: 4_000,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                output_tokens: 80,
                thought_tokens: 20,
                total_tokens: 4_100,
            },
            reply: "First reply".to_owned(),
        },
        // 3. Interactive turn 2 across <current_date> midnight rollover -> MUST reuse warm session via prefix_hash!
        //    Upstream Gemini implicit replica miss (0 / 5_000) -> WarmUpstreamImplicitMiss with full payload
        MockScript::ImmediateWithExactUsage {
            usage: AcpUsage {
                input_tokens: 5_000,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                output_tokens: 90,
                thought_tokens: 15,
                total_tokens: 5_105,
            },
            reply: "Second reply".to_owned(),
        },
        // 4. Interactive turn 3 after disabling capture_request_details -> metrics captured, payload omitted
        MockScript::ImmediateWithExactUsage {
            usage: AcpUsage {
                input_tokens: 3_000,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                output_tokens: 50,
                thought_tokens: 0,
                total_tokens: 3_050,
            },
            reply: "Third reply".to_owned(),
        },
    ];

    let backend = Arc::new(MockAcpBackend::new(scripts));
    let mut state = test_state(Arc::clone(&backend), 30, None);
    state.telemetry = Arc::new(TelemetryHub::with_config(CacheTelemetryConfig {
        persist_path: Some(persist_path.clone()),
        settings_path: Some(settings_path.clone()),
        max_low_cache_records: LowCacheRecordLimit::try_new(10).unwrap(),
        low_cache_threshold_bps: CacheHitThresholdBps::try_from_percent(50).unwrap(),
        capture_request_details: true,
    }));
    let app = build_router(state.clone());

    // Step 1: Send auxiliary title request
    let aux_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "input": "Generate a concise, single-line task title of at most 36 characters for: why is cache hit low",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(aux_resp.status(), StatusCode::OK);

    let after_aux = state.telemetry.low_cache_hits();
    assert_eq!(after_aux.summary.evaluated_turns, 0);
    assert_eq!(after_aux.summary.total_prompt_tokens, 0);
    assert_eq!(after_aux.summary.auxiliary_turns, 1);
    assert_eq!(after_aux.summary.auxiliary_prompt_tokens, 12_000);
    assert!(after_aux.records.is_empty());

    let tools = json!([{
        "type": "function",
        "name": "exec_command",
        "description": "Execute shell command",
        "parameters": {
            "type": "object",
            "properties": { "cmd": { "type": "string" } },
            "required": ["cmd"]
        }
    }]);

    // Step 2: Interactive turn 1 (date = 2026-11-22)
    let t1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "instructions": "Be concise and precise.",
                        "tools": tools,
                        "input": [
                            { "role": "user", "content": "<environment_context><current_date>2026-11-22</current_date></environment_context>\nAnalyze cache hit rate" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t1_resp.status(), StatusCode::OK);

    // Step 3: Interactive turn 2 without previous_response_id AND with <current_date> rolled over to 2026-11-23
    let t2_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "instructions": "Be concise and precise.",
                        "tools": tools,
                        "input": [
                            { "role": "user", "content": "<environment_context><current_date>2026-11-23</current_date></environment_context>\nAnalyze cache hit rate" },
                            { "role": "assistant", "content": "First reply" },
                            { "role": "user", "content": "Now optimize it" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t2_resp.status(), StatusCode::OK);

    let snap = state.telemetry.low_cache_hits();
    assert_eq!(snap.summary.evaluated_turns, 2);
    assert_eq!(snap.summary.warm_evaluated_turns, 1);
    assert_eq!(snap.summary.auxiliary_turns, 1);
    assert_eq!(snap.records.len(), 2);

    // Verify Turn 2 reused the warm session via PrefixHash despite <current_date> midnight rollover!
    let rec_t2 = &snap.records[0];
    assert!(rec_t2.session_reused);
    assert_eq!(
        rec_t2.diagnostic_cause,
        LowCacheDiagnosticCause::WarmUpstreamImplicitMiss
    );
    let m2 = rec_t2.request_metrics.as_ref().expect("metrics populated");
    assert_eq!(m2.routing_strategy, LowCacheRoutingStrategy::PrefixHash);
    assert_eq!(m2.session_turn_index, 2);
    assert!(m2.session_idle_ms.is_some());
    assert_eq!(m2.delta_message_count, 1);
    assert_eq!(m2.client_tool_count, 1);
    assert!(m2.developer_instructions_bytes > 0);
    assert!(m2.outbound_acp_prompt_bytes > 0);
    assert!(rec_t2.request_capture.as_ref().unwrap().full_payload_saved);

    // Fetch full lossless payload over HTTP endpoint
    let detail_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/telemetry/low-cache-hits/{}", rec_t2.task_id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_bytes = detail_resp.into_body().collect().await.unwrap().to_bytes();
    let detail: LowCachePayloadDetailResponse = serde_json::from_slice(&detail_bytes).unwrap();
    let full = detail.full_payload.expect("full payload saved on disk");
    assert_eq!(full.client_tools.len(), 1);
    assert_eq!(full.client_tools[0].name, "exec_command");
    assert!(full.messages.iter().any(|m| m.in_delta));
    assert!(!full.outbound_acp_prompt_blocks.is_empty());

    // Step 4: Disable full payload capture dynamically via /api/telemetry/cache-config
    let toggle_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/telemetry/cache-config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "capture_request_details": false }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(toggle_resp.status(), StatusCode::OK);

    let saved_settings: Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(
        saved_settings["capture_low_cache_request_details"],
        json!(false)
    );

    // Step 5: Send cold turn 3 while capture_request_details == false
    let t3_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/responses")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "gemini-4-carbon-high",
                        "stream": false,
                        "input": "Turn with payload capture disabled",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t3_resp.status(), StatusCode::OK);

    let after_t3: LowCacheHitsResponse = state.telemetry.low_cache_hits();
    assert!(!after_t3.summary.capture_request_details);
    assert!(after_t3.records[0].request_metrics.is_some());
    assert!(after_t3.records[0].request_capture.is_none());

    // Clearing low-cache records must also delete saved payload JSON files
    assert!(payload_dir.is_dir());
    let _ = state.telemetry.clear_low_cache_hits(true);
    let remaining_files: Vec<_> = std::fs::read_dir(&payload_dir)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(remaining_files.is_empty());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
