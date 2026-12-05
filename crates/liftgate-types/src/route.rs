//! Model orchestration routes: several provider/model members behind one `route:<id>`
//! selector. A session picks a member when it starts (by weight or priority) and stays pinned to
//! it; it moves to another member only before its first byte, and only on a condition its route
//! lists in `fallback_on`.
//!
//! Pure data: no async runtime, HTTP or I/O.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::ModelId;
use crate::provider::{
    MAX_PROVIDER_ID_BYTES, OptimizationPolicy, ProviderId, SlugFault, check_id_slug,
};

/// URL and header prefix that selects an orchestrated route instead of a single provider.
pub const ROUTE_SPEC_PREFIX: &str = "route:";

/// Maximum length in ASCII bytes of a [`RouteId`]: the same as a provider ID's.
pub const MAX_ROUTE_ID_BYTES: usize = MAX_PROVIDER_ID_BYTES;

/// Default passive cooldown duration (5 minutes) applied to a failed route member.
pub use liftgate_config_defaults::DEFAULT_ROUTE_COOLDOWN_SECS;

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

/// How a route picks among its ready primary members.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteStrategy {
    /// In proportion to their weights.
    #[default]
    Weighted,
    /// The first in configuration order.
    Priority,
    /// A strategy a newer version wrote; picks as [`Self::Priority`] does.
    #[serde(other)]
    Unknown,
}

impl RouteStrategy {
    /// Canonical lowercase snake_case slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weighted => "weighted",
            Self::Priority => "priority",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a strategy slug case-insensitively.
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "weighted" => Some(Self::Weighted),
            "priority" => Some(Self::Priority),
            _ => None,
        }
    }
}

impl fmt::Display for RouteStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tier of a member inside a [`RouteConfig`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteMemberRole {
    /// Picked first, according to [`RouteConfig::strategy`].
    #[default]
    Primary,
    /// Picked, in configuration order, when no primary member is ready and uncooled.
    Fallback,
    /// A role a newer version wrote: the member is never picked.
    #[serde(other)]
    Unknown,
}

impl RouteMemberRole {
    /// Canonical lowercase snake_case slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Fallback => "fallback",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for RouteMemberRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What may move a session to another member of its route, before its first byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackCondition {
    /// The member's plan or account quota is used up.
    QuotaExhausted,
    /// The member is rate limited (HTTP 429). Opt-in: a passing burst is not a reason to move.
    RateLimited,
    /// A condition a newer version wrote: never met here.
    #[serde(other)]
    Unknown,
}

impl FallbackCondition {
    /// Canonical lowercase snake_case slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QuotaExhausted => "quota_exhausted",
            Self::RateLimited => "rate_limited",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a fallback condition slug case-insensitively (accepting `_` or `-` separators).
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "quota_exhausted" => Some(Self::QuotaExhausted),
            "rate_limited" => Some(Self::RateLimited),
            _ => None,
        }
    }
}

impl fmt::Display for FallbackCondition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

const fn default_member_weight() -> u32 {
    1
}

/// One provider, and the model it runs, in a [`RouteConfig`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteMemberConfig {
    pub provider: ProviderId,
    /// The model the member runs; without one, the model the caller asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    /// Share of new sessions under [`RouteStrategy::Weighted`]; `0` starts none.
    #[serde(default = "default_member_weight")]
    pub weight: u32,
    #[serde(default)]
    pub role: RouteMemberRole,
    /// Keys a newer version wrote, kept when `routes.json` is rewritten.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl RouteMemberConfig {
    /// A member with weight 1.
    #[must_use]
    pub fn new(provider: ProviderId, model: Option<ModelId>, role: RouteMemberRole) -> Self {
        Self {
            provider,
            model,
            weight: default_member_weight(),
            role,
            extra: BTreeMap::new(),
        }
    }
}

/// `provider`, or `provider:model`.
impl fmt::Display for RouteMemberConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.model {
            Some(model) => write!(f, "{}:{}", self.provider, model.as_str()),
            None => write!(f, "{}", self.provider),
        }
    }
}

