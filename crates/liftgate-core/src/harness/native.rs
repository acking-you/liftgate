//! Native execution deliberately branches before any gateway discovery,
//! model translation, configuration sync, MCP installation or permission flags.

use super::{
    ResolvedCommand, resolve_codex_command, resolve_omp_command, resolve_pi_command,
    spawn_and_wait_interactive,
};
use crate::cli::{CodexAppArgs, NativeArgs};
use crate::error::CliError;
use crate::state::{StatePaths, resolve_effective_agy_bin};
use liftgate_harness::codex::{conflicts_with_native_codex, toml_inline_string};
use liftgate_local_accounts::{Account, Accounts, Client, LOCAL, is_account_home};
use liftgate_provider_instances::{AgyHome, isolated_login_remove_vars, state_dir_vars};
use liftgate_provider_quota::{ProbeLogin, QuotaDriver, QuotaLimits, QuotaProbe};
use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, time::Duration};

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
        let account = index.launch_account(client, args.account.as_deref())?;
        eprintln!(
            "Antigravity App · {} (native)",
            account.map_or(LOCAL, Account::name)
        );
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
    standalone: bool,
) -> Result<(), CliError> {
    let isolated = AgyHome::new(home);
    crate::agy_manager::prepare_agy_home(&isolated).await?;
    let proxy = paths.resolve_effective_default_proxy(None, &paths.read_settings()?)?;
    if standalone
        && let [true] = crate::agy_manager::agy_flags(
            Path::new(command.as_std().get_program()),
            proxy.as_ref(),
            Some(&isolated),
            &["--help"],
            ["--no-server"],
        )
        .await
    {
        command.arg("--no-server");
    }
    crate::agy_manager::configure_agy_env(command, proxy.as_ref(), Some(&isolated));
    Ok(())
}

