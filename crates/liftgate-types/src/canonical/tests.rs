use super::*;

#[test]
fn classifies_auto_mode_and_utility_requests_without_false_positives() {
    let user_auto = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "Err on the side of blocking. Stage 1 does NOT apply user intent...\n<block>no</block>"
                .to_owned(),
        )],
    }];
    assert_eq!(
        detect_auxiliary_task(None, &user_auto, &[], false, false),
        Some(AuxiliaryTaskKind::AutoModeClassifier)
    );

    let web_sub = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "Perform a web search for the query: Singapore weather today".to_owned(),
        )],
    }];
    assert_eq!(
        detect_auxiliary_task(None, &web_sub, &[], true, false),
        Some(AuxiliaryTaskKind::WebSearchSubrequest)
    );

    let recap = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Refactor src/main.rs".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::Text("Working on it.".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "The user stepped away and is coming back. Recap in under 40 words.".to_owned(),
            )],
        },
    ];
    assert_eq!(
        detect_auxiliary_task(None, &recap, &[], false, false),
        Some(AuxiliaryTaskKind::AwayRecapOrSuggestion)
    );

    // Normal coding chat without tools must NOT be misclassified
    let normal_chat = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "Explain how Stage 1 and Stage 2 compilers bootstrap in Rust.".to_owned(),
        )],
    }];
    assert_eq!(
        detect_auxiliary_task(None, &normal_chat, &[], false, false),
        None
    );

    // OpenCode v2 `PROMPT_TITLE` and `PROMPT_SUMMARY` route to ephemeral fast lanes
    let oc_title_msg = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text(
            "debug 500 errors in production".to_owned(),
        )],
    }];
    assert_eq!(
        detect_auxiliary_task(
            Some(
                "You name conversations so the user can find them later in a list of past sessions."
            ),
            &oc_title_msg,
            &[],
            false,
            false,
        ),
        Some(AuxiliaryTaskKind::SessionTitleOrTopic)
    );
    assert_eq!(
        detect_auxiliary_task(
            Some(
                "Summarize what was done in this conversation. Write like a pull request description."
            ),
            &oc_title_msg,
            &[],
            false,
            false,
        ),
        Some(AuxiliaryTaskKind::AwayRecapOrSuggestion)
    );
}

#[test]
fn extracts_markdown_links_and_offsets_accurately() {
    let sample = "Weather via [MSS Portal](https://www.weather.gov.sg/forecast/) and ![img](https://ignore.example/a.png) plus [TimeAndDate](https://www.timeanddate.com/weather/singapore).";
    let links = extract_markdown_links(sample);
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].title, "MSS Portal");
    assert_eq!(links[0].url, "https://www.weather.gov.sg/forecast/");
    assert_eq!(links[1].title, "TimeAndDate");
    assert_eq!(
        links[1].url,
        "https://www.timeanddate.com/weather/singapore"
    );
}

#[test]
fn detects_omp_forked_titles_widgets_and_recaps() {
    let dummy_tool = CanonicalToolSpec {
        name: "eval".to_owned(),
        description: Some("Persistent kernel".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: "{}".to_owned(),
        },
    };
    let forked_msgs = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text("Refactor router".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::Assistant,
            parts: vec![CanonicalPart::Text("Working on it.".to_owned())],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "<title-request>\nSession UI request, not from the user. Output title JSON.\n</title-request>"
                    .to_owned(),
            )],
        },
    ];
    assert_eq!(
        detect_auxiliary_task(
            Some("You name coding-agent sessions."),
            &forked_msgs,
            &[dummy_tool],
            false,
            false,
        ),
        Some(AuxiliaryTaskKind::SessionTitleOrTopic)
    );

    let widget_msgs = vec![CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("cargo test --workspace".to_owned())],
    }];
    assert_eq!(
        detect_auxiliary_task(
            Some("You design the live status widget of a coding agent's background job."),
            &widget_msgs,
            &[],
            false,
            false,
        ),
        Some(AuxiliaryTaskKind::AwayRecapOrSuggestion)
    );
}

