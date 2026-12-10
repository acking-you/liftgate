//! `providers.json` + `credentials.json` registry, request routing and session pinning.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use liftgate_proxy_registry::{ProxyEntryView, ProxyRegistryConfig, ProxyUpsertInput};
use liftgate_types::acp::AvailableModel;
use liftgate_types::canonical::{
    CanonicalMessage, CanonicalPart, CanonicalRole, NormalizedTurnRequest,
};
use liftgate_types::config::{ModelId, ProxyId, ProxyUrl};
use liftgate_types::provider::{
    ApiKeySource, OptimizationMode, OptimizationPolicy, ProviderCapabilities, ProviderDriverKind,
    ProviderId, ProviderModelEntry, ProviderProfileConfig, ProviderRegistryConfig,
    ProviderRouteSource,
};
use liftgate_types::telemetry::{ProviderReadiness, ProviderTelemetrySummary};
use serde::{Deserialize, Serialize};

use crate::continuation::{
    AnthropicThinkingCache, ResponseContinuationStore, StoredResponseContinuation,
    ThoughtSignatureCache, collect_signatures_for, is_self_contained_continuation,
    restore_thinking_into,
};
use crate::conversation::{ConversationTracker, ConversationTurn};
use crate::error::ProviderRegistryError;
use crate::files;
use crate::persist::{
    FileChange, PersistError, json_bytes, parse_json_strict, read_bytes_strict, read_json_strict,
    save_all, write_json_private,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct StoredCredentialsFile {
    #[serde(default)]
    keys: BTreeMap<String, String>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

/// What an instance signs in with, to tell which instances share an account. Keys are compared
/// through a per-process hash and never leave the registry.
#[derive(PartialEq, Eq, Hash)]
enum SignIn {
    /// A local CLI's own login: its state directory, or `None` for the CLI's default state.
    Login(ProviderDriverKind, Option<PathBuf>),
    Env(String),
    Key(u64),
}

/// How [`ProviderRegistry::write_profile`] treats an ID in use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    /// Inserts or replaces.
    Upsert,
    /// Only a free ID that adopts no retained login directory.
    Create,
    /// Only a free ID; the login directory its own sign-in just filled is adopted.
    CreateSignedIn,
}

#[derive(Debug, Clone)]
struct RegistryInner {
    config: ProviderRegistryConfig,
    credentials: StoredCredentialsFile,
    proxies: ProxyRegistryConfig,
    providers_path: Option<PathBuf>,
    credentials_path: Option<PathBuf>,
    proxies_path: Option<PathBuf>,
    /// Process-scoped `--agy-proxy` / `AGY_PROXY` startup override (`Some(None)` = forced direct).
    runtime_proxy_override: Option<Option<ProxyUrl>>,
}

impl RegistryInner {
    fn reserved_dirs(&self) -> std::collections::HashSet<PathBuf> {
        self.config
            .providers
            .iter()
            .flat_map(|p| {
                self.resolved_data_dir(p).into_iter().chain(
                    liftgate_provider_instances::absolute_agy_state_dirs(p).map(clean_lexical_path),
                )
            })
            .collect()
    }

    fn state_dir_occupied(
        path: PathBuf,
        reserved: &std::collections::HashSet<PathBuf>,
    ) -> Result<bool, ProviderRegistryError> {
        if reserved.contains(&path) {
            return Ok(true);
        }
        match std::fs::symlink_metadata(&path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(ProviderRegistryError::ReadStateFile { path, source }),
        }
    }

    /// The first of `candidates` that names no profile, vault entry or retained state directory.
    fn free_id(
        &self,
        candidates: impl Iterator<Item = String>,
    ) -> Result<ProviderId, ProviderRegistryError> {
        let root = self.state_root();
        let taken: std::collections::HashSet<_> = self
            .config
            .providers
            .iter()
            .map(|p| p.id.as_str())
            .chain(self.credentials.keys.keys().map(String::as_str))
            .collect();
        let reserved = self.reserved_dirs();
        for raw in candidates {
            let Ok(id) = ProviderId::try_new(raw) else {
                break;
            };
            if taken.contains(id.as_str()) {
                continue;
            }
            if let Some(root) = &root
                && Self::state_dir_occupied(provider_instance_dir(root, &id), &reserved)?
            {
                continue;
            }
            return Ok(id);
        }
        Err(ProviderRegistryError::InstanceLimit)
    }

    fn fresh_instance_id(
        &self,
        driver: ProviderDriverKind,
    ) -> Result<ProviderId, ProviderRegistryError> {
        let prefix = driver.default_instance_id_prefix();
        self.free_id((2..=65_535).map(|n| format!("{prefix}-{n}")))
    }

    /// `<source>-fork`, then `<source>-fork-2` and so on; a driver ID when `source`'s is too long.
    fn fresh_fork_id(
        &self,
        source: &ProviderProfileConfig,
    ) -> Result<ProviderId, ProviderRegistryError> {
        let base = format!("{}-fork", source.id);
        let numbered = (2..=65_535).map(|n| format!("{base}-{n}"));
        match self.free_id(std::iter::once(base.clone()).chain(numbered)) {
            Err(ProviderRegistryError::InstanceLimit) => self.fresh_instance_id(source.driver),
            found => found,
        }
    }

    /// Whether `profile` may be created: no profile or vault entry has its ID, and it would not
    /// adopt a removed instance's retained login directory.
    /// Whether a profile or vault entry has `id`.
    fn id_taken(&self, id: &ProviderId) -> bool {
        self.config.get(id).is_some() || self.credentials.keys.contains_key(id.as_str())
    }

    fn can_create(&self, profile: &ProviderProfileConfig) -> Result<bool, ProviderRegistryError> {
        if self.id_taken(&profile.id) {
            return Ok(false);
        }
        match self.resolved_data_dir(profile) {
            Some(dir)
                if profile.uses_default_isolated_dir() && profile.explicit_data_dir().is_none() =>
            {
                Ok(!Self::state_dir_occupied(dir, &self.reserved_dirs())?)
            }
            _ => Ok(true),
        }
    }

    /// The account `p` signs in to, its state resolved to `data_dir`.
    fn sign_in(&self, p: &ProviderProfileConfig, data_dir: Option<&Path>) -> Option<SignIn> {
        match &p.auth {
            ApiKeySource::Env { var } => {
                let var = var.trim();
                (!var.is_empty()).then(|| SignIn::Env(var.to_owned()))
            }
            ApiKeySource::Stored => self
                .credentials
                .keys
                .get(p.id.as_str())
                .map(|key| SignIn::Key(PROCESS_HASH_KEY.hash_one(key))),
            ApiKeySource::None if p.driver.uses_isolated_state_dir() => {
                if p.driver == ProviderDriverKind::AgyAcp
                    && liftgate_provider_instances::has_agy_state_dir_arg(p)
                {
                    // A relative `--gemini-dir` depends on the child's working directory.
                    liftgate_provider_instances::absolute_agy_state_dirs(p)
                        .next()
                        .map(|dir| SignIn::Login(p.driver, Some(clean_lexical_path(dir))))
                } else {
                    Some(SignIn::Login(p.driver, data_dir.map(Path::to_path_buf)))
                }
            }
            ApiKeySource::None => None,
        }
    }

    /// What a request for instance `id` resolves to; `optimization` is the policy routing settled
    /// on (the request's, the session's or a node's), else the profile's, else the global one.
    fn resolved(
        &self,
        id: &ProviderId,
        source: ProviderRouteSource,
        optimization: Option<OptimizationPolicy>,
        model_override: Option<ModelId>,
    ) -> Result<ResolvedProvider, ProviderRegistryError> {
        let profile = self
            .config
            .get(id)
            .cloned()
            .ok_or_else(|| unknown_provider(id))?;
        if !profile.enabled {
            return Err(ProviderRegistryError::ProviderDisabled {
                provider_id: profile.id.as_str().to_owned(),
            });
        }
        let optimization = optimization
            .or_else(|| profile.optimization.clone())
            .unwrap_or_else(|| self.config.optimization.clone());
        Ok(ResolvedProvider {
            capabilities: profile.capabilities(),
            api_key: resolve_api_key(&profile.id, &profile.auth, &self.credentials.keys),
            effective_proxy: self.effective_proxy(&profile),
            profile,
            route: source,
            optimization,
            model_override,
        })
    }

    fn readiness(&self, profile: &ProviderProfileConfig) -> ProviderReadiness {
        ProviderReadiness::derive(profile.enabled, self.auth_configured(profile))
    }

    fn auth_configured(&self, profile: &ProviderProfileConfig) -> bool {
        match &profile.auth {
            ApiKeySource::None => true,
            ApiKeySource::Env { .. } | ApiKeySource::Stored => {
                resolve_api_key(&profile.id, &profile.auth, &self.credentials.keys).is_some()
            }
        }
    }

    fn effective_proxy(&self, profile: &ProviderProfileConfig) -> Option<ProxyUrl> {
        if profile.force_direct_proxy {
            None
        } else if let Some(ref pid) = profile.proxy_id {
            self.proxies
                .get(pid)
                .map(|entry| entry.url.clone())
                .or_else(|| self.effective_default_proxy())
        } else {
            profile
                .proxy
                .clone()
                .or_else(|| self.effective_default_proxy())
        }
    }

    fn effective_default_proxy(&self) -> Option<ProxyUrl> {
        match &self.runtime_proxy_override {
            Some(ov) => ov.clone(),
            None => self.proxies.default_url(),
        }
    }

    /// The files a commit that turned `before` into `self` replaces, in an order that keeps them
    /// consistent with each other after each one: the vault first; then, when the commit stops
    /// saving a proxy, `providers.json` before `proxies.json`, so no profile is left naming a
    /// proxy that is gone; otherwise `proxies.json` first, so a proxy is saved before a profile
    /// names it.
    fn changes_since(
        &self,
        before: &Self,
        on_disk: OnDisk,
    ) -> Result<Vec<FileChange>, PersistError> {
        let OnDisk {
            providers,
            credentials,
            proxies,
        } = on_disk;
        let credentials = file_change(
            self.credentials_path.as_deref(),
            &before.credentials,
            &self.credentials,
            credentials,
        )?;
        let providers = file_change(
            self.providers_path.as_deref(),
            &before.config,
            &self.config,
            providers,
        )?;
        let proxies = file_change(
            self.proxies_path.as_deref(),
            &before.proxies,
            &self.proxies,
            proxies,
        )?;
        let drops_proxy = before
            .proxies
            .proxies
            .iter()
            .any(|entry| self.proxies.get(&entry.id).is_none());
        let (first, second) = if drops_proxy {
            (providers, proxies)
        } else {
            (proxies, providers)
        };
        Ok([credentials, first, second].into_iter().flatten().collect())
    }

    fn state_root(&self) -> Option<PathBuf> {
        self.providers_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
    }

    fn normalize_explicit_data_dir(&self, explicit: &Path) -> PathBuf {
        if explicit.is_absolute() {
            return clean_lexical_path(explicit);
        }
        if let Some(root) = self.state_root() {
            return resolve_data_dir_against(&root, explicit);
        }
        std::env::current_dir()
            .map(|cwd| resolve_data_dir_against(&cwd, explicit))
            .unwrap_or_else(|_| clean_lexical_path(explicit))
    }

    fn resolved_data_dir(&self, profile: &ProviderProfileConfig) -> Option<PathBuf> {
        if let Some(explicit) = profile.explicit_data_dir() {
            return Some(self.normalize_explicit_data_dir(explicit));
        }
        if profile.uses_default_isolated_dir() {
            return self
                .state_root()
                .map(|root| provider_instance_dir(&root, &profile.id));
        }
        None
    }
}

/// Provider profile, capabilities, effective optimization policy and runtime secret resolved
/// for one request.
#[derive(Clone, Debug)]
pub struct ResolvedProvider {
    pub profile: ProviderProfileConfig,
    /// The routing rule that chose `profile`.
    pub route: ProviderRouteSource,
    pub capabilities: ProviderCapabilities,
    pub optimization: OptimizationPolicy,
    pub api_key: Option<String>,
    pub effective_proxy: Option<ProxyUrl>,
    /// The model to send instead of the requested one (a graph leaf's mapping).
    pub model_override: Option<ModelId>,
}

/// Process-local cache scope for signed history from one provider account and model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SignatureScope(pub(crate) u64);

impl ResolvedProvider {
    #[must_use]
    pub fn signature_scope(&self, model: &ModelId) -> SignatureScope {
        SignatureScope(PROCESS_HASH_KEY.hash_one((
            &self.profile.id,
            self.profile.driver,
            self.profile.effective_endpoint(),
            &self.api_key,
            model,
        )))
    }
}

/// Redacted registry view served by `/api/telemetry/providers` and `lg provider list`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderSnapshot {
    pub active_provider: String,
    pub optimization_mode: OptimizationMode,
    pub optimization_policy: OptimizationPolicy,
    pub providers: Vec<ProviderTelemetrySummary>,
}