/// The page can only open the selected App. It never supplies a program,
/// arguments, a workspace, an environment, or an alternate credential source.
pub(crate) async fn open_local_app(
    paths: &StatePaths,
    client: Client,
    account: Option<&Account>,
) -> Result<(), CliError> {
    if account.is_some_and(|a| !a.supports(client)) {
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
    account: Option<&Account>,
    wait: bool,
) -> Result<i32, CliError> {
    let executable = crate::desktop::resolve_antigravity_app()?;
    let mut command = tokio::process::Command::new(&executable);
    let data = if let Some(account) = account {
        let home = account.home(paths.root())?;
        let data = account.desktop_dir(paths.root())?;
        agy_env(paths, &home, &mut command, false).await?;
        let mut flag = std::ffi::OsString::from("--user-data-dir=");
        flag.push(&data);
        command.arg(flag).current_dir(&home);
        #[cfg(windows)]
        command
            .env("APPDATA", home.join("AppData/Roaming"))
            .env("LOCALAPPDATA", home.join("AppData/Local"));
        data
    } else {
        check_original_home()?;
        for key in local_remove_vars(Client::AgyApp) {
            command.env_remove(key);
        }
        crate::desktop::local_electron_dir("Antigravity")?
    };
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
        if status.success() {
            crate::desktop::wait_for_native_profile_exit(&data).await;
        }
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

/// The selected account owns authentication, history and any connection to
/// a background server. Keep the client's own prompt and model flags intact.
fn check_native_args(client: Client, args: &[String]) -> Result<(), CliError> {
    let flags = liftgate_harness::args_util::slice_before_double_dash(args);
    let conflicts = flags.iter().any(|arg| {
        let key = arg.split_once('=').map_or(arg.as_str(), |(key, _)| key);
        match client {
            Client::Agy if liftgate_provider_instances::agy_state_dir_flag(key) => true,
            Client::Agy if key.starts_with('-') => match key.trim_start_matches('-') {
                "cloud_code_endpoint" | "cloud-code-endpoint" | "server" => true,
                "no-server" => arg.contains('='),
                _ => false,
            },
            Client::Grok => key == "--leader-socket",
            Client::Pi | Client::Omp => {
                matches!(key, "--agent-dir" | "--session-dir" | "--api-key")
                    || (client == Client::Omp && key == "--profile")
            }
            Client::Codex => key == "--remote-auth-token-env",
            Client::CodeBuddy | Client::CodexApp | Client::Agy | Client::AgyApp => false,
        }
    });
    if conflicts || (client == Client::Codex && conflicts_with_native_codex(args)) {
        return Err(CliError::NativeLaunch(
            "the selected login owns its credentials, storage and server connection. Remove the conflicting client option",
        ));
    }
    Ok(())
}

pub(super) async fn launch_cli(
    paths: &StatePaths,
    client: Client,
    name: Option<&str>,
    explicit: Option<&Path>,
    args: &[String],
) -> Result<i32, CliError> {
    check_native_args(client, args)?;
    let index = Accounts::read(paths.root())?;
    let account = index.launch_account(client, name)?;
    let driver = client.driver();
    let resolved = native_command(paths, client, explicit)?;
    let mut command = tokio::process::Command::new(&resolved.program);
    command.args(&resolved.prefix_args);
    eprintln!(
        "{} · {} (native)",
        client.slug(),
        account.map_or(LOCAL, Account::name)
    );
    let Some(account) = account else {
        check_original_home()?;
        for key in local_remove_vars(client) {
            command.env_remove(key);
        }
        if client == Client::Codex {
            command.envs(crate::desktop::local_codex_env()?);
        }
        command.args(args);
        return spawn_and_wait_interactive(paths, client.slug(), &resolved.program, command).await;
    };
    let home = account.home(paths.root())?;
    for key in isolated_login_remove_vars(driver) {
        command.env_remove(key);
    }
    for key in state_dir_vars(driver) {
        command.env(key, &home);
    }
    let flags = liftgate_harness::args_util::slice_before_double_dash(args);
    match client {
        Client::Codex => {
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
            let standalone = !flags.iter().any(|arg| arg == "--no-server");
            agy_env(paths, &home, &mut command, standalone).await?;
        }
        Client::Grok
        | Client::Pi
        | Client::Omp
        | Client::CodeBuddy
        | Client::CodexApp
        | Client::AgyApp => {}
    }
    command.args(args);
    spawn_and_wait_interactive(paths, client.slug(), &resolved.program, command).await
}

/// Some saved clients replace the entire OS home. Removing HOME cannot
/// restore the original home, keychain or session bus in a nested shell.
pub(crate) fn check_original_home() -> Result<(), CliError> {
    if is_account_home(&crate::state::user_home_dir()?) {
        return Err(CliError::NativeLaunch(
            "this shell uses an isolated account home. Open @local from your regular terminal",
        ));
    }
    Ok(())
}

/// Keep user-defined storage locations, but never attach to a parent tool
/// session or use shell credentials in place of the client's own login.
fn local_remove_vars(client: Client) -> impl Iterator<Item = &'static str> {
    isolated_login_remove_vars(client.driver())
        .filter(|key| {
            !matches!(
                *key,
                "XDG_CONFIG_HOME"
                    | "XDG_DATA_HOME"
                    | "CFFIXED_USER_HOME"
                    | "HOMEDRIVE"
                    | "HOMEPATH"
                    | "WORKBUDDY_CONFIG_DIR"
                    | "PI_CODING_AGENT_SESSION_DIR"
                    | "PI_CONFIG_DIR"
                    | "OMP_PROFILE"
                    | "PI_CONFIG_FILES"
            )
        })
        .chain(
            // These variables can also cross client boundaries (Pi and OMP
            // share the same override). Keep genuine custom directories.
            [
                "PI_CODING_AGENT_DIR",
                "GROK_HOME",
                "XDG_CONFIG_HOME",
                "CODEBUDDY_CONFIG_DIR",
            ]
            .into_iter()
            .filter(|key| {
                std::env::var_os(key).is_some_and(|path| is_account_home(Path::new(&path)))
            }),
        )
}

fn native_command(
    paths: &StatePaths,
    client: Client,
    explicit: Option<&Path>,
) -> Result<ResolvedCommand, CliError> {
    Ok(match client {
        Client::Codex => match resolve_codex_command(explicit) {
            Err(error) if explicit.is_none() => {
                let app = std::env::var_os("CODEX_APP_BIN").map(PathBuf::from);
                let cli = crate::desktop::resolve_codex_app(app.as_deref())
                    .ok()
                    .as_ref()
                    .and_then(crate::desktop::bundled_codex_cli)
                    .ok_or(error)?;
                direct(cli)
            }
            result => result?,
        },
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
    })
}

/// A missing verdict is unknown. Never launch an interactive login or open
/// a project to determine whether the official client is already signed in.
pub async fn local_sign_ins(paths: &StatePaths) -> BTreeMap<Client, bool> {
    if check_original_home().is_err() {
        return BTreeMap::new();
    }
    let (codex, agy, grok, pi, omp) = tokio::join!(
        local_status(paths, Client::Codex),
        local_status(paths, Client::Agy),
        local_status(paths, Client::Grok),
        local_status(paths, Client::Pi),
        local_status(paths, Client::Omp),
    );
    [
        (Client::Codex, codex),
        (Client::CodexApp, codex),
        (Client::Agy, agy),
        (Client::AgyApp, agy),
        (Client::Grok, grok),
        (Client::Pi, pi),
        (Client::Omp, omp),
    ]
    .into_iter()
    .filter_map(|(client, status)| Some((client, status?)))
    .collect()
}

async fn local_status(paths: &StatePaths, client: Client) -> Option<bool> {
    let timeout = Duration::from_secs(4);
    let paths = paths.clone();
    let probe = tokio::task::spawn_blocking(move || {
        let explicit = std::env::var_os("CODEX_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let resolved = native_command(&paths, client, explicit.as_deref()).ok()?;
        if client == Client::Pi {
            // Older Pi versions interpret "auth check" as a prompt. On
            // Windows the executable can be Node, whose version is unrelated.
            let pi = resolved.prefix_args.first().unwrap_or(&resolved.program);
            if liftgate_pi_setup::pi_version(pi)? < liftgate_pi_setup::PI_MIN_VERSION {
                return None;
            }
        }
        let env = if client == Client::Codex {
            crate::desktop::local_codex_env().ok()?
        } else {
            Vec::new()
        };
        Some(QuotaProbe {
            program: resolved.program,
            args: resolved
                .prefix_args
                .into_iter()
                .map(|p| p.into_os_string().into_string().ok())
                .collect::<Option<_>>()?,
            installed_at: Vec::new(),
            cwd: crate::agy_manager::session_cwd(),
            env,
            env_remove: local_remove_vars(client).map(str::to_owned).collect(),
            login: ProbeLogin::Cli,
            home: None,
            folder: None,
            limits: QuotaLimits {
                timeout,
                ..Default::default()
            },
        })
    });
    tokio::time::timeout(timeout, async {
        let mut probe = probe.await.ok()??;
        match client {
            Client::Codex => {
                probe.args.extend(["login", "status"].map(str::to_owned));
                return status_exit(&probe).await;
            }
            Client::Agy => {
                let [supported] = crate::agy_manager::agy_flags(
                    &probe.program,
                    None,
                    None,
                    &["help", "login"],
                    ["--status"],
                )
                .await;
                if !supported {
                    return None;
                }
                probe.args.extend(["login", "--status"].map(str::to_owned));
                return status_exit(&probe).await;
            }
            Client::Pi => {
                // Pi requires a provider. A negative answer for the default
                // says nothing about logins to other providers.
                probe.args.extend(
                    [
                        "auth",
                        "check",
                        "--provider",
                        liftgate_pi_catalog::DEFAULT_PI_AUTH_PROVIDER,
                        "--json",
                        "--no-refresh",
                    ]
                    .map(str::to_owned),
                );
                return status_exit(&probe).await.filter(|ready| *ready);
            }
            Client::Grok | Client::Omp => {
                if !probe.args.is_empty() {
                    return None;
                }
            }
            Client::CodeBuddy | Client::CodexApp | Client::AgyApp => return None,
        }
        let driver = QuotaDriver::for_driver(client.driver())?;
        liftgate_provider_quota::check_sign_in(driver, &probe)
            .await?
            .ok()
    })
    .await
    .ok()
    .flatten()
}

async fn status_exit(probe: &QuotaProbe) -> Option<bool> {
    use liftgate_provider_stateful::job::{ProcessGroupGuard, configure_command_group};
    use std::process::Stdio;
    let mut cmd = tokio::process::Command::new(&probe.program);
    cmd.args(&probe.args)
        .current_dir(&probe.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in &probe.env_remove {
        cmd.env_remove(key);
    }
    cmd.envs(probe.env.iter().map(|(key, value)| (key, value)));
    configure_command_group(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let _group = ProcessGroupGuard::attach(&child).ok()?;
    match child.wait().await.ok()?.code()? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}
