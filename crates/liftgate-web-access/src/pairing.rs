//! A terminal pairs once using the machine key and a client-generated token.
//! The long-lived token never appears in a server response, URL or launch argument.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{AccessError, key};

const PREFIX: &str = "lgc_";

/// True only for a client-specific credential issued to a local harness launcher.
pub fn is_device_token(key: &str) -> bool {
    key.strip_prefix(PREFIX).is_some_and(|value| {
        value.len() == 43
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pairing {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) fingerprint: [u8; 32],
}

impl Pairing {
    pub fn new(key: String, name: String) -> Result<(Self, String), AccessError> {
        let token = format!("{PREFIX}{}", key::random_secret()?);
        let fingerprint = Sha256::digest(token.as_bytes()).into();
        Ok((
            Self {
                key,
                name,
                fingerprint,
            },
            token,
        ))
    }
}
