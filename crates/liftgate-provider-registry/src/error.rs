//! Typed failures of registry lookups, request routing and state persistence.

use std::path::PathBuf;

use liftgate_proxy_registry::ProxyRegistryError;
use liftgate_state_file::StateFileError;
use liftgate_types::error::ValidationError;
use thiserror::Error;

use crate::persist::PersistError;

/// Errors callers branch on: unknown or disabled providers, malformed routes, missing
/// continuation history, unreadable state files, and failed writes.
#[derive(Debug, Error)]
pub enum ProviderRegistryError {
    #[error("provider instance ID limit reached")]
    InstanceLimit,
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

    #[error("proxy list limit of {max} entries reached")]
    ProxyLimit { max: usize },

    #[error("unknown proxy `{proxy_id}`")]
    UnknownProxy { proxy_id: String },

    #[error("proxy `{proxy_id}` is currently bound to provider instance(s): {}", providers.join(", "))]
    ProxyInUse {
        proxy_id: String,
        providers: Vec<String>,
    },

    #[error("proxy `{proxy_id}` requires a valid proxy URL")]
    MissingProxyUrl { proxy_id: String },

    #[error("invalid proxy URL `{value}`")]
    InvalidProxyUrl {
        value: String,
        #[source]
        source: ValidationError,
    },

    #[error("previous response `{response_id}` was not found")]
    PreviousResponseNotFound { response_id: String },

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

impl From<ProxyRegistryError> for ProviderRegistryError {
    fn from(err: ProxyRegistryError) -> Self {
        match err {
            ProxyRegistryError::ProxyLimit { max } => Self::ProxyLimit { max },
            ProxyRegistryError::UnknownProxy { proxy_id } => Self::UnknownProxy { proxy_id },
            ProxyRegistryError::MissingUrl { proxy_id } => Self::MissingProxyUrl { proxy_id },
            ProxyRegistryError::InvalidUrl { value, source } => {
                Self::InvalidProxyUrl { value, source }
            }
            ProxyRegistryError::StateFile(sf) => match sf {
                StateFileError::Read { path, source } => Self::ReadStateFile { path, source },
                StateFileError::Corrupt { path, source } => Self::CorruptStateFile { path, source },
                StateFileError::TooLarge { path, max_bytes } => Self::ReadStateFile {
                    path,
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("exceeds {max_bytes} byte limit"),
                    ),
                },
                StateFileError::CreateDir { path, source } => {
                    Self::Persist(PersistError::CreateDir { path, source })
                }
                StateFileError::Serialize { path, source } => {
                    Self::Persist(PersistError::Serialize { path, source })
                }
                StateFileError::Write { path, source }
                | StateFileError::Remove { path, source } => {
                    Self::Persist(PersistError::WriteTemp { path, source })
                }
            },
        }
    }
}
