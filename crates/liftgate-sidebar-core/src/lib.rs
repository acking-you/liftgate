//! Data and actions shared by the desktop sidebar and its CLI.
#![forbid(unsafe_code)]

mod calendar;
mod snapshot;
mod target;
pub mod translation;

use std::collections::HashMap;

use liftgate_core::{
    error::CliError,
    state::{StatePaths, now_unix_ms},
};
use liftgate_types::{
    pricing::ProviderUsage,
    provider::{ProviderDriverKind, ProviderFamily},
    quota::{MeterStatus, ProviderQuota, QuotaFailureKind, QuotaMeterEstimate},
    telemetry::{ProviderReadiness, ProviderTelemetrySummary},
};

use calendar::Calendar;
pub use snapshot::*;
pub use target::{
    SidebarError, cli_executable, open_web_route, set_active_provider, start_local_gateway,
};

pub fn sidebar_directory(config: &SidebarConfig) -> Result<std::path::PathBuf, SidebarError> {
    Ok(StatePaths::resolve(config.state_dir.clone())?.sidebar_dir())
}

/// A loaded desktop library must keep its assets until the process exits.
pub fn hold_bundle(config: &SidebarConfig) -> Result<std::fs::File, SidebarError> {
    let file = StatePaths::resolve(config.state_dir.clone())?.open_sidebar_lock()?;
    file.try_lock_shared().map_err(|_| SidebarError::Updating)?;
    Ok(file)
}

/// Quota is optional. A failed time series must never turn a paid period into a free one.
pub async fn fetch_snapshot(
    config: &SidebarConfig,
    options: &SnapshotOptions,
) -> Result<SidebarSnapshot, SidebarError> {
    let paths = StatePaths::resolve(config.state_dir.clone())?;
    let target = target::resolve(&paths, config, options.target_override.as_deref())?;
    let mut snap = SidebarSnapshot {
        generated_at_unix_ms: now_unix_ms(),
        gateway: target.gateway,
        web_links: target::LINKS,
        ..SidebarSnapshot::default()
    };
    let client = target.client;
    let telemetry = if snap.gateway.starting {
        None
    } else {
        match client.fetch_telemetry().await {
            Ok(s) => Some(s),
            Err(err) => {
                snap.gateway.error = Some(
                    match err {
                        CliError::PairingRequired { .. }
                        | CliError::GatewayHttpStatus {
                            status: 401 | 403, ..
                        } => "access_denied",
                        _ => "unreachable",
                    }
                    .into(),
                );
                None
            }
        }
    };
    let Some(telemetry) = telemetry else {
        if target.managed_local && snap.gateway.error.as_deref() != Some("access_denied") {
            snap.instances = offline_instances(&paths);
        }
        snap.count_instances();
        return Ok(snap);
    };

    snap.gateway.connected = true;
    snap.gateway.gateway_version = Some(telemetry.gateway_version.into_owned());
    snap.gateway.active_provider_id = Some(telemetry.active_provider.clone());
    let calendar = Calendar::local(options.tz_offset_mins);
    let (series, quota, estimates) = tokio::join!(
        client.fetch_usage_series(&calendar.bounds),
        client.fetch_quota(None, options.refresh_quota, !options.refresh_quota),
        client.fetch_quota_estimates(),
    );
    let mut activity = series.ok().and_then(|s| calendar.summarize(s));
    let quotas: HashMap<_, _> = quota
        .iter()
        .flat_map(|q| &q.providers)
        .map(|p| (p.provider_id.as_str(), p))
        .collect();
    let estimates: HashMap<_, _> = estimates
        .iter()
        .flat_map(|e| &e.instances)
        .flat_map(|i| {
            i.meters.iter().map(move |m| {
                (
                    (
                        i.provider_id.as_str(),
                        m.group_id.as_str(),
                        m.meter_id.as_str(),
                    ),
                    m,
                )
            })
        })
        .collect();
    // The snapshot already has the all-time counters. Do not download the per-model report too.
    let totals: HashMap<_, _> = telemetry
        .usage
        .by_provider
        .iter()
        .map(|p| (p.provider_id.as_str(), p))
        .collect();

    snap.instances = telemetry
        .providers
        .iter()
        .map(|p| {
            let id = p.id.as_str();
            let quota = quotas
                .get(id)
                .copied()
                .filter(|q| q.driver == p.driver && q.launch_revision == p.launch_revision);
            let mut instance = account(p, quota, totals.get(id).copied(), &estimates);
            instance.activity = activity.as_mut().map(|report| {
                report
                    .providers
                    .remove(id)
                    .unwrap_or_else(|| calendar.empty())
            });
            instance
        })
        .collect();
    snap.instances.sort_by_key(|i| {
        std::cmp::Reverse((
            i.active,
            i.logged_in,
            i.enabled,
            i.activity.as_ref().map(|a| a.tokens_30d),
        ))
    });
    snap.overview = SidebarOverview {
        active_provider_id: Some(telemetry.active_provider),
        primary_quota: snap.instances.iter().filter(|p| p.logged_in).find_map(pill),
        tokens_all: Some(telemetry.usage.tokens.total()),
        cost_all_usd: Some(telemetry.usage.cost_usd),
        activity: activity.map(|report| report.total),
        ..SidebarOverview::default()
    };
    snap.count_instances();
    Ok(snap)
}