/// One named proxy entry paired with the provider instances currently using or inheriting it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyUsageView {
    #[serde(flatten)]
    pub entry: ProxyEntryView,
    /// Provider instances explicitly bound to this `proxy_id`.
    #[serde(default)]
    pub bound_providers: Vec<String>,
    /// Provider instances currently inheriting this proxy because it is the active default.
    #[serde(default)]
    pub inherited_providers: Vec<String>,
}

/// Redacted multi-proxy snapshot served by `GET /api/proxies`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyOverview {
    pub default_proxy_id: Option<String>,
    pub default_proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_override: Option<String>,
    pub proxies: Vec<ProxyUsageView>,
}

/// Per-instance outbound proxy assignment applied by [`ProviderRegistry::set_provider_proxy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstanceProxyAssignment {
    /// Inherit the gateway's default proxy (or connect directly when no default proxy is set).
    Default,
    /// Connect directly without a proxy, even when a default proxy is configured.
    Direct,
    /// Route through a named entry in `proxies.json`.
    Named(ProxyId),
    /// Route through an inline custom proxy URL.
    Custom(ProxyUrl),
}

/// What removing an instance did with the directory it kept its sign-in in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemovedStateDir {
    /// Deleted: the instance's own directory, `<state root>/providers/<id>`.
    Deleted(PathBuf),
    /// Kept, as asked: the instance's own directory.
    Kept(PathBuf),
    /// Kept: another instance signs in with this directory, or with one inside or around it.
    Shared { dir: PathBuf, by: ProviderId },
    /// Kept: a directory of the person's choosing, another instance's, or a symlink, rather than
    /// the instance's own.
    Custom(PathBuf),
}

impl RemovedStateDir {
    /// The directory in question.
    #[must_use]
    pub fn dir(&self) -> &Path {
        match self {
            Self::Deleted(dir) | Self::Kept(dir) | Self::Custom(dir) | Self::Shared { dir, .. } => {
                dir
            }
        }
    }
}

