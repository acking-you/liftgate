use super::*;

#[test]
fn omp_global_models_and_config_sync_and_uninstall_restore_displaced_agy_provider() {
    let tmp_root =
        std::env::temp_dir().join(format!("liftgate-omp-global-test-{}", uuid::Uuid::new_v4()));
    let state_paths = StatePaths::resolve(Some(tmp_root.join("state"))).unwrap();
    let agent_dir = tmp_root.join("omp-agent");
    fs::create_dir_all(&agent_dir).unwrap();
    let paths = OmpResolvedPaths {
        config_path: agent_dir.join("config.yml"),
        auxiliary_path: agent_dir.join("models.yml"),
    };

    let initial_models = "\
# User custom models.yml
providers:
  ollama:
    baseUrl: http://127.0.0.1:11434/v1
    api: openai-completions
  agy:
    baseUrl: https://custom-agy.internal/v1
    apiKey: user-original-secret
    api: openai-responses
";
    let initial_config = "\
# User global config
theme: nord
modelRoles:
  default: anthropic/claude-sonnet-4-6
  advisor: openai/o3
tools:
  approvalMode: write
";
    fs::write(&paths.auxiliary_path, initial_models).unwrap();
    fs::write(&paths.config_path, initial_config).unwrap();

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
                id: "claude-opus-4-6-thinking".to_owned(),
                display_name: "Claude Opus 4.6 (Thinking)".to_owned(),
                context_window: 200_000,
                auto_compact_token_limit: 170_000,
                ..Default::default()
            },
        ],
    };

    // Sync twice to verify idempotency and preservation of the pre-sync displaced `agy:` block.
    write_or_update_omp_config_with_state(Some(&state_paths), true, &paths, &params, false)
        .unwrap();
    write_or_update_omp_config_with_state(Some(&state_paths), true, &paths, &params, false)
        .unwrap();

    let synced_models = fs::read_to_string(&paths.auxiliary_path).unwrap();
    let synced_cfg = fs::read_to_string(&paths.config_path).unwrap();
    assert!(synced_models.contains("# User custom models.yml"));
    assert!(synced_models.contains("http://127.0.0.1:11434/v1"));
    assert!(synced_models.contains("http://127.0.0.1:8787/v1"));
    assert!(synced_models.contains("preferWebsockets: false"));
    assert!(synced_models.contains("contextWindow: 500000"));
    assert!(synced_models.contains("contextWindow: 200000"));
    assert!(!synced_models.contains("user-original-secret"));

    assert!(synced_cfg.contains("theme: nord"));
    assert!(synced_cfg.contains("default: agy/gemini-4-carbon-high"));
    assert!(synced_cfg.contains("smol: agy/gemini-3.8-flash-low"));
    assert!(synced_cfg.contains("advisor: openai/o3"));
    assert!(synced_cfg.contains("approvalMode: yolo"));

    let removed = uninstall_omp_config_with_state(Some(&state_paths), true, &paths).unwrap();
    assert!(removed);

    let restored_models = fs::read_to_string(&paths.auxiliary_path).unwrap();
    let restored_cfg = fs::read_to_string(&paths.config_path).unwrap();
    assert!(restored_models.contains("https://custom-agy.internal/v1"));
    assert!(restored_models.contains("user-original-secret"));
    assert!(restored_models.contains("http://127.0.0.1:11434/v1"));
    assert!(restored_cfg.contains("theme: nord"));
    assert!(restored_cfg.contains("default: anthropic/claude-sonnet-4-6"));
    assert!(restored_cfg.contains("advisor: openai/o3"));
    assert!(restored_cfg.contains("approvalMode: write"));
    assert!(!restored_cfg.contains("agy/gemini-4-carbon-high"));

    let _ = fs::remove_dir_all(&tmp_root);
}

