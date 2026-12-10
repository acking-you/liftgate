//! Thread-safe per-instance credential cache (`GrokBotAuthCache`) with in-memory `safeStorage`
//! key caching, cancel-safe single-flight OAuth token refresh, `note_unauthenticated` recovery,
//! and automatic `sand-secrets.json` re-reads on desktop-backed instances.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liftgate_http_transport::transport::{DefaultHttpTransport, HttpSseTransport};
use liftgate_types::config::ProxyUrl;
use sha2::{Digest as _, Sha256};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use crate::desktop::{
    DEFAULT_SAFE_STORAGE_TIMEOUT, DesktopGrokBotCredentials, DesktopSafeStorageKey,
    SAND_SECRETS_FILE_NAME, load_platform_safestorage_key, read_desktop_credentials_with_key,
    resolve_desktop_user_data_dir,
};
use crate::error::GrokBotAuthError;
use crate::refresh::{RefreshOptions, refresh_access_token};
use crate::vault::{STORED_GROK_BOT_CREDENTIALS_VERSION, StoredGrokBotCredentials, jwt_claims};

/// Proactive early-refresh window before JWT `exp` (`5 minutes`, matching `Grok Bot.app`).
pub const NEAR_EXPIRY_REFRESH_WINDOW_MS: u64 = 5 * 60 * 1_000;

/// Resolved, ready-to-use authentication session for a single Grok Bot provider instance.
#[derive(Clone, PartialEq, Eq)]
pub struct GrokBotAuthSession {
    /// Cursor Bearer access token.
    pub access_token: String,
    /// Optional positive Cursor team ID (`x-cursor-team-id`).
    pub team_id: Option<i64>,
    /// Persistent UUID machine identifier (`x-cursor-checksum`).
    pub machine_id: String,
    /// Access token expiration timestamp in Unix milliseconds, if encoded in the JWT.
    pub expires_at_ms: Option<u64>,
    /// Account email, if known from `sand-secrets.json` profile or JWT claims.
    pub email: Option<String>,
}

impl fmt::Debug for GrokBotAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrokBotAuthSession")
            .field("access_token", &"[REDACTED]")
            .field("team_id", &self.team_id)
            .field("machine_id", &self.machine_id)
            .field("expires_at_ms", &self.expires_at_ms)
            .field("email", &self.email)
            .finish()
    }
}

/// Credential backing source for a Grok Bot provider instance.
#[derive(Clone, PartialEq, Eq)]
pub enum GrokBotAuthSource {
    /// Local `Grok Bot.app` desktop sign-in (`sand-secrets.json` inside `user_data_dir` or OS default).
    Desktop { user_data_dir: Option<PathBuf> },
    /// Stored credential value from Liftgate's `0600` `credentials.json` vault (JSON bundle or raw JWT).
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

impl GrokBotAuthSource {
    fn fingerprint(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        match self {
            Self::Desktop { user_data_dir } => {
                hasher.update(b"desktop:");
                if let Some(dir) = user_data_dir {
                    hasher.update(dir.to_string_lossy().as_bytes());
                }
            }
            Self::Vault { raw_value } => {
                hasher.update(b"vault:");
                hasher.update(raw_value.trim().as_bytes());
            }
        }
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        for (dst, &src) in out.iter_mut().zip(digest.as_slice()) {
            *dst = src;
        }
        out
    }
}

/// Resolution parameters for [`GrokBotAuthCache::resolve`].
#[derive(Clone, Debug)]
pub struct GrokBotAuthRequest {
    /// Liftgate provider instance identifier (e.g. `"grok-bot"` or `"grok-bot-2"`).
    pub instance_id: String,
    /// Credential source for this instance.
    pub source: GrokBotAuthSource,
    /// Upstream API origin used when `/oauth/token` refresh is needed.
    pub api_url: String,
    /// Optional outbound HTTP proxy.
    pub proxy: Option<ProxyUrl>,
    /// Force bypassing inherited environment proxy variables.
    pub force_direct_proxy: bool,
}

impl GrokBotAuthRequest {
    /// Builds a desktop-backed resolution request (`sand-secrets.json`).
    #[must_use]
    pub fn desktop(
        instance_id: impl Into<String>,
        user_data_dir: Option<PathBuf>,
        api_url: impl Into<String>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            source: GrokBotAuthSource::Desktop { user_data_dir },
            api_url: api_url.into(),
            proxy: None,
            force_direct_proxy: false,
        }
    }

    /// Builds a vault-backed resolution request (`credentials.json` entry).
    #[must_use]
    pub fn vault(
        instance_id: impl Into<String>,
        raw_value: impl Into<String>,
        api_url: impl Into<String>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            source: GrokBotAuthSource::Vault {
                raw_value: raw_value.into(),
            },
            api_url: api_url.into(),
            proxy: None,
            force_direct_proxy: false,
        }
    }
}

#[derive(Clone)]
struct CachedEntry {
    source_fingerprint: [u8; 32],
    session: GrokBotAuthSession,
    refresh_token: Option<String>,
    last_disk_access_token: Option<String>,
    unauthenticated: bool,
    rotated_vault_credentials: Option<StoredGrokBotCredentials>,
}

