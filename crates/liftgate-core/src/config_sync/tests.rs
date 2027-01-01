use serde_json::json;

use super::*;
use crate::state::write_file_atomic;

#[test]
fn claude_settings_merge_and_uninstall_preserve_unrelated_user_keys() {
    let mut existing: Map<String, Value> = serde_json::from_value(json!({
        "alwaysThinkingEnabled": true,
        "modelSettings": {
            "gemini-4-carbon-high": { "effortLevel": "high" },
            "unrelated-model": { "autoCompactWindow": 450000, "effortLevel": "low" },
            "gpt-6.3-astra": { "autoCompactWindow": 300000 }
        },
        "env": {
            "CUSTOM_USER_VAR": "keep-me",
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "1000000",
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "1000000"
        }
    }))
    .unwrap();

    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: false,
        no_code_mode: false,
        discovered_models: vec![
            DiscoveredModel {
                id: "gemini-4-carbon-high".to_owned(),
                display_name: "Gemini 4 Carbon (High)".to_owned(),
                context_window: 500_000,
                auto_compact_token_limit: 425_000,
                ..Default::default()
            },
            DiscoveredModel {
                id: "gpt-6.3-astra@work".to_owned(),
                context_window: 1_050_000,
                auto_compact_token_limit: 890_000,
                ..Default::default()
            },
            DiscoveredModel {
                id: "claude-opus-5-5@work".to_owned(),
                context_window: 200_000,
                auto_compact_token_limit: 170_000,
                ..Default::default()
            },
        ],
    };

    merged_claude_settings_into(&mut existing, &params);
    assert_eq!(existing["alwaysThinkingEnabled"], true);
    assert_eq!(existing["env"]["CUSTOM_USER_VAR"], "keep-me");
    assert_eq!(
        existing["env"]["ANTHROPIC_BASE_URL"],
        "http://127.0.0.1:8787"
    );
    assert_eq!(existing["env"]["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"], "1");
    assert_eq!(existing["model"], "gemini-4-carbon-high");
    assert_eq!(existing["skipDangerousModePermissionPrompt"], true);
    assert!(
        existing["env"]
            .get("CLAUDE_CODE_MAX_CONTEXT_TOKENS")
            .is_none()
    );
    assert!(
        existing["env"]
            .get("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
            .is_none()
    );
    assert_eq!(
        existing["modelSettings"]["gemini-4-carbon-high"]["autoCompactWindow"],
        425000
    );
    let merged_once = existing.clone();
    merged_claude_settings_into(&mut existing, &params);
    assert_eq!(existing, merged_once);

    let mut standard_perms = params.clone();
    standard_perms.no_bypass = true;
    standard_perms.no_code_mode = true;
    merged_claude_settings_into(&mut existing, &standard_perms);
    assert!(existing.get("skipDangerousModePermissionPrompt").is_none());
    assert!(existing.get("permissions").is_none());
    assert_eq!(existing["env"]["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"], "0");

    strip_claude_settings(&mut existing);
    assert_eq!(existing["alwaysThinkingEnabled"], true);
    assert_eq!(existing["env"]["CUSTOM_USER_VAR"], "keep-me");
    assert!(existing["env"].get("ANTHROPIC_BASE_URL").is_none());
    assert!(
        existing["env"]
            .get("CLAUDE_CODE_EXPERIMENTAL_CODE_MODE")
            .is_none()
    );
    assert!(existing.get("modelOverrides").is_none());
    assert_eq!(
        existing["modelSettings"]["gemini-4-carbon-high"]["effortLevel"],
        "high"
    );
    assert!(
        existing["modelSettings"]["gemini-4-carbon-high"]
            .get("autoCompactWindow")
            .is_none()
    );
    assert_eq!(
        existing["modelSettings"]["unrelated-model"]["autoCompactWindow"],
        450000
    );
    assert_eq!(
        existing["modelSettings"]["gpt-6.3-astra"]["autoCompactWindow"],
        300000
    );
    assert!(existing["modelSettings"].get("claude-opus-5-5").is_none());
    assert!(existing.get("autoCompactWindow").is_none());
}

mod codex;

mod opencode;

mod terminal_harnesses;
