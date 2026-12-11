//! Oh My Pi's official read-only quota command, `omp usage --json --redact --no-extensions`
//! (account names and ids masked, nothing loaded beside `omp` itself), and
//! `omp models --json --no-extensions`, which tells a signed-out instance from a failed read.

use liftgate_types::quota::{
    MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};
use serde::Deserialize;

use crate::error::QuotaError;

/// Prints the usage limits of every account the instance is signed in to.
pub const OMP_USAGE_ARGS: [&str; 4] = ["usage", "--json", "--redact", "--no-extensions"];

/// Lists the models of every provider the instance is signed in to.
pub const OMP_MODELS_ARGS: [&str; 3] = ["models", "--json", "--no-extensions"];

/// The provider `lg config omp` registers in Oh My Pi: the gateway's own models, no sign-in.
const LIFTGATE_PROVIDER_ID: &str = "agy";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    #[serde(default)]
    reports: Vec<Report>,
    #[serde(default)]
    accounts_without_usage: Vec<Account>,
}

#[derive(Deserialize)]
struct Account {
    #[serde(default)]
    provider: String,
}

/// One account's limits.
#[derive(Deserialize)]
struct Report {
    provider: String,
    #[serde(default)]
    limits: Vec<Limit>,
    #[serde(default)]
    metadata: Metadata,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    #[serde(default)]
    subscription_plan: Option<String>,
}

#[derive(Deserialize)]
struct Limit {
    #[serde(default)]
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    scope: Scope,
    #[serde(default)]
    window: Window,
    amount: Amount,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    #[serde(default)]
    duration_ms: Option<f64>,
    #[serde(default)]
    resets_at: Option<f64>,
}

/// A time in milliseconds as a whole number; a provider's may carry a fraction.
fn whole_ms(ms: f64) -> Option<u64> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "finite and non-negative here, and `as` saturates at `u64::MAX`"
    )]
    (ms.is_finite() && ms >= 0.0).then(|| ms.round() as u64)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Amount {
    #[serde(default)]
    used: Option<f64>,
    #[serde(default)]
    limit: Option<f64>,
    #[serde(default)]
    used_fraction: Option<f64>,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default)]
    unit: Option<String>,
}

impl Amount {
    /// The share left, from whichever fields the provider filled, in Oh My Pi's own order: the
    /// used fraction, used of the limit, used as a percentage, then the remaining fraction.
    fn remaining(&self) -> Option<RemainingFraction> {
        let from_used = self
            .used_fraction
            .or_else(|| Some(self.used? / self.limit.filter(|&limit| limit > 0.0)?))
            .or_else(|| {
                Some(
                    self.used
                        .filter(|_| self.unit.as_deref() == Some("percent"))?
                        / 100.0,
                )
            })
            .map(|used| 1.0 - used);
        RemainingFraction::saturating(from_used.or(self.remaining_fraction)?)
    }
}

/// Parses `omp usage --json`: a quota group per account with limits. With no account listed at
/// all it is [`QuotaError::SignedOut`], which the models `omp` lists must confirm: a provider
/// that reports no usage (one signed in to with a key) is not listed either.
pub fn parse_omp_usage(stdout: &str) -> Result<QuotaSnapshot, QuotaError> {
    let usage: Usage = serde_json::from_str(stdout.trim())
        .map_err(|err| QuotaError::malformed("`omp usage --json`", &err))?;
    if usage.reports.is_empty() && usage.accounts_without_usage.is_empty() {
        return Err(QuotaError::SignedOut);
    }
    let plan = usage
        .reports
        .iter()
        .find_map(|report| {
            let plan = report.metadata.subscription_plan.as_deref()?.trim();
            (!plan.is_empty()).then(|| format!("{} ({plan})", report.provider))
        })
        .or_else(|| {
            let providers = usage.reports.iter().map(|report| &report.provider);
            let unreported = usage.accounts_without_usage.iter().map(|a| &a.provider);
            providers
                .chain(unreported)
                .find(|p| !p.trim().is_empty())
                .cloned()
        });

    let mut groups: Vec<QuotaGroup> = Vec::with_capacity(usage.reports.len());
    for report in usage.reports {
        if report.limits.is_empty() {
            continue;
        }
        // A provider's second account is told from its first by the (masked) account id.
        let account = report
            .limits
            .iter()
            .find_map(|l| l.scope.account_id.clone());
        let taken = |id: &str| groups.iter().any(|group| group.id == id);
        let mut id = report.provider.clone();
        if taken(&id) {
            let suffix = account.unwrap_or_else(|| groups.len().to_string());
            id = format!("{id}:{suffix}");
        }
        let mut models: Vec<String> = Vec::new();
        let meters = report
            .limits
            .into_iter()
            .enumerate()
            .map(|(idx, limit)| {
                if let Some(model) = limit.scope.model_id.filter(|m| !m.trim().is_empty())
                    && !models.contains(&model)
                {
                    models.push(model);
                }
                let remaining = limit.amount.remaining();
                let exhausted = limit.status.as_deref() == Some("exhausted")
                    || remaining == Some(RemainingFraction::EMPTY);
                QuotaMeter {
                    id: if limit.id.trim().is_empty() {
                        idx.to_string()
                    } else {
                        limit.id
                    },
                    label: Some(limit.label).filter(|label| !label.trim().is_empty()),
                    window_mins: limit
                        .window
                        .duration_ms
                        .and_then(whole_ms)
                        .and_then(|ms| u32::try_from(ms / 60_000).ok())
                        .filter(|&mins| mins > 0),
                    remaining,
                    resets_at_unix_ms: limit.window.resets_at.and_then(whole_ms),
                    status: if exhausted {
                        MeterStatus::Exhausted
                    } else {
                        MeterStatus::Active
                    },
                    note: None,
                }
            })
            .collect();
        groups.push(QuotaGroup {
            label: id.clone(),
            id,
            models: (!models.is_empty()).then(|| models.join(", ")),
            meters,
        });
    }
    Ok(QuotaSnapshot {
        plan,
        note: None,
        groups,
        credits: None,
        blocked: false,
    })
}

/// Whether `omp models --json` lists a model of any provider but Liftgate's own: the instance
/// is signed in somewhere.
pub fn parse_omp_signed_in(stdout: &str) -> Result<bool, QuotaError> {
    #[derive(Deserialize)]
    struct Listed {
        #[serde(default)]
        models: Vec<Account>,
    }
    let listed: Listed = serde_json::from_str(stdout.trim())
        .map_err(|err| QuotaError::malformed("`omp models --json`", &err))?;
    Ok(listed.models.iter().any(|model| {
        let provider = model.provider.trim();
        !provider.is_empty() && !provider.eq_ignore_ascii_case(LIFTGATE_PROVIDER_ID)
    }))
}
