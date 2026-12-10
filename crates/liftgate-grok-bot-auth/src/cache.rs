//! Per-instance Grok Bot sessions, renewed as they near expiry: a stored sign-in through
//! Cursor's refresh grant, Grok Bot.app's by reading `sand-secrets.json` again. The app renews
//! its own token; this crate never sends the app's refresh token.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_types::config::ProxyUrl;
use sha2::{Digest as _, Sha256};
use tokio::sync::OwnedMutexGuard;
use tokio::task::JoinError;
use tokio::time::Instant;
use tokio_util::task::TaskTracker;

use crate::desktop::{self, DesktopSignIn, SealedSignIn};
use crate::error::GrokBotAuthError;
use crate::oauth::{self, RefreshFailure, Renewed, jitter};
use crate::safe_storage::{self, OpenError, SafeStorageKey};
use crate::vault::{StoredGrokBotCredentials, claims};

/// A token is renewed this long before it expires, as Grok Bot.app does.
const RENEW_BEFORE_MS: u64 = 5 * 60 * 1_000;
/// While Grok Bot.app's token nears its expiry, how often `sand-secrets.json` is read again.
const DESKTOP_REREAD: Duration = Duration::from_secs(15);
/// After a failed refresh, the next one waits this long, doubling up to the maximum.
const REFRESH_BACKOFF: (Duration, Duration) = (Duration::from_secs(15), Duration::from_secs(300));
/// After a failed OS key-store read, the next one waits this long, doubling up to the maximum,
/// so a denied keychain prompt is not shown again on every request.
const KEY_BACKOFF: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(900));
/// A key that no longer opens the file is read again from the OS at most this often.
const KEY_RELOAD: Duration = Duration::from_secs(60);
/// Vault values one stored sign-in is known by: the one read and those its refreshes wrote.
const LINEAGE: usize = 4;
/// Access tokens remembered as rejected, per instance.
const REJECTED_TOKENS: usize = 4;
/// Refresh tokens whose outcome is kept for the other instances holding a copy of them.
const SPENT_TOKENS: usize = 64;

/// Called after a refresh of a stored sign-in with the instance ID, the vault value the caller was
/// last known to store for it and the new vault JSON. The caller stores the new value only while
/// it still stores the old one (compare-and-swap) and returns whether it did. It runs off the
/// async workers, so it may block.
pub type VaultRefreshHook = Arc<dyn Fn(&str, &str, String) -> bool + Send + Sync>;

/// Where an instance's sign-in comes from. `Debug` hides the stored value.
#[derive(Clone, PartialEq, Eq)]
pub enum GrokBotAuthSource {
    /// Grok Bot.app's own sign-in, in `user_data_dir` or the app's default data directory.
    Desktop { user_data_dir: Option<PathBuf> },
    /// A vault value: the browser sign-in's JSON bundle, or a bearer token.
    Vault { raw_value: String },
}

impl fmt::Debug for GrokBotAuthSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Desktop { user_data_dir } => f
                .debug_struct("Desktop")
                .field("user_data_dir", user_data_dir)
                .finish(),
            Self::Vault { .. } => f
                .debug_struct("Vault")
                .field("raw_value", &"[REDACTED]")
                .finish(),
        }
    }
}

/// What [`GrokBotAuthCache::resolve`] resolves.
#[derive(Clone, Debug)]
pub struct GrokBotAuthRequest {
    pub instance_id: String,
    pub source: GrokBotAuthSource,
    /// The Cursor API a stored sign-in renews its token at.
    pub api_url: String,
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
}

/// A session ready for requests. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct GrokBotAuthSession {
    pub access_token: String,
    /// Selected Cursor team (`x-cursor-team-id`).
    pub team_id: Option<i64>,
    /// Machine identifier the requests' `x-cursor-checksum` is built from.
    pub machine_id: String,
    /// The account's email, when known.
    pub email: Option<String>,
}

impl fmt::Debug for GrokBotAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrokBotAuthSession")
            .field("access_token", &"[REDACTED]")
            .field("team_id", &self.team_id)
            .field("machine_id", &self.machine_id)
            .field("email", &self.email)
            .finish()
    }
}

