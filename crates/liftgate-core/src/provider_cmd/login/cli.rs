//! The CLI's own sign-in, per driver: what runs, and how the CLI then says it is signed in.

use liftgate_omp_catalog::{
    DEFAULT_OMP_AUTH_PROVIDER, OmpRpcModelDescriptor, find_omp_auth_provider,
    is_valid_omp_provider_slug, resolve_omp_login_slug, routable_models as routable_omp_models,
};
use liftgate_pi_catalog::{
    DEFAULT_PI_AUTH_PROVIDER, find_pi_auth_provider, is_valid_pi_provider_slug,
};
use liftgate_provider_instances::AgySignIn;
use liftgate_provider_quota::{
    CodexRateLimits, GrokUsage, ProbeLogin, QuotaDriver, QuotaLimits, QuotaProbe,
};

use super::surface::Surface;
use super::*;

/// One run of a CLI's own sign-in.
pub(super) struct CliLogin {
    pub tool: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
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
/// `grok whoami`, `pi auth check`, `agy usage`, or `codebuddy --acp` `session/new`.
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
        ProviderDriverKind::AgyAcp => {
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
            // A new, empty home must start signed out: proof that agy keeps a sign-in in the home
            // it runs in here, so this one cannot reach the user's own.
            let shared = || {
                crate::agy_manager::a_new_agy_home_is_signed_in(
                    state_paths,
                    &agy_bin,
                    proxy.as_ref(),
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
                crate::agy_manager::prepare_agy_home(home).await?;
                let (set, remove) = home.env_overrides();
                env_set.extend(set);
                env_remove.extend(remove);
            }
            let mut args = vec!["acp".to_owned(), "--login".to_owned()];
            args.extend(liftgate_provider_instances::build_agy_extra_args(
                profile, dir, root,
            ));
            let login = CliLogin {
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
            surface.run_cli(run.session, &id, login).await?;
            // An empty home still signed out (the new sign-in stayed in its own home), and the
            // instance's home signed in: both asked at once.
            let signed_in =
                crate::agy_manager::agy_usage_answers(&agy_bin, proxy.as_ref(), home.as_ref());
            let (leaked, signed_in) = if home.is_some() {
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
                cwd: crate::agy_manager::session_cwd(),
                env: env.set,
                env_remove: env.remove,
                home: None,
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
            let diag = liftgate_executable_path::PiOmpRuntimeDiagnostics::detect(
                profile.command.as_deref(),
                None,
            );
            if !diag.pi_usable() {
                let summary = match &diag.pi_version {
                    Some(ver) if diag.pi_outdated() => format!(
                        "found {}, requires Pi >= {}",
                        ver.raw,
                        liftgate_executable_path::PI_MIN_CLI_VERSION_STR
                    ),
                    _ => "executable not found".to_owned(),
                };
                let guidance = if diag.pi_binary.is_none()
                    && let Some(explicit) = profile
                        .command
                        .as_deref()
                        .filter(|p| p.components().count() > 1)
                {
                    format!(
                        "Configured executable `{}` does not exist or is not executable. {}",
                        explicit.display(),
                        diag.format_missing_pi_guidance("lg", &id)
                    )
                } else {
                    diag.format_missing_pi_guidance("lg", &id)
                };
                return Err(CliError::ProviderCliNotInstalled {
                    id,
                    tool: "pi",
                    summary,
                    guidance,
                });
            }
            let pi = crate::harness::resolve_pi_command(profile.command.as_deref())?;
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
            let Some(omp_bin) =
                liftgate_executable_path::resolve_omp_binary(profile.command.as_deref())
            else {
                let diag = liftgate_executable_path::PiOmpRuntimeDiagnostics::detect(
                    None,
                    profile.command.as_deref(),
                );
                let guidance = if let Some(explicit) = profile
                    .command
                    .as_deref()
                    .filter(|p| p.components().count() > 1)
                {
                    format!(
                        "Configured executable `{}` does not exist or is not executable. {}",
                        explicit.display(),
                        diag.format_missing_omp_guidance("lg", &id)
                    )
                } else {
                    diag.format_missing_omp_guidance("lg", &id)
                };
                return Err(CliError::ProviderCliNotInstalled {
                    id,
                    tool: "omp",
                    summary: "executable not found".to_owned(),
                    guidance,
                });
            };
            let provider = options
                .omp_provider
                .as_deref()
                .or(options.pi_provider.as_deref())
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .unwrap_or(DEFAULT_OMP_AUTH_PROVIDER);
            if !is_valid_omp_provider_slug(provider) {
                return Err(CliError::InvalidOmpProvider {
                    provider: provider.to_owned(),
                });
            }
            let entry = find_omp_auth_provider(provider);
            let api_key = options.pi_api_key
                || entry.is_some_and(|e| !e.supports_oauth && e.supports_api_key);
            let login_slug = resolve_omp_login_slug(provider, !api_key && options.no_browser);
            let env = CliEnv::of(profile, dir, proxy.as_ref());
            let login = CliLogin {
                tool: "omp",
                program: omp_bin.clone(),
                args: vec!["login".to_owned(), login_slug.to_owned()],
                env_set: env.set.clone(),
                env_remove: env.remove.clone(),
                cwd: None,
                select: None,
                takes_key: api_key,
                owns_ctrl_c: false,
            };
            surface.run_cli(run.session, &id, login).await?;
            // Confirm via `omp models --json --no-extensions` that at least one routable model is
            // now served in this instance's agent directory.
            let mut check = tokio::process::Command::new(&omp_bin);
            check
                .args(["models", "--json", "--no-extensions"])
                .current_dir(crate::agy_manager::session_cwd())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true);
            env.apply(&mut check);
            let mut child = check.spawn().map_err(|source| CliError::HarnessSpawn {
                tool: "omp",
                path: omp_bin.clone(),
                source,
            })?;
            let mut stdout_pipe = child.stdout.take();
            let (status, raw_bytes) = tokio::time::timeout(PI_CHECK_TIMEOUT, async {
                use tokio::io::AsyncReadExt;
                let mut buf = Vec::new();
                if let Some(pipe) = &mut stdout_pipe {
                    let _ = pipe.take(8 * 1024 * 1024).read_to_end(&mut buf).await;
                }
                let st = child.wait().await?;
                Ok::<_, std::io::Error>((st, buf))
            })
            .await
            .map_err(|_| CliError::SignInCheckTimedOut {
                id: id.clone(),
                tool: "omp",
            })?
            .map_err(|source| CliError::HarnessSpawn {
                tool: "omp",
                path: omp_bin,
                source,
            })?;
            if !status.success() {
                return Ok(false);
            }
            let models = serde_json::from_slice::<serde_json::Value>(&raw_bytes)
                .ok()
                .and_then(|v| v.get("models").cloned())
                .and_then(|m| serde_json::from_value::<Vec<OmpRpcModelDescriptor>>(m).ok())
                .map(routable_omp_models)
                .unwrap_or_default();
            Ok(!models.is_empty())
        }
        ProviderDriverKind::GrokBot
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => Err(CliError::ProviderCliLoginUnsupported {
            id,
            driver: profile.driver.as_str(),
        }),
    }
}

/// Suppresses `codebuddy --acp` from spawning a browser window on the gateway host during
/// `authenticate`: Liftgate relays `_codebuddy.ai/authUrl` to the dashboard (or opens the browser
/// once via [`Surface::show_browser_login_with_policy`] in a terminal).
struct SilentBrowserShim {
    dir: PathBuf,
}

impl SilentBrowserShim {
    fn create(state_root: &Path) -> Option<(Self, PathBuf)> {
        let dir = state_root
            .join("logins")
            .join(format!("cb-browser-{}", uuid::Uuid::new_v4().simple()));
        liftgate_state_file::create_private_dir_all(&dir).ok()?;
        #[cfg(unix)]
        let browser = {
            use std::os::unix::fs::PermissionsExt;
            let script = "#!/bin/sh\nexit 0\n";
            for name in ["lg-browser", "xdg-open", "open"] {
                let path = dir.join(name);
                std::fs::write(&path, script).ok()?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).ok()?;
            }
            dir.join("lg-browser")
        };
        #[cfg(windows)]
        let browser = {
            let path = dir.join("lg-browser.cmd");
            std::fs::write(&path, "@exit /b 0\r\n").ok()?;
            path
        };
        Some((Self { dir }, browser))
    }

