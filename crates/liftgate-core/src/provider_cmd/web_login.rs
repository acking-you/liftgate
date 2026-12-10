//! Zero-terminal headless Web UI login engine executed in-process by the gateway daemon.
//!
//! Runs every provider's official CLI login (`agy acp --login`, `codex login` / `--device-auth`,
//! `grok login`, `pi auth login <upstream>`) inside an invisible pseudo-terminal
//! (`liftgate-headless-pty` + `liftgate-login-runner`), or stores API-key / environment-variable
//! bindings in the owner-only `0600` vault, then runs the live post-login verification probe and
//! records structured `LoginAttemptMetrics` into `<state_root>/logins/metrics.json`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use liftgate_headless_pty::HeadlessPtyConfig;
use liftgate_login_runner::{
    ActiveLoginController, ActiveLoginSessionGuard, DEFAULT_LOGIN_SESSION_TIMEOUT,
    HeadlessCliOutcome, LoginUserSubmission, await_web_secret_input, run_headless_cli_login,
};
use liftgate_provider_instances::AgySignIn;
use liftgate_provider_quota::{
    CodexRateLimits, GrokUsage, ProbeLogin, QuotaDriver, QuotaLimits, QuotaProbe,
};
use liftgate_server::{
    acp_client::AcpBackend,
    provider_runtime::login::{
        self, LoginFailureKind, LoginFailureStage, LoginMethodKind, LoginState, LoginStatus,
    },
    routes::{AppState, LoginLaunch},
    telemetry::unix_timestamp_ms,
};

use super::login::CliEnv;
use super::*;

/// RAII cleanup guard ensuring an unclaimed `<state_root>/providers/<id>` directory created for a
/// new instance is removed if the login task fails, is cancelled, or is aborted at any `.await`.
struct UncommittedDirGuard {
    dir: Option<PathBuf>,
    committed: bool,
}

