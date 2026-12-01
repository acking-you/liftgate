use super::*;

#[test]
fn tool_call_detail_flattens_the_record_and_tolerates_unknown_enum_values() {
    let detail = ToolCallDetail {
        record: ToolCallRecord {
            call_id: "call_abc".to_owned(),
            seq: 3,
            revision: 9,
            task_id: "resp_1".to_owned(),
            provider_id: "agy".to_owned(),
            session_id: Some("sess".to_owned()),
            turn_index: 2,
            step_index: 0,
            harness_profile: "codex".to_owned(),
            orchestrator_mode: Some("codex_exec".to_owned()),
            model_id: "gemini-4-carbon-high".to_owned(),
            route: ToolCallRoute::ClientRoundtrip,
            wire_tool_name: "mcp_lg_exec".to_owned(),
            client_tool_name: Some("exec".to_owned()),
            is_orchestrator: true,
            code_language: Some("js".to_owned()),
            status: ToolCallStatus::Ok,
            error_kind: None,
            error_fingerprint: None,
            v4a_auto_repaired: false,
            output_sanitized: false,
            output_spilled: false,
            started_at_unix_ms: 1,
            duration_ms: Some(5),
            input_bytes: 10,
            output_bytes: 20,
            input_tokens_est: 3,
            output_tokens_est: 5,
            input_preview: "text(1)".to_owned(),
            output_preview: "1".to_owned(),
        },
        wire_arguments: "text(1)".to_owned(),
        client_arguments: None,
        output_blocks: vec![ToolOutputBlock::Image {
            mime_type: "image/png".to_owned(),
            base64_bytes: 128,
            width: Some(2),
            height: None,
            data: None,
        }],
        forwarded_output: None,
        forwarded_output_bytes: None,
        input_truncated: false,
        output_truncated: false,
        forwarded_output_truncated: false,
    };
    let json = serde_json::to_value(&detail).unwrap();
    assert_eq!(json["call_id"], "call_abc");
    assert_eq!(json["route"], "client_roundtrip");
    assert_eq!(json["output_blocks"][0]["type"], "image");
    assert!(json["output_blocks"][0].get("height").is_none());
    let round: ToolCallDetail = serde_json::from_value(json).unwrap();
    assert_eq!(round, detail);

    let route: ToolCallRoute = serde_json::from_str("\"teleport\"").unwrap();
    assert_eq!(route, ToolCallRoute::Unknown);
    let status: ToolCallStatus = serde_json::from_str("\"exploded\"").unwrap();
    assert_eq!(status, ToolCallStatus::Unknown);
    let kind: ContextRewriteKind = serde_json::from_str("\"future_rewrite_v2\"").unwrap();
    assert_eq!(kind, ContextRewriteKind::Unknown);
}

#[test]
fn snapshot_without_new_sections_still_decodes() {
    let summary: ToolCallTelemetrySummary = serde_json::from_str("{}").unwrap();
    assert_eq!(summary.stored_records, 0);
    let capture: ContextCaptureSummary = serde_json::from_str("{}").unwrap();
    assert!(!capture.enabled);
}
