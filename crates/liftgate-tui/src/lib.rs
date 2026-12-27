//! Shared CLI dispatcher, interactive Ratatui cockpit, and terminal rendering for `liftgate` and `lg`.

#![forbid(unsafe_code)]

pub(crate) mod render;
pub(crate) mod tui;
pub(crate) use liftgate_cli_ui as ui;

use std::ffi::OsString;
use std::io::{IsTerminal as _, Write as _, stdin, stdout};
use std::process::ExitCode;

use clap::{CommandFactory as _, FromArgMatches as _};
use liftgate_cli_args::{
    AgyArgs, AgyCommand, AgyInstallArgs, AgyLoginArgs, AgyStatusArgs, AutoUpdateArgs, ClaudeArgs,
    ClaudeDesktopArgs, Cli, CodexAppArgs, CodexArgs, Commands, ConfigArgs, DoctorArgs, DshArgs,
    InstallCommand, ModelsArgs, OmpArgs, OpencodeArgs, PiArgs, RestartArgs, ServeArgs, StartArgs,
    TopArgs, UiArgs, UninstallCommand, UpgradeArgs, WorkBuddyBuild, invoked_bin_name,
    normalize_harness_args, write_completions,
};
use liftgate_core::{
    agy_manager, auto_update, daemon, desktop,
    error::CliError,
    serve::{self, ServeReadyInfo},
    state::{StatePaths, resolve_effective_agy_bin},
    upgrade,
};
use liftgate_server::job::install_panic_cleanup_hook;
use tracing_subscriber::EnvFilter;

use crate::tui::CockpitAction;

/// Parse per-installation resource settings before starting worker threads.
/// Only the executable owns the process allocator.
pub fn entry(configure_allocator: impl FnOnce(&mut tokio::runtime::Builder)) -> ExitCode {
    install_panic_cleanup_hook();
    upgrade::sweep_stale_backups();

    let raw_args: Vec<OsString> = std::env::args_os().collect();
    let bin_name = invoked_bin_name();
    let bare_interactive_invocation =
        raw_args.len() <= 1 && stdin().is_terminal() && stdout().is_terminal();

    let normalized_args = normalize_harness_args(raw_args);
    let mut cmd = Cli::command().bin_name(&bin_name);
    let matches = match cmd.try_get_matches_from_mut(normalized_args) {
        Ok(m) => m,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(2));
        }
    };
    // Clap conflicts also match values from the environment. An inherited
    // image route must not keep someone from opening a native login.
    if let Some((_, args)) = matches.subcommand()
        && args.try_contains_id("native_selection").unwrap_or(false)
        && args.value_source("image_provider") == Some(clap::parser::ValueSource::CommandLine)
    {
        let _ = cmd
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "--image-provider requires a gateway launch",
            )
            .print();
        return ExitCode::from(2);
    }
    let parsed = match Cli::from_arg_matches(&matches) {
        Ok(c) => c,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(2));
        }
    };

    let is_foreground_server = matches!(
        parsed.command,
        Some(Commands::Serve(_) | Commands::InternalDaemonServe)
    ) || (parsed.command.is_none() && !bare_interactive_invocation);
    let default_level = if is_foreground_server { "info" } else { "warn" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(ui::use_color_stderr())
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    match bootstrap(
        parsed,
        bare_interactive_invocation,
        &bin_name,
        configure_allocator,
    ) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            if is_foreground_server {
                tracing::error!(error = %err, "gateway exited with error");
                let mut source = std::error::Error::source(&err);
                while let Some(cause) = source {
                    tracing::error!(cause = %cause, "caused by");
                    source = cause.source();
                }
            } else {
                ui::print_cli_error(&err, &bin_name);
            }
            ExitCode::FAILURE
        }
    }
}

