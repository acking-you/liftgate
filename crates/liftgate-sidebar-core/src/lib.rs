//! Shared Rust control-plane client and snapshot aggregator for the Liftgate Flutter+Rust Sidebar.
//!
//! Reuses `liftgate-core`'s gateway target resolution, authenticated HTTP/HTTPS client, and
//! dashboard URL builder so local daemons and paired HTTPS remotes work identically to `lg`.
#![forbid(unsafe_code)]

pub mod calendar;
pub mod snapshot;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use liftgate_cli_args::ServeArgs;
use liftgate_core::{
    client::GatewayClient,
    daemon::{
        build_authenticated_dashboard_url, is_pid_alive, open_browser, resolve_client_api_key,
        start_daemon,
    },
    error::CliError,
    state::{
        DaemonPhase, EffectiveTargetMode, LiftgateSettings, StatePaths, now_unix_ms,
        resolve_effective_target_mode,
    },
};
use liftgate_types::{
    pricing::{ProviderUsage, UsageInterval, UsageResponse, UsageSeriesResponse},
    provider::{ProviderDriverKind, ProviderFamily},
    quota::{
        EstimateConfidence, MeterStatus, ProviderQuota, QuotaEstimateReport, QuotaFailureKind,
        QuotaMeterEstimate, QuotaReport,
    },
    telemetry::{GatewayTelemetrySnapshot, ProviderReadiness, ProviderTelemetrySummary},
};
use thiserror::Error;

use crate::calendar::{COST_BAR_DAYS, LocalDaySlot, WINDOW_30D_DAYS, build_local_day_grid};
pub use crate::snapshot::*;

/// Errors returned by sidebar control actions.
#[derive(Debug, Error)]
pub enum SidebarError {
    #[error("invalid listen address `{raw}`: expected port or IP:port")]
    InvalidListen { raw: String },
    #[error("{0}")]
    Core(#[from] CliError),
}

struct ResolvedTarget {
    client: GatewayClient,
    mode_label: &'static str,
    target_name: String,
    dashboard_base: String,
    api_key: Option<String>,
    starting: bool,
    available_targets: Vec<SidebarTargetOption>,
}

/// Fetches a complete, UI-ready snapshot of gateway status, logged-in account instances,
/// plan quotas, cost bars, 26-week token heatmap, and authenticated Web links.
pub async fn fetch_snapshot(config: &SidebarConfig, options: &SnapshotOptions) -> SidebarSnapshot {
    let now = now_unix_ms();
    let (day_slots, bounds) = build_local_day_grid(now, options.tz_offset_mins);

    let state_paths = match resolve_state_paths(config) {
        Ok(paths) => paths,
        Err(err) => return offline_snapshot_without_state(now, &day_slots, err.to_string()),
    };

    let resolved = match resolve_target(&state_paths, config, options.target_override.as_deref()) {
        Ok(target) => target,
        Err(err) => return offline_snapshot_without_state(now, &day_slots, err.to_string()),
    };

    let dashboard_url = build_dashboard_route_url(
        &resolved.dashboard_base,
        resolved.client.base_url(),
        resolved.api_key.as_deref(),
        None,
    );
    let web_links = build_web_links(
        &resolved.dashboard_base,
        resolved.client.base_url(),
        resolved.api_key.as_deref(),
    );

    let health_timeout = if resolved.mode_label == "remote" {
        Duration::from_secs(3)
    } else {
        Duration::from_millis(900)
    };
    let healthy = !resolved.starting && resolved.client.check_health(health_timeout).await;
    if !healthy {
        let offline_instances = offline_instances_from_disk(
            &state_paths,
            &day_slots,
            &resolved.dashboard_base,
            resolved.client.base_url(),
            resolved.api_key.as_deref(),
        );
        let error_msg = if resolved.starting {
            Some("Liftgate gateway is starting…".to_owned())
        } else {
            Some(format!(
                "Gateway unreachable at {}",
                resolved.client.base_url()
            ))
        };
        let overview = build_overview(
            &offline_instances,
            None,
            &day_slots,
            &[],
            &UsageResponse::default(),
        );
        return SidebarSnapshot {
            generated_at_unix_ms: now,
            gateway: SidebarGatewayInfo {
                connected: false,
                starting: resolved.starting,
                mode: resolved.mode_label.to_owned(),
                target_name: resolved.target_name,
                base_url: resolved.client.base_url().to_owned(),
                dashboard_url,
                gateway_version: None,
                active_provider_id: None,
                error: error_msg,
                available_targets: resolved.available_targets,
            },
            web_links,
            overview,
            instances: offline_instances,
        };
    }

    let (telemetry_res, usage_res, series_res, quota_res, estimates_res) = tokio::join!(
        resolved.client.fetch_telemetry(),
        resolved.client.fetch_usage(),
        resolved.client.fetch_usage_series(&bounds),
        resolved
            .client
            .fetch_quota(None, options.refresh_quota, options.cache_only_quota),
        resolved.client.fetch_quota_estimates(None, None),
    );

    let telemetry = match telemetry_res {
        Ok(snap) => snap,
        Err(err) => {
            let offline_instances = offline_instances_from_disk(
                &state_paths,
                &day_slots,
                &resolved.dashboard_base,
                resolved.client.base_url(),
                resolved.api_key.as_deref(),
            );
            let overview = build_overview(
                &offline_instances,
                None,
                &day_slots,
                &[],
                &UsageResponse::default(),
            );
            return SidebarSnapshot {
                generated_at_unix_ms: now,
                gateway: SidebarGatewayInfo {
                    connected: false,
                    starting: false,
                    mode: resolved.mode_label.to_owned(),
                    target_name: resolved.target_name,
                    base_url: resolved.client.base_url().to_owned(),
                    dashboard_url,
                    gateway_version: None,
                    active_provider_id: None,
                    error: Some(err.to_string()),
                    available_targets: resolved.available_targets,
                },
                web_links,
                overview,
                instances: offline_instances,
            };
        }
    };

    let usage = usage_res.unwrap_or_default();
    let series = series_res.unwrap_or_default();
    let quota = quota_res.unwrap_or_else(|_| QuotaReport {
        providers: Vec::new(),
    });
    let estimates = estimates_res.unwrap_or_default();

    assemble_live_snapshot(
        now,
        &resolved,
        dashboard_url,
        web_links,
        &telemetry,
        &usage,
        &series,
        &quota,
        &estimates,
        &day_slots,
    )
}

/// Switches the gateway's active default provider instance.
pub async fn set_active_provider(
    config: &SidebarConfig,
    target_override: Option<&str>,
    provider_id: &str,
) -> Result<(), SidebarError> {
    let state_paths = resolve_state_paths(config)?;
    let resolved = resolve_target(&state_paths, config, target_override)?;
    resolved.client.set_active_provider(provider_id).await?;
    Ok(())
}

/// Starts the local managed Liftgate daemon using default settings if it is not yet running.
pub async fn start_local_gateway(config: &SidebarConfig) -> Result<(), SidebarError> {
    let state_paths = resolve_state_paths(config)?;
    let mut serve = ServeArgs::default();
    if let Some(raw) = config
        .listen
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        serve.listen = parse_listen(raw)?;
    } else if let Some(prev) = state_paths.read_daemon()? {
        serve.listen = prev.listen;
    }
    let _ = start_daemon(&state_paths, serve, false).await?;
    Ok(())
}

