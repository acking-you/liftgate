//! Capability is measured on a shared set of task, prompt and client tuples.
//! The paired CodeMode score never enters this comparison.
use liftgate_bench_core::{
    Arm, Capability, Cohort, CostSource, First, Invalid, Mode, Report, Side, Status, task,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    pub cohort: Option<String>,
    pub with: Option<String>,
    pub with_run: Option<uuid::Uuid>,
    pub harness: Option<String>,
    pub effort: Option<String>,
    pub side: Option<Side>,
    pub models: Option<String>,
    pub client: Option<String>,
    pub category: Option<String>,
    pub tier: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Board<'a> {
    cohort: &'a str,
    with: Option<&'a str>,
    build: &'a str,
    limit: u32,
    mode: Mode,
    side: Side,
    harness: &'a str,
    effort: &'a str,
    parallel: bool,
    candidates: usize,
    matched: usize,
    rows: Vec<Row<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    model: &'a str,
    score: f64,
    mean_points: [f64; 6],
    full: usize,
    partial: usize,
    mean_seconds: f64,
    mean_tokens: Option<f64>,
    mean_output: Option<f64>,
    mean_requests: Option<f64>,
    priced: usize,
    cost_source: Option<CostSource>,
    cost_usd: Option<f64>,
    mean_cost_usd: Option<f64>,
    samples: Vec<Sample<'a>>,
}

#[derive(Serialize)]
struct Sample<'a> {
    cohort: &'a str,
    pair: usize,
    task: &'a str,
    client: &'a str,
    capability: Capability,
    arm: &'a Arm,
}

fn summarize<'a>(model: &'a str, samples: Vec<Sample<'a>>) -> Row<'a> {
    let n = samples.len() as f64;
    let mean = |get: fn(&Arm) -> Option<u64>| {
        samples
            .iter()
            .map(|s| get(s.arm).map(|v| v as f64))
            .sum::<Option<f64>>()
            .map(|sum| sum / n)
    };
    let mut points = [0.0; 6];
    for sample in &samples {
        for (sum, point) in points.iter_mut().zip(sample.capability.points) {
            *sum += f64::from(point);
        }
    }
    let cost_source = samples
        .first()
        .and_then(|s| s.arm.cost)
        .map(|c| c.source)
        .filter(|&source| {
            samples
                .iter()
                .all(|s| s.arm.cost.is_some_and(|c| c.source == source))
        });
    let cost_usd = cost_source.map(|_| {
        samples
            .iter()
            .filter_map(|s| s.arm.cost)
            .map(|c| c.usd.amount())
            .sum::<f64>()
    });
    Row {
        model,
        score: points.iter().sum::<f64>() / n,
        mean_points: points.map(|p| p / n),
        full: samples.iter().filter(|s| s.capability.total == 100).count(),
        partial: samples
            .iter()
            .filter(|s| (1..100).contains(&s.capability.total))
            .count(),
        mean_seconds: samples.iter().map(|s| s.arm.seconds).sum::<f64>() / n,
        mean_tokens: mean(|a| a.tokens),
        mean_output: mean(|a| Some(a.usage?.output)),
        mean_requests: mean(|a| a.requests),
        priced: samples.iter().filter(|s| s.arm.cost.is_some()).count(),
        cost_source,
        cost_usd,
        mean_cost_usd: cost_usd.map(|v| v / n),
        samples,
    }
}

type Cell<'a> = BTreeMap<&'a str, Sample<'a>>;
#[derive(Default)]
struct Pool<'a> {
    models: BTreeSet<&'a str>,
    cells: BTreeMap<(&'a str, &'a str, &'a str), Cell<'a>>,
}

