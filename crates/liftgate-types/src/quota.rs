//! Provider plan-quota wire types served by `GET /api/telemetry/quota`.
//!
//! Every stateful provider reports its remaining allowance through its own official CLI
//! (`agy usage`, `codex app-server` `account/rateLimits/read`, `grok usage --json`); the
//! adapters in `liftgate-provider-quota` normalize those answers into [`QuotaSnapshot`].

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::provider::ProviderDriverKind;

/// A remaining-allowance fraction in `0.0..=1.0`; decoding rejects anything else.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct RemainingFraction(f64);

/// A fraction outside `0.0..=1.0` or not finite.
#[derive(Clone, Copy, Debug, Error, PartialEq)]
#[error("remaining fraction {0} is outside 0..=1")]
pub struct FractionOutOfRange(pub f64);

impl RemainingFraction {
    pub const FULL: Self = Self(1.0);
    pub const EMPTY: Self = Self(0.0);

    /// Validates a fraction that must already lie in `0.0..=1.0`.
    pub fn new(value: f64) -> Result<Self, FractionOutOfRange> {
        if value.is_finite() && (0.0..=1.0).contains(&value) {
            Ok(Self(value))
        } else {
            Err(FractionOutOfRange(value))
        }
    }

    /// Clamps a provider-reported value (which may overshoot, e.g. `1.2`) into range;
    /// `None` when it is not a number at all.
    #[must_use]
    pub fn saturating(value: f64) -> Option<Self> {
        value.is_finite().then(|| Self(value.clamp(0.0, 1.0)))
    }

    /// Remaining share derived from a "used percent" (`0..=100`, clamped).
    #[must_use]
    pub fn from_used_percent(used: f64) -> Option<Self> {
        // `(100 - used) / 100` keeps whole percentages exact (80 used is 0.2, not 0.1999…).
        Self::saturating((100.0 - used) / 100.0)
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for RemainingFraction {
    type Error = FractionOutOfRange;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<RemainingFraction> for f64 {
    fn from(value: RemainingFraction) -> Self {
        value.0
    }
}

/// Whether a meter currently limits requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeterStatus {
    /// Counting down normally.
    #[default]
    Active,
    /// Used up until it resets.
    Exhausted,
    /// Not applying right now (for example a 5-hour window while the weekly one is used up).
    Paused,
    /// A status this build does not know (newer gateway).
    #[serde(other)]
    Unknown,
}

/// One rolling allowance window (5-hour, weekly, billing period, spend cap…).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaMeter {
    /// Stable id within its group (`gemini-5h`, `primary`, `period`).
    pub id: String,
    /// Provider wording, used when the window length alone does not name the meter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Window length in minutes (`300` = 5 hours, `10080` = weekly), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mins: Option<u32>,
    /// Share still available; `None` when the provider reports only the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<RemainingFraction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_unix_ms: Option<u64>,
    #[serde(default)]
    pub status: MeterStatus,
    /// Provider explanation for this meter (shown as a tooltip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Meters that share one pool (a model family, a metered limit id).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaGroup {
    pub id: String,
    pub label: String,
    /// Models drawing from this pool, as the provider lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<String>,
    #[serde(default)]
    pub meters: Vec<QuotaMeter>,
}

/// Prepaid or pay-as-you-go credit next to the plan allowance.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaCredits {
    /// Balance as the provider formats it (no unit conversion).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<String>,
    #[serde(default)]
    pub unlimited: bool,
    /// One-off full resets the account can redeem (Codex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<u32>,
}

/// Normalized plan allowance of one provider account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    /// Subscription tier (`pro`, `SuperGrok Heavy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Provider explanation of how the limits work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub groups: Vec<QuotaGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<QuotaCredits>,
    /// The provider says plan usage is blocked right now, whatever the meters show (Codex
    /// `ordinaryUsageAllowed: false`, a workspace out of credits, a reached spend control).
    /// `false` when it says nothing: unknown, not "usable".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
}

/// Why a provider's quota could not be read. Stable tags for API clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaFailureKind {
    /// The provider CLI is not on this machine.
    NotInstalled,
    /// The CLI is installed but not signed in to an account with a plan.
    SignedOut,
    /// This account type has no plan quota (for example an API-key login).
    Unsupported,
    Timeout,
    /// The CLI or its backend returned an error.
    Upstream,
    /// The CLI answered with a shape this build does not understand.
    Malformed,
    #[serde(other)]
    Unknown,
}

/// Failure summary safe to show to the dashboard (no internal cause chain).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaFailure {
    pub kind: QuotaFailureKind,
    pub message: String,
}