impl UncommittedDirGuard {
    fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for UncommittedDirGuard {
    fn drop(&mut self) {
        if !self.committed
            && let Some(ref dir) = self.dir
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Shared installation context needed by the headless Web UI login task.
#[derive(Clone)]
pub(crate) struct WebLoginContext<B: AcpBackend> {
    pub state_paths: StatePaths,
    pub app_state: AppState<B>,
    pub controller: ActiveLoginController,
    pub agy_bin_override: Option<PathBuf>,
    pub login_cwd: PathBuf,
}

/// Runs one headless Web UI sign-in session from `Waiting` through `Ready` / `Disabled` /
/// `Failed` / `Cancelled` with zero visible terminal windows.
pub(crate) async fn run_web_login_session<B: AcpBackend + 'static>(
    ctx: WebLoginContext<B>,
    launch: LoginLaunch,
    mut guard: ActiveLoginSessionGuard,
) {
    let root = ctx.state_paths.root().to_path_buf();
    let session_id = launch.session.clone();
    let mut status = login::load(&root, &session_id).unwrap_or_else(|| {
        let fallback_driver = launch.new_driver.unwrap_or(ProviderDriverKind::AgyAcp);
        LoginStatus::waiting(
            &launch.provider_id,
            fallback_driver,
            launch.new_driver.is_some(),
        )
        .with_context(launch.method, launch.upstream_provider.clone())
    });

    if *guard.cancel_rx.borrow() || login::is_cancelled(&root, &session_id) {
        let cancelled = status.at(
            LoginState::Cancelled,
            Some("cancelled from the dashboard".to_owned()),
        );
        let _ = login::save(&root, &session_id, &cancelled);
        return;
    }

    if let Err((stage, kind, msg)) =
        execute_web_login_steps(&ctx, &launch, &mut status, &mut guard).await
    {
        if kind == LoginFailureKind::Cancelled
            || *guard.cancel_rx.borrow()
            || login::is_cancelled(&root, &session_id)
        {
            let mut cancelled = status.at(
                LoginState::Cancelled,
                Some("cancelled from the dashboard".to_owned()),
            );
            cancelled.metrics.set_failure(
                LoginFailureStage::UserAuth,
                LoginFailureKind::Cancelled,
                "cancelled from the dashboard",
            );
            let _ = login::save(&root, &session_id, &cancelled);
        } else {
            status.metrics.set_failure(stage, kind, &msg);
            let failed = status.at(LoginState::Failed, Some(msg));
            let _ = login::save(&root, &session_id, &failed);
        }
    }
}

async fn execute_web_login_steps<B: AcpBackend + 'static>(
    ctx: &WebLoginContext<B>,
    launch: &LoginLaunch,
    status: &mut LoginStatus,
    guard: &mut ActiveLoginSessionGuard,
) -> Result<(), (LoginFailureStage, LoginFailureKind, String)> {
    let root = ctx.state_paths.root().to_path_buf();
    let session_id = &launch.session;
    let reg = ctx.app_state.telemetry.provider_registry();
    let id = launch.provider_id.clone();

    let existing = reg.profile(&id);
    let new_instance = launch.new_driver.is_some();
    let mut profile = match (existing, launch.new_driver) {
        (Some(_), Some(_)) => {
            return Err((
                LoginFailureStage::Preflight,
                LoginFailureKind::ProviderExists,
                format!("provider `{id}` already exists"),
            ));
        }
        (Some(p), None) => p,
        (None, Some(driver)) => liftgate_provider_instances::new_instance(id.clone(), driver),
        (None, None) => {
            return Err((
                LoginFailureStage::Preflight,
                LoginFailureKind::InternalError,
                format!("unknown provider `{id}`"),
            ));
        }
    };

    if new_instance {
        match reg.can_create(&profile) {
            Ok(true) => {}
            Ok(false) => {
                return Err((
                    LoginFailureStage::Preflight,
                    LoginFailureKind::ProviderExists,
                    format!("provider `{id}` already exists or has retained state"),
                ));
            }
            Err(err) => {
                return Err((
                    LoginFailureStage::Preflight,
                    LoginFailureKind::InternalError,
                    err.to_string(),
                ));
            }
        }
    }

    let uses_vault_or_env = matches!(
        launch.method,
        Some(LoginMethodKind::ApiKey | LoginMethodKind::EnvVar)
    ) && profile.driver != ProviderDriverKind::PiRpc;

    let proxy = reg.effective_proxy_for(&profile);
    status.metrics.proxy_used = proxy.is_some();

    let dir = reg.resolved_data_dir(&profile);
    status.metrics.isolated_state_dir = dir.is_some();

    let mut dir_guard = UncommittedDirGuard::new(None);
    if !uses_vault_or_env && let Some(ref d) = dir {
        let made = if new_instance {
            liftgate_provider_instances::claim_instance_dir(d)
        } else {
            liftgate_provider_instances::ensure_instance_dir(d)
        };
        if let Err(err) = made {
            let (kind, msg) = if err.kind() == std::io::ErrorKind::AlreadyExists {
                (
                    LoginFailureKind::ProviderExists,
                    format!("provider directory for `{id}` is already claimed"),
                )
            } else {
                (
                    LoginFailureKind::IsolationUnavailable,
                    format!("failed to prepare `{}`: {err}", d.display()),
                )
            };
            return Err((LoginFailureStage::Preflight, kind, msg));
        }
        if new_instance && profile.uses_default_isolated_dir() {
            dir_guard.dir = Some(d.clone());
        }
    }

    *status = status.clone().at(LoginState::SigningIn, None);
    let _ = login::save(&root, session_id, status);

    let mut secret_to_store: Option<String> = None;

    if uses_vault_or_env {
        match launch.method {
            Some(LoginMethodKind::EnvVar) => {
                let var = launch
                    .env_var
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| profile.driver.default_api_key_env())
                    .ok_or_else(|| {
                        (
                            LoginFailureStage::UserAuth,
                            LoginFailureKind::InvalidCredentials,
                            "missing environment variable name".to_owned(),
                        )
                    })?;
                profile.auth = ApiKeySource::Env {
                    var: var.to_owned(),
                };
                status.metrics.phases.challenge_ready_ms = Some(0);
            }
            _ => {
                let key = match launch.api_key.clone() {
                    Some(k) if !k.trim().is_empty() => {
                        status.metrics.phases.challenge_ready_ms = Some(0);
                        status.metrics.inputs_submitted = 1;
                        k
                    }
                    _ => await_web_secret_input(
                        &root,
                        session_id,
                        status,
                        format!("Enter API key for `{id}`"),
                        Some("sk-...".to_owned()),
                        guard,
                        DEFAULT_LOGIN_SESSION_TIMEOUT,
                    )
                    .await
                    .map_err(map_cli_outcome)?,
                };
                profile.auth = ApiKeySource::Stored;
                secret_to_store = Some(key);
            }
        }
    } else if profile.driver == ProviderDriverKind::GrokBot {
        let vault_bundle =
            run_grok_bot_web_pkce_login(&root, session_id, &profile, proxy.clone(), status, guard)
                .await?;
        profile.auth = ApiKeySource::Stored;
        secret_to_store = Some(vault_bundle);
    } else {
        run_driver_cli_login(
            ctx,
            launch,
            &profile,
            dir.as_deref(),
            proxy.as_ref(),
            status,
            guard,
        )
        .await?;
        if matches!(
            profile.driver,
            ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp
        ) && !new_instance
        {
            profile.auth = ApiKeySource::None;
        }
    }