/// `path` with symlinks resolved in its longest existing ancestor, so a directory that does not
/// exist yet still compares with one that does.
fn canonical_path(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut base = path;
    loop {
        if let Ok(real) = dunce::canonicalize(base) {
            return tail
                .iter()
                .rev()
                .fold(real, |acc: PathBuf, part| acc.join(part));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_owned());
                base = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Thread-safe provider registry with owner-only credential vault and cross-turn state stores.
pub struct ProviderRegistry {
    inner: RwLock<RegistryInner>,
    /// Orders snapshot persistence and reload across writers without blocking read-only routing.
    file_mutation: Mutex<()>,
    /// Model lists discovered live from HTTP providers' model endpoints (not persisted).
    discovered: RwLock<HashMap<ProviderId, Vec<ProviderModelEntry>>>,
    continuations: Mutex<ResponseContinuationStore>,
    conversations: Mutex<ConversationTracker>,
    thought_signatures: Mutex<ThoughtSignatureCache>,
    anthropic_thinking: Mutex<AnthropicThinkingCache>,
}

impl std::fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderRegistry").finish_non_exhaustive()
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::in_memory(ProviderRegistryConfig::default(), None)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ProviderRegistry {
    /// Builds a registry that never touches disk (tests and embedded use).
    #[must_use]
    pub fn in_memory(config: ProviderRegistryConfig, default_proxy: Option<ProxyUrl>) -> Self {
        Self {
            file_mutation: Mutex::default(),
            inner: RwLock::new(RegistryInner {
                config: config.normalized(),
                credentials: StoredCredentialsFile::default(),
                proxies: ProxyRegistryConfig::from_legacy_default(default_proxy),
                providers_path: None,
                credentials_path: None,
                proxies_path: None,
                runtime_proxy_override: None,
            }),
            discovered: RwLock::new(HashMap::new()),
            continuations: Mutex::new(ResponseContinuationStore::default()),
            conversations: Mutex::new(ConversationTracker::default()),
            thought_signatures: Mutex::new(ThoughtSignatureCache::default()),
            anthropic_thinking: Mutex::new(AnthropicThinkingCache::default()),
        }
    }

    /// Loads `providers.json` and `credentials.json` from `state_dir` (built-in defaults when
    /// absent). A present but unparsable file is an error, never silently replaced.
    pub fn load_from_dir(
        state_dir: &Path,
        fallback_agy_model: &ModelId,
        default_proxy: Option<ProxyUrl>,
    ) -> Result<Self, ProviderRegistryError> {
        Self::load_from_dir_with_override(state_dir, fallback_agy_model, default_proxy, None)
    }

    /// Like [`Self::load_from_dir`], with an optional process-scoped `--agy-proxy` / `AGY_PROXY`
    /// override (`Some(Some(url))` or `Some(None)` for `--agy-proxy off`) layered over `proxies.json`.
    pub fn load_from_dir_with_override(
        state_dir: &Path,
        fallback_agy_model: &ModelId,
        legacy_default_proxy: Option<ProxyUrl>,
        runtime_proxy_override: Option<Option<ProxyUrl>>,
    ) -> Result<Self, ProviderRegistryError> {
        let state_dir_buf = if state_dir.is_absolute() {
            clean_lexical_path(state_dir)
        } else {
            std::env::current_dir()
                .map(|cwd| resolve_data_dir_against(&cwd, state_dir))
                .unwrap_or_else(|_| clean_lexical_path(state_dir))
        };
        let state_dir = state_dir_buf.as_path();
        let providers_path = state_dir.join(files::PROVIDERS);
        let credentials_path = state_dir.join(files::CREDENTIALS);
        let proxies_path = state_dir.join(files::PROXIES);
        let config = match read_json_strict::<ProviderRegistryConfig>(&providers_path)? {
            Some(cfg) => cfg.normalized(),
            None => {
                let mut cfg = ProviderRegistryConfig::default();
                if let Some(agy) = cfg.get_mut(&ProviderId::agy()) {
                    agy.default_model = fallback_agy_model.clone();
                }
                cfg
            }
        };
        let credentials =
            read_json_strict::<StoredCredentialsFile>(&credentials_path)?.unwrap_or_default();
        let proxies = read_json_strict::<ProxyRegistryConfig>(&proxies_path)?.map_or_else(
            || ProxyRegistryConfig::from_legacy_default(legacy_default_proxy),
            ProxyRegistryConfig::normalized,
        );
        Ok(Self {
            file_mutation: Mutex::default(),
            inner: RwLock::new(RegistryInner {
                config,
                credentials,
                proxies,
                providers_path: Some(providers_path),
                credentials_path: Some(credentials_path),
                proxies_path: Some(proxies_path),
                runtime_proxy_override,
            }),
            discovered: RwLock::new(HashMap::new()),
            continuations: Mutex::new(ResponseContinuationStore::load_from_path(
                state_dir.join(files::CONTINUATIONS),
            )),
            conversations: Mutex::new(ConversationTracker::default()),
            thought_signatures: Mutex::new(ThoughtSignatureCache::default()),
            anthropic_thinking: Mutex::new(AnthropicThinkingCache::default()),
        })
    }

    fn read_guard(&self) -> RwLockReadGuard<'_, RegistryInner> {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_guard(&self) -> RwLockWriteGuard<'_, RegistryInner> {
        self.inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Serializes writers of `providers.json` / `credentials.json` (and reloads)
    /// without blocking readers of the in-memory state.
    fn lock_files(&self) -> std::sync::MutexGuard<'_, ()> {
        self.file_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Applies `change` to the newest on-disk state while holding the file lock, writes what
    /// changed as one save and only then publishes it. An edit another process saved since the
    /// last load is kept, a failed save leaves both the files and the running registry
    /// unchanged, and a state file that no longer parses is reported instead of being
    /// overwritten.
    fn commit<T>(
        &self,
        change: impl FnOnce(&mut RegistryInner) -> Result<T, ProviderRegistryError>,
    ) -> Result<T, ProviderRegistryError> {
        let _files = self.lock_files();
        let mut next = self.read_guard().clone();
        let on_disk = OnDisk::read(&next)?;
        if let (Some(path), Some(raw)) = (&next.providers_path, &on_disk.providers) {
            next.config = parse_json_strict::<ProviderRegistryConfig>(path, raw)?.normalized();
        }
        if let Some(path) = &next.credentials_path {
            // As on reload: a deleted vault holds no keys.
            next.credentials = on_disk
                .credentials
                .as_deref()
                .map(|raw| parse_json_strict::<StoredCredentialsFile>(path, raw))
                .transpose()?
                .unwrap_or_default();
        }
        if let (Some(path), Some(raw)) = (&next.proxies_path, &on_disk.proxies) {
            next.proxies = parse_json_strict::<ProxyRegistryConfig>(path, raw)?.normalized();
        }
        let before = next.clone();
        let out = change(&mut next)?;
        save_all(&next.changes_since(&before, on_disk)?)?;
        *self.write_guard() = next;
        Ok(out)
    }

    /// Re-reads `providers.json` / `credentials.json` after an out-of-process edit
    /// (`lg provider`). Returns `Ok(false)` for in-memory registries; on a corrupt file the current
    /// state is kept.
    pub fn reload_from_disk(&self) -> Result<bool, ProviderRegistryError> {
        let _files = self.lock_files();
        let (prov_path, cred_path, prox_path) = {
            let guard = self.read_guard();
            let Some(prov_path) = guard.providers_path.clone() else {
                return Ok(false);
            };
            (
                prov_path,
                guard.credentials_path.clone(),
                guard.proxies_path.clone(),
            )
        };
        let config = read_json_strict::<ProviderRegistryConfig>(&prov_path)?;
        let credentials = match cred_path {
            Some(ref path) => read_json_strict::<StoredCredentialsFile>(path)?,
            None => None,
        };
        let proxies = match prox_path {
            Some(ref path) => read_json_strict::<ProxyRegistryConfig>(path)?,
            None => None,
        };
        let mut guard = self.write_guard();
        if let Some(cfg) = config {
            guard.config = cfg.normalized();
        }
        guard.credentials = credentials.unwrap_or_default();
        if let Some(px) = proxies {
            guard.proxies = px.normalized();
        }
        Ok(true)
    }

    /// Whether `providers.json` holds profile `id` now: another process may have saved it since
    /// this registry last read it. `None` when that cannot be told (an in-memory registry, or a
    /// file that does not parse).
    #[must_use]
    pub fn saved_on_disk(&self, id: &ProviderId) -> Option<bool> {
        let _files = self.lock_files();
        let path = self.read_guard().providers_path.clone()?;
        let config = read_json_strict::<ProviderRegistryConfig>(&path).ok()?;
        Some(config.is_some_and(|config| config.get(id).is_some()))
    }

    #[must_use]
    pub fn config_snapshot(&self) -> ProviderRegistryConfig {
        self.read_guard().config.clone()
    }

    #[must_use]
    pub fn state_root(&self) -> Option<PathBuf> {
        self.read_guard().state_root()
    }

    #[must_use]
    pub fn resolved_data_dir(&self, profile: &ProviderProfileConfig) -> Option<PathBuf> {
        self.read_guard().resolved_data_dir(profile)
    }

    #[must_use]
    pub fn effective_proxy_for(&self, profile: &ProviderProfileConfig) -> Option<ProxyUrl> {
        self.read_guard().effective_proxy(profile)
    }

    /// The outbound proxy instances without one of their own use (`None`: a direct
    /// connection). A startup override (`--agy-proxy`, `AGY_PROXY`) wins over the saved default
    /// until the default is changed, so `None` can be a direct connection that was asked for.
    #[must_use]
    pub fn default_proxy(&self) -> Option<ProxyUrl> {
        self.read_guard().effective_default_proxy()
    }

    /// The outbound proxy instance `id` runs with now (`None`: a direct connection); the default
    /// proxy when no instance has that id.
    #[must_use]
    pub fn instance_proxy(&self, id: &ProviderId) -> Option<ProxyUrl> {
        let guard = self.read_guard();
        match guard.config.get(id) {
            Some(profile) => guard.effective_proxy(profile),
            None => guard.effective_default_proxy(),
        }
    }

    /// Changes the outbound proxy instances without one of their own use, by URL
    /// (`PUT /api/settings/proxy`): a saved proxy with that URL becomes the default, or a new one
    /// is saved for it; `None` clears the default and keeps every saved proxy. Requests from now
    /// on use it: an `agy` instance whose proxy changed starts a new process at its next request.
    pub fn set_default_proxy_url(
        &self,
        proxy: Option<ProxyUrl>,
    ) -> Result<Option<ProxyUrl>, ProviderRegistryError> {
        self.commit(|next| {
            next.proxies.set_default_url(proxy)?;
            next.runtime_proxy_override = None;
            Ok(next.effective_default_proxy())
        })
    }

    /// Selects a named proxy entry as the default outbound proxy (`None` connects directly by default).
    pub fn set_default_proxy_id(
        &self,
        proxy_id: Option<&ProxyId>,
    ) -> Result<Option<ProxyUrl>, ProviderRegistryError> {
        self.commit(|next| {
            next.proxies.set_default_id(proxy_id)?;
            next.runtime_proxy_override = None;
            Ok(next.effective_default_proxy())
        })
    }

    /// Inserts or updates a named proxy entry in `proxies.json`.
    /// Returns `Ok(false)` when `create_only` is `true` and `input.id` already exists.
    pub fn upsert_proxy_entry(
        &self,
        input: ProxyUpsertInput,
        create_only: bool,
        set_default: Option<bool>,
    ) -> Result<bool, ProviderRegistryError> {
        self.commit(|next| {
            let id = input.id.clone();
            let ok = next.proxies.upsert(input, create_only, set_default)?;
            if ok && (set_default.is_some() || next.proxies.default_proxy_id.as_ref() == Some(&id))
            {
                next.runtime_proxy_override = None;
            }
            Ok(ok)
        })
    }

    /// Removes a named proxy entry. When `force` is `false`, refuses with [`ProviderRegistryError::ProxyInUse`]
    /// if any provider instance explicitly binds `proxy_id`; when `force` is `true`, resets those
    /// instances back to inheriting the default proxy.
    pub fn remove_proxy_entry(
        &self,
        proxy_id: &ProxyId,
        force: bool,
    ) -> Result<bool, ProviderRegistryError> {
        self.commit(|next| {
            let bound: Vec<String> = next
                .config
                .providers
                .iter()
                .filter(|p| p.proxy_id.as_ref() == Some(proxy_id))
                .map(|p| p.id.as_str().to_owned())
                .collect();
            if !bound.is_empty() && !force {
                return Err(ProviderRegistryError::ProxyInUse {
                    proxy_id: proxy_id.as_str().to_owned(),
                    providers: bound,
                });
            }
            if force {
                for p in &mut next.config.providers {
                    if p.proxy_id.as_ref() == Some(proxy_id) {
                        p.proxy_id = None;
                    }
                }
            }
            let existed = next.proxies.remove(proxy_id);
            Ok(existed)
        })
    }

    /// Resolves the raw [`ProxyUrl`] for `proxy_id` (for connectivity testing; never returned over HTTP).
    #[must_use]
    pub fn proxy_url_by_id(&self, proxy_id: &ProxyId) -> Option<ProxyUrl> {
        self.read_guard()
            .proxies
            .get(proxy_id)
            .map(|e| e.url.clone())
    }

    /// Redacted view of all configured proxies, default selection, and provider instance bindings.
    #[must_use]
    pub fn proxy_overview(&self) -> ProxyOverview {
        let guard = self.read_guard();
        let runtime_override = match &guard.runtime_proxy_override {
            Some(Some(url)) => Some(url.redacted_display().into_owned()),
            Some(None) => Some("direct".to_owned()),
            None => None,
        };
        let effective_default = guard
            .effective_default_proxy()
            .map(|p| p.redacted_display().into_owned());
        let inherited_all: Vec<String> = guard
            .config
            .providers
            .iter()
            .filter(|p| !p.force_direct_proxy && p.proxy_id.is_none() && p.proxy.is_none())
            .map(|p| p.id.as_str().to_owned())
            .collect();
        let proxies = guard
            .proxies
            .views()
            .into_iter()
            .map(|entry| {
                let bound_providers: Vec<String> = guard
                    .config
                    .providers
                    .iter()
                    .filter(|p| {
                        !p.force_direct_proxy
                            && p.proxy_id.as_ref().map(ProxyId::as_str) == Some(entry.id.as_str())
                    })
                    .map(|p| p.id.as_str().to_owned())
                    .collect();
                let inherited_providers =
                    if entry.is_default && guard.runtime_proxy_override.is_none() {
                        inherited_all.clone()
                    } else {
                        Vec::new()
                    };
                ProxyUsageView {
                    entry,
                    bound_providers,
                    inherited_providers,
                }
            })
            .collect();
        ProxyOverview {
            default_proxy_id: guard
                .proxies
                .default_proxy_id
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            default_proxy: effective_default,
            runtime_override,
            proxies,
        }
    }

    /// Updates a single provider instance's outbound proxy assignment.
    pub fn set_provider_proxy(
        &self,
        provider_id: &ProviderId,
        assignment: InstanceProxyAssignment,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            if let InstanceProxyAssignment::Named(ref pid) = assignment
                && next.proxies.get(pid).is_none()
            {
                return Err(ProviderRegistryError::UnknownProxy {
                    proxy_id: pid.as_str().to_owned(),
                });
            }
            let profile = next
                .config
                .get_mut(provider_id)
                .ok_or_else(|| unknown_provider(provider_id))?;
            match assignment {
                InstanceProxyAssignment::Default => {
                    profile.proxy_id = None;
                    profile.proxy = None;
                    profile.force_direct_proxy = false;
                }
                InstanceProxyAssignment::Direct => {
                    profile.proxy_id = None;
                    profile.proxy = None;
                    profile.force_direct_proxy = true;
                }
                InstanceProxyAssignment::Named(pid) => {
                    profile.proxy_id = Some(pid);
                    profile.proxy = None;
                    profile.force_direct_proxy = false;
                }
                InstanceProxyAssignment::Custom(incoming) => {
                    let preserved = profile
                        .proxy
                        .as_ref()
                        .filter(|old| {
                            old.has_credentials() && old.redacted_display() == incoming.as_str()
                        })
                        .cloned()
                        .unwrap_or(incoming);
                    profile.proxy_id = None;
                    profile.proxy = Some(preserved);
                    profile.force_direct_proxy = false;
                }
            }
            Ok(())
        })
    }

    /// Suggests an unused ID without adopting another account's retained state directory.
    /// Suggestions are advisory. Dashboard creates check again while holding the mutation lock.
    pub fn fresh_instance_id(
        &self,
        driver: ProviderDriverKind,
    ) -> Result<ProviderId, ProviderRegistryError> {
        self.read_guard().fresh_instance_id(driver)
    }

    #[must_use]
    pub fn default_instance_data_dir(
        &self,
        driver: ProviderDriverKind,
        id: &ProviderId,
    ) -> Option<PathBuf> {
        if driver.uses_isolated_state_dir() && id.as_str() != driver.default_instance_id_prefix() {
            self.state_root()
                .map(|root| provider_instance_dir(&root, id))
        } else {
            None
        }
    }

    /// Every profile (in `providers.json` order) with its effective proxy, read under one lock
    /// so a concurrent edit cannot pair one profile's settings with another's. No credentials
    /// are resolved.
    #[must_use]
    pub fn profiles_with_effective_proxy(&self) -> Vec<(ProviderProfileConfig, Option<ProxyUrl>)> {
        let guard = self.read_guard();
        guard
            .config
            .providers
            .iter()
            .map(|profile| (profile.clone(), guard.effective_proxy(profile)))
            .collect()
    }

    #[must_use]
    pub fn active_provider(&self) -> ProviderId {
        self.read_guard().config.active_provider.clone()
    }

    /// Records that `id` passed a sign-in or connection test at `now_ms`. Every pass is
    /// recorded, so a sign-in failure's cooldown ends with the next one. Whether it wrote.
    pub fn mark_verified(
        &self,
        id: &ProviderId,
        now_ms: u64,
    ) -> Result<bool, ProviderRegistryError> {
        if self
            .profile(id)
            .is_none_or(|p| p.verified_ms.is_some_and(|at| at >= now_ms))
        {
            return Ok(false);
        }
        self.commit(|next| {
            let profile = next
                .config
                .get_mut(id)
                .ok_or_else(|| unknown_provider(id))?;
            profile.verified_ms = Some(profile.verified_ms.map_or(now_ms, |at| at.max(now_ms)));
            Ok(())
        })
        .map(|()| true)
    }

    /// The instances automatic pools take in, in order: ready instances the person chose — the
    /// active one, the ones they added, ones holding a stored key, and built-ins that passed a
    /// test. A built-in that only finds a key in the environment, or a CLI nobody signed in to,
    /// stays out (a graph can still name it).
    #[must_use]
    pub fn automatic_instances(&self) -> Vec<ProviderId> {
        let guard = self.read_guard();
        let active = &guard.config.active_provider;
        guard
            .config
            .providers
            .iter()
            .filter(|p| {
                guard.readiness(p) == ProviderReadiness::Ready
                    && (&p.id == active
                        || !p.is_builtin_default()
                        || matches!(p.auth, ApiKeySource::Stored)
                        || p.verified_ms.is_some())
            })
            .map(|p| p.id.clone())
            .collect()
    }

    /// Makes `id` the default for requests without an explicit route or session pin.
    pub fn set_active_provider(&self, id: &ProviderId) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            let profile = next.config.get(id).ok_or_else(|| unknown_provider(id))?;
            if !profile.enabled {
                return Err(ProviderRegistryError::ProviderDisabled {
                    provider_id: id.as_str().to_owned(),
                });
            }
            next.config.active_provider = id.clone();
            Ok(())
        })
    }

    /// Replaces the global optimization policy (`Optimized` / `Passthrough` / `Custom`).
    pub fn set_optimization_policy(
        &self,
        policy: OptimizationPolicy,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            next.config.optimization = policy;
            Ok(())
        })
    }

    /// Enables or disables `id`. The active provider cannot be disabled.
    pub fn set_provider_enabled(
        &self,
        id: &ProviderId,
        enabled: bool,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            let is_active = &next.config.active_provider == id;
            let profile = next
                .config
                .get_mut(id)
                .ok_or_else(|| unknown_provider(id))?;
            if !enabled && is_active {
                return Err(ProviderRegistryError::ActiveProviderCannotBeDisabled {
                    provider_id: id.as_str().to_owned(),
                });
            }
            profile.enabled = enabled;
            Ok(())
        })
    }

    /// Adds an instance of `driver` named `id` (or a fresh ID) that signs in on its own: a new
    /// CLI login or a key of its own. `None` when `id` is taken or would adopt a removed
    /// instance's retained login.
    pub fn add_driver_instance(
        &self,
        driver: ProviderDriverKind,
        id: Option<ProviderId>,
    ) -> Result<Option<ProviderId>, ProviderRegistryError> {
        self.commit(|next| {
            let id = match id {
                Some(id) => id,
                None => next.fresh_instance_id(driver)?,
            };
            let profile = liftgate_provider_instances::new_instance(id.clone(), driver);
            if !next.can_create(&profile)? {
                return Ok(None);
            }
            next.config.upsert(profile);
            Ok(Some(id))
        })
    }

    /// Copies `source` as `id` (or `<source>-fork`) signing in to the same account: the same
    /// CLI login, environment variable or stored key. `None` when `id` is taken.
    pub fn fork_provider(
        &self,
        source: &ProviderId,
        id: Option<ProviderId>,
        display_name: Option<&str>,
    ) -> Result<Option<ProviderId>, ProviderRegistryError> {
        self.commit(|next| {
            let src = next
                .config
                .get(source)
                .cloned()
                .ok_or_else(|| unknown_provider(source))?;
            let id = match id {
                Some(id) => id,
                None => next.fresh_fork_id(&src)?,
            };
            let mut fork =
                liftgate_provider_instances::fork(&src, id.clone(), next.resolved_data_dir(&src));
            if let Some(name) = display_name.map(str::trim).filter(|n| !n.is_empty()) {
                name.clone_into(&mut fork.display_name);
            }
            if let Some(explicit) = fork.explicit_data_dir() {
                fork.data_dir = Some(next.normalize_explicit_data_dir(explicit));
            }
            if !next.can_create(&fork)? {
                return Ok(None);
            }
            if src.auth == ApiKeySource::Stored
                && let Some(key) = next.credentials.keys.get(source.as_str()).cloned()
            {
                next.credentials.keys.insert(id.as_str().to_owned(), key);
            }
            next.config.upsert(fork);
            Ok(Some(id))
        })
    }

    /// Inserts or replaces `profile`. `secret`: `None` keeps the vault, `Some("")` removes the
    /// stored key, anything else stores it (trimmed) in `credentials.json`.
    pub fn upsert_provider(
        &self,
        profile: ProviderProfileConfig,
        secret: Option<String>,
    ) -> Result<(), ProviderRegistryError> {
        self.write_profile(profile, secret, Write::Upsert)
            .map(|_| ())
    }

    /// Returns false if the ID, vault entry or implicit login directory is already occupied.
    /// A losing create never updates the winning profile or its credentials.
    pub fn create_provider(
        &self,
        profile: ProviderProfileConfig,
        secret: Option<String>,
    ) -> Result<bool, ProviderRegistryError> {
        self.write_profile(profile, secret, Write::Create)
    }

    fn write_profile(
        &self,
        mut profile: ProviderProfileConfig,
        secret: Option<String>,
        mode: Write,
    ) -> Result<bool, ProviderRegistryError> {
        self.commit(|next| {
            let free = match mode {
                Write::Upsert => true,
                Write::Create => next.can_create(&profile)?,
                Write::CreateSignedIn => !next.id_taken(&profile.id),
            };
            if !free {
                return Ok(false);
            }
            if !profile.enabled && profile.id == next.config.active_provider {
                return Err(ProviderRegistryError::ActiveProviderCannotBeDisabled {
                    provider_id: profile.id.as_str().to_owned(),
                });
            }
            if profile.force_direct_proxy {
                profile.proxy_id = None;
                profile.proxy = None;
            } else if let Some(ref pid) = profile.proxy_id {
                if next.proxies.get(pid).is_none() {
                    return Err(ProviderRegistryError::UnknownProxy {
                        proxy_id: pid.as_str().to_owned(),
                    });
                }
                profile.proxy = None;
            } else if let Some(ref incoming) = profile.proxy
                && let Some(existing) = next.config.get(&profile.id)
                && let Some(ref old_px) = existing.proxy
                && old_px.has_credentials()
                && old_px.redacted_display() == incoming.as_str()
            {
                profile.proxy = Some(old_px.clone());
            }
            if let Some(explicit) = profile.explicit_data_dir() {
                profile.data_dir = Some(next.normalize_explicit_data_dir(explicit));
            }
            let id = profile.id.as_str().to_owned();
            next.config.upsert(profile);
            if let Some(secret) = secret {
                let trimmed = secret.trim();
                if trimmed.is_empty() {
                    next.credentials.keys.remove(&id);
                } else {
                    next.credentials.keys.insert(id, trimmed.to_owned());
                }
            }
            Ok(true)
        })
    }

    /// Whether `profile` may be created now: no profile or vault entry has its ID and it would
    /// not adopt a removed instance's retained login directory.
    pub fn can_create(
        &self,
        profile: &ProviderProfileConfig,
    ) -> Result<bool, ProviderRegistryError> {
        self.read_guard().can_create(profile)
    }

    /// Creates `profile`, a new instance its own sign-in has just completed: unlike
    /// [`Self::create_provider`] it adopts the state directory that sign-in filled. `secret` as
    /// in [`Self::upsert_provider`]. `false` when the ID names another profile or vault entry.
    pub fn create_signed_in(
        &self,
        profile: ProviderProfileConfig,
        secret: Option<String>,
    ) -> Result<bool, ProviderRegistryError> {
        self.write_profile(profile, secret, Write::CreateSignedIn)
    }

    /// Removes a custom provider, or resets a built-in one to factory defaults, and clears its
    /// stored secret. Returns `false` when there was nothing to remove.
    pub fn remove_provider(&self, id: &ProviderId) -> Result<bool, ProviderRegistryError> {
        self.commit(|next| {
            let had_cred = next.credentials.keys.remove(id.as_str()).is_some();
            let before_len = next.config.providers.len();
            next.config.providers.retain(|p| &p.id != id);
            let removed_profile = next.config.providers.len() != before_len;
            if !removed_profile && !had_cred {
                return Ok(false);
            }
            next.config = std::mem::take(&mut next.config).normalized();
            Ok(true)
        })
    }

    /// Settles the directory `removed` kept its sign-in in, once [`Self::remove_provider`] has
    /// taken it out and nothing runs there any more. With `delete`, the instance's own directory
    /// is deleted: a real directory (not a symlink) `<state root>/providers/<id>` that no
    /// remaining profile's directory lies in or around. Any other directory is kept, and the
    /// outcome says why. `None` for a built-in, a profile that kept no directory (an API key, the
    /// CLI's default state), or a directory that does not exist.
    pub fn settle_removed_state_dir(
        &self,
        removed: &ProviderProfileConfig,
        delete: bool,
    ) -> Result<Option<RemovedStateDir>, ProviderRegistryError> {
        if ProviderId::is_builtin_id_or_alias(removed.id.as_str()) {
            return Ok(None);
        }
        let (dir, own, peer) = {
            let guard = self.read_guard();
            let Some(dir) = guard.resolved_data_dir(removed) else {
                return Ok(None);
            };
            let real = canonical_path(&dir);
            let peer = guard
                .config
                .providers
                .iter()
                .filter(|p| p.id != removed.id)
                .find(|p| {
                    guard.resolved_data_dir(p).is_some_and(|other| {
                        let other = canonical_path(&other);
                        other.starts_with(&real) || real.starts_with(&other)
                    })
                })
                .map(|p| p.id.clone());
            // Only its own directory: one the person chose, or another instance's, is kept.
            let own = guard
                .state_root()
                .is_some_and(|root| dir == provider_instance_dir(&root, &removed.id));
            (dir, own, peer)
        };
        // Read without following a symlink: a linked directory is never deleted through its link.
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            return Ok(None);
        };
        let settled = if let Some(by) = peer {
            RemovedStateDir::Shared { dir, by }
        } else if !own || !meta.is_dir() {
            RemovedStateDir::Custom(dir)
        } else if !delete {
            RemovedStateDir::Kept(dir)
        } else {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => RemovedStateDir::Deleted(dir),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    RemovedStateDir::Deleted(dir)
                }
                Err(source) => {
                    return Err(ProviderRegistryError::DeleteStateDir { path: dir, source });
                }
            }
        };
        Ok(Some(settled))
    }

    /// Resolves instance `id` for a request that routing sent there: its profile, key, proxy
    /// and the policy routing settled on (else the profile's, else the global one).
    pub fn resolve_instance(
        &self,
        id: &ProviderId,
        source: ProviderRouteSource,
        optimization: Option<OptimizationPolicy>,
        model_override: Option<ModelId>,
    ) -> Result<ResolvedProvider, ProviderRegistryError> {
        self.read_guard()
            .resolved(id, source, optimization, model_override)
    }

    /// Every instance id, in `providers.json` order.
    #[must_use]
    pub fn instance_ids(&self) -> Vec<ProviderId> {
        self.read_guard()
            .config
            .providers
            .iter()
            .map(|p| p.id.clone())
            .collect()
    }

    /// The global optimization policy.
    #[must_use]
    pub fn global_optimization(&self) -> OptimizationPolicy {
        self.read_guard().config.optimization.clone()
    }

    /// The persisted profile of `id` (never contains secrets).
    #[must_use]
    pub fn profile(&self, id: &ProviderId) -> Option<ProviderProfileConfig> {
        self.read_guard().config.get(id).cloned()
    }

    /// The driver of `id`, or `None` when unknown. Reads one field: no profile is cloned.
    #[must_use]
    pub fn driver(&self, id: &ProviderId) -> Option<ProviderDriverKind> {
        self.read_guard().config.get(id).map(|p| p.driver)
    }

    /// When `id` first passed a sign-in or connection test (Unix ms); `None` when it never did
    /// or is unknown. Reads one field: no profile is cloned.
    #[must_use]
    pub fn verified_ms(&self, id: &ProviderId) -> Option<u64> {
        self.read_guard().config.get(id)?.verified_ms
    }

    /// Whether a key for `id` is stored in the vault (the key itself is never returned).
    #[must_use]
    pub fn has_stored_key(&self, id: &ProviderId) -> bool {
        self.read_guard()
            .credentials
            .keys
            .get(id.as_str())
            .is_some_and(|k| !k.trim().is_empty())
    }

    /// Records the model list an HTTP provider currently serves (replacing any previous list).
    pub fn set_discovered_models(&self, id: &ProviderId, models: Vec<ProviderModelEntry>) {
        let mut guard = self
            .discovered
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if models.is_empty() {
            guard.remove(id);
        } else {
            guard.insert(id.clone(), models);
        }
    }

    /// The live-merged catalog of `id` (see [`ProviderProfileConfig::merged_models`]).
    #[must_use]
    pub fn catalog_for(&self, id: &ProviderId) -> Option<Vec<ProviderModelEntry>> {
        let profile = self.read_guard().config.get(id).cloned()?;
        let discovered = self
            .discovered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(profile.merged_models(discovered.get(id).map(Vec::as_slice)))
    }

    /// The catalog `id` would serve without its `custom_models` overrides: curated, discovered
    /// and driver-default limits, so editors can show what an override replaces.
    #[must_use]
    pub fn default_catalog_for(&self, id: &ProviderId) -> Option<Vec<ProviderModelEntry>> {
        let mut profile = self.read_guard().config.get(id).cloned()?;
        profile.custom_models.clear();
        let discovered = self
            .discovered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(profile.merged_models(discovered.get(id).map(Vec::as_slice)))
    }

    /// Returns `(default_model, available_models)` advertised for `target_id`.
    #[must_use]
    pub fn models_for_provider(
        &self,
        target_id: &ProviderId,
        agy_models: &[AvailableModel],
        fallback_agy_default: &ModelId,
    ) -> (ModelId, Vec<AvailableModel>) {
        let guard = self.read_guard();
        let Some(profile) = guard.config.get(target_id) else {
            return (fallback_agy_default.clone(), agy_models.to_vec());
        };
        let discovered = self
            .discovered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = discovered.get(target_id).map(Vec::as_slice);
        let catalog = || -> Vec<AvailableModel> {
            profile
                .merged_models(live)
                .into_iter()
                .map(|m| AvailableModel {
                    model_id: m.id,
                    name: m.display_name,
                })
                .collect()
        };
        match profile.driver {
            ProviderDriverKind::AgyAcp => {
                let default_model = if target_id.as_str() == ProviderId::AGY {
                    fallback_agy_default.clone()
                } else {
                    profile.default_model.clone()
                };
                if agy_models.is_empty() {
                    (default_model, catalog())
                } else {
                    (default_model, agy_models.to_vec())
                }
            }
            ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini
            | ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp => (profile.default_model.clone(), catalog()),
        }
    }

    /// Readiness of `id`, or `None` when unknown.
    #[must_use]
    pub fn readiness(&self, id: &ProviderId) -> Option<ProviderReadiness> {
        let guard = self.read_guard();
        guard.config.get(id).map(|p| guard.readiness(p))
    }

    /// Redacted view of every provider (secrets are never included).
    #[must_use]
    pub fn snapshot(&self) -> ProviderSnapshot {
        let guard = self.read_guard();
        let opt_policy = guard.config.optimization.clone();
        let state_root = guard.state_root();
        let data_dirs: Vec<_> = guard
            .config
            .providers
            .iter()
            .map(|p| guard.resolved_data_dir(p))
            .collect();
        let sign_ins: Vec<_> = guard
            .config
            .providers
            .iter()
            .zip(&data_dirs)
            .map(|(p, dir)| guard.sign_in(p, dir.as_deref()))
            .collect();
        let mut by_sign_in: HashMap<&SignIn, Vec<&str>> = HashMap::new();
        for (p, sign_in) in guard.config.providers.iter().zip(&sign_ins) {
            if let Some(sign_in) = sign_in {
                by_sign_in.entry(sign_in).or_default().push(p.id.as_str());
            }
        }
        let providers = guard
            .config
            .providers
            .iter()
            .zip(sign_ins.iter().zip(data_dirs))
            .map(|(p, (sign_in, data_dir))| {
                let caps = p.capabilities();
                let eff_opt = p.optimization.as_ref().unwrap_or(&opt_policy);
                let auth_configured = guard.auth_configured(p);
                let eff_proxy = guard.effective_proxy(p);
                let managed_state = state_root
                    .as_deref()
                    .zip(data_dir.as_deref())
                    .is_some_and(|(root, dir)| dir == provider_instance_dir(root, &p.id));
                ProviderTelemetrySummary {
                    id: p.id.as_str().to_owned(),
                    display_name: if p.display_name.is_empty() {
                        p.driver.display_name().to_owned()
                    } else {
                        p.display_name.clone()
                    },
                    driver: p.driver,
                    family: caps.family,
                    wire_protocol: caps.wire_protocol,
                    tool_wire_mode: caps.tool_wire_mode,
                    enabled: p.enabled,
                    active: p.id == guard.config.active_provider,
                    status: guard.readiness(p),
                    auth_configured,
                    auth_source: p.auth.summary_label(),
                    endpoint: p.effective_endpoint().map(str::to_owned),
                    default_model: p.default_model.as_str().to_owned(),
                    fast_model: p.fast_model.as_ref().map(|m| m.as_str().to_owned()),
                    title_model: p.title_model.as_ref().map(|m| m.as_str().to_owned()),
                    spill_enabled: caps.effective_spill_limit(eff_opt).is_some(),
                    launch_revision: Some(launch_revision(p, eff_proxy.as_ref())),
                    is_builtin: p.is_builtin_default(),
                    isolated_state: data_dir.is_some(),
                    data_dir: data_dir.map(|path| path.display().to_string()),
                    managed_state,
                    native_login: liftgate_provider_instances::supports_native_login(
                        p,
                        state_root.as_deref(),
                    ),
                    shares_sign_in_with: sign_in
                        .as_ref()
                        .and_then(|s| by_sign_in.get(s))
                        .into_iter()
                        .flatten()
                        .filter(|id| **id != p.id.as_str())
                        .map(|id| (*id).to_owned())
                        .collect(),
                    proxy_id: p.proxy_id.as_ref().map(|id| id.as_str().to_owned()),
                    configured_proxy: p
                        .proxy
                        .as_ref()
                        .map(|px| px.redacted_display().into_owned()),
                    force_direct_proxy: p.force_direct_proxy,
                    effective_proxy: eff_proxy
                        .as_ref()
                        .map(|px| px.redacted_display().into_owned()),
                }
            })
            .collect();
        ProviderSnapshot {
            active_provider: guard.config.active_provider.as_str().to_owned(),
            optimization_mode: opt_policy.mode(),
            optimization_policy: opt_policy,
            providers,
        }
    }

    /// `(profile, api_key, effective_proxy)` for a live connectivity probe.
    pub fn probe_target(
        &self,
        id: &ProviderId,
    ) -> Result<(ProviderProfileConfig, Option<String>, Option<ProxyUrl>), ProviderRegistryError>
    {
        let guard = self.read_guard();
        let profile = guard
            .config
            .get(id)
            .cloned()
            .ok_or_else(|| unknown_provider(id))?;
        let api_key = resolve_api_key(&profile.id, &profile.auth, &guard.credentials.keys);
        let proxy = guard.effective_proxy(&profile);
        Ok((profile, api_key, proxy))
    }

    /// Prepends the stored history of `req.previous_response_id` when the client only sent the
    /// new turn. Auxiliary requests and self-contained histories are left untouched.
    pub fn restore_continuation_into_request(
        &self,
        req: &mut NormalizedTurnRequest,
    ) -> Result<(), ProviderRegistryError> {
        if req.auxiliary_task.is_some() {
            return Ok(());
        }
        let Some(prev_id) = req
            .previous_response_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        let self_contained = is_self_contained_continuation(&req.messages);
        let Some(prior) = lock(&self.continuations).get(prev_id) else {
            if self_contained {
                return Ok(());
            }
            return Err(ProviderRegistryError::PreviousResponseNotFound {
                response_id: prev_id.to_owned(),
            });
        };
        let already_has_full_history = self_contained
            && req.messages.iter().any(|m| {
                m.role == CanonicalRole::User
                    && m.parts.iter().any(|p| matches!(p, CanonicalPart::Text(_)))
            });
        if !already_has_full_history {
            let has_prior_base_dev = !prior.developer_slots.is_empty()
                || prior.messages.iter().any(|m| {
                    m.parts.iter().any(|p| {
                        matches!(p, CanonicalPart::Text(t) if t.contains("<developer_instructions>"))
                    })
                });
            if has_prior_base_dev {
                req.system_instructions = None;
            }
            req.prepend_history_with_slots(prior.messages, prior.developer_slots);
        }
        if req.client_tools.is_empty() && !prior.client_tools.is_empty() {
            req.client_tools = prior.client_tools;
        }
        if req.detected_harness.is_none() {
            req.detected_harness = prior.detected_harness;
        }
        Ok(())
    }

    /// Records one turn of a stateless-provider conversation identified by `keys` (session ids,
    /// `resp:` response ids, first-message anchors; most specific first).
    pub fn record_conversation_turn(&self, keys: &[String]) -> ConversationTurn {
        lock(&self.conversations).record_turn(keys)
    }

    /// Stores the conversation of a completed response for later `previous_response_id` turns.
    pub fn save_continuation(&self, response_id: String, entry: StoredResponseContinuation) {
        let to_write = lock(&self.continuations).insert(response_id, entry);
        if let Some((path, snapshot)) = to_write {
            // The in-memory copy serves this process; disk only helps after a restart.
            let _ = write_json_private(&path, &snapshot);
        }
    }

    pub fn save_thought_signature(&self, scope: SignatureScope, call_id: &str, signature: String) {
        if !signature.is_empty() {
            lock(&self.thought_signatures).insert(scope, call_id.to_owned(), signature);
        }
    }

    #[must_use]
    pub fn collect_thought_signatures(
        &self,
        scope: SignatureScope,
        messages: &[CanonicalMessage],
    ) -> HashMap<String, String> {
        collect_signatures_for(&lock(&self.thought_signatures), scope, messages)
    }

    pub fn save_anthropic_thinking(
        &self,
        scope: SignatureScope,
        call_id: String,
        blocks: Vec<CanonicalPart>,
    ) {
        if !blocks.is_empty() {
            lock(&self.anthropic_thinking).insert(scope, call_id, blocks);
        }
    }

    pub fn restore_anthropic_thinking(
        &self,
        scope: SignatureScope,
        messages: &mut [CanonicalMessage],
    ) {
        restore_thinking_into(&lock(&self.anthropic_thinking), scope, messages);
    }
}