#[test]
fn omp_project_local_sync_writes_provider_ts_preserves_extensions_and_cleans_up() {
    let tmp_root =
        std::env::temp_dir().join(format!("liftgate-omp-local-test-{}", uuid::Uuid::new_v4()));
    let state_paths = StatePaths::resolve(Some(tmp_root.join("state"))).unwrap();
    let proj_dir = tmp_root.join("proj");
    fs::create_dir_all(proj_dir.join(".omp")).unwrap();
    let paths = resolve_omp_paths(false, Some(&proj_dir)).unwrap();
    fs::write(&paths.config_path, "extensions:\n  - ./.omp/user-ext.ts\n").unwrap();

    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "local-agy".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: true,
        no_code_mode: true,
        discovered_models: Vec::new(),
    };

    write_or_update_omp_config_with_state(Some(&state_paths), false, &paths, &params, false)
        .unwrap();
    let cfg_text = fs::read_to_string(&paths.config_path).unwrap();
    let ext_ts = fs::read_to_string(&paths.auxiliary_path).unwrap();
    assert!(cfg_text.contains("./.omp/user-ext.ts"));
    assert!(cfg_text.contains(OMP_LOCAL_EXTENSION_REL_PATH));
    assert!(cfg_text.contains("approvalMode: always-ask"));
    assert!(cfg_text.contains("py: false"));
    assert!(cfg_text.contains("js: false"));
    assert!(ext_ts.contains("pi.registerProvider(\"agy\""));

    let removed = uninstall_omp_config_with_state(Some(&state_paths), false, &paths).unwrap();
    assert!(removed);
    assert!(!paths.auxiliary_path.exists());
    let restored_cfg = fs::read_to_string(&paths.config_path).unwrap();
    assert!(restored_cfg.contains("./.omp/user-ext.ts"));
    assert!(!restored_cfg.contains(OMP_LOCAL_EXTENSION_REL_PATH));
    assert!(!restored_cfg.contains("modelRoles:"));

    let _ = fs::remove_dir_all(&tmp_root);
}

