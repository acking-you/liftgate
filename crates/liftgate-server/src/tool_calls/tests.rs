use super::*;

fn ctx() -> ToolCallTaskContext {
    ToolCallTaskContext {
        task_id: "resp_1".to_owned(),
        provider_id: "agy".to_owned(),
        session_id: Some("sess-1".to_owned()),
        model_id: "gemini-4-carbon-high".to_owned(),
        harness_profile: "codex",
        orchestrator_mode: Some("codex_exec"),
        turn_index: 3,
    }
}

fn start(call_id: &str, args: &str) -> ToolCallStart {
    ToolCallStart {
        call_id: call_id.to_owned(),
        route: ToolCallRoute::ClientRoundtrip,
        wire_tool_name: "mcp_lg_exec".to_owned(),
        client_tool_name: Some("exec".to_owned()),
        is_orchestrator: true,
        code_language: Some("js".to_owned()),
        wire_arguments: args.to_owned(),
        client_arguments: None,
        v4a_auto_repaired: false,
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                let idx = ((n >> (18 - 6 * i)) & 0x3F) as usize;
                out.push(char::from(ALPHABET[idx]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[test]
fn pending_call_completes_by_any_prefixed_id_and_tracks_sizes() {
    let mut store = ToolCallStore::new(ToolCallLimits::default());
    store.begin(
        &ctx(),
        0,
        start("call_abc123", "text(await tools.exec_command({cmd:'ls'}))"),
        1_000,
    );
    assert_eq!(store.pending_count(), 1);
    let summary = store.summary();
    assert_eq!(summary.stored_records, 1);
    assert_eq!(summary.oldest_seq, 1);

    let done = store.complete(
        "toolu_abc123",
        ToolCallOutcome::from_client(
            "Script completed\nWall time 0.1 seconds\nOutput:\nsrc\n",
            false,
        ),
        1_250,
    );
    assert!(done);
    assert_eq!(store.pending_count(), 0);
    let detail = store.detail("call_abc123").expect("detail");
    assert_eq!(detail.record.status, ToolCallStatus::Ok);
    assert_eq!(detail.record.duration_ms, Some(250));
    assert_eq!(detail.record.turn_index, 3);
    assert!(detail.record.output_bytes > 0);
    assert!(
        detail
            .record
            .output_preview
            .starts_with("Script completed Wall time")
    );
    assert!(matches!(
        detail.output_blocks.first(),
        Some(ToolOutputBlock::Text { .. })
    ));
}

#[test]
fn script_failures_without_error_flag_are_still_errors() {
    let outcome = ToolCallOutcome::from_client(
        "Script failed\nWall time 0.0 seconds\nOutput:\n\nScript error:\nSyntaxError: Unexpected identifier",
        false,
    );
    assert_eq!(outcome.status, ToolCallStatus::Error);
    assert_eq!(outcome.error_kind, Some(ToolCallErrorKind::ScriptException));

    let plain = ToolCallOutcome::from_client("permission denied", true);
    assert_eq!(plain.error_kind, Some(ToolCallErrorKind::ToolError));

    let mut store = ToolCallStore::new(ToolCallLimits::default());
    store.begin(&ctx(), 0, start("call_eval", "{}"), 1);
    let traceback = ToolCallOutcome::from_client(
        "Traceback (most recent call last):\n  File \"<eval>\", line 1\nKeyError: 'x'",
        true,
    );
    assert_eq!(traceback.error_kind, Some(ToolCallErrorKind::ToolError));
    let _ = store.complete("call_eval", traceback, 2);
    assert_eq!(
        store.detail("call_eval").and_then(|d| d.record.error_kind),
        Some(ToolCallErrorKind::ScriptException),
        "orchestrator errors that look like exceptions are script exceptions"
    );
}

#[test]
fn ring_buffer_evicts_oldest_by_count_and_bytes_and_drops_their_index() {
    let mut store = ToolCallStore::new(ToolCallLimits {
        max_records: 3,
        max_field_bytes: 1_024,
        max_total_bytes: 1 << 20,
    });
    for i in 0..5 {
        store.begin(&ctx(), 0, start(&format!("call_{i}"), "x"), 1);
    }
    let summary = store.summary();
    assert_eq!(summary.stored_records, 3);
    assert_eq!(summary.total_evicted, 2);
    assert_eq!(summary.oldest_seq, 3);
    assert!(store.detail("call_0").is_none());
    assert!(store.detail("call_4").is_some());
    assert_eq!(store.pending_count(), 3);

    let mut by_bytes = ToolCallStore::new(ToolCallLimits {
        max_records: 100,
        max_field_bytes: 4_096,
        max_total_bytes: 3 * (RECORD_OVERHEAD_BYTES + 4_200),
    });
    let big = "y".repeat(4_000);
    for i in 0..6 {
        by_bytes.begin(&ctx(), 0, start(&format!("call_b{i}"), &big), 1);
    }
    assert!(by_bytes.summary().stored_bytes <= 3 * (RECORD_OVERHEAD_BYTES + 4_200));
    assert!(by_bytes.summary().total_evicted >= 3);
}

#[test]
fn image_previews_keep_only_small_safe_raster_payloads() {
    let png = "iVBORw0KGgoAAAANSUhEUg==";
    assert_eq!(
        previewable_image_data("image/png", png, 1024).as_deref(),
        Some(png)
    );
    assert_eq!(
        previewable_image_data(" IMAGE/JPEG ", png, 1024).as_deref(),
        Some(png)
    );
    assert!(previewable_image_data("image/svg+xml", png, 1024).is_none());
    assert!(previewable_image_data("image/png", png, 4).is_none());
    assert!(previewable_image_data("image/png", "", 1024).is_none());
    assert!(previewable_image_data("image/png", "abc\"><script>", 1024).is_none());
    let probed = ToolOutputImage::probe("image/png", png);
    assert_eq!(probed.data.as_deref(), Some(png));
}

#[test]
fn peer_supplied_labels_are_capped_and_charged_to_the_budget() {
    let huge = "n".repeat(1024 * 1024);
    let mut store = ToolCallStore::new(ToolCallLimits {
        max_records: 100,
        max_field_bytes: 1_024,
        max_total_bytes: 64 * 1024,
    });
    let mut ctx = ctx();
    ctx.model_id = format!("model-{huge}");
    let mut call = start(&format!("call_{huge}"), "{}");
    call.wire_tool_name = format!("mcp_lg_{huge}");
    call.client_tool_name = Some(format!("é{huge}"));
    store.begin(&ctx, 0, call, 1_000);
    let image = ToolOutputImage::probe(&format!("image/{huge}"), "");

    let listed = store.list(None);
    let record = listed.records.first().expect("recorded");
    for label in [
        record.call_id.as_str(),
        record.model_id.as_str(),
        record.wire_tool_name.as_str(),
        record.client_tool_name.as_deref().unwrap_or_default(),
        image.mime_type.as_str(),
    ] {
        assert!(
            label.len() <= MAX_LABEL_BYTES,
            "label kept {} bytes",
            label.len()
        );
        assert!(label.ends_with('…'));
    }
    let stored = listed.summary.stored_bytes;
    assert!(
        stored > RECORD_OVERHEAD_BYTES + 4 * MAX_LABEL_BYTES - 64,
        "labels count toward the budget"
    );
    assert!(stored < RECORD_OVERHEAD_BYTES + 8 * MAX_LABEL_BYTES);

    // The full id still finds the call, and every stored label stays bounded.
    assert_eq!(store.is_pending(&format!("call_{huge}")), Some(true));
    assert!(store.complete(
        &format!("call_{huge}"),
        ToolCallOutcome::local("ok".to_owned(), ToolCallStatus::Ok, None),
        1_200,
    ));
    assert_eq!(store.summary().stored_records, 1);
    assert!(!store.summary().store_id.is_empty());
    assert_ne!(
        store.summary().store_id,
        ToolCallStore::new(ToolCallLimits::default())
            .summary()
            .store_id,
        "each buffer gets its own identity"
    );
}

#[test]
fn oversized_fields_are_clipped_and_flagged() {
    let mut store = ToolCallStore::new(ToolCallLimits {
        max_records: 10,
        max_field_bytes: 2_048,
        max_total_bytes: 1 << 20,
    });
    let huge = (0..2_000)
        .map(|i| format!("line {i}\n"))
        .collect::<String>();
    store.begin(&ctx(), 0, start("call_big", &huge), 1);
    let _ = store.complete("call_big", ToolCallOutcome::from_client(&huge, false), 2);
    let detail = store.detail("call_big").expect("detail");
    assert!(detail.input_truncated && detail.output_truncated);
    assert!(detail.wire_arguments.len() <= 2_048 + 256);
    assert_eq!(detail.record.input_bytes, huge.len());
    assert_eq!(detail.record.output_bytes, huge.len());
}

#[test]
fn incremental_listing_returns_only_changes_after_since() {
    let mut store = ToolCallStore::new(ToolCallLimits::default());
    store.begin(&ctx(), 0, start("call_a", "1"), 1);
    store.begin(&ctx(), 1, start("call_b", "2"), 1);
    let first = store.list(None);
    assert_eq!(first.records.len(), 2);
    let since = first.summary.revision;
    let _ = store.complete("call_a", ToolCallOutcome::from_client("ok", false), 5);
    let delta = store.list(Some(since));
    assert_eq!(delta.records.len(), 1);
    assert_eq!(
        delta.records.first().map(|r| r.call_id.as_str()),
        Some("call_a")
    );
    assert!(store.list(Some(delta.summary.revision)).records.is_empty());
}

#[test]
fn trailing_results_complete_pending_calls_with_their_images() {
    let png = {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend_from_slice(&1440u32.to_be_bytes());
        bytes.extend_from_slice(&900u32.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        encode_base64(&bytes)
    };
    let messages = vec![
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::ToolCall {
                call_id: "call_shot".to_owned(),
                name: "screenshot".to_owned(),
                arguments: "{}".to_owned(),
                is_custom: false,
            }],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![
                CanonicalPart::ToolResult {
                    call_id: "call_shot".to_owned(),
                    output: "\u{1b}[32msaved\u{1b}[0m".to_owned(),
                    is_error: false,
                },
                CanonicalPart::ImageBase64 {
                    media_type: "image/png".to_owned(),
                    data: png,
                },
                CanonicalPart::Text("thanks".to_owned()),
            ],
        },
    ];
    let mut store = ToolCallStore::new(ToolCallLimits::default());
    let mut s = start("call_shot", "{}");
    s.is_orchestrator = false;
    store.begin(&ctx(), 0, s, 10);
    assert_eq!(store.complete_from_messages(&messages, 20), 1);
    let detail = store.detail("call_shot").expect("detail");
    assert!(
        detail.record.output_sanitized,
        "ANSI colour codes are scrubbed"
    );
    let image = detail
        .output_blocks
        .iter()
        .find_map(|b| match b {
            ToolOutputBlock::Image { width, height, .. } => Some((*width, *height)),
            ToolOutputBlock::Text { .. } => None,
        })
        .expect("image block");
    assert_eq!(image, (Some(1440), Some(900)));
}

#[test]
fn abandon_and_sweep_resolve_calls_that_never_return() {
    let mut store = ToolCallStore::new(ToolCallLimits::default());
    store.begin(&ctx(), 0, start("call_lost", "1"), 0);
    store.begin(
        &ctx(),
        1,
        start("call_parked", "2"),
        PENDING_TOOL_CALL_TTL_MS,
    );
    store.abandon(&["call_parked".to_owned()]);
    assert_eq!(
        store.detail("call_parked").map(|d| d.record.status),
        Some(ToolCallStatus::Abandoned)
    );
    store.sweep_stale(PENDING_TOOL_CALL_TTL_MS + 1);
    assert_eq!(
        store.detail("call_lost").map(|d| d.record.status),
        Some(ToolCallStatus::Abandoned)
    );
    assert_eq!(store.pending_count(), 0);
}

#[test]
fn detects_patch_repairs_and_script_languages() {
    assert!(patch_was_repaired(
        "apply_patch",
        r#"{"patch":"```diff\n*** Update File: a\n@@\n-a\n+b\n```"}"#,
        "*** Begin Patch\n*** Update File: a\n@@\n-a\n+b\n*** End Patch",
    ));
    assert!(!patch_was_repaired(
        "apply_patch",
        r#"{"patch":"*** Begin Patch\n*** End Patch"}"#,
        "*** Begin Patch\n*** End Patch",
    ));
    assert!(!patch_was_repaired("exec", "a", "b"));
    assert_eq!(script_language(true, "await x"), Some("js".to_owned()));
    assert_eq!(
        script_language(false, r#"{"language":"python","code":"print(1)"}"#),
        Some("py".to_owned())
    );
    assert_eq!(
        script_language(false, r#"{"code":"1"}"#),
        Some("js".to_owned())
    );
    assert_eq!(script_language(false, r#"{"cmd":"ls"}"#), None);
}

#[test]
fn probes_gif_jpeg_and_webp_headers() {
    let gif = encode_base64(b"GIF89a\x40\x01\xf0\x00");
    assert_eq!(image_dimensions(&gif), Some((320, 240)));

    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
    jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20]);
    assert_eq!(image_dimensions(&encode_base64(&jpeg)), Some((800, 600)));

    let mut webp = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
    webp.extend_from_slice(&[0; 8]);
    webp.extend_from_slice(&[0x7F, 0x02, 0x00, 0xDF, 0x01, 0x00]);
    assert_eq!(image_dimensions(&encode_base64(&webp)), Some((640, 480)));

    assert_eq!(image_dimensions("bm90IGFuIGltYWdl"), None);
}

#[test]
fn preview_collapses_whitespace_and_bounds_length() {
    assert_eq!(preview("  a\n\n  b\tc  "), "a b c");
    let long = "x".repeat(PREVIEW_CHARS + 50);
    assert_eq!(preview(&long).chars().count(), PREVIEW_CHARS + 1);
}

#[test]
fn record_forwarded_output_retains_post_spill_text_and_tracks_bytes() {
    let mut store = ToolCallStore::new(ToolCallLimits::default());
    store.begin(&ctx(), 0, start("call_spill_1", r#"{"path":"big.rs"}"#), 10);
    let raw = "line\n".repeat(4_000);
    let messages = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::ToolResult {
            call_id: "toolu_spill_1".to_owned(),
            output: raw.clone(),
            is_error: false,
        }],
    }];
    assert_eq!(store.complete_from_messages(&messages, 25), 1);
    let before_bytes = store.summary().stored_bytes;

    let forwarded = "line\n... [Gateway truncated tool_result:Read] ...\nline\n";
    assert!(store.record_forwarded_output("call_spill_1", Some(forwarded), true));
    let detail = store.detail("call_spill_1").expect("detail");
    assert!(detail.record.output_spilled);
    assert_eq!(detail.forwarded_output.as_deref(), Some(forwarded));
    assert_eq!(detail.forwarded_output_bytes, Some(forwarded.len()));
    assert!(!detail.forwarded_output_truncated);
    assert_eq!(store.summary().stored_bytes, before_bytes + forwarded.len());
    // Idempotent repeat does not bump revision or double-charge bytes.
    let rev = store.summary().revision;
    assert!(!store.record_forwarded_output("call_spill_1", Some(forwarded), true));
    assert_eq!(store.summary().revision, rev);
}
