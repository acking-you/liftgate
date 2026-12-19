//! Native execution deliberately branches before any gateway discovery,
//! model translation, configuration sync, MCP installation or permission flags.

use super::{
    ResolvedCommand, resolve_codex_command, resolve_omp_command, resolve_pi_command,
    spawn_and_wait_interactive,
};
use crate::cli::{CodexAppArgs, NativeArgs};
use crate::error::CliError;
use crate::state::{StatePaths, resolve_effective_agy_bin};
use liftgate_harness::codex::{
    conflicts_with_codex_gateway, has_explicit_codex_config_key, toml_inline_string,
};
use liftgate_local_accounts::{Account, Accounts, Client};
use liftgate_provider_instances::{AgyHome, state_dir_remove_vars, state_dir_vars};
use std::path::{Path, PathBuf};

pub async fn run_native(paths: &StatePaths, args: NativeArgs) -> Result<i32, CliError> {
    let client: Client = args.client.parse()?;
    if client == Client::CodexApp {
        let mut app = CodexAppArgs::default_interactive();
        app.wait = args.wait;
        app.codex_app_bin = std::env::var_os("CODEX_APP_BIN").map(PathBuf::from);
        app.selection.native = true;
        app.selection.native_account = args.account;
        app.passthrough_args = args.args;
        let outcome = crate::desktop::launch_codex_app(paths, app).await?;
        eprintln!("{}", outcome.headline);
        return Ok(0);
    }
    if client == Client::AgyApp {
        if !args.args.is_empty() {
            return Err(CliError::NativeLaunch(
                "Antigravity App accepts no extra launch arguments",
            ));
        }
        let index = Accounts::read(paths.root())?;
        let account = index.find(client, args.account.as_deref())?;
        eprintln!("Antigravity App · {} (native)", account.name());
        return launch_antigravity_app(paths, account, args.wait).await;
    }
    if args.wait {
        return Err(CliError::NativeLaunch(
            "--wait applies to desktop apps only",
        ));
    }
    let explicit = (client == Client::Codex)
        .then(|| std::env::var_os("CODEX_BIN"))
        .flatten()
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    launch_cli(
        paths,
        client,
        args.account.as_deref(),
        explicit.as_deref(),
        &args.args,
    )
    .await
}

/// The official App and CLI share one Google sign-in. Always use the same
/// home policy as the CLI that verified it (including OS credential isolation).
async fn agy_env(
    paths: &StatePaths,
    home: &Path,
    command: &mut tokio::process::Command,
) -> Result<(), CliError> {
    let isolated = AgyHome::new(home);
    crate::agy_manager::prepare_agy_home(&isolated).await?;
    let proxy = paths.resolve_effective_default_proxy(None, &paths.read_settings()?)?;
    crate::agy_manager::configure_agy_env(command, proxy.as_ref(), Some(&isolated));
    for key in crate::desktop::codex_parent_env().chain(["AGY_REMOTE", "LG_ASSISTANT_SEGMENT"]) {
        command.env_remove(key);
    }
    Ok(())
}

/// The page can only open the selected App. It never supplies a program,
/// arguments, a workspace, an environment, or an alternate credential source.
pub(crate) async fn open_local_app(
    paths: &StatePaths,
    client: Client,
    account: &Account,
) -> Result<(), CliError> {
    if !account.supports(client) {
        return Err(liftgate_local_accounts::Error::Unsupported.into());
    }
    match client {
        Client::CodexApp => {
            let mut args = CodexAppArgs::default_interactive();
            args.codex_app_bin = std::env::var_os("CODEX_APP_BIN").map(PathBuf::from);
            crate::desktop::open_native_codex(paths, account, args, false)
                .await
                .map(drop)
        }
        Client::AgyApp => launch_antigravity_app(paths, account, false)
            .await
            .map(drop),
        _ => Err(liftgate_local_accounts::Error::Unsupported.into()),
    }
}

