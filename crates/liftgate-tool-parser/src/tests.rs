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
            ParsedStreamItem::ToolCallAborted { name, .. } => {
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
            ParsedStreamItem::ToolCallAborted { name, .. } => panic!("unexpected abort: {name}"),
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
                error: FrameError::Truncated,
                name: "apply_patch".to_owned(),
            },
        ]
    );
}
