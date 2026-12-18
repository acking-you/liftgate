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
        let policy = "approval_policy = \"on-request\"\nsandbox_mode = \"read-only\"\n";
        let isolated_root = merge_isolated_codex_app_config_toml(
            &format!("{policy}{root_tools}"),
            "http://127.0.0.1:8787",
            "gemini-4-carbon-high",
            catalog,
            true,
            false,
            false,
        )
        .unwrap();
        assert!(policy.lines().all(|line| isolated_root.contains(line)));
        assert_eq!(isolated_root.matches("[tools.update_plan]").count(), 1);
        if root_tools.contains("enabled = false") {
            assert!(isolated_root.contains("[tools.update_plan]\nenabled = false"));
        }
    }
}