/// Resolves an authenticated Liftgate Web Dashboard URL for `route` (for example `/usage`,
/// `/providers`, or `/providers/<id>`) and optionally opens it in the system browser.
pub fn open_web_route(
    config: &SidebarConfig,
    target_override: Option<&str>,
    route: Option<&str>,
    launch_browser: bool,
) -> Result<String, SidebarError> {
    let state_paths = resolve_state_paths(config)?;
    let resolved = resolve_target(&state_paths, config, target_override)?;
    let url = build_dashboard_route_url(
        &resolved.dashboard_base,
        resolved.client.base_url(),
        resolved.api_key.as_deref(),
        route,
    );
    if launch_browser {
        open_browser(&url)?;
    }
    Ok(url)
}

fn resolve_state_paths(config: &SidebarConfig) -> Result<StatePaths, SidebarError> {
    let explicit = config
        .state_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    Ok(StatePaths::resolve(explicit)?)
}

fn parse_listen(raw: &str) -> Result<SocketAddr, SidebarError> {
    if let Ok(port) = raw.parse::<std::num::NonZeroU16>() {
        return Ok(SocketAddr::from(([127, 0, 0, 1], port.get())));
    }
    raw.parse::<SocketAddr>()
        .map_err(|_| SidebarError::InvalidListen {
            raw: raw.to_owned(),
        })
}

