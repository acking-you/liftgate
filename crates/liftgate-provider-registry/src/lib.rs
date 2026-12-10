//! Multi-provider control-plane state for Liftgate.
//!
//! This crate owns everything about *which* upstream serves a request and the state that has to
//! survive between stateless HTTP turns, with no async runtime, HTTP or process dependencies:
//!
//! - [`ProviderRegistry`]: `providers.json` (profiles, active provider, optimization policy) and
//!   the owner-only (`0600`) `credentials.json` vault, persisted atomically.
//! - [`ResolvedProvider`]: an instance's profile, key, proxy and policy for one request, once
//!   routing (`liftgate-routing`) chose the instance.
//! - [`affinity`]: normalizing the session keys callers send.
//! - [`continuation`]: `previous_response_id` history (`continuations.json`) plus Gemini thought
//!   signatures and Anthropic signed-thinking blocks that native tool continuations must replay.
//!
//! The gateway (`liftgate-server`) wraps the registry with its runtime-only resources (stateful
//! session pool, live probes) and the CLI (`lg provider`) edits it directly.

pub mod affinity;
pub mod continuation;
pub mod conversation;
pub mod error;
pub mod persist;
pub mod registry;

pub use affinity::push_affinity_key;
pub use continuation::{
    StoredResponseContinuation, is_self_contained_continuation, lookup_by_call_id_or_stem,
    normalize_tool_call_stem,
};
pub use conversation::ConversationTurn;
pub use error::ProviderRegistryError;
pub use liftgate_proxy_registry::{
    MAX_PROXIES, MAX_PROXY_NAME_CHARS, MAX_PROXY_NOTE_CHARS, PROXIES_FILE, ProxyEntry,
    ProxyEntryView, ProxyRegistryConfig, ProxyRegistryError, ProxyUpsertInput,
};
pub use persist::PersistError;
pub use registry::{
    InstanceProxyAssignment, ProviderRegistry, ProviderSnapshot, ProxyOverview, ProxyUsageView,
    RemovedStateDir, ResolvedProvider, launch_revision, provider_instance_dir, resolve_api_key,
    resolve_data_dir_against, which_in_path,
};

/// File names inside the Liftgate state directory (`~/.liftgate`).
pub mod files {
    /// Provider profiles, active provider and global optimization policy.
    pub const PROVIDERS: &str = "providers.json";
    /// Owner-only (`0600`) API secrets keyed by provider id.
    pub const CREDENTIALS: &str = "credentials.json";
    /// Owner-only (`0600`) named outbound proxy registry and default proxy binding.
    pub const PROXIES: &str = liftgate_proxy_registry::PROXIES_FILE;
    /// Bounded `previous_response_id` continuation history for native providers.
    pub const CONTINUATIONS: &str = "continuations.json";
    /// Sessions and their places in route graphs (written by `liftgate-routing`).
    pub const SESSION_AFFINITY: &str = "session-affinity.json";
}
