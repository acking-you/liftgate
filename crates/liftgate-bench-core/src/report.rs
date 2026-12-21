use super::{CATALOG, Entry, First, Invalid, Limit, SCHEMA, Side, task};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
pub struct Report {
    pub schema: String,
    pub base: String,
    pub cohorts: Vec<Cohort>,
}
impl Default for Report {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            base: CATALOG.base.clone(),
            cohorts: vec![],
        }
    }
}
#[derive(Serialize, Deserialize)]
pub struct Cohort {
    pub id: String,
    pub title: String,
    pub date: String,
    pub build: String,
    pub note: String,
    pub mode: Mode,
    pub limit: Limit,
    pub pairs: Vec<Pair>,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Hybrid,
    Strict,
    Native,
}

#[derive(Serialize, Deserialize)]
pub struct Pair {
    #[serde(flatten)]
    pub entry: Entry,
    pub first: First,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub off: Option<Arm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<Arm>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Valid,
    Timeout,
    Scope,
    Failed,
    Build,
    Primary,
    Unverified,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Issue {
    NoRequest,
    Routing,
    Mode,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Checks(String);
impl Default for Checks {
    fn default() -> Self {
        Self("000000".into())
    }
}
impl TryFrom<String> for Checks {
    type Error = Invalid;
    fn try_from(s: String) -> Result<Self, Invalid> {
        if s.len() == 6 && s.bytes().all(|b| matches!(b, b'0' | b'1')) {
            Ok(Self(s))
        } else {
            Err(Invalid("Expected six binary check results"))
        }
    }
}
impl From<Checks> for String {
    fn from(v: Checks) -> String {
        v.0
    }
}
impl Checks {
    pub fn bits(&self) -> &str {
        &self.0
    }
    pub fn primary(&self) -> bool {
        self.0.starts_with('1')
    }
    pub fn passes(&self) -> u8 {
        self.0.bytes().filter(|b| *b == b'1').count() as u8
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Arm {
    pub status: Status,
    pub checks: Checks,
    pub seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requests: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rounds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_request: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<Issue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_ordinal: Option<u32>,
}

fn label(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= n && !s.chars().any(char::is_control)
}
impl Arm {
    fn valid(&self) -> bool {
        self.seconds.is_finite()
            && self.seconds > 0.0
            && self.seconds < 1e7
            && (self.status != Status::Valid
                || (self.checks.primary() && self.build != Some(false)))
            && self.tokens != Some(0)
            && self.net <= self.tokens
            && self.first_request.is_none_or(|t| t.is_finite() && t >= 0.0)
            && [
                self.tokens,
                self.net,
                self.requests,
                self.tools,
                self.execs,
                self.rounds,
                self.errors,
                self.patch_bytes,
            ]
            .into_iter()
            .flatten()
            .all(|v| v < 1_u64 << 53)
            && [&self.resolved, &self.provider, &self.observed]
                .into_iter()
                .flatten()
                .all(|v| label(v, 200))
            && (self.issue.is_none() || self.status == Status::Unverified)
    }
    pub fn quality(&self) -> u8 {
        if self.status == Status::Valid && self.checks.primary() && self.build != Some(false) {
            42 + 3 * self.checks.passes()
        } else {
            0
        }
    }
}

/// Scores are computed from accepted measurements on every import and checkpoint.
#[derive(Serialize, Deserialize)]
pub struct Score {
    pub cohort: String,
    #[serde(flatten)]
    pub entry: Entry,
    pub off: Option<f64>,
    pub on: Option<f64>,
    pub reason: Option<String>,
}
impl Pair {
    pub fn side_mut(&mut self, side: Side) -> &mut Option<Arm> {
        match side {
            Side::Off => &mut self.off,
            Side::On => &mut self.on,
        }
    }
    pub fn exclusion(&self) -> Option<&'static str> {
        if [&self.off, &self.on]
            .into_iter()
            .flatten()
            .any(|a| a.status == Status::Unverified)
        {
            return Some("unverified");
        }
        let (Some(a), Some(b)) = (&self.off, &self.on) else {
            return Some("unpaired");
        };
        if a.provider != b.provider || a.resolved != b.resolved {
            return Some("routing");
        }
        if a.tokens.is_none() || b.tokens.is_none() {
            return Some("unmetered");
        }
        None
    }
    fn score(&self, cohort: &str) -> Score {
        let reason = self.exclusion();
        let value = |side: &Option<Arm>| -> Option<f64> {
            if reason.is_some() {
                return None;
            }
            let arm = side.as_ref()?;
            let a = self.off.as_ref()?;
            let b = self.on.as_ref()?;
            let quality = arm.quality();
            if quality == 0 {
                return Some(0.0);
            }
            Some(
                f64::from(quality)
                    + 20.0 * a.seconds.min(b.seconds) / arm.seconds
                    + 20.0 * a.tokens?.min(b.tokens?) as f64 / arm.tokens? as f64,
            )
        };
        Score {
            cohort: cohort.into(),
            entry: self.entry.clone(),
            off: value(&self.off),
            on: value(&self.on),
            reason: reason.map(Into::into),
        }
    }
}
fn valid_day(s: &str) -> bool {
    let mut parts = s.split('-');
    (|| {
        let year = parts.next()?.parse().ok()?;
        let month = time::Month::try_from(parts.next()?.parse::<u8>().ok()?).ok()?;
        let day = parts.next()?.parse().ok()?;
        Some(
            time::Date::from_calendar_date(year, month, day)
                .ok()?
                .to_string()
                == s,
        )
    })() == Some(true)
}
impl Report {
    pub fn scores(&self) -> Vec<Score> {
        self.cohorts
            .iter()
            .flat_map(|c| c.pairs.iter().map(|p| p.score(&c.id)))
            .collect()
    }
    pub fn validate(&self) -> Result<(), Invalid> {
        if self.schema != SCHEMA
            || self.base != CATALOG.base
            || self.cohorts.is_empty()
            || self.cohorts.len() > 128
        {
            return Err(Invalid(
                "Expected liftgate.bench/1, pinned source and 1–128 cohorts",
            ));
        }
        let mut ids = HashSet::new();
        let mut n = 0;
        for c in &self.cohorts {
            n += c.pairs.len();
            if !ids.insert(&c.id)
                || !label(&c.id, 100)
                || !c
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                || !label(&c.title, 100)
                || !label(&c.build, 200)
                || c.note.chars().count() > 2000
                || !valid_day(&c.date)
                || c.pairs.is_empty()
                || n > 5000
            {
                return Err(Invalid(
                    "Invalid or duplicate cohort, or more than 5000 pairs",
                ));
            }
            let mut seen = HashSet::new();
            for p in &c.pairs {
                let e = &p.entry;
                if task(&e.task)?.id != e.task
                    || !seen.insert((&e.task, &e.model, &e.harness, &e.client, &e.effort))
                    || ![&e.model, &e.client, &e.harness, &e.effort]
                        .into_iter()
                        .all(|s| label(s, 200))
                    || p.instruction
                        .as_ref()
                        .is_some_and(|s| s.is_empty() || s.chars().count() > 5000)
                    || (p.off.is_none() && p.on.is_none())
                    || ![&p.off, &p.on].into_iter().flatten().all(Arm::valid)
                {
                    return Err(Invalid(
                        "Invalid or duplicate pair, status, measurement or check result",
                    ));
                }
            }
        }
        Ok(())
    }
}