#[test]
fn pi_global_and_local_sync_respect_print_only_models_schema_and_ledger_uninstall() {
    let tmp_root =
        std::env::temp_dir().join(format!("liftgate-pi-sync-test-{}", uuid::Uuid::new_v4()));
    let state_paths = StatePaths::resolve(Some(tmp_root.join("state"))).unwrap();
    let agent_dir = tmp_root.join("pi-agent");
    fs::create_dir_all(&agent_dir).unwrap();

    let global_paths = PiResolvedPaths {
        config_path: agent_dir.join("settings.json"),
        auxiliary_path: agent_dir.join("models.json"),
    };
    fs::write(
        &global_paths.config_path,
        "{\n  \"defaultProvider\": \"anthropic\",\n  \"defaultModel\": \"claude-sonnet-4-6\",\n  \"theme\": \"dark\"\n}\n",
    )
    .unwrap();
    fs::write(
        &global_paths.auxiliary_path,
        "{\n  \"providers\": {\n    \"ollama\": { \"baseUrl\": \"http://127.0.0.1:11434/v1\" }\n  }\n}\n",
    )
    .unwrap();

    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "secret-pi-token".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: false,
        no_code_mode: false,
        discovered_models: Vec::new(),
    };

    // `--print` must render preview without mutating disk or creating ledger state.
    let preview = write_or_update_pi_config_with_state(
        Some(&state_paths),
        true,
        &global_paths,
        &params,
        true,
    )
    .unwrap();
    assert!(preview.contains("\"defaultProvider\": \"agy\""));
    assert!(!preview.contains("secret-pi-token"));
    assert!(!state_paths.config_sync_ledger_file().exists());
    assert!(
        fs::read_to_string(&global_paths.config_path)
            .unwrap()
            .contains("\"anthropic\"")
    );

    write_or_update_pi_config_with_state(Some(&state_paths), true, &global_paths, &params, false)
        .unwrap();
    let settings_val: Value =
        serde_json::from_str(&fs::read_to_string(&global_paths.config_path).unwrap()).unwrap();
    assert_eq!(settings_val["defaultProvider"], "agy");
    assert_eq!(settings_val["defaultModel"], "gemini-4-carbon-high");
    assert_eq!(settings_val["defaultTools"], json!(["+codemode"]));
    assert_eq!(settings_val["theme"], "dark");

    let models_val: Value =
        serde_json::from_str(&fs::read_to_string(&global_paths.auxiliary_path).unwrap()).unwrap();
    let agy_prov = &models_val["providers"]["agy"];
    assert_eq!(agy_prov["api"], "openai-responses");
    assert_eq!(agy_prov["compat"]["sessionAffinityFormat"], "openai");
    assert!(agy_prov.get("preferWebsockets").is_none());
    assert!(agy_prov["models"][0].get("thinking").is_none());
    assert_eq!(
        models_val["providers"]["ollama"]["baseUrl"],
        "http://127.0.0.1:11434/v1"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&global_paths.auxiliary_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let removed = uninstall_pi_config_with_state(Some(&state_paths), true, &global_paths).unwrap();
    assert!(removed);
    let restored_settings: Value =
        serde_json::from_str(&fs::read_to_string(&global_paths.config_path).unwrap()).unwrap();
    assert_eq!(restored_settings["defaultProvider"], "anthropic");
    assert_eq!(restored_settings["defaultModel"], "claude-sonnet-4-6");
    assert!(restored_settings.get("defaultTools").is_none());
    assert_eq!(restored_settings["theme"], "dark");

    let restored_models: Value =
        serde_json::from_str(&fs::read_to_string(&global_paths.auxiliary_path).unwrap()).unwrap();
    assert!(restored_models["providers"].get("agy").is_none());
    assert_eq!(
        restored_models["providers"]["ollama"]["baseUrl"],
        "http://127.0.0.1:11434/v1"
    );

    // Local project sync writes `.pi/settings.json` + `.pi/extensions/liftgate-agy-provider.ts` and cleans up cleanly.
    let proj_dir = tmp_root.join("proj");
    fs::create_dir_all(&proj_dir).unwrap();
    let local_paths = resolve_pi_paths(false, Some(&proj_dir)).unwrap();
    write_or_update_pi_config_with_state(Some(&state_paths), false, &local_paths, &params, false)
        .unwrap();
    let extension = fs::read_to_string(&local_paths.auxiliary_path).unwrap();
    assert!(extension.starts_with(PI_MANAGED_EXTENSION_SENTINEL));
    assert!(extension.contains("$LIFTGATE_PI_API_KEY"));
    assert!(!extension.contains("secret-pi-token"));
    assert!(uninstall_pi_config_with_state(Some(&state_paths), false, &local_paths).unwrap());
    assert!(!local_paths.config_path.exists());
    assert!(!local_paths.auxiliary_path.exists());

    let _ = fs::remove_dir_all(&tmp_root);
}

