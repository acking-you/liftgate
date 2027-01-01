//! Both interactive setup and the serving process use the same isolated home.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_state_file::{StateFileError, read_json_bounded, update_json_private_bounded};
use tokio_util::sync::CancellationToken;

use liftgate_process_group::{ProcessGroupGuard, configure_command_group};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

use crate::Error;

const MAX_PROBE_BYTES: u64 = 16 * 1024;
pub(crate) const PAIR_56_PATCH: u32 = 354;

/// Non-secret capabilities derived from the official CLI.
#[derive(Clone, Copy)]
pub struct CatalogSupport {
    pub current_pair: bool,
    pub includes_fable: bool,
}
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct Account {
    pub signed_in: bool,
    pub identity: Option<[u8; 32]>,
    includes_fable: bool,
}

/// Shared by all PTYs for a particular observed login. Revocation also
/// reaches processes checked out of the pool and those still starting.
#[derive(Clone)]
pub struct SignIn(Arc<Access>);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Subscription {
    owner: Option<[u8; 32]>,
    includes_fable: bool,
}

struct Access {
    subscription: Subscription,
    stop: CancellationToken,
    submission: Mutex<()>,
    exhausted: tokio::sync::watch::Sender<Option<(u64, liftgate_recovery::Failure)>>,
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

impl SignIn {
    fn new(subscription: Subscription) -> Self {
        Self(Arc::new(Access {
            subscription,
            stop: CancellationToken::new(),
            submission: Mutex::new(()),
            exhausted: tokio::sync::watch::channel(None).0,
        }))
    }

    pub fn owner(&self) -> Option<[u8; 32]> {
        self.0.subscription.owner
    }

    pub fn includes_fable(&self) -> bool {
        self.0.subscription.includes_fable
    }

    pub fn child(&self) -> CancellationToken {
        self.0.stop.child_token()
    }

    pub fn revoked(&self) -> bool {
        self.0.stop.is_cancelled()
    }

    /// A cold start can spend seconds queued or waiting for the CLI. Check
    /// again before any input goes to that terminal, even if another program
    /// changed the account without notifying the gateway.
    pub async fn confirm(&self, installation: &Installation, id: &str) -> Result<(), Error> {
        let current = tokio::select! {
            biased;
            () = self.0.stop.cancelled() => return Err(Error::SignInChanged),
            identity = installation.owner(id) => identity,
        };
        if current.is_ok_and(|subscription| subscription == self.0.subscription) && !self.revoked()
        {
            return Ok(());
        }
        self.revoke();
        Err(Error::SignInChanged)
    }

    fn submission(&self) -> std::sync::MutexGuard<'_, ()> {
        self.0
            .submission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The authenticated status hook and the actual handoff share one
    /// ordering, even when they belong to different terminals of this login.
    pub fn pause_submissions(&self, reset_ms: u64, reason: liftgate_recovery::Failure) {
        let _guard = self.submission();
        if !self.revoked() {
            self.0.exhausted.send_if_modified(|current| {
                if current.is_some_and(|(until, _)| until >= reset_ms) {
                    return false;
                }
                *current = Some((reset_ms, reason));
                true
            });
        }
    }

    pub fn blocked(&self, now_ms: u64) -> Option<(u64, liftgate_recovery::Failure)> {
        self.0
            .exhausted
            .borrow()
            .filter(|(until, _)| *until > now_ms)
    }

    // Only race this with pre-submission work. A submitted turn may still
    // finish, including the turn which consumed the last available credit.
    pub async fn exhausted(&self) {
        let mut rx = self.0.exhausted.subscribe();
        let _ = rx
            .wait_for(|v| v.is_some_and(|(until, _)| until > unix_ms()))
            .await;
    }

    /// Never hold this across an await. Only the actual handoff belongs here.
    pub fn deliver<T>(&self, send: impl FnOnce() -> T) -> Result<T, Error> {
        let _guard = self.submission();
        if self.revoked() {
            return Err(Error::SignInChanged);
        }
        if self.blocked(unix_ms()).is_some() {
            return Err(Error::RateLimit);
        }
        Ok(send())
    }