fn unknown_provider(id: &ProviderId) -> ProviderRegistryError {
    ProviderRegistryError::UnknownProvider {
        provider_id: id.as_str().to_owned(),
    }
}

/// The state files as a commit found them: their bytes, `None` when a file does not exist or
/// the registry keeps none (in memory).
struct OnDisk {
    providers: Option<Vec<u8>>,
    credentials: Option<Vec<u8>>,
    proxies: Option<Vec<u8>>,
}

impl OnDisk {
    fn read(inner: &RegistryInner) -> Result<Self, ProviderRegistryError> {
        let read = |path: Option<&Path>| -> Result<Option<Vec<u8>>, ProviderRegistryError> {
            Ok(path.map(read_bytes_strict).transpose()?.flatten())
        };
        Ok(Self {
            providers: read(inner.providers_path.as_deref())?,
            credentials: read(inner.credentials_path.as_deref())?,
            proxies: read(inner.proxies_path.as_deref())?,
        })
    }
}

/// The replacement of the state file at `path` when a commit changed its value from `before` to
/// `after`; `previous` is what the file held.
fn file_change<T: Serialize + PartialEq>(
    path: Option<&Path>,
    before: &T,
    after: &T,
    previous: Option<Vec<u8>>,
) -> Result<Option<FileChange>, PersistError> {
    match path {
        Some(path) if before != after => Ok(Some(FileChange {
            path: path.to_path_buf(),
            next: json_bytes(path, after)?,
            previous,
        })),
        Some(_) | None => Ok(None),
    }
}

