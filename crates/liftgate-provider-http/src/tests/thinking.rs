use super::*;

#[test]
fn anthropic_signed_and_redacted_thinking_blocks_roundtrip_and_quota_402_classified() {
    let quota_err = crate::PlatformApiError::from_http_status(
        402,
        None,
        r#"{"error":{"message":"Quota exceeded for model","type":"rate_limit_error"}}"#,
    );
    assert!(matches!(
        quota_err,
        crate::PlatformApiError::QuotaExhausted { status: 402, .. }
    ));
    assert!(!quota_err.is_retryable());

    let rl_err = crate::PlatformApiError::from_http_status(
        429,
        Some(1_000),
        r#"{"error":{"message":"Too many requests"}}"#,
    );
    assert!(matches!(
        rl_err,
        crate::PlatformApiError::RateLimited { status: 429, .. }
    ));

    let anth_in = crate::NativeDriverInput {
        provider_id: "anthropic".to_owned(),
        driver: ProviderDriverKind::AnthropicMessages,
        endpoint: "https://api.anthropic.com".to_owned(),
        api_key: Some("sk-ant-test".to_owned()),
        proxy: None,
        force_direct_proxy: true,
        model: "claude-sonnet-4-6".to_owned(),
        effort: Some(liftgate_types::canonical::ReasoningEffort::High),
        thinking_disabled: false,
        max_output_tokens: None,
        system_blocks: vec!["You are helpful.".to_owned()],
        messages: vec![
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("Inspect Cargo.toml".to_owned())],
            },
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: vec![
                    CanonicalPart::SignedThinking {
                        thinking: "Let me read Cargo.toml first.".to_owned(),
                        signature: "EqQB_real_signature_abc".to_owned(),
                    },
                    CanonicalPart::RedactedThinking {
                        data: "EmwK_redacted_opaque_xyz".to_owned(),
                    },
                    CanonicalPart::ToolCall {
                        call_id: "toolu_01xyz".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: "{\"path\":\"Cargo.toml\"}".to_owned(),
                        is_custom: false,
                    },
                ],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::ToolResult {
                    call_id: "toolu_01xyz".to_owned(),
                    output: "[workspace]".to_owned(),
                    is_error: false,
                }],
            },
        ],
        tools: Vec::new(),
        enable_native_web_search: false,
        enable_native_web_fetch: false,
        hosted_web_policy: Default::default(),
        forced_web_tool: None,
        thought_signatures: std::collections::HashMap::new(),
        prompt_cache_key: None,
        align_cache_breakpoints: false,
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(10),
    };
    let (spec, _) = crate::build_driver_http_request(&anth_in).expect("anthropic build");
    let body_json: Value =
        serde_json::from_slice(spec.body.as_deref().expect("body")).expect("json");
    // Claude 4.6 thinks adaptively, its depth set by effort.
    assert_eq!(
        body_json["thinking"],
        json!({"type": "adaptive", "display": "summarized"})
    );
    assert_eq!(body_json["output_config"]["effort"], "high");
    let asst_content = body_json["messages"][1]["content"]
        .as_array()
        .expect("assistant content");
    assert_eq!(asst_content[0]["type"], "thinking");
    assert_eq!(asst_content[0]["signature"], "EqQB_real_signature_abc");
    assert_eq!(asst_content[1]["type"], "redacted_thinking");
    assert_eq!(asst_content[1]["data"], "EmwK_redacted_opaque_xyz");
    assert_eq!(asst_content[2]["type"], "tool_use");

    anthropic_thinking_follows_each_models_rules(&anth_in);
}

fn anthropic_body(input: &crate::NativeDriverInput) -> Value {
    let (spec, _) = crate::build_driver_http_request(input).expect("anthropic build");
    serde_json::from_slice(spec.body.as_deref().expect("body")).expect("json")
}

