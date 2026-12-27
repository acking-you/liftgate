//! Desktop component commands share a single installation and launch path.
use super::*;
use liftgate_core::error::{CommandError, CommandFailure};
use liftgate_sidebar_core::{SidebarConfig, SidebarError, SnapshotOptions, fetch_snapshot};
use liftgate_sidebar_install::{
    SidebarInstallError, inspect_sidebar_status, install_sidebar_with_progress, launch_sidebar,
    uninstall_sidebar,
};

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(transparent)]
    Install(#[from] SidebarInstallError),
    #[error(transparent)]
    Gateway(#[from] SidebarError),
    #[error("Could not encode the sidebar report")]
    Json(#[from] serde_json::Error),
}

impl CommandFailure for Failure {
    fn recovery_hint(&self, bin: &str) -> Option<String> {
        match self {
            Self::Install(SidebarInstallError::NotInstalled) => Some(format!(
                "Run '{bin} install sidebar --launch' to install and open it."
            )),
            Self::Install(_) | Self::Gateway(_) | Self::Json(_) => None,
        }
    }
}

fn failure(err: impl Into<Failure>) -> CliError {
    match err.into() {
        Failure::Install(SidebarInstallError::Core(err)) => err,
        Failure::Install(SidebarInstallError::Transfer(err)) => CliError::Upgrade(err),
        other => CommandError::new(other).into(),
    }
}

fn json(report: &impl serde::Serialize) -> Result<(), CliError> {
    println!("{}", serde_json::to_string_pretty(report).map_err(failure)?);
    Ok(())
}

pub async fn run_sidebar(paths: &StatePaths, args: SidebarArgs) -> Result<(), CliError> {
    match args.command.unwrap_or(SidebarCommand::Launch(args.launch)) {
        SidebarCommand::Install(args) => run_sidebar_install(paths, args).await,
        SidebarCommand::Status(args) => run_sidebar_status(paths, args),
        SidebarCommand::Snapshot(args) => run_sidebar_snapshot(paths, args).await,
        SidebarCommand::Uninstall(args) => run_sidebar_uninstall(paths, args),
        SidebarCommand::Launch(args) => {
            let launched = match launch_sidebar(paths, &args) {
                Err(SidebarInstallError::NotInstalled) if args.install => {
                    run_sidebar_install(
                        paths,
                        SidebarInstallArgs {
                            repo: std::env::var("LIFTGATE_UPDATE_REPO")
                                .unwrap_or_else(|_| "acking-you/liftgate".into()),
                            base_url: std::env::var("LIFTGATE_SIDEBAR_RELEASE_BASE_URL").ok(),
                            ..SidebarInstallArgs::default()
                        },
                    )
                    .await?;
                    launch_sidebar(paths, &args)
                }
                result => result,
            }
            .map_err(failure)?;
            if !args.foreground {
                ui::headline(Tone::Ok, "Opened Liftgate Sidebar");
                ui::kv("Executable", &launched.display().to_string());
            }
            Ok(())
        }
    }
}

pub async fn run_sidebar_install(
    paths: &StatePaths,
    args: SidebarInstallArgs,
) -> Result<(), CliError> {
    let progress = (!args.json).then(|| {
        let (sender, receiver) = watch::channel(TransferProgress::checking(
            "Checking Sidebar releases…".to_owned(),
        ));
        (sender, TransferProgressDisplay::start(receiver))
    });
    let result =
        install_sidebar_with_progress(paths, &args, progress.as_ref().map(|(tx, _)| tx)).await;
    if let Some((_, display)) = progress {
        display.finish_and_clear().await;
    }
    let report = result.map_err(failure)?;
    if args.launch {
        launch_sidebar(paths, &SidebarLaunchArgs::default()).map_err(failure)?;
    }
    if args.json {
        return json(&report);
    }
    ui::headline(
        Tone::Ok,
        &format!(
            "Liftgate Sidebar {} · {}",
            report.tag,
            report.status.replace('_', " ")
        ),
    );
    ui::kv("Target", &report.target_triple);
    ui::kv("Release", &report.release_url);
    if let Some(sha) = report.sha256 {
        ui::kv("SHA-256", &sha);
    }
    if !args.launch {
        let bin = paths.command_prefix();
        if args.check && report.update_available {
            ui::cmd_hint(
                "Install and open",
                &format!("{bin} install sidebar --launch"),
            );
        } else {
            ui::cmd_hint("Open the sidebar", &format!("{bin} sidebar"));
        }
    }
    Ok(())
}

fn run_sidebar_status(paths: &StatePaths, args: SidebarStatusArgs) -> Result<(), CliError> {
    let report = inspect_sidebar_status(paths).map_err(failure)?;
    if args.json {
        return json(&report);
    }
    let bin = paths.command_prefix();
    if let Some(m) = report.manifest.filter(|_| report.installed) {
        ui::headline(Tone::Ok, &format!("Liftgate Sidebar · {}", m.tag));
        ui::kv("Target", &m.target_triple);
        ui::kv("Executable", &m.executable_path);
        ui::kv("SHA-256", &m.sha256);
        ui::kv("Preferences", &report.prefs_path);
        ui::cmd_hint("Open the sidebar", &format!("{bin} sidebar"));
        ui::cmd_hint(
            "Check for updates",
            &format!("{bin} sidebar update --check"),
        );
    } else {
        ui::headline(Tone::Muted, "Liftgate Sidebar is not installed");
        ui::kv("Host", &report.host_target);
        ui::cmd_hint(
            "Install and open",
            &format!("{bin} install sidebar --launch"),
        );
    }
    Ok(())
}

async fn run_sidebar_snapshot(
    paths: &StatePaths,
    args: SidebarSnapshotArgs,
) -> Result<(), CliError> {
    let config = SidebarConfig {
        state_dir: Some(paths.root().into()),
        listen: args.listen.map(|addr| addr.to_string()),
        remote: args.remote,
    };
    let options = SnapshotOptions {
        refresh_quota: args.refresh,
        cache_only_quota: !args.refresh,
        ..SnapshotOptions::default()
    };
    let snap = fetch_snapshot(&config, &options).await.map_err(failure)?;
    if args.json {
        return json(&snap);
    }
    let gateway = &snap.gateway;
    let (tone, state) = if gateway.connected {
        (Tone::Ok, "online")
    } else {
        (Tone::Warn, "offline")
    };
    ui::headline(tone, &format!("{} · {state}", gateway.target_name));
    ui::kv("Dashboard", &gateway.dashboard_url);
    ui::kv(
        "Accounts",
        &format!(
            "{} signed in / {} total",
            snap.overview.logged_in_count, snap.overview.total_count
        ),
    );
    let cost = snap.overview.activity.as_ref().map_or_else(
        || "unavailable".into(),
        |a| format!("$ {:.2} / $ {:.2}", a.cost_30d_usd, a.cost_1d_usd),
    );
    ui::kv("Cost (30d / 1d)", &cost);
    let mut table = ui::new_table(&[
        "Instance",
        "Status",
        "Plan",
        "Quota",
        "30d Tokens",
        "30d Cost",
    ]);
    for inst in &snap.instances {
        let quota = inst
            .primary_meter
            .as_ref()
            .and_then(|m| m.remaining_pct)
            .map_or_else(|| "—".into(), |v| format!("{v:.0}% left"));
        let activity = inst.activity.as_ref();
        table.add_row(vec![
            Cell::new(&inst.display_name),
            if inst.logged_in {
                ui::status_cell("READY", Tone::Ok)
            } else {
                ui::status_cell(
                    if inst.enabled {
                        "UNVERIFIED"
                    } else {
                        "DISABLED"
                    },
                    Tone::Muted,
                )
            },
            Cell::new(inst.plan.as_deref().unwrap_or("—")),
            Cell::new(quota),
            ui::right_cell(activity.map_or_else(|| "—".into(), |a| a.tokens_30d.to_string())),
            ui::right_cell(
                activity.map_or_else(|| "—".into(), |a| format!("$ {:.2}", a.cost_30d_usd)),
            ),
        ]);
    }
    println!("{table}");
    Ok(())
}

pub fn run_sidebar_uninstall(
    paths: &StatePaths,
    args: SidebarUninstallArgs,
) -> Result<(), CliError> {
    let out = uninstall_sidebar(paths, args.purge).map_err(failure)?;
    if args.json {
        return json(&out);
    }
    if out.removed_bundle {
        ui::headline(Tone::Ok, "Removed Liftgate Sidebar");
    } else {
        ui::headline(Tone::Muted, "Liftgate Sidebar was not installed");
    }
    if out.removed_prefs {
        ui::kv("Preferences", "removed");
    }
    Ok(())
}