/// Grok Bot sessions by instance. Each instance renews at most once at a time, and instances
/// holding a copy of one stored sign-in (forks) send each refresh token once. A renewal runs in
/// a task of its own that owns the instance's state, so a caller that goes away loses neither
/// a rotated refresh token nor a keychain answer.
pub struct GrokBotAuthCache {
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    keys: Arc<KeyStore>,
    spent: Arc<Spent>,
    /// Renewals in flight, which shutdown waits for (see [`Self::finish_renewals`]).
    renewals: TaskTracker,
    on_refresh: Option<VaultRefreshHook>,
}

/// One instance's sign-in.
struct Slot {
    state: Arc<tokio::sync::Mutex<State>>,
    /// The access tokens requests found rejected, newest last. Kept apart from `state`, so a
    /// renewal that started before a rejection cannot clear it.
    rejected: Mutex<VecDeque<Digest>>,
}

type Digest = [u8; 32];

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Desktop(DesktopState),
    Vault(VaultState),
}

struct DesktopState {
    /// The data directory the request named, if any.
    source_dir: Option<PathBuf>,
    session: GrokBotAuthSession,
    expires_at_ms: Option<u64>,
    read_at: Instant,
}

struct VaultState {
    /// Digests of the vault values this sign-in is known by, most recent first.
    lineage: VecDeque<Digest>,
    /// The vault value the caller was last known to store: the one first read, then each
    /// renewal the hook stored. A request may still carry an older one.
    stored: String,
    creds: StoredGrokBotCredentials,
    email: Option<String>,
    expires_at_ms: Option<u64>,
    blocked: Option<Blocked>,
}

/// A failed refresh, and when one may be sent again.
struct Blocked {
    /// `None`: Cursor refused this refresh token, so it is never sent again.
    until: Option<Instant>,
    failures: u32,
    error: GrokBotAuthError,
}

/// What a request needs.
enum Plan {
    Serve(GrokBotAuthSession),
    ReadDesktop {
        source_dir: Option<PathBuf>,
    },
    Refresh {
        vault: Box<VaultState>,
        refresh_token: String,
    },
}

impl GrokBotAuthCache {
    /// An empty cache; `on_refresh` hears about every renewed stored sign-in.
    #[must_use]
    pub fn new(on_refresh: Option<VaultRefreshHook>) -> Self {
        Self {
            slots: Mutex::default(),
            keys: Arc::default(),
            spent: Arc::default(),
            renewals: TaskTracker::new(),
            on_refresh,
        }
    }

    /// The session of `req`'s instance: the cached one while it is fresh, else one renewed now.
    /// A stored sign-in renews through `/oauth/token`; a token that has not expired is still
    /// served when that fails, and a failed refresh is retried only after a backoff (never, once
    /// Cursor refused the refresh token). Grok Bot.app's sign-in is only read again.
    pub async fn resolve(
        &self,
        req: &GrokBotAuthRequest,
    ) -> Result<GrokBotAuthSession, GrokBotAuthError> {
        let slot = self.slot(&req.instance_id);
        let mut state = Arc::clone(&slot.state).lock_owned().await;
        let plan = plan(&mut state, req, &slot.rejected(), now_ms(), Instant::now())?;
        let renewal = |state| Renewal {
            state,
            slot,
            keys: Arc::clone(&self.keys),
            spent: Arc::clone(&self.spent),
            on_refresh: self.on_refresh.clone(),
            req: req.clone(),
        };
        let renew = match plan {
            Plan::Serve(session) => return Ok(session),
            Plan::ReadDesktop { source_dir } => {
                let renewal = renewal(state);
                self.renewals
                    .spawn(async move { renewal.read_desktop(source_dir).await })
            }
            Plan::Refresh {
                vault,
                refresh_token,
            } => {
                let renewal = renewal(state);
                self.renewals
                    .spawn(async move { renewal.refresh(*vault, refresh_token).await })
            }
        };
        renew.await.unwrap_or_else(|join| Err(joined(join)))
    }

    /// Waits up to `within` for the renewals in flight, so a rotated refresh token reaches the
    /// hook before the runtime stops.
    pub async fn finish_renewals(&self, within: Duration) {
        self.renewals.close();
        let _ = tokio::time::timeout(within, self.renewals.wait()).await;
    }