struct InflightFlight {
    id: u64,
    source_fingerprint: [u8; 32],
    rx: watch::Receiver<Option<Result<GrokBotAuthSession, GrokBotAuthError>>>,
}

struct InstanceSlot {
    generation: u64,
    cached: Option<CachedEntry>,
    inflight: Option<InflightFlight>,
    permit: Arc<Semaphore>,
}

impl Default for InstanceSlot {
    fn default() -> Self {
        Self {
            generation: 0,
            cached: None,
            inflight: None,
            permit: Arc::new(Semaphore::new(1)),
        }
    }
}

#[derive(Default)]
struct CacheState {
    desktop_keys: HashMap<PathBuf, DesktopSafeStorageKey>,
    instances: HashMap<String, InstanceSlot>,
}

type SharedState = Arc<Mutex<CacheState>>;
type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

fn lock_state(state: &SharedState) -> MutexGuard<'_, CacheState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn system_unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[inline]
fn is_near_or_past_expiry(expires_at_ms: Option<u64>, now_ms: u64) -> bool {
    expires_at_ms.is_some_and(|exp| exp <= now_ms.saturating_add(NEAR_EXPIRY_REFRESH_WINDOW_MS))
}

#[inline]
fn is_past_expiry(expires_at_ms: Option<u64>, now_ms: u64) -> bool {
    expires_at_ms.is_some_and(|exp| exp <= now_ms)
}

/// Thread-safe, per-instance Grok Bot authentication resolver and single-flight refresh cache.
pub struct GrokBotAuthCache<T: HttpSseTransport = DefaultHttpTransport> {
    transport: Arc<T>,
    state: SharedState,
    clock: ClockFn,
    safe_storage_timeout: Duration,
    injected_desktop_key: Option<DesktopSafeStorageKey>,
    next_flight_id: AtomicU64,
    tasks: TaskTracker,
    stop: CancellationToken,
    _stop_on_drop: DropGuard,
}

impl Default for GrokBotAuthCache<DefaultHttpTransport> {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GrokBotAuthCache<DefaultHttpTransport> {
    /// Creates a production [`GrokBotAuthCache`] backed by [`DefaultHttpTransport`].
    #[must_use]
    pub fn new(_on_refresh: Option<crate::VaultRefreshHook>) -> Self {
        Self::with_transport(DefaultHttpTransport)
    }
}

impl<T: HttpSseTransport> GrokBotAuthCache<T> {
    /// Creates a [`GrokBotAuthCache`] with a custom [`HttpSseTransport`].
    #[must_use]
    pub fn with_transport(transport: T) -> Self {
        let stop = CancellationToken::new();
        Self {
            transport: Arc::new(transport),
            state: SharedState::default(),
            clock: Arc::new(system_unix_now_ms),
            safe_storage_timeout: DEFAULT_SAFE_STORAGE_TIMEOUT,
            injected_desktop_key: None,
            next_flight_id: AtomicU64::new(1),
            tasks: TaskTracker::new(),
            _stop_on_drop: stop.clone().drop_guard(),
            stop,
        }
    }

    /// Replaces the wall-clock source (`now_ms`) used for JWT expiry comparisons.
    #[must_use]
    pub fn with_clock(mut self, clock: ClockFn) -> Self {
        self.clock = clock;
        self
    }

    /// Pre-seeds an explicit [`DesktopSafeStorageKey`] (used in tests to verify desktop re-reads
    /// and decryption without invoking the host OS keyring).
    #[must_use]
    pub fn with_desktop_safestorage_key(mut self, key: DesktopSafeStorageKey) -> Self {
        self.injected_desktop_key = Some(key);
        self
    }

    /// Marks `rejected_access_token` as unauthenticated (`HTTP 401` / Connect `unauthenticated`)
    /// for `instance_id` so the next [`Self::resolve`] performs a single-flight refresh (and
    /// re-reads `sand-secrets.json` on desktop-backed instances).
    ///
    /// No-op if `instance_id` has already rotated to a different access token.
    pub fn note_unauthenticated(&self, instance_id: &str, rejected_access_token: &str) {
        let mut guard = lock_state(&self.state);
        if let Some(slot) = guard.instances.get_mut(instance_id)
            && let Some(cached) = slot.cached.as_mut()
            && cached.session.access_token == rejected_access_token
        {
            cached.unauthenticated = true;
        }
    }

    /// Evicts cached session state for `instance_id` (e.g. after `lg provider login` or removal).
    pub fn invalidate(&self, instance_id: &str) {
        let mut guard = lock_state(&self.state);
        if let Some(slot) = guard.instances.get_mut(instance_id) {
            slot.cached = None;
            slot.inflight = None;
            slot.generation = slot.generation.wrapping_add(1);
        }
    }

    /// Retains only instances matching `keep`, evicting removed profiles from memory.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        let mut guard = lock_state(&self.state);
        guard.instances.retain(|instance_id, slot| {
            if keep(instance_id) {
                return true;
            }
            slot.cached = None;
            slot.inflight = None;
            slot.generation = slot.generation.wrapping_add(1);
            Arc::strong_count(&slot.permit) > 1
        });
    }