fn resolve_target(
    state_paths: &StatePaths,
    config: &SidebarConfig,
    target_override: Option<&str>,
) -> Result<ResolvedTarget, SidebarError> {
    let settings = state_paths.read_settings().unwrap_or_default();
    let daemon = state_paths.read_daemon().ok().flatten();

    let explicit_listen = config
        .listen
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_listen)
        .transpose()?;

    let override_clean = target_override.map(str::trim).filter(|s| !s.is_empty());
    let force_local = override_clean.is_some_and(|s| s.eq_ignore_ascii_case("local"));
    let explicit_remote = if force_local {
        None
    } else {
        override_clean.or_else(|| {
            config
                .remote
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    };

    let mode = if force_local {
        EffectiveTargetMode::Local { explicit_listen }
    } else {
        resolve_effective_target_mode(
            explicit_listen,
            explicit_remote,
            config.api_key.as_deref(),
            &settings,
        )?
    };

    let local_listen = explicit_listen
        .or_else(|| daemon.as_ref().map(|d| d.listen))
        .unwrap_or_else(|| ServeArgs::default().listen);

    match mode {
        EffectiveTargetMode::Local { explicit_listen } => {
            let listen = explicit_listen.unwrap_or(local_listen);
            let api_key =
                resolve_client_api_key(config.api_key.as_deref(), daemon.as_ref(), listen);
            let managed_alive = daemon
                .as_ref()
                .is_some_and(|d| d.listen == listen && is_pid_alive(d.pid));
            let starting = managed_alive
                && daemon.as_ref().is_some_and(|d| {
                    matches!(d.phase, DaemonPhase::Launching | DaemonPhase::Starting)
                });
            let client = GatewayClient::new(listen, api_key.clone());
            let dashboard_base = format!("http://{listen}");
            let available_targets = build_available_targets(&settings, local_listen, "local");
            Ok(ResolvedTarget {
                client,
                mode_label: "local",
                target_name: format!("Local :{}", listen.port()),
                dashboard_base,
                api_key,
                starting,
                available_targets,
            })
        }
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            let matched_name = settings
                .remotes
                .by_endpoint(&endpoint)
                .map(|(name, _)| name.to_owned());
            let selected_id = matched_name
                .clone()
                .unwrap_or_else(|| endpoint.base_url().to_owned());
            let target_name = matched_name.unwrap_or_else(|| endpoint.base_url().to_owned());
            let dashboard_base = endpoint.base_url().to_owned();
            let client = GatewayClient::from_endpoint(endpoint, api_key.clone());
            let available_targets = build_available_targets(&settings, local_listen, &selected_id);
            Ok(ResolvedTarget {
                client,
                mode_label: "remote",
                target_name,
                dashboard_base,
                api_key,
                starting: false,
                available_targets,
            })
        }
    }
}

fn build_available_targets(
    settings: &LiftgateSettings,
    local_listen: SocketAddr,
    selected_id: &str,
) -> Vec<SidebarTargetOption> {
    let mut out = vec![SidebarTargetOption {
        id: "local".to_owned(),
        label: format!("Local :{}", local_listen.port()),
        address: format!("http://{local_listen}"),
        is_remote: false,
        selected: selected_id == "local",
    }];
    for (name, profile) in settings.remotes.entries() {
        out.push(SidebarTargetOption {
            id: name.to_owned(),
            label: name.to_owned(),
            address: profile.endpoint.base_url().to_owned(),
            is_remote: true,
            selected: selected_id == name || selected_id == profile.endpoint.base_url(),
        });
    }
    out
}

/// Builds an authenticated Web Dashboard URL pointing straight to an optional hash route such as
/// `/usage` or `/providers/codex`.
#[must_use]
pub fn build_dashboard_route_url(
    dashboard_base: &str,
    gateway_base: &str,
    api_key: Option<&str>,
    route: Option<&str>,
) -> String {
    let base = build_authenticated_dashboard_url(dashboard_base, gateway_base, api_key);
    let Some(clean_route) = route.map(str::trim).filter(|r| !r.is_empty()).map(|r| {
        if r.starts_with('/') {
            r.to_owned()
        } else {
            format!("/{r}")
        }
    }) else {
        return base;
    };

    if base.contains('#') {
        format!(
            "{base}&route={}",
            liftgate_core::client::percent_encode_query_component(&clean_route)
        )
    } else {
        format!("{base}#{clean_route}")
    }
}

