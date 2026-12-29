//! `providers.json` + `credentials.json` registry, request routing and session pinning.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use liftgate_agy_catalogs::AgyCatalogs;
use liftgate_proxy_registry::{ProxyRegistryConfig, ProxyRegistryError, ProxyView};
use liftgate_state_file::StateFileError;
use liftgate_types::acp::AvailableModel;
use liftgate_types::canonical::{CanonicalMessage, CanonicalPart};
use liftgate_types::config::{ModelId, ProxyId, ProxyUrl};
use liftgate_types::provider::{
    ApiKeySource, OptimizationMode, OptimizationPolicy, ProviderCapabilities, ProviderDriverKind,
    ProviderId, ProviderModelEntry, ProviderProfileConfig, ProviderRegistryConfig,
    ProviderRouteSource, ProxyChoice,
};
use liftgate_types::telemetry::{
    ClaudeCodeStatus, ProviderLaunchModel, ProviderReadiness, ProviderTelemetrySummary,
};
use serde::{Deserialize, Serialize};

use crate::continuation::{
    AnthropicThinkingCache, ThoughtSignatureCache, collect_signatures_for, restore_thinking_into,
};
use crate::conversation::{ConversationTracker, ConversationTurn};
use crate::error::ProviderRegistryError;
use crate::files;
use crate::persist::{PersistError, read_json_strict, write_json_private};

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
    /// Only the loopback account flow can create a fixed login reference.
    LinkAccount,
}

#[derive(Debug, Clone)]
struct RegistryInner {
    config: ProviderRegistryConfig,
    /// Only for in-flight catalog writers. Never persisted or derived from credentials.
    catalog_clock: u64,
    catalog_generations: HashMap<ProviderId, u64>,
    claude_sessions: HashMap<ProviderId, ClaudeCodeStatus>,
    credentials: StoredCredentialsFile,
    proxies: ProxyRegistryConfig,
    providers_path: Option<PathBuf>,
    credentials_path: Option<PathBuf>,
    proxies_path: Option<PathBuf>,
    /// The default proxy this process was started with (`--agy-proxy`, `AGY_PROXY`; `Some(None)`
    /// for none), in place of the saved one until a default is chosen again.
    startup_proxy: Option<Option<ProxyUrl>>,
}

impl RegistryInner {
    /// One comparison for retiring live sessions, invalidating discovery,
    /// and committing a test after another writer may have edited the file.
    fn launch_changed(&self, next: &Self, profile: &ProviderProfileConfig) -> bool {
        let id = &profile.id;
        self.config.get(id).is_none_or(|old| {
            old.driver != profile.driver
                || old.enabled != profile.enabled
                || old.data_dir != profile.data_dir
                || old.local_account != profile.local_account
                || old.cli_default_state != profile.cli_default_state
                || old.auth != profile.auth
                || old.command != profile.command
                || old.command_args != profile.command_args
                || old.native_code_mode() != profile.native_code_mode()
                || old.endpoint != profile.endpoint
                || self.effective_proxy(old) != next.effective_proxy(profile)
                || self.credentials.keys.get(id.as_str()) != next.credentials.keys.get(id.as_str())
        })
    }