    /// Records that requests with `rejected_access_token` were refused (HTTP 401, Connect
    /// `unauthenticated`), so `instance_id`'s next resolve renews instead of serving it.
    pub fn note_unauthenticated(&self, instance_id: &str, rejected_access_token: &str) {
        if let Some(slot) = self.slots().get(instance_id) {
            let token = digest(rejected_access_token);
            let mut rejected = lock(&slot.rejected);
            if !rejected.contains(&token) {
                if rejected.len() >= REJECTED_TOKENS {
                    rejected.pop_front();
                }
                rejected.push_back(token);
            }
        }
    }

    /// Forgets `instance_id`'s session (signed in again, edited or removed).
    pub fn invalidate(&self, instance_id: &str) {
        self.slots().remove(instance_id);
    }

    /// Keeps the sessions of the instances `keep` accepts.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        self.slots().retain(|id, _| keep(id));
    }

    fn slots(&self) -> MutexGuard<'_, HashMap<String, Arc<Slot>>> {
        lock(&self.slots)
    }

    fn slot(&self, instance_id: &str) -> Arc<Slot> {
        let mut slots = self.slots();
        if let Some(slot) = slots.get(instance_id) {
            return Arc::clone(slot);
        }
        let slot = Arc::new(Slot {
            state: Arc::default(),
            rejected: Mutex::default(),
        });
        slots.insert(instance_id.to_owned(), Arc::clone(&slot));
        slot
    }

    /// Gives `user_data_dir` an OS key without asking the OS.
    #[cfg(all(test, not(windows)))]
    pub(crate) fn seed_key(&self, user_data_dir: &Path, key: SafeStorageKey) {
        let cell = self.keys.cell(user_data_dir);
        if let Ok(mut cell) = cell.try_lock() {
            *cell = KeyCell::Ready {
                key,
                loaded_at: Instant::now(),
            };
        }
    }
}

impl Slot {
    fn rejected(&self) -> Vec<Digest> {
        lock(&self.rejected).iter().copied().collect()
    }
}

/// What sending one refresh token got.
#[derive(Clone)]
enum Spend {
    Renewed(Renewed),
    Refused(GrokBotAuthError),
}

/// What sending one refresh token got, once it was sent; held while it is being sent.
type SpendCell = Arc<tokio::sync::Mutex<Option<Spend>>>;

/// Recent refresh tokens and what sending them got, for every instance holding a copy.
#[derive(Default)]
struct Spent {
    tokens: Mutex<VecDeque<(Digest, SpendCell)>>,
}

impl Spent {
    /// `refresh_token`'s outcome, made empty if new (the oldest forgotten when full).
    fn cell(&self, refresh_token: &str) -> SpendCell {
        let key = digest(refresh_token);
        let mut tokens = lock(&self.tokens);
        if let Some((_, cell)) = tokens.iter().find(|(known, _)| *known == key) {
            return Arc::clone(cell);
        }
        if tokens.len() >= SPENT_TOKENS {
            tokens.pop_front();
        }
        let cell = Arc::default();
        tokens.push_back((key, Arc::clone(&cell)));
        cell
    }
}

/// Decides what `req` needs, holding its instance's state.
fn plan(
    state: &mut State,
    req: &GrokBotAuthRequest,
    rejected: &[Digest],
    now_ms: u64,
    now: Instant,
) -> Result<Plan, GrokBotAuthError> {
    match &req.source {
        GrokBotAuthSource::Desktop { user_data_dir } => {
            if let State::Desktop(desktop) = state
                && desktop.source_dir == *user_data_dir
                && usable(&desktop.session, desktop.expires_at_ms, rejected, now_ms)
                && (!renew_due(desktop.expires_at_ms, now_ms)
                    || now < desktop.read_at + DESKTOP_REREAD)
            {
                return Ok(Plan::Serve(desktop.session.clone()));
            }
            Ok(Plan::ReadDesktop {
                source_dir: user_data_dir.clone(),
            })
        }
        GrokBotAuthSource::Vault { raw_value } => {
            let raw = digest(raw_value.trim());
            let mut vault = match std::mem::take(state) {
                State::Vault(vault) if vault.lineage.contains(&raw) => vault,
                State::Empty | State::Desktop(_) | State::Vault(_) => {
                    VaultState::new(raw_value, raw)?
                }
            };
            vault.remember(raw);
            let session = vault.session();
            let valid = usable(&session, vault.expires_at_ms, rejected, now_ms);
            if valid && !renew_due(vault.expires_at_ms, now_ms) {
                *state = State::Vault(vault);
                return Ok(Plan::Serve(session));
            }
            let blocked = vault
                .blocked
                .as_ref()
                .filter(|blocked| blocked.until.is_none_or(|until| now < until));
            let answer = match (&vault.creds.refresh_token, blocked) {
                (Some(refresh_token), None) => {
                    let refresh_token = refresh_token.clone();
                    return Ok(Plan::Refresh {
                        vault: Box::new(vault),
                        refresh_token,
                    });
                }
                _ if valid => Ok(Plan::Serve(session)),
                (Some(_), Some(blocked)) => Err(blocked.error.clone()),
                (None, _) => Err(GrokBotAuthError::TokenExpired),
            };
            *state = State::Vault(vault);
            answer
        }
    }
}

