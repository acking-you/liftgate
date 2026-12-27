//! CLI rendering and dispatch for `lg sidebar` (`install`, `launch`, `status`, `snapshot`, `uninstall`).

use super::*;
use liftgate_sidebar_core::{SidebarConfig, SnapshotOptions, fetch_snapshot};
use liftgate_sidebar_install::{
    SidebarInstallError, inspect_sidebar_status, install_sidebar_with_progress, launch_sidebar,
    uninstall_sidebar,
};

pub async fn run_sidebar(state_paths: &StatePaths, args: SidebarArgs) -> Result<(), CliError> {
    match args.command {
        Some(SidebarCommand::Install(install_args)) => {
            run_sidebar_install(state_paths, install_args).await
        }
        Some(SidebarCommand::Launch(launch_args)) => {
            run_sidebar_launch(state_paths, launch_args, false).await
        }
        Some(SidebarCommand::Status(status_args)) => run_sidebar_status(state_paths, status_args),
        Some(SidebarCommand::Snapshot(snap_args)) => {
            run_sidebar_snapshot(state_paths, snap_args).await
        }
        Some(SidebarCommand::Uninstall(uninstall_args)) => {
            run_sidebar_uninstall(state_paths, uninstall_args)
        }
        None => run_sidebar_launch(state_paths, args.launch, args.install).await,
    }
}

async fn run_sidebar_install(
    state_paths: &StatePaths,
    args: SidebarInstallArgs,
) -> Result<(), CliError> {
    let msg = if args.check {
        format!("Checking Liftgate Sidebar releases ({})…", args.repo)
    } else {
        format!("Installing Liftgate Sidebar from {}…", args.repo)
    };
    let (prog_tx, progress_display) = if args.json {
        (None, None)
    } else {
        let (tx, rx) = watch::channel(TransferProgress::checking(msg));
        (Some(tx), Some(TransferProgressDisplay::start(rx)))
    };

    let out_res = install_sidebar_with_progress(state_paths, &args, prog_tx.as_ref()).await;
    if let Some(display) = progress_display {
        let _ = display.finish_and_clear().await;
    }
    let out = out_res.map_err(map_sidebar_error)?;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
        );
    } else {
        match out.status {
            "installed" | "upgraded" => {
                ui::headline(
                    Tone::Ok,
                    &format!(
                        "Liftgate Sidebar {} ({}) verified and installed",
                        out.tag, out.target_triple
                    ),
                );
                ui::kv("Bundle Dir", &out.bundle_dir);
                if let Some(exe) = &out.executable_path {
                    ui::kv("Executable", exe);
                }
                if let Some(sha) = &out.sha256 {
                    ui::kv("SHA-256", sha);
                }
                ui::kv("Release", &out.release_url);
                if !args.launch {
                    ui::cmd_hint(
                        "Launch Liftgate Sidebar",
                        &format!("{} sidebar", invoked_bin_name()),
                    );
                }
            }
            "up_to_date" => {
                ui::headline(
                    Tone::Ok,
                    &format!(
                        "Liftgate Sidebar {} is already installed ({})",
                        out.tag, out.target_triple
                    ),
                );
                if let Some(exe) = &out.executable_path {
                    ui::kv("Executable", exe);
                }
            }
            _ => {
                ui::headline(
                    Tone::Info,
                    &format!(
                        "Liftgate Sidebar release available: {} ({})",
                        out.tag, out.target_triple
                    ),
                );
                ui::kv("Asset", &out.archive_name);
                ui::kv("Release", &out.release_url);
                ui::cmd_hint(
                    "Install now",
                    &format!("{} sidebar install", invoked_bin_name()),
                );
            }
        }
    }

    if args.launch && !args.check {
        let exe = launch_sidebar(state_paths, &SidebarLaunchArgs::default())
            .map_err(map_sidebar_error)?;
        if !args.json {
            ui::headline(Tone::Ok, "Launched Liftgate Sidebar");
            ui::kv("Executable", &exe.display().to_string());
        }
    }

    Ok(())
}

async fn run_sidebar_launch(
    state_paths: &StatePaths,
    args: SidebarLaunchArgs,
    auto_install: bool,
) -> Result<(), CliError> {
    match launch_sidebar(state_paths, &args) {
        Ok(exe) => {
            ui::headline(Tone::Ok, "Launched Liftgate Sidebar HUD");
            ui::kv("Executable", &exe.display().to_string());
            ui::kv("Dock Edge", args.edge.as_str());
            ui::kv("Language", args.lang.as_str());
            Ok(())
        }
        Err(SidebarInstallError::NotInstalled) if auto_install => {
            let install_args = SidebarInstallArgs {
                repo: "acking-you/liftgate".to_owned(),
                ..SidebarInstallArgs::default()
            };
            run_sidebar_install(state_paths, install_args).await?;
            let exe = launch_sidebar(state_paths, &args).map_err(map_sidebar_error)?;
            ui::headline(Tone::Ok, "Launched Liftgate Sidebar HUD");
            ui::kv("Executable", &exe.display().to_string());
            Ok(())
        }
        Err(SidebarInstallError::NotInstalled) => {
            let bin = invoked_bin_name();
            ui::headline(Tone::Warn, "Liftgate Sidebar is not installed yet");
            ui::cmd_hint(
                "Install verified release from GitHub",
                &format!("{bin} sidebar install"),
            );
            ui::cmd_hint(
                "Or install and launch in one step",
                &format!("{bin} sidebar --install"),
            );
            Ok(())
        }
        Err(err) => Err(map_sidebar_error(err)),
    }
}

