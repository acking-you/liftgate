//! The CLI's own sign-in, per driver: what runs, and how the CLI then says it is signed in.

use std::time::Instant;

use liftgate_omp_catalog::{DEFAULT_OMP_AUTH_PROVIDER, find_omp_auth_provider, omp_login_slug};
use liftgate_pi_catalog::{
    DEFAULT_PI_AUTH_PROVIDER, find_pi_auth_provider, is_valid_pi_provider_slug,
};
use liftgate_pi_setup::PiCli;
use liftgate_provider_instances::AgySignIn;
use liftgate_provider_quota::{
    CodexRateLimits, GrokUsage, OmpUsage, ProbeLogin, QuotaDriver, QuotaLimits, QuotaProbe,
};

use super::surface::Surface;
use super::*;

/// One run of a CLI's own sign-in.
pub(super) struct CliLogin {
    pub tool: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub inherit_env: bool,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    /// Where it runs: `None` is the caller's directory in a terminal and the isolated session
    /// directory on the page.
    pub cwd: Option<PathBuf>,
    /// The menu option the page picks for the person (Grok's account, by a word of its label).
    pub select: Option<String>,
    /// The CLI asks for a key, which the page may have sent with the request.
    pub takes_key: bool,
    /// The CLI handles Ctrl-C itself.
    pub owns_ctrl_c: bool,
}

/// How long `pi auth check` may take.
const PI_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

fn strings(args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>) -> Vec<String> {
    args.into_iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect()
}