impl VaultState {
    fn new(raw_value: &str, raw: Digest) -> Result<Self, GrokBotAuthError> {
        let creds = StoredGrokBotCredentials::parse_vault_value(raw_value)?;
        let claims = claims(&creds.access_token);
        Ok(Self {
            lineage: VecDeque::from([raw]),
            stored: raw_value.trim().to_owned(),
            creds,
            email: claims.email,
            expires_at_ms: claims.expires_at_ms,
            blocked: None,
        })
    }

    /// Makes `raw` the most recent vault value this sign-in is known by.
    fn remember(&mut self, raw: Digest) {
        self.lineage.retain(|known| *known != raw);
        self.lineage.push_front(raw);
        self.lineage.truncate(LINEAGE);
    }

    fn session(&self) -> GrokBotAuthSession {
        GrokBotAuthSession {
            access_token: self.creds.access_token.clone(),
            team_id: self.creds.team_id,
            machine_id: self.creds.machine_id.clone(),
            email: self.email.clone(),
        }
    }
}

/// A renewal, owning its instance's state until it is done.
struct Renewal {
    state: OwnedMutexGuard<State>,
    slot: Arc<Slot>,
    keys: Arc<KeyStore>,
    spent: Arc<Spent>,
    on_refresh: Option<VaultRefreshHook>,
    req: GrokBotAuthRequest,
}

impl Renewal {
    /// Reads Grok Bot.app's sign-in again; an expired or rejected token is the app's to renew.
    /// A read that fails (say, while the app rewrites the file) keeps a token that is still good.
    async fn read_desktop(
        mut self,
        source_dir: Option<PathBuf>,
    ) -> Result<GrokBotAuthSession, GrokBotAuthError> {
        let DesktopSignIn {
            session,
            expires_at_ms,
        } = match self.read_sign_in(source_dir.clone()).await {
            Ok(read) => read,
            Err(err) => {
                let rejected = self.slot.rejected();
                if let State::Desktop(cached) = &mut *self.state
                    && cached.source_dir == source_dir
                    && usable(&cached.session, cached.expires_at_ms, &rejected, now_ms())
                {
                    cached.read_at = Instant::now();
                    return Ok(cached.session.clone());
                }
                return Err(err);
            }
        };
        let valid = usable(&session, expires_at_ms, &self.slot.rejected(), now_ms());
        *self.state = State::Desktop(DesktopState {
            source_dir,
            session: session.clone(),
            expires_at_ms,
            read_at: Instant::now(),
        });
        if valid {
            Ok(session)
        } else {
            Err(GrokBotAuthError::DesktopSessionExpired)
        }
    }

    /// Grok Bot.app's sign-in, read from its file and opened with the OS key.
    async fn read_sign_in(
        &self,
        source_dir: Option<PathBuf>,
    ) -> Result<DesktopSignIn, GrokBotAuthError> {
        let (dir, sealed) = desktop::off_worker(move || {
            let dir = desktop::user_data_dir(source_dir.as_deref()).ok_or_else(|| {
                GrokBotAuthError::DesktopSignedOut {
                    path: PathBuf::from(desktop::SECRETS_FILE),
                }
            })?;
            let sealed = desktop::read_sealed(&dir)?;
            Ok::<_, GrokBotAuthError>((dir, sealed))
        })
        .await??;
        self.keys.open(&dir, &sealed).await
    }