fn bootstrap(
    mut cli: Cli,
    bare_interactive_invocation: bool,
    bin_name: &str,
    configure_allocator: impl FnOnce(&mut tokio::runtime::Builder),
) -> Result<i32, CliError> {
    #[cfg(unix)]
    if let Some(Commands::InternalCodexAppStdio { args }) = &cli.command {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(CliError::RuntimeInit)?;
        let status = runtime.block_on(desktop::run_codex_app_stdio(args));
        // A pending OS stdin read cannot be cancelled on Unix.
        runtime.shutdown_background();
        return status;
    }
    if matches!(cli.command, Some(Commands::InternalAgyImageHook)) {
        return Ok(answer_image_hook());
    }
    let state_paths = StatePaths::resolve(cli.state_dir.take())?;
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    if !matches!(
        cli.command,
        Some(
            Commands::Resources(_)
                | Commands::Terminal(_)
                | Commands::Stop
                | Commands::Logs(_)
                | Commands::Ui(UiArgs {
                    command: Some(_),
                    ..
                })
        )
    ) {
        let limits = liftgate_core::resources::initialize(&state_paths)?;
        builder.worker_threads(limits.runtime_threads);
        configure_allocator(&mut builder);
    } else {
        // Stop, diagnosis and repair must still run with invalid settings.
        builder.worker_threads(1);
    }
    let runtime = builder
        .enable_all()
        .build()
        .map_err(CliError::RuntimeInit)?;
    runtime.block_on(dispatch(
        cli,
        state_paths,
        bare_interactive_invocation,
        bin_name,
    ))
}

/// `agy` takes the refusal next to the hook if this does not succeed.
fn answer_image_hook() -> i32 {
    let answered = std::env::current_dir().and_then(|dir| {
        let answer = liftgate_provider_agy_images::hook::answer(std::io::stdin(), &dir);
        writeln!(std::io::stdout(), "{answer}")
    });
    i32::from(answered.is_err())
}

