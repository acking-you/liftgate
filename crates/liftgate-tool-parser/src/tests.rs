use super::*;

#[test]
fn parses_split_chunks_across_tag_boundaries() {
    let mut parser = IncrementalToolParser::new("9f4a", true);
    let full = "Checking files...\n<agy_tool_call_9f4a>\n{\"name\":\"Bash\",\"arguments\":{\"command\":\"cargo test\"}}\n</agy_tool_call_9f4a>Done";
    let mut items = Vec::new();

    let mut cursor = full;
    while !cursor.is_empty() {
        let step = cursor.len().min(3);
        let (head, tail) = cursor
            .split_at_checked(step)
            .expect("ASCII test string splits cleanly");
        parser.feed(head, &mut items);
        cursor = tail;
    }
    parser.finish(&mut items);

    let mut text = String::new();
    let mut starts = Vec::new();
    let mut calls = Vec::new();
    for item in items {
        match item {
            ParsedStreamItem::TextDelta(delta) => text.push_str(&delta),
            ParsedStreamItem::ToolCallStart { name, is_raw_input } => {
                starts.push((name, is_raw_input));
            }
            ParsedStreamItem::ToolCallDelta(delta) => {
                panic!("function arguments object should not stream raw deltas: {delta}");
            }
            ParsedStreamItem::ToolCall(call) => calls.push(call),
            ParsedStreamItem::ToolCallAborted { name } => {
                panic!("unexpected aborted tool call: {name}");
            }
        }
    }

    assert_eq!(text, "Checking files...\nDone");
    assert_eq!(starts, vec![("Bash".to_owned(), false)]);
    assert_eq!(
        calls,
        vec![ParsedToolCall {
            name: "Bash".to_owned(),
            arguments: "{\"command\":\"cargo test\"}".to_owned(),
            is_raw_input: false,
        }]
    );
}

#[test]
fn parses_open_tag_with_attributes_and_parallel_calls() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    let payload = "<agy_tool_call_abcd call_id=\"toolu_1\">{\"name\":\"Read\",\"arguments\":{\"file_path\":\"Cargo.toml\"}}</agy_tool_call_abcd>\n<agy_tool_call_abcd>{\"name\":\"Glob\",\"arguments\":{\"pattern\":\"**/*.rs\"}}</agy_tool_call_abcd>";
    let mut items = Vec::new();
    parser.feed(payload, &mut items);
    parser.finish(&mut items);

    let calls: Vec<ParsedToolCall> = items
        .into_iter()
        .filter_map(|it| match it {
            ParsedStreamItem::ToolCall(c) => Some(c),
            ParsedStreamItem::TextDelta(_)
            | ParsedStreamItem::ToolCallStart { .. }
            | ParsedStreamItem::ToolCallDelta(_)
            | ParsedStreamItem::ToolCallAborted { .. } => None,
        })
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls.first().map(|c| c.name.as_str()), Some("Read"));
    assert_eq!(calls.get(1).map(|c| c.name.as_str()), Some("Glob"));
}

#[test]
fn parses_custom_tool_raw_input_and_fenced_json() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    let payload = "<agy_tool_call_abcd>```json\n{\"name\":\"apply_patch\",\"input\":\"*** Begin Patch\\n*** End Patch\"}\n```</agy_tool_call_abcd>";
    let mut items = Vec::new();
    parser.feed(payload, &mut items);
    parser.finish(&mut items);

    assert_eq!(
        items,
        vec![ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "apply_patch".to_owned(),
            arguments: "*** Begin Patch\n*** End Patch".to_owned(),
            is_raw_input: true,
        })]
    );
}