fn build_web_links(
    dashboard_base: &str,
    gateway_base: &str,
    api_key: Option<&str>,
) -> Vec<SidebarWebLink> {
    const LINKS: &[(&str, &str, &str, &str)] = &[
        ("overview", "总览面板", "Overview", "/overview"),
        ("usage", "用量与配额", "Usage & Quota", "/usage"),
        ("providers", "账号与实例", "Providers", "/providers"),
        ("accounts", "本地登录", "Accounts", "/accounts"),
        ("routing", "路由编排", "Routing", "/routing"),
        ("live", "实时会话", "Live", "/live"),
        ("sessions", "会话池", "Sessions", "/sessions"),
        ("chat", "Web 对话", "Chat", "/chat"),
    ];
    LINKS
        .iter()
        .map(|(id, zh, en, route)| SidebarWebLink {
            id: (*id).to_owned(),
            label_zh: (*zh).to_owned(),
            label_en: (*en).to_owned(),
            route: (*route).to_owned(),
            url: build_dashboard_route_url(dashboard_base, gateway_base, api_key, Some(route)),
        })
        .collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "assembles the complete live snapshot from independent gateway endpoint responses"
)]
fn assemble_live_snapshot(
    now: u64,
    resolved: &ResolvedTarget,
    dashboard_url: String,
    web_links: Vec<SidebarWebLink>,
    telemetry: &GatewayTelemetrySnapshot,
    usage: &UsageResponse,
    series: &UsageSeriesResponse,
    quota: &QuotaReport,
    estimates: &QuotaEstimateReport,
    day_slots: &[LocalDaySlot],
) -> SidebarSnapshot {
    let quota_map: HashMap<&str, &ProviderQuota> = quota
        .providers
        .iter()
        .map(|entry| (entry.provider_id.as_str(), entry))
        .collect();
    let estimate_map: HashMap<(&str, &str, &str), &QuotaMeterEstimate> = estimates
        .instances
        .iter()
        .flat_map(|inst| {
            inst.meters.iter().map(move |meter| {
                (
                    (
                        inst.provider_id.as_str(),
                        meter.group_id.as_str(),
                        meter.meter_id.as_str(),
                    ),
                    meter,
                )
            })
        })
        .collect();
    let all_time_usage_map: HashMap<&str, &ProviderUsage> = usage
        .providers
        .iter()
        .chain(usage.summary.by_provider.iter())
        .map(|entry| (entry.provider_id.as_str(), entry))
        .collect();

    let mut instances: Vec<SidebarInstance> = telemetry
        .providers
        .iter()
        .map(|provider| {
            build_instance_view(
                provider,
                quota_map.get(provider.id.as_str()).copied(),
                &estimate_map,
                all_time_usage_map.get(provider.id.as_str()).copied(),
                day_slots,
                &series.intervals,
                &resolved.dashboard_base,
                resolved.client.base_url(),
                resolved.api_key.as_deref(),
            )
        })
        .collect();

    instances.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.logged_in.cmp(&a.logged_in))
            .then_with(|| b.enabled.cmp(&a.enabled))
            .then_with(|| b.tokens_30d.cmp(&a.tokens_30d))
            .then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
    });

    let active_provider_id = if telemetry.active_provider.trim().is_empty() {
        instances.iter().find(|i| i.active).map(|i| i.id.clone())
    } else {
        Some(telemetry.active_provider.clone())
    };

    let overview = build_overview(
        &instances,
        active_provider_id.as_deref(),
        day_slots,
        &series.intervals,
        usage,
    );

    SidebarSnapshot {
        generated_at_unix_ms: now,
        gateway: SidebarGatewayInfo {
            connected: true,
            starting: false,
            mode: resolved.mode_label.to_owned(),
            target_name: resolved.target_name.clone(),
            base_url: resolved.client.base_url().to_owned(),
            dashboard_url,
            gateway_version: Some(telemetry.gateway_version.to_string()),
            active_provider_id,
            error: None,
            available_targets: resolved.available_targets.clone(),
        },
        web_links,
        overview,
        instances,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "maps a single provider summary, quota report, estimate map, and series slice into SidebarInstance"
)]
fn build_instance_view(
    provider: &ProviderTelemetrySummary,
    quota: Option<&ProviderQuota>,
    estimate_map: &HashMap<(&str, &str, &str), &QuotaMeterEstimate>,
    all_time: Option<&ProviderUsage>,
    day_slots: &[LocalDaySlot],
    intervals: &[UsageInterval],
    dashboard_base: &str,
    gateway_base: &str,
    api_key: Option<&str>,
) -> SidebarInstance {
    let brand_key = infer_brand_key(
        provider.driver,
        &provider.id,
        &provider.display_name,
        provider.endpoint.as_deref(),
    );

    let mut quota_groups = Vec::new();
    let mut all_meters = Vec::new();
    let mut plan = None;
    let mut credits_balance = None;
    let mut credits_unlimited = false;
    let mut reset_credits = None;
    let mut quota_blocked = false;
    let mut quota_note = None;
    let mut quota_error = None;
    let mut quota_error_kind = None;
    let mut quota_fetched_at_unix_ms = None;
    let mut quota_cached = false;
    let mut quota_signed_out = false;

    if let Some(pq) = quota {
        quota_fetched_at_unix_ms = Some(pq.fetched_at_unix_ms);
        quota_cached = pq.cached;
        if let Some(err) = &pq.error {
            quota_signed_out = err.kind == QuotaFailureKind::SignedOut;
            quota_error = Some(err.message.clone());
            quota_error_kind = Some(quota_failure_kind_str(err.kind).to_owned());
        }
        if let Some(snap) = &pq.snapshot {
            plan = snap.plan.clone();
            quota_blocked = snap.blocked;
            quota_note = snap.note.clone();
            if let Some(credits) = &snap.credits {
                credits_balance = credits.balance.clone();
                credits_unlimited = credits.unlimited;
                reset_credits = credits.reset_credits;
            }
            for group in &snap.groups {
                let mut meters = Vec::with_capacity(group.meters.len());
                for meter in &group.meters {
                    let est = estimate_map
                        .get(&(provider.id.as_str(), group.id.as_str(), meter.id.as_str()))
                        .copied();
                    let remaining_pct =
                        meter.remaining.map(|r| (r.get() * 100.0).clamp(0.0, 100.0));
                    let used_pct = remaining_pct.map(|rem| (100.0 - rem).clamp(0.0, 100.0));
                    let label = meter
                        .label
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format_window_label(meter.window_mins, &group.label));
                    let item = SidebarQuotaMeter {
                        group_id: group.id.clone(),
                        group_label: group.label.clone(),
                        id: meter.id.clone(),
                        label,
                        window_mins: meter.window_mins,
                        remaining_pct,
                        used_pct,
                        resets_at_unix_ms: meter.resets_at_unix_ms,
                        status: meter_status_str(meter.status).to_owned(),
                        note: meter.note.clone(),
                        window_usd: est.and_then(|e| e.window_usd),
                        remaining_usd: est.and_then(|e| e.remaining_usd),
                        used_usd: est.and_then(|e| e.used_usd),
                        last_hour_usd: est.map(|e| e.last_hour_usd),
                        confidence: est.map(|e| estimate_confidence_str(e.confidence).to_owned()),
                    };
                    all_meters.push(item.clone());
                    meters.push(item);
                }
                quota_groups.push(SidebarQuotaGroup {
                    id: group.id.clone(),
                    label: group.label.clone(),
                    models: group.models.clone(),
                    meters,
                });
            }
        }
    }

    let primary_meter = pick_primary_meter(&all_meters);

    let daily_totals = extract_daily_points(day_slots, intervals, Some(provider.id.as_str()));
    let (tokens_1d, cost_1d_usd, calls_1d) = daily_totals
        .last()
        .map_or((0, 0.0, 0), |d| (d.tokens, d.cost_usd, d.calls));

    let mut tokens_30d: u64 = 0;
    let mut cost_30d_usd: f64 = 0.0;
    let mut cache_savings_30d_usd: f64 = 0.0;
    let mut calls_30d: u64 = 0;
    let mut unpriced_calls_30d: u64 = 0;
    let start_30 = daily_totals.len().saturating_sub(WINDOW_30D_DAYS);
    for point in daily_totals.get(start_30..).unwrap_or_default() {
        tokens_30d = tokens_30d.saturating_add(point.tokens);
        cost_30d_usd += point.cost_usd;
        cache_savings_30d_usd += point.cache_savings_usd;
        calls_30d = calls_30d.saturating_add(point.calls);
        unpriced_calls_30d = unpriced_calls_30d.saturating_add(point.unpriced_calls);
    }

    let tokens_all = all_time.map_or(tokens_30d, |u| u.tokens.total().max(tokens_30d));
    let cost_all_usd = all_time.map_or(cost_30d_usd, |u| u.cost_usd.max(cost_30d_usd));
    let credits_milli = all_time.map_or(0, |u| u.tokens.credits_milli);

    let (daily_cost_bars, heatmap, weekly_series, cumulative_series) =
        build_charts(day_slots, &daily_totals);

    let logged_in = provider.enabled
        && !quota_signed_out
        && matches!(provider.status, ProviderReadiness::Ready)
        && provider.auth_configured;

    let web_url = build_dashboard_route_url(
        dashboard_base,
        gateway_base,
        api_key,
        Some(&format!("/providers/{}", provider.id)),
    );

    SidebarInstance {
        id: provider.id.clone(),
        display_name: provider.display_name.clone(),
        driver: provider.driver.as_str().to_owned(),
        brand_key: brand_key.to_owned(),
        family: provider_family_str(provider.family).to_owned(),
        enabled: provider.enabled,
        active: provider.active,
        logged_in,
        readiness: readiness_str(provider.status).to_owned(),
        auth_source: provider.auth_source.clone(),
        default_model: provider.default_model.clone(),
        endpoint: provider.endpoint.clone(),
        web_url,
        plan,
        credits_balance,
        credits_unlimited,
        credits_milli,
        reset_credits,
        quota_blocked,
        quota_note,
        quota_error,
        quota_error_kind,
        quota_fetched_at_unix_ms,
        quota_cached,
        quota_groups,
        primary_meter,
        tokens_1d,
        tokens_30d,
        tokens_all,
        cost_1d_usd,
        cost_30d_usd,
        cost_all_usd,
        cache_savings_30d_usd,
        calls_1d,
        calls_30d,
        unpriced_calls_30d,
        daily_cost_bars,
        heatmap,
        weekly_series,
        cumulative_series,
    }
}