async fn dispatch(
    cli: Cli,
    state_paths: StatePaths,
    bare_interactive_invocation: bool,
    bin_name: &str,
) -> Result<i32, CliError> {
    // Local-only commands never touch the lifecycle of gateway-managed apps.
    let local_account = match &cli.command {
        Some(Commands::Account(_) | Commands::Native(_)) => true,
        Some(Commands::Codex(args)) => args.selection.requested(),
        Some(Commands::CodexApp(args)) => args.selection.requested(),
        _ => false,
    };
    if !local_account {
        agy_manager::sweep_stale_agy_backups(&state_paths);
    }
    if !local_account
        && !matches!(
            cli.command,
            Some(
                Commands::InternalDesktopWatch(_)
                    | Commands::InternalDesktopMsixLaunch(_)
                    | Commands::InternalDaemonRespawn(_)
            )
        )
    {
        desktop::sweep_stale_desktop_sessions(&state_paths);
    }

    if let Some(raw) = cli
        .command
        .as_ref()
        .and_then(liftgate_core::harness::harness_remote)
    {
        let desktop = matches!(&cli.command, Some(Commands::CodexApp(_)))
            || matches!(&cli.command, Some(Commands::Codex(a)) if a.app);
        if !desktop || desktop::codex_ssh_target(&state_paths, raw)?.is_none() {
            daemon::prepare_harness_remote(&state_paths, raw, render::prompt_machine_key).await?;
        }
    }
    match cli.command {
        None if bare_interactive_invocation => {
            let Some(action) = tui::run_cockpit(&state_paths).await? else {
                return Ok(0);
            };
            dispatch_cockpit_action(&state_paths, action).await
        }
        None => {
            run_foreground_serve(&state_paths, cli.serve).await?;
            Ok(0)
        }
        Some(Commands::Top(args)) => {
            tui::run_top(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::InternalDaemonServe) => {
            serve::run_managed_serve(&state_paths).await?;
            Ok(0)
        }
        Some(Commands::Serve(args)) => {
            run_foreground_serve(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Start(args)) => {
            render::run_start(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Stop) => {
            render::run_stop(&state_paths).await?;
            Ok(0)
        }
        Some(Commands::Restart(args)) => {
            render::run_restart(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Status(args)) => {
            render::run_status(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Logs(args)) => {
            render::run_logs(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Ui(args)) => {
            render::run_ui(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Models(args)) => {
            render::run_models(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Native(args)) => {
            liftgate_core::harness::run_native(&state_paths, args).await
        }
        Some(Commands::Account(command)) => {
            render::run_account(&state_paths, command).await?;
            Ok(0)
        }
        Some(Commands::Claude(args)) => render::run_claude_cli(&state_paths, args).await,
        Some(Commands::ClaudeDesktop(args)) => {
            render::run_claude_desktop_cli(&state_paths, args).await
        }
        Some(Commands::Codex(args)) => render::run_codex_cli(&state_paths, args).await,
        Some(Commands::CodexApp(args)) => render::run_codex_app_cli(&state_paths, args).await,
        Some(Commands::CodexSessions(args)) => desktop::codex_sessions(&state_paths, args).await,
        Some(Commands::WorkBuddy(args)) => {
            render::run_workbuddy_cli(&state_paths, args, WorkBuddyBuild::Cn).await
        }
        Some(Commands::WorkBuddyAi(args)) => {
            render::run_workbuddy_cli(&state_paths, args, WorkBuddyBuild::Ai).await
        }
        Some(Commands::Opencode(args)) => render::run_opencode_cli(&state_paths, args).await,
        Some(Commands::Omp(args)) => render::run_omp_cli(&state_paths, args).await,
        Some(Commands::Pi(args)) => render::run_pi_cli(&state_paths, args).await,
        Some(Commands::Dsh(args)) => render::run_dsh_cli(&state_paths, args).await,
        #[cfg(unix)]
        Some(Commands::InternalCodexAppStdio { args }) => desktop::run_codex_app_stdio(&args).await,
        Some(Commands::InternalAgyImageHook) => Ok(answer_image_hook()),
        Some(Commands::InternalDesktopWatch(args)) => {
            desktop::run_desktop_watch(args).await?;
            Ok(0)
        }
        Some(Commands::InternalDesktopMsixLaunch(args)) => {
            desktop::run_desktop_msix_launch(args)?;
            Ok(0)
        }
        Some(Commands::InternalDaemonRespawn(args)) => {
            auto_update::execute_daemon_respawn(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Config(args)) => {
            render::run_config(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Doctor(args)) => {
            render::run_doctor(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Install(InstallCommand::Sidebar(args))) => {
            render::run_sidebar_install(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Uninstall(UninstallCommand::Sidebar(args))) => {
            render::run_sidebar_uninstall(&state_paths, args)?;
            Ok(0)
        }
        Some(Commands::Sidebar(args)) => {
            render::run_sidebar(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Upgrade(args)) => {
            render::run_upgrade(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::AutoUpdate(args)) => {
            render::run_auto_update(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Provider(args)) => {
            render::run_provider(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Route(args)) => {
            render::run_route(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Session(args)) => {
            render::run_session(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Trace(args)) => {
            render::run_trace(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Cooldown(args)) => {
            render::run_cooldown(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Guide(args)) => {
            render::run_guide(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Mcp(args)) => {
            render::run_mcp(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Agy(args)) => render::run_agy(&state_paths, args).await,
        Some(Commands::Proxy(args)) => {
            render::run_proxy(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Quota(args)) => render::run_quota(&state_paths, &args).await,
        Some(Commands::Resources(args)) => {
            render::run_resources(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Terminal(command)) => {
            use liftgate_cli_args::TerminalCommand;
            match command {
                TerminalCommand::Grant { minutes } => {
                    eprintln!(
                        "Full shell access as the gateway account for {minutes} min. Share only with a trusted operator. Run 'lg terminal revoke' to end access."
                    );
                    liftgate_core::grant_terminal(state_paths.root(), minutes)?;
                }
                TerminalCommand::Revoke => {
                    liftgate_core::revoke_terminal(state_paths.root())?;
                    eprintln!("Terminal grant revoked.");
                }
            }
            Ok(0)
        }
        Some(Commands::Remote(args)) => {
            render::run_remote(&state_paths, args).await?;
            Ok(0)
        }
        Some(Commands::Alias(args)) => {
            render::run_alias(args)?;
            Ok(0)
        }
        Some(Commands::Completions(args)) => {
            let mut output = stdout().lock();
            match write_completions(
                args.shell,
                args.bin.as_deref().unwrap_or(bin_name),
                &mut output,
            )
            .and_then(|()| output.flush())
            {
                Ok(()) => Ok(0),
                Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(0),
                Err(err) => Err(CliError::CompletionOutput(err)),
            }
        }
    }
}

async fn run_foreground_serve(state_paths: &StatePaths, args: ServeArgs) -> Result<(), CliError> {
    let banner_cb = |info: &ServeReadyInfo| {
        ui::print_serve_ready_banner(
            &info.listen_url,
            &info.dashboard_url,
            &info.default_model,
            &info.acp_mode,
            info.auth_enabled,
            info.full_ui_embedded,
            info.agy_proxy_display.as_deref(),
            info.lg_auto_update,
            info.agy_auto_update,
            info.vision_offload,
            info.mcp_tool_bridge,
        );
    };
    serve::run_serve_with_hook(state_paths, args, Some(&banner_cb)).await
}

async fn dispatch_cockpit_action(
    state_paths: &StatePaths,
    action: CockpitAction,
) -> Result<i32, CliError> {
    match action {
        CockpitAction::LaunchCodex => {
            render::run_codex_cli(state_paths, CodexArgs::default_interactive()).await
        }
        CockpitAction::LaunchClaude => {
            render::run_claude_cli(state_paths, ClaudeArgs::default_interactive()).await
        }
        CockpitAction::LaunchOpenCode => {
            render::run_opencode_cli(state_paths, OpencodeArgs::default_interactive()).await
        }
        CockpitAction::LaunchOmp => {
            render::run_omp_cli(state_paths, OmpArgs::default_interactive()).await
        }
        CockpitAction::LaunchPi => {
            render::run_pi_cli(state_paths, PiArgs::default_interactive()).await
        }
        CockpitAction::LaunchDsh => {
            render::run_dsh_cli(state_paths, DshArgs::default_interactive()).await
        }
        CockpitAction::LaunchCodexApp => {
            render::run_codex_app_cli(state_paths, CodexAppArgs::default_interactive()).await
        }
        CockpitAction::LaunchClaudeDesktop => {
            render::run_claude_desktop_cli(state_paths, ClaudeDesktopArgs::default_interactive())
                .await
        }
        CockpitAction::OpenTop => {
            tui::run_top(
                state_paths,
                TopArgs {
                    listen: None,
                    remote: None,
                    api_key: None,
                    interval_ms: 1_000,
                    auto_start: false,
                },
            )
            .await?;
            Ok(0)
        }
        CockpitAction::PickModel => {
            render::run_models(
                state_paths,
                ModelsArgs {
                    listen: None,
                    remote: None,
                    api_key: None,
                    pick: true,
                    json: false,
                    no_start: false,
                },
            )
            .await?;
            Ok(0)
        }
        CockpitAction::OpenWebUi => {
            render::run_ui(
                state_paths,
                UiArgs {
                    command: None,
                    listen: None,
                    remote: None,
                    api_key: None,
                    print: false,
                    no_start: false,
                },
            )
            .await?;
            Ok(0)
        }
        CockpitAction::StartOrRestart => {
            let managed_running = state_paths
                .read_daemon()?
                .is_some_and(|d| daemon::is_pid_alive(d.pid));
            if managed_running {
                render::run_restart(state_paths, RestartArgs::default()).await?;
            } else {
                render::run_start(
                    state_paths,
                    StartArgs {
                        serve: ServeArgs::default(),
                        force: false,
                        open: false,
                    },
                )
                .await?;
            }
            Ok(0)
        }
        CockpitAction::AgyManage => {
            let settings = state_paths.read_settings()?;
            if resolve_effective_agy_bin(None, &settings).is_none() {
                let _ =
                    render::run_agy_install(state_paths, AgyInstallArgs::default(), false).await?;
                Ok(0)
            } else {
                render::run_agy(
                    state_paths,
                    AgyArgs {
                        agy_bin: None,
                        json: false,
                        action: Some(AgyCommand::Status(AgyStatusArgs::default())),
                    },
                )
                .await
            }
        }
        CockpitAction::AgyLogin => {
            render::run_agy_login(
                state_paths,
                None,
                AgyLoginArgs {
                    install: true,
                    proxy: None,
                    no_restart: false,
                    provider: None,
                },
            )
            .await
        }
        CockpitAction::SyncConfig => {
            render::run_config(state_paths, ConfigArgs::default_local()).await?;
            Ok(0)
        }
        CockpitAction::Doctor => {
            render::run_doctor(
                state_paths,
                DoctorArgs {
                    agy_bin: None,
                    listen: None,
                    remote: None,
                    api_key: None,
                    json: false,
                },
            )
            .await?;
            Ok(0)
        }
        CockpitAction::AutoUpdateManage => {
            render::run_auto_update(state_paths, AutoUpdateArgs::default()).await?;
            Ok(0)
        }
        CockpitAction::Upgrade => {
            render::run_upgrade(
                state_paths,
                UpgradeArgs {
                    repo: "acking-you/liftgate".to_owned(),
                    ..UpgradeArgs::default()
                },
            )
            .await?;
            Ok(0)
        }
        CockpitAction::StopGateway => {
            render::run_stop(state_paths).await?;
            Ok(0)
        }
    }
}
