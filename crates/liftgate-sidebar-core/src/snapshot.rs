//! Serializable view models consumed by the Flutter desktop sidebar and `lg sidebar snapshot`.

use liftgate_types::{
    provider::ProviderFamily,
    quota::{EstimateConfidence, MeterStatus, QuotaFailureKind},
    telemetry::ProviderReadiness,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Configuration telling the sidebar core which Liftgate state directory and gateway target to inspect.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidebarConfig {
    pub state_dir: Option<PathBuf>,
    pub listen: Option<String>,
    pub remote: Option<String>,
}

/// Per-refresh fetch options passed from Flutter or the CLI.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SnapshotOptions {
    /// Force a live quota probe instead of using the gateway's cached quota snapshot.
    pub refresh_quota: bool,
    /// Read only cached quota values for ultra-fast initial render.
    pub cache_only_quota: bool,
    /// Caller's local UTC offset in minutes (for example `+480` for UTC+8).
    pub tz_offset_mins: Option<i32>,
    /// Optional target override (`"local"` or a saved remote name/URL).
    pub target_override: Option<String>,
}

/// Full sidebar snapshot returned across FFI or CLI JSON output.
#[derive(Default, Debug, Serialize)]
pub struct SidebarSnapshot {
    pub generated_at_unix_ms: u64,
    pub gateway: SidebarGatewayInfo,
    pub web_links: &'static [SidebarWebLink],
    pub overview: SidebarOverview,
    pub instances: Vec<SidebarInstance>,
}

/// Gateway connectivity and selectable Local / Remote targets.
#[derive(Default, Debug, Serialize)]
pub struct SidebarGatewayInfo {
    pub connected: bool,
    pub starting: bool,
    pub mode: String,
    pub target_name: String,
    pub base_url: String,
    pub dashboard_url: String,
    pub gateway_version: Option<String>,
    pub active_provider_id: Option<String>,
    pub error: Option<String>,
    pub available_targets: Vec<SidebarTargetOption>,
}

/// One selectable gateway target (Local daemon or saved remote profile).
#[derive(Debug, Serialize)]
pub struct SidebarTargetOption {
    pub id: String,
    pub label: String,
    pub address: String,
    pub is_remote: bool,
    pub selected: bool,
}

/// Credential-free route into a Liftgate Web Dashboard view.
#[derive(Debug, Serialize)]
pub struct SidebarWebLink {
    pub id: &'static str,
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub route: &'static str,
}

/// Aggregate metrics across all configured / logged-in instances.
#[derive(Default, Debug, Serialize)]
pub struct SidebarOverview {
    pub logged_in_count: usize,
    pub enabled_count: usize,
    pub total_count: usize,
    pub active_provider_id: Option<String>,
    pub primary_quota: Option<SidebarPillQuota>,
    pub tokens_all: Option<u64>,
    pub cost_all_usd: Option<f64>,
    /// Missing when the series request failed. An actual zero is still reported.
    #[serde(flatten)]
    pub activity: Option<SidebarActivity>,
}

/// Compact quota summary rendered inside the collapsed floating bar pill.
#[derive(Debug, Serialize)]
pub struct SidebarPillQuota {
    pub provider_id: String,
    pub display_name: String,
    pub brand_key: String,
    pub meter_label: String,
    pub window_mins: Option<u32>,
    pub remaining_pct: f64,
    pub used_pct: f64,
    pub resets_at_unix_ms: Option<u64>,
    pub status: MeterStatus,
}

/// One provider / account instance with its quota, plan card, cost bars, and token activity.
#[derive(Default, Debug, Serialize)]
pub struct SidebarInstance {
    pub id: String,
    pub display_name: String,
    pub driver: String,
    pub brand_key: String,
    pub family: Option<ProviderFamily>,
    pub enabled: bool,
    pub active: bool,
    pub logged_in: bool,
    pub readiness: ProviderReadiness,
    pub auth_source: String,
    pub default_model: String,
    pub plan: Option<String>,
    pub credits_balance: Option<String>,
    pub credits_unlimited: bool,
    pub credits_milli: u64,
    pub reset_credits: Option<u32>,
    pub quota_blocked: bool,
    pub quota_note: Option<String>,
    pub quota_error: Option<String>,
    pub quota_error_kind: Option<QuotaFailureKind>,
    pub quota_fetched_at_unix_ms: Option<u64>,
    pub quota_cached: bool,
    pub quota_groups: Vec<SidebarQuotaGroup>,
    pub primary_meter: Option<SidebarQuotaMeter>,
    pub tokens_all: Option<u64>,
    pub cost_all_usd: Option<f64>,
    /// Missing when the series request failed. An actual zero is still reported.
    #[serde(flatten)]
    pub activity: Option<SidebarActivity>,
}

/// One quota pool group (for example Gemini / Claude / GPT-OSS model pool or Codex primary limits).
#[derive(Debug, Serialize)]
pub struct SidebarQuotaGroup {
    pub id: String,
    pub label: String,
    pub models: Option<String>,
    pub meters: Vec<SidebarQuotaMeter>,
}

/// One quota allowance window enriched with optional USD window estimates.
#[derive(Clone, Debug, Serialize)]
pub struct SidebarQuotaMeter {
    pub group_id: String,
    pub group_label: String,
    pub id: String,
    pub label: String,
    pub window_mins: Option<u32>,
    pub remaining_pct: Option<f64>,
    pub used_pct: Option<f64>,
    pub resets_at_unix_ms: Option<u64>,
    pub status: MeterStatus,
    pub note: Option<String>,
    pub window_usd: Option<f64>,
    pub remaining_usd: Option<f64>,
    pub used_usd: Option<f64>,
    pub last_hour_usd: Option<f64>,
    pub confidence: Option<EstimateConfidence>,
}

/// Shared period totals. Charts are derived from the same days in the UI.
#[derive(Debug, Default, Serialize)]
pub struct SidebarActivity {
    pub tokens_1d: u64,
    pub tokens_30d: u64,
    pub cost_1d_usd: f64,
    pub cost_30d_usd: f64,
    pub cache_savings_30d_usd: f64,
    pub calls_1d: u64,
    pub calls_30d: u64,
    pub unpriced_calls_30d: u64,
    pub first_day: String,
    pub day_count: usize,
    pub days: std::collections::BTreeMap<usize, SidebarDay>,
}

#[derive(Debug, Default, Serialize)]
pub struct SidebarDay {
    pub tokens: u64,
    pub cost_usd: f64,
    pub calls: u64,
}