#[test]
fn dsh_global_and_local_sync_preserve_user_patches_enforce_0600_credentials_and_restore() {
    let tmp_root =
        std::env::temp_dir().join(format!("liftgate-dsh-sync-test-{}", uuid::Uuid::new_v4()));
    let state_paths = StatePaths::resolve(Some(tmp_root.join("state"))).unwrap();
    let dsh_home = tmp_root.join("dsh-home");
    fs::create_dir_all(&dsh_home).unwrap();

    let global_paths = DshResolvedPaths {
        config_path: dsh_home.join("cordis.patch.yml"),
        credentials_path: Some(dsh_home.join(".credentials.yaml")),
    };
    let user_patch = "- id: custom-plugin\n  config:\n    foo: bar\n";
    let user_creds = "version: 1\nrefs:\n  DEEPSEEK_API_KEY: \"sk-user-orig\"\n  LIFTGATE_API_KEY: \"old-gateway-key\"\n";
    fs::write(&global_paths.config_path, user_patch).unwrap();
    write_file_atomic(
        global_paths.credentials_path.as_deref().unwrap(),
        user_creds.as_bytes(),
        true,
    )
    .unwrap();

    let params = HarnessSyncParams {
        gateway_base_url: "http://127.0.0.1:8787".to_owned(),
        api_key: "lg:dsh#secret".to_owned(),
        primary_model: "gemini-4-carbon-high".to_owned(),
        fast_model: "gemini-3.8-flash-low".to_owned(),
        no_bypass: false,
        no_code_mode: false,
        discovered_models: Vec::new(),
    };

    // `--print` never leaks raw API keys or mutates existing files.
    let preview = write_or_update_dsh_config_with_state(
        Some(&state_paths),
        true,
        &global_paths,
        &params,
        true,
        true,
    )
    .unwrap();
    assert!(preview.contains("id: llm-pi-ai"));
    assert!(!preview.contains("lg:dsh#secret"));
    assert_eq!(
        fs::read_to_string(&global_paths.config_path).unwrap(),
        user_patch
    );

    write_or_update_dsh_config_with_state(
        Some(&state_paths),
        true,
        &global_paths,
        &params,
        true,
        false,
    )
    .unwrap();
    let synced_patch = fs::read_to_string(&global_paths.config_path).unwrap();
    assert!(synced_patch.contains("id: custom-plugin"));
    assert!(synced_patch.contains("id: llm-pi-ai"));
    assert!(synced_patch.contains("id: tool-executor-ptc"));
    assert_eq!(
        inspect_dsh_default_model(&synced_patch).as_deref(),
        Some("agy/gemini-4-carbon-high")
    );

    let creds_path = global_paths.credentials_path.as_deref().unwrap();
    let synced_creds = fs::read_to_string(creds_path).unwrap();
    assert!(synced_creds.starts_with("version: 1\n"));
    assert!(synced_creds.contains("DEEPSEEK_API_KEY: \"sk-user-orig\""));
    assert!(synced_creds.contains("LIFTGATE_API_KEY: \"lg:dsh#secret\""));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(creds_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let changed_credentials = synced_creds.replace("sk-user-orig", "sk-user-rotated")
        + "records:\n  llm-pi-ai/example:\n    kind: api-key\n    key: independently-added\n";
    write_file_atomic(creds_path, changed_credentials.as_bytes(), true).unwrap();
    assert!(uninstall_dsh_config_with_state(Some(&state_paths), &global_paths).unwrap());
    assert_eq!(
        fs::read_to_string(&global_paths.config_path).unwrap(),
        user_patch
    );
    assert_eq!(
        fs::read_to_string(creds_path).unwrap(),
        changed_credentials.replace("lg:dsh#secret", "old-gateway-key")
    );

    // A newly created credential file may gain unrelated refs while Liftgate is installed.
    fs::remove_file(creds_path).unwrap();
    write_or_update_dsh_config_with_state(
        Some(&state_paths),
        true,
        &global_paths,
        &params,
        true,
        false,
    )
    .unwrap();
    let mut credentials = fs::read_to_string(creds_path).unwrap();
    credentials.push_str("  DEEPSEEK_API_KEY: added-after-sync\n");
    write_file_atomic(creds_path, credentials.as_bytes(), true).unwrap();
    assert!(uninstall_dsh_config_with_state(Some(&state_paths), &global_paths).unwrap());
    assert!(
        fs::read_to_string(creds_path)
            .unwrap()
            .contains("DEEPSEEK_API_KEY: added-after-sync")
    );

    let local_paths = resolve_dsh_paths(false, Some(&tmp_root)).unwrap();
    let patch = write_or_update_dsh_config_with_state(
        Some(&state_paths),
        false,
        &local_paths,
        &params,
        true,
        false,
    )
    .unwrap();
    assert!(patch.contains("LIFTGATE_DSH_API_KEY"));
    assert!(!patch.contains("lg:dsh#secret"));
    assert!(uninstall_dsh_config_with_state(Some(&state_paths), &local_paths).unwrap());
    assert!(!local_paths.config_path.exists());

    let _ = fs::remove_dir_all(&tmp_root);
}
