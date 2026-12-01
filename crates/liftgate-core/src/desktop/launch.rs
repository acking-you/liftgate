use super::*;

/// Launches **Codex App** routed through Liftgate with an isolated ephemeral `CODEX_HOME`.
pub async fn launch_codex_app(
    state_paths: &StatePaths,
    args: CodexAppArgs,
) -> Result<DesktopLaunchOutcome, CliError> {
    sweep_stale_desktop_sessions(state_paths);
    retire_legacy_v1_codex_app_sessions(state_paths).await;

    let app_bin = resolve_codex_app(args.codex_app_bin.as_deref())?;
    let explicit_codex_cli = match args.codex_bin.as_deref() {
        Some(explicit) => Some(resolve_codex_command(Some(explicit))?.program),
        None => None,
    };

    if args.restart_app {
        stop_running_desktop_app(DesktopKind::CodexApp, args.codex_app_bin.as_deref()).await;
        sweep_stale_desktop_sessions(state_paths);
    }

    let target = ensure_gateway_ready_for_provider_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        args.model.as_deref(),
        args.provider.as_deref(),
        args.opt.as_deref(),
        true,
    )
    .await?;

    let primary_model = args
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&target.default_model)
        .to_owned();
    let normalized_key = normalize_optional_api_key(target.api_key.as_deref());
    let auth_token = normalized_key.unwrap_or_else(|| PLACEHOLDER_API_KEY.to_owned());

    let tool_mode = if args.no_code_mode {
        "direct"
    } else if args.code_mode_only {
        "code_mode_only"
    } else {
        "code_mode"
    };

    let catalog_bytes = match target
        .client
        .fetch_codex_catalog_json_for_route(
            target.route_spec.as_deref(),
            &primary_model,
            Some(tool_mode),
        )
        .await
    {
        Ok(bytes) => bytes,
        Err(_) => {
            let discovered = target
                .client
                .fetch_models_for_route(target.route_spec.as_deref())
                .await
                .unwrap_or_default();
            build_offline_codex_catalog_bytes_with_mode(
                &discovered,
                &primary_model,
                Some(tool_mode),
            )?
        }
    };

    let session_id = Uuid::new_v4().simple().to_string();
    let sessions_root = state_paths.ensure_desktop_sessions_dir()?;
    let session_dir = sessions_root.join(format!("codex-app-{session_id}"));
    let codex_home = session_dir.join("codex-home");
    fs::create_dir_all(&codex_home).map_err(|source| CliError::StateIo {
        path: codex_home.clone(),
        source,
    })?;
    let codex_home = canonicalize_clean(&codex_home);

    let source_codex_dir = user_home_dir().ok().map(|h| h.join(".codex"));
    let scoped_base_url = target.scoped_base_url();
    seed_ephemeral_codex_home(
        &codex_home,
        source_codex_dir.as_deref(),
        &scoped_base_url,
        &primary_model,
        &auth_token,
        &catalog_bytes,
        args.no_bypass,
        args.no_code_mode,
        args.code_mode_only,
    )?;

    let persistent_user_data = state_paths
        .desktop_dir()
        .join(CODEX_APP_ISOLATED_PROFILE_DIR);
    let use_ephemeral_profile = args.ephemeral || is_electron_profile_locked(&persistent_user_data);
    let user_data_dir = if use_ephemeral_profile {
        session_dir.join("user-data")
    } else {
        persistent_user_data
    };
    fs::create_dir_all(&user_data_dir).map_err(|source| CliError::StateIo {
        path: user_data_dir.clone(),
        source,
    })?;
    let user_data_dir = canonicalize_clean(&user_data_dir);

    let journals_dir = state_paths.ensure_desktop_journals_dir()?;
    let journal_path = journals_dir.join(format!("codex-app-{session_id}.json"));
    let initial_journal = DesktopSessionJournal {
        session_id: session_id.clone(),
        kind: DesktopKind::CodexApp,
        created_at_unix_ms: now_unix_ms(),
        launcher_pid: std::process::id(),
        watcher_pid: None,
        tracked_pids: Vec::new(),
        explicit_bin: args.codex_app_bin.clone(),
        payload: DesktopSessionPayload::CodexApp {
            session_dir: session_dir.clone(),
            user_data_dir: user_data_dir.clone(),
            ephemeral_user_data: use_ephemeral_profile,
        },
    };
    write_journal_file(&journal_path, &initial_journal)?;
    let mut guard = ForegroundJournalGuard::new(journal_path.clone(), initial_journal);

    let mut launch_args = Vec::with_capacity(1 + args.passthrough_args.len());
    if !args
        .passthrough_args
        .iter()
        .any(|a| a == "--user-data-dir" || a.starts_with("--user-data-dir="))
    {
        launch_args.push(format!("--user-data-dir={}", user_data_dir.display()));
    }
    launch_args.extend(args.passthrough_args.iter().cloned());

    let merged_no_proxy = merge_endpoint_no_proxy(
        std::env::var("NO_PROXY")
            .ok()
            .or_else(|| std::env::var("no_proxy").ok())
            .as_deref(),
        Some(target.client.base_url()),
    );
    let mut extra_env: Vec<(String, String)> = vec![
        ("CODEX_HOME".to_owned(), codex_home.display().to_string()),
        ("AGY_GATEWAY_API_KEY".to_owned(), auth_token),
        ("NO_PROXY".to_owned(), merged_no_proxy.clone()),
        ("no_proxy".to_owned(), merged_no_proxy),
    ];
    if let Some(cli_bin) = &explicit_codex_cli {
        extra_env.push(("CODEX_CLI_PATH".to_owned(), cli_bin.display().to_string()));
    }

    let tracked_pids = spawn_desktop_application(
        state_paths,
        DesktopKind::CodexApp,
        &app_bin,
        args.codex_app_bin.as_deref(),
        &launch_args,
        &extra_env,
    )
    .await?;

    finalize_or_watch_session(
        DesktopKind::CodexApp,
        &journal_path,
        &mut guard,
        tracked_pids,
        args.wait,
        "Codex App launched via Liftgate (zero-pollution)",
        vec![
            ("App", app_bin.display_label().to_owned()),
            ("Gateway", format!("{}/v1", target.client.base_url())),
            ("Default Model", primary_model),
            ("Code Mode", tool_mode.to_owned()),
            ("Ephemeral CODEX_HOME", codex_home.display().to_string()),
            ("Isolated Profile", user_data_dir.display().to_string()),
        ],
    )
    .await
}