    /// Returns and clears the latest rotated [`StoredGrokBotCredentials`] produced by an OAuth
    /// refresh for `instance_id`, allowing callers to persist rotated tokens to `credentials.json`.
    pub fn take_rotated_vault_credentials(
        &self,
        instance_id: &str,
    ) -> Option<StoredGrokBotCredentials> {
        let mut guard = lock_state(&self.state);
        guard
            .instances
            .get_mut(instance_id)
            .and_then(|slot| slot.cached.as_mut())
            .and_then(|cached| cached.rotated_vault_credentials.take())
    }

    /// Resolves a valid [`GrokBotAuthSession`] for `req`, returning the cached session immediately
    /// when fresh or joining a single-flight desktop decrypt / OAuth refresh task when needed.
    pub async fn resolve(
        &self,
        req: &GrokBotAuthRequest,
    ) -> Result<GrokBotAuthSession, GrokBotAuthError> {
        let fingerprint = req.source.fingerprint();
        let now_ms = (self.clock)();

        let mut rx = {
            let mut guard = lock_state(&self.state);
            let slot = guard.instances.entry(req.instance_id.clone()).or_default();

            if let Some(cached) = slot.cached.as_ref()
                && cached.source_fingerprint == fingerprint
                && !cached.unauthenticated
                && !is_near_or_past_expiry(cached.session.expires_at_ms, now_ms)
            {
                return Ok(cached.session.clone());
            }

            if let Some(flight) = slot.inflight.as_ref()
                && flight.source_fingerprint == fingerprint
            {
                flight.rx.clone()
            } else {
                self.spawn_flight(slot, req.clone(), fingerprint)
            }
        };

        let waited = rx
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|val| (*val).clone());
        waited.unwrap_or(Err(GrokBotAuthError::Stopped))
    }

    fn spawn_flight(
        &self,
        slot: &mut InstanceSlot,
        req: GrokBotAuthRequest,
        fingerprint: [u8; 32],
    ) -> watch::Receiver<Option<Result<GrokBotAuthSession, GrokBotAuthError>>> {
        let flight_id = self.next_flight_id.fetch_add(1, Ordering::Relaxed);
        let generation = slot.generation;
        let (tx, rx) = watch::channel(None);
        slot.inflight = Some(InflightFlight {
            id: flight_id,
            source_fingerprint: fingerprint,
            rx: rx.clone(),
        });

        let permit = Arc::clone(&slot.permit);
        let state = Arc::clone(&self.state);
        let transport = Arc::clone(&self.transport);
        let clock = Arc::clone(&self.clock);
        let safe_storage_timeout = self.safe_storage_timeout;
        let injected_key = self.injected_desktop_key.clone();
        let stop = self.stop.clone();

        let cleanup = FlightCleanup {
            state: Arc::clone(&self.state),
            instance_id: req.instance_id.clone(),
            flight_id,
        };

        self.tasks.spawn(async move {
            let _cleanup = cleanup;
            let acquired = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                p = permit.acquire_owned() => p,
            };
            let Ok(_permit) = acquired else {
                return;
            };

            let work = resolve_under_permit(
                &state,
                &transport,
                &clock,
                safe_storage_timeout,
                injected_key.as_ref(),
                &req,
                fingerprint,
                generation,
            );
            let outcome = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                res = work => res,
            };
            tx.send_replace(Some(outcome));
        });

        rx
    }
}

struct FlightCleanup {
    state: SharedState,
    instance_id: String,
    flight_id: u64,
}