    fn catalog_generation(&self, id: &ProviderId) -> u64 {
        self.catalog_generations
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    fn advance_catalog(&mut self, id: &ProviderId) {
        self.claude_sessions.remove(id);
        self.catalog_clock = self.catalog_clock.wrapping_add(1);
        self.catalog_generations
            .insert(id.clone(), self.catalog_clock);
    }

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
            ApiKeySource::None
                if p.driver.uses_isolated_state_dir()
                    || liftgate_provider_instances::grok_bot_uses_desktop_sign_in(p) =>
            {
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
        self.check_local_account(&profile)?;
        let optimization = optimization
            .or_else(|| profile.optimization.clone())
            .unwrap_or_else(|| self.config.optimization.clone());
        Ok(ResolvedProvider {
            catalog_generation: self.catalog_generation(id),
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
        if profile.local_account.is_some() {
            return self.check_local_account(profile).is_ok();
        }
        match &profile.auth {
            // A CLI or Grok Bot.app keeps its own sign-in, which is only asked when used. Any
            // other Grok Bot instance needs a sign-in of its own, and a Codex instance a key for a
            // server other than OpenAI's.
            ApiKeySource::None => {
                profile.codex_base_url().is_none()
                    && (profile.driver != ProviderDriverKind::GrokBot
                        || liftgate_provider_instances::grok_bot_uses_desktop_sign_in(profile))
            }
            ApiKeySource::Env { .. } | ApiKeySource::Stored => {
                resolve_api_key(&profile.id, &profile.auth, &self.credentials.keys).is_some()
            }
        }
    }

    fn effective_proxy(&self, profile: &ProviderProfileConfig) -> Option<ProxyUrl> {
        match profile.proxy_choice() {
            ProxyChoice::Direct => None,
            ProxyChoice::Url(url) => Some(url),
            // A saved proxy deleted from the file by hand leaves the default in its place.
            ProxyChoice::Saved(id) => self
                .proxies
                .get(&id)
                .map(|entry| entry.url.clone())
                .or_else(|| self.default_proxy()),
            ProxyChoice::Default => self.default_proxy(),
        }
    }

    fn default_proxy(&self) -> Option<ProxyUrl> {
        match &self.startup_proxy {
            Some(started_with) => started_with.clone(),
            None => self.proxies.default_url().cloned(),
        }
    }

    /// Moves the instances that use saved proxy `id` to the default proxy; while any do, only
    /// when `force`.
    fn release_proxy(&mut self, id: &ProxyId, force: bool) -> Result<(), ProviderRegistryError> {
        if self.proxies.get(id).is_none() {
            return Err(ProxyRegistryError::Unknown { id: id.clone() }.into());
        }
        let instances: Vec<String> = self
            .config
            .providers
            .iter()
            .filter(|p| uses_saved_proxy(p, id))
            .map(|p| p.id.as_str().to_owned())
            .collect();
        if !instances.is_empty() && !force {
            return Err(ProxyRegistryError::InUse {
                id: id.clone(),
                instances,
            }
            .into());
        }
        for profile in &mut self.config.providers {
            if uses_saved_proxy(profile, id) {
                profile.set_proxy_choice(ProxyChoice::Default);
            }
        }
        Ok(())
    }

    /// `choice` as instance `id` stores it: a saved proxy must exist, and the instance's own
    /// address sent back with its password masked keeps it ([`ProxyUrl::edited_to`]).
    fn checked_proxy_choice(
        &self,
        id: &ProviderId,
        choice: ProxyChoice,
    ) -> Result<ProxyChoice, ProviderRegistryError> {
        match choice {
            ProxyChoice::Saved(proxy) if self.proxies.get(&proxy).is_none() => {
                Err(ProxyRegistryError::Unknown { id: proxy }.into())
            }
            ProxyChoice::Url(url) => Ok(ProxyChoice::Url(
                match self.config.get(id).and_then(|p| p.proxy.as_ref()) {
                    Some(stored) => stored.edited_to(url).map_err(ProxyRegistryError::from)?,
                    None => url,
                },
            )),
            choice @ (ProxyChoice::Default | ProxyChoice::Direct | ProxyChoice::Saved(_)) => {
                Ok(choice)
            }
        }
    }

    fn providers_write(&self) -> Option<(PathBuf, ProviderRegistryConfig)> {
        self.providers_path
            .clone()
            .map(|path| (path, self.config.clone()))
    }

    fn credentials_write(&self) -> Option<(PathBuf, StoredCredentialsFile)> {
        self.credentials_path
            .clone()
            .map(|path| (path, self.credentials.clone()))
    }

    fn proxies_write(&self) -> Option<(PathBuf, ProxyRegistryConfig)> {
        self.proxies_path
            .clone()
            .map(|path| (path, self.proxies.clone()))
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

    fn check_local_account(
        &self,
        p: &ProviderProfileConfig,
    ) -> Result<Option<PathBuf>, ProviderRegistryError> {
        if p.driver == ProviderDriverKind::ClaudeCode
            && (p.auth != ApiKeySource::None
                || p.cli_default_state
                || p.local_account.is_some()
                || !p.command_args.is_empty()
                || p.endpoint.is_some())
        {
            return Err(ProviderRegistryError::ClaudeCodeIsolation);
        }
        // An explicitly chosen instance root is supported. Unlike a fork
        // of another CLI, Claude cannot share a subscription directory.
        if p.driver == ProviderDriverKind::ClaudeCode
            && let Some(dir) = self.resolved_data_dir(p)
            && self.config.providers.iter().any(|other| {
                other.id != p.id
                    && other.driver == p.driver
                    && self.resolved_data_dir(other).is_some_and(|used| {
                        used == dir
                            || ((p.explicit_data_dir().is_some()
                                || other.explicit_data_dir().is_some())
                                && canonical_path(&used) == canonical_path(&dir))
                    })
            })
        {
            return Err(ProviderRegistryError::ClaudeCodeIsolation);
        }
        if p.local_account.is_none() {
            return Ok(None);
        }
        if !p.driver.uses_isolated_state_dir()
            || p.cli_default_state
            || p.auth != ApiKeySource::None
            || p.data_dir.is_some()
            || p.command.is_some()
            || !p.command_args.is_empty()
            || p.endpoint.as_deref() != p.driver.default_endpoint()
            || ProviderId::is_builtin_id_or_alias(p.id.as_str())
        {
            return Err(ProviderRegistryError::LocalAccountBinding);
        }
        let dir = self.resolved_data_dir(p);
        if (p.driver == ProviderDriverKind::AgyAcp
            && !liftgate_provider_instances::ISOLATES_SIGN_IN)
            || !dir
                .as_deref()
                .is_some_and(liftgate_provider_instances::account_dir_available)
        {
            return Err(ProviderRegistryError::LocalAccountUnavailable);
        }
        Ok(dir)
    }

    fn resolved_data_dir(&self, profile: &ProviderProfileConfig) -> Option<PathBuf> {
        if let Some(id) = &profile.local_account {
            return liftgate_provider_instances::local_account_dir(
                &self.state_root()?,
                profile.driver,
                id,
            );
        }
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
    /// Captured under the same lock as the profile and account.
    pub catalog_generation: u64,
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

/// `GET /api/proxies`: the saved proxies, passwords masked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProxyOverview {
    pub default_proxy_id: Option<ProxyId>,
    /// The default the gateway was started with (`--agy-proxy`, `AGY_PROXY`; `direct` for none),
    /// masked. It stands in for the saved default until a default is chosen again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_proxy: Option<String>,
    pub proxies: Vec<ProxyView>,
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
    /// Model lists discovered live from providers' model endpoints. Only Antigravity's are
    /// kept over a restart ([`Self::flush_agy_catalogs`]).
    discovered: RwLock<HashMap<ProviderId, Vec<ProviderModelEntry>>>,
    /// The Antigravity lists as the state file has them.
    saved_agy_catalogs: Mutex<AgyCatalogs>,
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

/// Held while the state files are read, changed and written. Closing the file releases the
/// advisory lock.
struct FilesLock<'a> {
    _in_process: MutexGuard<'a, ()>,
    _across_processes: Option<std::fs::File>,
}

impl ProviderRegistry {
    /// Builds a registry that never touches disk (tests and embedded use).
    #[must_use]
    pub fn in_memory(config: ProviderRegistryConfig, default_proxy: Option<ProxyUrl>) -> Self {
        Self {
            file_mutation: Mutex::default(),
            inner: RwLock::new(RegistryInner {
                catalog_clock: 0,
                catalog_generations: HashMap::new(),
                claude_sessions: HashMap::new(),
                config: config.normalized(),
                credentials: StoredCredentialsFile::default(),
                proxies: ProxyRegistryConfig::default(),
                providers_path: None,
                credentials_path: None,
                proxies_path: None,
                startup_proxy: default_proxy.map(Some),
            }),
            discovered: RwLock::new(HashMap::new()),
            saved_agy_catalogs: Mutex::default(),
            conversations: Mutex::new(ConversationTracker::default()),
            thought_signatures: Mutex::new(ThoughtSignatureCache::default()),
            anthropic_thinking: Mutex::new(AnthropicThinkingCache::default()),
        }
    }

    /// Loads `providers.json`, `credentials.json` and `proxies.json` from `state_dir` (built-in
    /// defaults when absent; `legacy_proxy`, the `agy_proxy` setting of earlier versions, seeds
    /// `proxies.json`). A present but unparsable file is an error, never silently replaced.
    pub fn load_from_dir(
        state_dir: &Path,
        fallback_agy_model: &ModelId,
        legacy_proxy: Option<ProxyUrl>,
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
        let proxies = match read_json_strict::<ProxyRegistryConfig>(&proxies_path)? {
            Some(cfg) => cfg.normalized(),
            None => ProxyRegistryConfig::from_legacy(legacy_proxy)?,
        };
        let saved = AgyCatalogs::load(&state_dir.join(files::AGY_CATALOGS));
        let discovered = config
            .providers
            .iter()
            .filter_map(|profile| Some((profile.id.clone(), saved.models(profile)?)))
            .collect();
        Ok(Self {
            file_mutation: Mutex::default(),
            inner: RwLock::new(RegistryInner {
                catalog_clock: 0,
                catalog_generations: HashMap::new(),
                claude_sessions: HashMap::new(),
                config,
                credentials,
                proxies,
                providers_path: Some(providers_path),
                credentials_path: Some(credentials_path),
                proxies_path: Some(proxies_path),
                startup_proxy: None,
            }),
            discovered: RwLock::new(discovered),
            saved_agy_catalogs: Mutex::new(saved),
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

    /// Serializes this process's readers and writers of `providers.json` / `credentials.json`
    /// / `proxies.json`, without blocking readers of the in-memory state. Files are replaced
    /// atomically, so reading them needs no lock across processes.
    fn lock_files(&self) -> MutexGuard<'_, ()> {
        lock(&self.file_mutation)
    }

    /// [`Self::lock_files`] for a change, plus the advisory lock every process takes for its
    /// changes. When that cannot be taken the change is refused, never made unserialized.
    fn lock_files_for_change(&self) -> Result<FilesLock<'_>, ProviderRegistryError> {
        let in_process = self.lock_files();
        let Some(root) = self.read_guard().state_root() else {
            return Ok(FilesLock {
                _in_process: in_process,
                _across_processes: None,
            });
        };
        std::fs::create_dir_all(&root).map_err(|source| PersistError::CreateDir {
            path: root.clone(),
            source,
        })?;
        let path = root.join(files::LOCK);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .and_then(|file| file.lock().map(|()| file))
            .map_err(|source| PersistError::Lock { path, source })?;
        Ok(FilesLock {
            _in_process: in_process,
            _across_processes: Some(file),
        })
    }

    /// Applies `change` to the newest on-disk state while holding the file lock, writes what
    /// changed and only then publishes it. An edit another process saved since the last load is
    /// kept, a failed write leaves the running registry unchanged, and a state file that no
    /// longer parses is reported instead of being overwritten.
    fn commit<T>(
        &self,
        change: impl FnOnce(&mut RegistryInner) -> Result<T, ProviderRegistryError>,
    ) -> Result<T, ProviderRegistryError> {
        let _files = self.lock_files_for_change()?;
        let mut next = self.read_guard().clone();
        if let Some(path) = &next.providers_path
            && let Some(config) = read_json_strict::<ProviderRegistryConfig>(path)?
        {
            next.config = config.normalized();
        }
        if let Some(path) = &next.credentials_path {
            // As on reload: a deleted vault holds no keys.
            next.credentials = read_json_strict::<StoredCredentialsFile>(path)?.unwrap_or_default();
        }
        // Proxies seeded from the earlier `agy_proxy` are saved with the first change, so that
        // instances can name them.
        let mut proxies_unsaved = false;
        if let Some(path) = &next.proxies_path {
            match read_json_strict::<ProxyRegistryConfig>(path)? {
                Some(proxies) => next.proxies = proxies.normalized(),
                None => proxies_unsaved = next.proxies != ProxyRegistryConfig::default(),
            }
        }
        let (config, credentials, proxies) = (
            next.config.clone(),
            next.credentials.clone(),
            next.proxies.clone(),
        );
        let out = change(&mut next)?;
        if next.credentials != credentials {
            persist(next.credentials_write())?;
        }
        if next.config != config {
            persist(next.providers_write())?;
        }
        if next.proxies != proxies || proxies_unsaved {
            persist(next.proxies_write())?;
        }
        self.replace_state(next, |_| {});
        Ok(out)
    }

    /// Re-reads `providers.json` / `credentials.json` / `proxies.json` after an out-of-process edit
    /// (`lg provider`). Returns `Ok(false)` for in-memory registries; on a corrupt file the current
    /// state is kept.
    pub fn reload_from_disk(&self) -> Result<bool, ProviderRegistryError> {
        self.reload_changes().map(|changes| changes.is_some())
    }

    /// Return just the retired launch identities. Collect them under the
    /// registry lock, then let the caller close their sessions outside it.
    pub fn reload_changes(&self) -> Result<Option<Vec<ProviderId>>, ProviderRegistryError> {
        let _files = self.lock_files();
        let (prov_path, cred_path, prox_path) = {
            let guard = self.read_guard();
            let Some(prov_path) = guard.providers_path.clone() else {
                return Ok(None);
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
        let mut next = self.read_guard().clone();
        if let Some(cfg) = config {
            next.config = cfg.normalized();
        }
        next.credentials = credentials.unwrap_or_default();
        if let Some(px) = proxies {
            next.proxies = px.normalized();
        }
        let mut retired = Vec::new();
        self.replace_state(next, |id| retired.push(id.clone()));
        Ok(Some(retired))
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

    /// A CLI login changes all forks using the same state directory.
    /// Equal API keys in separate vault entries change independently.
    #[must_use]
    pub fn signed_in_instances(&self, id: &ProviderId) -> Vec<ProviderId> {
        let guard = self.read_guard();
        let Some(profile) = guard.config.get(id) else {
            return Vec::new();
        };
        let mut affected = vec![id.clone()];
        if matches!(profile.auth, ApiKeySource::None)
            && let Some(login) = guard.sign_in(profile, guard.resolved_data_dir(profile).as_deref())
        {
            for candidate in &guard.config.providers {
                if &candidate.id != id
                    && candidate.driver == profile.driver
                    && matches!(candidate.auth, ApiKeySource::None)
                    && guard
                        .sign_in(candidate, guard.resolved_data_dir(candidate).as_deref())
                        .as_ref()
                        == Some(&login)
                {
                    affected.push(candidate.id.clone());
                }
            }
        }
        affected
    }

    #[must_use]
    pub fn resolved_data_dir(&self, profile: &ProviderProfileConfig) -> Option<PathBuf> {
        self.read_guard().resolved_data_dir(profile)
    }

    /// Resolve at launch time. A moved or replaced local login must never be
    /// recreated as a blank home or silently fall back to the system login.
    pub fn checked_data_dir(
        &self,
        profile: &ProviderProfileConfig,
    ) -> Result<Option<PathBuf>, ProviderRegistryError> {
        let guard = self.read_guard();
        if let Some(dir) = guard.check_local_account(profile)? {
            return Ok(Some(dir));
        }
        Ok(guard.resolved_data_dir(profile))
    }

    #[must_use]
    pub fn effective_proxy_for(&self, profile: &ProviderProfileConfig) -> Option<ProxyUrl> {
        self.read_guard().effective_proxy(profile)
    }

    /// The outbound proxy instances without one of their own use.
    #[must_use]
    pub fn default_proxy(&self) -> Option<ProxyUrl> {
        self.read_guard().default_proxy()
    }

    /// The default proxy saved in `proxies.json`, whatever this process was started with.
    #[must_use]
    pub fn saved_default_proxy(&self) -> Option<ProxyUrl> {
        self.read_guard().proxies.default_url().cloned()
    }

    /// Uses `proxy` (`None`: no proxy) as the default for this process only, in place of the
    /// saved one, until a default is chosen again (`--agy-proxy`, `AGY_PROXY`).
    pub fn set_startup_proxy(&self, proxy: Option<ProxyUrl>) {
        self.write_guard().startup_proxy = Some(proxy);
    }

    /// Makes the saved proxy with address `url` the default, saving it first when new; `None`
    /// leaves no default (`PUT /api/settings/proxy`, `lg proxy <url|off>`).
    pub fn set_default_proxy_url(
        &self,
        url: Option<ProxyUrl>,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            next.proxies.set_default_url(url)?;
            next.startup_proxy = None;
            Ok(())
        })
    }

    /// Makes saved proxy `id` the default; `None` leaves no default.
    pub fn set_default_proxy_id(&self, id: Option<&ProxyId>) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            next.proxies.set_default(id)?;
            next.startup_proxy = None;
            Ok(())
        })
    }

    /// Saves a new proxy under `id`, or under an ID made from `name`.
    pub fn create_proxy(
        &self,
        id: Option<ProxyId>,
        name: &str,
        url: ProxyUrl,
    ) -> Result<ProxyId, ProviderRegistryError> {
        self.commit(|next| Ok(next.proxies.create(id, name, url)?))
    }

    /// Renames saved proxy `id` and/or changes its address.
    pub fn update_proxy(
        &self,
        id: &ProxyId,
        name: Option<&str>,
        url: Option<ProxyUrl>,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| Ok(next.proxies.update(id, name, url)?))
    }

    /// Deletes saved proxy `id`. While instances use it this is refused, unless `force` moves
    /// them to the default proxy. They move first and that is saved before the proxy goes: a
    /// failure in between leaves an unused proxy, never an instance pointing at a missing one.
    pub fn remove_proxy(&self, id: &ProxyId, force: bool) -> Result<(), ProviderRegistryError> {
        self.commit(|next| next.release_proxy(id, force))?;
        self.commit(|next| {
            next.release_proxy(id, force)?;
            Ok(next.proxies.remove(id)?)
        })
    }

    /// The address of saved proxy `id` with its credentials, to test it. Never sent to a client.
    #[must_use]
    pub fn proxy_url(&self, id: &ProxyId) -> Option<ProxyUrl> {
        self.read_guard().proxies.get(id).map(|e| e.url.clone())
    }

    #[must_use]
    pub fn proxy_overview(&self) -> ProxyOverview {
        let guard = self.read_guard();
        ProxyOverview {
            default_proxy_id: guard.proxies.default_id().cloned(),
            startup_proxy: guard.startup_proxy.as_ref().map(|started_with| {
                started_with.as_ref().map_or_else(
                    || "direct".to_owned(),
                    |p| p.redacted_display().into_owned(),
                )
            }),
            proxies: guard.proxies.views(),
        }
    }

    /// Sets how instance `id` reaches its upstream.
    pub fn set_provider_proxy(
        &self,
        id: &ProviderId,
        choice: ProxyChoice,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            let choice = next.checked_proxy_choice(id, choice)?;
            next.config
                .get_mut(id)
                .ok_or_else(|| unknown_provider(id))?
                .set_proxy_choice(choice);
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
        self.read_guard().config.effective_active().clone()
    }

    /// Background work needs an explicit selection. Request routing still
    /// uses the fallback provider when no selection has been saved.
    #[must_use]
    pub fn configured_for_discovery(&self, profile: &ProviderProfileConfig) -> bool {
        profile.chosen_for_routing(self.read_guard().config.active_provider.as_ref())
            || profile.has_discovery_settings()
    }

    /// Records that `id` passed a sign-in or connection test at `now_ms`. Every pass is
    /// recorded, so a sign-in failure's cooldown ends with the next one. Whether it wrote.
    pub fn mark_verified(
        &self,
        id: &ProviderId,
        generation: u64,
        now_ms: u64,
    ) -> Result<bool, ProviderRegistryError> {
        if self
            .profile(id)
            .is_none_or(|p| p.verified_ms.is_some_and(|at| at >= now_ms))
        {
            return Ok(false);
        }
        self.commit(|next| {
            // The file lock covers the reload and this comparison. A saved
            // replacement must not inherit the previous account's test.
            let current = self.read_guard();
            if current.catalog_generation(id) != generation
                || next
                    .config
                    .get(id)
                    .is_none_or(|p| current.launch_changed(next, p))
            {
                return Ok(false);
            }
            let profile = next
                .config
                .get_mut(id)
                .ok_or_else(|| unknown_provider(id))?;
            profile.verified_ms = Some(profile.verified_ms.map_or(now_ms, |at| at.max(now_ms)));
            Ok(true)
        })
    }

    /// The instances automatic pools take in, in order: ready instances the person chose — the
    /// active one, the ones they added, ones holding a stored key, and built-ins that passed a
    /// test. A built-in that only finds a key in the environment, or a CLI nobody signed in to,
    /// stays out (a graph can still name it).
    #[must_use]
    pub fn automatic_instances(&self) -> Vec<ProviderId> {
        let guard = self.read_guard();
        let active = guard.config.effective_active();
        guard
            .config
            .providers
            .iter()
            .filter(|p| {
                guard.readiness(p) == ProviderReadiness::Ready && p.chosen_for_routing(Some(active))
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
            next.config.active_provider = Some(id.clone());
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
            let is_active = next.config.effective_active() == id;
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
            next.check_local_account(&fork)?;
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
    ///
    /// A key does not follow to another server ([`ProviderProfileConfig::keeps_key_of`]): with
    /// `None` the stored one is removed, and a variable counts only if `profile` names a new one.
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

    /// Binds one verified local login. A subsequent switch of either native
    /// client has no effect on this instance. Forks retain the same reference.
    pub fn create_linked_provider(
        &self,
        profile: ProviderProfileConfig,
    ) -> Result<bool, ProviderRegistryError> {
        if profile.local_account.is_none() {
            return Err(ProviderRegistryError::LocalAccountBinding);
        }
        self.write_profile(profile, None, Write::LinkAccount)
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
                Write::Create | Write::LinkAccount => next.can_create(&profile)?,
                Write::CreateSignedIn => !next.id_taken(&profile.id),
            };
            if !free {
                return Ok(false);
            }
            if !profile.enabled && &profile.id == next.config.effective_active() {
                return Err(ProviderRegistryError::ActiveProviderCannotBeDisabled {
                    provider_id: profile.id.as_str().to_owned(),
                });
            }
            let proxy = next.checked_proxy_choice(&profile.id, profile.proxy_choice())?;
            profile.set_proxy_choice(proxy);
            if let Some(explicit) = profile.explicit_data_dir() {
                profile.data_dir = Some(next.normalize_explicit_data_dir(explicit));
            }
            if !profile.endpoint_fits() {
                return Err(ProviderRegistryError::EndpointUnsupported {
                    driver: profile.driver.display_name(),
                });
            }
            profile.drop_idle_endpoint();
            let old = next.config.get(&profile.id);
            let keeps_key = old.is_none_or(|old| profile.keeps_key_of(old));
            if !keeps_key
                && secret.is_none()
                && matches!(profile.auth, ApiKeySource::Env { .. })
                && old.is_some_and(|old| old.auth == profile.auth)
            {
                profile.auth = ApiKeySource::Stored;
            }
            let prior_link = old.and_then(|p| p.local_account.as_ref());
            // General profile editors may change models and proxies, never
            // choose a native login, replace its command or overwrite its keys.
            if (mode != Write::LinkAccount && prior_link != profile.local_account.as_ref())
                || (profile.local_account.is_some()
                    && (old.is_some_and(|p| p.driver != profile.driver) || secret.is_some()))
                || next.state_root().is_some_and(|root| {
                    let accounts = root.join("accounts");
                    let reserved = |dir: &Path| {
                        dir.starts_with(&accounts)
                            || canonical_path(dir).starts_with(canonical_path(&accounts))
                    };
                    profile.explicit_data_dir().is_some_and(reserved)
                        || liftgate_provider_instances::absolute_agy_state_dirs(&profile)
                            .any(|dir| reserved(&clean_lexical_path(dir)))
                })
            {
                return Err(ProviderRegistryError::LocalAccountBinding);
            }
            if profile.driver == ProviderDriverKind::ClaudeCode
                && secret.as_deref().is_some_and(|s| !s.trim().is_empty())
            {
                return Err(ProviderRegistryError::ClaudeCodeIsolation);
            }
            next.check_local_account(&profile)?;
            let id = profile.id.as_str().to_owned();
            next.config.upsert(profile);
            if let Some(secret) = secret {
                let trimmed = secret.trim();
                if trimmed.is_empty() {
                    next.credentials.keys.remove(&id);
                } else {
                    next.credentials.keys.insert(id, trimmed.to_owned());
                }
            } else if !keeps_key {
                next.credentials.keys.remove(&id);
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

    /// Signs the existing instance `id` in: sets its key source to `auth` and, as in
    /// [`Self::upsert_provider`], its stored secret. The rest of the profile stays as it is now,
    /// so edits made while the sign-in ran are kept; an instance removed meanwhile is an error.
    pub fn set_sign_in(
        &self,
        id: &ProviderId,
        auth: ApiKeySource,
        secret: Option<String>,
    ) -> Result<(), ProviderRegistryError> {
        self.commit(|next| {
            let mut profile = next
                .config
                .get(id)
                .cloned()
                .ok_or_else(|| unknown_provider(id))?;
            if profile.local_account.is_some() {
                return Err(ProviderRegistryError::LocalAccountBinding);
            }
            profile.auth = auth;
            if profile.driver == ProviderDriverKind::ClaudeCode {
                if secret.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    return Err(ProviderRegistryError::ClaudeCodeIsolation);
                }
                next.check_local_account(&profile)?;
            }
            next.config.upsert(profile);
            match secret.as_deref().map(str::trim) {
                Some("") => {
                    next.credentials.keys.remove(id.as_str());
                }
                Some(trimmed) => {
                    next.credentials
                        .keys
                        .insert(id.as_str().to_owned(), trimmed.to_owned());
                }
                None => {}
            }
            Ok(())
        })
    }

    /// Makes `primary` and `fast` the models of `id` while it still has the ones its driver came
    /// with: an instance whose sign-in serves other models than the driver's defaults (a Pi signed
    /// in to Claude rather than Gemini) works without editing, and a model the person chose stays.
    /// Whether anything changed.
    pub fn adopt_default_models(
        &self,
        id: &ProviderId,
        primary: ModelId,
        fast: ModelId,
    ) -> Result<bool, ProviderRegistryError> {
        let factory = |p: &ProviderProfileConfig| {
            p.default_model.as_str() == p.driver.default_primary_model()
                && p.fast_model.as_ref().map(ModelId::as_str) == Some(p.driver.default_fast_model())
                && p.title_model.as_ref().map(ModelId::as_str)
                    == Some(p.driver.default_title_model())
        };
        if self
            .profile(id)
            .is_none_or(|p| !factory(&p) || p.default_model == primary)
        {
            return Ok(false);
        }
        self.commit(|next| {
            let profile = next
                .config
                .get_mut(id)
                .ok_or_else(|| unknown_provider(id))?;
            // Read again under the lock: an edit made meanwhile wins.
            if !factory(profile) {
                return Ok(false);
            }
            profile.default_model = primary;
            profile.title_model = Some(fast.clone());
            profile.fast_model = Some(fast);
            Ok(true)
        })
    }

    /// Replaces `id`'s stored secret with `new` (its sign-in, renewed) only while `id` still signs
    /// in with the stored secret `expected_old`: a sign-in, logout or removal since then wins.
    /// Instances sharing that sign-in (forks holding a copy of it) get `new` too. Whether `id`'s
    /// secret is `new` now.
    pub fn replace_stored_secret(
        &self,
        id: &ProviderId,
        expected_old: &str,
        new: String,
    ) -> Result<bool, ProviderRegistryError> {
        let (expected_old, new) = (expected_old.trim(), new.trim());
        if expected_old.is_empty() || new.is_empty() {
            return Ok(false);
        }
        self.commit(|next| {
            let holds = |p: &ProviderProfileConfig, value: &str| {
                p.auth == ApiKeySource::Stored
                    && next
                        .credentials
                        .keys
                        .get(p.id.as_str())
                        .is_some_and(|key| key.trim() == value)
            };
            // A fork holding a copy of the sign-in may have stored this renewal already.
            if next.config.get(id).is_some_and(|p| holds(p, new)) {
                return Ok(true);
            }
            let holds_old = |p: &ProviderProfileConfig| holds(p, expected_old);
            if !next.config.get(id).is_some_and(holds_old) {
                return Ok(false);
            }
            let sharing: Vec<_> = next
                .config
                .providers
                .iter()
                .filter(|p| holds_old(p))
                .map(|p| p.id.as_str().to_owned())
                .collect();
            for sharer in sharing {
                next.credentials.keys.insert(sharer, new.to_owned());
            }
            Ok(true)
        })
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
    /// CLI's default state), a login managed in Local accounts, or a directory
    /// that does not exist.
    pub fn settle_removed_state_dir(
        &self,
        removed: &ProviderProfileConfig,
        delete: bool,
    ) -> Result<Option<RemovedStateDir>, ProviderRegistryError> {
        // The selector owns the login. Exclude its private home even from
        // the removal report, including when another instance still uses it.
        if removed.local_account.is_some()
            || ProviderId::is_builtin_id_or_alias(removed.id.as_str())
        {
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

    /// Names alone are safe for the local account list. No command, credential
    /// or provider settings cross the account boundary.
    #[must_use]
    pub fn linked_instances(
        &self,
    ) -> BTreeMap<liftgate_types::provider::LocalAccountId, Vec<ProviderId>> {
        let mut links = BTreeMap::<_, Vec<_>>::new();
        for profile in &self.read_guard().config.providers {
            if let Some(account) = &profile.local_account {
                links
                    .entry(account.clone())
                    .or_default()
                    .push(profile.id.clone());
            }
        }
        links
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

    // Lock order is always registry, then discovered models. A concurrent CLI
    // sign-in can advance the generation while a file edit is being persisted.
    fn replace_state(&self, mut next: RegistryInner, mut retire: impl FnMut(&ProviderId)) {
        let mut previous = self.write_guard();
        next.catalog_clock = previous.catalog_clock;
        next.claude_sessions = std::mem::take(&mut previous.claude_sessions);
        next.claude_sessions
            .retain(|id, _| next.config.get(id).is_some());
        next.catalog_generations = std::mem::take(&mut previous.catalog_generations);
        next.catalog_generations
            .retain(|id, _| next.config.get(id).is_some());
        for old in &previous.config.providers {
            if next.config.get(&old.id).is_none() {
                retire(&old.id);
                self.set_discovered_models(&old.id, Vec::new());
            }
        }
        for profile in &next.config.providers {
            let id = &profile.id;
            if previous.launch_changed(&next, profile) {
                retire(id);
                next.claude_sessions.remove(id);
                next.catalog_clock = next.catalog_clock.wrapping_add(1);
                next.catalog_generations
                    .insert(id.clone(), next.catalog_clock);
                self.set_discovered_models(id, Vec::new());
            }
        }
        *previous = next;
    }

    /// Accept observations only from the current launch configuration and sign-in.
    pub fn set_claude_session(
        &self,
        id: &ProviderId,
        generation: u64,
        sample: Option<ClaudeCodeStatus>,
    ) {
        let mut state = self.write_guard();
        if state.catalog_generation(id) == generation
            && state
                .config
                .get(id)
                .is_some_and(|p| p.driver == ProviderDriverKind::ClaudeCode)
        {
            if let Some(sample) = sample {
                state.claude_sessions.insert(id.clone(), sample);
            } else {
                state.claude_sessions.remove(id);
            }
        }
    }

    /// Invalidate previous CLI account data, even when the profile is identical.
    pub fn invalidate_catalog(&self, id: &ProviderId) {
        let mut state = self.write_guard();
        if state.config.get(id).is_some() {
            state.advance_catalog(id);
            self.set_discovered_models(id, Vec::new());
        }
    }

    /// Capture before obtaining a probe target or starting an async discovery.
    #[must_use]
    pub fn catalog_generation(&self, id: &ProviderId) -> u64 {
        self.read_guard().catalog_generation(id)
    }

    /// Publish only while this account generation is current.
    pub fn publish_catalog(
        &self,
        id: &ProviderId,
        generation: u64,
        models: Vec<ProviderModelEntry>,
    ) -> bool {
        let state = self.read_guard();
        if state.catalog_generation(id) != generation || state.config.get(id).is_none() {
            return false;
        }
        // An account-scoped CLI can authoritatively return no models.
        // Preserve that observation separately from an invalidated cache.
        self.discovered
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), models);
        true
    }

    /// An empty vector here invalidates the cache. Use publish_catalog for a
    /// completed, account-scoped observation, including a signed-out CLI.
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

    /// Keeps `models`, what the running Antigravity instance `id` lists, for when it does not
    /// run: read while `generation` was current, dropped if it signed in or changed since.
    pub fn note_agy_catalog(&self, id: &ProviderId, generation: u64, models: &[AvailableModel]) {
        let models = liftgate_agy_catalogs::entries(models);
        let known = self
            .discovered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .is_some_and(|known| *known == models);
        if !known {
            self.publish_catalog(id, generation, models);
        }
    }

    /// Writes the Antigravity instances' lists when they changed (atomically, owner-only);
    /// whether it wrote. Blocks: call it off the async workers.
    pub fn flush_agy_catalogs(&self) -> Result<bool, StateFileError> {
        let mut saved = lock(&self.saved_agy_catalogs);
        let mut now = AgyCatalogs::default();
        let root = {
            let state = self.read_guard();
            let discovered = self
                .discovered
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for profile in &state.config.providers {
                if profile.driver == ProviderDriverKind::AgyAcp
                    && let Some(models) = discovered.get(&profile.id)
                {
                    now.insert(profile, models);
                }
            }
            state.state_root()
        };
        let Some(root) = root.filter(|_| *saved != now) else {
            return Ok(false);
        };
        now.save(&root.join(files::AGY_CATALOGS))?;
        *saved = now;
        Ok(true)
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
            ProviderDriverKind::ClaudeCode => {
                let models = catalog();
                let selected = models
                    .first()
                    .and_then(|m| ModelId::try_new(&m.model_id).ok())
                    .unwrap_or_else(|| profile.default_model.clone());
                (selected, models)
            }
            ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini
            | ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp
            | ProviderDriverKind::CodeBuddyAcp
            | ProviderDriverKind::PiRpc
            | ProviderDriverKind::OmpRpc
            | ProviderDriverKind::GrokBot
            | ProviderDriverKind::GeminiApp => (profile.default_model.clone(), catalog()),
        }
    }

    /// Readiness of `id`, or `None` when unknown.
    #[must_use]
    pub fn readiness(&self, id: &ProviderId) -> Option<ProviderReadiness> {
        let guard = self.read_guard();
        guard.config.get(id).map(|p| guard.readiness(p))
    }

    /// Read launch defaults under one lock. No sign-in or readiness probes
    /// are needed just to start a harness.
    #[must_use]
    pub fn launch_models(&self) -> (ProviderId, Vec<ProviderLaunchModel>) {
        let guard = self.read_guard();
        let config = &guard.config;
        let models = config
            .providers
            .iter()
            .map(|profile| ProviderLaunchModel {
                id: profile.id.clone(),
                default_model: profile.default_model.as_str().to_owned(),
            })
            .collect();
        (config.effective_active().clone(), models)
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
                let choice = p.proxy_choice();
                let (proxy_id, configured_proxy) = match &choice {
                    ProxyChoice::Saved(id) => (Some(id.to_string()), None),
                    ProxyChoice::Url(url) => (None, Some(url.redacted_display().into_owned())),
                    ProxyChoice::Default | ProxyChoice::Direct => (None, None),
                };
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
                    active: &p.id == guard.config.effective_active(),
                    status: guard.readiness(p),
                    auth_configured,
                    verified: p.verified_ms.is_some(),
                    auth_source: p.auth.summary_label(),
                    endpoint: p.effective_endpoint().map(str::to_owned),
                    code_mode: (p.driver == ProviderDriverKind::ClaudeCode)
                        .then_some(p.native_code_mode()),
                    claude_session: guard.claude_sessions.get(&p.id).cloned(),
                    default_model: p.default_model.as_str().to_owned(),
                    fast_model: p.fast_model.as_ref().map(|m| m.as_str().to_owned()),
                    title_model: p.title_model.as_ref().map(|m| m.as_str().to_owned()),
                    spill_enabled: caps.effective_spill_limit(eff_opt).is_some(),
                    launch_revision: Some(launch_revision(p, eff_proxy.as_ref())),
                    is_builtin: p.is_builtin_default(),
                    isolated_state: data_dir.is_some(),
                    uses_local_account: p.local_account.is_some(),
                    data_dir: data_dir
                        .filter(|_| p.local_account.is_none())
                        .map(|path| path.display().to_string()),
                    managed_state,
                    native_login: liftgate_provider_instances::supports_native_login(
                        p,
                        state_root.as_deref(),
                    ),
                    web_login: liftgate_provider_instances::supports_web_login(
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
                    proxy_id,
                    configured_proxy,
                    force_direct_proxy: choice == ProxyChoice::Direct,
                    effective_proxy: eff_proxy
                        .as_ref()
                        .map(|px| px.redacted_display().into_owned()),
                }
            })
            .collect();
        ProviderSnapshot {
            active_provider: guard.config.effective_active().as_str().to_owned(),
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
        guard.check_local_account(&profile)?;
        let api_key = resolve_api_key(&profile.id, &profile.auth, &guard.credentials.keys);
        let proxy = guard.effective_proxy(&profile);
        Ok((profile, api_key, proxy))
    }

    /// Records one turn of a stateless-provider conversation identified by `keys` (session ids,
    /// `resp:` response ids, first-message anchors; most specific first).
    pub fn record_conversation_turn(&self, keys: &[String]) -> ConversationTurn {
        lock(&self.conversations).record_turn(keys)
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

fn uses_saved_proxy(profile: &ProviderProfileConfig, id: &ProxyId) -> bool {
    matches!(profile.proxy_choice(), ProxyChoice::Saved(saved) if saved == *id)
}

fn unknown_provider(id: &ProviderId) -> ProviderRegistryError {
    ProviderRegistryError::UnknownProvider {
        provider_id: id.as_str().to_owned(),
    }
}

fn persist<T: Serialize>(write: Option<(PathBuf, T)>) -> Result<(), ProviderRegistryError> {
    if let Some((path, value)) = write {
        write_json_private(&path, &value)?;
    }
    Ok(())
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
        profile.native_code_mode(),
        profile.auth.summary_label(),
        profile.force_direct_proxy,
        &profile.endpoint,
        proxy,
        &profile.data_dir,
        &profile.local_account,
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
        // A key goes to no server the user did not choose. An address that the driver cannot use is
        // refused, and one that an older version left is dropped, as is OpenAI's own for Codex.
        let codex = ProviderDriverKind::CodexAppServer;
        for (driver, endpoint, is_refused) in [
            (
                ProviderDriverKind::GrokAcp,
                "https://llm.example.test/v1",
                true,
            ),
            (codex, "https://api.anthropic.com/v1", true),
            (codex, "https://api.openai.com/v1", false),
        ] {
            let mut keyed = liftgate_provider_instances::new_instance(id("keyed")?, driver);
            keyed.endpoint = Some(endpoint.into());
            let mut saved = reg.config_snapshot();
            saved.upsert(keyed.clone());
            let loaded = saved.normalized();
            assert_eq!(loaded.get(&keyed.id).ok_or("keyed")?.endpoint, None);
            let refused = match reg.upsert_provider(keyed, Some("test-only".into())) {
                Err(ProviderRegistryError::EndpointUnsupported { .. }) => true,
                other => other.map(|()| false)?,
            };
            assert_eq!(refused, is_refused, "{endpoint}");
        }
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
        // A late discovery cannot overwrite a replacement login or key.
        let before = reg.catalog_generation(&fast);
        let other = reg.catalog_generation(&twin);
        reg.invalidate_catalog(&fast);
        assert!(!reg.publish_catalog(&fast, before, Vec::new()));
        assert!(reg.publish_catalog(&twin, other, Vec::new()));
        let before = reg.catalog_generation(&corp_fork);
        let profile = reg.profile(&corp_fork).ok_or("corp-fork")?;
        reg.upsert_provider(profile, Some("replacement-for-test".into()))?;
        assert!(!reg.publish_catalog(&corp_fork, before, Vec::new()));
        // No authenticated upstream is different from a cold picker.
        let pi = ProviderId::pi();
        assert!(reg.publish_catalog(&pi, reg.catalog_generation(&pi), Vec::new()));
        assert!(reg.catalog_for(&pi).is_some_and(|models| models.is_empty()));
        reg.invalidate_catalog(&pi);
        assert!(
            reg.catalog_for(&pi)
                .is_some_and(|models| !models.is_empty())
        );
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    fn agy_instance(id: &str) -> ProviderProfileConfig {
        ProviderProfileConfig::builtin(ProviderId::try_new(id).unwrap(), ProviderDriverKind::AgyAcp)
    }

    #[test]
    fn an_antigravity_instance_serves_its_last_models_before_it_runs()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("lg-agy-lists-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root)?;
        let load = || ProviderRegistry::load_from_dir(&root, &ModelId::fallback_primary(), None);
        let id = ProviderId::agy();
        let lists = |reg: &ProviderRegistry| {
            reg.catalog_for(&id)
                .is_some_and(|models| models.iter().any(|m| m.id == "claude-next"))
        };
        let models = [AvailableModel {
            model_id: "claude-next".into(),
            name: "Claude Next".into(),
        }];

        let reg = load()?;
        assert!(!lists(&reg));
        reg.note_agy_catalog(&id, reg.catalog_generation(&id), &models);
        assert!(reg.flush_agy_catalogs()? && !reg.flush_agy_catalogs()?);
        // After a restart routing knows them before the CLI runs.
        let reg = load()?;
        assert!(lists(&reg));
        // A list read before another account signed in is not taken, and none is left to load.
        let before = reg.catalog_generation(&id);
        reg.invalidate_catalog(&id);
        reg.note_agy_catalog(&id, before, &models);
        assert!(!lists(&reg) && reg.flush_agy_catalogs()?);
        assert!(!lists(&load()?));
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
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

        // A fixed native login cannot be bound through a general profile
        // update, redirected by edits, or purged along with its API instances.
        let mut linked = liftgate_provider_instances::new_instance(
            ProviderId::try_new("codex-linked").unwrap(),
            ProviderDriverKind::CodexAppServer,
        );
        linked.local_account = Some(
            uuid::Uuid::new_v4()
                .simple()
                .to_string()
                .try_into()
                .unwrap(),
        );
        let home = reg.resolved_data_dir(&linked).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let mut alias = agy_instance("agy-alias");
        alias.command_args = vec![format!("--app-data-dir={}", home.display())];
        assert!(matches!(
            reg.upsert_provider(alias, None),
            Err(ProviderRegistryError::LocalAccountBinding)
        ));
        #[cfg(unix)]
        {
            let mut other = agy_instance("agy-indirect");
            let indirect = root.join("alias");
            std::os::unix::fs::symlink(&home, &indirect).unwrap();
            other.data_dir = Some(indirect.join("new"));
            assert!(matches!(
                reg.upsert_provider(other, None),
                Err(ProviderRegistryError::LocalAccountBinding)
            ));
        }
        assert!(matches!(
            reg.upsert_provider(linked.clone(), None),
            Err(ProviderRegistryError::LocalAccountBinding)
        ));
        assert!(reg.create_linked_provider(linked.clone()).unwrap());
        assert!(
            reg.set_sign_in(&linked.id, ApiKeySource::Stored, Some("fixture".to_owned()))
                .is_err()
        );
        let mut edit = linked.clone();
        edit.command = Some("other-cli".into());
        assert!(reg.upsert_provider(edit, None).is_err());
        assert!(!reg.has_stored_key(&linked.id));
        let fork_id = reg.fork_provider(&linked.id, None, None).unwrap().unwrap();
        let fork = reg.profile(&fork_id).unwrap();
        assert_eq!(
            reg.checked_data_dir(&fork).unwrap().as_deref(),
            Some(home.as_path())
        );
        // A link stays pinned even when its login vanishes between a
        // successful lookup and a subsequent quota read or model probe.
        let moved = home.with_extension("moved");
        std::fs::rename(&home, &moved).unwrap();
        assert!(matches!(
            reg.checked_data_dir(&linked),
            Err(ProviderRegistryError::LocalAccountUnavailable)
        ));
        assert!(reg.probe_target(&fork_id).is_err());
        assert!(!home.exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&moved, &home).unwrap();
            assert!(reg.checked_data_dir(&fork).is_err());
            std::fs::remove_file(&home).unwrap();
        }
        std::fs::rename(&moved, &home).unwrap();
        assert!(remove(&linked, true).is_none());
        assert!(remove(&fork, true).is_none());
        assert!(home.is_dir());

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
}
