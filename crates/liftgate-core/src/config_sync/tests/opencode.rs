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

#[test]
fn opencode_no_bypass_preserves_user_execute_deny_object_wildcard_and_rule_order() {
    let base_params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-4-hydrogen-low".to_owned(),
        no_bypass: true,
        no_code_mode: false,
        discovered_models: Vec::new(),
    };

    // 1. `--no-bypass` (with Code Mode enabled) keeps pre-existing `execute: "deny"` AND
    // non-lexicographical rule order (`"bash*": "allow"` before `"bash": "deny"`).
    let raw_input = r#"{
            "permission": {
                "bash*": "allow",
                "bash": "deny",
                "execute": "deny"
            }
        }"#;
    let mut map: Map<String, Value> = serde_json::from_str(raw_input).expect("valid json input");
    merged_opencode_config_into(&mut map, &base_params, false);
    let reserialized = serde_json::to_string(&Value::Object(map)).expect("serialize");
    let reparsed: Map<String, Value> = serde_json::from_str(&reserialized).expect("reparse");
    let perm_obj = reparsed["permission"].as_object().expect("permission map");
    let keys: Vec<&str> = perm_obj.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["bash*", "bash", "execute"]);
    assert_eq!(perm_obj["execute"].as_str(), Some("deny"));
    assert_eq!(
        reparsed["experimental"]["full_codemode"].as_bool(),
        Some(true)
    );

    // Explicit caller `"experimental": { "full_codemode": false }` opt-out is preserved when
    // `no_code_mode == false`.
    let mut explicit_partial: Map<String, Value> = serde_json::from_value(json!({
        "experimental": {
            "full_codemode": false,
            "subagent_depth": 2
        }
    }))
    .expect("json object");
    merged_opencode_config_into(&mut explicit_partial, &base_params, true);
    assert_eq!(
        explicit_partial["experimental"]["full_codemode"].as_bool(),
        Some(false)
    );
    assert_eq!(
        explicit_partial["experimental"]["subagent_depth"].as_u64(),
        Some(2)
    );

    // 2. `--no-bypass --no-code-mode` preserves object-form `permission["*"]` AND rule order,
    // appending `"execute": "deny"` at the end for last-match-wins evaluation.
    let wildcard_obj_input = r#"{
            "permission": {
                "*": { "*.env": "deny", "*": "ask" },
                "bash*": "allow",
                "bash": "deny"
            }
        }"#;
    let mut map_both: Map<String, Value> =
        serde_json::from_str(wildcard_obj_input).expect("valid wildcard object input");
    let mut params_both = base_params.clone();
    params_both.no_code_mode = true;
    merged_opencode_config_into(&mut map_both, &params_both, false);
    let serialized_both =
        serde_json::to_string_pretty(&Value::Object(map_both)).expect("serialize pretty");
    let reparsed_both: Map<String, Value> =
        serde_json::from_str(&serialized_both).expect("reparse");
    let perm_both = reparsed_both["permission"]
        .as_object()
        .expect("permission map");
    let keys_both: Vec<&str> = perm_both.keys().map(String::as_str).collect();
    assert_eq!(keys_both, vec!["*", "bash*", "bash", "execute"]);
    assert_eq!(perm_both["*"], json!({ "*.env": "deny", "*": "ask" }));
    assert_eq!(perm_both["execute"].as_str(), Some("deny"));
}