#[test]
fn repairs_invalid_backslash_escapes_in_powershell_and_regex_args() {
    let mut parser = IncrementalToolParser::new("f032d02ecd5b", true);
    let payload = concat!(
        "我直接检索会话记录中的用户角色条目和 `bad` 关键字。\n",
        "<agy_tool_call_f032d02ecd5b>\n",
        r#"{"name": "exec_command", "arguments": {"cmd": "$f = \"$HOME\\.codex\\sessions\\rollout.jsonl\"; if ($c.text -notmatch '^# AGENTS\.md' -and $p -match '\users\demo\d+') { Write-Output \"ok\" }", "workdir": "D:\\rust_pro\\agy"}}"#,
        "\n</agy_tool_call_f032d02ecd5b>"
    );
    let mut items = Vec::new();
    parser.feed(payload, &mut items);
    parser.finish(&mut items);

    let mut text = String::new();
    let mut calls = Vec::new();
    for item in items {
        match item {
            ParsedStreamItem::TextDelta(d) => text.push_str(&d),
            ParsedStreamItem::ToolCall(c) => calls.push(c),
            ParsedStreamItem::ToolCallStart { .. }
            | ParsedStreamItem::ToolCallDelta(_)
            | ParsedStreamItem::ToolCallAborted { .. } => {}
        }
    }
    assert_eq!(
        text,
        "我直接检索会话记录中的用户角色条目和 `bad` 关键字。\n"
    );
    assert_eq!(calls.len(), 1);
    let call = calls.first().expect("parsed tool call");
    assert_eq!(call.name, "exec_command");
    assert!(!call.is_raw_input);

    let parsed_args: serde_json::Value =
        serde_json::from_str(&call.arguments).expect("repaired arguments must be valid JSON");
    let cmd = parsed_args["cmd"].as_str().expect("cmd string");
    assert!(cmd.contains(r"'^# AGENTS\.md'"));
    assert!(cmd.contains(r"\users\demo\d+"));
    assert_eq!(parsed_args["workdir"], r"D:\rust_pro\agy");
}

#[test]
fn repairs_raw_newlines_in_apply_patch_and_strips_inline_backtick_wrapper_across_chunks() {
    let mut parser = IncrementalToolParser::new("f032d02ecd5b", true);
    // Exact reproduction of rollout L219/L262: inline code spans before `。`, then an unclosed
    // backtick wrapping `<agy_tool_call_...>` AND a raw unescaped LF inside `"input"`.
    let payload = concat!(
        "我现在更新 `crates/liftgate-server/src/routes.rs` 和 `tests.rs`，加入测试。",
        "`<agy_tool_call_f032d02ecd5b>\n",
        "{\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n*** Update File: src/routes.rs\\n@@\\n+#[derive(Clone, Debug)]\n+pub struct AdminShutdownHandle {}\\n*** End Patch\"}\n",
        "</agy_tool_call_f032d02ecd5b>`"
    );

    let mut items = Vec::new();
    let mut cursor = payload;
    while !cursor.is_empty() {
        let mut step = cursor.len().min(4);
        while step < cursor.len() && !cursor.is_char_boundary(step) {
            step += 1;
        }
        let (head, tail) = cursor.split_at_checked(step).expect("valid char boundary");
        parser.feed(head, &mut items);
        cursor = tail;
    }
    parser.finish(&mut items);

    let mut text = String::new();
    let mut starts = Vec::new();
    let mut streamed_input = String::new();
    let mut delta_count = 0usize;
    let mut calls = Vec::new();
    for item in items {
        match item {
            ParsedStreamItem::TextDelta(d) => text.push_str(&d),
            ParsedStreamItem::ToolCallStart { name, is_raw_input } => {
                starts.push((name, is_raw_input));
            }
            ParsedStreamItem::ToolCallDelta(d) => {
                delta_count += 1;
                streamed_input.push_str(&d);
            }
            ParsedStreamItem::ToolCall(c) => calls.push(c),
            ParsedStreamItem::ToolCallAborted { name } => {
                panic!("unexpected aborted tool call: {name}");
            }
        }
    }
    assert_eq!(
        text,
        "我现在更新 `crates/liftgate-server/src/routes.rs` 和 `tests.rs`，加入测试。"
    );
    assert_eq!(starts, vec![("apply_patch".to_owned(), true)]);
    assert!(
        delta_count > 5,
        "expected incremental streaming deltas across 4-byte chunks, got {delta_count}"
    );
    let expected_patch = "*** Begin Patch\n*** Update File: src/routes.rs\n@@\n+#[derive(Clone, Debug)]\n+pub struct AdminShutdownHandle {}\n*** End Patch";
    assert_eq!(streamed_input, expected_patch);
    assert_eq!(
        calls,
        vec![ParsedToolCall {
            name: "apply_patch".to_owned(),
            arguments: expected_patch.to_owned(),
            is_raw_input: true,
        }]
    );
}