    fn revoke(&self) {
        let _guard = self.submission();
        self.0.stop.cancel();
    }
}

#[derive(Default)]
struct LoginState {
    last: Option<SignIn>,
    checks: u64,
    retired: bool,
}

/// One per live instance generation. Overlapping requests can share the
/// same in-flight check. An idle PTY never serves as proof of a login.
#[derive(Default)]
pub struct Login {
    state: Mutex<LoginState>,
    checking: tokio::sync::Mutex<()>,
}

impl Login {
    fn state(&self) -> std::sync::MutexGuard<'_, LoginState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Last verified identity for passive quota display only. A turn must
    /// still call `verify` before it uses the account or session history.
    #[must_use]
    pub fn verified_owner(&self) -> Option<[u8; 32]> {
        let state = self.state();
        let last = state.last.as_ref()?;
        if state.retired || last.revoked() {
            return None;
        }
        last.owner()
    }

    pub fn retire(&self) {
        let mut state = self.state();
        state.retired = true;
        if let Some(old) = state.last.take() {
            old.revoke();
        }
    }

    /// Notify the caller once when an external change invalidates the
    /// previous login, before another turn can observe the new one.
    pub async fn verify(
        &self,
        installation: &Installation,
        id: &str,
        on_change: impl FnOnce(),
        on_login: impl FnOnce(CatalogSupport),
    ) -> Result<SignIn, Error> {
        let checks = self.state().checks;
        let _checking = self.checking.lock().await;
        {
            let state = self.state();
            if state.retired {
                return Err(Error::SignInChanged);
            }
            if checks != state.checks
                && let Some(last) = &state.last
                && !last.revoked()
            {
                return Ok(last.clone());
            }
        }
        let observed = installation.owner(id).await;
        let unchanged = self.state().last.as_ref().is_some_and(|last| {
            !last.revoked()
                && last.owner().is_some()
                && observed.as_ref().is_ok_and(|s| *s == last.0.subscription)
        });
        let version = if !unchanged && observed.is_ok() {
            Some(installation.version().await)
        } else {
            None
        };
        let mut state = self.state();
        if state.retired {
            return Err(Error::SignInChanged);
        }
        state.checks = state.checks.wrapping_add(1);
        if let Some(last) = state.last.take() {
            if unchanged && !last.revoked() {
                state.last = Some(last.clone());
                return Ok(last);
            }
            last.revoke();
            drop(state);
            on_change();
            state = self.state();
            if state.retired {
                return Err(Error::SignInChanged);
            }
        }
        let sign_in = SignIn::new(observed?);
        let version = version.ok_or(Error::SignInChanged)??;
        drop(state);
        on_login(CatalogSupport {
            current_pair: version.patch >= PAIR_56_PATCH,
            includes_fable: sign_in.includes_fable(),
        });
        let mut state = self.state();
        if state.retired {
            return Err(Error::SignInChanged);
        }
        state.last = Some(sign_in.clone());
        Ok(sign_in)
    }
}

#[derive(Clone)]
pub struct Installation {
    pub(crate) binary: PathBuf,
    pub(crate) home: PathBuf,
    work: PathBuf,
    proxy: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Enabled,
    Disabled,
    UnsupportedModel,
}

impl Mode {
    pub fn resolve(requested: bool, model: &str) -> Self {
        if !requested {
            return Self::Disabled;
        }
        let mut parts = model.trim_start_matches("claude-").split('-');
        let minimum = match parts.next() {
            Some("opus" | "sonnet" | "haiku") => (5, 5),
            Some("fable") => (5, 2),
            _ => return Self::UnsupportedModel,
        };
        let major = parts.next().and_then(|s| s.parse::<u32>().ok());
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if major.is_some_and(|major| (major, minor) >= minimum) {
            Self::Enabled
        } else {
            Self::UnsupportedModel
        }
    }

    pub const fn enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// Run this interactively with the user's terminal attached and a *cleared* environment.
/// Only the user may answer onboarding, trust or Code Mode consent prompts.
pub struct Setup {
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub environment: Vec<(String, String)>,
}

#[derive(Clone, Copy)]
pub(crate) struct Version {
    pub interrupt: bool,
    pub patch: u32,
}

#[cfg(unix)]
pub(crate) async fn require_private(dir: &Path) -> Result<(), Error> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // SAFETY: geteuid takes no arguments and always returns the effective UID.
    let uid = unsafe { libc::geteuid() };
    let meta = tokio::fs::symlink_metadata(dir).await?;
    if !meta.is_dir() || meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
        return Err(Error::Isolation);
    }
    Ok(())
}