    /// Sends the refresh grant and keeps what it answered: new tokens (reported to the hook),
    /// a refusal, or a backoff. Another instance holding a copy of this sign-in may have sent
    /// the refresh token already: its newer tokens, or Cursor's refusal, are taken as they are.
    async fn refresh(
        mut self,
        mut vault: VaultState,
        refresh_token: String,
    ) -> Result<GrokBotAuthSession, GrokBotAuthError> {
        let req = &self.req;
        let cell = self.spent.cell(&refresh_token);
        let mut spend = cell.lock().await;
        let rejected = self.slot.rejected();
        let newer = |renewed: &Renewed| {
            renewed.access_token != vault.creds.access_token
                && !rejected.contains(&digest(&renewed.access_token))
                && !renew_due(claims(&renewed.access_token).expires_at_ms, now_ms())
        };
        let outcome = match spend.as_ref() {
            Some(Spend::Renewed(renewed)) if newer(renewed) => Ok(renewed.clone()),
            Some(Spend::Refused(error)) => Err(RefreshFailure::Refused(error.clone())),
            Some(Spend::Renewed(_)) | None => {
                let outcome = oauth::refresh(
                    &req.api_url,
                    &refresh_token,
                    req.proxy.clone(),
                    req.force_direct_proxy,
                )
                .await;
                *spend = match &outcome {
                    Ok(renewed) => Some(Spend::Renewed(renewed.clone())),
                    Err(RefreshFailure::Refused(error)) => Some(Spend::Refused(error.clone())),
                    Err(RefreshFailure::Transient(_)) => None,
                };
                outcome
            }
        };
        drop(spend);
        let failures = vault.blocked.as_ref().map_or(0, |blocked| blocked.failures);
        let answer = match outcome {
            Ok(renewed) => {
                let claims = claims(&renewed.access_token);
                vault.creds.access_token = renewed.access_token;
                if let Some(rotated) = renewed.refresh_token {
                    vault.creds.refresh_token = Some(rotated);
                }
                vault.email = claims.email.or(vault.email);
                vault.expires_at_ms = claims.expires_at_ms;
                vault.blocked = None;
                let json = vault.creds.to_vault_json();
                vault.remember(digest(&json));
                if let Some(hook) = self.on_refresh.clone() {
                    let (id, old, new) =
                        (req.instance_id.clone(), vault.stored.clone(), json.clone());
                    // A hook that panicked stored nothing.
                    if tokio::task::spawn_blocking(move || hook(&id, &old, new))
                        .await
                        .unwrap_or(false)
                    {
                        vault.stored = json;
                    }
                }
                Ok(vault.session())
            }
            Err(failure) => {
                let (until, error) = match failure {
                    RefreshFailure::Refused(error) => (None, error),
                    RefreshFailure::Transient(error) => {
                        let wait = backoff(REFRESH_BACKOFF, failures)
                            .max(Duration::from_millis(error.retry_after_ms().unwrap_or(0)));
                        (Some(Instant::now() + jitter(wait)), error)
                    }
                };
                vault.blocked = Some(Blocked {
                    until,
                    failures: failures.saturating_add(1),
                    error: error.clone(),
                });
                let session = vault.session();
                if usable(
                    &session,
                    vault.expires_at_ms,
                    &self.slot.rejected(),
                    now_ms(),
                ) {
                    Ok(session)
                } else {
                    Err(error)
                }
            }
        };
        *self.state = State::Vault(vault);
        answer
    }
}

/// OS keys by Grok Bot.app data directory: read once at a time, failures remembered with a
/// backoff.
#[derive(Default)]
struct KeyStore {
    cells: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<KeyCell>>>>,
}

#[derive(Default)]
enum KeyCell {
    #[default]
    Empty,
    Ready {
        key: SafeStorageKey,
        loaded_at: Instant,
    },
    Failed {
        retry_at: Instant,
        failures: u32,
        error: GrokBotAuthError,
    },
}

impl KeyStore {
    fn cell(&self, dir: &Path) -> Arc<tokio::sync::Mutex<KeyCell>> {
        Arc::clone(lock(&self.cells).entry(dir.to_path_buf()).or_default())
    }