    fn apply(&self, browser: &Path, env_set: &mut Vec<(String, String)>) {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let current_path = env_set
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        let next_path = if current_path.is_empty() {
            self.dir.display().to_string()
        } else {
            format!("{}{sep}{current_path}", self.dir.display())
        };
        env_set
            .retain(|(k, _)| !k.eq_ignore_ascii_case("PATH") && !k.eq_ignore_ascii_case("BROWSER"));
        env_set.push(("PATH".to_owned(), next_path));
        env_set.push(("BROWSER".to_owned(), browser.display().to_string()));
    }
}

impl Drop for SilentBrowserShim {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Signs a CodeBuddy instance in headlessly over its official `codebuddy --acp` JSON-RPC
/// `initialize` + `authenticate` interface, relaying `_codebuddy.ai/authUrl` to `surface`, and
/// confirms the persisted login with `session/new`.
async fn codebuddy_acp_sign_in<H: SignInHost>(
    run: &LoginRun<'_, H>,
    surface: &mut Surface<'_>,
    profile: &ProviderProfileConfig,
    dir: Option<&Path>,
    proxy: Option<&ProxyUrl>,
) -> Result<bool, CliError> {
    use liftgate_login_runner::DEFAULT_LOGIN_SESSION_TIMEOUT;
    use liftgate_provider_stateful::codebuddy::{
        codebuddy_default_args, extract_codebuddy_auth_methods, extract_codebuddy_auth_url,
        resolve_codebuddy_auth_method,
    };
    use liftgate_provider_stateful::stdio_rpc::{
        ACP_AUTH_REQUIRED, RpcFraming, StatefulRpcError, StdioRpcPeer, StdioSpawnConfig,
        UpstreamFailure,
    };
    use liftgate_types::acp::ACP_PROTOCOL_VERSION;

    let id = profile.id.as_str().to_owned();
    let started = std::time::Instant::now();
    let elapsed_ms = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    let program = profile
        .command
        .clone()
        .unwrap_or_else(|| PathBuf::from("codebuddy"));

    let mut env = CliEnv::of(profile, dir, proxy);
    let _shim = SilentBrowserShim::create(run.host.state_paths().root()).map(|(shim, browser)| {
        shim.apply(&browser, &mut env.set);
        shim
    });

    let cwd = crate::agy_manager::session_cwd();
    let args = if profile.command_args.is_empty() {
        codebuddy_default_args()
    } else {
        profile.command_args.clone()
    };
    let spawn = StdioSpawnConfig {
        program: program.clone(),
        args,
        cwd: cwd.clone(),
        env: env.set,
        env_remove: env.remove,
        max_line_bytes: 4 * 1024 * 1024,
        framing: RpcFraming::JsonRpc,
    };
    let peer = StdioRpcPeer::spawn(&spawn).map_err(|err| match err {
        StatefulRpcError::Spawn { source, .. } => CliError::HarnessSpawn {
            tool: "codebuddy",
            path: program.clone(),
            source,
        },
        other => CliError::HarnessSpawn {
            tool: "codebuddy",
            path: program.clone(),
            source: std::io::Error::other(other.to_string()),
        },
    })?;
    run.session.update(|status| {
        status.metrics.phases.spawn_ms = Some(elapsed_ms());
    });

    let is_terminal = surface.is_terminal();
    let allow_open_browser = !run.request.options.no_browser;
    let init_params = serde_json::json!({
        "protocolVersion": ACP_PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false
        },
        "clientInfo": {
            "name": "liftgate",
            "version": env!("CARGO_PKG_VERSION")
        }
    });
    let init_fut = peer.request::<_, serde_json::Value>("initialize", &init_params);
    let init_res = tokio::select! {
        biased;
        () = run.session.wait_cancelled(is_terminal) => {
            return Err(CliError::LoginCancelled { id });
        }
        res = tokio::time::timeout(Duration::from_secs(20), init_fut) => {
            match res {
                Ok(Ok(val)) => val,
                Ok(Err(err)) => {
                    let msg = err.to_string();
                    run.session.update(|status| {
                        status.metrics.set_failure(
                            LoginFailureStage::Challenge,
                            LoginFailureKind::CliExitedNonzero,
                            &msg,
                        );
                    });
                    return Err(CliError::ProviderCliLoginFailed { id, exit_code: 1 });
                }
                Err(_) => {
                    return Err(CliError::SignInCheckTimedOut { id, tool: "codebuddy" });
                }
            }
        }
    };