#[test]
fn preserves_closing_backtick_before_tag_and_strips_fenced_xml_wrapper() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    let payload = "Updated `routes.rs`\n```xml\n<agy_tool_call_abcd>\n{\"name\":\"Read\",\"arguments\":{\"file_path\":\"routes.rs\",}}\n</agy_tool_call_abcd>\n```";
    let mut items = Vec::new();
    parser.feed(payload, &mut items);
    parser.finish(&mut items);

    let mut text = String::new();
    let mut calls = Vec::new();
    for item in items {
        match item {
            ParsedStreamItem::TextDelta(d) => text.push_str(&d),
            ParsedStreamItem::ToolCall(c) => calls.push(c),
            ParsedStreamItem::ToolCallStart { .. }
            | ParsedStreamItem::ToolCallDelta(_)
            | ParsedStreamItem::ToolCallAborted { .. } => {}
        }
    }
    assert_eq!(text, "Updated `routes.rs`\n");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "Read");
    assert_eq!(calls[0].arguments, "{\"file_path\":\"routes.rs\"}");
}

#[test]
fn salvages_apply_patch_with_unescaped_inner_quotes() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    let payload = "<agy_tool_call_abcd>\n{\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n*** Update File: src/lib.rs\\n@@\\n+pub const HEADER: &str = \"x-token\";\\n*** End Patch\"}\n</agy_tool_call_abcd>";
    let mut items = Vec::new();
    parser.feed(payload, &mut items);
    parser.finish(&mut items);

    assert_eq!(
        items,
        vec![ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "apply_patch".to_owned(),
            arguments: "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n+pub const HEADER: &str = \"x-token\";\n*** End Patch".to_owned(),
            is_raw_input: true,
        })]
    );
}

