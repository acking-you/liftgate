//! `agy usage --json`: Antigravity's quota command, the `/usage` slash command without a
//! conversation. The CLI answers it without a model turn (`num_turns: 0`, zero tokens), so
//! reading it never consumes quota, and signed out it fails instead of starting the interactive
//! sign-in that `agy -p /usage` would.

mod acp;
pub use acp::parse_acp_quota;

use liftgate_types::quota::{
    MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::{
    error::{JsonFault, QuotaError},
    rfc3339,
};

/// Arguments that print the account's quota as JSON.
pub const AGY_USAGE_ARGS: [&str; 2] = ["usage", "--json"];

/// The verdict and the raw payload: the payload is decoded only once the verdict is a success.
#[derive(Deserialize)]
struct UsageEnvelope {
    /// `Some(Value::Null)` for an explicit `null`, which is no success, unlike a missing field.
    #[serde(default, deserialize_with = "present")]
    status: Option<Value>,
    #[serde(default)]
    command: Option<Value>,
}

/// Keeps a field that is present, even as `null`.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct UsageData {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    groups: Vec<UsageGroup>,
}

#[derive(Deserialize)]
struct UsageGroup {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    buckets: Vec<UsageBucket>,
}

#[derive(Deserialize)]
struct UsageBucket {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    window: String,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default)]
    reset_time: Option<String>,
    #[serde(default)]
    disabled: bool,
}

/// Parses `agy usage` JSON. The result object may follow log lines, so every line that starts
/// a JSON object is tried, last first. The last verdict is authoritative: a non-success status
/// fails the read even when data came with it, and keeps only a known status value (the CLI's
/// own wording can carry account details).
pub fn parse_agy_usage(stdout: &str) -> Result<QuotaSnapshot, QuotaError> {
    let trimmed = stdout.trim();
    let candidates = std::iter::once(trimmed).chain(
        trimmed
            .lines()
            .rev()
            .map(str::trim)
            .filter(|l| l.starts_with('{')),
    );
    let mut last_decode: Option<serde_json::Error> = None;
    for candidate in candidates {
        let envelope = match serde_json::from_str::<UsageEnvelope>(candidate) {
            Ok(envelope) => envelope,
            Err(err) => {
                last_decode = Some(err);
                continue;
            }
        };
        match &envelope.status {
            Some(Value::String(status)) if !status.trim().eq_ignore_ascii_case("success") => {
                return Err(QuotaError::reported("`agy usage`", status));
            }
            Some(Value::String(_)) | None => {}
            // A verdict that is not even a string is no success either.
            Some(_) => return Err(QuotaError::reported("`agy usage`", "")),
        }
        let data = envelope
            .command
            .and_then(|mut command| command.get_mut("data").map(Value::take))
            .filter(|data| !data.is_null());
        if let Some(data) = data {
            return serde_json::from_value::<UsageData>(data)
                .map(snapshot_from)
                .map_err(|err| QuotaError::malformed("`agy usage` quota data", &err));
        }
    }
    Err(QuotaError::Malformed {
        what: "`agy usage` printed no quota groups",
        fault: last_decode.as_ref().map(JsonFault::of),
    })
}

fn snapshot_from(data: UsageData) -> QuotaSnapshot {
    QuotaSnapshot {
        plan: None,
        note: non_empty(data.description),
        groups: data.groups.into_iter().map(group_from).collect(),
        credits: None,
        blocked: false,
    }
}

fn group_from(group: UsageGroup) -> QuotaGroup {
    let models = non_empty(group.description).map(|d| {
        d.strip_prefix("Models within this group:")
            .map_or_else(|| d.clone(), |rest| rest.trim().to_owned())
    });
    QuotaGroup {
        id: group.name.clone(),
        label: group.name,
        models,
        meters: group.buckets.into_iter().map(meter_from).collect(),
    }
}

fn meter_from(bucket: UsageBucket) -> QuotaMeter {
    let remaining = bucket
        .remaining_fraction
        .and_then(RemainingFraction::saturating);
    let status = if bucket.disabled {
        MeterStatus::Paused
    } else if remaining == Some(RemainingFraction::EMPTY) {
        MeterStatus::Exhausted
    } else {
        MeterStatus::Active
    };
    QuotaMeter {
        id: bucket.id,
        label: non_empty(bucket.name),
        window_mins: window_minutes(&bucket.window),
        // A paused meter's "remaining" is a placeholder (`1`), not an allowance.
        remaining: remaining.filter(|_| status != MeterStatus::Paused),
        resets_at_unix_ms: bucket
            .reset_time
            .as_deref()
            .and_then(rfc3339::parse_unix_ms)
            .filter(|&ms| ms > 0),
        status,
        note: non_empty(bucket.description),
    }
}

/// `5h` → 300, `weekly` → 10080; `None` for windows without a fixed length.
fn window_minutes(window: &str) -> Option<u32> {
    let w = window.trim().to_ascii_lowercase();
    match w.as_str() {
        "weekly" | "week" => return Some(7 * 24 * 60),
        "daily" | "day" => return Some(24 * 60),
        "hourly" | "hour" => return Some(60),
        _ => {}
    }
    let digits = w.bytes().take_while(u8::is_ascii_digit).count();
    let (count, unit) = w.split_at_checked(digits)?;
    let count: u32 = count.parse().ok()?;
    let per_unit = match unit {
        "m" | "min" | "mins" => 1,
        "h" | "hr" | "hrs" => 60,
        "d" | "day" | "days" => 24 * 60,
        "w" | "wk" => 7 * 24 * 60,
        _ => return None,
    };
    count.checked_mul(per_unit)
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}