impl Drop for FlightCleanup {
    fn drop(&mut self) {
        let mut guard = lock_state(&self.state);
        if let Some(slot) = guard.instances.get_mut(&self.instance_id)
            && slot
                .inflight
                .as_ref()
                .is_some_and(|f| f.id == self.flight_id)
        {
            slot.inflight = None;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal single-flight task entrypoint passing owned cache handles"
)]
async fn resolve_under_permit<T: HttpSseTransport>(
    state: &SharedState,
    transport: &Arc<T>,
    clock: &ClockFn,
    safe_storage_timeout: Duration,
    injected_key: Option<&DesktopSafeStorageKey>,
    req: &GrokBotAuthRequest,
    fingerprint: [u8; 32],
    generation: u64,
) -> Result<GrokBotAuthSession, GrokBotAuthError> {
    let now_ms = clock();
    let prev_cached = {
        let guard = lock_state(state);
        let Some(slot) = guard
            .instances
            .get(&req.instance_id)
            .filter(|s| s.generation == generation)
        else {
            return Err(GrokBotAuthError::Stopped);
        };
        if let Some(cached) = slot.cached.as_ref()
            && cached.source_fingerprint == fingerprint
            && !cached.unauthenticated
            && !is_near_or_past_expiry(cached.session.expires_at_ms, now_ms)
        {
            return Ok(cached.session.clone());
        }
        slot.cached
            .as_ref()
            .filter(|c| c.source_fingerprint == fingerprint)
            .cloned()
    };

    let refresh_opts = RefreshOptions {
        proxy: req.proxy.clone(),
        force_direct_proxy: req.force_direct_proxy,
        ..RefreshOptions::default()
    };

    let next_entry = match &req.source {
        GrokBotAuthSource::Desktop { user_data_dir } => {
            resolve_desktop_entry(
                state,
                transport.as_ref(),
                clock,
                safe_storage_timeout,
                injected_key,
                user_data_dir.as_deref(),
                &req.api_url,
                &refresh_opts,
                fingerprint,
                prev_cached.as_ref(),
            )
            .await?
        }
        GrokBotAuthSource::Vault { raw_value } => {
            resolve_vault_entry(
                transport.as_ref(),
                clock,
                raw_value,
                &req.api_url,
                &refresh_opts,
                fingerprint,
                prev_cached,
            )
            .await?
        }
    };

    let session = next_entry.session.clone();
    {
        let mut guard = lock_state(state);
        if let Some(slot) = guard
            .instances
            .get_mut(&req.instance_id)
            .filter(|s| s.generation == generation)
        {
            slot.cached = Some(next_entry);
        }
    }
    Ok(session)
}

#[expect(
    clippy::too_many_arguments,
    reason = "desktop single-flight resolution coordinates safeStorage key cache, disk re-read, and OAuth refresh"
)]
async fn resolve_desktop_entry<T: HttpSseTransport>(
    state: &SharedState,
    transport: &T,
    clock: &ClockFn,
    safe_storage_timeout: Duration,
    injected_key: Option<&DesktopSafeStorageKey>,
    override_dir: Option<&Path>,
    api_url: &str,
    refresh_opts: &RefreshOptions,
    fingerprint: [u8; 32],
    prev_cached: Option<&CachedEntry>,
) -> Result<CachedEntry, GrokBotAuthError> {
    let user_data_dir = resolve_desktop_user_data_dir(override_dir).ok_or_else(|| {
        GrokBotAuthError::DesktopSignInNotFound {
            path: PathBuf::from(SAND_SECRETS_FILE_NAME),
        }
    })?;
    let secrets_path = user_data_dir.join(SAND_SECRETS_FILE_NAME);
    if !secrets_path.is_file() {
        return Err(GrokBotAuthError::DesktopSignInNotFound { path: secrets_path });
    }

    let (disk_creds, safe_key) =
        read_desktop_with_cached_key(state, &user_data_dir, safe_storage_timeout, injected_key)
            .await?;

    let now_ms = clock();
    let disk_access_token = disk_creds.access_token.clone();
    let (base_session, base_refresh_token, was_rejected) = match prev_cached {
        Some(prev)
            if prev.last_disk_access_token.as_deref() == Some(disk_access_token.as_str()) =>
        {
            (
                prev.session.clone(),
                prev.refresh_token.clone(),
                prev.unauthenticated,
            )
        }
        _ => {
            let disk_session = desktop_creds_to_session(&disk_creds);
            let rejected = prev_cached.is_some_and(|prev| {
                prev.unauthenticated && prev.session.access_token == disk_session.access_token
            });
            (disk_session, disk_creds.refresh_token, rejected)
        }
    };
    let needs_refresh = was_rejected || is_near_or_past_expiry(base_session.expires_at_ms, now_ms);

    if !needs_refresh {
        return Ok(CachedEntry {
            source_fingerprint: fingerprint,
            session: base_session,
            refresh_token: base_refresh_token,
            last_disk_access_token: Some(disk_access_token),
            unauthenticated: false,
            rotated_vault_credentials: None,
        });
    }

    let must_replace = was_rejected || is_past_expiry(base_session.expires_at_ms, now_ms);
    let Some(raw_rt) = base_refresh_token.as_deref() else {
        if !must_replace {
            return Ok(CachedEntry {
                source_fingerprint: fingerprint,
                session: base_session,
                refresh_token: None,
                last_disk_access_token: Some(disk_access_token),
                unauthenticated: false,
                rotated_vault_credentials: None,
            });
        }
        return Err(GrokBotAuthError::MissingRefreshToken);
    };

    match refresh_access_token(transport, api_url, raw_rt, refresh_opts).await {
        Ok(refreshed) => {
            let email = refreshed.email.or(base_session.email);
            Ok(CachedEntry {
                source_fingerprint: fingerprint,
                session: GrokBotAuthSession {
                    access_token: refreshed.access_token,
                    team_id: base_session.team_id,
                    machine_id: base_session.machine_id,
                    expires_at_ms: refreshed.expires_at_ms,
                    email,
                },
                refresh_token: Some(refreshed.refresh_token),
                last_disk_access_token: Some(disk_access_token),
                unauthenticated: false,
                rotated_vault_credentials: None,
            })
        }
        Err(refresh_err) => {
            // Re-read `sand-secrets.json` once more before failing in case `Grok Bot.app`
            // concurrently renewed the desktop session on disk during the refresh call.
            if let Ok(reread) = read_desktop_credentials_with_key(&user_data_dir, &safe_key) {
                let reread_disk_token = reread.access_token.clone();
                let reread_session = desktop_creds_to_session(&reread);
                let now_after = clock();
                if reread_disk_token != disk_access_token
                    && reread_session.access_token != base_session.access_token
                    && !is_past_expiry(reread_session.expires_at_ms, now_after)
                {
                    return Ok(CachedEntry {
                        source_fingerprint: fingerprint,
                        session: reread_session,
                        refresh_token: reread.refresh_token,
                        last_disk_access_token: Some(reread_disk_token),
                        unauthenticated: false,
                        rotated_vault_credentials: None,
                    });
                }
            }

            if !must_replace {
                return Ok(CachedEntry {
                    source_fingerprint: fingerprint,
                    session: base_session,
                    refresh_token: base_refresh_token,
                    last_disk_access_token: Some(disk_access_token),
                    unauthenticated: false,
                    rotated_vault_credentials: None,
                });
            }
            Err(refresh_err)
        }
    }
}

