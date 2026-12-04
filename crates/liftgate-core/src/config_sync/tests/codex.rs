use super::*;

#[test]
fn codex_toml_merge_is_idempotent_keeps_root_before_tables_and_uninstalls_cleanly() {
    let original = "# User header\ncustom_flag = true\nmodel_context_window = 1000000\nmodel_auto_compact_token_limit = 850000\n\n[projects.\"D:\\\\repo\"]\ntrust_level = \"trusted\"\n\n[features]\nfast_mode = true\n\n[mcp_servers.demo]\ncommand = \"npx\"\n";
    let catalog = Path::new(r"C:\Users\alice\.codex\agy-models.json");

    let merged_once = merge_codex_config_toml(
        original,
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        catalog,
        true,
        false,
        false,
    );
    let merged_twice = merge_codex_config_toml(
        &merged_once,
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        catalog,
        true,
        false,
        false,
    );
    assert_eq!(merged_once, merged_twice);

    // Root keys MUST precede the first `[` table header.
    let first_table_pos = merged_twice.find("\n[").unwrap();
    let model_pos = merged_twice
        .find("model = \"gemini-4-carbon-high\"")
        .unwrap();
    assert!(model_pos < first_table_pos);
    assert!(merged_twice.contains("suppress_unstable_features_warning = true"));
    assert!(merged_twice.contains("code_mode = true"));
    assert!(merged_twice.contains("[tools.update_plan]\nenabled = true"));
    assert!(merged_twice.contains("fast_mode = true"));
    assert!(merged_twice.contains("C:/Users/alice/.codex/agy-models.json"));
    assert!(merged_twice.contains("[mcp_servers.demo]"));
    assert!(merged_twice.contains("custom_flag = true"));
    assert!(!merged_twice.contains("model_context_window"));
    assert!(!merged_twice.contains("model_auto_compact_token_limit"));

    let stripped = strip_codex_config_toml(&merged_twice);
    assert!(!stripped.contains("[model_providers.agy]"));
    assert!(!stripped.contains("model_provider"));
    assert!(!stripped.contains("suppress_unstable_features_warning"));
    assert!(!stripped.contains("code_mode"));
    assert!(!stripped.contains("update_plan"));
    assert!(stripped.contains("fast_mode = true"));
    assert!(stripped.contains("custom_flag = true"));
    assert!(stripped.contains("[mcp_servers.demo]"));

    // Explicit user opt-out (`[tools.update_plan]\nenabled = false` or inline `[tools]`) is respected.
    let user_disabled = "[tools.update_plan]\nenabled = false\n";
    let merged_disabled = merge_codex_config_toml(
        user_disabled,
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        catalog,
        true,
        false,
        false,
    );
    assert!(merged_disabled.contains("[tools.update_plan]\nenabled = false"));
    assert!(!merged_disabled.contains("enabled = true"));
    let stripped_disabled = strip_codex_config_toml(&merged_disabled);
    assert!(stripped_disabled.contains("[tools.update_plan]\nenabled = false"));

    let inline_tools = "[tools]\nupdate_plan = { enabled = false }\n";
    let merged_inline = merge_codex_config_toml(
        inline_tools,
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        catalog,
        true,
        false,
        false,
    );
    assert!(merged_inline.contains("update_plan = { enabled = false }"));
    assert!(!merged_inline.contains("[tools.update_plan]"));

    // Root-level dotted `tools.update_plan.enabled = false` and inline `tools = { ... }`
    // must never append a conflicting `[tools.update_plan]` table.
    for root_tools in [
        "tools.update_plan.enabled = false\n",
        "\"tools\".\"update_plan\".enabled = false\n",
        "tools = { update_plan = { enabled = false } }\n",
        "tools = { web_search = true }\n",
    ] {
        let merged_root = merge_codex_config_toml(
            root_tools,
            "http://127.0.0.1:8787",
            "gemini-4-carbon-high",
            catalog,
            true,
            false,
            false,
        );
        assert!(
            !merged_root.contains("[tools.update_plan]"),
            "root tools declaration must suppress [tools.update_plan] table:\n{merged_root}"
        );
        let isolated_root = merge_isolated_codex_app_config_toml(
            root_tools,
            "http://127.0.0.1:8787",
            "gemini-4-carbon-high",
            catalog,
            "local-agy",
            false,
            false,
            false,
        );
        assert!(
            !isolated_root.contains("[tools.update_plan]"),
            "isolated app config must suppress [tools.update_plan] table:\n{isolated_root}"
        );
    }
}