fn build_overview(
    instances: &[SidebarInstance],
    active_provider_id: Option<&str>,
    day_slots: &[LocalDaySlot],
    intervals: &[UsageInterval],
    usage: &UsageResponse,
) -> SidebarOverview {
    let daily_totals = extract_daily_points(day_slots, intervals, None);
    let (tokens_1d, cost_1d_usd, calls_1d) = daily_totals
        .last()
        .map_or((0, 0.0, 0), |d| (d.tokens, d.cost_usd, d.calls));

    let mut tokens_30d: u64 = 0;
    let mut cost_30d_usd: f64 = 0.0;
    let mut cache_savings_30d_usd: f64 = 0.0;
    let mut calls_30d: u64 = 0;
    let start_30 = daily_totals.len().saturating_sub(WINDOW_30D_DAYS);
    for point in daily_totals.get(start_30..).unwrap_or_default() {
        tokens_30d = tokens_30d.saturating_add(point.tokens);
        cost_30d_usd += point.cost_usd;
        cache_savings_30d_usd += point.cache_savings_usd;
        calls_30d = calls_30d.saturating_add(point.calls);
    }

    let tokens_all = usage.summary.tokens.total().max(tokens_30d);
    let cost_all_usd = usage.summary.cost_usd.max(cost_30d_usd);
    let (daily_cost_bars, heatmap, weekly_series, cumulative_series) =
        build_charts(day_slots, &daily_totals);

    let primary_quota = pick_overview_pill_quota(instances, active_provider_id);

    SidebarOverview {
        logged_in_count: instances.iter().filter(|i| i.logged_in).count(),
        enabled_count: instances.iter().filter(|i| i.enabled).count(),
        total_count: instances.len(),
        active_provider_id: active_provider_id.map(str::to_owned),
        primary_quota,
        tokens_1d,
        tokens_30d,
        tokens_all,
        cost_1d_usd,
        cost_30d_usd,
        cost_all_usd,
        cache_savings_30d_usd,
        calls_1d,
        calls_30d,
        daily_cost_bars,
        heatmap,
        weekly_series,
        cumulative_series,
    }
}

