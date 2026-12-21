//! Read just the ledger and registration metadata by default. No previews or payloads.
use super::{Error, Result};
use liftgate_bench_core::{
    Arm, Cost, CostSource, Entry, Issue, RequestTrace, Route, Side, Status, ToolTrace, Trace,
    Usage, Usd, harness,
};
use liftgate_http_transport::{DefaultHttpTransport, HttpRequestSpec};
use liftgate_types::{
    acp::AcpUsage,
    model::strip_model_effort_and_window_tags,
    pricing::UsageTokens,
    telemetry::{LaunchSnapshot, ToolCallStatus},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned, de::IgnoredAny};
use std::{collections::HashSet, num::NonZeroU16, time::Duration};
use tokio::time::{Instant, sleep};

#[derive(Deserialize)]
pub struct Snapshot {
    pub gateway_version: String,
    active_tasks: Vec<IgnoredAny>,
    metrics: Metrics,
    usage: Ledger,
    tool_call_telemetry: ToolTotals,
    recent_tasks: Vec<Request>,
}
#[derive(Deserialize)]
struct Metrics {
    total_requests: u64,
}
#[derive(Deserialize)]
struct Ledger {
    calls: u64,
    tokens: UsageTokens,
}
#[derive(Deserialize)]
struct ToolTotals {
    store_id: String,
    revision: u64,
    total_recorded: u64,
}
#[derive(Deserialize)]
struct Request {
    task_id: String,
    #[serde(default)]
    route_model: Option<String>,
    #[serde(default)]
    requested_model: Option<String>,
    resolved_model: String,
    provider_id: String,
    phase: String,
    harness_profile: Option<String>,
    orchestrator_mode: Option<String>,
    auxiliary_task: Option<IgnoredAny>,
    elapsed_ms: u64,
    started_at_unix_ms: u64,
    ttft_ms: Option<u64>,
    route_trace: Option<String>,
    usage: Option<AcpUsage>,
    cost_usd: Option<f64>,
}

impl Request {
    // The graph can rewrite an alias before the provider resolves effort variants.
    // Verify both steps so an unknown ID falling back to the default cannot score.
    fn matches_model(&self, expected: &str) -> bool {
        fn family<'a>(model: &'a str, provider: &str) -> Option<std::borrow::Cow<'a, str>> {
            let name = match model.rsplit_once('@') {
                Some((name, instance)) if instance == provider => name,
                Some(_) => return None,
                None => model,
            };
            Some(strip_model_effort_and_window_tags(name).0)
        }
        let same = |a, b| {
            family(a, &self.provider_id)
                .zip(family(b, &self.provider_id))
                .is_some_and(|(x, y)| x.eq_ignore_ascii_case(&y))
        };
        let requested = self
            .requested_model
            .as_deref()
            .unwrap_or(&self.resolved_model);
        same(expected, self.route_model.as_deref().unwrap_or(requested))
            && same(requested, &self.resolved_model)
    }
}

// The gateway prices each request with its own resolved model and price period.
// Reconcile all four buckets, including auxiliary calls. Incomplete billing
// must not turn into a token efficiency bonus or a zero-dollar measurement.
fn metered(tasks: &[Request], ledger: Usage) -> Option<Usage> {
    let mut accounted = Usage::default();
    for t in tasks {
        let u = t
            .usage
            .as_ref()
            .map(UsageTokens::from_acp)
            .unwrap_or_default();
        if u.total() == 0 && t.phase == "completed" {
            return None;
        }
        accounted.input = accounted.input.checked_add(u.input)?;
        accounted.cached_input = accounted.cached_input.checked_add(u.cached_input)?;
        accounted.cache_write = accounted.cache_write.checked_add(u.cache_write)?;
        accounted.output = accounted.output.checked_add(u.output)?;
    }
    (accounted == ledger && ledger.total()? > 0).then_some(ledger)
}

fn cost(tasks: &[Request]) -> Option<Cost> {
    let sum = tasks.iter().try_fold(0.0, |sum, t| {
        t.usage?;
        Some(sum + Usd::try_from(t.cost_usd?).ok()?.amount())
    })?;
    Some(Cost {
        usd: Usd::try_from(sum).ok()?,
        source: CostSource::Gateway,
    })
}
#[derive(Deserialize)]
struct Calls {
    summary: ToolTotals,
    records: Vec<Call>,
}
#[derive(Deserialize)]
struct Call {
    task_id: String,
    wire_tool_name: String,
    client_tool_name: Option<String>,
    status: ToolCallStatus,
    duration_ms: Option<u64>,
    input_bytes: u64,
    output_bytes: u64,
    forwarded_output_bytes: Option<u64>,
}
fn delta(a: u64, b: u64) -> Result<u64> {
    b.checked_sub(a).ok_or(Error::Ledger)
}
pub struct Gateway(pub NonZeroU16);