#[test]
fn relative_project_dir_resolves_to_absolute_codex_catalog_path() {
    let (_, catalog) = resolve_codex_paths(false, Some(Path::new("."))).unwrap();
    assert!(catalog.is_absolute());
}

#[test]
fn isolated_codex_app_toml_forces_file_apikey_auth_and_strips_conflicting_user_auth_keys() {
    let user_toml = "\
# User settings
custom_flag = true
cli_auth_credentials_store = \"keyring\"
forced_login_method = \"chatgpt\"
forced_chatgpt_workspace_id = \"ws-123\"
check_for_update_on_startup = true
openai_base_url = \"https://example.invalid/v1\"
profile = \"work\"

[features]
apps = true
remote_control = true
in_app_updates = true
remote_plugin = true
recommended_plugins = true
fast_mode = true

[marketplaces.openai-bundled]
source = \"C:\\\\Users\\\\alice\\\\.codex\\\\.tmp\\\\bundled-marketplaces\\\\openai-bundled\"

[marketplaces.openai-primary-runtime]
source = \"C:\\\\Users\\\\alice\\\\.cache\\\\codex-runtimes\\\\codex-primary-runtime\"

[model_providers.agy.auth]
command = \"echo bad\"

[mcp_servers.demo]
command = \"npx\"
";
    let catalog = Path::new(r"C:\Users\alice\.liftgate\desktop\sessions\s1\agy-models.json");
    let rendered = merge_isolated_codex_app_config_toml(
        user_toml,
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        catalog,
        "local-agy",
        false,
        false,
        false,
    );
    let rendered_again = merge_isolated_codex_app_config_toml(
        &rendered,
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        catalog,
        "local-agy",
        false,
        false,
        false,
    );
    assert_eq!(rendered, rendered_again);
    assert!(rendered.contains("cli_auth_credentials_store = \"file\""));
    assert!(rendered.contains("forced_login_method = \"api\""));
    assert!(rendered.contains("check_for_update_on_startup = false"));
    assert!(rendered.contains("requires_openai_auth = false"));
    assert!(rendered.contains("experimental_bearer_token = \"local-agy\""));
    assert!(rendered.contains("apps = false"));
    assert!(rendered.contains("remote_control = false"));
    assert!(rendered.contains("in_app_updates = false"));
    assert!(rendered.contains("remote_plugin = false"));
    assert!(rendered.contains("recommended_plugins = false"));
    assert!(rendered.contains("[tools.update_plan]\nenabled = true"));
    assert!(rendered.contains("fast_mode = true"));
    assert!(rendered.contains("[marketplaces.openai-primary-runtime]"));
    assert!(rendered.contains("[mcp_servers.demo]"));
    assert!(!rendered.contains("keyring"));
    assert!(!rendered.contains("forced_chatgpt_workspace_id"));
    assert!(!rendered.contains("check_for_update_on_startup = true"));
    assert!(!rendered.contains("openai_base_url"));
    assert!(!rendered.contains("profile ="));
    assert!(!rendered.contains("[marketplaces.openai-bundled]"));
    assert!(!rendered.contains("[model_providers.agy.auth]"));
    assert!(!rendered.contains("apps = true"));
    assert!(!rendered.contains("remote_control = true"));
    assert!(!rendered.contains("in_app_updates = true"));
    assert!(!rendered.contains("remote_plugin = true"));
    assert!(!rendered.contains("recommended_plugins = true"));

    let catalog_json: Value = serde_json::from_slice(
        &build_offline_codex_catalog_bytes_with_mode(
            &[DiscoveredModel {
                id: "gemini-4-carbon-high".to_owned(),
                display_name: "Gemini 4 Carbon (High)".to_owned(),
                context_window: 500_000,
                auto_compact_token_limit: 425_000,
                ..Default::default()
            }],
            "gemini-4-carbon-high",
            None,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        catalog_json["models"][0]["default_reasoning_summary"],
        "auto"
    );
}

#[test]
fn codex_provider_only_preserves_existing_root_provider_models_and_features() {
    let existing = "\
model_provider = \"openai\"
model = \"gpt-5.4\"
approval_policy = \"on-request\"
sandbox_mode = \"workspace-write\"

[features]
code_mode = false
custom_feature = true

[profiles.work]
model = \"o3\"

[model_providers.agy]
name = \"Old\"
base_url = \"http://127.0.0.1:9999/v1\"
";
    let once = merge_codex_provider_only_toml(existing, "http://127.0.0.1:8787", false);
    let twice = merge_codex_provider_only_toml(&once, "http://127.0.0.1:8787", false);
    assert_eq!(once, twice);

    assert!(once.contains("model_provider = \"openai\""));
    assert!(once.contains("model = \"gpt-5.4\""));
    assert!(once.contains("approval_policy = \"on-request\""));
    assert!(once.contains("code_mode = false"));
    assert!(once.contains("custom_feature = true"));
    assert!(once.contains("[profiles.work]"));
    assert!(once.contains("[model_providers.agy]"));
    assert!(once.contains("base_url = \"http://127.0.0.1:8787/v1\""));
    assert!(!once.contains("127.0.0.1:9999"));
    assert!(!once.contains("model_catalog_json"));
    assert!(!once.contains("[tools.update_plan]"));
}

#[test]
fn cc_switch_export_renders_valid_json_without_mutating_disk() {
    let rendered = render_cc_switch_codex_export(
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        "local-agy",
        false,
    )
    .expect("render cc-switch export");
    let parsed: Value = serde_json::from_str(&rendered).expect("valid JSON");
    assert_eq!(parsed["app"], "codex");
    assert_eq!(parsed["name"], "Liftgate");
    assert_eq!(
        parsed["settingsConfig"]["auth"]["OPENAI_API_KEY"],
        "local-agy"
    );
    let cfg = parsed["settingsConfig"]["config"]
        .as_str()
        .expect("toml config");
    assert!(cfg.contains("model_provider = \"agy\""));
    assert!(cfg.contains("base_url = \"http://127.0.0.1:8787/v1\""));
}

#[tokio::test]
async fn execute_config_sync_provider_only_and_export_cc_switch_preserve_existing_dir() {
    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let guard = TempDirGuard(
        std::env::temp_dir().join(format!("liftgate-pr7-test-{}", uuid::Uuid::new_v4())),
    );
    let temp = &guard.0;
    let project = temp.join("proj");
    std::fs::create_dir_all(project.join(".codex")).unwrap();
    let cfg_path = project.join(".codex").join("config.toml");
    let original = "model_provider = \"openai\"\nmodel = \"gpt-5.4\"\n";
    std::fs::write(&cfg_path, original).unwrap();

    let state_paths = crate::state::StatePaths::resolve(Some(temp.join("state"))).unwrap();

    // 1. --export-cc-switch leaves config.toml untouched and creates no liftgate-models.json
    let mut export_args = crate::cli::ConfigArgs::default_local();
    export_args.target = crate::cli::ConfigTarget::Codex;
    export_args.dir = Some(project.clone());
    export_args.offline = true;
    export_args.export_cc_switch = true;
    let export_out = crate::config_sync::execute_config_sync(&state_paths, &export_args)
        .await
        .unwrap();
    assert_eq!(export_out.results[0].action, "exported");
    assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), original);
    assert!(!project.join(".codex").join("liftgate-models.json").exists());

    // 2. --provider-only writes only [model_providers.agy] and preserves root settings + skips catalog
    let mut po_args = crate::cli::ConfigArgs::default_local();
    po_args.target = crate::cli::ConfigTarget::Codex;
    po_args.dir = Some(project.clone());
    po_args.offline = true;
    po_args.provider_only = true;
    let po_out = crate::config_sync::execute_config_sync(&state_paths, &po_args)
        .await
        .unwrap();
    assert_eq!(po_out.results[0].action, "synced");
    let after = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(after.contains("model_provider = \"openai\""));
    assert!(after.contains("model = \"gpt-5.4\""));
    assert!(after.contains("[model_providers.agy]"));
    assert!(!project.join(".codex").join("liftgate-models.json").exists());
}