const fn default_cooldown_secs() -> u64 {
    DEFAULT_ROUTE_COOLDOWN_SECS
}

const fn default_route_enabled() -> bool {
    true
}

/// One model orchestration route (`route:<id>`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteConfig {
    pub id: RouteId,
    #[serde(default)]
    pub strategy: RouteStrategy,
    #[serde(default)]
    pub members: Vec<RouteMemberConfig>,
    /// What moves a session to another member, before its first byte.
    #[serde(default = "RouteConfig::default_fallback_on")]
    pub fallback_on: Vec<FallbackCondition>,
    /// Overrides the members' optimization policy for this route's sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<OptimizationPolicy>,
    /// How long a failed member is passed over.
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default = "default_route_enabled")]
    pub enabled: bool,
    /// Keys a newer version wrote, kept when `routes.json` is rewritten.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl RouteConfig {
    /// An enabled route over `members`, with the defaults a `routes.json` entry gets.
    #[must_use]
    pub fn new(id: RouteId, members: Vec<RouteMemberConfig>) -> Self {
        Self {
            id,
            strategy: RouteStrategy::default(),
            members,
            fallback_on: Self::default_fallback_on(),
            optimization: None,
            cooldown_secs: DEFAULT_ROUTE_COOLDOWN_SECS,
            enabled: true,
            extra: BTreeMap::new(),
        }
    }

    /// What a route that names no condition falls back on: quota exhaustion only, never a
    /// passing rate limit.
    #[must_use]
    pub fn default_fallback_on() -> Vec<FallbackCondition> {
        vec![FallbackCondition::QuotaExhausted]
    }

    /// Returns `true` when this route permits falling back on `reason`.
    #[must_use]
    pub fn allows_fallback(&self, reason: FallbackCondition) -> bool {
        reason != FallbackCondition::Unknown && self.fallback_on.contains(&reason)
    }
}

/// `routes.json`: every model orchestration route.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RouteRegistryConfig {
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    /// Keys a newer version wrote, kept when the file is rewritten.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl RouteRegistryConfig {
    /// Looks up a route by its validated [`RouteId`].
    #[must_use]
    pub fn get(&self, id: &RouteId) -> Option<&RouteConfig> {
        self.routes.iter().find(|r| &r.id == id)
    }

    /// Mutably looks up a route by its validated [`RouteId`].
    pub fn get_mut(&mut self, id: &RouteId) -> Option<&mut RouteConfig> {
        self.routes.iter_mut().find(|r| &r.id == id)
    }

    /// Inserts `route` or replaces an existing entry with the same [`RouteId`].
    pub fn upsert(&mut self, route: RouteConfig) {
        if let Some(existing) = self.get_mut(&route.id) {
            *existing = route;
        } else {
            self.routes.push(route);
        }
    }

    /// Removes the route with `id`, returning `true` when an entry was deleted.
    pub fn remove(&mut self, id: &RouteId) -> bool {
        let before = self.routes.len();
        self.routes.retain(|r| &r.id != id);
        self.routes.len() != before
    }

    /// Keeps the first route of each ID and each condition of a route once.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        let mut seen_routes = HashSet::with_capacity(self.routes.len());
        self.routes.retain(|r| seen_routes.insert(r.id.clone()));
        for route in &mut self.routes {
            let mut seen = HashSet::with_capacity(route.fallback_on.len());
            route.fallback_on.retain(|cond| seen.insert(*cond));
        }
        self
    }
}

/// A session moved from one member of its route to another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteFallbackEvent {
    pub timestamp_secs: u64,
    pub session_key: String,
    pub route_id: RouteId,
    pub from_provider: ProviderId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_model: Option<ModelId>,
    pub to_provider: ProviderId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_model: Option<ModelId>,
    pub reason: FallbackCondition,
}

/// A member passed over until `expires_at_secs`: one model of a provider, or all of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCooldownSnapshot {
    pub provider: ProviderId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    pub reason: FallbackCondition,
    pub expires_at_secs: u64,
}

