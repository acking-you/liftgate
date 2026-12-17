use super::*;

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
    assert!(synced_patch.contains("id: tool-registry-native\n  disabled: true"));
    assert!(synced_patch.contains("id: tool-registry-ptc\n  disabled: false"));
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
