//! The failures a route reacts to. Judged from typed gateway errors only, never from text.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A class of failure before a turn's first byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// The plan's or account's quota ran out.
    QuotaExhausted,
    /// The upstream rate-limited the request.
    RateLimited,
    /// Signed out, an invalid key or missing credentials.
    AuthFailed,
    /// The model does not exist or is not available there.
    ModelUnavailable,
    /// The request exceeds the model's context window.
    ContextOverflow,
    /// The upstream answered 5xx or reported being overloaded.
    UpstreamUnavailable,
    /// The upstream did not answer in time.
    Timeout,
    /// The connection or the CLI process went away.
    Connection,
    /// A corrupted stream or an empty answer.
    Protocol,
    /// The upstream rejected the request itself.
    InvalidRequest,
    /// No first byte within the transition's `slow_start_ms`.
    SlowStart,
    /// Every class above.
    Any,
    /// A class a newer version wrote: matches nothing.
    #[serde(other)]
    Unknown,
}

/// How long an `auto` cooldown lasts for a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCooldown {
    /// The failure says nothing about the instance's next request.
    None,
    Secs(u64),
    /// Until the plan quota resets, when the quota read knows; else `fallback_secs`.
    UntilQuotaReset {
        fallback_secs: u64,
    },
    /// The upstream's `Retry-After`, else `fallback_secs`.
    RetryAfter {
        fallback_secs: u64,
    },
    /// Until the instance's credentials change or someone clears it.
    UntilCleared,
}

impl ErrorClass {
    /// Every class a failure can have, in the order editors list them.
    pub const CONCRETE: [Self; 11] = [
        Self::QuotaExhausted,
        Self::RateLimited,
        Self::AuthFailed,
        Self::ModelUnavailable,
        Self::ContextOverflow,
        Self::UpstreamUnavailable,
        Self::Timeout,
        Self::Connection,
        Self::Protocol,
        Self::InvalidRequest,
        Self::SlowStart,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QuotaExhausted => "quota_exhausted",
            Self::RateLimited => "rate_limited",
            Self::AuthFailed => "auth_failed",
            Self::ModelUnavailable => "model_unavailable",
            Self::ContextOverflow => "context_overflow",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::Timeout => "timeout",
            Self::Connection => "connection",
            Self::Protocol => "protocol",
            Self::InvalidRequest => "invalid_request",
            Self::SlowStart => "slow_start",
            Self::Any => "any",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a slug, `-` or `_` separated; `None` for anything else.
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        let slug = raw.trim().to_ascii_lowercase().replace('-', "_");
        Self::CONCRETE
            .into_iter()
            .chain([Self::Any])
            .find(|class| class.as_str() == slug)
    }

    /// How long `cooldown: "auto"` passes an instance over after this failure.
    #[must_use]
    pub const fn auto_cooldown(self) -> AutoCooldown {
        match self {
            Self::QuotaExhausted => AutoCooldown::UntilQuotaReset { fallback_secs: 300 },
            Self::RateLimited => AutoCooldown::RetryAfter { fallback_secs: 30 },
            Self::AuthFailed => AutoCooldown::UntilCleared,
            Self::ModelUnavailable => AutoCooldown::Secs(600),
            Self::UpstreamUnavailable | Self::Timeout | Self::Connection => AutoCooldown::Secs(30),
            Self::ContextOverflow
            | Self::Protocol
            | Self::InvalidRequest
            | Self::SlowStart
            | Self::Any
            | Self::Unknown => AutoCooldown::None,
        }
    }

    /// A failure that lasts for hours, or until someone signs in: a session on the instance
    /// gains nothing from asking it again.
    #[must_use]
    pub const fn outlasts_session(self) -> bool {
        matches!(self, Self::QuotaExhausted | Self::AuthFailed)
    }

    /// A failure that keeps the instance from serving new sessions for a while even where no
    /// stage takes the request over: new sessions then start elsewhere when they can.
    #[must_use]
    pub const fn marks_instance(self) -> bool {
        matches!(
            self,
            Self::QuotaExhausted | Self::RateLimited | Self::AuthFailed
        )
    }
}

impl fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