/// Each model gets the `thinking`, `output_config` and `tool_choice` its API accepts.
fn anthropic_thinking_follows_each_models_rules(base: &crate::NativeDriverInput) {
    use liftgate_types::canonical::ReasoningEffort;
    let with = |model: &str, effort: Option<ReasoningEffort>, disabled: bool| {
        let mut input = base.clone();
        model.clone_into(&mut input.model);
        input.effort = effort;
        input.thinking_disabled = disabled;
        input
    };
    let adaptive = json!({"type": "adaptive", "display": "summarized"});

    // Opus 5.5 and Fable 5.2 only think adaptively and cannot turn thinking off.
    for model in [
        "claude-opus-5-5",
        "claude-fable-5-2",
        "claude-opus-5.5-high",
    ] {
        let body = anthropic_body(&with(model, Some(ReasoningEffort::XHigh), false));
        assert_eq!(body["thinking"], adaptive, "{model}");
        assert_eq!(body["output_config"]["effort"], "xhigh", "{model}");
        let off = anthropic_body(&with(model, Some(ReasoningEffort::Low), true));
        assert_eq!(off["thinking"], adaptive, "{model}");
        // Thinking is on without a field too, so the config stays the same without an effort.
        let plain = anthropic_body(&with(model, None, false));
        assert_eq!(plain["thinking"], adaptive, "{model}");
        assert!(plain.get("output_config").is_none(), "{model}");
    }

    // Sonnet 5.5 turns up-front thinking off with `between_tools`, at effort `high` or below.
    let sonnet = anthropic_body(&with(
        "claude-sonnet-5-5",
        Some(ReasoningEffort::High),
        true,
    ));
    assert_eq!(sonnet["thinking"], json!({"type": "between_tools"}));
    let sonnet = anthropic_body(&with(
        "claude-sonnet-5-5",
        Some(ReasoningEffort::XHigh),
        true,
    ));
    assert_eq!(sonnet["thinking"], adaptive);
    // Haiku 5.5 takes `disabled` at `high` or below.
    let haiku = anthropic_body(&with(
        "claude-haiku-5-5",
        Some(ReasoningEffort::Medium),
        true,
    ));
    assert_eq!(haiku["thinking"], json!({"type": "disabled"}));
    assert_eq!(haiku["output_config"]["effort"], "medium");

    // Opus 4.6 has no `xhigh`: the next level up is `max`. It thinks only when asked.
    let opus_4_6 = anthropic_body(&with(
        "claude-opus-4-6",
        Some(ReasoningEffort::XHigh),
        false,
    ));
    assert_eq!(opus_4_6["output_config"]["effort"], "max");
    assert!(
        anthropic_body(&with("claude-opus-4-6", None, false))
            .get("thinking")
            .is_none()
    );

    // Haiku 4.5 keeps extended thinking with a budget, and takes no effort.
    let haiku_4_5 = anthropic_body(&with(
        "claude-haiku-4-5-20251001",
        Some(ReasoningEffort::High),
        false,
    ));
    assert_eq!(
        haiku_4_5["thinking"],
        json!({"type": "enabled", "budget_tokens": 16_384})
    );
    assert!(haiku_4_5.get("output_config").is_none());
    let haiku_off = anthropic_body(&with(
        "claude-haiku-4-5-20251001",
        Some(ReasoningEffort::High),
        true,
    ));
    assert_eq!(haiku_off["thinking"], json!({"type": "disabled"}));
    assert!(haiku_off.get("output_config").is_none());

    // Another vendor's model behind an Anthropic-compatible endpoint gets nothing it did not
    // ask for: no `thinking` without an effort, extended thinking with one, `disabled` as said.
    for model in ["glm-4.6", "deepseek-chat", "auto"] {
        let plain = anthropic_body(&with(model, None, false));
        assert!(plain.get("thinking").is_none(), "{model}");
        let asked = anthropic_body(&with(model, Some(ReasoningEffort::Low), false));
        assert_eq!(
            asked["thinking"],
            json!({"type": "enabled", "budget_tokens": 2_048}),
            "{model}"
        );
        assert!(asked.get("output_config").is_none(), "{model}");
        let off = anthropic_body(&with(model, None, true));
        assert_eq!(off["thinking"], json!({"type": "disabled"}), "{model}");
    }

    // A forced web tool is dropped on models that refuse it, and rules extended thinking out
    // where it is kept.
    let mut forced = with("claude-opus-5-5", Some(ReasoningEffort::High), false);
    forced.forced_web_tool = Some("web_search");
    let body = anthropic_body(&forced);
    assert!(body.get("tool_choice").is_none());
    assert_eq!(body["thinking"], adaptive);
    "claude-opus-4-7".clone_into(&mut forced.model);
    assert_eq!(
        anthropic_body(&forced)["tool_choice"],
        json!({"type": "tool", "name": "web_search"})
    );
    "claude-sonnet-4-5-20250929".clone_into(&mut forced.model);
    let legacy = anthropic_body(&forced);
    assert_eq!(legacy["tool_choice"]["type"], "tool");
    assert!(legacy.get("thinking").is_none());

    // Adaptive thinking does not depend on the history: an assistant tool call without a
    // thinking block (a turn another model answered) leaves the config as it was.
    let mut gap = with("claude-opus-5-5", Some(ReasoningEffort::High), false);
    gap.messages[1]
        .parts
        .retain(|p| matches!(p, CanonicalPart::ToolCall { .. }));
    assert_eq!(anthropic_body(&gap)["thinking"], adaptive);
    "claude-haiku-4-5-20251001".clone_into(&mut gap.model);
    assert!(anthropic_body(&gap).get("thinking").is_none());

    // The last two user turns carry a breakpoint, as do the system prompt and the tools.
    let mut aligned = base.clone();
    aligned.align_cache_breakpoints = true;
    aligned.messages.push(CanonicalMessage {
        role: CanonicalRole::Assistant,
        parts: vec![CanonicalPart::Text("Read it.".to_owned())],
    });
    aligned.messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("Now the lock file".to_owned())],
    });
    let (spec, metrics) = crate::build_driver_http_request(&aligned).expect("anthropic build");
    let body: Value = serde_json::from_slice(spec.body.as_deref().expect("body")).expect("json");
    assert_eq!(metrics.cache_breakpoints_aligned, 3);
    let marked = |i: usize| {
        body["messages"][i]["content"]
            .as_array()
            .and_then(|blocks| blocks.last())
            .is_some_and(|b| b.get("cache_control").is_some())
    };
    assert!(!marked(0));
    assert!(marked(2));
    assert!(marked(4));
}

