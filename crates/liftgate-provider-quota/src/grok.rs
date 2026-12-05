//! Grok Build's own commands: `grok usage --json` (the plan's usage limit) and
//! `grok whoami --format json` (whether the CLI is signed in). Grok Build 2 dropped the
//! `_x.ai/billing` ACP method the quota used to come from.

use liftgate_types::quota::{
    MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{error::QuotaError, rfc3339};

/// Arguments that print the plan's usage limit as JSON.
pub const GROK_USAGE_ARGS: [&str; 2] = ["usage", "--json"];

/// Arguments that print whether the CLI is signed in, as JSON.
pub const GROK_WHOAMI_ARGS: [&str; 3] = ["whoami", "--format", "json"];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    used_percent: Option<Value>,
    #[serde(default)]
    resets_at: Option<String>,
}

/// Only the verdict is kept: the rest of the answer names the account.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhoAmI {
    #[serde(default)]
    is_authenticated: Option<bool>,
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Parses `grok usage --json` (`{"status":"ok","plan":"Ultra","period":"monthly",
/// "usedPercent":3.4,"resetsAt":"…"}`) into one plan meter. A usage value it cannot read leaves
/// the remaining share unknown; a status other than `ok` fails the read.
pub fn parse_grok_usage(stdout: &str) -> Result<QuotaSnapshot, QuotaError> {
    let usage: Usage = serde_json::from_str(stdout.trim())
        .map_err(|e| QuotaError::malformed("`grok usage --json`", &e))?;
    match usage.status.as_deref() {
        Some(status) if status.trim().eq_ignore_ascii_case("ok") => {}
        Some(status) => return Err(QuotaError::reported("`grok usage`", status)),
        None => {
            return Err(QuotaError::Malformed {
                what: "`grok usage --json` gave no status",
                fault: None,
            });
        }
    }
    let remaining =
        number(usage.used_percent.as_ref()).and_then(RemainingFraction::from_used_percent);
    let meter = QuotaMeter {
        id: "period".to_owned(),
        label: None,
        window_mins: usage.period.as_deref().and_then(period_minutes),
        remaining,
        resets_at_unix_ms: usage.resets_at.as_deref().and_then(rfc3339::parse_unix_ms),
        status: if remaining == Some(RemainingFraction::EMPTY) {
            MeterStatus::Exhausted
        } else {
            MeterStatus::Active
        },
        note: None,
    };
    Ok(QuotaSnapshot {
        plan: usage.plan.filter(|p| !p.trim().is_empty()),
        note: None,
        groups: vec![QuotaGroup {
            id: "grok-build".to_owned(),
            label: "Grok Build".to_owned(),
            models: None,
            meters: vec![meter],
        }],
        credits: None,
        blocked: false,
    })
}

/// Reads `grok whoami --format json`: `true` when the CLI is signed in to an account.
pub fn parse_grok_whoami(stdout: &str) -> Result<bool, QuotaError> {
    let whoami: WhoAmI = serde_json::from_str(stdout.trim())
        .map_err(|e| QuotaError::malformed("`grok whoami --format json`", &e))?;
    whoami.is_authenticated.ok_or(QuotaError::Malformed {
        what: "`grok whoami` did not say whether it is signed in",
        fault: None,
    })
}

/// A month is shown as one (30 days); a period this build does not know has no fixed length.
fn period_minutes(period: &str) -> Option<u32> {
    match period.trim().to_ascii_lowercase().as_str() {
        "monthly" | "month" => Some(30 * 24 * 60),
        "weekly" | "week" => Some(7 * 24 * 60),
        "daily" | "day" => Some(24 * 60),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use liftgate_types::quota::QuotaFailureKind;

    #[test]
    fn reads_the_plan_period_and_its_reset() {
        // Real `grok 2.0.9 usage --json` output.
        let snap = parse_grok_usage(r#"{"status":"ok","plan":"Ultra","period":"monthly","usedPercent":3.362258064516129,"resetsAt":"2026-12-16T17:58:29Z","payAsYouGo":{"mode":"disabled"},"partialFailure":null}"#).unwrap();
        assert_eq!(snap.plan.as_deref(), Some("Ultra"));
        let meter = &snap.groups[0].meters[0];
        assert_eq!(meter.window_mins, Some(43_200));
        assert!((meter.remaining.unwrap().get() - 0.966_377).abs() < 1e-5);
        assert_eq!(meter.resets_at_unix_ms, Some(1_797_443_909_000));
        assert_eq!(meter.status, MeterStatus::Active);
    }

    #[test]
    fn a_used_up_plan_is_exhausted_and_odd_answers_fail_safely() {
        let snap =
            parse_grok_usage(r#"{"status":"ok","period":"weekly","usedPercent":"100"}"#).unwrap();
        let meter = &snap.groups[0].meters[0];
        assert_eq!(
            (meter.window_mins, meter.status),
            (Some(10_080), MeterStatus::Exhausted)
        );
        let unknown =
            parse_grok_usage(r#"{"status":"ok","period":"quarterly","usedPercent":[1]}"#).unwrap();
        assert_eq!(unknown.groups[0].meters[0].remaining, None);
        assert_eq!(unknown.groups[0].meters[0].window_mins, None);
        let err = parse_grok_usage(r#"{"status":"error"}"#).unwrap_err();
        assert_eq!(err.kind(), QuotaFailureKind::Upstream);
        for odd in [
            "Error: Not signed in",
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
        ] {
            assert_eq!(
                parse_grok_usage(odd).unwrap_err().kind(),
                QuotaFailureKind::Malformed
            );
        }
    }

    #[test]
    fn whoami_keeps_only_whether_it_is_signed_in() {
        assert!(parse_grok_whoami(r#"{"status":"authenticated","isAuthenticated":true,"userInfo":{"email":"a@example.com"}}"#).unwrap());
        assert!(
            !parse_grok_whoami(
                r#"{"status":"unauthenticated","isAuthenticated":false,"message":"Not logged in"}"#
            )
            .unwrap()
        );
        let err = parse_grok_whoami(r#"{"status":"authenticated"}"#).unwrap_err();
        assert!(!err.to_failure().message.contains("authenticated\""));
    }
}