    if *guard.cancel_rx.borrow() || login::is_cancelled(&root, session_id) {
        return Err((
            LoginFailureStage::UserAuth,
            LoginFailureKind::Cancelled,
            "cancelled from the dashboard".to_owned(),
        ));
    }

    // Persist signed-in profile / vault secret atomically.
    if new_instance {
        let created = reg
            .create_signed_in(profile.clone(), secret_to_store)
            .map_err(|err| {
                (
                    LoginFailureStage::SignInVerify,
                    LoginFailureKind::InternalError,
                    err.to_string(),
                )
            })?;
        if !created {
            return Err((
                LoginFailureStage::Preflight,
                LoginFailureKind::ProviderExists,
                format!("provider `{id}` already exists"),
            ));
        }
        if *guard.cancel_rx.borrow() || login::is_cancelled(&root, session_id) {
            let _ = reg.remove_provider(&id);
            return Err((
                LoginFailureStage::UserAuth,
                LoginFailureKind::Cancelled,
                "cancelled from the dashboard".to_owned(),
            ));
        }
        dir_guard.commit();
    } else if uses_vault_or_env || profile.auth == ApiKeySource::None || secret_to_store.is_some() {
        reg.upsert_provider(profile.clone(), secret_to_store)
            .map_err(|err| {
                (
                    LoginFailureStage::SignInVerify,
                    LoginFailureKind::InternalError,
                    err.to_string(),
                )
            })?;
        dir_guard.commit();
    } else {
        dir_guard.commit();
    }

    let _ = liftgate_resumable_sessions::forget_provider_in_file(
        &ctx.state_paths.resumable_sessions_file(),
        id.as_str(),
    );
    let _ = reg.reload_from_disk();
    reg.retain_live_grok_bot_runtimes(&reg.profiles_with_effective_proxy());
    reg.evict_stateful_provider(id.as_str());
    ctx.app_state
        .with_directory(|r, directory| r.routing().instances_changed(directory));
    ctx.app_state.telemetry.notify_change();

    // Live connectivity & model discovery test.
    *status = status.clone().at(LoginState::Testing, None);
    let _ = login::save(&root, session_id, status);