#[test]
fn opencode_uninstall_leaves_unmanaged_files_unchanged_and_reverts_only_managed_fields() {
    let tmp = std::env::temp_dir().join(format!(
        "liftgate-oc-uninstall-test-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&tmp).expect("create temp dir");
    let state_paths = StatePaths::resolve(Some(tmp.join("state"))).expect("state paths");

    // 1. Unmanaged handwritten `opencode.json` (even with custom `provider.agy`, `execute: deny`,
    // and JSONC comments) MUST remain byte-for-byte untouched on `--uninstall`.
    let unmanaged_path = tmp.join("unmanaged-opencode.json");
    let handwritten = "{\n  // Handwritten user OpenCode config\n  \"model\": \"agy/custom\",\n  \"provider\": {\n    \"agy\": {\n      \"npm\": \"@ai-sdk/openai-compatible\",\n      \"name\": \"My Custom Gateway\",\n      \"options\": { \"baseURL\": \"http://127.0.0.1:4000/v1\" }\n    }\n  },\n  \"permission\": {\n    \"*\": \"allow\",\n    \"execute\": \"deny\",\n  }\n}\n";
    fs::write(&unmanaged_path, handwritten).expect("write handwritten config");

    let removed_no_state =
        uninstall_opencode_config(&unmanaged_path).expect("uninstall without state");
    assert!(!removed_no_state);
    assert_eq!(
        fs::read_to_string(&unmanaged_path).expect("read after no-state uninstall"),
        handwritten
    );

    let removed_with_state =
        uninstall_opencode_config_with_state(Some(&state_paths), &unmanaged_path)
            .expect("uninstall with state");
    assert!(!removed_with_state);
    assert_eq!(
        fs::read_to_string(&unmanaged_path).expect("read after state uninstall"),
        handwritten
    );

    // 2. Managed file with pre-existing user `execute: "deny"` and `bash*` -> `bash` order:
    // syncing with `--no-code-mode` and then uninstalling restores `execute: "deny"` while
    // removing Liftgate's `"*": "allow"`, `provider.agy`, `model`, and `small_model`, and
    // preserves any user-modified `model` if edited after sync.
    let managed_path = tmp.join("managed-opencode.json");
    let initial_user = r#"{
  "theme": "catppuccin",
  "permission": {
    "bash*": "allow",
    "bash": "deny",
    "execute": "deny"
  }
}
"#;
    fs::write(&managed_path, initial_user).expect("write initial user config");
    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-4-hydrogen-low".to_owned(),
        no_bypass: false,
        no_code_mode: true,
        discovered_models: Vec::new(),
    };
    write_or_update_opencode_config_with_state(Some(&state_paths), &managed_path, &params, false)
        .expect("sync managed opencode config");

    // Simulate user manually switching `"model"` to `"openrouter/deepseek-r1"` after sync
    let mut edited = read_existing_opencode_json_object(&managed_path).expect("read synced");
    edited.insert(
        "model".to_owned(),
        Value::String("openrouter/deepseek-r1".to_owned()),
    );
    fs::write(
        &managed_path,
        serde_json::to_string_pretty(&Value::Object(edited)).expect("serialize edited"),
    )
    .expect("save user edit");

    let uninstalled = uninstall_opencode_config_with_state(Some(&state_paths), &managed_path)
        .expect("uninstall managed config");
    assert!(uninstalled);
    let after = read_existing_opencode_json_object(&managed_path).expect("read after uninstall");
    assert_eq!(
        after.get("theme").and_then(Value::as_str),
        Some("catppuccin")
    );
    // User's edited `model` preserved; Liftgate's untouched `small_model` and `provider.agy` removed!
    assert_eq!(
        after.get("model").and_then(Value::as_str),
        Some("openrouter/deepseek-r1")
    );
    assert!(after.get("small_model").is_none());
    assert!(after.get("provider").is_none());
    assert!(after.get("experimental").is_none());
    // User's original `execute: "deny"` and `bash*` -> `bash` order preserved, Liftgate's `*` removed!
    let after_perms = after["permission"].as_object().expect("permission object");
    let after_perm_keys: Vec<&str> = after_perms.keys().map(String::as_str).collect();
    assert_eq!(after_perm_keys, vec!["bash*", "bash", "execute"]);
    assert_eq!(after_perms["execute"].as_str(), Some("deny"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn opencode_uninstall_restores_previous_provider_unless_user_changed_it()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = std::env::temp_dir().join(format!(
        "liftgate-oc-provider-test-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir(&tmp)?;
    let state_paths = StatePaths::resolve(Some(tmp.join("state")))?;
    let original = json!({
        "name": "User gateway",
        "options": { "baseURL": "https://gateway.example.invalid/v1", "apiKey": "test-only" }
    });
    let replacement = json!({ "name": "Edited after sync" });
    let mut params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "generated-test-key".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-4-hydrogen-low".to_owned(),
        no_bypass: true,
        no_code_mode: false,
        discovered_models: Vec::new(),
    };

    for (name, before, user_change, expected) in [
        (
            "restore",
            Some(original.clone()),
            None,
            Some(original.clone()),
        ),
        (
            "edit",
            Some(original.clone()),
            Some(Some(replacement.clone())),
            Some(replacement),
        ),
        ("delete", Some(original.clone()), Some(None), None),
        ("absent", None, None, None),
        ("null", Some(Value::Null), None, Some(Value::Null)),
        ("legacy-ledger", Some(original), None, None),
    ] {
        let path = tmp.join(format!("{name}.json"));
        let mut provider = Map::new();
        provider.insert("other".to_owned(), json!({ "name": "Other provider" }));
        if let Some(before) = before {
            provider.insert(OPENCODE_PROVIDER_ID.to_owned(), before);
        }
        fs::write(&path, serde_json::to_vec(&json!({ "provider": provider }))?)?;
        write_or_update_opencode_config_with_state(Some(&state_paths), &path, &params, false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(state_paths.config_sync_ledger_file())?
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A second sync must keep the original provider as the baseline, not the
        // provider generated by the first sync.
        params.api_key.push('x');
        write_or_update_opencode_config_with_state(Some(&state_paths), &path, &params, false)?;
        if let Some(user_change) = user_change {
            let mut config = read_existing_opencode_json_object(&path)?;
            if let Some(Value::Object(providers)) = config.get_mut("provider") {
                if let Some(edited) = user_change {
                    providers.insert(OPENCODE_PROVIDER_ID.to_owned(), edited);
                } else {
                    let _ = remove_key_preserving_order(providers, OPENCODE_PROVIDER_ID);
                }
            }
            fs::write(&path, serde_json::to_vec(&config)?)?;
        }
        if name == "legacy-ledger" {
            let ledger_path = state_paths.config_sync_ledger_file();
            let mut ledger: Value = serde_json::from_slice(&fs::read(&ledger_path)?)?;
            let key = ledger_key_for_path(&path);
            if let Some(Value::Object(record)) = ledger
                .get_mut("opencode")
                .and_then(|entries| entries.get_mut(&key))
            {
                let _ = remove_key_preserving_order(record, "previous_provider_agy");
            }
            write_file_atomic(&ledger_path, &serde_json::to_vec(&ledger)?, true)?;
        }
        assert!(uninstall_opencode_config_with_state(
            Some(&state_paths),
            &path
        )?);
        let config = read_existing_opencode_json_object(&path)?;
        assert_eq!(
            config
                .get("provider")
                .and_then(|p| p.get(OPENCODE_PROVIDER_ID)),
            expected.as_ref(),
            "{name}",
        );
        assert_eq!(
            config.get("provider").and_then(|p| p.get("other")),
            Some(&json!({ "name": "Other provider" })),
        );
        assert!(!state_paths.config_sync_ledger_file().exists());
    }
    fs::remove_dir_all(tmp)?;
    Ok(())
}

#[test]
fn parse_opencode_env_config_content_accepts_jsonc_and_rejects_malformed_or_non_object() {
    assert!(
        parse_opencode_env_config_content(None)
            .expect("unset env")
            .is_empty()
    );
    assert!(
        parse_opencode_env_config_content(Some("  // comment only\n /* block */ "))
            .expect("comment-only env")
            .is_empty()
    );

    let jsonc = "\u{feff}{\n  // Preserve URLs with // and /* inside strings\n  \"provider\": {\n    \"custom\": {\n      \"options\": { \"baseURL\": \"http://127.0.0.1:9000/v1/*keep*/\", },\n    },\n  },\n  /* Multi-line\n     comment */\n  \"permission\": {\n    \"bash*\": \"allow\",\n    \"bash\": \"deny\",\n  },\n}";
    let parsed = parse_opencode_env_config_content(Some(jsonc)).expect("valid JSONC object");
    assert_eq!(
        parsed["provider"]["custom"]["options"]["baseURL"].as_str(),
        Some("http://127.0.0.1:9000/v1/*keep*/")
    );
    let perm_keys: Vec<&str> = parsed["permission"]
        .as_object()
        .expect("permission object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(perm_keys, vec!["bash*", "bash"]);

    assert!(matches!(
        parse_opencode_env_config_content(Some("{ broken json")),
        Err(CliError::InvalidEnvConfigJson {
            var: "OPENCODE_CONFIG_CONTENT",
            ..
        })
    ));
    assert!(matches!(
        parse_opencode_env_config_content(Some("{ /* unclosed comment }")),
        Err(CliError::InvalidEnvConfigJson {
            var: "OPENCODE_CONFIG_CONTENT",
            ..
        })
    ));
    assert!(matches!(
        parse_opencode_env_config_content(Some("[\"not\", \"an\", \"object\"]")),
        Err(CliError::EnvConfigNotObject {
            var: "OPENCODE_CONFIG_CONTENT",
        })
    ));
}
