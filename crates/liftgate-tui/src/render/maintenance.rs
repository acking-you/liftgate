use super::*;

pub async fn run_upgrade(state_paths: &StatePaths, args: UpgradeArgs) -> Result<(), CliError> {
    let current_exe = std::env::current_exe().map_err(|source| CliError::StateIo {
        path: PathBuf::from("current_exe"),
        source,
    })?;
    let msg = if args.check {
        format!("Checking GitHub Releases ({})…", args.repo)
    } else {
        format!("Preparing release upgrade from {}…", args.repo)
    };
    let started = Instant::now();
    let (prog_tx, progress_display) = if args.json {
        (None, None)
    } else {
        let (tx, rx) = watch::channel(TransferProgress::checking(msg));
        (Some(tx), Some(TransferProgressDisplay::start(rx)))
    };
    let out_res = execute_upgrade_with_progress(state_paths, &args, &current_exe, prog_tx).await;
    let stats = match progress_display {
        Some(display) => display.finish_and_clear().await,
        None => ui::TransferDisplayStats::default(),
    };
    let out = out_res?;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }

    match out.status {
        "update_available" => {
            ui::headline(
                Tone::Warn,
                &format!(
                    "Update available: v{} -> v{} ({})",
                    out.current_version, out.target_version, out.tag
                ),
            );
            ui::cmd_hint(
                "Install verified release now",
                &format!("{} upgrade", invoked_bin_name()),
            );
        }
        "up_to_date" => {
            ui::headline(
                Tone::Ok,
                &format!(
                    "Liftgate v{} is already up to date ({})",
                    out.current_version, out.target_triple
                ),
            );
        }
        "ahead_of_release" => {
            ui::headline(
                Tone::Info,
                &format!(
                    "Local build v{} is newer than latest release {}",
                    out.current_version, out.tag
                ),
            );
        }
        "upgraded" => {
            ui::headline(
                Tone::Ok,
                &format!(
                    "Upgraded Liftgate v{} -> v{} ({})",
                    out.current_version, out.target_version, out.target_triple
                ),
            );
            let transferred = out
                .archive_size_bytes
                .filter(|&b| b > 0)
                .or((stats.downloaded_bytes > 0).then_some(stats.downloaded_bytes));
            if let Some(size) = transferred {
                let avg_rate = size as f64 / started.elapsed().as_secs_f64().max(0.001);
                ui::kv(
                    "Transfer",
                    &format!(
                        "{} in {} (avg {})",
                        ui::format_bytes(size),
                        ui::format_latency_ms(elapsed_ms),
                        ui::format_transfer_rate(avg_rate),
                    ),
                );
            }
            for bin_path in &out.installed_binaries {
                ui::kv_accent("Installed", bin_path);
            }
            if let Some(sha) = &out.sha256 {
                ui::kv("SHA-256", sha);
            }
            if out.daemon_restarted {
                ui::note(
                    Tone::Ok,
                    "Managed background gateway was restarted onto the new version automatically.",
                );
            }
        }
        _ => {
            ui::headline(Tone::Info, &format!("Release status: {}", out.status));
        }
    }
    ui::kv_accent("Release URL", &out.release_url);
    Ok(())
}

