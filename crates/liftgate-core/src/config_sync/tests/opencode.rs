use super::*;

#[test]
fn opencode_config_merge_and_uninstall_preserve_unrelated_user_fields() {
    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "agy/gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-4-hydrogen-low".to_owned(),
        no_bypass: false,
        no_code_mode: true,
        discovered_models: vec![DiscoveredModel {
            id: "gemini-4-carbon-high".to_owned(),
            display_name: "Gemini 4 Carbon (High)".to_owned(),
            context_window: 500_000,
            auto_compact_token_limit: 425_000,
            ..Default::default()
        }],
    };

    let mut existing: Map<String, Value> = serde_json::from_value(json!({
        "theme": "tokyonight",
        "mcp": {
            "playwright": { "type": "local", "command": ["npx", "@playwright/mcp"] }
        },
        "providers": {
            "agy": { "name": "Stale v2 entry" },
            "openrouter": { "name": "OpenRouter" }
        },
        "permission": {
            "doom_loop": "ask"
        }
    }))
    .expect("valid json object");

    merged_opencode_config_into(&mut existing, &params, true);
    assert_eq!(
        existing.get("model").and_then(Value::as_str),
        Some("agy/gemini-4-carbon-high")
    );
    assert_eq!(
        existing.get("small_model").and_then(Value::as_str),
        Some("agy/gemini-4-hydrogen-low")
    );
    assert_eq!(
        existing.get("theme").and_then(Value::as_str),
        Some("tokyonight")
    );
    assert!(existing.get("mcp").is_some());
    // Stale `providers.agy` removed while `providers.openrouter` preserved
    assert!(existing["providers"].get("agy").is_none());
    assert!(existing["providers"].get("openrouter").is_some());
    assert_eq!(
        existing["provider"]["agy"]["npm"].as_str(),
        Some("@ai-sdk/anthropic")
    );
    assert_eq!(
        existing["provider"]["agy"]["options"]["baseURL"].as_str(),
        Some("http://127.0.0.1:8787/v1")
    );
    assert_eq!(
        existing["provider"]["agy"]["models"]["gemini-4-carbon-high"]["limit"]["context"].as_u64(),
        Some(500_000)
    );
    assert_eq!(
        existing["provider"]["agy"]["models"]["gemini-4-carbon-high"]["modalities"]["input"],
        json!(["text", "image"])
    );
    // Last-match-wins permission ordering: `*` -> `doom_loop` -> `execute: deny`
    let perm_keys: Vec<&str> = existing["permission"]
        .as_object()
        .expect("permission object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(perm_keys, vec!["*", "doom_loop", "execute"]);
    assert_eq!(existing["compaction"]["background"].as_bool(), Some(false));
    assert_eq!(
        existing["experimental"]["full_codemode"].as_bool(),
        Some(false)
    );

    // Conservative strip without ledger removes Liftgate's `agy` provider & models while
    // keeping `theme`, `mcp`, `openrouter`, and leaving `permission` untouched without a ledger
    existing.remove("compaction");
    strip_opencode_config(&mut existing);
    assert!(existing.get("model").is_none());
    assert!(existing.get("small_model").is_none());
    assert!(existing.get("provider").is_none());
    assert!(existing["providers"].get("openrouter").is_some());
    assert_eq!(existing["permission"]["doom_loop"].as_str(), Some("ask"));
}