    let methods = extract_codebuddy_auth_methods(&init_res);
    let method_id =
        resolve_codebuddy_auth_method(run.request.options.codebuddy_method.as_deref(), &methods);
    run.session.update(|status| {
        status.upstream_provider = Some(method_id.clone());
    });

    let mut auth_rx = peer
        .start_request(
            "authenticate",
            &serde_json::json!({ "methodId": method_id }),
        )
        .await
        .map_err(|_| CliError::ProviderCliLoginFailed {
            id: id.clone(),
            exit_code: 1,
        })?;

    let deadline = tokio::time::Instant::now() + DEFAULT_LOGIN_SESSION_TIMEOUT;
    let mut challenge_at: Option<std::time::Instant> = None;
    loop {
        tokio::select! {
            biased;
            () = run.session.wait_cancelled(is_terminal) => {
                return Err(CliError::LoginCancelled { id });
            }
            () = tokio::time::sleep_until(deadline) => {
                let stage = if challenge_at.is_some() {
                    LoginFailureStage::UserAuth
                } else {
                    LoginFailureStage::Challenge
                };
                let msg = format!(
                    "the sign-in timed out after {} seconds",
                    DEFAULT_LOGIN_SESSION_TIMEOUT.as_secs()
                );
                run.session.update(|status| {
                    status.metrics.set_failure(stage, LoginFailureKind::TimedOut, &msg);
                });
                return Err(CliError::SignInCheckTimedOut { id, tool: "codebuddy" });
            }
            done = &mut auth_rx => {
                if let Some(ch) = challenge_at {
                    let waited = u64::try_from(ch.elapsed().as_millis()).unwrap_or(u64::MAX);
                    run.session.update(|status| {
                        status.metrics.phases.user_interaction_ms = Some(waited);
                    });
                }
                match done {
                    Ok(Ok(_)) => break,
                    Ok(Err(err)) => {
                        let msg = err.to_string();
                        run.session.update(|status| {
                            status.metrics.set_failure(
                                LoginFailureStage::UserAuth,
                                LoginFailureKind::InvalidCredentials,
                                &msg,
                            );
                        });
                        return Err(CliError::ProviderNotSignedIn { id });
                    }
                    Err(_) => {
                        return Err(CliError::ProviderCliLoginFailed { id, exit_code: 1 });
                    }
                }
            }
            inbound = peer.next_inbound() => {
                let Some(msg) = inbound else {
                    continue;
                };
                if let Some(req_id) = msg.id {
                    let _ = peer
                        .respond(req_id, &serde_json::json!({ "outcome": { "outcome": "cancelled" } }))
                        .await;
                    continue;
                }
                if let Some(url) = extract_codebuddy_auth_url(&msg.method, &msg.params) {
                    let challenge_ms = elapsed_ms();
                    challenge_at.get_or_insert_with(std::time::Instant::now);
                    surface.show_browser_login_with_policy(
                        run.session,
                        &id,
                        &url,
                        allow_open_browser,
                        challenge_ms,
                    );
                }
            }
        }
    }

    let verify_params = serde_json::json!({
        "cwd": cwd.to_string_lossy(),
        "mcpServers": [],
    });
    let verify_fut = peer.request::<_, serde_json::Value>("session/new", &verify_params);
    match tokio::time::timeout(Duration::from_secs(15), verify_fut).await {
        Ok(Ok(_)) => Ok(true),
        Ok(Err(StatefulRpcError::Rpc { code, .. })) if code == ACP_AUTH_REQUIRED => Ok(false),
        Ok(Err(StatefulRpcError::Upstream {
            kind: UpstreamFailure::AuthRequired,
            ..
        })) => Ok(false),
        Ok(Err(_)) => Ok(false),
        Err(_) => Err(CliError::SignInCheckTimedOut {
            id,
            tool: "codebuddy",
        }),
    }
}