#[test]
fn streams_quoted_input_surrogate_pairs_escapes_and_extra_fields_across_tiny_chunks() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    // Exercises: escaped quotes `\"`, invalid escape `\users`, UTF-16 surrogate pair `\uD83D\uDE00` (😀),
    // unescaped inner quotes (exercising salvage flush of remainder), and trailing JSON field `"extra": 1`
    // in strict mode.
    let strict_payload = "<agy_tool_call_abcd>{\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n+let icon = \\\"\\uD83D\\uDE00\\\";\\n+let p = \\users\\demo;\\n*** End Patch\", \"extra\": 1}</agy_tool_call_abcd>";
    let mut items = Vec::new();
    let mut cursor = strict_payload;
    while !cursor.is_empty() {
        let mut step = 1;
        while step < cursor.len() && !cursor.is_char_boundary(step) {
            step += 1;
        }
        let (head, tail) = cursor.split_at_checked(step).expect("char boundary");
        parser.feed(head, &mut items);
        cursor = tail;
    }
    parser.finish(&mut items);

    let mut streamed = String::new();
    let mut saw_start = false;
    let mut final_call = None;
    for item in items {
        match item {
            ParsedStreamItem::TextDelta(t) => panic!("unexpected text delta: {t}"),
            ParsedStreamItem::ToolCallStart { name, is_raw_input } => {
                assert_eq!(name, "apply_patch");
                assert!(is_raw_input);
                assert!(streamed.is_empty(), "ToolCallStart must precede deltas");
                saw_start = true;
            }
            ParsedStreamItem::ToolCallDelta(d) => {
                assert!(saw_start);
                streamed.push_str(&d);
            }
            ParsedStreamItem::ToolCall(c) => {
                final_call = Some(c);
            }
            ParsedStreamItem::ToolCallAborted { name } => {
                panic!("unexpected abort: {name}");
            }
        }
    }
    let call = final_call.expect("completed tool call");
    assert_eq!(
        call.arguments,
        "*** Begin Patch\n+let icon = \"😀\";\n+let p = \\users\\demo;\n*** End Patch"
    );
    assert_eq!(streamed, call.arguments);

    // Also verify unescaped inner quotes with surrogate pairs across 2-byte chunks
    let mut parser2 = IncrementalToolParser::new("abcd", true);
    let salvaged_payload = "<agy_tool_call_abcd>{\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n+const EMOJI: &str = \\uD83D\\uDE00 \"raw\";\\n*** End Patch\"}</agy_tool_call_abcd>";
    let mut items2 = Vec::new();
    let mut cursor2 = salvaged_payload;
    while !cursor2.is_empty() {
        let mut step = cursor2.len().min(2);
        while step < cursor2.len() && !cursor2.is_char_boundary(step) {
            step += 1;
        }
        let (head, tail) = cursor2.split_at_checked(step).expect("char boundary");
        parser2.feed(head, &mut items2);
        cursor2 = tail;
    }
    parser2.finish(&mut items2);

    let mut streamed2 = String::new();
    let mut call2 = None;
    for item in items2 {
        match item {
            ParsedStreamItem::ToolCallStart { name, is_raw_input } => {
                assert_eq!(name, "apply_patch");
                assert!(is_raw_input);
            }
            ParsedStreamItem::ToolCallDelta(d) => streamed2.push_str(&d),
            ParsedStreamItem::ToolCall(c) => call2 = Some(c),
            ParsedStreamItem::TextDelta(t) => panic!("unexpected text: {t}"),
            ParsedStreamItem::ToolCallAborted { name } => panic!("unexpected abort: {name}"),
        }
    }
    let call2 = call2.expect("salvaged tool call");
    assert_eq!(
        call2.arguments,
        "*** Begin Patch\n+const EMOJI: &str = 😀 \"raw\";\n*** End Patch"
    );
    assert_eq!(streamed2, call2.arguments);
}

#[test]
fn streams_bare_patch_and_exec_bodies_and_aborts_truncated_calls() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    let bare_patch = "<agy_tool_call_abcd>\n```diff\n*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n*** End Patch\n```\n</agy_tool_call_abcd>";
    let mut items = Vec::new();
    let mut cursor = bare_patch;
    while !cursor.is_empty() {
        let step = cursor.len().min(5);
        let (head, tail) = cursor.split_at_checked(step).expect("ASCII");
        parser.feed(head, &mut items);
        cursor = tail;
    }
    parser.finish(&mut items);

    let mut streamed = String::new();
    let mut call = None;
    for item in items {
        match item {
            ParsedStreamItem::ToolCallStart { name, is_raw_input } => {
                assert_eq!(name, "apply_patch");
                assert!(is_raw_input);
            }
            ParsedStreamItem::ToolCallDelta(d) => streamed.push_str(&d),
            ParsedStreamItem::ToolCall(c) => call = Some(c),
            ParsedStreamItem::TextDelta(t) => panic!("unexpected text: {t}"),
            ParsedStreamItem::ToolCallAborted { name } => panic!("unexpected abort: {name}"),
        }
    }
    let call = call.expect("bare patch call");
    assert_eq!(streamed, call.arguments);
    assert_eq!(
        call.arguments,
        "*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n*** End Patch"
    );

    // Truncated in-progress call at EOF emits ToolCallAborted instead of leaking raw XML into assistant text
    let mut trunc_parser = IncrementalToolParser::new("abcd", true);
    let mut trunc_items = Vec::new();
    trunc_parser.feed(
        "Intro\n<agy_tool_call_abcd>{\"name\": \"apply_patch\", \"input\": \"*** Begin Patch\\n+half",
        &mut trunc_items,
    );
    trunc_parser.finish(&mut trunc_items);
    assert_eq!(
        trunc_items,
        vec![
            ParsedStreamItem::TextDelta("Intro\n".to_owned()),
            ParsedStreamItem::ToolCallStart {
                name: "apply_patch".to_owned(),
                is_raw_input: true,
            },
            ParsedStreamItem::ToolCallDelta("*** Begin Patch\n+half".to_owned()),
            ParsedStreamItem::ToolCallAborted {
                name: "apply_patch".to_owned(),
            },
        ]
    );
}

