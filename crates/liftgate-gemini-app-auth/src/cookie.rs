//! The signed-in session a person pastes: their Google cookies for `gemini.google.com`.

use std::collections::BTreeMap;
use std::fmt;

/// The cookie that carries the Google session.
const SESSION: &str = "__Secure-1PSID";

/// A `Cookie` header value with a Google session in it. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionCookie(String);

/// Why a pasted value is not a session. Never quotes the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CookieError {
    #[error("expected a `Cookie` header value or a JSON object of cookie names and values")]
    Malformed,
    #[error("no `{SESSION}` cookie found; copy the cookies of a signed-in gemini.google.com page")]
    NoSession,
}

impl SessionCookie {
    /// Reads a `Cookie` header value (`name=value; ...`, with or without the header's name) or
    /// a JSON object of cookie names and values.
    pub fn parse(raw: &str) -> Result<Self, CookieError> {
        let raw = raw.trim();
        let header = if raw.starts_with('{') {
            serde_json::from_str::<BTreeMap<String, String>>(raw)
                .map_err(|_| CookieError::Malformed)?
                .into_iter()
                .map(|(name, value)| {
                    // A separator inside one cookie would smuggle in another.
                    if name.contains([';', '=']) || value.contains(';') {
                        return Err(CookieError::Malformed);
                    }
                    Ok(format!("{}={}", name.trim(), value.trim()))
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("; ")
        } else {
            match raw.split_once(':') {
                Some((name, value)) if name.eq_ignore_ascii_case("cookie") => value.trim(),
                _ => raw,
            }
            .to_owned()
        };
        // Line breaks would end the header; other control or non-ASCII bytes are never valid.
        if !header.bytes().all(|b| matches!(b, b' '..=b'~')) {
            return Err(CookieError::Malformed);
        }
        let signed_in = header
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .any(|(name, value)| name.trim() == SESSION && !value.trim().is_empty());
        if signed_in {
            Ok(Self(header))
        } else {
            Err(CookieError::NoSession)
        }
    }

    /// The `Cookie` header value.
    #[must_use]
    pub fn header(&self) -> &str {
        &self.0
    }
}

/// Whether there is a Google session in `secret`, well formed or not. Such a secret is no key for
/// any other service.
#[must_use]
pub fn holds_session(secret: &str) -> bool {
    secret.contains(SESSION)
}

impl fmt::Debug for SessionCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionCookie(..)")
    }
}
