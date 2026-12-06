//! Route ids: the name of a route graph, selected as `route:<id>` in `/p/<spec>` or the
//! `x-liftgate-provider` header. The graphs themselves live in `liftgate-route-graph`.
//!
//! Pure data: no async runtime, HTTP or I/O.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::provider::{MAX_PROVIDER_ID_BYTES, SlugFault, check_id_slug};

/// URL and header prefix that selects an orchestrated route instead of a single provider.
pub const ROUTE_SPEC_PREFIX: &str = "route:";

/// Maximum length in ASCII bytes of a [`RouteId`]: the same as a provider ID's.
pub const MAX_ROUTE_ID_BYTES: usize = MAX_PROVIDER_ID_BYTES;

/// Syntax failure when parsing or constructing a [`RouteId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RouteIdError {
    #[error("route identifier must not be empty")]
    Empty,

    #[error("route identifier exceeds maximum length of {MAX_ROUTE_ID_BYTES} characters")]
    TooLong,

    #[error(
        "route identifier must start with [a-z0-9] and contain only lowercase ASCII letters, digits, '-' or '_'"
    )]
    InvalidCharacters,
}

impl From<SlugFault> for RouteIdError {
    fn from(fault: SlugFault) -> Self {
        match fault {
            SlugFault::Empty => Self::Empty,
            SlugFault::TooLong => Self::TooLong,
            SlugFault::InvalidCharacters => Self::InvalidCharacters,
        }
    }
}

/// Validated lowercase ASCII route identifier (`^[a-z0-9][a-z0-9_-]{0,63}$`, as for providers).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RouteId(Arc<str>);

impl RouteId {
    /// Lowercases and validates the slug.
    pub fn try_new(raw: impl AsRef<str>) -> Result<Self, RouteIdError> {
        let normalized = raw.as_ref().trim().to_ascii_lowercase();
        check_id_slug(&normalized)?;
        Ok(Self(Arc::from(normalized)))
    }

    /// Returns the validated lowercase route slug.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// What follows the `route:` prefix (in any case), or `None` without it.
    #[must_use]
    pub fn strip_prefix(raw: &str) -> Option<&str> {
        let (prefix, rest) = raw.trim().split_at_checked(ROUTE_SPEC_PREFIX.len())?;
        prefix
            .eq_ignore_ascii_case(ROUTE_SPEC_PREFIX)
            .then_some(rest)
    }

    /// Parses a `route:<id>` selector; `route: <id>` is not one.
    #[must_use]
    pub fn parse_prefixed(raw: &str) -> Option<Self> {
        let rest = Self::strip_prefix(raw)?;
        if rest.starts_with(char::is_whitespace) {
            return None;
        }
        Self::try_new(rest).ok()
    }

    /// The global default graph's id, `default`.
    #[must_use]
    pub fn default_route() -> Self {
        Self(Arc::from("default"))
    }

    /// Formats the route identifier in canonical `route:<id>` wire syntax.
    #[must_use]
    pub fn to_prefixed(&self) -> String {
        format!("{ROUTE_SPEC_PREFIX}{}", self.0)
    }
}

impl fmt::Display for RouteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for RouteId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl TryFrom<String> for RouteId {
    type Error = RouteIdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<RouteId> for String {
    fn from(value: RouteId) -> Self {
        value.0.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_ids_are_lowercase_slugs_with_an_optional_prefix() {
        assert_eq!(RouteId::try_new(" Coding ").unwrap().as_str(), "coding");
        assert_eq!(RouteId::try_new(""), Err(RouteIdError::Empty));
        assert_eq!(
            RouteId::try_new("a b"),
            Err(RouteIdError::InvalidCharacters)
        );
        assert_eq!(RouteId::strip_prefix("ROUTE:coding"), Some("coding"));
        assert_eq!(
            RouteId::parse_prefixed("route:coding").map(|r| r.to_prefixed()),
            Some("route:coding".to_owned())
        );
        assert_eq!(RouteId::parse_prefixed("route: coding"), None);
        assert_eq!(RouteId::default_route().as_str(), "default");
        let json = serde_json::to_string(&RouteId::try_new("x").unwrap()).unwrap();
        assert_eq!(json, "\"x\"");
        assert!(serde_json::from_str::<RouteId>("\"Bad Id\"").is_err());
    }
}