pub async fn run_proxy(state_paths: &StatePaths, args: ProxyArgs) -> Result<(), CliError> {
    let sp = (args.test && !args.json)
        .then(|| Spinner::start("Testing Antigravity upstream connectivity…"));
    let out_res = execute_proxy(state_paths, &args).await;
    if let Some(s) = sp {
        s.finish_and_clear().await;
    }
    let out = out_res?;

    if args.json {
        let probe_json = out.connectivity_probe.as_ref().map(|p| {
            if p.ok {
                json!({ "ok": true, "latency_ms": p.latency_ms, "latest_agy_version": p.latest_agy_version })
            } else {
                json!({ "ok": false, "latency_ms": p.latency_ms, "error": p.error })
            }
        });
        let payload = json!({
            "updated": out.updated,
            "configured_proxy": out.configured_proxy.as_ref().map(|p| p.redacted_display()),
            "env_override": out.env_override,
            "effective_proxy": out.effective_proxy.as_ref().map(|p| p.redacted_display()),
            "default_mode": out.effective_proxy.is_none(),
            "daemon_restarted": out.daemon_restarted,
            "connectivity_test": probe_json,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned())
        );
        if let Some(probe) = &out.connectivity_probe
            && !probe.ok
        {
            return Err(CliError::AgyProxyProbeFailed {
                detail: probe
                    .error
                    .clone()
                    .unwrap_or_else(|| "upstream connectivity test failed".to_owned()),
            });
        }
        return Ok(());
    }

    let bin = invoked_bin_name();
    if out.updated {
        match &out.configured_proxy {
            Some(p) => ui::headline(
                Tone::Ok,
                &format!("Configured forced `agy` proxy -> {}", p.redacted_display()),
            ),
            None => ui::headline(
                Tone::Ok,
                "Cleared `agy` proxy (restored default: direct connection, no proxy injected)",
            ),
        }
    } else {
        let badge = if out.effective_proxy.is_some() {
            (Tone::Info, "FORCED PROXY")
        } else {
            (Tone::Muted, "DIRECT · NO PROXY")
        };
        ui::banner("Antigravity Proxy Policy", Some(badge), None);
    }

    ui::kv_accent(
        "Saved Setting",
        &out.configured_proxy.as_ref().map_or_else(
            || "none (default · no proxy injected into `agy`)".to_owned(),
            |p| p.redacted_display().into_owned(),
        ),
    );
    if let Some(env_val) = &out.env_override {
        ui::kv("AGY_PROXY Env", env_val);
    }
    ui::kv("Settings File", &out.settings_file.display().to_string());
    if out.daemon_restarted {
        ui::note(
            Tone::Ok,
            "Restarted background gateway onto updated proxy policy.",
        );
    }

    if let Some(probe) = out.connectivity_probe {
        if probe.ok {
            ui::headline(
                Tone::Ok,
                &format!(
                    "Upstream reachable in {} (latest `agy` v{})",
                    ui::format_latency_ms(probe.latency_ms),
                    probe.latest_agy_version.as_deref().unwrap_or("unknown")
                ),
            );
        } else {
            return Err(CliError::AgyProxyProbeFailed {
                detail: probe
                    .error
                    .unwrap_or_else(|| "upstream connectivity test failed".to_owned()),
            });
        }
    }

    if !out.updated {
        println!();
        ui::cmd_hint("Set local port shorthand", &format!("{bin} proxy 7890"));
        ui::cmd_hint(
            "Set explicit HTTP/SOCKS5 proxy",
            &format!("{bin} proxy socks5://127.0.0.1:1080"),
        );
        ui::cmd_hint("Disable proxy (default)", &format!("{bin} proxy off"));
    }
    Ok(())
}

pub async fn run_remote(state_paths: &StatePaths, args: RemoteArgs) -> Result<(), CliError> {
    let sp = (!args.json && !args.no_verify)
        .then(|| Spinner::start("Inspecting Liftgate gateway target…"));
    let out_res = execute_remote(state_paths, &args).await;
    if let Some(s) = sp {
        s.finish_and_clear().await;
    }
    let out = out_res?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }

    let bin = invoked_bin_name();
    if out.updated {
        match &out.configured_endpoint {
            Some(ep) => ui::headline(
                Tone::Ok,
                &format!("Configured remote Liftgate endpoint -> {ep}/"),
            ),
            None => ui::headline(
                Tone::Ok,
                "Switched Liftgate target back to local managed daemon mode",
            ),
        }
    } else {
        let badge = if out.effective_is_remote {
            (Tone::Info, "REMOTE ENDPOINT")
        } else {
            (Tone::Ok, "LOCAL DAEMON")
        };
        ui::banner("Liftgate Target Routing", Some(badge), None);
    }

    ui::kv_accent(
        "Active Target",
        &format!(
            "{}/ ({})",
            out.effective_endpoint,
            if out.effective_is_remote {
                "remote"
            } else {
                "local"
            }
        ),
    );
    ui::kv(
        "Saved Remote",
        out.configured_endpoint
            .as_deref()
            .unwrap_or("none (local daemon by default)"),
    );
    ui::kv(
        "Saved API Key",
        if out.has_saved_api_key {
            "configured (Bearer)"
        } else {
            "none"
        },
    );
    if let Some(ref env_val) = out.env_override {
        ui::kv("Env Override", env_val);
    }
    ui::kv("Settings File", &out.settings_file.display().to_string());

    if let Some(probe) = &out.probe {
        if probe.healthy {
            let model_str = probe.default_model.as_deref().unwrap_or("unknown");
            let cnt_str = probe
                .live_model_count
                .map_or_else(String::new, |n| format!(", {n} live models"));
            ui::headline(
                Tone::Ok,
                &format!(
                    "Remote gateway reachable in {} (default={model_str}{cnt_str})",
                    ui::format_latency_ms(probe.latency_ms)
                ),
            );
        } else {
            ui::note(
                Tone::Warn,
                "Remote gateway did not respond to `/healthz` yet.",
            );
        }
    }

    if !out.updated {
        println!();
        ui::cmd_hint(
            "Target a remote Liftgate host",
            &format!("{bin} remote 192.168.1.50:8787"),
        );
        ui::cmd_hint(
            "One-off override for any harness",
            &format!("{bin} cx --remote 192.168.1.50:8787"),
        );
        ui::cmd_hint("Reset to local daemon", &format!("{bin} remote local"));
    }
    Ok(())
}