    let verify_started = Instant::now();
    let probe_res = probe_in_gateway(&ctx.app_state, &id).await;
    status.metrics.phases.verification_ms =
        Some(u64::try_from(verify_started.elapsed().as_millis()).unwrap_or(u64::MAX));

    match probe_res {
        Ok(models_discovered) => {
            status.metrics.models_discovered = models_discovered;
            if reg.profile(&id).is_some_and(|p| !p.enabled) {
                let _ = reg.set_provider_enabled(&id, true);
            }
            let _ = reg.mark_verified(&id, unix_timestamp_ms());
            ctx.app_state
                .with_directory(|r, directory| r.routing().instances_changed(directory));
            ctx.app_state.telemetry.notify_change();
            *status = status.clone().at(LoginState::Ready, None);
            let _ = login::save(&root, session_id, status);
            Ok(())
        }
        Err(why) => {
            status.metrics.set_failure(
                LoginFailureStage::ConnectivityProbe,
                LoginFailureKind::ProbeFailed,
                &why,
            );
            match reg.set_provider_enabled(&id, false) {
                Ok(()) => {
                    ctx.app_state
                        .with_directory(|r, directory| r.routing().instances_changed(directory));
                    ctx.app_state.telemetry.notify_change();
                    *status = status.clone().at(LoginState::Disabled, Some(why));
                    let _ = login::save(&root, session_id, status);
                    Ok(())
                }
                Err(ProviderRegistryError::ActiveProviderCannotBeDisabled { .. }) => {
                    ctx.app_state.telemetry.notify_change();
                    let note =
                        format!("{why}; it stays enabled because it is the default provider");
                    *status = status.clone().at(LoginState::Failed, Some(note));
                    let _ = login::save(&root, session_id, status);
                    Ok(())
                }
                Err(err) => Err((
                    LoginFailureStage::ConnectivityProbe,
                    LoginFailureKind::InternalError,
                    err.to_string(),
                )),
            }
        }
    }
}

