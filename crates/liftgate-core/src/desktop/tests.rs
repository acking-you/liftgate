use super::*;

#[test]
fn seed_ephemeral_codex_home_preserves_source_dir_and_never_copies_chatgpt_oauth_tokens() {
    // A relative --state-dir must generate a catalog path usable from the app's own cwd.
    let tmp = PathBuf::from(format!("lg-codex-app-seed-{}", Uuid::new_v4()));
    let fake_user_codex = tmp.join("dot-codex");
    let ephemeral_home = tmp.join("ephemeral-home");
    fs::create_dir_all(&fake_user_codex).unwrap();

    let original_config = "model = \"gpt-5\"\ncli_auth_credentials_store = \"keyring\"\nforced_login_method = \"chatgpt\"\n\n[mcp_servers.demo]\ncommand = \"npx\"\n";
    let original_oauth = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"secret-user-oauth","account_id":"acct_real"}}"#;
    fs::write(fake_user_codex.join("config.toml"), original_config).unwrap();
    fs::write(fake_user_codex.join("auth.json"), original_oauth).unwrap();
    fs::write(fake_user_codex.join("AGENTS.md"), "# User rules\n").unwrap();

    seed_ephemeral_codex_home(
        &ephemeral_home,
        Some(&fake_user_codex),
        "http://127.0.0.1:8787",
        "gemini-4-carbon-high",
        "agy-local",
        b"{\"models\":[]}\n",
        false,
        false,
        false,
    )
    .unwrap();

    // Original `~/.codex` must remain 100% untouched (zero pollution).
    assert_eq!(
        fs::read_to_string(fake_user_codex.join("config.toml")).unwrap(),
        original_config
    );
    assert_eq!(
        fs::read_to_string(fake_user_codex.join("auth.json")).unwrap(),
        original_oauth
    );
    assert!(!fake_user_codex.join("agy-models.json").exists());

    // Ephemeral CODEX_HOME gets isolated API-key config/auth and never leaks ChatGPT OAuth.
    let merged = fs::read_to_string(ephemeral_home.join("config.toml")).unwrap();
    assert!(merged.contains("model_provider = \"agy\""));
    assert!(merged.contains("model = \"gemini-4-carbon-high\""));
    assert!(merged.contains("cli_auth_credentials_store = \"file\""));
    assert!(merged.contains("forced_login_method = \"api\""));
    assert!(merged.contains("requires_openai_auth = false"));
    assert!(merged.contains("experimental_bearer_token = \"agy-local\""));
    assert!(merged.contains("remote_control = false"));
    assert!(merged.contains("[mcp_servers.demo]"));
    assert!(!merged.contains("keyring"));

    let catalog_value = merged
        .lines()
        .find_map(|line| line.strip_prefix("model_catalog_json = "))
        .unwrap();
    let catalog: String = serde_json::from_str(catalog_value).unwrap();
    assert_eq!(
        Path::new(&catalog),
        dunce::canonicalize(&ephemeral_home)
            .unwrap()
            .join("agy-models.json")
    );

    let written_auth: Value =
        serde_json::from_slice(&fs::read(ephemeral_home.join("auth.json")).unwrap()).unwrap();
    assert_eq!(
        written_auth,
        json!({
            "auth_mode": "apikey",
            "OPENAI_API_KEY": "agy-local",
        })
    );
    assert!(ephemeral_home.join("agy-models.json").is_file());
    assert!(ephemeral_home.join("AGENTS.md").is_file());

    let _ = fs::remove_dir_all(&tmp);
}