pub async fn run_agy(state_paths: &StatePaths, args: AgyArgs) -> Result<i32, CliError> {
    match args.action {
        None => {
            run_agy_status(
                state_paths,
                args.agy_bin,
                AgyStatusArgs::default(),
                args.json,
            )
            .await?;
            Ok(0)
        }
        Some(AgyCommand::Status(st_args)) => {
            run_agy_status(state_paths, args.agy_bin, st_args, args.json).await?;
            Ok(0)
        }
        Some(AgyCommand::Install(inst_args)) => {
            let _ = run_agy_install(state_paths, inst_args, args.json).await?;
            Ok(0)
        }
        Some(AgyCommand::Update(upd_args)) => {
            let _ = run_agy_update(state_paths, args.agy_bin, upd_args, args.json).await?;
            Ok(0)
        }
        Some(AgyCommand::Login(login_args)) => {
            run_agy_login(state_paths, args.agy_bin, login_args).await
        }
        Some(AgyCommand::AutoUpdate(auto_args)) => {
            let out = execute_agy_auto_update(state_paths, &auto_args).await?;
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                let state_word = if out.agy_auto_update {
                    "enabled"
                } else {
                    "disabled"
                };
                ui::headline(Tone::Ok, &format!("Idle `agy` auto-update is {state_word}"));
                ui::kv("Settings File", &out.settings_file.display().to_string());
                if out.daemon_restarted {
                    ui::note(Tone::Ok, "Restarted background gateway onto new policy.");
                }
            }
            Ok(0)
        }
        Some(AgyCommand::Proxy(mut proxy_args)) => {
            if args.json {
                proxy_args.json = true;
            }
            run_proxy(state_paths, proxy_args).await?;
            Ok(0)
        }
        Some(AgyCommand::Models) => {
            run_agy_passthrough(state_paths, args.agy_bin, &[OsString::from("models")]).await
        }
        Some(AgyCommand::Mcp(fwd)) => {
            let mut argv = Vec::with_capacity(fwd.args.len() + 1);
            argv.push(OsString::from("mcp"));
            argv.extend(fwd.args);
            run_agy_passthrough(state_paths, args.agy_bin, &argv).await
        }
        Some(AgyCommand::Plugin(fwd)) => {
            let mut argv = Vec::with_capacity(fwd.args.len() + 1);
            argv.push(OsString::from("plugin"));
            argv.extend(fwd.args);
            run_agy_passthrough(state_paths, args.agy_bin, &argv).await
        }
        Some(AgyCommand::Changelog) => {
            run_agy_passthrough(state_paths, args.agy_bin, &[OsString::from("changelog")]).await
        }
        Some(AgyCommand::Run(fwd)) => {
            run_agy_passthrough(state_paths, args.agy_bin, &fwd.args).await
        }
        Some(AgyCommand::External(ext)) => {
            run_agy_passthrough(state_paths, args.agy_bin, &ext).await
        }
    }
}
