use liftgate_harness::fs_util::remove_key_preserving_order;
use liftgate_harness::ledger::ledger_key_for_path;
use liftgate_harness::opencode::read_existing_opencode_json_object;
use serde_json::json;

use super::*;
use crate::state::write_file_atomic;

#[test]
fn claude_settings_merge_and_uninstall_preserve_unrelated_user_keys() {
    let mut existing: Map<String, Value> = serde_json::from_value(json!({
        "alwaysThinkingEnabled": true,
        "modelSettings": {
            "gemini-4-carbon-high": { "effortLevel": "high" },
            "unrelated-model": { "autoCompactWindow": 450000, "effortLevel": "low" }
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
        discovered_models: vec![DiscoveredModel {
            id: "gemini-4-carbon-high".to_owned(),
            display_name: "Gemini 4 Carbon (High)".to_owned(),
            context_window: 500_000,
            auto_compact_token_limit: 425_000,
            ..Default::default()
        }],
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
    assert!(existing.get("autoCompactWindow").is_none());
}

#[test]
fn claude_global_auto_compact_window_is_only_managed_when_liftgate_wrote_it() {
    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: true,
        no_code_mode: false,
        discovered_models: Vec::new(),
    };

    // A user-chosen global window survives both merge and uninstall.
    let mut custom: Map<String, Value> =
        serde_json::from_value(json!({ "autoCompactWindow": 300000 })).unwrap();
    merged_claude_settings_into(&mut custom, &params);
    assert_eq!(custom["autoCompactWindow"], 300000);
    strip_claude_settings(&mut custom);
    assert_eq!(custom["autoCompactWindow"], 300000);

    // Without a Liftgate picker, a value equal to our fallback is still the user's.
    let mut unmanaged: Map<String, Value> =
        serde_json::from_value(json!({ "autoCompactWindow": 110000 })).unwrap();
    strip_claude_settings(&mut unmanaged);
    assert_eq!(unmanaged["autoCompactWindow"], 110000);

    // Our own fallback is written once and removed cleanly.
    let mut managed = Map::new();
    merged_claude_settings_into(&mut managed, &params);
    assert_eq!(managed["autoCompactWindow"], 110000);
    let merged_once = managed.clone();
    merged_claude_settings_into(&mut managed, &params);
    assert_eq!(managed, merged_once);
    strip_claude_settings(&mut managed);
    assert!(managed.get("autoCompactWindow").is_none());
}

#[test]
fn context_policy_tracks_live_models_and_limits_shared_claude_aliases() {
    let models: Vec<DiscoveredModel> = serde_json::from_value(json!([
            {"id": "gemini-4-carbon-high", "context_window": 500000, "auto_compact_token_limit": 425000},
            {"id": "gemini-3.8-flash-low", "context_window": 500000, "auto_compact_token_limit": 425000},
            {"id": "gpt-oss-120b", "context_window": 128000, "auto_compact_token_limit": 110000},
            {"id": "claude-opus-5-5", "context_window": 200000, "auto_compact_token_limit": 170000}
        ])).unwrap();
    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: true,
        no_code_mode: false,
        discovered_models: models,
    };
    let settings = build_claude_settings_map(&params);
    assert_eq!(settings["autoCompactWindow"], 110000);
    assert_eq!(
        settings["modelSettings"]["gemini-4-carbon-high"]["autoCompactWindow"],
        425000
    );
    // The shared canonical ID must honor the smaller real Claude deployment.
    assert_eq!(
        settings["modelSettings"]["claude-opus-5-5"]["autoCompactWindow"],
        170000
    );
    assert_eq!(
        settings["modelSettings"]["claude-haiku-4-5-20251001"]["autoCompactWindow"],
        110000
    );
    assert_eq!(
        settings["modelSettings"]["gpt-oss-120b"]["autoCompactWindow"],
        110000
    );
    let catalog: Value = serde_json::from_slice(
        &build_offline_codex_catalog_bytes_with_mode(
            &params.discovered_models,
            &params.primary_model,
            None,
        )
        .unwrap(),
    )
    .unwrap();
    let catalog_models = catalog["models"].as_array().unwrap();
    let gemini = catalog_models
        .iter()
        .find(|m| m["slug"] == params.primary_model)
        .unwrap();
    assert_eq!(gemini["context_window"], 500000);
    assert_eq!(gemini["auto_compact_token_limit"], 425000);
    assert_eq!(gemini["truncation_policy"]["limit"], 80000);
    assert_eq!(gemini["tool_mode"], "code_mode");
    let gpt_oss = catalog_models
        .iter()
        .find(|m| m["slug"] == "gpt-oss-120b")
        .unwrap();
    assert_eq!(gpt_oss["truncation_policy"]["limit"], 40000);
    let legacy: DiscoveredModel = serde_json::from_value(json!({
        "id": "gemini-4-carbon-high", "context_window": 1000000
    }))
    .unwrap();
    assert_eq!(legacy.context_limits(), (500000, 425000));

    // Standard 500k live catalog containing both Gemini 4 Carbon (500k / 425k) and real
    // `claude-sonnet-4-6` (200k / 170k) keeps 425k on Gemini + `claude-opus-5-5` without
    // hijacking `claude-sonnet-4-6` in `modelOverrides`.
    let live_500k_models: Vec<DiscoveredModel> = serde_json::from_value(json!([
            {"id": "gemini-4-carbon-high", "context_window": 500000, "auto_compact_token_limit": 425000},
            {"id": "gemini-4-hydrogen-low", "context_window": 500000, "auto_compact_token_limit": 425000},
            {"id": "claude-sonnet-4-6", "context_window": 200000, "auto_compact_token_limit": 170000}
        ]))
        .unwrap();
    let live_500k_params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-4-hydrogen-low".to_owned(),
        no_bypass: true,
        no_code_mode: false,
        discovered_models: live_500k_models,
    };
    let live_500k_settings = build_claude_settings_map(&live_500k_params);
    assert_eq!(
        live_500k_settings["modelSettings"]["gemini-4-carbon-high"]["autoCompactWindow"],
        425000
    );
    assert_eq!(
        live_500k_settings["modelSettings"]["claude-opus-5-5"]["autoCompactWindow"],
        425000
    );
    assert_eq!(
        live_500k_settings["modelSettings"]["claude-sonnet-4-6"]["autoCompactWindow"],
        170000
    );
    assert!(
        live_500k_settings["modelOverrides"]
            .get("claude-sonnet-4-6")
            .is_none()
    );
    assert_eq!(
        live_500k_settings["modelOverrides"]["claude-opus-5-5"],
        "gemini-4-carbon-high"
    );

    // Re-syncing over an older 280k/245k settings map cleans up retired model aliases while
    // preserving unrelated user-configured `modelSettings` entries.
    let mut stale_v020: Map<String, Value> = serde_json::from_value(json!({
        "modelOverrides": {
            "claude-opus-5-5": "gemini-4-argon",
            "claude-sonnet-4-6": "gemini-4-argon"
        },
        "modelPicker": {
            "replaceBuiltInOptions": true,
            "options": [{
                "model": "gemini-4-argon-high",
                "label": "Gemini 4 Argon (High)",
                "description": "280k ctx · Antigravity ACP (gemini-4-argon-high)",
                "behavesAs": "claude-opus-5-5"
            }]
        },
        "modelSettings": {
            "gemini-4-argon": { "autoCompactWindow": 245000 },
            "gemini-4-argon-high": { "autoCompactWindow": 245000 },
            "claude-sonnet-4-6": { "autoCompactWindow": 245000 },
            "unrelated-model": { "autoCompactWindow": 450000, "effortLevel": "low" }
        }
    }))
    .unwrap();
    merged_claude_settings_into(&mut stale_v020, &live_500k_params);
    assert!(stale_v020["modelSettings"].get("gemini-4-argon").is_none());
    assert!(
        stale_v020["modelSettings"]
            .get("gemini-4-argon-high")
            .is_none()
    );
    assert_eq!(
        stale_v020["modelSettings"]["claude-sonnet-4-6"]["autoCompactWindow"],
        170000
    );
    assert_eq!(
        stale_v020["modelSettings"]["gemini-4-carbon-high"]["autoCompactWindow"],
        425000
    );
    assert_eq!(
        stale_v020["modelSettings"]["unrelated-model"]["autoCompactWindow"],
        450000
    );

    // Alias primary models (`gemini-4-neon`) resolve against the live catalog entries.
    let alias_models: Vec<DiscoveredModel> = serde_json::from_value(json!([
        {"id": "gemini-4-neon-high", "context_window": 500000, "auto_compact_token_limit": 425000},
        {"id": "gemini-3.8-flash-low", "context_window": 500000, "auto_compact_token_limit": 425000}
    ]))
    .unwrap();
    let alias_params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-neon".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: true,
        no_code_mode: false,
        discovered_models: alias_models,
    };
    let alias_settings = build_claude_settings_map(&alias_params);
    assert_eq!(
        alias_settings["modelSettings"]["gemini-4-neon"]["autoCompactWindow"],
        425000
    );
    assert_eq!(
        alias_settings["modelSettings"]["claude-opus-5-5"]["autoCompactWindow"],
        425000
    );
}

mod codex;

mod opencode;

mod terminal_harnesses;