#[test]
fn parses_codex_code_mode_exec_envelopes_and_raw_js_fallback() {
    // 1. Standard JSON envelope with pragma, regexes, template literals, and arrow comparisons
    let mut p1 = IncrementalToolParser::new("9c2e", true);
    let js_src = "// @exec: {\"yield_time_ms\": 5000}\nconst [a, b] = await Promise.all([\n  tools.exec_command({ cmd: \"rg --files crates\" }),\n  tools.exec_command({ cmd: \"git status --short\" }),\n]);\nconst lines = String(a.output ?? \"\").split(/\\r?\\n/).filter((x) => x.length <= 80);\nstore(\"files\", lines);\ntext(`found ${lines.length} files`);";
    let env1 = format!(
        "<agy_tool_call_9c2e>\n{}\n</agy_tool_call_9c2e>",
        serde_json::json!({ "name": "exec", "input": js_src })
    );
    let mut out1 = Vec::new();
    p1.feed(&env1, &mut out1);
    p1.finish(&mut out1);
    assert_eq!(
        out1,
        vec![ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "exec".to_owned(),
            arguments: js_src.to_owned(),
            is_raw_input: true,
        })]
    );

    // 2. Salvages `exec` envelope with unescaped inner quotes + raw newlines
    let mut p2 = IncrementalToolParser::new("9c2e", true);
    let env2 = "<agy_tool_call_9c2e>\n{\"name\": \"exec\", \"input\": \"const r = await tools.exec_command({ cmd: \"cargo --version\" });\ntext(r.output);\"}\n</agy_tool_call_9c2e>";
    let mut out2 = Vec::new();
    p2.feed(env2, &mut out2);
    p2.finish(&mut out2);
    assert_eq!(
        out2,
        vec![ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "exec".to_owned(),
            arguments:
                "const r = await tools.exec_command({ cmd: \"cargo --version\" });\ntext(r.output);"
                    .to_owned(),
            is_raw_input: true,
        })]
    );

    // 3. Salvages bare JavaScript source inside `<agy_tool_call_...>` if model took `exec`
    //    `"Accepts raw JavaScript source text, not JSON"` literally
    let mut p3 = IncrementalToolParser::new("9c2e", true);
    let env3 = "<agy_tool_call_9c2e>\n// @exec: {\"yield_time_ms\": 10000}\nconst res = await tools.exec_command({ cmd: \"cargo test\" });\ntext(res.output);\n</agy_tool_call_9c2e>";
    let mut out3 = Vec::new();
    p3.feed(env3, &mut out3);
    p3.finish(&mut out3);
    assert_eq!(
        out3,
        vec![ParsedStreamItem::ToolCall(ParsedToolCall {
            name: "exec".to_owned(),
            arguments: "// @exec: {\"yield_time_ms\": 10000}\nconst res = await tools.exec_command({ cmd: \"cargo test\" });\ntext(res.output);".to_owned(),
            is_raw_input: true,
        })]
    );
}

#[test]
fn salvages_claude_code_mode_repl_with_unescaped_quotes_and_bun_shell() {
    let mut parser = IncrementalToolParser::new("abcd", true);
    let payload = "<agy_tool_call_abcd>\n{\"name\": \"REPL\", \"arguments\": {\"code\": \"const out = await $`rg \"SessionPool\" crates/ -l`.text();\nconsole.log(out);\"}}\n</agy_tool_call_abcd>";
    let mut items = Vec::new();
    parser.feed(payload, &mut items);
    parser.finish(&mut items);

    assert_eq!(items.len(), 1);
    let Some(ParsedStreamItem::ToolCall(call)) = items.first() else {
        panic!("expected tool call");
    };
    assert_eq!(call.name, "REPL");
    assert!(!call.is_raw_input);
    let parsed: serde_json::Value =
        serde_json::from_str(&call.arguments).expect("valid REPL JSON arguments");
    assert_eq!(
        parsed["code"],
        "const out = await $`rg \"SessionPool\" crates/ -l`.text();\nconsole.log(out);"
    );
}