async fn run_driver_cli_login<B: AcpBackend>(
    ctx: &WebLoginContext<B>,
    launch: &LoginLaunch,
    profile: &ProviderProfileConfig,
    dir: Option<&Path>,
    proxy: Option<&ProxyUrl>,
    status: &mut LoginStatus,
    guard: &mut ActiveLoginSessionGuard,
) -> Result<(), (LoginFailureStage, LoginFailureKind, String)> {
    let root = ctx.state_paths.root();
    let session_id = &launch.session;

    match profile.driver {
        ProviderDriverKind::AgyAcp => {
            let settings = ctx.state_paths.read_settings().map_err(|err| {
                (
                    LoginFailureStage::Preflight,
                    LoginFailureKind::InternalError,
                    err.to_string(),
                )
            })?;
            let agy_bin = profile
                .command
                .iter()
                .chain(&ctx.agy_bin_override)
                .find_map(|p| resolve_effective_agy_bin(Some(p.clone()), &settings))
                .or_else(|| resolve_effective_agy_bin(None, &settings))
                .ok_or_else(|| {
                    (
                        LoginFailureStage::Preflight,
                        LoginFailureKind::BinaryNotFound,
                        "`agy` binary was not found; run `lg agy install`".to_owned(),
                    )
                })?;

            let home = match liftgate_provider_instances::agy_sign_in(profile, dir, Some(root)) {
                AgySignIn::Shared => None,
                AgySignIn::Own(h) => Some(h),
                AgySignIn::Unavailable => {
                    return Err((
                        LoginFailureStage::Preflight,
                        LoginFailureKind::IsolationUnavailable,
                        format!("isolated sign-in is unavailable for `{}`", profile.id),
                    ));
                }
            };

            if let Some(ref h) = home {
                let h_prep = h.clone();
                tokio::task::spawn_blocking(move || h_prep.prepare())
                    .await
                    .map_err(|err| {
                        (
                            LoginFailureStage::Preflight,
                            LoginFailureKind::IsolationUnavailable,
                            err.to_string(),
                        )
                    })?
                    .map_err(|err| {
                        (
                            LoginFailureStage::Preflight,
                            LoginFailureKind::IsolationUnavailable,
                            err.to_string(),
                        )
                    })?;

                let shared = crate::agy_manager::a_new_agy_home_is_signed_in(
                    &ctx.state_paths,
                    &agy_bin,
                    proxy,
                )
                .await
                .map_err(|err| {
                    (
                        LoginFailureStage::Preflight,
                        LoginFailureKind::IsolationUnavailable,
                        err.to_string(),
                    )
                })?;
                if shared {
                    return Err((
                        LoginFailureStage::Preflight,
                        LoginFailureKind::IsolationUnavailable,
                        "empty Antigravity home already shares the global sign-in".to_owned(),
                    ));
                }
            }

            let mut args = vec!["acp".to_owned(), "--login".to_owned()];
            args.extend(liftgate_provider_instances::build_agy_extra_args(
                profile,
                dir,
                Some(root),
            ));
            let mut pty_cfg = HeadlessPtyConfig::new(agy_bin.clone(), args, ctx.login_cwd.clone());
            let cli_env = CliEnv::of(profile, dir, proxy);
            pty_cfg.env_set = cli_env.set;
            pty_cfg.env_remove = cli_env.remove;
            if let Some(ref h) = home {
                let (h_set, h_rm) = h.env_overrides();
                pty_cfg.env_set.extend(h_set);
                pty_cfg.env_remove.extend(h_rm);
            }

            match run_headless_cli_login(
                root,
                session_id,
                status,
                pty_cfg,
                None,
                guard,
                DEFAULT_LOGIN_SESSION_TIMEOUT,
            )
            .await
            {
                HeadlessCliOutcome::Succeeded => {}
                other => return Err(map_cli_outcome(other)),
            }

            let signed_in = crate::agy_manager::agy_usage_answers(&agy_bin, proxy, home.as_ref())
                .await
                .map_err(|err| {
                    (
                        LoginFailureStage::SignInVerify,
                        LoginFailureKind::NotSignedInAfterCli,
                        err.to_string(),
                    )
                })?;
            if home.is_some() {
                let leaked = crate::agy_manager::a_new_agy_home_is_signed_in(
                    &ctx.state_paths,
                    &agy_bin,
                    proxy,
                )
                .await
                .map_err(|err| {
                    (
                        LoginFailureStage::SignInVerify,
                        LoginFailureKind::IsolationUnavailable,
                        err.to_string(),
                    )
                })?;
                if leaked {
                    return Err((
                        LoginFailureStage::SignInVerify,
                        LoginFailureKind::IsolationUnavailable,
                        "sign-in leaked outside the isolated Antigravity home".to_owned(),
                    ));
                }
            }
            if !signed_in {
                return Err((
                    LoginFailureStage::SignInVerify,
                    LoginFailureKind::NotSignedInAfterCli,
                    "`agy usage` reported signed out after login completed".to_owned(),
                ));
            }
            Ok(())
        }
        ProviderDriverKind::CodexAppServer | ProviderDriverKind::GrokAcp => {
            let is_codex = profile.driver == ProviderDriverKind::CodexAppServer;
            let (program, lead): (PathBuf, Vec<String>) = if is_codex {
                let resolved = crate::harness::resolve_codex_command(profile.command.as_deref())
                    .map_err(|err| {
                        (
                            LoginFailureStage::Preflight,
                            LoginFailureKind::BinaryNotFound,
                            err.to_string(),
                        )
                    })?;
                (
                    resolved.program,
                    resolved
                        .prefix_args
                        .into_iter()
                        .map(|a| a.to_string_lossy().into_owned())
                        .collect(),
                )
            } else {
                let bin = profile
                    .command
                    .clone()
                    .or_else(resolve_grok_executable)
                    .ok_or_else(|| {
                        (
                            LoginFailureStage::Preflight,
                            LoginFailureKind::BinaryNotFound,
                            "`grok` executable was not found in PATH".to_owned(),
                        )
                    })?;
                (bin, Vec::new())
            };

            let mut args = lead.clone();
            args.push("login".to_owned());
            if launch.method == Some(LoginMethodKind::CliDeviceCode) {
                args.push("--device-auth".to_owned());
            } else if !is_codex {
                args.push("--oauth".to_owned());
            }

            let cli_env = CliEnv::of(profile, dir, proxy);
            let mut pty_cfg = HeadlessPtyConfig::new(program.clone(), args, ctx.login_cwd.clone());
            pty_cfg.env_set = cli_env.set.clone();
            pty_cfg.env_remove = cli_env.remove.clone();

            let auto_tui = if is_codex {
                None
            } else {
                match launch.upstream_provider.as_deref() {
                    Some("cursor") => Some("Cursor"),
                    Some("ask") => None,
                    _ => Some("Grok"),
                }
            };

            match run_headless_cli_login(
                root,
                session_id,
                status,
                pty_cfg,
                auto_tui,
                guard,
                DEFAULT_LOGIN_SESSION_TIMEOUT,
            )
            .await
            {
                HeadlessCliOutcome::Succeeded => {}
                other => return Err(map_cli_outcome(other)),
            }

            let (q_driver, turn_arg) = if is_codex {
                (QuotaDriver::Codex(CodexRateLimits), Some("app-server"))
            } else {
                (QuotaDriver::Grok(GrokUsage), None)
            };
            let probe = QuotaProbe {
                args: lead
                    .into_iter()
                    .chain(turn_arg.map(str::to_owned))
                    .collect(),
                program,
                cwd: ctx.login_cwd.clone(),
                env: cli_env.set,
                env_remove: cli_env.remove,
                home: None,
                login: ProbeLogin::Cli,
                limits: QuotaLimits::default(),
            };
            match liftgate_provider_quota::check_sign_in(q_driver, &probe).await {
                Some(Ok(true)) => Ok(()),
                _ => Err((
                    LoginFailureStage::SignInVerify,
                    LoginFailureKind::NotSignedInAfterCli,
                    format!(
                        "`{}` status check reported signed out after login",
                        profile.id
                    ),
                )),
            }
        }
        ProviderDriverKind::PiRpc => {
            let pi =
                crate::harness::resolve_pi_command(profile.command.as_deref()).map_err(|err| {
                    (
                        LoginFailureStage::Preflight,
                        LoginFailureKind::BinaryNotFound,
                        err.to_string(),
                    )
                })?;
            let upstream = launch
                .upstream_provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(liftgate_pi_catalog::GOOGLE_AI_ULTRA_PROVIDER_ID);
            if !liftgate_pi_catalog::is_valid_pi_provider_slug(upstream) {
                return Err((
                    LoginFailureStage::Preflight,
                    LoginFailureKind::InvalidCredentials,
                    format!("invalid Pi auth provider `{upstream}`"),
                ));
            }

            let cat_entry = liftgate_pi_catalog::find_pi_auth_provider(upstream);
            let use_api_key = launch.method == Some(LoginMethodKind::ApiKey)
                || cat_entry.is_some_and(|e| !e.supports_oauth && e.supports_api_key);
            // Single-method OAuth flows (like google-ai-ultra) run their full loopback callback
            // server even with --no-browser, while suppressing host OS browser popups on all platforms.
            let use_no_browser = !use_api_key
                && (launch.method == Some(LoginMethodKind::CliDeviceCode)
                    || cat_entry.is_some_and(|e| !e.supports_headless_code));

            let mut args: Vec<String> = pi
                .prefix_args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            args.extend(["auth".to_owned(), "login".to_owned(), upstream.to_owned()]);
            if use_api_key {
                args.push("--api-key".to_owned());
            } else if use_no_browser {
                args.push("--no-browser".to_owned());
            }

            // If the user already entered the API key in the Web UI form, pre-queue it for prompt #1.
            if use_api_key
                && let Some(ref prefilled) = launch.api_key
                && !prefilled.trim().is_empty()
            {
                let _ = ctx.controller.submit_input(
                    session_id,
                    LoginUserSubmission {
                        prompt_seq: Some(1),
                        value: prefilled.clone(),
                    },
                );
            }

            let cli_env = CliEnv::of(profile, dir, proxy);
            let mut pty_cfg =
                HeadlessPtyConfig::new(pi.program.clone(), args, ctx.login_cwd.clone());
            pty_cfg.env_set = cli_env.set.clone();
            pty_cfg.env_remove = cli_env.remove.clone();

            match run_headless_cli_login(
                root,
                session_id,
                status,
                pty_cfg,
                None,
                guard,
                DEFAULT_LOGIN_SESSION_TIMEOUT,
            )
            .await
            {
                HeadlessCliOutcome::Succeeded => {}
                other => return Err(map_cli_outcome(other)),
            }

            let mut check_cmd = tokio::process::Command::new(&pi.program);
            check_cmd
                .args(&pi.prefix_args)
                .args([
                    "auth",
                    "check",
                    "--provider",
                    upstream,
                    "--json",
                    "--no-refresh",
                ])
                .current_dir(&ctx.login_cwd)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true);
            cli_env.apply(&mut check_cmd);
            let check_out = tokio::time::timeout(Duration::from_secs(15), check_cmd.output())
                .await
                .map_err(|_| {
                    (
                        LoginFailureStage::SignInVerify,
                        LoginFailureKind::TimedOut,
                        "`pi auth check` timed out".to_owned(),
                    )
                })?
                .map_err(|err| {
                    (
                        LoginFailureStage::SignInVerify,
                        LoginFailureKind::NotSignedInAfterCli,
                        err.to_string(),
                    )
                })?;
            if !check_out.status.success() {
                return Err((
                    LoginFailureStage::SignInVerify,
                    LoginFailureKind::NotSignedInAfterCli,
                    format!("`pi auth check --provider {upstream}` reported credentials not ready"),
                ));
            }
            Ok(())
        }
        ProviderDriverKind::CodeBuddyAcp => Err((
            LoginFailureStage::Preflight,
            LoginFailureKind::InternalError,
            "CodeBuddy signs in with /login in its own session".to_owned(),
        )),
        ProviderDriverKind::GrokBot
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => Err((
            LoginFailureStage::Preflight,
            LoginFailureKind::InvalidCredentials,
            "HTTP API providers sign in with an API key or environment variable".to_owned(),
        )),
    }
}