fn run_sidebar_status(state_paths: &StatePaths, args: SidebarStatusArgs) -> Result<(), CliError> {
    let report = inspect_sidebar_status(state_paths).map_err(map_sidebar_error)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }
    let bin = invoked_bin_name();
    if report.installed {
        let tag = report
            .manifest
            .as_ref()
            .map_or("unknown", |m| m.tag.as_str());
        ui::headline(Tone::Ok, &format!("Liftgate Sidebar installed · {tag}"));
        if let Some(m) = &report.manifest {
            ui::kv("Target", &m.target_triple);
            ui::kv("Executable", &m.executable_path);
            ui::kv("SHA-256", &m.sha256);
            ui::kv("Prefs File", &report.prefs_path);
        }
        ui::cmd_hint("Launch sidebar", &format!("{bin} sidebar"));
        ui::cmd_hint(
            "Check for updates",
            &format!("{bin} sidebar install --check"),
        );
    } else {
        ui::headline(Tone::Muted, "Liftgate Sidebar is not installed");
        ui::kv("Host Target", &report.host_target);
        ui::kv("Install Path", &report.install_dir);
        ui::cmd_hint(
            "Install from GitHub Releases",
            &format!("{bin} sidebar install"),
        );
    }
    Ok(())
}

async fn run_sidebar_snapshot(
    state_paths: &StatePaths,
    args: SidebarSnapshotArgs,
) -> Result<(), CliError> {
    let config = SidebarConfig {
        state_dir: Some(state_paths.root().display().to_string()),
        listen: args.listen.map(|addr| addr.to_string()),
        remote: args.remote,
        api_key: args.api_key,
    };
    let options = SnapshotOptions {
        refresh_quota: args.refresh,
        cache_only_quota: !args.refresh,
        tz_offset_mins: 0,
        target_override: None,
    };
    let snap = fetch_snapshot(&config, &options).await;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&snap).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }
    ui::headline(
        if snap.gateway.connected {
            Tone::Ok
        } else {
            Tone::Warn
        },
        &format!(
            "Liftgate Sidebar Snapshot · {} · {}",
            snap.gateway.target_name,
            if snap.gateway.connected {
                "ONLINE"
            } else {
                "OFFLINE"
            }
        ),
    );
    ui::kv("Dashboard", &snap.gateway.dashboard_url);
    ui::kv(
        "Accounts",
        &format!(
            "{} logged in / {} total",
            snap.overview.logged_in_count, snap.overview.total_count
        ),
    );
    ui::kv(
        "Cost (30d / 1d)",
        &format!(
            "${:.2} / ${:.2}",
            snap.overview.cost_30d_usd, snap.overview.cost_1d_usd
        ),
    );
    let mut table = ui::new_table(&[
        "Instance",
        "Status",
        "Plan",
        "Quota",
        "30d Tokens",
        "30d Cost",
    ]);
    for inst in &snap.instances {
        let quota_str = inst
            .primary_meter
            .as_ref()
            .and_then(|m| m.remaining_pct)
            .map_or_else(|| "—".to_owned(), |pct| format!("{pct:.0}% left"));
        table.add_row(vec![
            Cell::new(&inst.display_name),
            ui::status_cell(
                if inst.logged_in {
                    "READY"
                } else {
                    &inst.readiness
                },
                if inst.logged_in {
                    Tone::Ok
                } else {
                    Tone::Muted
                },
            ),
            Cell::new(inst.plan.as_deref().unwrap_or("—")),
            Cell::new(quota_str),
            ui::right_cell(inst.tokens_30d.to_string()),
            ui::right_cell(format!("${:.2}", inst.cost_30d_usd)),
        ]);
    }
    println!("{table}");
    Ok(())
}

fn run_sidebar_uninstall(
    state_paths: &StatePaths,
    args: SidebarUninstallArgs,
) -> Result<(), CliError> {
    let out = uninstall_sidebar(state_paths, args.purge).map_err(map_sidebar_error)?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }
    if out.removed_bundle {
        ui::headline(Tone::Ok, "Removed Liftgate Sidebar bundle");
        ui::kv("Directory", &out.sidebar_dir);
        if out.removed_prefs {
            ui::kv("Preferences", "removed (--purge)");
        }
    } else {
        ui::headline(Tone::Muted, "Liftgate Sidebar was not installed");
    }
    Ok(())
}

fn map_sidebar_error(err: SidebarInstallError) -> CliError {
    match err {
        SidebarInstallError::Core(cli) => cli,
        SidebarInstallError::Transfer(upg) => CliError::Upgrade(upg),
        other => CliError::StateIo {
            path: PathBuf::from("sidebar"),
            source: std::io::Error::other(other.to_string()),
        },
    }
}