impl SidebarSnapshot {
    fn count_instances(&mut self) {
        self.overview.total_count = self.instances.len();
        self.overview.enabled_count = self.instances.iter().filter(|p| p.enabled).count();
        self.overview.logged_in_count = self.instances.iter().filter(|p| p.logged_in).count();
    }
}

fn offline_instances(paths: &StatePaths) -> Vec<SidebarInstance> {
    let registry = paths.read_provider_registry();
    let active = registry.effective_active();
    registry
        .providers
        .iter()
        .filter(|p| {
            p.chosen_for_routing(registry.active_provider.as_ref()) || p.has_discovery_settings()
        })
        .map(|p| SidebarInstance {
            id: p.id.to_string(),
            display_name: p.display_name.clone(),
            driver: p.driver.as_str().to_owned(),
            brand_key: infer_brand_key(
                p.driver,
                p.id.as_str(),
                &p.display_name,
                p.endpoint.as_deref(),
            )
            .to_owned(),
            family: Some(p.driver.family()),
            enabled: p.enabled,
            active: &p.id == active,
            default_model: p.default_model.to_string(),
            ..SidebarInstance::default()
        })
        .collect()
}

type Estimates<'a> = HashMap<(&'a str, &'a str, &'a str), &'a QuotaMeterEstimate>;

fn account(
    p: &ProviderTelemetrySummary,
    quota: Option<&ProviderQuota>,
    total: Option<&ProviderUsage>,
    estimates: &Estimates<'_>,
) -> SidebarInstance {
    let snapshot = quota.and_then(|q| q.snapshot.as_ref());
    let failure = quota.and_then(|q| q.error.as_ref());
    let credits = snapshot.and_then(|s| s.credits.as_ref());
    // Ready means that the driver can be used, not that its CLI is installed or signed in.
    let logged_in = p.enabled
        && p.auth_configured
        && p.status == ProviderReadiness::Ready
        && !matches!(
            failure.map(|e| e.kind),
            Some(QuotaFailureKind::NotInstalled | QuotaFailureKind::SignedOut)
        )
        && (p.family == ProviderFamily::StatelessHttp || p.verified || snapshot.is_some());

    let quota_groups: Vec<_> = snapshot
        .into_iter()
        .flat_map(|s| &s.groups)
        .map(|g| {
            let meters = g
                .meters
                .iter()
                .map(|m| {
                    let estimate = estimates.get(&(p.id.as_str(), g.id.as_str(), m.id.as_str()));
                    let remaining_pct = m.remaining.map(|r| r.get() * 100.0);
                    SidebarQuotaMeter {
                        group_id: g.id.clone(),
                        group_label: g.label.clone(),
                        id: m.id.clone(),
                        label: m
                            .label
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| format_window_label(m.window_mins, &g.label)),
                        window_mins: m.window_mins,
                        remaining_pct,
                        used_pct: remaining_pct.map(|rem| 100.0 - rem),
                        resets_at_unix_ms: m.resets_at_unix_ms,
                        status: m.status,

                        window_usd: estimate.and_then(|e| e.window_usd),
                        remaining_usd: estimate.and_then(|e| e.remaining_usd),
                        used_usd: estimate.and_then(|e| e.used_usd),
                        last_hour_usd: estimate.map(|e| e.last_hour_usd),
                        confidence: estimate.map(|e| e.confidence),
                    }
                })
                .collect();
            SidebarQuotaGroup {
                id: g.id.clone(),
                label: g.label.clone(),
                models: g.models.clone(),
                meters,
            }
        })
        .collect();
    let primary_meter = quota_groups
        .iter()
        .flat_map(|g| &g.meters)
        .max_by_key(|m| {
            (
                m.remaining_pct.is_some(),
                m.status == MeterStatus::Exhausted,
                m.status != MeterStatus::Paused,
                m.window_mins,
            )
        })
        .cloned();
    SidebarInstance {
        id: p.id.clone(),
        display_name: p.display_name.clone(),
        driver: p.driver.as_str().to_owned(),
        brand_key: infer_brand_key(p.driver, &p.id, &p.display_name, p.endpoint.as_deref())
            .to_owned(),
        family: Some(p.family),
        enabled: p.enabled,
        active: p.active,
        logged_in,
        readiness: p.status,
        auth_source: p.auth_source.clone(),
        default_model: p.default_model.clone(),
        quota_fetched_at_unix_ms: quota.map(|q| q.fetched_at_unix_ms),
        quota_cached: quota.is_some_and(|q| q.cached),

        quota_error_kind: failure.map(|e| e.kind),
        plan: snapshot.and_then(|s| s.plan.clone()),
        quota_blocked: snapshot.is_some_and(|s| s.blocked),

        credits_balance: credits.and_then(|c| c.balance.clone()),
        credits_unlimited: credits.is_some_and(|c| c.unlimited),
        reset_credits: credits.and_then(|c| c.reset_credits),
        quota_groups,
        primary_meter,
        credits_milli: total.map_or(0, |u| u.tokens.credits_milli),
        tokens_all: Some(total.map_or(0, |u| u.tokens.total())),
        cost_all_usd: Some(total.map_or(0.0, |u| u.cost_usd)),
        activity: None,
    }
}