/// Runs the CLI's own sign-in, then asks the CLI whether it is signed in: `codex login status`,
/// `grok whoami`, `pi auth check`, the models `omp models` lists, or `agy login --status`
/// (`agy usage` on older clients). CodeBuddy Code has no login command: it signs in over ACP
/// (`authenticate`), and a session it then opens confirms it.
pub(super) async fn cli_sign_in<H: SignInHost>(
    run: &LoginRun<'_, H>,
    surface: &mut Surface<'_>,
    profile: &ProviderProfileConfig,
    dir: Option<&Path>,
) -> Result<bool, CliError> {
    let id = profile.id.as_str().to_owned();
    let proxy = run.host.registry().effective_proxy_for(profile);
    let options = &run.request.options;
    let on_page = !surface.is_terminal();
    match profile.driver {
        ProviderDriverKind::ClaudeCode => {
            let program = profile.command.clone().unwrap_or_else(|| "claude".into());
            let install = liftgate_claude_tui::Installation::new(
                program.clone(),
                dir,
                proxy.as_ref().map(|p| p.as_str()),
            )?;
            let _slot = liftgate_resource_budget::WorkerPermit::acquire()
                .map_err(liftgate_claude_tui::Error::Io)?;
            let setup = install
                .setup(profile.native_code_mode(), profile.default_model.as_str())
                .await?;
            let login = CliLogin {
                tool: "claude",
                program,
                args: setup.args,
                inherit_env: false,
                env_set: setup.environment,
                env_remove: Vec::new(),
                cwd: Some(setup.cwd),
                select: None,
                takes_key: false,
                owns_ctrl_c: true,
            };
            surface.run_cli(run.session, &id, login).await?;
            Ok(install.finish_login().await?)
        }
        ProviderDriverKind::AgyAcp => {
            use crate::agy_manager::{
                AgyLoginCheck, agy_flags, prepare_agy_home, require_usable_agy,
            };
            let state_paths = run.host.state_paths();
            let settings = state_paths.read_settings()?;
            // As the gateway runs it: the profile's binary, else the gateway's own.
            let agy_bin = profile
                .command
                .iter()
                .chain(&options.agy_bin)
                .find_map(|p| resolve_effective_agy_bin(Some(p.clone()), &settings))
                .or_else(|| resolve_effective_agy_bin(None, &settings))
                .ok_or(CliError::AgyBinaryNotFound)?;
            // An instance signs in in a home of its own, never where the user's `agy` keeps its
            // sign-in.
            let root = Some(state_paths.root());
            let home = match liftgate_provider_instances::agy_sign_in(profile, dir, root) {
                AgySignIn::Shared => None,
                AgySignIn::Own(home) => Some(home),
                AgySignIn::Unavailable => return Err(CliError::AgySignInUnavailable { id }),
            };
            let turn =
                liftgate_resource_budget::Permit::maintenance().ok_or(CliError::AgyMemoryBusy)?;
            let serial = liftgate_resource_budget::limits().max_workers > 0;
            if serial {
                run.host.prepare_agy_login(&turn).await?;
            }
            require_usable_agy(state_paths, &agy_bin, proxy.as_ref()).await?;
            let [status, manual] = if let Some(home) = &home {
                prepare_agy_home(home).await?;
                agy_flags(
                    &agy_bin,
                    proxy.as_ref(),
                    Some(home),
                    &["help", "login"],
                    ["--status", "--no-browser"],
                )
                .await
            } else {
                [false; 2]
            };
            let check = if status {
                AgyLoginCheck::Status
            } else {
                AgyLoginCheck::Legacy
            };
            // A new, empty home must start signed out: proof that agy keeps a sign-in in the home
            // it runs in here, so this one cannot reach the user's own.
            let shared = || {
                crate::agy_manager::a_new_agy_home_is_signed_in(
                    state_paths,
                    &agy_bin,
                    proxy.as_ref(),
                    check,
                )
            };
            if home.is_some() && shared().await? {
                return Err(CliError::AgySignInShared { id });
            }
            let child = liftgate_server::platform::acp_child_env(proxy.as_ref());
            let mut env_set: Vec<(String, String)> = child
                .set
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect();
            let mut env_remove: Vec<String> = child.remove.iter().map(|&k| k.to_owned()).collect();
            if let Some(home) = &home {
                let (set, remove) = home.env_overrides();
                env_set.extend(set);
                env_remove.extend(remove);
            }
            let mut args = if options.no_browser && !on_page && manual {
                strings(["login", "--no-browser"])
            } else {
                strings(["acp", "--login"])
            };
            args.extend(liftgate_provider_instances::build_agy_extra_args(
                profile, dir, root,
            ));
            let login = CliLogin {
                inherit_env: true,
                tool: "agy",
                program: agy_bin.clone(),
                args,
                env_set,
                env_remove,
                cwd: None,
                select: None,
                takes_key: false,
                owns_ctrl_c: true,
            };
            {
                let _slot = liftgate_resource_budget::WorkerPermit::acquire()
                    .map_err(|_| CliError::AgyMemoryBusy)?;
                surface.run_cli(run.session, &id, login).await?;
            }
            // An empty home still signed out (the new sign-in stayed in its own home), and the
            // instance's home signed in. Never overlap the two CLIs on small hosts.
            let signed_in = check.signed_in(state_paths, &agy_bin, proxy.as_ref(), home.as_ref());
            let (leaked, signed_in) = if serial && home.is_some() {
                (shared().await?, signed_in.await)
            } else if home.is_some() {
                let (leaked, signed_in) = tokio::join!(shared(), signed_in);
                (leaked?, signed_in)
            } else {
                (false, signed_in.await)
            };
            if leaked {
                return Err(CliError::AgySignInLeaked { id });
            }
            signed_in
        }
        ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
            let codex = profile.driver == ProviderDriverKind::CodexAppServer;
            let (tool, program, lead) = if codex {
                let codex = crate::harness::resolve_codex_command(profile.command.as_deref())?;
                ("codex", codex.program, strings(codex.prefix_args))
            } else {
                let grok = profile.command.clone().unwrap_or_else(|| "grok".into());
                ("grok", grok, Vec::new())
            };
            let env = CliEnv::of(profile, dir, proxy.as_ref());
            let mut args = lead.clone();
            args.push("login".to_owned());
            if options.no_browser {
                args.push("--device-auth".to_owned());
            } else if !codex && on_page {
                // The browser flow, whose link the page shows (the gateway's host opens none).
                args.push("--oauth".to_owned());
            }
            // Grok asks which account signs in: the page's choice, Grok's own by default.
            let select = (!codex && on_page)
                .then(|| match options.grok_account.as_deref() {
                    Some("cursor") => Some("Cursor".to_owned()),
                    Some("ask") => None,
                    _ => Some("Grok".to_owned()),
                })
                .flatten();
            let login = CliLogin {
                inherit_env: true,
                tool,
                program: program.clone(),
                args,
                env_set: env.set.clone(),
                env_remove: env.remove.clone(),
                cwd: None,
                select,
                takes_key: false,
                owns_ctrl_c: false,
            };
            surface.run_cli(run.session, &id, login).await?;
            // Confirmed as the gateway's **Test** confirms it: `codex login status` (after what
            // leads the turn's `app-server`) or `grok whoami`.
            let (driver, turn) = if codex {
                (QuotaDriver::Codex(CodexRateLimits), Some("app-server"))
            } else {
                (QuotaDriver::Grok(GrokUsage), None)
            };
            let probe = QuotaProbe {
                args: lead.into_iter().chain(turn.map(str::to_owned)).collect(),
                program,
                installed_at: Vec::new(),
                cwd: crate::agy_manager::session_cwd(),
                env: env.set,
                env_remove: env.remove,
                home: None,
                folder: None,
                login: ProbeLogin::Cli,
                limits: QuotaLimits::default(),
            };
            let checked = liftgate_provider_quota::check_sign_in(driver, &probe).await;
            Ok(matches!(checked, Some(Ok(true))))
        }
        ProviderDriverKind::CodeBuddyAcp => {
            codebuddy_acp_sign_in(run, surface, profile, dir, proxy.as_ref()).await
        }
        ProviderDriverKind::PiRpc => {
            // Before anything runs: a Pi older than 1.9 takes `auth login` for a prompt.
            let pi = require_cli(PiCli::Pi, profile).await?;
            let pi = crate::harness::resolve_pi_command(Some(&pi))?;
            let provider = options
                .pi_provider
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .unwrap_or(DEFAULT_PI_AUTH_PROVIDER);
            if !is_valid_pi_provider_slug(provider) {
                return Err(CliError::InvalidPiProvider {
                    provider: provider.to_owned(),
                });
            }
            let entry = find_pi_auth_provider(provider);
            let api_key = options.pi_api_key
                || entry.is_some_and(|e| !e.supports_oauth && e.supports_api_key);
            // On the page, a provider with a single browser flow runs it with `--no-browser`: Pi
            // prints the link (and still listens for the browser's return) and opens nothing on
            // the gateway's host.
            let no_browser = !api_key
                && (options.no_browser
                    || (on_page && entry.is_some_and(|e| !e.supports_headless_code)));
            let lead = strings(&pi.prefix_args);
            let mut args = lead.clone();
            args.extend(["auth", "login", provider].map(str::to_owned));
            if api_key {
                args.push("--api-key".to_owned());
            } else if no_browser {
                args.push("--no-browser".to_owned());
            }
            let env = CliEnv::of(profile, dir, proxy.as_ref());
            let login = CliLogin {
                inherit_env: true,
                tool: "pi",
                program: pi.program.clone(),
                args,
                env_set: env.set.clone(),
                env_remove: env.remove.clone(),
                cwd: None,
                select: None,
                takes_key: api_key,
                owns_ctrl_c: false,
            };
            surface.run_cli(run.session, &id, login).await?;
            // `pi auth check` exits 0 once the provider's credentials are ready.
            let mut check = tokio::process::Command::new(&pi.program);
            check
                .args(&lead)
                .args([
                    "auth",
                    "check",
                    "--provider",
                    provider,
                    "--json",
                    "--no-refresh",
                ])
                .current_dir(crate::agy_manager::session_cwd())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true);
            env.apply(&mut check);
            let status = tokio::time::timeout(PI_CHECK_TIMEOUT, check.status())
                .await
                .map_err(|_| CliError::SignInCheckTimedOut {
                    id: id.clone(),
                    tool: "pi",
                })?
                .map_err(|source| CliError::HarnessSpawn {
                    tool: "pi",
                    path: pi.program.clone(),
                    source,
                })?;
            Ok(status.success())
        }
        ProviderDriverKind::OmpRpc => {
            let omp = require_cli(PiCli::Omp, profile).await?;
            let provider = options
                .pi_provider
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .unwrap_or(DEFAULT_OMP_AUTH_PROVIDER);
            if !is_valid_pi_provider_slug(provider) {
                return Err(CliError::InvalidOmpProvider {
                    provider: provider.to_owned(),
                });
            }
            let api_key = options.pi_api_key
                || find_omp_auth_provider(provider)
                    .is_some_and(|e| !e.supports_oauth && e.supports_api_key);
            let device_code = !api_key && options.no_browser;
            let env = CliEnv::of(profile, dir, proxy.as_ref());
            let login = CliLogin {
                inherit_env: true,
                tool: "omp",
                program: omp.clone(),
                args: strings(["login", omp_login_slug(provider, device_code)]),
                env_set: env.set.clone(),
                env_remove: env.remove.clone(),
                cwd: None,
                select: None,
                takes_key: api_key,
                owns_ctrl_c: false,
            };
            surface.run_cli(run.session, &id, login).await?;
            // Confirmed as the gateway's **Test** confirms it: `omp models` lists a model of a
            // provider the instance is signed in to.
            let probe = QuotaProbe {
                args: Vec::new(),
                program: omp,
                installed_at: Vec::new(),
                cwd: crate::agy_manager::session_cwd(),
                env: env.set,
                env_remove: env.remove,
                home: None,
                folder: None,
                login: ProbeLogin::Cli,
                // An instance signed in to an aggregator lists thousands of models.
                limits: QuotaLimits {
                    max_output_bytes: 8 * 1024 * 1024,
                    ..QuotaLimits::default()
                },
            };
            let checked =
                liftgate_provider_quota::check_sign_in(QuotaDriver::Omp(OmpUsage), &probe).await;
            Ok(matches!(checked, Some(Ok(true))))
        }
        ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => Err(CliError::ProviderCliLoginUnsupported {
            id,
            driver: profile.driver.as_str(),
        }),
    }
}