async fn run_grok_bot_web_pkce_login(
    state_root: &Path,
    session_id: &login::LoginSessionId,
    profile: &ProviderProfileConfig,
    proxy: Option<ProxyUrl>,
    status: &mut LoginStatus,
    guard: &mut ActiveLoginSessionGuard,
) -> Result<String, (LoginFailureStage, LoginFailureKind, String)> {
    let api_url = profile.effective_endpoint().unwrap_or_default().trim();
    if !(api_url.starts_with("https://") || api_url.starts_with("http://")) {
        return Err((
            LoginFailureStage::Preflight,
            LoginFailureKind::InvalidCredentials,
            "invalid Grok Bot Connect RPC endpoint".to_owned(),
        ));
    }
    let pkce = liftgate_grok_bot_auth::prepare_pkce_login();
    status.auth_url = Some(pkce.login_url.clone());
    status.metrics.auth_url_emitted = true;
    status.metrics.phases.challenge_ready_ms = Some(0);
    let _ = login::save(state_root, session_id, status);

    let chal_started = Instant::now();
    let options = liftgate_grok_bot_auth::PkcePollOptions {
        proxy,
        force_direct_proxy: profile.force_direct_proxy,
        ..liftgate_grok_bot_auth::PkcePollOptions::default()
    };
    let poll = liftgate_grok_bot_auth::poll_pkce_login(api_url, &pkce, &options);
    tokio::pin!(poll);

    let mut cancel_tick = tokio::time::interval(Duration::from_millis(250));
    cancel_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        if *guard.cancel_rx.borrow() || login::is_cancelled(state_root, session_id) {
            return Err((
                LoginFailureStage::UserAuth,
                LoginFailureKind::Cancelled,
                "cancelled from the dashboard".to_owned(),
            ));
        }
        tokio::select! {
            biased;
            Ok(()) = guard.cancel_rx.changed() => {
                if *guard.cancel_rx.borrow() {
                    return Err((
                        LoginFailureStage::UserAuth,
                        LoginFailureKind::Cancelled,
                        "cancelled from the dashboard".to_owned(),
                    ));
                }
            }
            _ = cancel_tick.tick() => {
                if login::is_cancelled(state_root, session_id) {
                    return Err((
                        LoginFailureStage::UserAuth,
                        LoginFailureKind::Cancelled,
                        "cancelled from the dashboard".to_owned(),
                    ));
                }
            }
            polled = &mut poll => {
                status.metrics.phases.user_interaction_ms =
                    Some(u64::try_from(chal_started.elapsed().as_millis()).unwrap_or(u64::MAX));
                return polled.map(|creds| creds.to_vault_json()).map_err(|err| {
                    let msg = err.to_string();
                    let (stage, kind) = login::classify_cli_failure_text(&msg, true, false);
                    (stage, kind, msg)
                });
            }
        }
    }
}