async fn read_desktop_with_cached_key(
    state: &SharedState,
    user_data_dir: &Path,
    safe_storage_timeout: Duration,
    injected_key: Option<&DesktopSafeStorageKey>,
) -> Result<(DesktopGrokBotCredentials, DesktopSafeStorageKey), GrokBotAuthError> {
    if let Some(test_key) = injected_key {
        let creds = read_desktop_credentials_with_key(user_data_dir, test_key)?;
        return Ok((creds, test_key.clone()));
    }

    let cached_key = {
        let guard = lock_state(state);
        guard.desktop_keys.get(user_data_dir).cloned()
    };

    if let Some(key) = cached_key {
        match read_desktop_credentials_with_key(user_data_dir, &key) {
            Ok(creds) => return Ok((creds, key)),
            Err(GrokBotAuthError::Crypto(_)) => {
                lock_state(state).desktop_keys.remove(user_data_dir);
            }
            Err(other) => return Err(other),
        }
    }

    let fresh_key = load_platform_safestorage_key(user_data_dir, safe_storage_timeout).await?;
    let creds = read_desktop_credentials_with_key(user_data_dir, &fresh_key)?;
    lock_state(state)
        .desktop_keys
        .insert(user_data_dir.to_path_buf(), fresh_key.clone());
    Ok((creds, fresh_key))
}

fn desktop_creds_to_session(creds: &DesktopGrokBotCredentials) -> GrokBotAuthSession {
    let claims = jwt_claims(&creds.access_token);
    let expires_at_ms = claims.as_ref().and_then(|c| c.expires_at_ms);
    let email = creds
        .profile
        .email
        .clone()
        .or_else(|| claims.and_then(|c| c.email));
    GrokBotAuthSession {
        access_token: creds.access_token.clone(),
        team_id: creds.team_id,
        machine_id: creds.machine_id.clone(),
        expires_at_ms,
        email,
    }
}