    /// Opens `sealed` with `dir`'s key; a key that no longer opens it is read again once.
    async fn open(
        &self,
        dir: &Path,
        sealed: &SealedSignIn,
    ) -> Result<DesktopSignIn, GrokBotAuthError> {
        if !sealed.needs_key() {
            return sealed.open(None).map_err(|err| sealed.open_error(err));
        }
        let key = self.key(dir, None).await?;
        let opened = match sealed.open(Some(&key)) {
            Err(OpenError::Failed) => sealed.open(Some(&self.key(dir, Some(&key)).await?)),
            opened => opened,
        };
        opened.map_err(|err| sealed.open_error(err))
    }

    /// `dir`'s key, read from the OS unless known. `stale` is a key that failed to open the
    /// file: it is replaced, at most once per [`KEY_RELOAD`].
    async fn key(
        &self,
        dir: &Path,
        stale: Option<&SafeStorageKey>,
    ) -> Result<SafeStorageKey, GrokBotAuthError> {
        let cell = self.cell(dir);
        let mut cell = cell.lock().await;
        let now = Instant::now();
        let failures = match &*cell {
            KeyCell::Ready { key, loaded_at }
                if stale != Some(key) || now < *loaded_at + KEY_RELOAD =>
            {
                return Ok(key.clone());
            }
            KeyCell::Failed {
                retry_at, error, ..
            } if now < *retry_at => return Err(error.clone()),
            KeyCell::Failed { failures, .. } => *failures,
            KeyCell::Empty | KeyCell::Ready { .. } => 0,
        };
        match safe_storage::load_key(dir).await {
            Ok(key) => {
                *cell = KeyCell::Ready {
                    key: key.clone(),
                    loaded_at: now,
                };
                Ok(key)
            }
            Err(error) => {
                *cell = KeyCell::Failed {
                    retry_at: now + backoff(KEY_BACKOFF, failures),
                    failures: failures.saturating_add(1),
                    error: error.clone(),
                };
                Err(error)
            }
        }
    }
}

/// Whether `session` may still be sent: not rejected and not expired.
fn usable(
    session: &GrokBotAuthSession,
    expires_at_ms: Option<u64>,
    rejected: &[Digest],
    now_ms: u64,
) -> bool {
    !rejected.contains(&digest(&session.access_token))
        && expires_at_ms.is_none_or(|exp| exp > now_ms)
}

fn renew_due(expires_at_ms: Option<u64>, now_ms: u64) -> bool {
    expires_at_ms.is_some_and(|exp| exp <= now_ms.saturating_add(RENEW_BEFORE_MS))
}

fn backoff((first, max): (Duration, Duration), failures: u32) -> Duration {
    first.saturating_mul(1u32 << failures.min(16)).min(max)
}