/// Lexically normalizes `.` and `..` path components without requiring the path to exist.
fn clean_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut comps: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match comps.last() {
                Some(Component::Normal(_)) => {
                    comps.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => {
                    comps.push(Component::ParentDir);
                }
            },
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                comps.push(comp);
            }
        }
    }
    if comps.is_empty() {
        PathBuf::from(".")
    } else {
        comps.iter().collect()
    }
}

/// Resolves `dir` against `base` when `dir` is relative, cleaning lexical `.` and `..` segments
/// without touching the filesystem.
#[must_use]
pub fn resolve_data_dir_against(base: &Path, dir: &Path) -> PathBuf {
    let joined = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        base.join(dir)
    };
    clean_lexical_path(&joined)
}

pub use liftgate_provider_instances::provider_instance_dir;

/// Random process-local key for opaque provider revisions and signature scopes.
static PROCESS_HASH_KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// Opaque revision of the settings that decide which account `profile` signs in to and how
/// its CLI is reached (driver, command, arguments, credential source, endpoint, data
/// directory / isolation, and the effective `proxy`). A keyed hash, so dashboards can notice
/// a change without learning the command line or proxy behind it.
#[must_use]
pub fn launch_revision(profile: &ProviderProfileConfig, proxy: Option<&ProxyUrl>) -> String {
    let revision = PROCESS_HASH_KEY.hash_one((
        profile.driver,
        &profile.command,
        &profile.command_args,
        profile.auth.summary_label(),
        profile.force_direct_proxy,
        &profile.endpoint,
        proxy,
        &profile.data_dir,
        profile.uses_default_isolated_dir(),
    ));
    format!("{revision:016x}")
}