/// The launch view exposes only the gateway's cached catalog and provider defaults.
pub async fn models(port: NonZeroU16) -> Result<impl Serialize> {
    #[derive(Serialize)]
    struct Catalog {
        default_model: Option<String>,
        #[serde(flatten)]
        snapshot: LaunchSnapshot,
    }
    let snapshot: LaunchSnapshot = Gateway(port).get("telemetry/snapshot?view=launch").await?;
    Ok(Catalog {
        default_model: snapshot.model_for(None).map(str::to_owned),
        snapshot,
    })
}

impl Gateway {
    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let response = DefaultHttpTransport
            .send_bytes(HttpRequestSpec {
                method: "GET",
                url: format!("http://127.0.0.1:{}/api/{path}", self.0),
                headers: vec![],
                body: None,
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(3),
                total_timeout: Duration::from_secs(15),
            })
            .await?;
        if response.status != 200 {
            return Err(Error::Http(response.status));
        }
        Ok(serde_json::from_slice(&response.body)?)
    }
    pub async fn snapshot(&self, settle: bool) -> Result<Snapshot> {
        let deadline = Instant::now() + Duration::from_secs(if settle { 8 } else { 0 });
        loop {
            let state: Snapshot = self.get("telemetry/snapshot").await?;
            if state.active_tasks.is_empty() {
                return Ok(state);
            }
            if Instant::now() >= deadline {
                return Err(Error::Busy);
            }
            sleep(Duration::from_millis(250)).await;
        }
    }
}
pub struct Window {
    tasks: Vec<Request>,
    tools: ToolTotals,
    old_revision: u64,
    tools_count: u64,
    usage: Option<Usage>,
    cost: Option<Cost>,
}
impl Snapshot {
    pub fn window(self, after: Self) -> Result<Window> {
        let old = self.tool_call_telemetry;
        let tools = after.tool_call_telemetry;
        if self.gateway_version != after.gateway_version
            || tools.store_id != old.store_id
            || tools.revision < old.revision
        {
            return Err(Error::Ledger);
        }
        let known: HashSet<_> = self
            .recent_tasks
            .iter()
            .map(|t| t.task_id.as_str())
            .collect();
        let tasks: Vec<_> = after
            .recent_tasks
            .into_iter()
            .rev()
            .filter(|t| !known.contains(t.task_id.as_str()))
            .collect();
        let count = delta(self.metrics.total_requests, after.metrics.total_requests)?;
        if count != tasks.len() as u64 || delta(self.usage.calls, after.usage.calls)? > count {
            return Err(Error::Ledger);
        }
        let (a, b) = (self.usage.tokens, after.usage.tokens);
        let ledger = Usage {
            input: delta(a.input, b.input)?,
            cached_input: delta(a.cached_input, b.cached_input)?,
            cache_write: delta(a.cache_write, b.cache_write)?,
            output: delta(a.output, b.output)?,
        };
        let usage = metered(&tasks, ledger);
        Ok(Window {
            cost: usage.and_then(|_| cost(&tasks)),
            tasks,
            usage,
            old_revision: old.revision,
            tools_count: delta(old.total_recorded, tools.total_recorded)?,
            tools,
        })
    }
}

impl Window {
    pub fn measure(
        &self,
        entry: &Entry,
        side: Side,
        status: Status,
        seconds: f64,
        started: u64,
    ) -> Result<Arm> {
        let expected = harness(&entry.harness)?;
        let mut primary = self.tasks.iter().filter(|t| t.auxiliary_task.is_none());
        let first = primary.clone().next();
        let profile = if entry.harness == "claude" {
            "claude-code"
        } else {
            &entry.harness
        };
        let stable = first.is_some_and(|head| {
            primary.clone().all(|t| {
                !t.resolved_model.is_empty()
                    && t.resolved_model == head.resolved_model
                    && !t.provider_id.is_empty()
                    && t.provider_id == head.provider_id
            })
        });
        let mode_matches = |t: &Request| {
            let mode = t.orchestrator_mode.as_deref().unwrap_or("direct");
            let active = expected.modes.iter().any(|v| v == mode);
            t.harness_profile.as_deref() == Some(profile)
                && match side {
                    Side::On => active,
                    Side::Off => mode == "direct" || mode == "claude_bash_first",
                }
        };
        let issue = if first.is_none() {
            Some(Issue::NoRequest)
        } else if !stable || !primary.clone().all(|t| t.matches_model(&entry.model)) {
            Some(Issue::Routing)
        } else if !primary.all(mode_matches) {
            Some(Issue::Mode)
        } else {
            None
        };
        Ok(Arm {
            status: if issue.is_some() {
                Status::Unverified
            } else {
                status
            },
            issue,
            seconds,
            checks: Default::default(),
            build: None,
            patch_bytes: None,
            rounds: None,
            trace_ordinal: None,
            observed: first.map(|t| {
                t.orchestrator_mode
                    .clone()
                    .unwrap_or_else(|| "direct".into())
            }),
            resolved: first.filter(|_| stable).map(|t| t.resolved_model.clone()),
            provider: first.filter(|_| stable).map(|t| t.provider_id.clone()),
            requests: Some(self.tasks.len() as u64),
            tools: Some(self.tools_count),
            execs: None,
            errors: None,
            first_request: first
                .map(|t| t.started_at_unix_ms.saturating_sub(started) as f64 / 1000.0),
            usage: self.usage,
            cost: self.cost,
            tokens: self.usage.and_then(Usage::total),
            net: self.usage.and_then(|u| Some(u.total()? - u.cached_input)),
        })
    }