#[test]
fn lone_utf16_surrogate_in_quoted_input_falls_back_to_lenient_salvage_matching_deltas() {
    let mut parser = IncrementalToolParser::new("cafe", true);
    let raw = "<agy_tool_call_cafe>{\"name\":\"apply_patch\",\"input\":\"*** Begin Patch\\n+bad \\uD800 mid \\uDC00 end\\n*** End Patch\"}</agy_tool_call_cafe>";
    let mut items = Vec::new();
    for chunk in raw.as_bytes().chunks(3) {
        let s = core::str::from_utf8(chunk).expect("ascii chunks");
        parser.feed(s, &mut items);
    }
    parser.finish(&mut items);

    let mut streamed = String::new();
    let mut final_call = None;
    for item in items {
        match item {
            ParsedStreamItem::ToolCallDelta(d) => streamed.push_str(&d),
            ParsedStreamItem::ToolCall(c) => final_call = Some(c),
            ParsedStreamItem::ToolCallStart { .. }
            | ParsedStreamItem::TextDelta(_)
            | ParsedStreamItem::ToolCallAborted { .. } => {}
        }
    }
    let call = final_call.expect("salvaged tool call");
    assert_eq!(call.name, "apply_patch");
    assert!(call.is_raw_input);
    assert_eq!(
        call.arguments,
        "*** Begin Patch\n+bad \\uD800 mid \\uDC00 end\n*** End Patch"
    );
    assert_eq!(streamed, call.arguments);
}

