//! Typed failures of registry lookups, request routing and state persistence.

use std::path::PathBuf;

use liftgate_proxy_registry::ProxyRegistryError;
use thiserror::Error;

use crate::persist::PersistError;

/// Errors callers branch on: unknown or disabled providers, malformed routes, missing
/// continuation history, unreadable state files, and failed writes.
#[derive(Debug, Error)]
pub enum ProviderRegistryError {
    #[error(
        "Claude Code requires a separate instance directory and CLI sign-in. Omit the key, custom endpoint and extra arguments"
    )]
    ClaudeCodeIsolation,
    #[error(
        "this login is managed in Local accounts. Create a separate instance to use other credentials"
    )]
    LocalAccountBinding,
    #[error("the linked account directory is missing or unavailable")]
    LocalAccountUnavailable,
    #[error("provider instance ID limit reached")]
    InstanceLimit,
    #[error("{driver} cannot use this address")]
    EndpointUnsupported { driver: &'static str },
    #[error("unknown provider `{provider_id}`")]
    UnknownProvider { provider_id: String },

    #[error(
        "invalid provider route `{spec}`; expected `<provider>`, `route:<id>`, `<provider>@<mode>`, `route:<id>@<mode>`, or `@<mode>`"
    )]
    InvalidRouteSpec { spec: String },

    #[error("provider `{provider_id}` is disabled")]
    ProviderDisabled { provider_id: String },

    #[error("provider `{provider_id}` is the active default and cannot be disabled")]
    ActiveProviderCannotBeDisabled { provider_id: String },

    #[error(transparent)]
    Proxy(#[from] ProxyRegistryError),

    /// A state file exists but cannot be parsed; it is never overwritten with defaults.
    #[error("`{}` is not valid provider state; fix or remove it", path.display())]
    CorruptStateFile {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("failed to read `{}`", path.display())]
    ReadStateFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to delete `{}`", path.display())]
    DeleteStateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    Persist(#[from] PersistError),
}
