//! The Grok Bot credential a `credentials.json` vault entry holds, and the claims read from its
//! access token (never verified: they only label the account and time the refresh).

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::error::GrokBotAuthError;

/// The vault format's version.
const VERSION: u8 = 1;

/// A Grok Bot sign-in kept in the vault: the JSON bundle a browser sign-in stores, or a bare
/// bearer token (which cannot be renewed). `Debug` never shows a token.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredGrokBotCredentials {
    /// Cursor bearer access token.
    pub access_token: String,
    /// OAuth refresh token renewing `access_token` through `POST /oauth/token`.
    pub refresh_token: Option<String>,
    /// Selected Cursor team (`x-cursor-team-id`), when positive.
    pub team_id: Option<i64>,
    /// Machine identifier the requests' `x-cursor-checksum` is built from.
    pub machine_id: String,
}

/// The vault's JSON shape. A secret in it never reaches an error: parse failures are reported
/// without serde's message, which can quote the input.
#[derive(Deserialize)]
struct RawStored {
    #[serde(default)]
    v: Option<u8>,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    team_id: Option<i64>,
    #[serde(default)]
    machine_id: Option<String>,
}

impl StoredGrokBotCredentials {
    /// Reads a vault value: the JSON bundle (`{"v":1,"access_token":…}`) or a bare bearer token
    /// (`Bearer ` prefix optional). A value without a machine identifier gets one derived from
    /// its account, so every read gives the same.
    pub fn parse_vault_value(raw: &str) -> Result<Self, GrokBotAuthError> {
        let raw = raw.trim();
        if !raw.starts_with('{') {
            let access_token = bearer_token(raw)?;
            return Ok(Self {
                machine_id: derived_machine_id(&access_token),
                access_token,
                refresh_token: None,
                team_id: None,
            });
        }
        let parsed: RawStored = serde_json::from_str(raw).map_err(|_| malformed("not JSON"))?;
        if parsed.v.is_some_and(|v| v != VERSION) {
            return Err(malformed("unsupported version"));
        }
        let access_token = bearer_token(&parsed.access_token)?;
        let machine_id = parsed
            .machine_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| derived_machine_id(&access_token));
        Ok(Self {
            refresh_token: parsed
                .refresh_token
                .map(|token| token.trim().to_owned())
                .filter(|token| !token.is_empty()),
            team_id: parsed.team_id.filter(|id| *id > 0),
            machine_id,
            access_token,
        })
    }

    /// The vault JSON for this credential.
    #[must_use]
    pub fn to_vault_json(&self) -> String {
        let mut map = serde_json::Map::new();
        map.insert("v".to_owned(), VERSION.into());
        map.insert("access_token".to_owned(), self.access_token.clone().into());
        if let Some(token) = &self.refresh_token {
            map.insert("refresh_token".to_owned(), token.clone().into());
        }
        if let Some(team) = self.team_id {
            map.insert("team_id".to_owned(), team.into());
        }
        map.insert("machine_id".to_owned(), self.machine_id.clone().into());
        serde_json::Value::Object(map).to_string()
    }

    /// The account this credential signs in to, as Grok Bot.app names it (the hex SHA-256 of
    /// the token's `sub`): the same across token renewals. `None` for an opaque token.
    #[must_use]
    pub fn account_scope(&self) -> Option<String> {
        account_scope(&self.access_token)
    }
}

impl fmt::Debug for StoredGrokBotCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredGrokBotCredentials")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("team_id", &self.team_id)
            .field("machine_id", &self.machine_id)
            .finish()
    }
}

fn malformed(reason: &'static str) -> GrokBotAuthError {
    GrokBotAuthError::VaultMalformed { reason }
}

/// `raw` without a `Bearer ` prefix, refused when empty or when it holds whitespace or
/// control characters.
pub(crate) fn bearer_token(raw: &str) -> Result<String, GrokBotAuthError> {
    let raw = raw.trim();
    let token = match raw.split_once(char::is_whitespace) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("bearer") => rest.trim(),
        _ => raw,
    };
    if token.is_empty() {
        return Err(malformed("empty token"));
    }
    if token
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(malformed(
            "the token holds whitespace or control characters",
        ));
    }
    Ok(token.to_owned())
}

/// The claims of a JWT access token this crate uses.
#[derive(Default)]
pub(crate) struct Claims {
    pub(crate) sub: Option<String>,
    pub(crate) email: Option<String>,
    /// `exp`, in Unix milliseconds.
    pub(crate) expires_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct RawClaims {
    #[serde(default)]
    sub: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    exp: Option<serde_json::Number>,
}

/// The claims of `token`, all `None` when it is not a JWT.
pub(crate) fn claims(token: &str) -> Claims {
    let Some(payload) = token.split('.').nth(1) else {
        return Claims::default();
    };
    let Ok(raw) = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(drop)
        .and_then(|json| serde_json::from_slice::<RawClaims>(&json).map_err(drop))
    else {
        return Claims::default();
    };
    let present = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    Claims {
        sub: present(raw.sub),
        email: present(raw.email),
        expires_at_ms: raw
            .exp
            .and_then(|exp| exp.as_u64())
            .map(|secs| secs.saturating_mul(1_000)),
    }
}

/// Grok Bot.app's account scope for `token`: the hex SHA-256 of its `sub`.
pub(crate) fn account_scope(token: &str) -> Option<String> {
    claims(token).sub.map(|sub| hex_sha256(sub.as_bytes()))
}

pub(crate) fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// A UUID-shaped machine identifier derived from `scope` (an account scope, or a token when its
/// account is unknown), stable for the account.
pub(crate) fn machine_id_for_scope(scope: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"liftgate-grok-bot-machine-id:v1:");
    hasher.update(scope.as_bytes());
    let mut bytes = [0u8; 16];
    for (dst, src) in bytes.iter_mut().zip(hasher.finalize()) {
        *dst = src;
    }
    uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .hyphenated()
        .to_string()
}

fn derived_machine_id(access_token: &str) -> String {
    let scope = account_scope(access_token).unwrap_or_else(|| hex_sha256(access_token.as_bytes()));
    machine_id_for_scope(&scope)
}

/// 32 random bytes from the OS CSPRNG behind `uuid`, mixed through SHA-256.
pub(crate) fn random_32() -> [u8; 32] {
    let mut hasher = Sha256::new();
    for _ in 0..3 {
        hasher.update(Uuid::new_v4().as_bytes());
    }
    hasher.finalize().into()
}