fn pick_overview_pill_quota(
    instances: &[SidebarInstance],
    active_provider_id: Option<&str>,
) -> Option<SidebarPillQuota> {
    let candidate = active_provider_id
        .and_then(|active_id| {
            instances.iter().find(|i| {
                i.id == active_id
                    && i.primary_meter
                        .as_ref()
                        .and_then(|m| m.remaining_pct)
                        .is_some()
            })
        })
        .or_else(|| {
            instances.iter().find(|i| {
                i.logged_in
                    && i.primary_meter
                        .as_ref()
                        .and_then(|m| m.remaining_pct)
                        .is_some()
            })
        })
        .or_else(|| {
            instances.iter().find(|i| {
                i.primary_meter
                    .as_ref()
                    .and_then(|m| m.remaining_pct)
                    .is_some()
            })
        })?;

    let meter = candidate.primary_meter.as_ref()?;
    let remaining_pct = meter.remaining_pct?;
    Some(SidebarPillQuota {
        provider_id: candidate.id.clone(),
        display_name: candidate.display_name.clone(),
        brand_key: candidate.brand_key.clone(),
        meter_label: meter.label.clone(),
        window_mins: meter.window_mins,
        remaining_pct,
        used_pct: meter
            .used_pct
            .unwrap_or_else(|| (100.0 - remaining_pct).clamp(0.0, 100.0)),
        resets_at_unix_ms: meter.resets_at_unix_ms,
        status: meter.status.clone(),
    })
}

fn pick_primary_meter(meters: &[SidebarQuotaMeter]) -> Option<SidebarQuotaMeter> {
    meters
        .iter()
        .filter(|m| m.remaining_pct.is_some())
        .max_by_key(|m| {
            let weekly_bonus = u8::from(m.window_mins.is_some_and(|w| w >= 7 * 1440));
            let active_bonus = u8::from(m.status != "paused");
            let window = m.window_mins.unwrap_or(0);
            (active_bonus, weekly_bonus, window)
        })
        .cloned()
        .or_else(|| meters.first().cloned())
}

#[derive(Clone, Copy, Default)]
struct DailyBucket {
    tokens: u64,
    cost_usd: f64,
    cache_savings_usd: f64,
    calls: u64,
    unpriced_calls: u64,
}

