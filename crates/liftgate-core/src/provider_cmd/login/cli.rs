//! The CLI's own sign-in, per driver: what runs, and how the CLI then says it is signed in.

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
/// `grok whoami`, `pi auth check`, or for agy, which has no such command, `agy usage`. CodeBuddy
/// Code has neither a `login` subcommand nor a status command: it opens its own interactive
/// session, where the person signs in with `/login` and quits, and the test that follows (an ACP
/// session) confirms the sign-in.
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
            // The page opens a terminal for this one: its sign-in is a session of its own.
            if on_page {
                return Err(CliError::ProviderCliLoginUnsupported {
                    id,
                    driver: profile.driver.as_str(),
                });
            }
            let program = profile
                .command
                .clone()
                .unwrap_or_else(|| "codebuddy".into());
            let env = CliEnv::of(profile, dir, proxy.as_ref());
            // CodeBuddy Code has no sign-in command of its own to run, so the terminal and the
            // dashboard both say what to do in the session that opens.
            let hint =
                "Sign in with /login in the CodeBuddy session that opens, then quit it with /exit.";
            eprintln!("{hint}");
            run.session
                .record(LoginState::SigningIn, Some(hint.to_owned()));
            let login = CliLogin {
                tool: "codebuddy",
                program,
                args: Vec::new(),
                env_set: env.set,
                env_remove: env.remove,
                // In a scratch directory, so the session that signs in sees no project of the
                // user's.
                cwd: Some(crate::agy_manager::session_cwd()),
                select: None,
                takes_key: false,
                owns_ctrl_c: false,
            };
            surface.run_cli(run.session, &id, login).await?;
            Ok(true)
        }
        ProviderDriverKind::PiRpc => {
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
        ProviderDriverKind::GrokBot
        | ProviderDriverKind::OpenAiResponses
        | ProviderDriverKind::AnthropicMessages
        | ProviderDriverKind::GoogleGemini => Err(CliError::ProviderCliLoginUnsupported {
            id,
            driver: profile.driver.as_str(),
        }),
    }
}
