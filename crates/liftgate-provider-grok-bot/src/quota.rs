//! Plan quota from `DashboardService/GetSandUsageStatus`.

use liftgate_grok_bot_proto::messages::{
    Empty, GetSandUsageStatusResponse, SandAdditionalUsageLimitState, Timestamp, rpc,
};
use liftgate_types::quota::{
    MeterStatus, QuotaCredits, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};

use crate::{
    client::{RpcClient, UNARY_TIMEOUT},
    config::GrokBotInstanceConfig,
    error::GrokBotRuntimeError,
};

pub(crate) async fn read(
    client: &RpcClient,
    cfg: &GrokBotInstanceConfig,
) -> Result<QuotaSnapshot, GrokBotRuntimeError> {
    let (usage, _) = client
        .unary::<GetSandUsageStatusResponse>(
            cfg,
            rpc::GET_SAND_USAGE_STATUS,
            &Empty {},
            UNARY_TIMEOUT,
        )
        .await?;
    Ok(snapshot(&usage))
}

fn snapshot(usage: &GetSandUsageStatusResponse) -> QuotaSnapshot {
    let plan = [
        usage.grok_plan_label.as_deref(),
        usage.included_usage_super_grok_plan.as_deref(),
        Some(usage.cursor_plan_name.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(str::to_owned);
    let start = usage.current_period_start.and_then(Timestamp::unix_ms);
    let resets_at_unix_ms = usage.next_reset_timestamp_utc.and_then(Timestamp::unix_ms);
    let window_mins = match (start, resets_at_unix_ms) {
        (Some(start), Some(end)) if end > start => u32::try_from((end - start) / 60_000).ok(),
        _ => None,
    };
    let remaining = usage
        .usage_percent
        .and_then(RemainingFraction::from_used_percent);
    let exhausted = remaining == Some(RemainingFraction::EMPTY)
        || (usage.has_non_zero_included_limit
            && !usage.has_available_usage
            && usage.usage_percent.is_some_and(|pct| pct >= 100.0));
    let mut meters = vec![QuotaMeter {
        id: "period".to_owned(),
        label: None,
        window_mins,
        remaining,
        resets_at_unix_ms,
        status: if exhausted {
            MeterStatus::Exhausted
        } else {
            MeterStatus::Active
        },
        note: None,
    }];
    if let Some(limit) = usage.additional_usage_limit
        && limit.state() == SandAdditionalUsageLimitState::Limited
        && let Some(limit_cents) = limit.limit_cents.filter(|&c| c > 0)
    {
        let spent_cents = limit.spent_cents.unwrap_or(0).max(0);
        let remaining = RemainingFraction::saturating(
            limit_cents.saturating_sub(spent_cents) as f64 / limit_cents as f64,
        );
        meters.push(QuotaMeter {
            id: "on_demand".to_owned(),
            label: Some("On-demand spend limit".to_owned()),
            window_mins: None,
            remaining,
            resets_at_unix_ms: limit.resets_at.and_then(Timestamp::unix_ms),
            status: if remaining == Some(RemainingFraction::EMPTY) {
                MeterStatus::Exhausted
            } else {
                MeterStatus::Active
            },
            note: Some(format!("{} / {}", usd(spent_cents), usd(limit_cents))),
        });
    }
    let balance = if usage.prepaid_balance_unknown {
        None
    } else {
        usage.prepaid_available_cents.filter(|&c| c > 0)
    }
    .or_else(|| {
        usage
            .sand_trial_credits
            .map(|t| t.remaining_cents)
            .filter(|&c| c > 0)
    });
    let reset_credits = u32::try_from(usage.available_banked_reset_count)
        .ok()
        .filter(|&n| n > 0);
    let credits = (balance.is_some() || reset_credits.is_some()).then(|| QuotaCredits {
        balance: balance.map(usd),
        reset_credits,
        ..QuotaCredits::default()
    });
    QuotaSnapshot {
        plan,
        note: None,
        groups: vec![QuotaGroup {
            id: "grok-bot".to_owned(),
            label: "Grok Bot".to_owned(),
            models: None,
            meters,
        }],
        credits,
        // Only an explicit verdict blocks (AGENTS.md: never inferred from silence).
        blocked: usage.would_refuse_send == Some(true) || usage.account_merge_pausing_bots,
    }
}

fn usd(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}${}.{:02}", abs / 100, abs % 100)
}