/// Resolves the API key of `auth` at request time (`GEMINI_API_KEY` falls back to `GOOGLE_API_KEY`).
#[must_use]
pub fn resolve_api_key(
    id: &ProviderId,
    auth: &ApiKeySource,
    stored: &BTreeMap<String, String>,
) -> Option<String> {
    let env_value = |var: &str| {
        std::env::var(var)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    match auth {
        ApiKeySource::None => None,
        ApiKeySource::Env { var } => env_value(var).or_else(|| {
            (var == "GEMINI_API_KEY")
                .then(|| env_value("GOOGLE_API_KEY"))
                .flatten()
        }),
        ApiKeySource::Stored => stored
            .get(id.as_str())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    }
}

/// Finds `bin` (a bare name or a path) the way a shell would, including Windows `PATHEXT` shims.
#[must_use]
pub fn which_in_path(bin: &str) -> Option<PathBuf> {
    let trimmed = bin.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let path_os = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_os) {
        // Windows starts only these, and an npm install puts an extensionless shell script
        // next to its `.cmd` shim.
        if cfg!(windows) {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{trimmed}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        let full = dir.join(trimmed);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with(active: &str) -> ProviderRegistry {
        let cfg = ProviderRegistryConfig {
            active_provider: ProviderId::try_new(active).unwrap(),
            ..ProviderRegistryConfig::default()
        };
        ProviderRegistry::in_memory(cfg, None)
    }

    #[test]
    fn every_passed_test_is_recorded_as_a_new_verification() {
        let reg = registry_with("gemini");
        let id = reg.active_provider();
        assert!(reg.mark_verified(&id, 1_000).unwrap());
        // A later pass is news: it is what ends a sign-in failure's cooldown.
        assert!(reg.mark_verified(&id, 2_000).unwrap());
        assert_eq!(reg.profile(&id).and_then(|p| p.verified_ms), Some(2_000));
        assert!(!reg.mark_verified(&id, 1_500).unwrap(), "never earlier");
    }

    #[test]
    fn launch_revision_tracks_the_proxy_without_revealing_it() {
        let profile = ProviderProfileConfig::builtin(
            ProviderId::try_new("codex-app-server").unwrap(),
            ProviderDriverKind::CodexAppServer,
        );
        let proxy = ProxyUrl::try_new("http://user:secret@10.0.0.1:7890").unwrap();
        let direct = launch_revision(&profile, None);
        let proxied = launch_revision(&profile, Some(&proxy));
        assert_ne!(direct, proxied, "a proxy-only edit changes the revision");
        assert_eq!(direct, launch_revision(&profile, None));
        assert!(!proxied.contains("secret") && !proxied.contains("10.0.0.1"));
    }

    #[test]
    fn signed_history_is_bound_to_the_resolved_account_endpoint_and_model() {
        let reg = registry_with("gemini");
        let mut provider = reg
            .resolve_instance(
                &reg.active_provider(),
                ProviderRouteSource::Default,
                None,
                None,
            )
            .unwrap();
        let model = ModelId::try_new("gemini-4-carbon").unwrap();
        provider.api_key = Some("first-test-account".into());
        let first = provider.signature_scope(&model);
        assert_eq!(provider.clone().signature_scope(&model), first);
        assert_ne!(
            provider.signature_scope(&ModelId::fallback_primary()),
            first
        );
        provider.api_key = Some("second-test-account".into());
        let second = provider.signature_scope(&model);
        assert_ne!(second, first);
        provider.profile.endpoint = Some("https://example.test".into());
        assert_ne!(provider.signature_scope(&model), second);
    }

    #[test]
    fn an_instance_resolves_with_the_source_policy_and_model_routing_chose() {
        let reg = registry_with("agy");
        let model = ModelId::try_new("gpt-5.4").unwrap();
        let resolved = reg
            .resolve_instance(
                &ProviderId::openai(),
                ProviderRouteSource::Harness,
                Some(OptimizationPolicy::passthrough()),
                Some(model.clone()),
            )
            .unwrap();
        assert_eq!(resolved.profile.id, ProviderId::openai());
        assert_eq!(resolved.route, ProviderRouteSource::Harness);
        assert_eq!(resolved.optimization, OptimizationPolicy::passthrough());
        assert_eq!(resolved.model_override, Some(model));
        assert!(matches!(
            reg.resolve_instance(
                &ProviderId::try_new("nobody").unwrap(),
                ProviderRouteSource::Path,
                None,
                None
            ),
            Err(ProviderRegistryError::UnknownProvider { .. })
        ));
        // Without a policy of its own, the request takes the global one.
        let global = reg
            .resolve_instance(&ProviderId::agy(), ProviderRouteSource::Default, None, None)
            .unwrap();
        assert_eq!(global.optimization, reg.global_optimization());
    }

    #[test]
    fn disabled_providers_are_rejected_and_active_cannot_be_disabled() {
        let reg = registry_with("agy");
        assert!(matches!(
            reg.set_provider_enabled(&ProviderId::agy(), false),
            Err(ProviderRegistryError::ActiveProviderCannotBeDisabled { .. })
        ));
        reg.set_provider_enabled(&ProviderId::openai(), false)
            .unwrap();
        assert_eq!(
            reg.readiness(&ProviderId::openai()),
            Some(ProviderReadiness::Disabled)
        );
        assert!(matches!(
            reg.resolve_instance(&ProviderId::openai(), ProviderRouteSource::Path, None, None),
            Err(ProviderRegistryError::ProviderDisabled { .. })
        ));
        assert!(matches!(
            reg.set_active_provider(&ProviderId::openai()),
            Err(ProviderRegistryError::ProviderDisabled { .. })
        ));
    }

    #[test]
    fn corrupt_providers_file_is_reported_not_replaced() {
        let dir = std::env::temp_dir().join(format!("lg-registry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(files::PROVIDERS);
        std::fs::write(&path, b"{ \"active_provider\": ").unwrap();
        let err = ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None)
            .expect_err("corrupt file must not load");
        assert!(matches!(
            err,
            ProviderRegistryError::CorruptStateFile { .. }
        ));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"{ \"active_provider\": ".to_vec()
        );

        std::fs::remove_file(&path).unwrap();
        let reg =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();
        let mut profile = reg
            .config_snapshot()
            .get(&ProviderId::openai())
            .cloned()
            .unwrap();
        profile.auth = ApiKeySource::Stored;
        reg.upsert_provider(profile, Some(" sk-test ".to_owned()))
            .unwrap();
        assert_eq!(
            reg.readiness(&ProviderId::openai()),
            Some(ProviderReadiness::Ready)
        );
        let reloaded =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();
        let (_, key, _) = reloaded.probe_target(&ProviderId::openai()).unwrap();
        assert_eq!(key.as_deref(), Some("sk-test"));
        assert!(reloaded.remove_provider(&ProviderId::openai()).unwrap());
        let (_, key, _) = reloaded.probe_target(&ProviderId::openai()).unwrap();
        assert!(key.is_none() || std::env::var("OPENAI_API_KEY").is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn provider_instance_dir_and_resolved_data_dir_respect_builtin_http_and_overrides() {
        let dir = std::env::temp_dir().join(format!("lg-instance-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let reg =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();

        let custom_id = ProviderId::try_new("codex-app-server-2").unwrap();
        assert_eq!(
            provider_instance_dir(&dir, &custom_id),
            dir.join("providers").join("codex-app-server-2")
        );
        assert_eq!(reg.state_root().as_deref(), Some(dir.as_path()));

        // Built-in stateful profile uses no isolated data_dir unless overridden.
        let builtin_codex = reg.profile(&ProviderId::codex_app_server()).unwrap();
        assert_eq!(reg.resolved_data_dir(&builtin_codex), None);
        assert_eq!(
            reg.default_instance_data_dir(
                ProviderDriverKind::CodexAppServer,
                &ProviderId::codex_app_server()
            ),
            None
        );

        // Custom stateful profile gets default isolated dir under state_root/providers/<id>.
        let custom_codex =
            ProviderProfileConfig::builtin(custom_id.clone(), ProviderDriverKind::CodexAppServer);
        assert_eq!(
            reg.resolved_data_dir(&custom_codex),
            Some(dir.join("providers").join("codex-app-server-2"))
        );
        assert_eq!(
            reg.default_instance_data_dir(ProviderDriverKind::CodexAppServer, &custom_id),
            Some(dir.join("providers").join("codex-app-server-2"))
        );

        // Custom HTTP profile does not use an isolated state dir unless explicitly configured.
        let http_id = ProviderId::try_new("openai-2").unwrap();
        let custom_http =
            ProviderProfileConfig::builtin(http_id.clone(), ProviderDriverKind::OpenAiResponses);
        assert_eq!(reg.resolved_data_dir(&custom_http), None);
        assert_eq!(
            reg.default_instance_data_dir(ProviderDriverKind::OpenAiResponses, &http_id),
            None
        );

        // Explicit data_dir override takes precedence for any driver.
        let override_dir = dir.join("custom-codex-home");
        let mut overridden = custom_codex;
        overridden.data_dir = Some(override_dir.clone());
        assert_eq!(reg.resolved_data_dir(&overridden), Some(override_dir));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_driver_instances_skip_retained_state_and_survive_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("lg-instance-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("providers").join("agy-2"))?;
        let reg = ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None)?;
        let driver = ProviderDriverKind::AgyAcp;
        let mut claimed =
            liftgate_provider_instances::new_instance(ProviderId::try_new("other")?, driver);
        claimed.data_dir = Some(root.join("providers/agy-3"));
        reg.upsert_provider(claimed, None)?;
        let mut legacy =
            liftgate_provider_instances::new_instance(ProviderId::try_new("legacy")?, driver);
        legacy.command_args = vec![format!(
            "--gemini_dir={}",
            root.join("providers/agy-4").display()
        )];
        reg.upsert_provider(legacy, None)?;
        let suggestion = reg.fresh_instance_id(driver)?;
        assert_eq!(suggestion.as_str(), "agy-5");
        for n in 2..5 {
            let reserved = ProviderId::try_new(format!("agy-{n}"))?;
            assert!(!reg.create_provider(
                liftgate_provider_instances::new_instance(reserved.clone(), driver),
                Some("test-only".into())
            )?);
            assert!(!reg.has_stored_key(&reserved));
        }
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let reg = &reg;
                scope.spawn(move || {
                    assert!(
                        reg.add_driver_instance(driver, None)
                            .is_ok_and(|id| id.is_some())
                    );
                });
            }
        });
        // A form opened before quick-create cannot overwrite its winner or attach a key.
        let mut stale = liftgate_provider_instances::new_instance(suggestion.clone(), driver);
        stale.display_name = "stale form".to_owned();
        assert!(!reg.create_provider(stale, Some("test-only".into()))?);
        assert!(!reg.has_stored_key(&suggestion));
        assert!(
            reg.profile(&suggestion)
                .is_some_and(|p| p.display_name != "stale form")
        );
        let reloaded = ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None)?;
        for n in 5..9 {
            let id = ProviderId::try_new(format!("agy-{n}"))?;
            assert!(
                reloaded
                    .profile(&id)
                    .is_some_and(|p| p.uses_default_isolated_dir())
            );
        }
        assert_eq!(reloaded.active_provider(), ProviderId::agy());
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn forks_share_a_sign_in_and_new_instances_never_do() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = std::env::temp_dir().join(format!("lg-fork-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root)?;
        let reg = ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None)?;
        let id = |raw: &str| ProviderId::try_new(raw);

        // A fork of the built-in instance keeps the CLI's default login, one of agy-2 its directory.
        let agy2 = reg
            .add_driver_instance(ProviderDriverKind::AgyAcp, None)?
            .ok_or("agy-2")?;
        let fast = reg
            .fork_provider(&ProviderId::agy(), None, Some(" Fast agy "))?
            .ok_or("fork")?;
        assert_eq!(fast.as_str(), "agy-fork");
        let fast_profile = reg.profile(&fast).ok_or("fast")?;
        assert!(fast_profile.cli_default_state && fast_profile.display_name == "Fast agy");
        assert_eq!(reg.resolved_data_dir(&fast_profile), None);
        let twin = reg
            .fork_provider(&agy2, Some(id("agy-twin")?), None)?
            .ok_or("twin")?;
        assert_eq!(
            reg.resolved_data_dir(&reg.profile(&twin).ok_or("twin")?),
            Some(root.join("providers").join("agy-2"))
        );
        assert_eq!(reg.fork_provider(&agy2, Some(twin.clone()), None)?, None);
        assert!(matches!(
            reg.fork_provider(&id("missing")?, None, None),
            Err(ProviderRegistryError::UnknownProvider { .. })
        ));

        // A stored key goes to the fork; a new instance of the driver needs a key of its own.
        let corp = liftgate_provider_instances::new_instance(
            id("corp")?,
            ProviderDriverKind::AnthropicMessages,
        );
        reg.upsert_provider(corp, Some("test-only".into()))?;
        let corp_fork = reg.fork_provider(&id("corp")?, None, None)?.ok_or("corp")?;
        assert!(reg.has_stored_key(&corp_fork));
        let fresh = reg
            .add_driver_instance(ProviderDriverKind::AnthropicMessages, None)?
            .ok_or("fresh")?;
        assert_eq!(
            reg.profile(&fresh).ok_or("fresh")?.auth,
            ApiKeySource::Stored
        );
        assert!(!reg.has_stored_key(&fresh));
        assert_eq!(
            reg.add_driver_instance(ProviderDriverKind::AgyAcp, Some(agy2.clone()))?,
            None
        );

        let snapshot = reg.snapshot();
        let shares = |id: &str| {
            snapshot
                .providers
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.shares_sign_in_with.clone())
                .unwrap_or_default()
        };
        assert_eq!(shares("agy"), ["agy-fork"]);
        assert_eq!(shares("agy-2"), ["agy-twin"]);
        // The fork of the built-in signs in from here; the one pinned to agy-2's directory does
        // too where a home keeps agy's sign-in apart.
        let native = |id: &str| {
            snapshot
                .providers
                .iter()
                .any(|p| p.id == id && p.native_login)
        };
        assert!(native("agy-fork") && !native("corp"));
        assert_eq!(
            native("agy-twin"),
            liftgate_provider_instances::ISOLATES_SIGN_IN
        );
        assert_eq!(
            reg.fork_provider(&ProviderId::agy(), None, None)?
                .map(|id| id.to_string()),
            Some("agy-fork-2".to_owned())
        );
        assert_eq!(shares("corp-fork"), ["corp"]);
        assert!(shares(fresh.as_str()).is_empty() && shares("anthropic").is_empty());

        let reloaded = ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None)?;
        assert!(reloaded.profile(&fast).is_some_and(|p| p.cli_default_state));
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn an_upsert_cannot_disable_the_active_provider() {
        let reg = ProviderRegistry::in_memory(ProviderRegistryConfig::default(), None);
        let mut active = reg
            .config_snapshot()
            .get(&reg.active_provider())
            .cloned()
            .unwrap();
        active.enabled = false;
        let err = reg.upsert_provider(active, None).unwrap_err();
        assert!(matches!(
            err,
            ProviderRegistryError::ActiveProviderCannotBeDisabled { .. }
        ));
    }

    #[test]
    fn writes_start_from_disk_and_never_replace_a_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("lg-commit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let load =
            || ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();
        let (ours, theirs) = (load(), load());
        // Another process (say `lg provider add`) saves an instance after we loaded.
        let added_elsewhere = theirs
            .add_driver_instance(ProviderDriverKind::AgyAcp, None)
            .unwrap()
            .unwrap();
        let added_here = ours
            .add_driver_instance(ProviderDriverKind::AgyAcp, None)
            .unwrap()
            .unwrap();
        assert_ne!(added_elsewhere, added_here);
        let saved = load();
        assert!(saved.profile(&added_elsewhere).is_some() && saved.profile(&added_here).is_some());

        // A hand edit that no longer parses is reported; neither the file nor memory changes.
        let providers = dir.join(files::PROVIDERS);
        std::fs::write(&providers, b"{ not json").unwrap();
        let codex = ProviderId::codex_app_server();
        let err = ours.set_provider_enabled(&codex, false).unwrap_err();
        assert!(matches!(
            err,
            ProviderRegistryError::CorruptStateFile { .. }
        ));
        assert_eq!(std::fs::read(&providers).unwrap(), b"{ not json");
        assert!(ours.profile(&codex).unwrap().enabled);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fresh_instance_id_and_data_dir_persistence_round_trip() {
        let dir = std::env::temp_dir().join(format!("lg-persist-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let reg =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();

        let next_id = reg
            .fresh_instance_id(ProviderDriverKind::CodexAppServer)
            .unwrap();
        assert_eq!(next_id.as_str(), "codex-app-server-2");

        let explicit_dir = dir.join("explicit-codex");
        let mut profile =
            ProviderProfileConfig::builtin(next_id.clone(), ProviderDriverKind::CodexAppServer);
        profile.display_name =
            ProviderDriverKind::CodexAppServer.default_instance_display_name(&next_id);
        profile.data_dir = Some(explicit_dir.clone());

        let builtin_rev =
            launch_revision(&reg.profile(&ProviderId::codex_app_server()).unwrap(), None);
        let custom_rev = launch_revision(&profile, None);
        assert_ne!(builtin_rev, custom_rev);

        reg.upsert_provider(profile, None).unwrap();
        assert_eq!(
            reg.fresh_instance_id(ProviderDriverKind::CodexAppServer)
                .unwrap()
                .as_str(),
            "codex-app-server-3"
        );

        let reloaded =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();
        let loaded_profile = reloaded.profile(&next_id).unwrap();
        assert_eq!(
            loaded_profile.data_dir.as_deref(),
            Some(explicit_dir.as_path())
        );

        let snap = reloaded.snapshot();
        let builtin_summary = snap
            .providers
            .iter()
            .find(|p| p.id == ProviderId::CODEX_APP_SERVER)
            .unwrap();
        assert!(builtin_summary.is_builtin);
        assert!(!builtin_summary.isolated_state);
        assert_eq!(builtin_summary.data_dir, None);

        let custom_summary = snap
            .providers
            .iter()
            .find(|p| p.id == "codex-app-server-2")
            .unwrap();
        assert!(!custom_summary.is_builtin);
        assert!(custom_summary.isolated_state);
        assert_eq!(
            custom_summary.data_dir.as_deref(),
            Some(explicit_dir.display().to_string().as_str())
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn relative_data_dir_override_normalizes_against_state_root() {
        let dir = std::env::temp_dir().join(format!("lg-rel-data-dir-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let reg =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();

        let id = ProviderId::try_new("codex-rel").unwrap();
        let mut profile =
            ProviderProfileConfig::builtin(id.clone(), ProviderDriverKind::CodexAppServer);
        profile.data_dir = Some(PathBuf::from("./codex-work"));

        // Even before upsert (e.g. hand-edited providers.json), resolved_data_dir resolves
        // relative paths stably against state_root.
        let expected = dir.join("codex-work");
        assert_eq!(reg.resolved_data_dir(&profile), Some(expected.clone()));
        assert!(expected.is_absolute());

        // Persisting via upsert_provider also stores the normalized absolute path.
        reg.upsert_provider(profile, None).unwrap();
        let persisted = reg.profile(&id).unwrap();
        assert_eq!(persisted.data_dir.as_deref(), Some(expected.as_path()));

        let reloaded =
            ProviderRegistry::load_from_dir(&dir, &ModelId::fallback_primary(), None).unwrap();
        assert_eq!(
            reloaded.resolved_data_dir(&reloaded.profile(&id).unwrap()),
            Some(expected)
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    fn agy_instance(id: &str) -> ProviderProfileConfig {
        ProviderProfileConfig::builtin(ProviderId::try_new(id).unwrap(), ProviderDriverKind::AgyAcp)
    }

    #[test]
    fn removing_an_instance_deletes_only_a_directory_of_its_own() {
        let root = std::env::temp_dir().join(format!("lg-settle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let reg =
            ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None).unwrap();
        // Signs the instance in: its directory exists and holds a token.
        let add = |profile: ProviderProfileConfig| {
            let dir = reg.resolved_data_dir(&profile).unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("token"), b"t").unwrap();
            reg.upsert_provider(profile.clone(), None).unwrap();
            (profile, dir)
        };
        let remove = |profile: &ProviderProfileConfig, delete: bool| {
            assert!(reg.remove_provider(&profile.id).unwrap());
            reg.settle_removed_state_dir(profile, delete).unwrap()
        };

        let (own, own_dir) = add(agy_instance("agy-own"));
        assert_eq!(
            remove(&own, true),
            Some(RemovedStateDir::Deleted(own_dir.clone()))
        );
        assert!(!own_dir.exists());

        let (kept, kept_dir) = add(agy_instance("agy-kept"));
        assert_eq!(
            remove(&kept, false),
            Some(RemovedStateDir::Kept(kept_dir.clone()))
        );
        assert!(kept_dir.join("token").exists());

        // A fork signs in with its source's directory: the source leaves it to the fork, and the
        // fork never deletes a directory that is not its own.
        let (source, source_dir) = add(agy_instance("agy-src"));
        let mut fork = agy_instance("agy-src-fork");
        fork.data_dir = Some(source_dir.clone());
        let (fork, _) = add(fork);
        assert_eq!(
            remove(&source, true),
            Some(RemovedStateDir::Shared {
                dir: source_dir.clone(),
                by: fork.id.clone()
            })
        );
        assert!(source_dir.join("token").exists());
        assert_eq!(
            remove(&fork, true),
            Some(RemovedStateDir::Custom(source_dir.clone()))
        );
        assert!(source_dir.join("token").exists());

        // Nor a directory named after another instance that the person pointed it at.
        let mut reused = agy_instance("agy-reused");
        reused.data_dir = Some(own_dir.clone());
        let (reused, _) = add(reused);
        assert_eq!(
            remove(&reused, true),
            Some(RemovedStateDir::Custom(own_dir.clone()))
        );
        assert!(own_dir.join("token").exists());

        // A directory of the person's choosing stays.
        let mut chosen = agy_instance("agy-chosen");
        chosen.data_dir = Some(root.join("chosen"));
        let (chosen, chosen_dir) = add(chosen);
        assert_eq!(
            remove(&chosen, true),
            Some(RemovedStateDir::Custom(chosen_dir.clone()))
        );
        assert!(chosen_dir.join("token").exists());

        // A built-in, an API instance and a directory that is not there leave nothing to settle.
        let builtin = reg.profile(&ProviderId::agy()).unwrap();
        assert_eq!(reg.settle_removed_state_dir(&builtin, true).unwrap(), None);
        let api = ProviderProfileConfig::builtin(
            ProviderId::try_new("openai-2").unwrap(),
            ProviderDriverKind::OpenAiResponses,
        );
        assert_eq!(reg.settle_removed_state_dir(&api, true).unwrap(), None);
        assert_eq!(
            reg.settle_removed_state_dir(&agy_instance("agy-never"), true)
                .unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_instance_directory_is_never_deleted_through_its_link() {
        let root = std::env::temp_dir().join(format!("lg-settle-link-{}", uuid::Uuid::new_v4()));
        let target = root.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("token"), b"t").unwrap();
        let reg =
            ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None).unwrap();
        let profile = agy_instance("agy-link");
        let link = reg.resolved_data_dir(&profile).unwrap();
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        reg.upsert_provider(profile.clone(), None).unwrap();
        assert!(reg.remove_provider(&profile.id).unwrap());
        assert_eq!(
            reg.settle_removed_state_dir(&profile, true).unwrap(),
            Some(RemovedStateDir::Custom(link.clone()))
        );
        assert!(target.join("token").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn multi_proxy_precedence_in_use_guard_and_disk_round_trip() {
        let root = std::env::temp_dir().join(format!("lg-multi-proxy-{}", uuid::Uuid::new_v4()));
        let legacy = ProxyUrl::try_new("http://127.0.0.1:7890").unwrap();
        let reg = ProviderRegistry::load_from_dir(
            &root,
            &ModelId::fallback_primary(),
            Some(legacy.clone()),
        )
        .unwrap();
        assert_eq!(reg.default_proxy(), Some(legacy.clone()));

        let hk_id = ProxyId::try_new("hk-edge").unwrap();
        assert!(
            reg.upsert_proxy_entry(
                ProxyUpsertInput {
                    id: hk_id.clone(),
                    name: Some("HK Edge".into()),
                    url: Some("http://alice:topsecret@10.0.0.2:7890".into()),
                    note: Some("primary".into()),
                },
                true,
                Some(true),
            )
            .unwrap()
        );
        let us_id = ProxyId::try_new("us-socks").unwrap();
        assert!(
            reg.upsert_proxy_entry(
                ProxyUpsertInput {
                    id: us_id.clone(),
                    name: Some("US SOCKS".into()),
                    url: Some("socks5://10.0.0.3:1080".into()),
                    note: None,
                },
                true,
                Some(false),
            )
            .unwrap()
        );

        let overview = reg.proxy_overview();
        assert_eq!(overview.default_proxy_id.as_deref(), Some("hk-edge"));
        assert_eq!(
            overview.default_proxy.as_deref(),
            Some("http://alice:***@10.0.0.2:7890")
        );
        let serialized = serde_json::to_string(&overview).unwrap();
        assert!(!serialized.contains("topsecret"));

        let openai = ProviderId::openai();
        let anthropic = ProviderId::anthropic();
        let gemini = ProviderId::gemini();
        // Unconfigured instances follow the active default proxy.
        assert_eq!(
            reg.effective_proxy_for(&reg.profile(&gemini).unwrap())
                .unwrap()
                .as_str(),
            "http://alice:topsecret@10.0.0.2:7890"
        );

        // Per-instance named binding, direct override, and custom inline URL.
        reg.set_provider_proxy(&openai, InstanceProxyAssignment::Named(us_id.clone()))
            .unwrap();
        reg.set_provider_proxy(&anthropic, InstanceProxyAssignment::Direct)
            .unwrap();
        assert_eq!(
            reg.effective_proxy_for(&reg.profile(&openai).unwrap())
                .unwrap()
                .as_str(),
            "socks5://10.0.0.3:1080"
        );
        assert_eq!(
            reg.effective_proxy_for(&reg.profile(&anthropic).unwrap()),
            None
        );

        // Deleting a bound proxy without `force` is refused with `ProxyInUse`.
        let err = reg.remove_proxy_entry(&us_id, false).unwrap_err();
        assert!(matches!(
            err,
            ProviderRegistryError::ProxyInUse { ref proxy_id, ref providers }
                if proxy_id == "us-socks" && providers == &vec!["openai".to_owned()]
        ));

        // Force-deleting unbinds `openai` back to following the default proxy and survives reload.
        assert!(reg.remove_proxy_entry(&us_id, true).unwrap());
        assert!(reg.reload_from_disk().unwrap());
        assert_eq!(reg.profile(&openai).unwrap().proxy_id, None);
        assert_eq!(
            reg.effective_proxy_for(&reg.profile(&openai).unwrap())
                .unwrap()
                .as_str(),
            "http://alice:topsecret@10.0.0.2:7890"
        );

        // Clearing default proxy without deleting saved proxies reverts unconfigured instances to direct.
        reg.set_default_proxy_id(None).unwrap();
        assert_eq!(reg.default_proxy(), None);
        assert_eq!(
            reg.effective_proxy_for(&reg.profile(&openai).unwrap()),
            None
        );
        assert_eq!(reg.proxy_overview().proxies.len(), 2);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A registry in a fresh state directory with `openai` bound to the saved proxy `us-socks`.
    fn registry_with_bound_proxy() -> (PathBuf, ProviderRegistry, ProxyId) {
        let root = std::env::temp_dir().join(format!("lg-proxy-save-{}", uuid::Uuid::new_v4()));
        let reg =
            ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None).unwrap();
        let us = ProxyId::try_new("us-socks").unwrap();
        reg.upsert_proxy_entry(
            ProxyUpsertInput {
                id: us.clone(),
                name: None,
                url: Some("socks5://10.0.0.3:1080".into()),
                note: None,
            },
            true,
            None,
        )
        .unwrap();
        reg.set_provider_proxy(
            &ProviderId::openai(),
            InstanceProxyAssignment::Named(us.clone()),
        )
        .unwrap();
        (root, reg, us)
    }

    fn state_files(root: &Path) -> [Option<Vec<u8>>; 2] {
        [files::PROVIDERS, files::PROXIES].map(|name| std::fs::read(root.join(name)).ok())
    }

    fn openai_proxy(reg: &ProviderRegistry) -> (Option<ProxyId>, Option<ProxyUrl>) {
        let profile = reg.profile(&ProviderId::openai()).unwrap();
        (profile.proxy_id.clone(), reg.effective_proxy_for(&profile))
    }

    fn assert_still_bound(root: &Path, reg: &ProviderRegistry, us: &ProxyId) {
        let socks = ProxyUrl::try_new("socks5://10.0.0.3:1080").unwrap();
        assert_eq!(openai_proxy(reg), (Some(us.clone()), Some(socks.clone())));
        assert!(reg.reload_from_disk().unwrap());
        assert_eq!(openai_proxy(reg), (Some(us.clone()), Some(socks)));
        assert!(reg.proxy_url_by_id(us).is_some());
        let leftovers: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn forced_proxy_delete_unbinds_before_deleting_and_a_failed_second_write_changes_nothing() {
        use crate::persist::fault::{self, Step};

        let (root, reg, us) = registry_with_bound_proxy();
        let before = state_files(&root);

        // The save's second file cannot be renamed into place. It is the deletion
        // (`proxies.json`): the unbinding (`providers.json`) went first, and is put back.
        let armed = fault::arm(&[(Step::Rename, None, 1)]);
        let err = reg.remove_proxy_entry(&us, true).unwrap_err();
        drop(armed);
        assert!(
            matches!(&err, ProviderRegistryError::Persist(PersistError::Rename { path, .. })
                if path.ends_with(files::PROXIES)),
            "{err:?}"
        );
        assert_eq!(state_files(&root), before);
        assert_still_bound(&root, &reg, &us);

        // A second file that cannot even be written stops the save before any file changes.
        let armed = fault::arm(&[(Step::Stage, None, 1)]);
        let err = reg.remove_proxy_entry(&us, true).unwrap_err();
        drop(armed);
        assert!(
            matches!(
                err,
                ProviderRegistryError::Persist(PersistError::WriteTemp { .. })
            ),
            "{err:?}"
        );
        assert_eq!(state_files(&root), before);
        assert_still_bound(&root, &reg, &us);

        // Without a fault the same delete goes through, and reloads as it was reported.
        assert!(reg.remove_proxy_entry(&us, true).unwrap());
        assert!(reg.reload_from_disk().unwrap());
        assert_eq!(openai_proxy(&reg), (None, None));
        assert_eq!(reg.proxy_url_by_id(&us), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_save_that_cannot_restore_still_leaves_no_profile_naming_a_deleted_proxy() {
        use crate::persist::fault::{self, Step};

        let (root, reg, us) = registry_with_bound_proxy();
        // The save's second file cannot be renamed into place, and putting `providers.json`
        // back fails too (its second write: the first is the unbinding itself).
        let armed = fault::arm(&[
            (Step::Rename, None, 1),
            (Step::Stage, Some(files::PROVIDERS), 1),
        ]);
        let err = reg.remove_proxy_entry(&us, true).unwrap_err();
        drop(armed);
        assert!(
            matches!(&err, ProviderRegistryError::Persist(PersistError::Restore { path, source, .. })
                if path.ends_with(files::PROVIDERS)
                    && matches!(**source, PersistError::Rename { .. })),
            "{err:?}"
        );
        // The running registry still reports the binding it had: the save failed.
        assert_eq!(openai_proxy(&reg).0, Some(us.clone()));
        // On disk `openai` was unbound before the proxy would have gone, so the files agree:
        // the proxy is still saved and nothing names it.
        assert!(reg.reload_from_disk().unwrap());
        assert_eq!(openai_proxy(&reg), (None, None));
        assert!(reg.proxy_url_by_id(&us).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}
