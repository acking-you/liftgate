//! Resolution and storage shared by foreground, managed and remote gateways.
use crate::{
    cli::{ResourceEdit, ResourcesArgs, ServeArgs},
    client::GatewayClient,
    daemon::is_pid_alive,
    error::CliError,
    state::{EffectiveTargetMode, StatePaths, resolve_effective_target_mode},
};
use liftgate_resource_budget::{self as budget, BudgetError, Limits, Overrides, Report, Status};
use liftgate_types::config::GatewayLimits;

/// Resolve once, before the Tokio runtime allocates its worker threads.
pub fn initialize(paths: &StatePaths) -> Result<&'static Limits, CliError> {
    budget::initialize(paths.root())?;
    Ok(budget::limits())
}

pub(crate) fn for_gateway(args: &ServeArgs) -> Result<Report, CliError> {
    let report = budget::report().with_command_line(Overrides {
        max_line_bytes: args.max_line_bytes,
        max_body_bytes: args.max_body_bytes,
        channel_capacity: args.channel_capacity,
        max_idle_sessions: args.max_idle_sessions,
        max_stored_responses: args.max_stored_responses,
        turn_timeout_secs: args.turn_timeout_secs,
        ..Overrides::default()
    })?;
    gateway_limits(&report.effective)?;
    Ok(report)
}

pub(crate) fn gateway_limits(limits: &Limits) -> Result<GatewayLimits, CliError> {
    Ok(GatewayLimits::try_new(
        limits.max_line_bytes,
        limits.max_body_bytes,
        limits.channel_capacity,
        limits.max_idle_sessions,
        limits.max_stored_responses,
        limits.turn_timeout_secs,
    )?)
}

fn apply(saved: &mut Overrides, command: &ResourceEdit) -> Result<(), BudgetError> {
    match command {
        ResourceEdit::Set { fields } => {
            for field in fields {
                let (name, value) = field.split_once('=').ok_or(BudgetError::Assignment)?;
                saved.set(name, Some(value))?;
            }
        }
        ResourceEdit::Reset { fields } if fields.is_empty() => *saved = Overrides::default(),
        ResourceEdit::Reset { fields } => {
            for name in fields {
                saved.set(name, None)?;
            }
        }
    }
    Ok(())
}

/// A read-only observation follows the selected gateway. A local reading also
/// works before the gateway has been started.
pub async fn live(
    paths: &StatePaths,
    args: &ResourcesArgs,
) -> Result<(String, liftgate_host_metrics::Sample), CliError> {
    use liftgate_host_metrics::{HostMetrics, Sample};
    use std::time::Duration;
    if args.command.is_some() {
        return Err(CliError::LiveResourceEdit);
    }
    let target =
        resolve_effective_target_mode(None, args.remote.as_deref(), None, &paths.read_settings()?)?;
    match target {
        EffectiveTargetMode::Local { .. } => {
            let interval = Duration::from_secs(1);
            let monitor = HostMetrics::new(interval);
            monitor.sample().await?;
            tokio::time::sleep(interval).await;
            Ok(("local".to_owned(), monitor.sample().await?))
        }
        EffectiveTargetMode::Remote { endpoint, api_key } => {
            let client = GatewayClient::from_endpoint(endpoint, api_key);
            let path = "/api/host/metrics";
            let mut sample: Sample = client.fetch_report(path).await?;
            if sample.cpu_percent.is_none() {
                tokio::time::sleep(Duration::from_millis(
                    sample.interval_ms.clamp(1000, 60_000),
                ))
                .await;
                sample = client.fetch_report(path).await?;
            }
            Ok((client.base_url().to_owned(), sample))
        }
    }
}

/// Changes apply to the local host only. Never infer a remote administrative
/// write from a selected harness profile.
pub async fn execute(paths: &StatePaths, args: &ResourcesArgs) -> Result<Status, CliError> {
    if let Some(remote) = args.remote.as_deref() {
        if args.command.is_some() {
            return Err(CliError::RemoteResources);
        }
        if let EffectiveTargetMode::Remote { endpoint, api_key } =
            resolve_effective_target_mode(None, Some(remote), None, &paths.read_settings()?)?
        {
            return GatewayClient::from_endpoint(endpoint, api_key)
                .fetch_report("/api/telemetry/resources")
                .await;
        }
    }
    let active = paths
        .read_daemon()?
        .filter(|s| is_pid_alive(s.pid))
        .and_then(|s| s.resources);
    let local = budget::preview(Overrides::default())?;
    let baseline = active.as_deref().unwrap_or(&local);
    let next = match &args.command {
        Some(command) => budget::edit(paths.root(), baseline, |saved| apply(saved, command))?,
        None => baseline.with_saved(budget::read(paths.root())?)?,
    };
    Ok(Status::new(active, next))
}