impl Filter {
    pub fn compare<'a>(
        &self,
        report: &'a Report,
        extra: Option<&'a Cohort>,
    ) -> Result<Vec<Board<'a>>, Invalid> {
        let find = |id: &String| {
            report
                .cohorts
                .iter()
                .chain(extra)
                .find(|c| c.id == *id)
                .ok_or(Invalid("Unknown cohort"))
        };
        let primary = self.cohort.as_ref().map(find).transpose()?;
        let other = self.with.as_ref().map(find).transpose()?;
        if let Some(b) = other {
            let a = primary.ok_or(Invalid("Select a primary cohort first"))?;
            if a.id == b.id
                || a.build != b.build
                || a.mode != b.mode
                || u32::from(a.limit) != u32::from(b.limit)
            {
                return Err(Invalid(
                    "Select distinct cohorts with the same build, mode and time limit",
                ));
            }
        }
        let mut boards = Vec::new();
        for c in &report.cohorts {
            if primary.is_none_or(|a| a.id == c.id) {
                self.group(c, other, &mut boards)?;
            }
        }
        Ok(boards)
    }

    fn group<'a>(
        &self,
        c: &'a Cohort,
        other: Option<&'a Cohort>,
        boards: &mut Vec<Board<'a>>,
    ) -> Result<(), Invalid> {
        let side = self.side.unwrap_or(Side::On);
        let requested = self
            .models
            .as_ref()
            .map(|s| s.split(',').map(str::trim).collect::<BTreeSet<_>>());
        let mut pools = BTreeMap::new();
        let tier = self
            .tier
            .as_deref()
            .map(|name| {
                liftgate_bench_core::tier(name).ok_or(Invalid("Unknown task difficulty tier"))
            })
            .transpose()?;
        let category = self
            .category
            .as_deref()
            .map(liftgate_bench_core::canonical_category);
        for batch in std::iter::once(c).chain(other) {
            for (pair, p) in batch.pairs.iter().enumerate() {
                let e = &p.entry;
                let model = e.model.as_str();
                if requested.as_ref().is_some_and(|ids| !ids.contains(model))
                    || self.harness.as_ref().is_some_and(|h| *h != e.harness)
                    || self.effort.as_ref().is_some_and(|level| *level != e.effort)
                {
                    continue;
                }
                let t = task(&e.task)?;
                if self.client.as_ref().is_some_and(|v| *v != e.client)
                    || category.is_some_and(|v| v != t.category)
                    || tier.is_some_and(|v| v != t.difficulty.tier)
                {
                    continue;
                }
                let pool = pools
                    .entry((
                        e.harness.as_str(),
                        e.effort.as_str(),
                        matches!(p.first, First::Parallel),
                    ))
                    .or_insert_with(Pool::default);
                pool.models.insert(model);
                let key = (
                    t.id.as_str(),
                    e.client.as_str(),
                    p.instruction.as_deref().unwrap_or(&t.instruction),
                );
                let cell = pool.cells.entry(key).or_default();
                let Some(arm) = (match side {
                    Side::On => &p.on,
                    Side::Off => &p.off,
                }) else {
                    continue;
                };
                if let (Some(a), Some(b)) = (&p.off, &p.on)
                    && a.status != Status::Unverified
                    && b.status != Status::Unverified
                    && (a.provider != b.provider || a.resolved != b.resolved)
                {
                    continue;
                }
                let Some(capability) = arm.capability(t) else {
                    continue;
                };
                if cell
                    .insert(
                        model,
                        Sample {
                            cohort: &batch.id,
                            pair,
                            task: &t.id,
                            client: &e.client,
                            capability,
                            arm,
                        },
                    )
                    .is_some()
                {
                    return Err(Invalid(
                        "Duplicate measurements for a model and task across cohorts",
                    ));
                }
            }
        }
        for ((harness, effort, parallel), pool) in pools {
            if pool.cells.is_empty() || requested.as_ref().is_some_and(|ids| *ids != pool.models) {
                continue;
            }
            let candidates = pool.cells.len();
            let mut by_model = BTreeMap::new();
            let mut matched = 0;
            for cell in pool
                .cells
                .into_values()
                .filter(|cell| cell.len() == pool.models.len())
            {
                if self.models.is_none()
                    && other.is_some_and(|b| {
                        !cell.values().any(|s| s.cohort == c.id)
                            || !cell.values().any(|s| s.cohort == b.id)
                    })
                {
                    continue;
                }
                matched += 1;
                for (model, sample) in cell {
                    by_model.entry(model).or_insert_with(Vec::new).push(sample);
                }
            }
            let mut rows: Vec<_> = by_model
                .into_iter()
                .map(|(model, samples)| summarize(model, samples))
                .collect();
            rows.sort_by(|a, b| b.score.total_cmp(&a.score));
            boards.push(Board {
                cohort: &c.id,
                with: other.map(|b| b.id.as_str()),
                build: &c.build,
                limit: c.limit.into(),
                mode: c.mode,
                side,
                harness,
                effort,
                parallel,
                candidates,
                matched,
                rows,
            });
        }
        Ok(())
    }
}
