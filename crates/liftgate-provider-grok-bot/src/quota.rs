//! Plan-quota reader (`DashboardService/GetSandUsageStatus` + best-effort `GetCurrentPeriodUsage`)
//! producing normalized [`ProviderQuotaSnapshot`] readings compatible with `liftgate-quota-ledger`.

use liftgate_grok_bot_proto::messages::{
    GetCurrentPeriodUsageRequest, GetCurrentPeriodUsageResponse, GetSandUsageStatusRequest,
    GetSandUsageStatusResponse, ProtoTimestamp, RPC_GET_CURRENT_PERIOD_USAGE,
    RPC_GET_SAND_USAGE_STATUS, SandAdditionalUsageLimitState,
};
use liftgate_http_transport::{HttpBinaryTransport, HttpSseTransport};
use liftgate_types::quota::{
    MeterStatus, QuotaCredits, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};

use crate::{
    client::{GrokBotInstanceConfig, GrokBotRpcClient, UnaryCallOptions},
    error::GrokBotRuntimeError,
};

/// Alias for [`liftgate_types::quota::QuotaSnapshot`] returned by [`read_plan_quota`].
pub type ProviderQuotaSnapshot = QuotaSnapshot;

/// Formats signed integer USD cents as a clean `"$X.YY"` string using integer arithmetic.
#[must_use]
pub fn format_usd_cents(cents: i64) -> String {
    let negative = cents < 0;
    let abs = cents.unsigned_abs();
    let dollars = abs / 100;
    let rem = abs % 100;
    if negative {
        format!("-${dollars}.{rem:02}")
    } else {
        format!("${dollars}.{rem:02}")
    }
}