/// The instance's `pi` or `omp`, or the error saying what this host lacks to run it (asked off
/// the async workers: it may run the CLI for its version).
async fn require_cli(cli: PiCli, profile: &ProviderProfileConfig) -> Result<PathBuf, CliError> {
    let command = profile.command.clone();
    let found = tokio::task::spawn_blocking(move || {
        liftgate_pi_setup::require_cli(cli, command.as_deref())
    })
    .await
    .map_err(|err| CliError::StateIo {
        path: PathBuf::from(cli.name()),
        source: std::io::Error::other(err),
    })?;
    found.map_err(|setup| CliError::ProviderCliUnusable {
        id: profile.id.as_str().to_owned(),
        cli,
        setup,
    })
}

/// How long `codebuddy --acp` may take to answer `initialize`, and then `session/new`.
const CODEBUDDY_ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// How often a waiting CodeBuddy sign-in asks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// Signs a CodeBuddy instance in over its official ACP interface: `initialize`, then
/// `authenticate`, whose sign-in page (`_codebuddy.ai/authUrl`) the surface shows while the
/// browser stand-ins keep the CLI from opening one on the gateway's host. A session it then
/// opens (`session/new`) confirms the sign-in.
async fn codebuddy_acp_sign_in<H: SignInHost>(
    run: &LoginRun<'_, H>,
    surface: &mut Surface<'_>,
    profile: &ProviderProfileConfig,
    dir: Option<&Path>,
    proxy: Option<&ProxyUrl>,
) -> Result<bool, CliError> {
    use liftgate_login_runner::{BrowserShim, DEFAULT_LOGIN_SESSION_TIMEOUT};
    use liftgate_provider_stateful::codebuddy::{
        codebuddy_auth_method, codebuddy_auth_url, codebuddy_default_args,
    };
    use liftgate_provider_stateful::stdio_rpc::{
        RpcFraming, StatefulRpcError, StdioRpcPeer, StdioSpawnConfig,
    };
    use liftgate_types::acp::ACP_PROTOCOL_VERSION;

    let id = profile.id.as_str().to_owned();
    let options = &run.request.options;
    let started = Instant::now();
    let timed_out = || CliError::SignInCheckTimedOut {
        id: id.clone(),
        tool: "codebuddy",
    };
    let failed = |stage, kind, why: &dyn std::fmt::Display| {
        let why = why.to_string();
        run.session
            .update(|status| status.metrics.set_failure(stage, kind, &why));
    };

    let mut env = CliEnv::of(profile, dir, proxy);
    let stand_ins = format!("codebuddy-{}", uuid::Uuid::new_v4().simple());
    let shim = BrowserShim::create(run.host.state_paths().root(), &stand_ins);
    if let Some(shim) = &shim {
        shim.apply(&mut env.set);
    }
    let program = profile
        .command
        .clone()
        .unwrap_or_else(|| "codebuddy".into());
    let spawn = StdioSpawnConfig {
        program: program.clone(),
        args: if profile.command_args.is_empty() {
            codebuddy_default_args()
        } else {
            profile.command_args.clone()
        },
        cwd: crate::agy_manager::session_cwd(),
        env: env.set,
        env_remove: env.remove,
        max_line_bytes: 4 * 1024 * 1024,
        framing: RpcFraming::JsonRpc,
    };
    let rpc_failed = |source| CliError::ProviderRpcSignIn {
        id: id.clone(),
        source,
    };
    let peer = StdioRpcPeer::spawn(&spawn).map_err(|err| match err {
        StatefulRpcError::Spawn { source, .. } => CliError::HarnessSpawn {
            tool: "codebuddy",
            path: program,
            source,
        },
        other => rpc_failed(other),
    })?;
    run.session
        .update(|status| status.metrics.phases.spawn_ms = Some(elapsed_ms(started)));

    let initialize = serde_json::json!({
        "protocolVersion": ACP_PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        },
        "clientInfo": { "name": "liftgate", "version": env!("CARGO_PKG_VERSION") },
    });
    let initialized = peer.request::<_, serde_json::Value>("initialize", &initialize);
    let initialized = tokio::time::timeout(CODEBUDDY_ANSWER_TIMEOUT, initialized)
        .await
        .map_err(|_| timed_out())?
        .map_err(|err| {
            failed(
                LoginFailureStage::Challenge,
                LoginFailureKind::CliExitedNonzero,
                &err,
            );
            rpc_failed(err)
        })?;
    let method = codebuddy_auth_method(options.codebuddy_method.as_deref(), &initialized);
    run.session
        .update(|status| status.upstream_provider = Some(method.clone()));

    let mut authenticated = peer
        .start_request("authenticate", &serde_json::json!({ "methodId": method }))
        .await
        .map_err(rpc_failed)?;
    let deadline = tokio::time::Instant::now() + DEFAULT_LOGIN_SESSION_TIMEOUT;
    let mut cancel_poll = tokio::time::interval(CANCEL_POLL);
    let mut page_shown: Option<Instant> = None;
    loop {
        tokio::select! {
            biased;
            _ = cancel_poll.tick() => {
                if run.session.cancelled() {
                    return Err(CliError::LoginCancelled { id });
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                let stage = if page_shown.is_some() {
                    LoginFailureStage::UserAuth
                } else {
                    LoginFailureStage::Challenge
                };
                failed(stage, LoginFailureKind::TimedOut, &"the sign-in timed out");
                return Err(timed_out());
            }
            done = &mut authenticated => {
                if let Some(shown) = page_shown {
                    run.session.update(|status| {
                        status.metrics.phases.user_interaction_ms = Some(elapsed_ms(shown));
                    });
                }
                // The CLI going away without an answer reads as its channel closing.
                match done.unwrap_or(Err(StatefulRpcError::ChannelClosed)) {
                    Ok(_) => break,
                    Err(err) => {
                        let kind = LoginFailureKind::InvalidCredentials;
                        failed(LoginFailureStage::UserAuth, kind, &err);
                        return Err(rpc_failed(err));
                    }
                }
            }
            Some(msg) = peer.next_inbound() => {
                let url = codebuddy_auth_url(&msg.method, &msg.params)
                    .and_then(login::sanitize_login_url);
                if let Some(request) = msg.id {
                    // Acknowledge only a validated link sent as a request instead of
                    // a notification. A sign-in never grants a permission request.
                    let reply = if url.is_some() {
                        serde_json::json!({})
                    } else {
                        serde_json::json!({ "outcome": { "outcome": "cancelled" } })
                    };
                    let _ = peer.respond(request, &reply).await;
                }
                if let Some(url) = url {
                    page_shown.get_or_insert_with(Instant::now);
                    surface.show_browser_login_with_policy(
                        run.session,
                        &id,
                        &url,
                        !options.no_browser,
                        elapsed_ms(started),
                    );
                }
            }
        }
    }

    let new_session = serde_json::json!({ "cwd": spawn.cwd.to_string_lossy(), "mcpServers": [] });
    let opened = peer.request::<_, serde_json::Value>("session/new", &new_session);
    let opened = tokio::time::timeout(CODEBUDDY_ANSWER_TIMEOUT, opened)
        .await
        .map_err(|_| timed_out())?;
    // An ACP success without a session ID cannot establish a usable login.
    Ok(opened.is_ok_and(|reply| {
        reply
            .get("sessionId")
            .and_then(|id| id.as_str())
            .is_some_and(|id| !id.trim().is_empty())
    }))
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}
