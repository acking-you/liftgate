use super::*;

#[test]
fn seed_ephemeral_codex_home_preserves_source_dir_and_never_copies_chatgpt_oauth_tokens() {
    // A relative --state-dir must generate a catalog path usable from the app's own cwd.
    let tmp = PathBuf::from(format!("lg-codex-app-seed-{}", Uuid::new_v4()));
    let fake_user_codex = tmp.join("dot-codex");
    let ephemeral_home = tmp.join("ephemeral-home");
    fs::create_dir_all(&fake_user_codex).unwrap();

    let original_config = "model = \"gpt-5\"\ncli_auth_credentials_store = \"keyring\"\nforced_login_method = \"chatgpt\"\n\n[mcp_servers.demo]\ncommand = \"npx\"\n[model_providers.\"private-gateway\"]\nexperimental_bearer_token = \"native-secret\"\n[profiles.work]\nmodel_provider = \"private-gateway\"\n";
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
    assert!(merged.contains("web_search = \"live\""));
    assert!(merged.contains("model = \"gemini-4-carbon-high\""));
    assert!(merged.contains("cli_auth_credentials_store = \"file\""));
    assert!(merged.contains("forced_login_method = \"api\""));
    assert!(merged.contains("requires_openai_auth = false"));
    assert!(merged.contains("env_key = \"AGY_GATEWAY_API_KEY\""));
    assert!(!merged.contains("agy-local"));
    assert!(!merged.contains("experimental_bearer_token"));
    assert!(!merged.contains("private-gateway"));
    assert!(merged.contains("approval_policy = \"never\""));
    assert!(merged.contains("approvals_reviewer = \"user\""));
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

    // An installed desktop tool survives restart without retaining grants,
    // connector credentials or a launch-scoped endpoint.
    let plugin = r#"[plugins."computer-use@openai-bundled"]
enabled = true
[plugins."untrusted@somewhere"]
enabled = true
[computer_use.macos.bundle_ids]
"test.app" = "allow"
"#;
    fs::write(
        ephemeral_home.join("config.toml"),
        format!("{merged}\n{plugin}"),
    )
    .unwrap();
    liftgate_codex_home::remember_desktop_plugins(&ephemeral_home).unwrap();
    let prefs = fs::read_to_string(ephemeral_home.join("liftgate-desktop-plugins.toml")).unwrap();
    assert!(prefs.contains("computer-use@openai-bundled"));
    for excluded in [
        "test.app",
        "untrusted",
        "127.0.0.1",
        "agy-local",
        "mcp_servers",
    ] {
        assert!(!prefs.contains(excluded));
    }
    let example = "Use this TOML example\n[features]\ncode_mode = false\n[model_providers.agy]\nname = \"Demo\"\n";
    let source = format!(
        "web_search = 'disabled'\ndeveloper_instructions = \"\"\"\n{example}\"\"\"\n{original_config}"
    );
    fs::write(fake_user_codex.join("config.toml"), &source).unwrap();
    let settings = liftgate_codex_home::DesktopConfig {
        gateway_base_url: "http://127.0.0.1:8787",
        primary_model: "gemini-4-carbon-high",
        catalog_path: &ephemeral_home.join("agy-models.json"),
        no_bypass: true,
        approve_for_me: false,
        no_code_mode: false,
        code_mode_only: false,
    };
    settings
        .write_with_images(
            Some(&fake_user_codex),
            &ephemeral_home,
            Some(("/bin/lg", &["mcp".into(), "--images-only".into()])),
        )
        .unwrap();
    let restored = fs::read_to_string(ephemeral_home.join("config.toml")).unwrap();
    assert!(
        restored.contains("[mcp_servers.liftgate_images]") && restored.contains("--images-only")
    );
    assert!(!restored.contains("native-secret"));
    assert!(restored.contains(example));
    assert!(restored.contains("web_search = \"disabled\""));
    assert!(restored.contains("[plugins.\"computer-use@openai-bundled\"]\nenabled = true"));
    assert!(!restored.contains("test.app"));
    assert_eq!(
        fs::read_to_string(fake_user_codex.join("config.toml")).unwrap(),
        source
    );
    fs::write(fake_user_codex.join("config.toml"), "profile = 'team'\n").unwrap();
    fs::write(
        fake_user_codex.join("team.config.toml"),
        "approval_policy = 'never'\n[features]\nweb_search_cached = true\n",
    )
    .unwrap();
    settings
        .write(Some(&fake_user_codex), &ephemeral_home)
        .unwrap();
    let projected = fs::read_to_string(ephemeral_home.join("config.toml")).unwrap();
    assert!(!projected.contains("liftgate_images"));
    assert!(projected.contains("web_search_cached = true"));
    assert!(!projected.contains("web_search =") && !projected.contains("approval_policy"));
    let inline = settings
        .render("profile = 'work'\n[profiles.work]\nweb_search = 'disabled'")
        .unwrap();
    assert!(
        inline
            .lines()
            .take_while(|line| !line.starts_with('['))
            .any(|line| line == "web_search = \"disabled\"")
    );
    // The peer tool must only flip direction in the enrolled desktop copy.
    let state = dunce::canonicalize(&tmp).unwrap();
    let native = dunce::canonicalize(&fake_user_codex).unwrap();
    let home = liftgate_launcher_history::default_codex_home(&state);
    // Neither the managed profile nor the temporary parent exists yet.
    let alias = native.join("../absent/../desktop/sessions/codex-app-default/codex-home");
    assert!(!home.exists());
    assert_eq!(
        liftgate_codex_home::profile_sqlite_home(&native, &alias).unwrap(),
        home
    );
    #[cfg(unix)]
    {
        let child = native.join("child");
        fs::create_dir(&child).unwrap();
        std::os::unix::fs::symlink(&child, state.join("alias")).unwrap();
        let path = state.join("alias/../pending");
        let actual = native.join("pending");
        assert_eq!(liftgate_codex_home::physical_home(&path).unwrap(), actual);
        assert_eq!(
            liftgate_codex_home::profile_sqlite_home(&native, &path).unwrap(),
            state.join("pending")
        );
        fs::create_dir(&actual).unwrap();
        assert_eq!(liftgate_codex_home::physical_home(&path).unwrap(), actual);
    }
    fs::create_dir_all(&home).unwrap();
    let args = json!([
        "--state-dir",
        state,
        "codex-sessions",
        "mcp",
        "--native-home",
        native,
        "--client",
        "native",
        "--native-sqlite-home",
        state.join("personal database"),
        "--codex-bin",
        state.join("selected CLI")
    ]);
    let paired = format!(
        r#"approval_policy = "never"
sandbox_mode = "danger-full-access"
sqlite_home = "../personal database"
[mcp_servers.demo]
command = "keep"
[mcp_servers.liftgate_sessions]
command = "lg"
args = {args}
default_tools_approval_mode = "auto"
"#
    );
    fs::write(native.join("config.toml"), &paired).unwrap();
    let personal_db = state.join("personal database");
    fs::create_dir_all(&personal_db).unwrap();
    assert_eq!(
        liftgate_codex_home::profile_sqlite_home(&native, &state).unwrap(),
        personal_db
    );
    let review = liftgate_codex_home::DesktopConfig {
        approve_for_me: true,
        ..settings
    };
    review.write(Some(&native), &home).unwrap();
    let actual = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(!actual.contains("sqlite_home ="));
    assert_eq!(
        liftgate_codex_home::profile_sqlite_home(&home, &home).unwrap(),
        home
    );
    for value in [
        "--native-sqlite-home",
        "personal database",
        "--codex-bin",
        "selected CLI",
        r#"approval_policy = "on-request""#,
        r#"approvals_reviewer = "auto_review""#,
        r#"sandbox_mode = "workspace-write""#,
        r#"default_tools_approval_mode = "auto""#,
        r#""liftgate""#,
        r#"command = "keep""#,
    ] {
        assert!(actual.contains(value), "{value}");
    }
    assert_eq!(
        fs::read_to_string(native.join("config.toml")).unwrap(),
        paired
    );
    review.write(Some(&native), &ephemeral_home).unwrap();
    let disposable = fs::read_to_string(ephemeral_home.join("config.toml")).unwrap();
    assert!(!disposable.contains("liftgate_sessions") && disposable.contains("[mcp_servers.demo]"));
    // Named permissions have their own selector. A native reviewer or
    // read-only default must not override the explicit managed preset.
    let template = "approval_policy='on-request'\napprovals_reviewer='auto_review'\ndefault_permissions=':read-only'\n[windows]\nsandbox='elevated'\n";
    let reviewed = review.render(template).unwrap();
    assert!(reviewed.contains(r#"default_permissions = ":workspace""#));
    assert!(reviewed.contains(r#"sandbox = "elevated""#));
    let unrestricted = liftgate_codex_home::DesktopConfig {
        no_bypass: false,
        approve_for_me: false,
        ..review
    }
    .render(template)
    .unwrap();
    for field in [
        r#"default_permissions = ":danger-full-access""#,
        r#"approval_policy = "never""#,
        r#"approvals_reviewer = "user""#,
    ] {
        assert!(unrestricted.contains(field));
    }
    assert!(!unrestricted.contains("sandbox_mode") && !unrestricted.contains("auto_review"));
    // The Windows App cannot finish elevated setup while Full Access is on.
    assert_eq!(
        unrestricted.contains(r#"sandbox = "unelevated""#),
        cfg!(windows)
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn claude_image_registration_restores_only_the_entry_it_added() -> Result<(), CliError> {
    let root = std::env::temp_dir().join(format!("lg-claude-images-{}", Uuid::new_v4()));
    let sets = [ClaudeDesktopPathSet::from_dirs(
        root.join("normal"),
        root.join("3p"),
    )];
    let path = &sets[0].threep_config_path;
    let images = json!({"command":"lg", "args":["mcp", "--images-only"]});
    let prior = json!({"mine":{"command":"original"}});
    patch_json_key_atomic(path, "mcpServers", Some(prior.clone()), true)?;
    let backups = snapshot_claude_desktop_path_sets(&sets, Some(&images))?;
    apply_claude_desktop_3p_profile(&backups, &json!({}))?;
    let servers = read_optional_json_key(path, "mcpServers")?.1.unwrap();
    assert_eq!(servers["liftgate_images"], images);
    assert_eq!(servers["mine"], prior["mine"]);
    restore_claude_desktop_backups(&backups);
    assert_eq!(read_optional_json_key(path, "mcpServers")?.1, Some(prior));

    // A replacement made while the app was running belongs to the user.
    apply_claude_desktop_3p_profile(&backups, &json!({}))?;
    let edited = json!({"liftgate_images":{"command":"user-supplied"}});
    patch_json_key_atomic(path, "mcpServers", Some(edited.clone()), true)?;
    restore_claude_desktop_backups(&backups);
    assert_eq!(read_optional_json_key(path, "mcpServers")?.1, Some(edited));
    std::fs::remove_dir_all(root).unwrap();
    Ok(())
}