/// Launches **Claude Desktop** routed through Liftgate's `/claude-desktop` 3P endpoint,
/// restoring original user configuration automatically once Claude Desktop closes.
pub async fn launch_claude_desktop(
    state_paths: &StatePaths,
    args: ClaudeDesktopArgs,
) -> Result<DesktopLaunchOutcome, CliError> {
    if args.restore {
        let restored = force_restore_claude_desktop_sessions(state_paths)?;
        let headline = if restored > 0 {
            format!("Restored {restored} Claude Desktop Liftgate session(s) to original state")
        } else {
            "No active or leftover Liftgate Claude Desktop session state found".to_owned()
        };
        return Ok(DesktopLaunchOutcome {
            kind: DesktopKind::ClaudeDesktop,
            headline,
            rows: Vec::new(),
            restored_sessions: Some(restored),
            waited_foreground: false,
            watcher_fallback_warn: false,
        });
    }

    sweep_stale_desktop_sessions(state_paths);

    let app_bin = resolve_claude_desktop(args.claude_desktop_bin.as_deref())?;
    let running = find_running_desktop_pids(
        DesktopKind::ClaudeDesktop,
        args.claude_desktop_bin.as_deref(),
    );
    if !running.is_empty() {
        if !args.restart_app {
            let pids = running
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(CliError::DesktopAppAlreadyRunning {
                app: "Claude Desktop",
                pids,
            });
        }
        stop_running_desktop_app(
            DesktopKind::ClaudeDesktop,
            args.claude_desktop_bin.as_deref(),
        )
        .await;
    }
    // If a previous session had just exited milliseconds ago, ensure any stale journals are swept
    // before snapshotting clean baseline files.
    let _ = force_restore_claude_desktop_sessions(state_paths);

    let target = ensure_gateway_ready_for_provider_target(
        state_paths,
        args.listen,
        args.remote.as_deref(),
        args.api_key.clone(),
        args.model.as_deref(),
        args.provider.as_deref(),
        args.opt.as_deref(),
        true,
    )
    .await?;

    let primary_model = args
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&target.default_model)
        .to_owned();
    let auth_token = normalize_optional_api_key(target.api_key.as_deref())
        .unwrap_or_else(|| PLACEHOLDER_API_KEY.to_owned());

    let discovered = target
        .client
        .fetch_models_for_route(target.route_spec.as_deref())
        .await
        .unwrap_or_default();

    let path_sets = resolve_claude_desktop_path_sets()?;
    let backups = snapshot_claude_desktop_path_sets(&path_sets)?;

    let session_id = Uuid::new_v4().simple().to_string();
    let journals_dir = state_paths.ensure_desktop_journals_dir()?;
    let journal_path = journals_dir.join(format!("claude-desktop-{session_id}.json"));
    let initial_journal = DesktopSessionJournal {
        session_id,
        kind: DesktopKind::ClaudeDesktop,
        created_at_unix_ms: now_unix_ms(),
        launcher_pid: std::process::id(),
        watcher_pid: None,
        tracked_pids: Vec::new(),
        explicit_bin: args.claude_desktop_bin.clone(),
        payload: DesktopSessionPayload::ClaudeDesktop { backups },
    };
    // Persist the rollback journal BEFORE modifying any Claude Desktop configuration file.
    write_journal_file(&journal_path, &initial_journal)?;
    let mut guard = ForegroundJournalGuard::new(journal_path.clone(), initial_journal);

    let scoped_base_url = target.scoped_base_url();
    let gateway_3p_url = format!("{}/claude-desktop", scoped_base_url.trim_end_matches('/'));
    let profile_doc =
        build_claude_desktop_3p_profile(&gateway_3p_url, &auth_token, &primary_model, &discovered);
    apply_claude_desktop_3p_profile(&path_sets, &profile_doc)?;

    let merged_no_proxy = merge_endpoint_no_proxy(
        std::env::var("NO_PROXY")
            .ok()
            .or_else(|| std::env::var("no_proxy").ok())
            .as_deref(),
        Some(target.client.base_url()),
    );
    let extra_env = vec![
        ("NO_PROXY".to_owned(), merged_no_proxy.clone()),
        ("no_proxy".to_owned(), merged_no_proxy),
    ];

    let tracked_pids = spawn_desktop_application(
        state_paths,
        DesktopKind::ClaudeDesktop,
        &app_bin,
        args.claude_desktop_bin.as_deref(),
        &args.passthrough_args,
        &extra_env,
    )
    .await?;

    finalize_or_watch_session(
        DesktopKind::ClaudeDesktop,
        &journal_path,
        &mut guard,
        tracked_pids,
        args.wait,
        "Claude Desktop launched via Liftgate (auto-restore armed)",
        vec![
            ("App", app_bin.display_label().to_owned()),
            ("3P Gateway", gateway_3p_url),
            ("Default Model", primary_model),
            (
                "Auto-Restore",
                "restores original 1P/3P state automatically when Claude Desktop exits".to_owned(),
            ),
        ],
    )
    .await
}