#[test]
fn gemini_preserves_custom_tool_schema_keys_and_thinking_config() {
    let mut sigs = std::collections::HashMap::new();
    sigs.insert("call_exec_1".to_owned(), "sig_turn1_xyz".to_owned());

    let gemini_in = NativeDriverInput {
        provider_id: "gemini".to_owned(),
        driver: ProviderDriverKind::GoogleGemini,
        endpoint: "https://generativelanguage.googleapis.com".to_owned(),
        api_key: Some("test-key".to_owned()),
        proxy: None,
        force_direct_proxy: false,
        model: "gemini-4-carbon".to_owned(),
        effort: None,
        thinking_disabled: false,
        max_output_tokens: None,
        system_blocks: vec!["Be concise.".to_owned()],
        messages: vec![
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::Text("Inspect repo".to_owned())],
            },
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                parts: vec![CanonicalPart::ToolCall {
                    call_id: "call_exec_1".to_owned(),
                    name: "exec".to_owned(),
                    arguments: "text('ok');".to_owned(),
                    is_custom: true,
                }],
            },
            CanonicalMessage {
                role: CanonicalRole::User,
                parts: vec![CanonicalPart::ToolResult {
                    call_id: "call_exec_1".to_owned(),
                    output: "ok".to_owned(),
                    is_error: false,
                }],
            },
        ],
        tools: vec![
            NativeWireTool {
                name: "exec".to_owned(),
                description: Some("Code Mode".to_owned()),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": { "code": { "type": "string" } },
                    "required": ["code"]
                }),
                is_custom_freeform: false,
                custom_format: None,
            },
            NativeWireTool {
                name: "apply_patch".to_owned(),
                description: Some("Patch".to_owned()),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": { "patch": { "type": "string" } },
                    "required": ["patch"]
                }),
                is_custom_freeform: false,
                custom_format: None,
            },
        ],
        enable_native_web_search: false,
        enable_native_web_fetch: false,
        hosted_web_policy: Default::default(),
        forced_web_tool: None,
        thought_signatures: sigs,
        prompt_cache_key: None,
        align_cache_breakpoints: false,
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(30),
    };

    let (spec, _) = crate::build_driver_http_request(&gemini_in).expect("gemini request");
    let body: Value = serde_json::from_slice(spec.body.as_deref().expect("body")).expect("json");
    // Turn 2 `exec` custom tool call preserves `{"code": ...}` alongside `thoughtSignature`.
    let model_part = &body["contents"][1]["parts"][0];
    assert_eq!(model_part["functionCall"]["name"], "exec");
    assert_eq!(model_part["functionCall"]["args"]["code"], "text('ok');");
    assert!(model_part["functionCall"]["args"].get("input").is_none());
    assert_eq!(model_part["thoughtSignature"], "sig_turn1_xyz");
    // Even when `effort` is `None`, `includeThoughts: true` is set so SSE does not buffer silently.
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["includeThoughts"],
        true
    );
    assert!(
        body["generationConfig"]["thinkingConfig"]
            .get("thinkingLevel")
            .is_none()
    );

    // Explicit effort maps to `thinkingLevel` on Gemini 3/4 and caps `XHigh` to `"HIGH"`.
    // Also verify a freeform custom tool with raw JSON-shaped text preserves `{"input": "<json>"}`.
    let mut json_freeform_in = gemini_in.clone();
    json_freeform_in.tools.push(NativeWireTool {
        name: "raw_dsl".to_owned(),
        description: Some("Freeform DSL".to_owned()),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": { "input": { "type": "string" } },
            "required": ["input"]
        }),
        is_custom_freeform: true,
        custom_format: None,
    });
    json_freeform_in.messages[1]
        .parts
        .push(CanonicalPart::ToolCall {
            call_id: "call_raw_2".to_owned(),
            name: "raw_dsl".to_owned(),
            arguments: r#"{"query":"hello"}"#.to_owned(),
            is_custom: true,
        });
    let (jf_spec, _) = crate::build_driver_http_request(&json_freeform_in).expect("jf gemini");
    let jf_body: Value =
        serde_json::from_slice(jf_spec.body.as_deref().expect("body")).expect("json");
    assert_eq!(
        jf_body["contents"][1]["parts"][1]["functionCall"]["args"]["input"],
        r#"{"query":"hello"}"#
    );

    assert!(
        jf_body["contents"][1]["parts"][1]
            .get("thoughtSignature")
            .is_none()
    );
    json_freeform_in.thought_signatures.clear();
    json_freeform_in.messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        parts: vec![CanonicalPart::Text("continue".into())],
    });
    let (restarted, _) = crate::build_driver_http_request(&json_freeform_in).unwrap();
    let replay: Value = serde_json::from_slice(restarted.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        replay["contents"][1]["parts"][0]["thoughtSignature"],
        "context_engineering_is_the_way_to_go"
    );
    assert!(
        replay["contents"][1]["parts"][1]
            .get("thoughtSignature")
            .is_none()
    );
    assert_eq!(replay["contents"][3]["parts"][0]["text"], "continue");

    let mut xhigh_in = gemini_in.clone();
    xhigh_in.effort = Some(liftgate_types::canonical::ReasoningEffort::XHigh);
    let (xhigh_spec, _) = crate::build_driver_http_request(&xhigh_in).expect("xhigh gemini");
    let xhigh_body: Value =
        serde_json::from_slice(xhigh_spec.body.as_deref().expect("body")).expect("json");
    assert_eq!(
        xhigh_body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "HIGH"
    );

    // Gemini 2.5 uses `thinkingBudget` instead of `thinkingLevel`.
    let mut g25_in = gemini_in;
    g25_in.model = "gemini-2.5-flash".to_owned();
    g25_in.effort = Some(liftgate_types::canonical::ReasoningEffort::Low);
    let (g25_spec, _) = crate::build_driver_http_request(&g25_in).expect("g25 gemini");
    let g25_body: Value =
        serde_json::from_slice(g25_spec.body.as_deref().expect("body")).expect("json");
    assert_eq!(
        g25_body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        2048
    );
    assert!(
        g25_body["generationConfig"]["thinkingConfig"]
            .get("thinkingLevel")
            .is_none()
    );
    g25_in.thinking_disabled = true;
    let (off, _) = crate::build_driver_http_request(&g25_in).unwrap();
    let body: Value = serde_json::from_slice(off.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body["generationConfig"]["thinkingConfig"],
        json!({"includeThoughts":false,"thinkingBudget":0})
    );
}