fn digest(value: &str) -> Digest {
    Sha256::digest(value.as_bytes()).into()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The error a task that did not finish leaves; a panic in it resumes in the caller.
pub(crate) fn joined(err: JoinError) -> GrokBotAuthError {
    match err.try_into_panic() {
        Ok(panic) => std::panic::resume_unwind(panic),
        Err(_) => GrokBotAuthError::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::testkit::{Answer, jwt, now_secs, serve};

    fn request(api_url: &str, source: GrokBotAuthSource) -> GrokBotAuthRequest {
        GrokBotAuthRequest {
            instance_id: "grok-bot-2".to_owned(),
            source,
            api_url: api_url.to_owned(),
            proxy: None,
            force_direct_proxy: false,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stored_sign_in_is_refreshed_once_and_the_new_value_reported() {
        let renewed = jwt("user-1", now_secs() + 3600);
        let gate = Arc::new(Semaphore::new(0));
        let (token, hold) = (renewed.clone(), Arc::clone(&gate));
        let server = serve(move |_| Answer {
            hold: Some(Arc::clone(&hold)),
            ..Answer::new(
                200,
                json!({ "access_token": token, "refresh_token": "rt-2" }).to_string(),
            )
        })
        .await;
        // Expiring within the renewal window.
        let old = StoredGrokBotCredentials {
            access_token: jwt("user-1", now_secs() + 60),
            refresh_token: Some("rt-1".to_owned()),
            team_id: Some(7),
            machine_id: "machine-1".to_owned(),
        }
        .to_vault_json();
        let reported = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&reported);
        let hook: VaultRefreshHook = Arc::new(move |id: &str, from: &str, to: String| {
            log.lock()
                .unwrap()
                .push((id.to_owned(), from.to_owned(), to));
            true
        });
        let cache = Arc::new(GrokBotAuthCache::new(Some(hook)));
        let req = request(
            &server.url,
            GrokBotAuthSource::Vault {
                raw_value: old.clone(),
            },
        );
        let callers: Vec<_> = (0..8)
            .map(|_| {
                let (cache, req) = (Arc::clone(&cache), req.clone());
                tokio::spawn(async move { cache.resolve(&req).await })
            })
            .collect();
        server.arrived().await;
        gate.add_permits(8);
        for caller in callers {
            let session = caller.await.unwrap().unwrap();
            assert_eq!(session.access_token, renewed);
            assert_eq!(
                (session.team_id, session.machine_id.as_str()),
                (Some(7), "machine-1")
            );
        }

        let requests = server.requests();
        assert_eq!(requests.len(), 1, "one refresh for every caller");
        assert_eq!(
            (requests[0].method.as_str(), requests[0].target.as_str()),
            ("POST", "/oauth/token")
        );
        let sent: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(
            sent,
            json!({ "grant_type": "refresh_token", "refresh_token": "rt-1" })
        );

        let reported = reported.lock().unwrap().clone();
        let [(id, from, to)] = reported.as_slice() else {
            panic!("one report: {reported:?}");
        };
        assert_eq!((id.as_str(), from.as_str()), ("grok-bot-2", old.as_str()));
        let stored = StoredGrokBotCredentials::parse_vault_value(to).unwrap();
        assert_eq!(stored.access_token, renewed);
        assert_eq!(stored.refresh_token.as_deref(), Some("rt-2"));
        assert_eq!(stored.machine_id, "machine-1");

        // The value the registry now holds is the same sign-in: served, nothing sent.
        let stored_req = request(
            &server.url,
            GrokBotAuthSource::Vault {
                raw_value: to.clone(),
            },
        );
        assert_eq!(
            cache.resolve(&stored_req).await.unwrap().access_token,
            renewed
        );
        assert_eq!(server.requests().len(), 1);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_rejected_desktop_token_is_read_again_and_never_refreshed() {
        let dir = std::env::temp_dir().join(format!(
            "lg-grok-bot-auth-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let seal = |plain: &[u8]| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(safe_storage::seal_for_test(plain).0)
        };
        let write = |token: &str| {
            let file = json!({
                "version": 1,
                "cursor-access-token": seal(token.as_bytes()),
                "cursor-machine-id": seal(b"machine-1"),
            });
            std::fs::write(dir.join(desktop::SECRETS_FILE), file.to_string()).unwrap();
        };
        let first = jwt("desk", now_secs() + 3600);
        write(&first);
        let cache = GrokBotAuthCache::new(None);
        if let (_, Some(key)) = safe_storage::seal_for_test(b"") {
            cache.seed_key(&dir, key);
        }
        // Nothing listens on the discard port: a refresh could only fail.
        let source = GrokBotAuthSource::Desktop {
            user_data_dir: Some(dir.clone()),
        };
        let req = request("http://127.0.0.1:9", source);

        let session = cache.resolve(&req).await.unwrap();
        assert_eq!(
            (session.access_token.as_str(), session.machine_id.as_str()),
            (first.as_str(), "machine-1")
        );
        let second = jwt("desk", now_secs() + 7200);
        write(&second);
        assert_eq!(
            cache.resolve(&req).await.unwrap().access_token,
            first,
            "fresh: not read again"
        );

        cache.note_unauthenticated("grok-bot-2", &first);
        assert_eq!(cache.resolve(&req).await.unwrap().access_token, second);

        // An expired token is the app's to renew.
        write(&jwt("desk", now_secs() - 10));
        cache.note_unauthenticated("grok-bot-2", &second);
        let err = cache.resolve(&req).await.unwrap_err();
        assert!(
            matches!(err, GrokBotAuthError::DesktopSessionExpired),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
