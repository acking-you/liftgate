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
                &format!("Default proxy -> {}", p.redacted_display()),
            ),
            None => ui::headline(
                Tone::Ok,
                "No default proxy: instances that follow it connect directly",
            ),
        }
    } else {
        let badge = if out.effective_proxy.is_some() {
            (Tone::Info, "PROXY")
        } else {
            (Tone::Muted, "DIRECT")
        };
        ui::banner("Default Proxy", Some(badge), None);
    }

    ui::kv_accent(
        "Saved Default",
        &out.configured_proxy.as_ref().map_or_else(
            || "none (direct)".to_owned(),
            |p| p.redacted_display().into_owned(),
        ),
    );
    if let Some(env_val) = &out.env_override {
        ui::kv("AGY_PROXY Env", env_val);
    }
    ui::kv("Settings File", &out.settings_file.display().to_string());
    if out.daemon_restarted {
        ui::note(Tone::Ok, "Restarted the background gateway with it.");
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
        ui::cmd_hint("Use a saved proxy", &format!("{bin} proxy <id>"));
        ui::cmd_hint("Use a local port", &format!("{bin} proxy 7890"));
        ui::cmd_hint(
            "Use an HTTP/SOCKS5 proxy",
            &format!("{bin} proxy socks5://127.0.0.1:1080"),
        );
        ui::cmd_hint("No default proxy", &format!("{bin} proxy off"));
    }
    Ok(())
}

pub(crate) fn prompt_machine_key(endpoint: &str) -> Result<String, CliError> {
    if !stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(CliError::PairingRequired {
            endpoint: endpoint.to_owned(),
        });
    }
    ui::prompt_hidden(&format!(
        "Machine key for {endpoint} (run `lg web key` there, input hidden): "
    ))
    .map_err(|source| CliError::ReadApiKey { source })
}

fn read_machine_key(endpoint: &str, args: &RemoteArgs) -> Result<String, CliError> {
    if !args.key_stdin && !args.json {
        return prompt_machine_key(endpoint);
    }
    if !args.key_stdin || stdin().is_terminal() {
        return Err(CliError::PairingRequired {
            endpoint: endpoint.to_owned(),
        });
    }
    let mut key = String::new();
    std::io::Read::take(stdin().lock(), 130)
        .read_line(&mut key)
        .map_err(|source| CliError::ReadApiKey { source })?;
    Ok(key)
}

pub async fn run_remote(state_paths: &StatePaths, args: RemoteArgs) -> Result<(), CliError> {
    let out =
        execute_remote_with_prompt(state_paths, &args, |url| read_machine_key(url, &args)).await?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }
    let bin = invoked_bin_name();
    ui::kv_accent("Active", &out.effective_endpoint);
    if out.env_override.is_some() {
        ui::note(
            Tone::Warn,
            "AGY_REMOTE or LIFTGATE_REMOTE overrides the saved selection.",
        );
    }
    if let Some(liftgate_cli_args::RemoteCommand::Remove { name }) = &args.command {
        ui::kv("Removed", name);
        if args.no_verify {
            ui::note(
                Tone::Warn,
                "Forgot locally only. Revoke this computer on the remote dashboard.",
            );
        }
    }
    if !out.updated {
        for item in &out.profiles {
            let marker = if item.active { "*" } else { " " };
            let state = match (item.authenticated, item.endpoint.starts_with("https://")) {
                (true, true) => "paired",
                (false, true) => "sign-in needed",
                (true, false) => "API key",
                (false, false) => "no key",
            };
            let label = if item.name == item.endpoint {
                state.to_owned()
            } else {
                format!("{}  {state}", item.endpoint)
            };
            ui::kv(&format!("{marker} {}", item.name), &label);
        }
    }
    if let Some(probe) = &out.probe {
        if probe.healthy {
            ui::headline(
                Tone::Ok,
                &format!("Connected in {}", ui::format_latency_ms(probe.latency_ms)),
            );
        } else {
            ui::note(
                Tone::Warn,
                "Could not verify this gateway. Check the address or pair again.",
            );
        }
    }
    if !out.updated {
        ui::cmd_hint("Add a remote", &format!("{bin} remote add sg <IP>"));
        if let Some(first) = out.profiles.first() {
            ui::cmd_hint("Switch", &format!("{bin} remote use {}", first.name));
            ui::cmd_hint("One launch", &format!("{bin} cx --remote {}", first.name));
        }
        ui::cmd_hint("Use local", &format!("{bin} remote local"));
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
        Some(AgyCommand::External(ext))
            if liftgate_core::agy_manager::use_acp_for_usage()
                && (matches!(ext.as_slice(), [cmd] if cmd == "usage")
                    || matches!(ext.as_slice(), [cmd, fmt] if cmd == "usage" && fmt == "--json")) =>
        {
            let report =
                liftgate_core::agy_manager::local_acp_quota(state_paths, args.agy_bin).await?;
            show_quota(&report, ext.len() == 2)
        }
        Some(AgyCommand::External(ext)) => {
            run_agy_passthrough(state_paths, args.agy_bin, &ext).await
        }
    }
}