fn extract_daily_points(
    day_slots: &[LocalDaySlot],
    intervals: &[UsageInterval],
    provider_filter: Option<&str>,
) -> Vec<DailyBucket> {
    let mut out = vec![DailyBucket::default(); day_slots.len()];
    for (slot, interval) in out.iter_mut().zip(intervals.iter()) {
        match provider_filter {
            None => {
                slot.tokens = interval.tokens.total();
                slot.cost_usd = interval.cost_usd;
                slot.cache_savings_usd = interval.cache_savings_usd;
                slot.calls = interval.calls;
                slot.unpriced_calls = interval.unpriced_calls;
            }
            Some(pid) => {
                if let Some(p) = interval.by_provider.iter().find(|p| p.provider_id == pid) {
                    slot.tokens = p.tokens.total();
                    slot.cost_usd = p.cost_usd;
                    slot.cache_savings_usd = p.cache_savings_usd;
                    slot.calls = p.calls;
                    slot.unpriced_calls = p.unpriced_calls;
                }
            }
        }
    }
    out
}

fn build_charts(
    day_slots: &[LocalDaySlot],
    daily: &[DailyBucket],
) -> (
    Vec<SidebarDayPoint>,
    Vec<SidebarHeatmapCell>,
    Vec<SidebarWeekPoint>,
    Vec<SidebarCumulativePoint>,
) {
    let bar_start = day_slots.len().saturating_sub(COST_BAR_DAYS);
    let daily_cost_bars = day_slots
        .get(bar_start..)
        .unwrap_or_default()
        .iter()
        .zip(daily.get(bar_start..).unwrap_or_default().iter())
        .map(|(slot, bucket)| SidebarDayPoint {
            date_iso: slot.date_iso.clone(),
            short_label: slot.short_label.clone(),
            cost_usd: bucket.cost_usd,
            tokens: bucket.tokens,
            calls: bucket.calls,
        })
        .collect();

    let max_tokens = daily.iter().map(|b| b.tokens).max().unwrap_or(0);
    let heatmap = day_slots
        .iter()
        .zip(daily.iter())
        .map(|(slot, bucket)| SidebarHeatmapCell {
            date_iso: slot.date_iso.clone(),
            month: slot.month,
            day: slot.day,
            weekday: slot.weekday,
            tokens: bucket.tokens,
            cost_usd: bucket.cost_usd,
            calls: bucket.calls,
            level: heatmap_level(bucket.tokens, max_tokens),
        })
        .collect();

    let mut weekly_series = Vec::new();
    for (slot_chunk, bucket_chunk) in day_slots.chunks(7).zip(daily.chunks(7)) {
        if let Some(first) = slot_chunk.first() {
            let mut tokens: u64 = 0;
            let mut cost_usd: f64 = 0.0;
            let mut calls: u64 = 0;
            for b in bucket_chunk {
                tokens = tokens.saturating_add(b.tokens);
                cost_usd += b.cost_usd;
                calls = calls.saturating_add(b.calls);
            }
            weekly_series.push(SidebarWeekPoint {
                week_start_iso: first.date_iso.clone(),
                label: first.short_label.clone(),
                tokens,
                cost_usd,
                calls,
            });
        }
    }

    let mut running_tokens: u64 = 0;
    let mut running_cost: f64 = 0.0;
    let mut cumulative_series = Vec::with_capacity(day_slots.len());
    for (slot, bucket) in day_slots.iter().zip(daily.iter()) {
        running_tokens = running_tokens.saturating_add(bucket.tokens);
        running_cost += bucket.cost_usd;
        cumulative_series.push(SidebarCumulativePoint {
            date_iso: slot.date_iso.clone(),
            short_label: slot.short_label.clone(),
            cumulative_tokens: running_tokens,
            cumulative_cost_usd: running_cost,
        });
    }

    (daily_cost_bars, heatmap, weekly_series, cumulative_series)
}

fn heatmap_level(tokens: u64, max_tokens: u64) -> u8 {
    if tokens == 0 || max_tokens == 0 {
        return 0;
    }
    let num = ((tokens as f64) + 1.0).ln();
    let den = ((max_tokens as f64) + 1.0).ln();
    if den <= f64::EPSILON {
        return 1;
    }
    let ratio = (num / den).clamp(0.0, 1.0);
    if ratio >= 0.80 {
        4
    } else if ratio >= 0.55 {
        3
    } else if ratio >= 0.30 {
        2
    } else {
        1
    }
}