async fn resolve_vault_entry<T: HttpSseTransport>(
    transport: &T,
    clock: &ClockFn,
    raw_value: &str,
    api_url: &str,
    refresh_opts: &RefreshOptions,
    fingerprint: [u8; 32],
    prev_cached: Option<CachedEntry>,
) -> Result<CachedEntry, GrokBotAuthError> {
    let base_entry = if let Some(prev) = prev_cached {
        prev
    } else {
        let stored = StoredGrokBotCredentials::parse_vault_value(raw_value)?;
        let claims = jwt_claims(&stored.access_token);
        let email = stored
            .email
            .clone()
            .or_else(|| claims.as_ref().and_then(|c| c.email.clone()));
        let expires_at_ms = claims.and_then(|c| c.expires_at_ms);
        CachedEntry {
            source_fingerprint: fingerprint,
            session: GrokBotAuthSession {
                access_token: stored.access_token,
                team_id: stored.team_id,
                machine_id: stored.machine_id,
                expires_at_ms,
                email,
            },
            refresh_token: stored.refresh_token,
            last_disk_access_token: None,
            unauthenticated: false,
            rotated_vault_credentials: None,
        }
    };

    let now_ms = clock();
    let needs_refresh = base_entry.unauthenticated
        || is_near_or_past_expiry(base_entry.session.expires_at_ms, now_ms);
    if !needs_refresh {
        return Ok(base_entry);
    }

    let must_replace =
        base_entry.unauthenticated || is_past_expiry(base_entry.session.expires_at_ms, now_ms);
    let Some(raw_rt) = base_entry.refresh_token.as_deref() else {
        if !must_replace {
            return Ok(CachedEntry {
                unauthenticated: false,
                ..base_entry
            });
        }
        return Err(GrokBotAuthError::MissingRefreshToken);
    };

    match refresh_access_token(transport, api_url, raw_rt, refresh_opts).await {
        Ok(refreshed) => {
            let email = refreshed.email.or(base_entry.session.email);
            let rotated = StoredGrokBotCredentials {
                v: STORED_GROK_BOT_CREDENTIALS_VERSION,
                access_token: refreshed.access_token.clone(),
                refresh_token: Some(refreshed.refresh_token.clone()),
                team_id: base_entry.session.team_id,
                machine_id: base_entry.session.machine_id.clone(),
                email: email.clone(),
            };
            Ok(CachedEntry {
                source_fingerprint: fingerprint,
                session: GrokBotAuthSession {
                    access_token: refreshed.access_token,
                    team_id: base_entry.session.team_id,
                    machine_id: base_entry.session.machine_id,
                    expires_at_ms: refreshed.expires_at_ms,
                    email,
                },
                refresh_token: Some(refreshed.refresh_token),
                last_disk_access_token: None,
                unauthenticated: false,
                rotated_vault_credentials: Some(rotated),
            })
        }
        Err(err) => {
            if !must_replace
                && (err.is_retryable()
                    || matches!(
                        err,
                        GrokBotAuthError::HardwareDpopBound
                            | GrokBotAuthError::UnsupportedDpopKey { .. }
                    ))
            {
                return Ok(CachedEntry {
                    unauthenticated: false,
                    ..base_entry
                });
            }
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use liftgate_http_transport::error::PlatformApiError;
    use liftgate_http_transport::transport::{
        HttpHeadResponse, HttpJsonResponse, HttpRequestSpec, HttpSseStream,
    };

    use super::*;
    use crate::crypto::test_helpers::encrypt_oscrypt_aes128_cbc;
    use crate::crypto::{OSCRYPT_MACOS_ITERATIONS, OSCRYPT_PBKDF2_SALT, pbkdf2_hmac_sha1_array};

    fn make_jwt(sub: &str, email: &str, exp_secs: u64) -> String {
        let h = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#);
        let p = URL_SAFE_NO_PAD
            .encode(format!(r#"{{"sub":"{sub}","email":"{email}","exp":{exp_secs}}}"#).as_bytes());
        format!("{h}.{p}.sig")
    }

    struct CountingRefreshTransport {
        calls: AtomicUsize,
        next_jwt: Mutex<String>,
        delay: Duration,
    }

    impl CountingRefreshTransport {
        fn new(next_jwt: String, delay: Duration) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                next_jwt: Mutex::new(next_jwt),
                delay,
            }
        }
    }

    impl HttpSseTransport for CountingRefreshTransport {
        async fn open_sse(&self, _req: HttpRequestSpec) -> Result<HttpSseStream, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused".to_owned(),
            })
        }

        async fn send_buffered(
            &self,
            _req: HttpRequestSpec,
        ) -> Result<HttpJsonResponse, PlatformApiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let jwt = self.next_jwt.lock().expect("lock").clone();
            Ok(HttpJsonResponse {
                status: 200,
                retry_after_ms: None,
                body: serde_json::json!({
                    "access_token": jwt,
                    "refresh_token": "rt_rotated_after_singleflight",
                })
                .to_string(),
            })
        }

        async fn send_head(
            &self,
            _req: HttpRequestSpec,
        ) -> Result<HttpHeadResponse, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused".to_owned(),
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn single_flight_coalesces_concurrent_vault_refreshes_and_records_rotation() {
        let now_ms = Arc::new(AtomicU64::new(1_000_000_000_000));
        // Expiring in 60 seconds (< 5 min NEAR_EXPIRY_REFRESH_WINDOW_MS) -> triggers refresh
        let expiring_jwt = make_jwt("u1", "vault@example.com", 1_000_000_060);
        let fresh_jwt = make_jwt("u1", "vault@example.com", 1_000_036_000);

        let initial_creds = StoredGrokBotCredentials {
            v: 1,
            access_token: expiring_jwt,
            refresh_token: Some("rt_orig".to_owned()),
            team_id: Some(7),
            machine_id: "m-123".to_owned(),
            email: None,
        };
        let vault_json = initial_creds.to_vault_json().expect("json");

        let clock_ref = Arc::clone(&now_ms);
        let cache = Arc::new(
            GrokBotAuthCache::with_transport(CountingRefreshTransport::new(
                fresh_jwt.clone(),
                Duration::from_millis(50),
            ))
            .with_clock(Arc::new(move || clock_ref.load(Ordering::SeqCst))),
        );

        let req = GrokBotAuthRequest::vault("grok-bot-2", vault_json, "https://api2.cursor.sh");

        let mut join_set = tokio::task::JoinSet::new();
        for _ in 0..12 {
            let c = Arc::clone(&cache);
            let r = req.clone();
            join_set.spawn(async move { c.resolve(&r).await });
        }

        while let Some(res) = join_set.join_next().await {
            let session = res.expect("join").expect("resolve");
            assert_eq!(session.access_token, fresh_jwt);
            assert_eq!(session.team_id, Some(7));
            assert_eq!(session.machine_id, "m-123");
            assert_eq!(session.email.as_deref(), Some("vault@example.com"));
        }

        // All 12 concurrent callers shared a single POST /oauth/token call!
        assert_eq!(cache.transport.calls.load(Ordering::SeqCst), 1);

        // Subsequent resolve hits in-memory cache with 0 network calls.
        let cached_session = cache.resolve(&req).await.expect("cached");
        assert_eq!(cached_session.access_token, fresh_jwt);
        assert_eq!(cache.transport.calls.load(Ordering::SeqCst), 1);

        // Rotated vault credentials can be retrieved for persistence.
        let rotated = cache
            .take_rotated_vault_credentials("grok-bot-2")
            .expect("rotated present");
        assert_eq!(rotated.access_token, fresh_jwt);
        assert_eq!(
            rotated.refresh_token.as_deref(),
            Some("rt_rotated_after_singleflight")
        );

        // `note_unauthenticated` with an older token is ignored; matching token triggers refresh.
        cache.note_unauthenticated("grok-bot-2", "stale-other-token");
        let _ = cache.resolve(&req).await.expect("still cached");
        assert_eq!(cache.transport.calls.load(Ordering::SeqCst), 1);

        let third_jwt = make_jwt("u1", "vault@example.com", 1_000_072_000);
        *cache.transport.next_jwt.lock().expect("lock") = third_jwt.clone();
        cache.note_unauthenticated("grok-bot-2", &fresh_jwt);
        let refreshed_again = cache.resolve(&req).await.expect("re-refreshed");
        assert_eq!(refreshed_again.access_token, third_jwt);
        assert_eq!(cache.transport.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn desktop_instance_rereads_sand_secrets_on_unauthenticated_and_handles_hw_dpop() {
        let dir =
            std::env::temp_dir().join(format!("lg-grok-bot-mgr-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("mkdir");

        let key_bytes = pbkdf2_hmac_sha1_array::<16>(
            b"desktop-key",
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_MACOS_ITERATIONS,
        )
        .expect("key");
        let enc = |pt: &str| -> String {
            STANDARD.encode(encrypt_oscrypt_aes128_cbc(
                b"v10",
                &key_bytes,
                pt.as_bytes(),
            ))
        };
        let hw_dpop = format!(
            "dpop:v1:{}",
            URL_SAFE_NO_PAD.encode(
                br#"{"refreshToken":"rt_hw","dpopKey":{"kind":"hardware-p256","provider":"se","keyId":"k1"}}"#
            )
        );

        let now_ms = Arc::new(AtomicU64::new(1_500_000_000_000));
        let jwt_v1 = make_jwt("sub-1", "desk@example.com", 1_500_010_000);
        let write_secrets = |jwt: &str| {
            std::fs::write(
                dir.join(SAND_SECRETS_FILE_NAME),
                serde_json::json!({
                    "version": 1,
                    "cursor-access-token": enc(jwt),
                    "cursor-refresh-token": enc(&hw_dpop),
                    "cursor-machine-id": enc("desk-machine-uuid"),
                })
                .to_string(),
            )
            .expect("write sand-secrets");
        };
        write_secrets(&jwt_v1);

        let clock_ref = Arc::clone(&now_ms);
        let cache = GrokBotAuthCache::with_transport(CountingRefreshTransport::new(
            make_jwt("sub-1", "desk@example.com", 1_600_000_000),
            Duration::ZERO,
        ))
        .with_clock(Arc::new(move || clock_ref.load(Ordering::SeqCst)))
        .with_desktop_safestorage_key(DesktopSafeStorageKey::MacOsAes128(key_bytes));

        let req =
            GrokBotAuthRequest::desktop("grok-bot", Some(dir.clone()), "https://api2.cursor.sh");

        let s1 = cache.resolve(&req).await.expect("initial desktop resolve");
        assert_eq!(s1.access_token, jwt_v1);
        assert_eq!(s1.machine_id, "desk-machine-uuid");

        // Simulate Grok Bot.app silently renewing sand-secrets.json on disk!
        let jwt_v2 = make_jwt("sub-1", "desk@example.com", 1_500_090_000);
        write_secrets(&jwt_v2);

        // After 401 on jwt_v1, cache re-reads sand-secrets.json and picks up jwt_v2 without failing on hw-DPoP!
        cache.note_unauthenticated("grok-bot", &jwt_v1);
        let s2 = cache
            .resolve(&req)
            .await
            .expect("rescued from updated sand-secrets.json");
        assert_eq!(s2.access_token, jwt_v2);
        assert_eq!(cache.transport.calls.load(Ordering::SeqCst), 0);

        // If jwt_v2 itself expires and sand-secrets.json was NOT renewed on disk, returns HardwareDpopBound.
        now_ms.store(1_500_100_000_000, Ordering::SeqCst);
        let err = cache
            .resolve(&req)
            .await
            .expect_err("expired hw-dpop without desktop renewal");
        assert!(matches!(err, GrokBotAuthError::HardwareDpopBound));

        let _ = std::fs::remove_dir_all(dir);
    }

    struct SequencedDesktopRefreshTransport {
        seen_refresh_tokens: Mutex<Vec<String>>,
        issued_pairs: Mutex<std::collections::VecDeque<(String, String)>>,
    }

    impl SequencedDesktopRefreshTransport {
        fn new(pairs: Vec<(String, String)>) -> Self {
            Self {
                seen_refresh_tokens: Mutex::new(Vec::new()),
                issued_pairs: Mutex::new(pairs.into()),
            }
        }
    }

    impl HttpSseTransport for SequencedDesktopRefreshTransport {
        async fn open_sse(&self, _req: HttpRequestSpec) -> Result<HttpSseStream, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused".to_owned(),
            })
        }

        async fn send_buffered(
            &self,
            req: HttpRequestSpec,
        ) -> Result<HttpJsonResponse, PlatformApiError> {
            let body: serde_json::Value =
                serde_json::from_slice(req.body.as_deref().expect("body")).expect("json");
            let rt = body["refresh_token"].as_str().expect("rt").to_owned();
            self.seen_refresh_tokens.lock().expect("lock").push(rt);

            let (next_at, next_rt) = self
                .issued_pairs
                .lock()
                .expect("lock")
                .pop_front()
                .expect("queued pair");
            Ok(HttpJsonResponse {
                status: 200,
                retry_after_ms: None,
                body: serde_json::json!({
                    "access_token": next_at,
                    "refresh_token": next_rt,
                })
                .to_string(),
            })
        }

        async fn send_head(
            &self,
            _req: HttpRequestSpec,
        ) -> Result<HttpHeadResponse, PlatformApiError> {
            Err(PlatformApiError::Protocol {
                message: "unused".to_owned(),
            })
        }
    }

    #[tokio::test]
    async fn desktop_instance_supports_consecutive_in_memory_refreshes_without_disk_change() {
        let dir = std::env::temp_dir().join(format!(
            "lg-grok-bot-desk-seq-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");

        let key_bytes = pbkdf2_hmac_sha1_array::<16>(
            b"desktop-seq-key",
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_MACOS_ITERATIONS,
        )
        .expect("key");
        let enc = |pt: &str| -> String {
            STANDARD.encode(encrypt_oscrypt_aes128_cbc(
                b"v10",
                &key_bytes,
                pt.as_bytes(),
            ))
        };

        let now_ms = Arc::new(AtomicU64::new(1_500_000_000_000));
        // Disk token has far-future JWT `exp` (+50_000s), and sand-secrets.json will NEVER change on disk.
        let t_disk = make_jwt("sub-seq", "seq@example.com", 1_500_050_000);
        let t_mem_1 = make_jwt("sub-seq", "seq@example.com", 1_500_010_000);
        let t_mem_2 = make_jwt("sub-seq", "seq@example.com", 1_500_020_000);
        let t_mem_3 = make_jwt("sub-seq", "seq@example.com", 1_500_080_000);

        std::fs::write(
            dir.join(SAND_SECRETS_FILE_NAME),
            serde_json::json!({
                "version": 1,
                "cursor-access-token": enc(&t_disk),
                "cursor-refresh-token": enc("rt_1"),
                "cursor-machine-id": enc("seq-machine-uuid"),
            })
            .to_string(),
        )
        .expect("write sand-secrets");

        let clock_ref = Arc::clone(&now_ms);
        let cache = GrokBotAuthCache::with_transport(SequencedDesktopRefreshTransport::new(vec![
            (t_mem_1.clone(), "rt_2".to_owned()),
            (t_mem_2.clone(), "rt_3".to_owned()),
            (t_mem_3.clone(), "rt_4".to_owned()),
        ]))
        .with_clock(Arc::new(move || clock_ref.load(Ordering::SeqCst)))
        .with_desktop_safestorage_key(DesktopSafeStorageKey::MacOsAes128(key_bytes));

        let req =
            GrokBotAuthRequest::desktop("grok-bot", Some(dir.clone()), "https://api2.cursor.sh");

        // Initial resolve loads T_disk from sand-secrets.json.
        let s0 = cache.resolve(&req).await.expect("initial");
        assert_eq!(s0.access_token, t_disk);

        // Refresh #1: T_disk is rejected -> refreshes using rt_1 -> (T_mem_1, rt_2).
        cache.note_unauthenticated("grok-bot", &t_disk);
        let s1 = cache.resolve(&req).await.expect("refresh 1");
        assert_eq!(s1.access_token, t_mem_1);

        // Refresh #2: T_mem_1 is rejected while sand-secrets.json still holds (T_disk, rt_1) ->
        // must NOT revert to T_disk or rt_1; must refresh using rt_2 -> (T_mem_2, rt_3).
        cache.note_unauthenticated("grok-bot", &t_mem_1);
        let s2 = cache.resolve(&req).await.expect("refresh 2");
        assert_eq!(s2.access_token, t_mem_2);

        // Refresh #3: T_mem_2 expires while T_disk's `exp` (1_500_050_000) is still in the future ->
        // must NOT revert to T_disk; must refresh using rt_3 -> (T_mem_3, rt_4).
        now_ms.store(1_500_021_000_000, Ordering::SeqCst);
        let s3 = cache.resolve(&req).await.expect("refresh 3");
        assert_eq!(s3.access_token, t_mem_3);

        assert_eq!(
            *cache.transport.seen_refresh_tokens.lock().expect("lock"),
            vec!["rt_1".to_owned(), "rt_2".to_owned(), "rt_3".to_owned()]
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