impl RouteCooldownSnapshot {
    /// Whether this cooldown holds `member` back: the same provider, and the same model or every
    /// model of it.
    #[must_use]
    pub fn applies_to(&self, member: &RouteMemberConfig) -> bool {
        self.provider == member.provider && (self.model.is_none() || self.model == member.model)
    }
}

/// Every route with its members' cooldowns and the latest fallbacks
/// (`GET /api/telemetry/routes`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoutesOverview {
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    #[serde(default)]
    pub cooldowns: Vec<RouteCooldownSnapshot>,
    /// Newest first.
    #[serde(default)]
    pub recent_fallbacks: Vec<RouteFallbackEvent>,
}

/// One route with its members' cooldowns and its latest fallbacks
/// (`GET /api/telemetry/routes/{route_id}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteDetail {
    pub route: RouteConfig,
    #[serde(default)]
    pub cooldowns: Vec<RouteCooldownSnapshot>,
    /// Newest first.
    #[serde(default)]
    pub recent_fallbacks: Vec<RouteFallbackEvent>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_id_validates_normalizes_and_formats() {
        let id = RouteId::try_new("Coding-Team_1").unwrap();
        assert_eq!(id.as_str(), "coding-team_1");
        assert_eq!(id.to_string(), "coding-team_1");
        assert_eq!(id.to_prefixed(), "route:coding-team_1");

        assert_eq!(RouteId::try_new(""), Err(RouteIdError::Empty));
        assert_eq!(RouteId::try_new("   "), Err(RouteIdError::Empty));
        for bad in [
            "-leading-dash",
            "_leading_underscore",
            "has space",
            "has:colon",
        ] {
            assert_eq!(
                RouteId::try_new(bad),
                Err(RouteIdError::InvalidCharacters),
                "{bad}"
            );
        }
        assert!(RouteId::try_new("a".repeat(MAX_ROUTE_ID_BYTES)).is_ok());
        let too_long = "a".repeat(MAX_ROUTE_ID_BYTES + 1);
        assert_eq!(RouteId::try_new(&too_long), Err(RouteIdError::TooLong));
    }

    #[test]
    fn route_id_parse_prefixed_handles_case_and_rejects_bad_inputs() {
        assert_eq!(
            RouteId::parse_prefixed("route:coding").unwrap().as_str(),
            "coding"
        );
        assert_eq!(
            RouteId::parse_prefixed("  ROUTE:Fast_Lane-2  ")
                .unwrap()
                .as_str(),
            "fast_lane-2"
        );
        assert_eq!(RouteId::strip_prefix("Route:x"), Some("x"));
        assert_eq!(RouteId::strip_prefix("coding"), None);
        for bad in [
            "coding",
            "route:",
            "route: coding",
            "route:-bad",
            "route:bad/path",
        ] {
            assert!(RouteId::parse_prefixed(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn route_id_serde_round_trip_validates() {
        let json = serde_json::to_string(&RouteId::try_new("coding").unwrap()).unwrap();
        assert_eq!(json, r#""coding""#);
        let parsed: RouteId = serde_json::from_str(r#""Coding_2""#).unwrap();
        assert_eq!(parsed.as_str(), "coding_2");
        assert!(serde_json::from_str::<RouteId>(r#""-bad""#).is_err());
    }

    #[test]
    fn slugs_round_trip_and_unknown_values_from_newer_versions_load() {
        for strategy in [RouteStrategy::Weighted, RouteStrategy::Priority] {
            assert_eq!(RouteStrategy::from_slug(strategy.as_str()), Some(strategy));
            assert_eq!(serde_json::to_value(strategy).unwrap(), strategy.as_str());
        }
        assert_eq!(RouteStrategy::from_slug("unknown"), None);
        for cond in [
            FallbackCondition::QuotaExhausted,
            FallbackCondition::RateLimited,
        ] {
            assert_eq!(FallbackCondition::from_slug(cond.as_str()), Some(cond));
        }
        assert_eq!(
            FallbackCondition::from_slug("Rate-Limited"),
            Some(FallbackCondition::RateLimited)
        );
        assert_eq!(FallbackCondition::from_slug("timeout"), None);

        // A route a newer version wrote still loads, and keeps what this one cannot read.
        let raw = r#"{
            "version": 2,
            "routes": [{
                "id": "coding",
                "strategy": "cheapest",
                "fallback_on": ["quota_exhausted", "budget_exceeded"],
                "members": [{ "provider": "openai", "role": "shadow", "budget": { "daily_usd": 5 } }],
                "label": "Coding"
            }]
        }"#;
        let reg: RouteRegistryConfig = serde_json::from_str(raw).unwrap();
        let route = reg.routes.first().unwrap();
        assert_eq!(route.strategy, RouteStrategy::Unknown);
        assert_eq!(
            route.fallback_on,
            [
                FallbackCondition::QuotaExhausted,
                FallbackCondition::Unknown
            ]
        );
        assert!(!route.allows_fallback(FallbackCondition::Unknown));
        let member = route.members.first().unwrap();
        assert_eq!(member.role, RouteMemberRole::Unknown);
        let rewritten = serde_json::to_value(&reg).unwrap();
        assert_eq!(rewritten["version"], 2);
        assert_eq!(rewritten["routes"][0]["label"], "Coding");
        assert_eq!(
            rewritten["routes"][0]["members"][0]["budget"]["daily_usd"],
            5
        );
    }

    #[test]
    fn route_config_defaults_and_member_labels() {
        let raw = r#"{
            "id": "coding",
            "members": [
                { "provider": "openai", "model": "gpt-5.4" },
                { "provider": "anthropic" }
            ]
        }"#;
        let cfg: RouteConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg.strategy, RouteStrategy::Weighted);
        assert_eq!(cfg.cooldown_secs, DEFAULT_ROUTE_COOLDOWN_SECS);
        assert!(cfg.enabled);
        assert!(cfg.allows_fallback(FallbackCondition::QuotaExhausted));
        assert!(!cfg.allows_fallback(FallbackCondition::RateLimited));
        let labels: Vec<String> = cfg.members.iter().map(ToString::to_string).collect();
        assert_eq!(labels, ["openai:gpt-5.4", "anthropic"]);
        assert!(
            cfg.members
                .iter()
                .all(|m| m.weight == 1 && m.role == RouteMemberRole::Primary)
        );

        let cooldown = |model: Option<&str>| RouteCooldownSnapshot {
            provider: ProviderId::openai(),
            model: model.map(|m| ModelId::try_new(m).unwrap()),
            reason: FallbackCondition::QuotaExhausted,
            expires_at_secs: 1,
        };
        let [gpt, anthropic] = [&cfg.members[0], &cfg.members[1]];
        assert!(cooldown(None).applies_to(gpt));
        assert!(cooldown(Some("gpt-5.4")).applies_to(gpt));
        assert!(!cooldown(Some("o3")).applies_to(gpt));
        assert!(!cooldown(None).applies_to(anthropic));
    }

    #[test]
    fn route_registry_crud_and_normalize() {
        let coding_id = RouteId::try_new("coding").unwrap();
        let fast_id = RouteId::try_new("fast").unwrap();
        let route = |id: &RouteId, fallback_on: Vec<FallbackCondition>| RouteConfig {
            id: id.clone(),
            strategy: RouteStrategy::Priority,
            members: vec![],
            fallback_on,
            optimization: None,
            cooldown_secs: DEFAULT_ROUTE_COOLDOWN_SECS,
            enabled: true,
            extra: BTreeMap::new(),
        };
        let mut reg = RouteRegistryConfig::default();
        let quota = FallbackCondition::QuotaExhausted;
        reg.upsert(route(&coding_id, vec![quota, quota]));
        reg.routes.push(route(&coding_id, vec![]));
        reg.upsert(route(&fast_id, vec![FallbackCondition::RateLimited]));

        let mut norm = reg.normalized();
        assert_eq!(norm.routes.len(), 2);
        assert_eq!(norm.get(&coding_id).unwrap().fallback_on, vec![quota]);
        assert!(norm.remove(&fast_id));
        assert!(!norm.remove(&fast_id));
        assert!(norm.get(&fast_id).is_none());
    }
}
