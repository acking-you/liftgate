//! Oh My Pi's official read-only quota command: `omp usage --json --redact --no-extensions`, and
//! `omp models --json --no-extensions` to confirm whether an instance has any signed-in provider
//! when `omp usage` exits non-zero.

use liftgate_types::quota::{
    MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};
use serde::Deserialize;
use serde_json::Value;

use crate::error::QuotaError;

/// Arguments that print every signed-in OMP provider's live usage limits as redacted JSON.
pub const OMP_USAGE_ARGS: [&str; 4] = ["usage", "--json", "--redact", "--no-extensions"];

/// Arguments that list every signed-in OMP provider's models as JSON without network refresh.
pub const OMP_MODELS_CHECK_ARGS: [&str; 3] = ["models", "--json", "--no-extensions"];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsagePayload {
    #[serde(default)]
    reports: Vec<UsageReport>,
    #[serde(default)]
    accounts_without_usage: Vec<UnreportedAccount>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnreportedAccount {
    #[serde(default)]
    provider: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageReport {
    provider: String,
    #[serde(default)]
    limits: Vec<UsageLimit>,
    #[serde(default)]
    metadata: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageLimit {
    #[serde(default)]
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    scope: Option<UsageScope>,
    #[serde(default)]
    window: Option<UsageWindow>,
    amount: UsageAmount,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageScope {
    #[serde(default)]
    model_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageWindow {
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    resets_at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageAmount {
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

impl UsageAmount {
    fn remaining_fraction(&self) -> Option<RemainingFraction> {
        if let Some(rem) = self.remaining_fraction.filter(|v| v.is_finite()) {
            return RemainingFraction::saturating(rem);
        }
        let used_frac = if let Some(uf) = self.used_fraction.filter(|v| v.is_finite()) {
            Some(uf)
        } else if let (Some(used), Some(limit)) = (self.used, self.limit)
            && used.is_finite()
            && limit.is_finite()
            && limit > 0.0
        {
            Some(used / limit)
        } else if self.unit.as_deref() == Some("percent")
            && let Some(used) = self.used.filter(|v| v.is_finite())
        {
            Some(used / 100.0)
        } else {
            None
        }?;
        RemainingFraction::saturating(1.0 - used_frac)
    }
}

/// Parses `omp usage --json --redact --no-extensions` into a [`QuotaSnapshot`].
pub fn parse_omp_usage(stdout: &str) -> Result<QuotaSnapshot, QuotaError> {
    let payload: UsagePayload = serde_json::from_str(stdout.trim())
        .map_err(|err| QuotaError::malformed("`omp usage --json`", &err))?;

    if payload.reports.is_empty() && payload.accounts_without_usage.is_empty() {
        return Err(QuotaError::SignedOut);
    }

    let mut plan: Option<String> = None;
    let mut groups = Vec::with_capacity(payload.reports.len());
    for report in payload.reports {
        if plan.is_none()
            && let Some(meta_plan) = report
                .metadata
                .as_ref()
                .and_then(|m| m.get("plan").or_else(|| m.get("tier")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            plan = Some(format!("{} ({meta_plan})", report.provider));
        }
        let mut meters = Vec::with_capacity(report.limits.len());
        let mut group_models: Vec<String> = Vec::new();
        for (idx, limit) in report.limits.into_iter().enumerate() {
            let remaining = limit.amount.remaining_fraction();
            let exhausted = limit.status.as_deref() == Some("exhausted")
                || remaining == Some(RemainingFraction::EMPTY);
            let status = if exhausted {
                MeterStatus::Exhausted
            } else {
                MeterStatus::Active
            };
            let window_mins = limit
                .window
                .as_ref()
                .and_then(|w| w.duration_ms)
                .map(|ms| ms / 60_000)
                .and_then(|mins| u32::try_from(mins).ok())
                .filter(|&mins| mins > 0);
            let resets_at_unix_ms = limit.window.as_ref().and_then(|w| w.resets_at);
            if let Some(model_id) = limit
                .scope
                .and_then(|s| s.model_id)
                .filter(|m| !m.trim().is_empty())
                && !group_models.contains(&model_id)
            {
                group_models.push(model_id);
            }
            let meter_id = if limit.id.trim().is_empty() {
                format!("{}:{idx}", report.provider)
            } else {
                format!("{}:{}", report.provider, limit.id)
            };
            let label = (!limit.label.trim().is_empty()).then_some(limit.label);
            meters.push(QuotaMeter {
                id: meter_id,
                label,
                window_mins,
                remaining,
                resets_at_unix_ms,
                status,
                note: None,
            });
        }
        if !meters.is_empty() {
            let models = (!group_models.is_empty()).then(|| group_models.join(", "));
            groups.push(QuotaGroup {
                id: report.provider.clone(),
                label: report.provider,
                models,
                meters,
            });
        }
    }

    if plan.is_none()
        && let Some(first) = groups.first()
    {
        plan = Some(first.label.clone());
    } else if plan.is_none()
        && let Some(first_unreported) = payload
            .accounts_without_usage
            .iter()
            .find(|a| !a.provider.trim().is_empty())
    {
        plan = Some(first_unreported.provider.clone());
    }

    Ok(QuotaSnapshot {
        plan,
        note: None,
        groups,
        credits: None,
        blocked: false,
    })
}

/// Parses `omp models --json --no-extensions` to check whether at least one non-loopback provider
/// is signed in.
pub fn parse_omp_has_models(stdout: &str) -> Result<bool, QuotaError> {
    #[derive(Deserialize)]
    struct ModelsOut {
        #[serde(default)]
        models: Vec<ModelRow>,
    }
    #[derive(Deserialize)]
    struct ModelRow {
        #[serde(default)]
        provider: String,
    }
    let parsed: ModelsOut = serde_json::from_str(stdout.trim())
        .map_err(|err| QuotaError::malformed("`omp models --json`", &err))?;
    Ok(parsed
        .models
        .iter()
        .any(|m| !m.provider.trim().is_empty() && !m.provider.eq_ignore_ascii_case("agy")))
}