fn offline_instances_from_disk(
    state_paths: &StatePaths,
    day_slots: &[LocalDaySlot],
    dashboard_base: &str,
    gateway_base: &str,
    api_key: Option<&str>,
) -> Vec<SidebarInstance> {
    let registry = state_paths.read_provider_registry();
    let empty_daily = vec![DailyBucket::default(); day_slots.len()];
    let (daily_cost_bars, heatmap, weekly_series, cumulative_series) =
        build_charts(day_slots, &empty_daily);
    let default_id = registry.effective_active().as_str();

    registry
        .providers
        .iter()
        .map(|profile| {
            let id = profile.id.as_str().to_owned();
            let brand_key = infer_brand_key(
                profile.driver,
                &id,
                &profile.display_name,
                profile.endpoint.as_deref(),
            );
            SidebarInstance {
                id: id.clone(),
                display_name: profile.display_name.clone(),
                driver: profile.driver.as_str().to_owned(),
                brand_key: brand_key.to_owned(),
                family: provider_family_str(profile.driver.family()).to_owned(),
                enabled: profile.enabled,
                active: id == default_id,
                logged_in: false,
                readiness: "unknown".to_owned(),
                auth_source: "offline".to_owned(),
                default_model: profile.default_model.to_string(),
                endpoint: profile.endpoint.clone(),
                web_url: build_dashboard_route_url(
                    dashboard_base,
                    gateway_base,
                    api_key,
                    Some(&format!("/providers/{id}")),
                ),
                plan: None,
                credits_balance: None,
                credits_unlimited: false,
                credits_milli: 0,
                reset_credits: None,
                quota_blocked: false,
                quota_note: None,
                quota_error: None,
                quota_error_kind: None,
                quota_fetched_at_unix_ms: None,
                quota_cached: false,
                quota_groups: Vec::new(),
                primary_meter: None,
                tokens_1d: 0,
                tokens_30d: 0,
                tokens_all: 0,
                cost_1d_usd: 0.0,
                cost_30d_usd: 0.0,
                cost_all_usd: 0.0,
                cache_savings_30d_usd: 0.0,
                calls_1d: 0,
                calls_30d: 0,
                unpriced_calls_30d: 0,
                daily_cost_bars: daily_cost_bars.clone(),
                heatmap: heatmap.clone(),
                weekly_series: weekly_series.clone(),
                cumulative_series: cumulative_series.clone(),
            }
        })
        .collect()
}

fn offline_snapshot_without_state(
    now: u64,
    day_slots: &[LocalDaySlot],
    error: String,
) -> SidebarSnapshot {
    let overview = build_overview(&[], None, day_slots, &[], &UsageResponse::default());
    SidebarSnapshot {
        generated_at_unix_ms: now,
        gateway: SidebarGatewayInfo {
            connected: false,
            starting: false,
            mode: "local".to_owned(),
            target_name: "Local".to_owned(),
            base_url: "http://127.0.0.1:61800".to_owned(),
            dashboard_url: "http://127.0.0.1:61800/".to_owned(),
            gateway_version: None,
            active_provider_id: None,
            error: Some(error),
            available_targets: Vec::new(),
        },
        web_links: build_web_links("http://127.0.0.1:61800", "http://127.0.0.1:61800", None),
        overview,
        instances: Vec::new(),
    }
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

const fn provider_family_str(family: ProviderFamily) -> &'static str {
    match family {
        ProviderFamily::StatefulSession => "stateful_session",
        ProviderFamily::StatelessHttp => "stateless_http",
    }
}

const fn readiness_str(status: ProviderReadiness) -> &'static str {
    match status {
        ProviderReadiness::Ready => "ready",
        ProviderReadiness::MissingCredentials => "missing_credentials",
        ProviderReadiness::Disabled => "disabled",
        ProviderReadiness::Unknown => "unknown",
    }
}

const fn meter_status_str(status: MeterStatus) -> &'static str {
    match status {
        MeterStatus::Active => "active",
        MeterStatus::Exhausted => "exhausted",
        MeterStatus::Paused => "paused",
        MeterStatus::Unknown => "unknown",
    }
}

const fn quota_failure_kind_str(kind: QuotaFailureKind) -> &'static str {
    match kind {
        QuotaFailureKind::NotInstalled => "not_installed",
        QuotaFailureKind::SignedOut => "signed_out",
        QuotaFailureKind::Unsupported => "unsupported",
        QuotaFailureKind::Timeout => "timeout",
        QuotaFailureKind::Upstream => "upstream",
        QuotaFailureKind::Malformed => "malformed",
        QuotaFailureKind::Unknown => "unknown",
    }
}

const fn estimate_confidence_str(confidence: EstimateConfidence) -> &'static str {
    match confidence {
        EstimateConfidence::None => "none",
        EstimateConfidence::Unpriced => "unpriced",
        EstimateConfidence::Low => "low",
        EstimateConfidence::Medium => "medium",
        EstimateConfidence::High => "high",
        EstimateConfidence::Unknown => "unknown",
    }
}