fn pill(p: &SidebarInstance) -> Option<SidebarPillQuota> {
    let m = p.primary_meter.as_ref()?;
    Some(SidebarPillQuota {
        provider_id: p.id.clone(),
        display_name: p.display_name.clone(),
        brand_key: p.brand_key.clone(),
        meter_label: m.label.clone(),
        blocked: p.quota_blocked || m.status == MeterStatus::Exhausted,
        window_mins: m.window_mins,
        remaining_pct: m.remaining_pct?,
        used_pct: m.used_pct?,
        resets_at_unix_ms: m.resets_at_unix_ms,
        status: m.status,
    })
}

fn infer_brand_key(
    driver: ProviderDriverKind,
    id: &str,
    display_name: &str,
    endpoint: Option<&str>,
) -> &'static str {
    let hint = format!(
        "{} {} {}",
        id.to_ascii_lowercase(),
        display_name.to_ascii_lowercase(),
        endpoint.unwrap_or_default().to_ascii_lowercase()
    );
    if hint.contains("deepseek") {
        return "deepseek";
    }
    if hint.contains("openrouter") {
        return "openrouter";
    }
    if hint.contains("kimi") || hint.contains("moonshot") {
        return "kimi";
    }
    if hint.contains("minimax") {
        return "minimax";
    }
    if hint.contains("qwen") || hint.contains("dashscope") {
        return "qwen";
    }
    match driver {
        ProviderDriverKind::AgyAcp => "antigravity",
        ProviderDriverKind::CodexAppServer => "codex",
        ProviderDriverKind::GrokAcp | ProviderDriverKind::GrokBot => "grok",
        ProviderDriverKind::CodeBuddyAcp => "codebuddy",
        ProviderDriverKind::GeminiApp | ProviderDriverKind::GoogleGemini => "gemini",
        ProviderDriverKind::PiRpc => "pi",
        ProviderDriverKind::OmpRpc => "omp",
        ProviderDriverKind::OpenAiResponses => "openai",
        ProviderDriverKind::AnthropicMessages | ProviderDriverKind::ClaudeCode => "claude",
    }
}

fn format_window_label(window_mins: Option<u32>, group_label: &str) -> String {
    match window_mins {
        Some(mins) if mins >= 7 * 1440 => "Weekly Quota".to_owned(),
        Some(mins) if mins >= 1440 => format!("{}d Quota", mins / 1440),
        Some(mins) if mins >= 60 && mins % 60 == 0 => format!("{}h Quota", mins / 60),
        Some(mins) if mins > 0 => format!("{mins}m Quota"),
        _ => group_label.to_owned(),
    }
}
