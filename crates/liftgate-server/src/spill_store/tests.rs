use super::*;

#[test]
fn deduplicates_content_addressed_spills_and_prunes_oldest_entries() {
    let dir = std::env::temp_dir().join(format!("liftgate-spill-test-{}", Uuid::new_v4()));
    let store = SpillStore::with_limits(&dir, 3, 20_000);

    let p1 = store.try_spill("tool output", "alpha payload").unwrap();
    let p1_dup = store.try_spill("tool output", "alpha payload").unwrap();
    assert_eq!(p1, p1_dup);
    assert!(p1.ends_with(".txt"));
    assert!(!p1.contains('\\'));
    assert_eq!(fs::read_to_string(&p1).unwrap(), "alpha payload");

    let json_path = store
        .try_spill("client tools catalog", r#"[{"name":"Bash"}]"#)
        .unwrap();
    assert!(json_path.ends_with(".json"));

    let _ = store.try_spill("input text", &"b".repeat(4_000)).unwrap();
    let newest = store.try_spill("input text", &"c".repeat(4_000)).unwrap();

    let remaining: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
    assert!(
        remaining.len() <= 3,
        "expected bounded retention <= 3 files, got {}",
        remaining.len()
    );
    assert_eq!(fs::read_to_string(&newest).unwrap(), "c".repeat(4_000));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_slice_supports_txt_and_json_spills_queries_byte_caps_and_rejects_traversal() {
    let dir = std::env::temp_dir().join(format!("liftgate-spill-slice-{}", Uuid::new_v4()));
    let store = SpillStore::new(&dir);

    let lines_content = (1..=300)
        .map(|i| format!("row_{i:03}: exact source line content for verification"))
        .collect::<Vec<_>>()
        .join("\n");
    let txt_path = store
        .try_spill("tool_result:exec_command", &lines_content)
        .unwrap();
    let slice = store.read_slice(&txt_path, 140, 0, 5, None).unwrap();
    assert!(slice.contains("lines 140..=144 of 300"));
    assert!(slice.contains("L140: row_140:"));
    assert!(slice.contains("L144: row_144:"));
    assert!(!slice.contains("L145:"));

    let filtered = store
        .read_slice(&txt_path, 1, 0, 20, Some("row_255"))
        .unwrap();
    assert!(filtered.contains("showing 1 of 1 matches for `row_255`"));
    assert!(filtered.contains("L255: row_255:"));

    // `.json` spill files (including minified >22KB single-line JSON) support full `byte_offset`
    // continuation AND match-centered `query` windows while staying strictly < 10KB per slice!
    let minified_json = format!(
        r#"{{"prefix":"{}","needle_key":"TAIL_SECRET_42","suffix":"{}"}}"#,
        "x".repeat(14_000),
        "y".repeat(9_000)
    );
    let json_path = store
        .try_spill("client tools catalog", &minified_json)
        .unwrap();
    assert!(json_path.ends_with(".json"));
    let json_slice_1 = store.read_slice(&json_path, 1, 0, 50, None).unwrap();
    assert!(
        json_slice_1.len() < 10_000,
        "single overlong JSON line must stay strictly below agy acp 10KB truncation cliff"
    );
    assert!(json_slice_1.contains("continues at byte_offset="));
    let next_off_1: usize = json_slice_1
        .split("byte_offset=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("must emit parseable byte_offset");
    let json_slice_2 = store
        .read_slice(&json_path, 1, next_off_1, 50, None)
        .unwrap();
    assert!(json_slice_2.len() < 10_000);
    assert!(
        json_slice_2.contains("TAIL_SECRET_42"),
        "byte_offset continuation must recover middle/tail of overlong JSON line:\n{json_slice_2}"
    );

    let query_overlong = store
        .read_slice(&json_path, 1, 0, 10, Some("TAIL_SECRET_42"))
        .unwrap();
    assert!(query_overlong.len() < 10_000);
    assert!(
        query_overlong.contains("TAIL_SECRET_42"),
        "query on overlong line must center window around the matching region:\n{query_overlong}"
    );

    // Non-ASCII Unicode case-insensitive search (`привет` matching `ПРИВЕТ` at byte >14,000)
    // must also center the snippet around the actual match offset rather than byte 0!
    let unicode_overlong = format!(
        r#"{{"pad":"{}","greeting":"ПРИВЕТ_МИР_77","tail":"{}"}}"#,
        "a".repeat(150_000),
        "b".repeat(4_000)
    );
    let unicode_path = store
        .try_spill("client tools catalog", &unicode_overlong)
        .unwrap();
    let unicode_query = store
        .read_slice(&unicode_path, 1, 0, 5, Some("привет_мир_77"))
        .unwrap();
    assert!(unicode_query.len() < 10_000);
    assert!(
        unicode_query.contains("ПРИВЕТ_МИР_77"),
        "Unicode case-insensitive query must preserve exact match offset on overlong lines:\n{unicode_query}"
    );

    // Multi-line byte cap emits exact next `start_line` continuation hint
    let wide_lines = (1..=150)
        .map(|i| format!("L_{i:03}_{}", "a".repeat(120)))
        .collect::<Vec<_>>()
        .join("\n");
    let wide_path = store.try_spill("tool output", &wide_lines).unwrap();
    let capped = store.read_slice(&wide_path, 1, 0, 200, None).unwrap();
    assert!(capped.len() < 10_000);
    assert!(capped.contains("call mcp_lg_read_context_spill with start_line="));

    // Spill files larger than 16 MiB (with multi-byte UTF-8 crossing the 16 MiB mark) stream cleanly!
    let utf8_line = format!("日志条目-αβγδε-{}\n", "z".repeat(960));
    let line_count = (17 * 1024 * 1024) / utf8_line.len() + 25;
    let mut huge_payload = String::with_capacity(line_count * utf8_line.len() + 128);
    for idx in 1..line_count {
        huge_payload.push_str(&utf8_line);
        if idx == line_count - 3 {
            huge_payload.push_str("BEYOND_16_MIB_MARKER_LINE: success\n");
        }
    }
    assert!(huge_payload.len() > 17 * 1024 * 1024);
    let huge_path = store.try_spill("tool output", &huge_payload).unwrap();
    let marker_line_no = line_count - 2;
    let beyond_slice = store
        .read_slice(&huge_path, marker_line_no, 0, 3, None)
        .unwrap();
    assert!(
        beyond_slice.contains("BEYOND_16_MIB_MARKER_LINE: success"),
        "must read lines past 16 MiB without prefix cutoff or UTF-8 split failure:\n{beyond_slice}"
    );
    let beyond_query = store
        .read_slice(&huge_path, 1, 0, 5, Some("BEYOND_16_MIB_MARKER_LINE"))
        .unwrap();
    assert!(beyond_query.contains("BEYOND_16_MIB_MARKER_LINE: success"));

    // Path traversal / non-spill extensions are rejected
    assert!(store.read_slice("../etc/passwd", 1, 0, 10, None).is_err());
    assert!(store.read_slice(".hidden.txt", 1, 0, 10, None).is_err());
    assert!(store.read_slice("payload.exe", 1, 0, 10, None).is_err());

    let _ = fs::remove_dir_all(&dir);
}