/// Pure mapper converting `GetSandUsageStatusResponse` (and optional `GetCurrentPeriodUsageResponse`)
/// into a normalized [`ProviderQuotaSnapshot`].
#[must_use]
pub fn build_plan_quota_snapshot(
    usage: &GetSandUsageStatusResponse,
    period: Option<&GetCurrentPeriodUsageResponse>,
) -> ProviderQuotaSnapshot {
    let plan = usage
        .grok_plan_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            usage
                .included_usage_super_grok_plan
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            let p = usage.cursor_plan_name.trim();
            (!p.is_empty()).then_some(p)
        })
        .map(str::to_owned);

    let start_unix_ms = usage
        .current_period_start
        .map(ProtoTimestamp::to_unix_ms)
        .filter(|&ms| ms > 0)
        .and_then(|ms| u64::try_from(ms).ok())
        .or_else(|| {
            period
                .map(|p| p.billing_cycle_start)
                .filter(|&ms| ms > 0)
                .and_then(|ms| u64::try_from(ms).ok())
        });

    let resets_at_unix_ms = usage
        .next_reset_timestamp_utc
        .map(ProtoTimestamp::to_unix_ms)
        .filter(|&ms| ms > 0)
        .and_then(|ms| u64::try_from(ms).ok())
        .or_else(|| {
            period
                .map(|p| p.billing_cycle_end)
                .filter(|&ms| ms > 0)
                .and_then(|ms| u64::try_from(ms).ok())
        });

    let window_mins = match (start_unix_ms, resets_at_unix_ms) {
        (Some(start), Some(end)) if end > start => u32::try_from((end - start) / 60_000)
            .ok()
            .filter(|&m| m > 0),
        _ => None,
    };

    let (remaining, used_period_fallback) = match usage
        .usage_percent
        .and_then(RemainingFraction::from_used_percent)
    {
        Some(rem) => (Some(rem), false),
        None => {
            let fallback = period.and_then(|p| p.plan_usage.as_ref()).and_then(|pu| {
                pu.total_percent_used
                    .and_then(RemainingFraction::from_used_percent)
                    .or_else(|| {
                        if pu.limit > 0 {
                            RemainingFraction::saturating(
                                f64::from(pu.remaining) / f64::from(pu.limit),
                            )
                        } else {
                            None
                        }
                    })
            });
            (fallback, fallback.is_some())
        }
    };

    let primary_exhausted = remaining == Some(RemainingFraction::EMPTY)
        || (usage.has_non_zero_included_limit
            && !usage.has_available_usage
            && usage.usage_percent.is_some_and(|pct| pct >= 100.0));

    // Only attach Cursor's `GetCurrentPeriodUsage.display_message` when `GetCurrentPeriodUsage`
    // actually supplied `remaining`; when `GetSandUsageStatus.usage_percent` supplied Grok Bot's
    // own weekly meter, avoid mixing Cursor's separate monthly billing text into the meter note.
    let primary_note = if used_period_fallback {
        period
            .map(|p| p.display_message.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    } else {
        None
    };

    let mut meters = vec![QuotaMeter {
        id: "period".to_owned(),
        label: None,
        window_mins,
        remaining,
        resets_at_unix_ms,
        status: if primary_exhausted {
            MeterStatus::Exhausted
        } else {
            MeterStatus::Active
        },
        note: primary_note,
    }];

    if let Some(ref add_limit) = usage.additional_usage_limit
        && add_limit.state == SandAdditionalUsageLimitState::Limited
        && let Some(limit_cents) = add_limit.limit_cents.filter(|&c| c > 0)
    {
        let spent_cents = add_limit.spent_cents.unwrap_or(0).max(0);
        let rem_cents = limit_cents.saturating_sub(spent_cents);
        let add_remaining =
            RemainingFraction::saturating((rem_cents as f64) / (limit_cents as f64));
        let add_resets = add_limit
            .resets_at
            .map(ProtoTimestamp::to_unix_ms)
            .filter(|&ms| ms > 0)
            .and_then(|ms| u64::try_from(ms).ok())
            .or(resets_at_unix_ms);
        meters.push(QuotaMeter {
            id: "on_demand".to_owned(),
            label: Some("On-demand spend limit".to_owned()),
            window_mins,
            remaining: add_remaining,
            resets_at_unix_ms: add_resets,
            status: if add_remaining == Some(RemainingFraction::EMPTY) {
                MeterStatus::Exhausted
            } else {
                MeterStatus::Active
            },
            note: Some(format!(
                "{} / {}",
                format_usd_cents(spent_cents),
                format_usd_cents(limit_cents)
            )),
        });
    }

    let mut credits: Option<QuotaCredits> = None;
    if !usage.prepaid_balance_unknown
        && let Some(prepaid_cents) = usage.prepaid_available_cents
        && prepaid_cents > 0
    {
        credits.get_or_insert_with(QuotaCredits::default).balance =
            Some(format_usd_cents(prepaid_cents));
    } else if let Some(trial) = usage.sand_trial_credits
        && trial.remaining_cents > 0
    {
        credits.get_or_insert_with(QuotaCredits::default).balance =
            Some(format_usd_cents(trial.remaining_cents));
    }

    if let Some(resets) = u32::try_from(usage.available_banked_reset_count)
        .ok()
        .filter(|&n| n > 0)
    {
        credits
            .get_or_insert_with(QuotaCredits::default)
            .reset_credits = Some(resets);
    }

    // Per AGENTS.md invariant: `snapshot.blocked` comes ONLY from an explicit provider verdict,
    // never from silence (`would_refuse_send: None` -> `false`).
    let blocked = usage.would_refuse_send == Some(true) || usage.account_merge_pausing_bots;

    let note = start_unix_ms.map(|start| format!("period_start_unix_ms={start}"));

    ProviderQuotaSnapshot {
        plan,
        note,
        groups: vec![QuotaGroup {
            id: "grok-bot".to_owned(),
            label: "Grok Bot".to_owned(),
            models: None,
            meters,
        }],
        credits,
        blocked,
    }
}

/// Reads plan quota for a Grok Bot instance via `DashboardService/GetSandUsageStatus`
/// (plus best-effort `DashboardService/GetCurrentPeriodUsage`).
pub async fn read_plan_quota<T: HttpBinaryTransport + HttpSseTransport + Clone>(
    client: &GrokBotRpcClient<T>,
    config: &GrokBotInstanceConfig,
) -> Result<ProviderQuotaSnapshot, GrokBotRuntimeError> {
    let (usage, session) = client
        .call_unary_with_session::<_, GetSandUsageStatusResponse>(
            config,
            RPC_GET_SAND_USAGE_STATUS,
            &GetSandUsageStatusRequest,
            UnaryCallOptions::default(),
        )
        .await?;

    let team_id = session
        .team_id
        .and_then(|id| i32::try_from(id).ok())
        .filter(|&id| id > 0);
    let period_req = GetCurrentPeriodUsageRequest {
        team_id,
        include_pooled_usage: Some(true),
        personal_scope: team_id.is_none().then_some(true),
    };

    let period = client
        .call_unary::<_, GetCurrentPeriodUsageResponse>(
            config,
            RPC_GET_CURRENT_PERIOD_USAGE,
            &period_req,
        )
        .await
        .ok();

    Ok(build_plan_quota_snapshot(&usage, period.as_ref()))
}