    // Explicit opt-in only. Route loss never changes the arm's score.
    pub async fn trace(&self, gateway: &Gateway, entry: &Entry, side: Side, ordinal: u32) -> Trace {
        let mut trace = Trace {
            entry: entry.clone(),
            side,
            ordinal,
            requests: Vec::new(),
            tools: Vec::new(),
            partial: false,
        };
        let ids: HashSet<_> = self.tasks.iter().map(|t| t.task_id.as_str()).collect();
        if self.tools_count > 0 {
            let path = format!("telemetry/tool-calls?since={}", self.old_revision);
            if let Ok(calls) = gateway.get::<Calls>(&path).await
                && calls.summary.store_id == self.tools.store_id
            {
                trace.tools = calls
                    .records
                    .into_iter()
                    .filter(|c| ids.contains(c.task_id.as_str()))
                    .map(|c| ToolTrace {
                        task_id: c.task_id,
                        tool: c.client_tool_name.unwrap_or(c.wire_tool_name),
                        status: c.status,
                        duration_ms: c.duration_ms,
                        input_bytes: c.input_bytes,
                        output_bytes: c.output_bytes,
                        forwarded_bytes: c.forwarded_output_bytes,
                    })
                    .collect();
            }
            trace.partial = trace.tools.len() as u64 != self.tools_count;
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        for t in &self.tasks {
            let route = if let Some(id) = t.route_trace.as_ref().filter(|id| {
                id.len() <= 150
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            }) {
                let path = format!("traces/{id}");
                let result = tokio::time::timeout_at(deadline, gateway.get::<Route>(&path))
                    .await
                    .ok()
                    .and_then(std::result::Result::ok);
                trace.partial |= result.is_none();
                result
            } else {
                None
            };
            trace.requests.push(RequestTrace {
                task_id: t.task_id.clone(),
                phase: t.phase.clone(),
                model: t.resolved_model.clone(),
                provider: t.provider_id.clone(),
                elapsed_ms: t.elapsed_ms,
                ttft_ms: t.ttft_ms,
                auxiliary: t.auxiliary_task.is_some(),
                route,
            });
        }
        trace
    }
}

#[test]
fn both_arms_must_reach_the_requested_route() -> Result<()> {
    for (model, mapped, accepted) in [
        ("typo", None, false),
        ("atlas@west", None, false),
        ("atlas@east", None, true),
        ("team@east", Some("atlas"), true),
    ] {
        let entry = Entry {
            task: "r71".into(),
            model: model.into(),
            harness: "codex".into(),
            client: "cli".into(),
            effort: "high".into(),
        };
        for (side, mode) in [(Side::Off, "direct"), (Side::On, "codex_exec")] {
            let request = serde_json::from_value(serde_json::json!({
                "task_id":"t", "provider_id":"east", "route_model":mapped.map(|_| model),
                "requested_model":mapped.unwrap_or(model), "resolved_model":"atlas-high",
                "phase":"completed", "harness_profile":"codex", "orchestrator_mode":mode,
                "elapsed_ms":1, "started_at_unix_ms":0
            }))?;
            let window = Window {
                tasks: vec![request],
                tools: ToolTotals {
                    store_id: String::new(),
                    revision: 0,
                    total_recorded: 0,
                },
                old_revision: 0,
                tools_count: 0,
                usage: None,
                cost: None,
            };
            let arm = window.measure(&entry, side, Status::Valid, 1.0, 0)?;
            assert_eq!(arm.status == Status::Valid, accepted, "{model}");
            assert_eq!(matches!(arm.issue, Some(Issue::Routing)), !accepted);
        }
    }
    Ok(())
}
