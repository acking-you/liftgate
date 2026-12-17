//! The official ACP slash command renders Markdown. Only the Quota section
//! describes the subscription. The Context section and usage_update describe
//! the short-lived session itself.

use super::{
    MeterStatus, QuotaError, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction, rfc3339,
    window_minutes,
};

fn malformed() -> QuotaError {
    QuotaError::Malformed {
        what: "Antigravity ACP /usage quota",
        fault: None,
    }
}

fn label(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()
        && text.len() <= 128
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " ,.+-/()&_".contains(c)))
    .then(|| text.to_owned())
}

fn meter(line: &str) -> Option<QuotaMeter> {
    let (name, value) = line.strip_prefix("- ")?.split_once(" Limit Remaining: ")?;
    let window = match name {
        "Weekly" => "weekly",
        "Five Hour" | "5 Hour" => "5h",
        "Daily" => "daily",
        _ => return None,
    };
    let (percent, tail) = value.split_once('%')?;
    let remaining =
        RemainingFraction::try_from(percent.trim().parse::<f64>().ok()? / 100.0).ok()?;
    let resets_at_unix_ms = tail
        .trim()
        .strip_prefix("(resets ")
        .and_then(|stamp| stamp.strip_suffix(" UTC)"))
        .filter(|stamp| stamp.len() == 16)
        .and_then(|stamp| rfc3339::parse_unix_ms(&format!("{stamp}:00Z")));
    Some(QuotaMeter {
        id: window.to_owned(),
        label: Some(name.to_owned()),
        window_mins: window_minutes(window),
        remaining: Some(remaining),
        resets_at_unix_ms,
        status: if remaining == RemainingFraction::EMPTY {
            MeterStatus::Exhausted
        } else {
            MeterStatus::Active
        },
        note: None,
    })
}

/// Decodes only an explicitly advertised /usage command's reply. Reject a
/// truncated or unfamiliar balance instead of caching a partial allowance.
pub fn parse_acp_quota(plan: Option<&str>, text: &str) -> Result<QuotaSnapshot, QuotaError> {
    let mut lines = text.lines().map(str::trim);
    if !lines.any(|line| line == "### Quota") {
        return Err(malformed());
    }
    let mut groups: Vec<QuotaGroup> = Vec::new();
    for line in lines
        .take_while(|line| !line.starts_with('#'))
        .filter(|line| !line.is_empty())
    {
        if let Some(name) = line.strip_prefix("- **").and_then(|s| s.strip_suffix("**")) {
            let name = label(name).ok_or_else(malformed)?;
            if groups.len() >= 64 || groups.iter().any(|g| g.id == name) {
                return Err(malformed());
            }
            groups.push(QuotaGroup {
                id: name.clone(),
                label: name,
                models: None,
                meters: Vec::new(),
            });
        } else {
            let group = groups.last_mut().ok_or_else(malformed)?;
            let next = meter(line).ok_or_else(malformed)?;
            if group.meters.iter().any(|m| m.id == next.id) {
                return Err(malformed());
            }
            group.meters.push(next);
        }
    }
    if groups.is_empty() || groups.iter().any(|g| g.meters.is_empty()) {
        return Err(malformed());
    }
    Ok(QuotaSnapshot {
        plan: plan.and_then(label),
        groups,
        ..QuotaSnapshot::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_usage_separates_plan_windows_from_session_context() -> Result<(), QuotaError> {
        let reply = "### Session\n- Context: 4 / 5 tokens (80%)\n\n### Quota\n\
            - **Example Models**\n  - Weekly Limit Remaining: 87% (resets 2026-12-21 06:30 UTC)\n  - Five Hour Limit Remaining: 0%\n\
            - **More models**\n  - Weekly Limit Remaining: 100%\n  - Five Hour Limit Remaining: 97.5%";
        let q = parse_acp_quota(Some("Example Plus"), reply)?;
        assert_eq!(q.plan.as_deref(), Some("Example Plus"));
        assert_eq!(q.groups.len(), 2);
        let meters = &q.groups[0].meters;
        assert_eq!(meters[0].remaining.map(RemainingFraction::get), Some(0.87));
        assert_eq!(meters[0].window_mins, Some(10_080));
        assert_eq!(meters[0].resets_at_unix_ms, Some(1_797_834_600_000));
        assert_eq!(meters[1].window_mins, Some(300));
        assert_eq!(meters[1].status, MeterStatus::Exhausted);
        assert_eq!(meters[1].resets_at_unix_ms, None);
        assert!(parse_acp_quota(None, "### Session\n- Context: 5%").is_err());
        assert!(parse_acp_quota(None, &reply.replace("87%", "117%")).is_err());
        assert!(parse_acp_quota(None, &format!("{reply}\n- **Partial**")).is_err());
        Ok(())
    }
}