#[test]
fn apply_patch_accepts_bare_multiline_header_prefix_and_json_object_wrappers() {
    let expected_patch = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-old(\"hi\")\n+new(\"hi\")\n*** End Patch";

    let cases = [
        format!("<agy_tool_call_cafe>\n{expected_patch}\n</agy_tool_call_cafe>"),
        format!("<agy_tool_call_cafe>apply_patch\n{expected_patch}</agy_tool_call_cafe>"),
        format!(
            "<agy_tool_call_cafe>{{\"name\": \"apply_patch\"}}\n```diff\r\n{}\r\n```</agy_tool_call_cafe>",
            expected_patch.replace('\n', "\r\n")
        ),
        "<agy_tool_call_cafe>{\"name\":\"apply_patch\",\"arguments\":{\"patch\":\"*** Begin Patch\\n*** Update File: src/lib.rs\\n@@\\n-old(\\\"hi\\\")\\n+new(\\\"hi\\\")\\n*** End Patch\"}}</agy_tool_call_cafe>".to_owned(),
    ];

    for (idx, raw) in cases.iter().enumerate() {
        let mut parser = IncrementalToolParser::new("cafe", true);
        let mut items = Vec::new();
        for chunk in raw.as_bytes().chunks(5) {
            let s = core::str::from_utf8(chunk).expect("ascii chunks");
            parser.feed(s, &mut items);
        }
        parser.finish(&mut items);

        let mut streamed = String::new();
        let mut final_call = None;
        for item in items {
            match item {
                ParsedStreamItem::ToolCallDelta(d) => streamed.push_str(&d),
                ParsedStreamItem::ToolCall(c) => final_call = Some(c),
                ParsedStreamItem::ToolCallStart { .. }
                | ParsedStreamItem::TextDelta(_)
                | ParsedStreamItem::ToolCallAborted { .. } => {}
            }
        }
        let call = final_call.unwrap_or_else(|| panic!("case {idx} failed to parse"));
        assert_eq!(call.name, "apply_patch", "case {idx}");
        assert!(call.is_raw_input, "case {idx}");
        assert_eq!(call.arguments, expected_patch, "case {idx}");
        if !streamed.is_empty() {
            assert_eq!(
                streamed, expected_patch,
                "case {idx} streamed delta mismatch"
            );
        }
    }
}

#[test]
fn normalize_and_validate_apply_patch_coalesces_duplicates_repairs_blank_lines_and_converts_unified_diff()
 {
    let dup_and_blank = "*** Update File: src/router.rs\n@@ -40,2 +40,2 @@\n-let tail = 1;\n+let tail = 2;\n*** End of File\n*** Update File: src/router.rs\n@@ -10,4 +10,4 @@ fn earlier()\n-let a = 1;\n+let a = 2;\n\n let keep = true;";
    let repaired = normalize_apply_patch_text(dup_and_blank);
    assert_eq!(
        repaired,
        "*** Begin Patch\n*** Update File: src/router.rs\n@@ fn earlier()\n-let a = 1;\n+let a = 2;\n \n let keep = true;\n@@\n-let tail = 1;\n+let tail = 2;\n*** End of File\n*** End Patch"
    );
    assert!(validate_apply_patch_preflight(&repaired).is_ok());

    let unified = "diff --git a/src/lib.rs b/src/lib.rs\nindex 111..222 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,4 +10,4 @@ pub fn run() {\n let x = 1;\n--- legacy comment\n-let y = 2;\n+let y = 3;\n";
    let v4a = normalize_apply_patch_text(unified);
    assert_eq!(
        v4a,
        "*** Begin Patch\n*** Update File: src/lib.rs\n@@ pub fn run() {\n let x = 1;\n--- legacy comment\n-let y = 2;\n+let y = 3;\n*** End Patch"
    );
    assert!(validate_apply_patch_preflight(&v4a).is_ok());

    let bad_ctx = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\nlet missing_prefix = 1;\n-old\n+new\n*** End Patch";
    let err = validate_apply_patch_preflight(bad_ctx)
        .expect_err("missing context prefix must fail preflight");
    assert!(
        matches!(
            &err,
            ApplyPatchPreflightError::InvalidUpdateHunkLine { line_no: 4, .. }
        ),
        "got err: {err:?}"
    );
    assert!(err.to_string().contains("line 4"), "got err: {err}");

    let bad_eof_mid = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-a\n+b\n*** End of File\n@@\n-c\n+d\n*** End Patch";
    assert!(matches!(
        validate_apply_patch_preflight(bad_eof_mid),
        Err(ApplyPatchPreflightError::TrailingLinesAfterEof { line_no: 7, .. })
    ));

    // Historical regression (`call_8c2686868572` / `call_b15b189c1452`):
    // Hunk 1 trailing context consumes `def do_test_query_scroll():`, then Hunk 2 carries
    // `git diff`'s backward `xfuncname` `@@ -168,6 +188,13 @@ def do_test_query_scroll():`
    // and Hunks 3+ repeat `@@ -185,9 +212,6 @@ def do_test_scroll_remote_snapshot_renewal():`.
    // All already-consumed unified `xfuncname` anchors must collapse to bare `@@`.
    let multi_hunk_xfuncname = concat!(
        "*** Begin Patch\n",
        "*** Update File: tests/test_scroll.py\n",
        "@@ -95,4 +95,4 @@ def get_cleaner_entry_lock_count(node):\n",
        "-    old_insert()\n",
        "+    new_insert()\n",
        " \n",
        " def do_test_query_scroll():\n",
        "@@ -168,4 +168,5 @@ def do_test_query_scroll():\n",
        " def do_test_scroll_remote_snapshot_renewal():\n",
        "     index_name = \"test_scroll\"\n",
        "+    setup_cluster()\n",
        "@@ -185,3 +186,3 @@ def do_test_scroll_remote_snapshot_renewal():\n",
        "     ensure_shard_distribution(index_name)\n",
        "-    doc_count = 16\n",
        "+    doc_count = 32\n",
        "*** End Patch",
    );
    let healed_xfunc = normalize_apply_patch_text(multi_hunk_xfuncname);
    assert_eq!(
        healed_xfunc,
        concat!(
            "*** Begin Patch\n",
            "*** Update File: tests/test_scroll.py\n",
            "@@ def get_cleaner_entry_lock_count(node):\n",
            "-    old_insert()\n",
            "+    new_insert()\n",
            " \n",
            " def do_test_query_scroll():\n",
            "@@\n",
            " def do_test_scroll_remote_snapshot_renewal():\n",
            "     index_name = \"test_scroll\"\n",
            "+    setup_cluster()\n",
            "@@\n",
            "     ensure_shard_distribution(index_name)\n",
            "-    doc_count = 16\n",
            "+    doc_count = 32\n",
            "*** End Patch",
        )
    );
    assert!(validate_apply_patch_preflight(&healed_xfunc).is_ok());
}

#[test]
fn code_mode_js_keeps_pathologically_nested_templates_unchanged() {
    // Pathologically deep nested `${`${...}`}` template interpolations never recurse on
    //    the call stack and return the input unchanged (`Cow::Borrowed`) once depth exceeds
    //    `MAX_JS_TEMPLATE_NESTING`.
    let depth = 5_000_usize;
    let mut deep = String::with_capacity(depth * 5 + 64);
    deep.push_str("// *** Begin Patch\nconst x = ");
    for _ in 0..depth {
        deep.push_str("`${");
    }
    deep.push('1');
    for _ in 0..depth {
        deep.push_str("}`");
    }
    deep.push(';');
    assert!(matches!(
        normalize_code_mode_exec_js(&deep),
        std::borrow::Cow::Borrowed(_)
    ));
}

#[test]
fn coalesces_concatenated_multi_file_patches_with_interior_end_or_begin_markers() {
    // 1. Interior `*** End Patch` before the next `*** Update File:` (exact LLM multi-file mistake)
    let split_end_only = concat!(
        "*** Begin Patch\n",
        "*** Update File: a.rs\n",
        "@@\n",
        "-let x = 1;\n",
        "+let x = 2;\n",
        "*** End Patch\n",
        "*** Update File: b.rs\n",
        "@@\n",
        "-let y = 3;\n",
        "+let y = 4;\n",
        "*** End Patch"
    );
    let healed1 = normalize_apply_patch_text(split_end_only);
    validate_apply_patch_preflight(&healed1).expect("healed multi-file patch must pass preflight");
    assert_eq!(
        healed1,
        concat!(
            "*** Begin Patch\n",
            "*** Update File: a.rs\n",
            "@@\n",
            "-let x = 1;\n",
            "+let x = 2;\n",
            "*** Update File: b.rs\n",
            "@@\n",
            "-let y = 3;\n",
            "+let y = 4;\n",
            "*** End Patch"
        )
    );

    // 2. Concatenated full patches (`*** End Patch\n\n*** Begin Patch`) across Delete + Add
    let concat_two = concat!(
        "*** Begin Patch\n",
        "*** Delete File: old.rs\n",
        "*** End Patch\n\n",
        "*** Begin Patch\n",
        "*** Add File: new.rs\n",
        "+pub fn ok() {}\n",
        "*** End Patch"
    );
    let healed2 = normalize_apply_patch_text(concat_two);
    validate_apply_patch_preflight(&healed2).expect("concatenated patches must pass preflight");
    assert!(healed2.contains("*** Delete File: old.rs\n*** Add File: new.rs\n+pub fn ok() {}\n"));

    // 3. Literal `*** End Patch` inside prefixed hunk lines (`+`, `-`, `' '`) is preserved verbatim
    let literal_hunk = concat!(
        "*** Begin Patch\n",
        "*** Update File: parser.rs\n",
        "@@\n",
        " *** Begin Patch\n",
        "-*** End Patch\n",
        "+*** End Patch\n",
        "*** End Patch"
    );
    let healed3 = normalize_apply_patch_text(literal_hunk);
    validate_apply_patch_preflight(&healed3).expect("prefixed literal lines must stay valid");
    assert_eq!(healed3, literal_hunk);
}