#[test]
fn web_tool_injection_splits_search_and_fetch_and_honors_tool_choice_none_and_passthrough() {
    use serde_json::json;

    // OpenCode declares `webfetch` (`has_fetch == true`) without a search tool: only search
    // is injected, while `enable_native_web_fetch` remains false.
    let opencode_req: crate::openai::CreateResponseRequest = serde_json::from_value(json!({
        "model": "gpt-5.4",
        "input": [{"role": "user", "content": "latest release"}],
        "tools": [
            {"type": "function", "name": "bash", "parameters": {"type": "object", "properties": {"command": {"type": "string"}, "workdir": {"type": "string"}}}},
            {"type": "function", "name": "read", "parameters": {"type": "object", "properties": {"filePath": {"type": "string"}}}},
            {"type": "function", "name": "edit", "parameters": {"type": "object", "properties": {"filePath": {"type": "string"}, "oldString": {"type": "string"}, "newString": {"type": "string"}}}},
            {"type": "function", "name": "webfetch", "parameters": {"type": "object", "properties": {"url": {"type": "string"}}}}
        ]
    }))
    .expect("valid OpenCode request");
    let mut norm = crate::openai::normalize_responses_request_with_options(&opencode_req, true)
        .expect("normalized");
    assert_eq!(
        norm.detected_harness,
        Some(crate::harness_prompt::DetectedHarness::OpenCode)
    );
    assert!(norm.enable_native_web_search);
    assert!(norm.gateway_web_search_injected);
    assert!(!norm.enable_native_web_fetch);
    assert!(!norm.gateway_web_fetch_injected);

    // Passthrough clears only gateway-injected flags while keeping caller-requested ones.
    norm.enable_native_web_fetch = true; // simulate caller-requested fetch
    norm.clear_injected_web_tools();
    assert!(!norm.enable_native_web_search);
    assert!(!norm.gateway_web_search_injected);
    assert!(norm.enable_native_web_fetch);

    // `tool_choice: "none"` prevents web tool injection even on Oh My Pi.
    let omp_none_req: crate::anthropic::AnthropicMessagesRequest =
        serde_json::from_value(json!({
            "model": "claude-opus-4-6",
            "max_tokens": 1024,
            "tool_choice": {"type": "none"},
            "messages": [{"role": "user", "content": "hello"}],
            "tools": [
                {"name": "eval", "description": "omp://eval", "input_schema": {"type": "object", "properties": {"code": {"type": "string"}, "lang": {"type": "string"}}}},
                {"name": "wait", "input_schema": {"type": "object", "properties": {"jobs": {"type": "array"}}}}
            ]
        }))
        .expect("valid OMP request");
    let omp_norm = crate::anthropic::normalize_anthropic_request_with_options(omp_none_req, true)
        .expect("normalized");
    assert_eq!(
        omp_norm.detected_harness,
        Some(crate::harness_prompt::DetectedHarness::Omp)
    );
    assert!(!omp_norm.enable_native_web_search);
    assert!(!omp_norm.enable_native_web_fetch);
    assert!(!omp_norm.gateway_web_search_injected);
    assert!(!omp_norm.gateway_web_fetch_injected);
}

#[test]
fn dsh_and_pi_auxiliary_web_tools_and_outbound_skill_compaction() {
    let dsh_title_msgs = vec![
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "<developer_instructions>\nCreate a concise title for an AI coding-assistant session from the supplied human messages.\n</developer_instructions>".to_owned(),
            )],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "Generate the session title from this JSON array of human messages:\n[{\"seq\":8,\"text\":\"hello\"}]".to_owned(),
            )],
        },
        CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(
                "Time sampled while preparing turn 1, step 1: 2026-12-02T02:15:16+08:00[Asia/Singapore]\nBrowser time zone for this request: Asia/Singapore.".to_owned(),
            )],
        },
    ];
    assert_eq!(
        detect_auxiliary_task(
            Some(
                "Create a concise title for an AI coding-assistant session from the supplied human messages."
            ),
            &dsh_title_msgs,
            &[],
            false,
            false,
        ),
        Some(AuxiliaryTaskKind::SessionTitleOrTopic)
    );

    let pi_tools = vec![CanonicalToolSpec {
        name: "codemode".to_owned(),
        description: Some("Run JavaScript in a QuickJS sandbox with ALL_TOOLS.".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"code":{"type":"string"}}}"#
                .to_owned(),
        },
    }];
    assert_eq!(
        missing_hosted_web_tools(
            Some(crate::harness_prompt::DetectedHarness::Pi),
            &pi_tools,
            true,
            false,
            false,
        ),
        (true, true)
    );

    let dsh_ptc_tools = vec![CanonicalToolSpec {
        name: "run_code".to_owned(),
        description: Some("Execute a TypeScript program against the available tools. Call tools as `await tools.name(args)`.".to_owned()),
        kind: CanonicalToolKind::Function {
            parameters_json: r#"{"type":"object","properties":{"code":{"type":"string"},"description":{"type":"string"}},"required":["code","description"]}"#.to_owned(),
        },
    }];
    assert_eq!(
        missing_hosted_web_tools(
            Some(crate::harness_prompt::DetectedHarness::Dsh),
            &dsh_ptc_tools,
            true,
            false,
            false,
        ),
        (true, false)
    );
}

#[test]
fn extracts_markdown_links_with_balanced_parentheses_in_url() {
    let sample = "Broken [link](https://example.org/a(b and [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language) \"A [reference] (2024)\") for background.";
    let links = extract_markdown_links(sample);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].title, "Rust");
    assert_eq!(links[0].start_char, sample.find("[Rust]").unwrap());
    assert_eq!(links[0].end_char, sample.find(" for background").unwrap());
    assert_eq!(
        links[0].url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
}