impl Installation {
    pub fn new(binary: PathBuf, home: Option<&Path>, proxy: Option<&str>) -> Result<Self, Error> {
        let home = home
            .filter(|p| p.is_absolute() && p.to_str().is_some())
            .ok_or(Error::Isolation)?;
        if !cfg!(any(target_os = "macos", target_os = "linux"))
            || home.parent().is_none()
            || std::env::var_os("HOME").is_some_and(|user| {
                home == Path::new(&user) || home == Path::new(&user).join(".claude")
            })
        {
            return Err(Error::Isolation);
        }
        Ok(Self {
            binary,
            home: home.join("config"),
            work: home.join("work"),
            proxy: proxy.map(str::to_owned),
        })
    }

    pub(crate) fn work_root(&self) -> &Path {
        &self.work
    }

    async fn prepare(&self) -> Result<(), Error> {
        #[cfg(unix)]
        {
            for dir in [
                self.home.parent().ok_or(Error::Isolation)?,
                &self.home,
                &self.work,
            ] {
                tokio::fs::DirBuilder::new()
                    .mode(0o700)
                    .recursive(true)
                    .create(dir)
                    .await?;
                require_private(dir).await?;
            }
        }
        Ok(())
    }

    fn environment(&self) -> Vec<(String, String)> {
        let mut env: Vec<_> = [
            "HOME", "PATH", "USER", "LOGNAME", "LANG", "LC_CTYPE", "LC_ALL",
        ]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok().map(|v| (name.to_owned(), v)))
        .collect();
        env.push(("CLAUDE_CONFIG_DIR".into(), self.home.display().to_string()));
        if let Some(proxy) = &self.proxy {
            env.push(("HTTPS_PROXY".into(), proxy.clone()));
            env.push(("HTTP_PROXY".into(), proxy.clone()));
        }
        let tool_timeout = crate::MCP_TIMEOUT.as_millis().to_string();
        env.extend(
            [
                ("TERM", "xterm-256color"),
                ("NO_PROXY", "127.0.0.1,localhost,::1"),
                ("DISABLE_AUTOUPDATER", "1"),
                ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1"),
                ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
                ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
                ("CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS", "1"),
                ("CLAUDE_CODE_DISABLE_ARTIFACT", "1"),
                ("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1"),
                ("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN", "1"),
                ("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "false"),
                ("DISABLE_AUTO_COMPACT", "1"),
                ("ENABLE_TOOL_SEARCH", "false"),
                ("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS", "0"),
                ("MCP_TOOL_TIMEOUT", tool_timeout.as_str()),
                ("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT", tool_timeout.as_str()),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned())),
        );
        env
    }

    async fn probe(&self, args: &[&str]) -> Result<Option<Vec<u8>>, Error> {
        // A status check does not need a long-lived PTY worker slot. Bound
        // the number of short-lived CLI processes across instances as well.
        static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = timeout(PROBE_TIMEOUT, PROBES.acquire())
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Closed)?;
        self.prepare().await?;
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .current_dir(self.work_root())
            .env_clear()
            .envs(self.environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        configure_command_group(&mut command);
        let mut child = liftgate_process_group::spawn_group(command)?;
        let _group = ProcessGroupGuard::attach(&child)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or(Error::Closed)?
            .take(MAX_PROBE_BYTES + 1);
        timeout(PROBE_TIMEOUT, async {
            let mut bytes = Vec::new();
            if stdout.read_to_end(&mut bytes).await? > MAX_PROBE_BYTES as usize {
                return Err(Error::BufferLimit {
                    field: "probe bytes",
                    limit: MAX_PROBE_BYTES as usize,
                });
            }
            Ok(child.wait().await?.success().then_some(bytes))
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    pub(crate) async fn version(&self) -> Result<Version, Error> {
        let output = self.probe(&["--version"]).await?.ok_or(Error::Version)?;
        let version = std::str::from_utf8(&output)
            .ok()
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.strip_prefix("2.1."))
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&patch| patch >= 332)
            .ok_or(Error::Version)?;
        Ok(Version {
            interrupt: version >= 335,
            patch: version,
        })
    }

    pub async fn signed_in(&self) -> Result<bool, Error> {
        self.account().await.map(|account| account.signed_in)
    }

    // Liftgate owns this non-secret marker next to config/, never in the
    // CLI's credential store. A real sign-in rotates it even offline.
    async fn epoch(&self, rotate: bool) -> Result<[u8; 16], Error> {
        let path = self.home.with_file_name("liftgate-claude-login.json");
        tokio::task::spawn_blocking(move || {
            if !rotate && let Some(value) = read_json_bounded::<[u8; 16]>(&path, 512)? {
                return Ok(value);
            }
            update_json_private_bounded::<[u8; 16], StateFileError>(&path, 512, |epoch| {
                if rotate || *epoch == [0; 16] {
                    *epoch = *uuid::Uuid::new_v4().as_bytes();
                }
                Ok(())
            })
        })
        .await
        .map_err(|_| Error::Isolation)?
        .map_err(|_| Error::Isolation)
    }

    pub async fn finish_login(&self) -> Result<bool, Error> {
        if !self.signed_in().await? {
            return Ok(false);
        }
        self.epoch(true).await?;
        Ok(true)
    }

    /// The CLI reports a subscription tier, not a complete provider model list.
    /// Unknown and seat-dependent plans use the common subscription menu.
    pub async fn catalog_support(&self) -> Result<CatalogSupport, Error> {
        let version = self.version().await?;
        let account = self.account().await?;
        if !account.signed_in {
            return Err(Error::Auth);
        }
        Ok(CatalogSupport {
            current_pair: version.patch >= PAIR_56_PATCH,
            includes_fable: account.includes_fable,
        })
    }

    async fn owner(&self, id: &str) -> Result<Subscription, Error> {
        let account = self.account().await?;
        if !account.signed_in {
            return Err(Error::Auth);
        }
        let owner = if let Some(identity) = account.identity {
            Some(crate::resume::digest([
                id.as_bytes(),
                self.home.as_os_str().as_encoded_bytes(),
                &self.epoch(false).await?,
                &identity,
            ]))
        } else {
            None
        };
        Ok(Subscription {
            owner,
            includes_fable: account.includes_fable,
        })
    }

    async fn account(&self) -> Result<Account, Error> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Status {
            logged_in: bool,
            auth_method: Option<String>,
            subscription_type: Option<String>,
            config_directory: Option<PathBuf>,
            email: Option<String>,
            org_id: Option<String>,
        }
        let Some(bytes) = self.probe(&["auth", "status", "--json"]).await? else {
            return Ok(Account::default());
        };
        let status: Status = serde_json::from_slice(&bytes).map_err(|_| Error::Auth)?;
        // Some CLIs report a canonical path (e.g. /private/var on macOS).
        // Only resolve our own directory, never a path returned by a probe.
        if let Some(reported) = status.config_directory
            && reported != self.home
            && tokio::fs::canonicalize(&self.home).await? != reported
        {
            return Err(Error::Isolation);
        }
        let signed_in = status.logged_in && status.auth_method.as_deref() == Some("claude.ai");
        // A login check works even when a managed CLI withholds identity.
        // In that case never use an on-disk continuation.
        let identity = status
            .email
            .zip(status.org_id)
            .filter(|(email, org)| signed_in && !email.is_empty() && !org.is_empty())
            .map(|pair| crate::resume::digest([pair.0.as_bytes(), pair.1.as_bytes()]));
        let includes_fable = status.subscription_type.as_deref().is_some_and(|plan| {
            plan.eq_ignore_ascii_case("max") || plan.eq_ignore_ascii_case("ultra")
        });
        Ok(Account {
            signed_in,
            identity,
            includes_fable,
        })
    }

    pub async fn setup(&self, requested: bool, model: &str) -> Result<Setup, Error> {
        self.version().await?;
        let mode = Mode::resolve(requested, model);
        Ok(self.configuration(mode, model))
    }

    pub(crate) fn configuration(&self, mode: Mode, model: &str) -> Setup {
        let mut environment = self.environment();
        environment.push((
            "CLAUDE_CODE_EXPERIMENTAL_CODE_MODE".into(),
            if mode.enabled() { "1" } else { "0" }.into(),
        ));
        // Restricted mode disables Code Mode even when REPL is explicitly listed.
        let mut args: Vec<String> = [
            "--model",
            model,
            "--tools",
            if mode.enabled() { "REPL" } else { "" },
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--permission-mode",
            "dontAsk",
            "--no-chrome",
        ]
        .map(str::to_owned)
        .into();
        if !mode.enabled() {
            args.push("--restricted".into());
        }
        Setup {
            args,
            environment,
            cwd: self.work.clone(),
        }
    }
}
