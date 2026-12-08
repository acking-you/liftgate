//! Stored vault credential representation (`credentials.json`) and zero-leakage JWT payload
//! inspection (`sub`, `email`, `exp` -> `expires_at_ms`).

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::error::GrokBotAuthError;

/// Current schema version for [`StoredGrokBotCredentials`].
pub const STORED_GROK_BOT_CREDENTIALS_VERSION: u8 = 1;

const fn default_credentials_version() -> u8 {
    STORED_GROK_BOT_CREDENTIALS_VERSION
}

/// Extracted non-secret claims from a Cursor JWT payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JwtClaims {
    /// Subject identifier (`sub`), e.g. `"google-oauth2|..."` or `"auth0|..."`.
    pub sub: Option<String>,
    /// Account email when embedded in the JWT payload.
    pub email: Option<String>,
    /// Expiration timestamp in Unix milliseconds (`exp * 1000`).
    pub expires_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct RawJwtPayload {
    #[serde(default)]
    sub: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    exp: Option<serde_json::Number>,
}

/// Decodes `base64url` (unpadded or padded, with standard-alphabet fallback).
pub(crate) fn decode_base64url_flexible(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| URL_SAFE.decode(trimmed))
        .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
        .or_else(|_| STANDARD.decode(trimmed))
        .ok()
}

/// Extracts `sub`, `email`, and `exp` (`expires_at_ms`) from a JWT string without validating its
/// cryptographic signature or logging the token.
#[must_use]
pub fn jwt_claims(token: &str) -> Option<JwtClaims> {
    let mut segments = token.trim().split('.');
    let _header = segments.next()?;
    let payload_b64 = segments.next()?;
    if payload_b64.is_empty() {
        return None;
    }
    let payload_bytes = decode_base64url_flexible(payload_b64)?;
    let raw: RawJwtPayload = serde_json::from_slice(&payload_bytes).ok()?;

    let sub = raw
        .sub
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let email = raw
        .email
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let expires_at_ms = raw.exp.and_then(|num| {
        if let Some(secs) = num.as_u64() {
            Some(secs.saturating_mul(1_000))
        } else if let Some(secs) = num.as_i64() {
            u64::try_from(secs).ok().map(|s| s.saturating_mul(1_000))
        } else if let Some(secs_f) = num.as_f64() {
            if secs_f.is_finite() && secs_f >= 0.0 {
                let ms = secs_f * 1_000.0;
                if ms >= u64::MAX as f64 {
                    Some(u64::MAX)
                } else {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "finiteness and [0.0, u64::MAX) bounds are checked above"
                    )]
                    Some(ms as u64)
                }
            } else {
                None
            }
        } else {
            None
        }
    });

    Some(JwtClaims {
        sub,
        email,
        expires_at_ms,
    })
}

/// Computes the 64-character lowercase hex SHA-256 account scope matching `Grok Bot.app`
/// (`SHA256(jwt.sub ?? access_token)`).
#[must_use]
pub fn account_scope_of_token(access_token: &str) -> String {
    let claims = jwt_claims(access_token);
    let principal = claims
        .as_ref()
        .and_then(|c| c.sub.as_deref())
        .unwrap_or(access_token);
    let digest = Sha256::digest(principal.as_bytes());
    hex_encode(&digest)
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        use fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Derives a deterministic UUID-shaped machine identifier from an account scope when
/// `sand-secrets.json` lacks `cursor-machine-id`, keeping `x-cursor-checksum` stable across turns.
pub(crate) fn deterministic_machine_id_for_scope(scope: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"liftgate-grok-bot-machine-id:v1:");
    hasher.update(scope.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    for (dst, &src) in bytes.iter_mut().zip(digest.as_slice()) {
        *dst = src;
    }
    // Stamp RFC 4122 version 4 / variant 1 bits so upstream UUID validators accept it.
    if let Some(v) = bytes.get_mut(6) {
        *v = (*v & 0x0f) | 0x40;
    }
    if let Some(var) = bytes.get_mut(8) {
        *var = (*var & 0x3f) | 0x80;
    }
    Uuid::from_bytes(bytes).to_string()
}

/// Serializable Grok Bot credential bundle stored as a single string inside `ProviderRegistry`'s
/// `0600` `credentials.json` vault.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredGrokBotCredentials {
    /// Schema version (`1`).
    #[serde(default = "default_credentials_version")]
    pub v: u8,
    /// Cursor Bearer access token.
    pub access_token: String,
    /// Optional OAuth refresh token for automatic renewal via `POST /oauth/token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Optional positive Cursor team ID (`x-cursor-team-id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<i64>,
    /// Persistent UUID machine identifier used in `x-cursor-checksum`.
    pub machine_id: String,
    /// Optional account email for CLI/dashboard display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl fmt::Debug for StoredGrokBotCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredGrokBotCredentials")
            .field("v", &self.v)
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("team_id", &self.team_id)
            .field("machine_id", &self.machine_id)
            .field("email", &self.email)
            .finish()
    }
}

impl StoredGrokBotCredentials {
    /// Encodes this credential bundle as a compact JSON string for `ProviderRegistry` storage.
    pub fn to_vault_json(&self) -> Result<String, GrokBotAuthError> {
        serde_json::to_string(self).map_err(|_| GrokBotAuthError::VaultMalformed {
            reason: "failed serializing StoredGrokBotCredentials",
        })
    }