async fn probe_in_gateway<B: AcpBackend>(
    state: &AppState<B>,
    id: &ProviderId,
) -> Result<Option<usize>, String> {
    let registry = state.telemetry.provider_registry();
    let profile = registry
        .profile(id)
        .ok_or_else(|| format!("provider `{id}` not found in registry"))?;
    let report = if profile.driver == ProviderDriverKind::AgyAcp {
        let agy_backend = state
            .resolve_agy_backend(&profile)
            .await
            .map_err(|err| liftgate_types::error::format_error_chain(&err))?;
        registry
            .probe_provider(id, agy_backend.as_ref())
            .await
            .map_err(|err| liftgate_types::error::format_error_chain(&err))?
    } else {
        registry
            .probe_provider(id, state.backend.as_ref())
            .await
            .map_err(|err| liftgate_types::error::format_error_chain(&err))?
    };
    Ok(report.models_discovered)
}

fn resolve_grok_executable() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["grok.exe", "grok.cmd"]
    } else {
        &["grok"]
    };
    for dir in liftgate_executable_path::split_expanded_path_var() {
        for name in names {
            let candidate = dir.join(name);
            if liftgate_executable_path::is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    for name in names {
        for sub in [&[".grok", "bin"][..], &[".local", "bin"][..]] {
            let mut candidate = home.clone();
            for p in sub {
                candidate.push(p);
            }
            candidate.push(name);
            if liftgate_executable_path::is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn map_cli_outcome(outcome: HeadlessCliOutcome) -> (LoginFailureStage, LoginFailureKind, String) {
    match outcome {
        HeadlessCliOutcome::Cancelled => (
            LoginFailureStage::UserAuth,
            LoginFailureKind::Cancelled,
            "cancelled from the dashboard".to_owned(),
        ),
        HeadlessCliOutcome::Failed {
            stage,
            kind,
            message,
        } => (stage, kind, message),
        HeadlessCliOutcome::Succeeded => (
            LoginFailureStage::SignInVerify,
            LoginFailureKind::InternalError,
            "unexpected CLI outcome".to_owned(),
        ),
    }
}
