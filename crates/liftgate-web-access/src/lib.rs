//! Machine-key sign-in for a separate loopback listener behind a local HTTPS
//! reverse proxy. The ordinary loopback API never accepts browser sessions.
#![forbid(unsafe_code)]

mod devices;
mod key;
mod middleware;
mod pairing;
pub use pairing::{Pairing, is_device_token};

use std::{
    fs::File,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::{Router, http::HeaderValue};
use liftgate_state_file::StateFileError;
use sha2::{Digest as _, Sha256};
use thiserror::Error;

pub use key::{rotate_key, show_key};

const DIRECTORY: &str = "web-access";
const DEVICES: &str = "devices.json";

#[derive(Debug, Error)]
pub enum AccessError {
    #[error(
        "use an HTTPS origin such as https://relay.example.com without a path, query, fragment or credentials"
    )]
    Origin,
    #[error("the HTTPS dashboard needs a separate loopback --ui-listen and loopback --listen")]
    Listener,
    #[error(
        "a non-loopback gateway requires an API key. For browser access use --web-origin and a local HTTPS proxy"
    )]
    Public,
    #[error("the gateway API key is not a valid HTTP header")]
    Header,
    #[error("secure random generator unavailable")]
    Random,
    #[error("Web access state is busy. Stop the serving gateway before rotating its key")]
    InUse,
    #[error("invalid or insecure Web key file. Check its owner and permissions")]
    InvalidKey,
    #[error("start the gateway with --web-origin to enable remote browser access")]
    NotEnabled,
    #[error("use an interactive terminal to display the Web key")]
    NeedTerminal,
    #[error("Web session unavailable")]
    Unauthorized,
    #[error("browser session storage unavailable")]
    Store,
    #[error("Web access file operation failed")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    State(#[from] StateFileError),
}

/// Only the HTTPS middleware can attest the external authority and device.
/// A paired terminal is authenticated but cannot perform browser-only actions.
#[derive(Clone)]
pub struct VerifiedAccess {
    browser: bool,
    digest: [u8; 32],
    devices: Arc<devices::Devices>,
}

impl VerifiedAccess {
    /// Opaque, non-bearer binding for capabilities that must stay on this device.
    #[must_use]
    pub const fn binding(&self) -> [u8; 32] {
        self.digest
    }

    #[must_use]
    pub fn active(&self) -> bool {
        self.devices.active(&self.digest)
    }

    #[must_use]
    pub const fn is_browser(&self) -> bool {
        self.browser
    }
}

fn canonical_origin(value: &str) -> Result<String, AccessError> {
    let url = url::Url::parse(value).map_err(|_| AccessError::Origin)?;
    let authority = value
        .trim_end_matches('/')
        .strip_prefix("https://")
        .ok_or(AccessError::Origin)?;
    if authority.is_empty()
        || authority.contains(['/', '@', '\\', '?', '#'])
        || value.chars().any(char::is_whitespace)
        || url.host().is_none()
        || url.port() == Some(0)
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(AccessError::Origin);
    }
    Ok(url.origin().ascii_serialization())
}

/// Resolve defaults before publishing a daemon reservation and again when
/// restoring it. A malformed remote configuration must never serve an open UI.
pub fn configure(
    api: SocketAddr,
    ui: &mut Option<SocketAddr>,
    origin: &mut Option<String>,
    has_api_key: bool,
) -> Result<(), AccessError> {
    if let Some(value) = origin {
        *value = canonical_origin(value)?;
        let ui = ui.get_or_insert_with(|| SocketAddr::new(api.ip(), 8788));
        if !api.ip().is_loopback() || !ui.ip().is_loopback() || *ui == api || ui.port() == 0 {
            return Err(AccessError::Listener);
        }
    } else if !has_api_key
        && (!api.ip().is_loopback() || ui.is_some_and(|addr| !addr.ip().is_loopback()))
    {
        return Err(AccessError::Public);
    }
    Ok(())
}

#[derive(Clone)]
pub struct WebAccess(Arc<Access>);

struct Access {
    origin: String,
    key_hash: [u8; 32],
    api_key: Option<HeaderValue>,
    devices: Arc<devices::Devices>,
    attempts: Mutex<(Instant, u8)>,
    _owner: File,
}

impl WebAccess {
    /// Open once during initialization, before signaling readiness.
    pub fn open(root: &Path, origin: &str, api_key: Option<&str>) -> Result<Self, AccessError> {
        let origin = canonical_origin(origin)?;
        let dir = root.join(DIRECTORY);
        let owner = key::lock(&dir)?;
        let key_hash = Sha256::digest(key::load_or_create(&dir)?).into();
        let devices = devices::Devices::load(&dir, &key_hash, &origin)?;
        let api_key = api_key
            .map(|value| {
                let mut header = HeaderValue::from_str(value).map_err(|_| AccessError::Header)?;
                header.set_sensitive(true);
                Ok::<_, AccessError>(header)
            })
            .transpose()?;
        Ok(Self(Arc::new(Access {
            origin,
            key_hash,
            api_key,
            devices: Arc::new(devices),
            attempts: Mutex::new((Instant::now(), 0)),
            _owner: owner,
        })))
    }

    /// Enclose the entire router, including nested routes, SSE and fallbacks.
    pub fn protect(self, gateway: Router) -> Router {
        Router::new()
            .fallback_service(gateway)
            .layer(axum::middleware::from_fn_with_state(
                self,
                middleware::serve,
            ))
    }
}

#[cfg(test)]
mod tests;