/// Quota of one configured provider.
///
/// `snapshot` alone is a current answer and `error` alone a failed read. Both together mean
/// the newest read failed for a passing reason (`timeout`, `upstream`) and `snapshot` is the
/// same login's last good answer, read at `fetched_at_unix_ms`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuota {
    pub provider_id: String,
    pub display_name: String,
    pub driver: ProviderDriverKind,
    /// `launch_revision` of the profile this answer was read with (as in the provider
    /// summaries), so a client can tell it from an answer for a profile since changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_revision: Option<String>,
    /// When `snapshot` (or, without one, the failure) was obtained from the provider (unix ms).
    pub fetched_at_unix_ms: u64,
    /// Served from the gateway's short-lived cache.
    #[serde(default)]
    pub cached: bool,
    /// Managed by the wheel (false when paused). Absent for on-demand profiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_refresh: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<QuotaSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<QuotaFailure>,
}

/// Response of `GET /api/telemetry/quota`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaReport {
    #[serde(default)]
    pub providers: Vec<ProviderQuota>,
}

/// Whether a quota window can be estimated, and how much of one the estimate rests on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstimateConfidence {
    /// Too little of a window was used while the gateway sampled it: no estimate yet.
    #[default]
    None,
    /// Pricing is incomplete: some of the usage behind the share used ran on models without a
    /// price (`unpriced_calls`). The share fell all the same while that cost is unknown, so a
    /// window would read too small: no estimate until those models have a price.
    Unpriced,
    /// Under a tenth of a window observed.
    Low,
    /// A tenth to three tenths.
    Medium,
    /// Over three tenths.
    High,
    /// A level this build does not know (newer gateway).
    #[serde(other)]
    Unknown,
}

/// The USD size of one quota meter's window, estimated from how far its remaining share fell
/// while the gateway priced the instance's usage (API-equivalent prices from the price book).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaMeterEstimate {
    pub group_id: String,
    #[serde(default)]
    pub group_label: String,
    pub meter_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Window length in minutes (`300` = 5 hours, `10080` = weekly), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mins: Option<u32>,
    /// Share left at the latest sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<RemainingFraction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_unix_ms: Option<u64>,
    /// When the latest sample was read from the provider.
    #[serde(default)]
    pub sampled_at_unix_ms: u64,
    /// Estimated USD of a full window; absent until enough of a window was observed, and
    /// while pricing is incomplete (`confidence` says which).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_usd: Option<f64>,
    /// `window_usd` times the share left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_usd: Option<f64>,
    /// `window_usd` times the share used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_usd: Option<f64>,
    /// Share of a window consumed across the sampled intervals the estimate uses.
    #[serde(default)]
    pub observed_fraction: f64,
    /// USD the gateway priced for the instance over those same intervals.
    #[serde(default)]
    pub observed_usd: f64,
    /// Sampled intervals behind the estimate.
    #[serde(default)]
    pub intervals: u32,
    /// Distinct windows (between resets) those intervals fall in.
    #[serde(default)]
    pub windows: u32,
    #[serde(default)]
    pub confidence: EstimateConfidence,
    /// Calls on unpriced models in those intervals, left out of `observed_usd`. Any of them
    /// withholds the estimate.
    #[serde(default)]
    pub unpriced_calls: u64,
    /// When the current window began (`resets_at` minus its length), when both are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_start_unix_ms: Option<u64>,
    /// What the gateway priced for the instance since the current window began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_spend_usd: Option<f64>,
    /// What it priced over the last hour, for a burn rate.
    #[serde(default)]
    pub last_hour_usd: f64,
}

/// The quota estimates of one instance, in the order its provider lists its meters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstanceQuotaEstimate {
    pub provider_id: String,
    #[serde(default)]
    pub meters: Vec<QuotaMeterEstimate>,
}

/// Response of `GET /api/telemetry/quota/estimates`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaEstimateReport {
    #[serde(default)]
    pub generated_at_unix_ms: u64,
    /// How far back the samples behind the estimates reach.
    #[serde(default)]
    pub lookback_ms: u64,
    #[serde(default)]
    pub instances: Vec<InstanceQuotaEstimate>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_decoding_rejects_out_of_range_and_clamps_on_request() {
        assert!(serde_json::from_str::<RemainingFraction>("1.5").is_err());
        assert!(serde_json::from_str::<RemainingFraction>("-0.1").is_err());
        let ok: RemainingFraction = serde_json::from_str("0.25").unwrap();
        assert!((ok.get() - 0.25).abs() < f64::EPSILON);
        assert_eq!(
            RemainingFraction::saturating(1.2),
            Some(RemainingFraction::FULL)
        );
        assert_eq!(RemainingFraction::saturating(f64::NAN), None);
        assert_eq!(
            RemainingFraction::from_used_percent(100.0),
            Some(RemainingFraction::EMPTY)
        );
        assert_eq!(
            RemainingFraction::from_used_percent(80.0).map(RemainingFraction::get),
            Some(0.2)
        );
    }

    #[test]
    fn unknown_tags_decode_to_catch_alls() {
        let status: MeterStatus = serde_json::from_str("\"throttled\"").unwrap();
        assert_eq!(status, MeterStatus::Unknown);
        let kind: QuotaFailureKind = serde_json::from_str("\"new_kind\"").unwrap();
        assert_eq!(kind, QuotaFailureKind::Unknown);
    }
}
