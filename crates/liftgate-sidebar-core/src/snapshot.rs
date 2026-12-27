//! Serializable view models consumed by the Flutter desktop sidebar and `lg sidebar snapshot`.

use serde::{Deserialize, Serialize};

/// Configuration telling the sidebar core which Liftgate state directory and gateway target to inspect.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SidebarConfig {
    #[serde(default)]
    pub state_dir: Option<String>,
    #[serde(default)]
    pub listen: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

/// Per-refresh fetch options passed from Flutter or the CLI.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SnapshotOptions {
    /// Force a live quota probe instead of using the gateway's cached quota snapshot.
    #[serde(default)]
    pub refresh_quota: bool,
    /// Read only cached quota values for ultra-fast initial render.
    #[serde(default)]
    pub cache_only_quota: bool,
    /// Caller's local UTC offset in minutes (for example `+480` for UTC+8).
    #[serde(default)]
    pub tz_offset_mins: i32,
    /// Optional target override (`"local"` or a saved remote name/URL).
    #[serde(default)]
    pub target_override: Option<String>,
}

/// Full sidebar snapshot returned across FFI or CLI JSON output.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarSnapshot {
    pub generated_at_unix_ms: u64,
    pub gateway: SidebarGatewayInfo,
    pub web_links: Vec<SidebarWebLink>,
    pub overview: SidebarOverview,
    pub instances: Vec<SidebarInstance>,
}

/// Gateway connectivity and selectable Local / Remote targets.
#[derive(Clone, Debug, Deserialize, Serialize)]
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
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarTargetOption {
    pub id: String,
    pub label: String,
    pub address: String,
    pub is_remote: bool,
    pub selected: bool,
}

/// Direct authenticated jump link into a Liftgate Web Dashboard view.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarWebLink {
    pub id: String,
    pub label_zh: String,
    pub label_en: String,
    pub route: String,
    pub url: String,
}

/// Aggregate metrics across all configured / logged-in instances.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarOverview {
    pub logged_in_count: usize,
    pub enabled_count: usize,
    pub total_count: usize,
    pub active_provider_id: Option<String>,
    pub primary_quota: Option<SidebarPillQuota>,
    pub tokens_1d: u64,
    pub tokens_30d: u64,
    pub tokens_all: u64,
    pub cost_1d_usd: f64,
    pub cost_30d_usd: f64,
    pub cost_all_usd: f64,
    pub cache_savings_30d_usd: f64,
    pub calls_1d: u64,
    pub calls_30d: u64,
    pub daily_cost_bars: Vec<SidebarDayPoint>,
    pub heatmap: Vec<SidebarHeatmapCell>,
    pub weekly_series: Vec<SidebarWeekPoint>,
    pub cumulative_series: Vec<SidebarCumulativePoint>,
}

/// Compact quota summary rendered inside the collapsed floating bar pill.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarPillQuota {
    pub provider_id: String,
    pub display_name: String,
    pub brand_key: String,
    pub meter_label: String,
    pub window_mins: Option<u32>,
    pub remaining_pct: f64,
    pub used_pct: f64,
    pub resets_at_unix_ms: Option<u64>,
    pub status: String,
}

/// One provider / account instance with its quota, plan card, cost bars, and token activity.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarInstance {
    pub id: String,
    pub display_name: String,
    pub driver: String,
    pub brand_key: String,
    pub family: String,
    pub enabled: bool,
    pub active: bool,
    pub logged_in: bool,
    pub readiness: String,
    pub auth_source: String,
    pub default_model: String,
    pub endpoint: Option<String>,
    pub web_url: String,
    pub plan: Option<String>,
    pub credits_balance: Option<String>,
    pub credits_unlimited: bool,
    pub credits_milli: u64,
    pub reset_credits: Option<u32>,
    pub quota_blocked: bool,
    pub quota_note: Option<String>,
    pub quota_error: Option<String>,
    pub quota_error_kind: Option<String>,
    pub quota_fetched_at_unix_ms: Option<u64>,
    pub quota_cached: bool,
    pub quota_groups: Vec<SidebarQuotaGroup>,
    pub primary_meter: Option<SidebarQuotaMeter>,
    pub tokens_1d: u64,
    pub tokens_30d: u64,
    pub tokens_all: u64,
    pub cost_1d_usd: f64,
    pub cost_30d_usd: f64,
    pub cost_all_usd: f64,
    pub cache_savings_30d_usd: f64,
    pub calls_1d: u64,
    pub calls_30d: u64,
    pub unpriced_calls_30d: u64,
    pub daily_cost_bars: Vec<SidebarDayPoint>,
    pub heatmap: Vec<SidebarHeatmapCell>,
    pub weekly_series: Vec<SidebarWeekPoint>,
    pub cumulative_series: Vec<SidebarCumulativePoint>,
}

/// One quota pool group (for example Gemini / Claude / GPT-OSS model pool or Codex primary limits).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarQuotaGroup {
    pub id: String,
    pub label: String,
    pub models: Option<String>,
    pub meters: Vec<SidebarQuotaMeter>,
}

/// One quota allowance window enriched with optional USD window estimates.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarQuotaMeter {
    pub group_id: String,
    pub group_label: String,
    pub id: String,
    pub label: String,
    pub window_mins: Option<u32>,
    pub remaining_pct: Option<f64>,
    pub used_pct: Option<f64>,
    pub resets_at_unix_ms: Option<u64>,
    pub status: String,
    pub note: Option<String>,
    pub window_usd: Option<f64>,
    pub remaining_usd: Option<f64>,
    pub used_usd: Option<f64>,
    pub last_hour_usd: Option<f64>,
    pub confidence: Option<String>,
}

/// Single daily bar inside the Cost Estimation chart.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarDayPoint {
    pub date_iso: String,
    pub short_label: String,
    pub cost_usd: f64,
    pub tokens: u64,
    pub calls: u64,
}

/// Single cell inside the 7-row × 26-column GitHub-style Token Activity heatmap.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarHeatmapCell {
    pub date_iso: String,
    pub month: u8,
    pub day: u8,
    /// Monday = `0`, ..., Sunday = `6`.
    pub weekday: u8,
    pub tokens: u64,
    pub cost_usd: f64,
    pub calls: u64,
    /// Visual intensity bucket `0..=4`.
    pub level: u8,
}

/// Weekly rollup point for the `每周` activity view.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarWeekPoint {
    pub week_start_iso: String,
    pub label: String,
    pub tokens: u64,
    pub cost_usd: f64,
    pub calls: u64,
}

/// Running cumulative point for the `累计` activity view.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SidebarCumulativePoint {
    pub date_iso: String,
    pub short_label: String,
    pub cumulative_tokens: u64,
    pub cumulative_cost_usd: f64,
}