async fn launch_antigravity_app(
    paths: &StatePaths,
    account: &Account,
    wait: bool,
) -> Result<i32, CliError> {
    let executable = crate::desktop::resolve_antigravity_app()?;
    let home = account.home(paths.root())?;
    let data = account.desktop_dir(paths.root())?;
    let mut command = tokio::process::Command::new(&executable);
    agy_env(paths, &home, &mut command).await?;
    // Keep Chromium storage and its single-instance lock separate from
    // every other account, including the user's normal desktop session.
    let mut flag = std::ffi::OsString::from("--user-data-dir=");
    flag.push(&data);
    command.arg(flag).current_dir(&home);
    #[cfg(windows)]
    command
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", home.join("AppData/Local"));
    let mut child =
        crate::desktop::spawn_desktop_command("Antigravity App", command.into_std(), false)?;
    if wait {
        let status = child
            .wait()
            .await
            .map_err(|source| CliError::HarnessSpawn {
                tool: "agy-app",
                path: executable,
                source,
            })?;
        return Ok(status.code().unwrap_or(1));
    }
    Ok(0)
}

fn direct(program: impl Into<PathBuf>) -> ResolvedCommand {
    ResolvedCommand {
        program: program.into(),
        prefix_args: Vec::new(),
    }
}

pub(super) async fn launch_cli(
    paths: &StatePaths,
    client: Client,
    name: Option<&str>,
    explicit: Option<&Path>,
    args: &[String],
) -> Result<i32, CliError> {
    let index = Accounts::read(paths.root())?;
    let account = index.find(client, name)?;
    let home = account.home(paths.root())?;
    let driver = client.driver();
    let resolved = match client {
        Client::Codex => resolve_codex_command(explicit)?,
        Client::CodexApp | Client::AgyApp => {
            return Err(CliError::NativeLaunch("use the desktop launcher"));
        }
        Client::Pi => resolve_pi_command(None)?,
        Client::Omp => resolve_omp_command(None)?,
        Client::Grok | Client::CodeBuddy => direct(client.slug()),
        Client::Agy => {
            let bin = std::env::var_os("AGY_BIN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            direct(
                resolve_effective_agy_bin(bin, &paths.read_settings()?)
                    .ok_or(CliError::AgyBinaryNotFound)?,
            )
        }
    };
    let mut command = tokio::process::Command::new(&resolved.program);
    command.args(&resolved.prefix_args);
    for key in state_dir_remove_vars(driver)
        .iter()
        .chain(driver.credential_envs())
        .copied()
        .chain([
            "LIFTGATE_API_KEY",
            "LIFTGATE_URL",
            "LIFTGATE_REMOTE",
            "LIFTGATE_IMAGE_PROVIDER",
            "AGY_GATEWAY_API_KEY",
            "AGY_REMOTE",
            "LG_ASSISTANT_SEGMENT",
        ])
    {
        command.env_remove(key);
    }
    for key in state_dir_vars(driver) {
        command.env(key, &home);
    }
    let flags = liftgate_harness::args_util::slice_before_double_dash(args);
    match client {
        Client::Codex => {
            if conflicts_with_codex_gateway(args)
                || has_explicit_codex_config_key(args, "sqlite_home")
            {
                return Err(CliError::NativeLaunch(
                    "a native account owns the Codex sign-in, endpoint and SQLite home",
                ));
            }
            for key in crate::desktop::codex_parent_env() {
                command.env_remove(key);
            }
            // A shared daemon can belong to a different login. A trusted
            // project's sqlite_home would otherwise override the environment.
            if !flags.iter().any(|arg| arg == "--no-daemon") {
                command.arg("--no-daemon");
            }
            let path = home.to_str().ok_or(CliError::NativeLaunch(
                "Codex requires a UTF-8 account directory",
            ))?;
            command
                .arg("-c")
                .arg(format!("sqlite_home={}", toml_inline_string(path)));
        }
        Client::Agy => {
            if flags
                .iter()
                .any(|a| matches!(a.split('=').next(), Some("--gemini-dir" | "--gemini_dir")))
            {
                return Err(CliError::NativeLaunch(
                    "the selected account owns agy's home",
                ));
            }
            agy_env(paths, &home, &mut command).await?;
        }
        Client::Grok
        | Client::Pi
        | Client::Omp
        | Client::CodeBuddy
        | Client::CodexApp
        | Client::AgyApp => {}
    }
    command.args(args);
    eprintln!("{} · {} (native)", client.slug(), account.name());
    spawn_and_wait_interactive(paths, client.slug(), &resolved.program, command).await
}