    /// Parses a vault value stored in `credentials.json`, accepting either:
    /// 1. A JSON-serialized [`StoredGrokBotCredentials`] object (`{"v":1,"access_token":...}`), or
    /// 2. A raw Bearer/JWT access token string (stripping an optional `"Bearer "` prefix and
    ///    minting a fresh UUID v4 `machine_id`).
    pub fn parse_vault_value(raw: &str) -> Result<Self, GrokBotAuthError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(GrokBotAuthError::VaultMalformed {
                reason: "vault value is empty",
            });
        }

        if trimmed.starts_with('{') {
            let parsed: Self =
                serde_json::from_str(trimmed).map_err(|_| GrokBotAuthError::VaultMalformed {
                    reason: "invalid StoredGrokBotCredentials JSON",
                })?;
            if parsed.v != STORED_GROK_BOT_CREDENTIALS_VERSION {
                return Err(GrokBotAuthError::VaultMalformed {
                    reason: "unsupported StoredGrokBotCredentials schema version",
                });
            }
            let access_token = strip_bearer_prefix(&parsed.access_token).trim().to_owned();
            if access_token.is_empty() || has_invalid_token_chars(&access_token) {
                return Err(GrokBotAuthError::VaultMalformed {
                    reason: "StoredGrokBotCredentials access_token is empty or contains whitespace",
                });
            }
            let refresh_token = parsed
                .refresh_token
                .map(|r| r.trim().to_owned())
                .filter(|r| !r.is_empty());
            let team_id = parsed.team_id.filter(|&id| id > 0);
            let machine_id = {
                let m = parsed.machine_id.trim();
                if m.is_empty() {
                    Uuid::new_v4().to_string()
                } else {
                    m.to_owned()
                }
            };
            let claims = jwt_claims(&access_token);
            let email = parsed
                .email
                .map(|e| e.trim().to_owned())
                .filter(|e| !e.is_empty())
                .or_else(|| claims.and_then(|c| c.email));

            return Ok(Self {
                v: STORED_GROK_BOT_CREDENTIALS_VERSION,
                access_token,
                refresh_token,
                team_id,
                machine_id,
                email,
            });
        }

        let token = strip_bearer_prefix(trimmed).trim();
        if token.is_empty() || has_invalid_token_chars(token) {
            return Err(GrokBotAuthError::VaultMalformed {
                reason: "raw Bearer/JWT token is empty or contains whitespace/control characters",
            });
        }
        let email = jwt_claims(token).and_then(|c| c.email);
        Ok(Self {
            v: STORED_GROK_BOT_CREDENTIALS_VERSION,
            access_token: token.to_owned(),
            refresh_token: None,
            team_id: None,
            machine_id: Uuid::new_v4().to_string(),
            email,
        })
    }
}

fn strip_bearer_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some((scheme, rest)) = trimmed.split_once(char::is_whitespace)
        && scheme.eq_ignore_ascii_case("bearer")
    {
        return rest.trim();
    }
    trimmed
}

fn has_invalid_token_chars(token: &str) -> bool {
    token
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jwt(payload_json: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
        format!("{header}.{payload}.signature_part")
    }

    #[test]
    fn jwt_claims_extracts_sub_email_and_exp_ms() {
        let jwt =
            make_jwt(r#"{"sub":"google-oauth2|12345","email":"dev@example.com","exp":1900000000}"#);
        let claims = jwt_claims(&jwt).expect("valid jwt");
        assert_eq!(claims.sub.as_deref(), Some("google-oauth2|12345"));
        assert_eq!(claims.email.as_deref(), Some("dev@example.com"));
        assert_eq!(claims.expires_at_ms, Some(1_900_000_000_000));

        assert!(jwt_claims("not-a-jwt").is_none());
        assert!(jwt_claims("a..c").is_none());
    }

    #[test]
    fn stored_credentials_roundtrips_json_and_accepts_raw_bearer_jwt() {
        let jwt = make_jwt(r#"{"sub":"user-1","email":"alice@example.com","exp":1890000000}"#);
        let raw_parsed =
            StoredGrokBotCredentials::parse_vault_value(&format!("Bearer {jwt}")).expect("raw jwt");
        assert_eq!(raw_parsed.v, 1);
        assert_eq!(raw_parsed.access_token, jwt);
        assert_eq!(raw_parsed.refresh_token, None);
        assert_eq!(raw_parsed.team_id, None);
        assert_eq!(raw_parsed.email.as_deref(), Some("alice@example.com"));
        assert!(Uuid::parse_str(&raw_parsed.machine_id).is_ok());

        // Redacted Debug never prints the JWT string.
        let dbg = format!("{raw_parsed:?}");
        assert!(!dbg.contains(&jwt));
        assert!(dbg.contains("[REDACTED]"));

        let full = StoredGrokBotCredentials {
            v: 1,
            access_token: jwt.clone(),
            refresh_token: Some("rt_abc123".to_owned()),
            team_id: Some(42),
            machine_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
            email: Some("alice@example.com".to_owned()),
        };
        let encoded = full.to_vault_json().expect("serialize");
        let decoded = StoredGrokBotCredentials::parse_vault_value(&encoded).expect("deserialize");
        assert_eq!(decoded, full);
    }
}