pub async fn run_resources(
    paths: &StatePaths,
    args: liftgate_cli_args::ResourcesArgs,
) -> Result<(), CliError> {
    if args.live {
        let (host, sample) = liftgate_core::resources::live(paths, &args).await?;
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&sample).map_err(CliError::ResourceJson)?
            );
            return Ok(());
        }
        let usage =
            |used, total| format!("{} / {}", ui::format_bytes(used), ui::format_bytes(total));
        let rate = |value: Option<u64>| {
            value.map_or_else(|| "—".to_owned(), |v| ui::format_transfer_rate(v as f64))
        };
        let cpu = sample
            .cpu_percent
            .map_or_else(|| "—".to_owned(), |v| format!("{v:.1}%"));
        ui::kv_accent("Host", &host);
        ui::kv(
            "CPU",
            &format!("{cpu} · {} logical CPUs", sample.logical_cpus),
        );
        ui::kv(
            "RAM",
            &usage(
                sample
                    .memory_total_bytes
                    .saturating_sub(sample.memory_available_bytes),
                sample.memory_total_bytes,
            ),
        );
        ui::kv(
            "Available",
            &ui::format_bytes(sample.memory_available_bytes),
        );
        ui::kv(
            "Swap",
            &usage(sample.swap_used_bytes, sample.swap_total_bytes),
        );
        ui::kv(
            "Disk",
            &format!(
                "read {} · write {}",
                rate(sample.disk_read_bps),
                rate(sample.disk_write_bps)
            ),
        );
        ui::kv(
            "Network",
            &format!(
                "in {} · out {}",
                rate(sample.network_rx_bps),
                rate(sample.network_tx_bps)
            ),
        );
        return Ok(());
    }
    let status = liftgate_core::resources::execute(paths, &args).await?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&status).map_err(CliError::ResourceJson)?
        );
        return Ok(());
    }
    let machine = status.next.machine;
    let mib = |n: Option<u64>| n.map_or_else(|| "—".to_owned(), |n| format!("{n} MiB"));
    ui::kv_accent("Gateway", args.remote.as_deref().unwrap_or("local"));
    ui::kv("Physical memory", &mib(machine.physical_mib));
    ui::kv("Cgroup limit", &mib(machine.cgroup_mib));
    ui::kv("Available CPUs", &machine.cpus.to_string());
    let view = serde_json::to_value(&status).map_err(CliError::ResourceJson)?;
    let next = &view["next"];
    let mut table = ui::new_table(&["Setting", "Running", "Next start", "Source"]);
    if let Some(values) = next["effective"].as_object() {
        for (name, value) in values {
            let current = &view["active"]["effective"][name];
            let source = [
                ("command_line", "flag"),
                ("environment", "env"),
                ("saved", "saved"),
            ]
            .into_iter()
            .find(|(layer, _)| !next[*layer][name].is_null())
            .map_or("auto", |(_, label)| label);
            table.add_row([
                Cell::new(name),
                if current.is_null() {
                    Cell::new("—")
                } else {
                    Cell::new(current)
                },
                Cell::new(value),
                Cell::new(source),
            ]);
        }
    }
    println!("{table}");
    if status.restart_required {
        ui::note(
            Tone::Warn,
            "Pending changes. Restart the gateway through its service manager when idle.",
        );
    }
    if args.remote.is_none() {
        let bin = invoked_bin_name();
        ui::cmd_hint("Set", &format!("{bin} resources set queue_timeout_secs=15"));
        ui::cmd_hint(
            "Restore auto",
            &format!("{bin} resources reset queue_timeout_secs"),
        );
    }
    Ok(())
}

pub async fn run_quota(
    paths: &StatePaths,
    args: &liftgate_cli_args::QuotaArgs,
) -> Result<i32, CliError> {
    let report = liftgate_core::daemon::inspect_quota(paths, args).await?;
    show_quota(&report, args.json)
}

fn show_quota(report: &liftgate_types::quota::QuotaReport, json: bool) -> Result<i32, CliError> {
    use liftgate_types::quota::MeterStatus;
    let code = i32::from(
        !report.providers.is_empty() && report.providers.iter().all(|p| p.snapshot.is_none()),
    );
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(report).map_err(CliError::QuotaJson)?
        );
        return Ok(code);
    }
    if report.providers.is_empty() {
        println!("No plan quota available for this selection.");
    }
    let now = liftgate_server::telemetry::unix_timestamp_ms();
    for row in &report.providers {
        let age = ui::format_relative_ms(row.fetched_at_unix_ms, now);
        let plan = row
            .snapshot
            .as_ref()
            .and_then(|q| q.plan.as_deref())
            .unwrap_or(&row.display_name);
        let source = if row.error.is_some() && row.snapshot.is_some() {
            "last known"
        } else if row.cached {
            "cached"
        } else {
            "checked"
        };
        ui::kv_accent(&row.provider_id, &format!("{plan}  ({source} {age})"));
        if let Some(error) = &row.error {
            ui::kv("Status", &error.message);
        }
        let Some(snapshot) = &row.snapshot else {
            continue;
        };
        if snapshot.blocked {
            ui::kv("Plan", "Blocked");
        }
        if let Some(credits) = &snapshot.credits {
            if let Some(value) = &credits.balance {
                ui::kv("Balance", value);
            }
            if credits.unlimited {
                ui::kv("Credits", "Unlimited");
            }
            if let Some(count) = credits.reset_credits {
                ui::kv("Reset credits", &count.to_string());
            }
        }
        for group in &snapshot.groups {
            for meter in &group.meters {
                let window = meter.label.as_deref().unwrap_or(&meter.id);
                let remaining = match meter.status {
                    MeterStatus::Paused => "paused".to_owned(),
                    MeterStatus::Exhausted => "exhausted".to_owned(),
                    _ => meter.remaining.map_or_else(
                        || "unknown".to_owned(),
                        |f| format!("{:.1}% left", f.get() * 100.0),
                    ),
                };
                let reset = match meter.resets_at_unix_ms {
                    Some(ms) if ms > now => format!(
                        " · resets in {}",
                        ui::format_duration_secs((ms - now).div_ceil(1000))
                    ),
                    Some(_) => " · reset due, refresh".to_owned(),
                    None => String::new(),
                };
                ui::kv(
                    &format!("{} · {window}", group.label),
                    &format!("{remaining}{reset}"),
                );
            }
        }
    }
    Ok(code)
}
