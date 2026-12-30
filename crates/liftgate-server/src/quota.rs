//! `GET /api/telemetry/quota`: reads every enabled stateful provider's plan quota through its
//! official CLI ([`liftgate_provider_quota`]) with the same program, arguments, environment and proxy
//! a turn child of that provider gets.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use liftgate_provider_instances::AgySignIn;
use liftgate_provider_quota::{
    LastGood, PendingQuota, ProbeLogin, QuotaDriver, QuotaFailed, QuotaLimits, QuotaProbe,
    QuotaReading, QuotaSource,
};
use liftgate_provider_registry::launch_revision;
use liftgate_resource_budget::{self as budget, Permit};
use liftgate_types::{
    config::ProxyUrl,
    provider::{ApiKeySource, ProviderDriverKind, ProviderId, ProviderProfileConfig},
    quota::{
        ProviderQuota, QuotaFailure, QuotaFailureKind, QuotaReport, QuotaSnapshot,
        QuotaWindowObservation,
    },
};
use tokio::time::Instant;

mod claude_windows;
pub(crate) use claude_windows::ClaudeWindows;

use crate::{
    acp_client::{AcpBackend, AgyLaunch, LiveAcpClient, acp_quota_failure},
    platform::acp_child_env,
    provider_runtime::{ProviderRuntimeRegistry, stateful_child_env},
    routes::AppState,
    telemetry::TelemetryHub,
};

/// The current answers of `report` as (instance, answer, when it was read). A last good answer
/// kept through a passing failure is left out: it was recorded when it was read.
pub fn current_answers(report: &QuotaReport) -> impl Iterator<Item = (&str, &QuotaSnapshot, u64)> {
    report
        .providers
        .iter()
        // Status-line samples were recorded at receipt, per window. A
        // dashboard read must never manufacture a more recent measurement.
        .filter(|quota| quota.error.is_none() && quota.driver != ProviderDriverKind::ClaudeCode)
        .filter_map(|quota| {
            let snapshot = quota.snapshot.as_ref()?;
            Some((
                quota.provider_id.as_str(),
                snapshot,
                quota.fetched_at_unix_ms,
            ))
        })
}

/// Keeps `answers` as samples for the USD window estimates
/// ([`TelemetryHub::quota_estimates`]), forgetting instances no longer configured; an answer
/// seen before adds nothing.
pub fn record_quota_samples<'a>(
    telemetry: &TelemetryHub,
    registry: &ProviderRuntimeRegistry,
    answers: impl IntoIterator<Item = (&'a str, &'a QuotaSnapshot, u64)>,
) {
    // Read before the telemetry lock is taken, so the two locks are never held together.
    let configured: std::collections::BTreeSet<String> = registry
        .config_snapshot()
        .providers
        .iter()
        .map(|p| p.id.as_str().to_owned())
        .collect();
    telemetry.record_quota_samples(answers, |id| configured.contains(id));
}

/// Keeps the quota a refused CodeBuddy request reported: as `provider_id`'s last quota seen
/// (served by `GET /api/telemetry/quota` and used by routing until the refusal ends) and as a
/// quota sample.
pub fn observe_refusal(
    telemetry: &TelemetryHub,
    registry: &ProviderRuntimeRegistry,
    provider_id: &str,
    refusal: &liftgate_provider_stateful::codebuddy::QuotaRefusal,
) {
    let snapshot = liftgate_provider_quota::observed::snapshot_from_refusal(refusal);
    let now = crate::telemetry::unix_timestamp_ms();
    record_quota_samples(telemetry, registry, [(provider_id, &snapshot, now)]);
    registry.quota_cache().observe(provider_id, snapshot, now);
}

/// The CLI supplies optional rolling percentages through its status line.
/// A missing window says nothing about the remaining balance.
pub(crate) fn observe_claude(
    telemetry: &TelemetryHub,
    registry: &ProviderRuntimeRegistry,
    provider_id: &str,
    login: &liftgate_claude_tui::SignIn,
    observation: liftgate_claude_tui::Observation,
) {
    use liftgate_types::quota::{MeterStatus, QuotaMeter, RemainingFraction};
    let now = crate::telemetry::unix_timestamp_ms();
    let mut meters: Vec<_> = [
        ("five_hour", 300, observation.five_hour),
        ("seven_day", 10080, observation.seven_day),
    ]
    .into_iter()
    .filter_map(|(id, minutes, window)| {
        let window = window?;
        let resets = window.resets_at.checked_mul(1000)?;
        if resets <= now
            || resets - now > u64::from(minutes) * 60_000 + 60_000
            || !(0.0..=100.0).contains(&window.used_percentage)
        {
            return None;
        }
        Some(QuotaMeter {
            id: id.into(),
            label: None,
            window_mins: Some(minutes),
            remaining: RemainingFraction::from_used_percent(window.used_percentage),
            resets_at_unix_ms: Some(resets),
            status: if window.used_percentage >= 100.0 {
                MeterStatus::Exhausted
            } else {
                MeterStatus::Active
            },
            note: None,
        })
    })
    .collect();
    if meters.is_empty() {
        return;
    }
    // Stop queued submissions first. The cache and durable record also
    // serve later requests, including after a process restart.
    if let Some((until, reason)) = meters.iter().filter_map(claude_limit).max_by_key(|v| v.0) {
        login.pause_submissions(until, reason);
    }
    // Only the windows actually reported can advance the USD ledger.
    // The durable state merges refusals, including a missing older window.
    let reported = claude_snapshot(meters.clone());
    if let Some(owner) = login.owner() {
        registry.claude_windows.merge(owner, &mut meters, now);
    }
    if let Some(last) = registry.quota_cache().observed(provider_id) {
        for group in last.snapshot.groups {
            if group.id == "claude-subscription" {
                for meter in group.meters {
                    if meter.status == MeterStatus::Exhausted {
                        meters.retain(|new| {
                            new.id != meter.id
                                || new.resets_at_unix_ms > meter.resets_at_unix_ms
                                    && new.status == MeterStatus::Exhausted
                        });
                    }
                    if !meters.iter().any(|new| new.id == meter.id) {
                        meters.push(meter);
                    }
                }
            }
        }
    }
    record_quota_samples(telemetry, registry, [(provider_id, &reported, now)]);
    registry
        .quota_cache()
        .observe(provider_id, claude_snapshot(meters), now);
}

fn claude_snapshot(meters: Vec<liftgate_types::quota::QuotaMeter>) -> QuotaSnapshot {
    use liftgate_types::quota::{MeterStatus, QuotaGroup};
    QuotaSnapshot {
        blocked: meters.iter().any(|m| m.status == MeterStatus::Exhausted),
        groups: vec![QuotaGroup {
            id: "claude-subscription".into(),
            label: "Claude Code".into(),
            models: None,
            meters,
        }],
        ..Default::default()
    }
}

fn claude_limit(
    m: &liftgate_types::quota::QuotaMeter,
) -> Option<(u64, liftgate_recovery::Failure)> {
    if m.status != liftgate_types::quota::MeterStatus::Exhausted {
        return None;
    }
    let window = match m.id.as_str() {
        "five_hour" => liftgate_recovery::Failure::FiveHourLimit,
        "seven_day" => liftgate_recovery::Failure::SevenDayLimit,
        _ => return None,
    };
    Some((m.resets_at_unix_ms?, window))
}

/// A fixed /p/ route does not participate in provider ranking. Honor the
/// actual signed-in instance's status line here too, before a PTY checkout.
pub(crate) fn claude_retry_after_ms(
    registry: &ProviderRuntimeRegistry,
    id: &str,
    login: Option<&liftgate_claude_tui::SignIn>,
) -> Option<(u64, liftgate_recovery::Failure)> {
    let now = crate::telemetry::unix_timestamp_ms();
    let seen = registry.quota_cache().observed(id);
    let current = seen
        .iter()
        .flat_map(|v| {
            v.snapshot
                .groups
                .iter()
                .filter(|g| g.id == "claude-subscription")
                .flat_map(|g| &g.meters)
        })
        .filter_map(claude_limit)
        .chain(login.and_then(|l| l.blocked(now)))
        .chain(
            login
                .and_then(|l| l.owner())
                .and_then(|o| registry.claude_windows.blocked(o, now)),
        )
        .filter(|(t, _)| *t > now)
        .max_by_key(|(t, _)| *t)?;
    Some((current.0 - now, current.1))
}

/// What a quota read needs from the running gateway besides the registry.
#[derive(Clone, Debug)]
pub struct QuotaContext {
    /// How the gateway's live `agy acp` child was started (binary and proxy), when it runs.
    pub agy: Option<AgyLaunch>,
    /// Isolated empty session directory every provider child runs in.
    pub cwd: PathBuf,
    /// The gateway's state root: an agy instance runs in a home of its own only in a
    /// directory the gateway made there.
    pub state_root: Option<PathBuf>,
    pub limits: QuotaLimits,
}

impl QuotaContext {
    /// Use identical launch inputs for background and dashboard probes.
    pub fn for_gateway<B: crate::acp_client::AcpBackend>(
        state: &crate::routes::AppState<B>,
    ) -> Self {
        Self {
            agy: state.backend.agy_launch(),
            cwd: state
                .config
                .isolated_session_cwd
                .clone()
                .unwrap_or_else(std::env::temp_dir),
            state_root: state.telemetry.provider_registry().state_root(),
            limits: QuotaLimits::default(),
        }
    }
}

pub(crate) static WARMUP: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| budget::limits().quota_warmup);

/// Asks a local CLI whether it is signed in (`codex login status`, `grok whoami`), started like a
/// turn of `profile`, enabled or not: a test decides whether a disabled instance may be enabled
/// again. `None` when there is nothing to ask: an API-key login, an HTTP provider, agy (whose
/// sign-in shows only in a session starting), or Oh My Pi (whose probe lists its models).
pub(crate) async fn check_cli_sign_in<B: crate::acp_client::AcpBackend>(
    state: &crate::routes::AppState<B>,
    profile: &ProviderProfileConfig,
) -> Option<Result<bool, liftgate_provider_quota::QuotaError>> {
    let ctx = QuotaContext::for_gateway(state);
    let registry = state.telemetry.provider_registry();
    let proxy = registry.effective_proxy_for(profile);
    let (driver, probe) = probe_for(&registry, &ctx, profile, proxy.as_ref())?;
    // Oh My Pi's probe has just listed its models, which is all its check would ask again.
    if matches!(driver, QuotaDriver::Omp(_)) {
        return None;
    }
    liftgate_provider_quota::check_sign_in(driver, &probe).await
}

/// What reads an enabled instance's plan quota.
pub(crate) enum PlannedQuotaProbe<'a, B: AcpBackend> {
    Acp {
        state: &'a AppState<B>,
        profile: &'a ProviderProfileConfig,
        proxy: Option<&'a ProxyUrl>,
        key: String,
        automatic: bool,
    },
    Cli {
        state: Option<&'a AppState<B>>,
        driver: QuotaDriver,
        probe: Box<QuotaProbe>,
    },
    /// A Grok Bot instance over Connect RPC; without a config it signs in with an environment
    /// token, which has no plan quota.
    GrokBot {
        config: Option<Box<liftgate_provider_grok_bot::GrokBotInstanceConfig>>,
        key: String,
        automatic: bool,
    },
    /// The usage page of the Gemini App.
    GeminiApp,
}

impl<B: AcpBackend> PlannedQuotaProbe<'_, B> {
    pub(crate) fn is_automatic(&self, profile: &ProviderProfileConfig, ctx: &QuotaContext) -> bool {
        match self {
            Self::Cli { probe, .. } => automatic(profile, probe, ctx),
            Self::Acp { automatic, .. } | Self::GrokBot { automatic, .. } => *automatic,
            // Reading it may open a page in the person's browser, so somebody has to want it.
            Self::GeminiApp => false,
        }
    }

    pub(crate) fn cached(
        &self,
        registry: &ProviderRuntimeRegistry,
        provider_id: &str,
    ) -> Option<PendingQuota> {
        let cache = registry.quota_cache();
        match self {
            Self::Cli { driver, probe, .. } => cache.cached(provider_id, driver, probe),
            Self::Acp { key, .. } | Self::GrokBot { key, .. } => cache.cached_for(provider_id, key),
            Self::GeminiApp => cache.cached_for(provider_id, &()),
        }
    }

    pub(crate) fn begin(
        self,
        registry: &Arc<ProviderRuntimeRegistry>,
        provider_id: &str,
        force: bool,
        deadline: Instant,
    ) -> PendingQuota {
        let cache = registry.quota_cache();
        match self {
            Self::Cli {
                state,
                driver,
                probe,
            } => {
                let pools = state.map(|s| (Arc::clone(&s.pool), Arc::clone(&s.agy_backends)));
                cache.begin_cli(provider_id, driver, *probe, force, deadline, async move {
                    if let Some((sessions, backends)) = pools {
                        sessions.park_one_idle_worker(&backends).await;
                    }
                })
            }
            Self::Acp {
                state,
                profile,
                proxy,
                key,
                ..
            } => cache.begin_external(provider_id, &key, force, deadline, || {
                let pool = Arc::clone(&state.agy_backends);
                let sessions = Arc::clone(&state.pool);
                let registry = Arc::clone(registry);
                let profile = profile.clone();
                let proxy = proxy.cloned();
                async move {
                    // Single-flight already merges readers of the same account.
                    // Share a single slot across accounts too, behind any turn.
                    let _serial =
                        if budget::limits().max_workers != 0 || budget::limits().quota_guard {
                            Some(budget::worker_probe().await)
                        } else {
                            None
                        };
                    let permit = Permit::try_turn().ok_or_else(|| QuotaFailure {
                        kind: QuotaFailureKind::Upstream,
                        message: "A turn is in progress. Refresh the quota after it finishes."
                            .to_owned(),
                    })?;
                    let backend = crate::provider_runtime::resolve_agy_instance(
                        &pool,
                        &registry,
                        &profile,
                        proxy.as_ref(),
                    )
                    .await
                    .map_err(|err| acp_quota_failure(&err))?;
                    let turn = sessions.prepare_worker(&backend, Some(&pool), permit).await;
                    backend.read_plan_quota(turn.permit()).await
                }
            }),
            Self::GeminiApp => {
                let registry = Arc::clone(registry);
                cache.begin_external(provider_id, &(), force, deadline, move || async move {
                    registry
                        .gemini_app()
                        .read_plan_quota()
                        .await
                        .map_err(|err| {
                            tracing::warn!(error = ?err, "Gemini App quota read failed");
                            err.quota_failure()
                        })
                })
            }
            Self::GrokBot { config, key, .. } => {
                let registry = Arc::clone(registry);
                cache.begin_external(provider_id, &key, force, deadline, move || async move {
                    let Some(config) = config else {
                        return Err(QuotaFailure {
                            kind: QuotaFailureKind::Unsupported,
                            message: "An environment token has no Grok Bot plan quota".to_owned(),
                        });
                    };
                    registry
                        .grok_bot_pool()
                        .read_plan_quota(&config)
                        .await
                        .map_err(|err| {
                            tracing::warn!(provider = %config.instance_id, error = ?err, "Grok Bot quota read failed");
                            err.quota_failure()
                        })
                })
            }
        }
    }
}

/// Plans the quota read of an enabled instance: its CLI, Grok Bot's RPC or Gemini App's page. Grok Bot.app's
/// sign-in is read (which may show a keychain prompt) only for the active instance or one that
/// passed a test.
pub(crate) fn plan_quota_probe<'a, B: AcpBackend>(
    registry: &ProviderRuntimeRegistry,
    ctx: &QuotaContext,
    profile: &'a ProviderProfileConfig,
    proxy: Option<&'a ProxyUrl>,
    state: Option<&'a AppState<B>>,
) -> Option<PlannedQuotaProbe<'a, B>> {
    if !profile.enabled {
        return None;
    }
    if profile.driver == ProviderDriverKind::GeminiApp {
        // Reading it opens a page in the person's browser.
        return registry
            .browser()
            .connected()
            .map(|_| PlannedQuotaProbe::GeminiApp);
    }
    if profile.driver != ProviderDriverKind::GrokBot {
        let (driver, probe) = probe_for(registry, ctx, profile, proxy)?;
        if let Some(state) = state
            && matches!(driver, QuotaDriver::Agy(_))
            && probe.login == ProbeLogin::Cli
            && budget::limits().agy_quota_acp
        {
            return Some(PlannedQuotaProbe::Acp {
                state,
                profile,
                proxy,
                key: launch_revision(profile, proxy),
                automatic: automatic(profile, &probe, ctx),
            });
        }
        return Some(PlannedQuotaProbe::Cli {
            state,
            driver,
            probe: Box::new(probe),
        });
    }
    if matches!(profile.auth, ApiKeySource::Env { .. }) {
        return Some(PlannedQuotaProbe::GrokBot {
            config: None,
            key: String::new(),
            automatic: false,
        });
    }
    let desktop = profile.auth == ApiKeySource::None;
    let chosen = registry.active_provider() == profile.id || profile.verified_ms.is_some();
    if desktop && !chosen {
        return None;
    }
    let credential = registry
        .probe_target(&profile.id)
        .ok()
        .and_then(|(_, key, _)| key);
    let config = registry
        .grok_bot_instance_config(profile, credential.as_deref(), proxy.cloned())
        .ok()?;
    Some(PlannedQuotaProbe::GrokBot {
        key: config.revision(),
        automatic: (!desktop || chosen)
            && liftgate_provider_instances::uses_installation_launch(
                profile,
                ctx.state_root.as_deref(),
            ),
        config: Some(Box::new(config)),
    })
}

/// Whether the scheduler may read this quota unattended: never with a command, arguments or a
/// state directory taken from an editable profile, and only under the CLI's own login.
pub(crate) fn automatic(
    profile: &ProviderProfileConfig,
    probe: &QuotaProbe,
    ctx: &QuotaContext,
) -> bool {
    profile.enabled
        && liftgate_provider_instances::uses_installation_launch(profile, ctx.state_root.as_deref())
        && probe.login == ProbeLogin::Cli
}

/// What `profile`'s CLI is asked, started like a turn of it.
fn probe_for(
    registry: &ProviderRuntimeRegistry,
    ctx: &QuotaContext,
    profile: &ProviderProfileConfig,
    proxy: Option<&ProxyUrl>,
) -> Option<(QuotaDriver, QuotaProbe)> {
    let driver = QuotaDriver::for_driver(profile.driver)?;
    // A failed local binding becomes an unsupported probe, never a default-home probe.
    let dir = registry.checked_data_dir(profile).unwrap_or_default();
    let probe = build_probe(driver, profile, dir.as_deref(), proxy, ctx, |k| {
        std::env::var(k).ok()
    });
    Some((driver, probe))
}

/// How a quota request may use the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaRead {
    /// A fresh cached answer, else a new read. Profiles the scheduler keeps warm
    /// return their last answer at any age.
    Normal,
    /// Bypass the TTL (still at most one read per 5 s per provider).
    Force,
    /// Only the last completed answer; never starts a CLI.
    CacheOnly,
}

pub(crate) struct QuotaRequest {
    pub only: Option<ProviderId>,
    pub mode: QuotaRead,
    /// A dashboard may split one bulk read into individual HTTP requests.
    pub background: bool,
}

/// Reads quota for enabled providers (or just `only`). On small hosts
/// Antigravity instances can take turns with one worker.
/// Providers keep their `providers.json` order.
pub async fn read_quota_report(
    registry: Arc<ProviderRuntimeRegistry>,
    ctx: QuotaContext,
    only: Option<ProviderId>,
    mode: QuotaRead,
) -> QuotaReport {
    let request = QuotaRequest {
        only,
        mode,
        background: false,
    };
    read_with_backends::<Arc<LiveAcpClient>>(registry, ctx, request, None).await
}

pub(crate) async fn read_with_backends<B: AcpBackend>(
    registry: Arc<ProviderRuntimeRegistry>,
    ctx: QuotaContext,
    request: QuotaRequest,
    state: Option<&AppState<B>>,
) -> QuotaReport {
    // One snapshot decides eligibility, command and proxy, so a concurrent edit cannot mix
    // two versions of a profile.
    let QuotaRequest {
        only,
        mode,
        background,
    } = request;
    let profiles = registry.profiles_with_effective_proxy();
    registry.forget_removed_quota(&profiles);

    // Every read is registered with the cache before anything awaits, so a provider removed
    // meanwhile is forgotten below together with its reads.
    let mut pending = Vec::new();
    for (profile, proxy) in profiles {
        if !profile.enabled || only.as_ref().is_some_and(|id| *id != profile.id) {
            continue;
        }
        // Explicitly routed turns can leave useful observations even for a
        // template. A dashboard read may display them without starting its CLI.
        let mode = if (only.is_none() || background) && !registry.may_probe_in_background(&profile)
        {
            QuotaRead::CacheOnly
        } else {
            mode
        };
        if matches!(
            profile.driver,
            ProviderDriverKind::ClaudeCode | ProviderDriverKind::CodeBuddyAcp
        ) {
            let mut revision = launch_revision(&profile, proxy.as_ref());
            let generation = registry.stamp_account(profile.id.as_str(), &mut revision);
            pending.push((
                generation,
                Pending::Observed(Box::new(profile), revision, mode),
            ));
            continue;
        }
        let Some(planned) = plan_quota_probe(&registry, &ctx, &profile, proxy.as_ref(), state)
        else {
            continue;
        };
        let mut revision = launch_revision(&profile, proxy.as_ref());
        let generation = registry.stamp_account(profile.id.as_str(), &mut revision);
        // The deadline covers the time queued behind another read and finding the program.
        let deadline = Instant::now() + ctx.limits.timeout;
        let background = registry
            .scheduler
            .get()
            .filter(|_| *WARMUP && planned.is_automatic(&profile, &ctx))
            .and_then(|service| service.quota_warming(profile.id.as_str()));
        let read = match mode {
            QuotaRead::CacheOnly => {
                let Some(read) = planned.cached(&registry, profile.id.as_str()) else {
                    continue;
                };
                read
            }
            QuotaRead::Normal if background == Some(true) => planned
                .cached(&registry, profile.id.as_str())
                .unwrap_or_else(|| planned.begin(&registry, profile.id.as_str(), false, deadline)),
            QuotaRead::Normal | QuotaRead::Force => planned.begin(
                &registry,
                profile.id.as_str(),
                matches!(mode, QuotaRead::Force),
                deadline,
            ),
        };
        pending.push((
            generation,
            Pending::Read(Box::new(profile), revision, background, read),
        ));
    }
    // A removal that raced the registration above drops those reads' slots too.
    registry.forget_removed_quota(&registry.profiles_with_effective_proxy());

    // The reads already run on the cache's tasks: awaiting them in order costs no time.
    let mut providers = Vec::with_capacity(pending.len());
    let deadline = Instant::now() + ctx.limits.timeout;
    for (generation, entry) in pending {
        let result = match entry {
            Pending::Read(profile, revision, background, read) => {
                provider_quota(&profile, revision, background, read.wait().await)
            }
            Pending::Observed(profile, revision, mode) => {
                let windows = if profile.driver == ProviderDriverKind::ClaudeCode
                    && registry.claude_windows.has_rows()
                {
                    let owner = registry.claude_quota_owner(
                        &profile.id,
                        mode == QuotaRead::CacheOnly,
                        mode == QuotaRead::Force && !background,
                    );
                    tokio::time::timeout_at(deadline, owner)
                        .await
                        .ok()
                        .flatten()
                        .map(|owner| {
                            registry
                                .claude_windows
                                .observations(owner, crate::telemetry::unix_timestamp_ms())
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let seen = registry.quota_cache().observed(profile.id.as_str());
                if mode == QuotaRead::CacheOnly && seen.is_none() && windows.is_empty() {
                    continue;
                }
                observed_quota(&profile, revision, seen, windows)
            }
        };
        providers.push((generation, result));
    }
    // Another provider in this batch might finish long after this one. Check
    // all accounts after the final await, including for non-dashboard callers.
    QuotaReport {
        providers: providers
            .into_iter()
            .filter_map(|(generation, result)| {
                (generation == registry.quota_cache().generation(&result.provider_id))
                    .then_some(result)
            })
            .collect(),
    }
}

/// One provider of a quota report: a read under way, or an answer already known.
enum Pending {
    Read(
        Box<ProviderProfileConfig>,
        String,
        Option<bool>,
        liftgate_provider_quota::PendingQuota,
    ),
    Observed(Box<ProviderProfileConfig>, String, QuotaRead),
}

/// A refusal from CodeBuddy or the last independent status-line readings
/// from Claude Code. Only unexpired meters belong in the live snapshot.
fn observed_quota(
    profile: &ProviderProfileConfig,
    launch_revision: String,
    seen: Option<LastGood>,
    last_windows: Vec<QuotaWindowObservation>,
) -> ProviderQuota {
    let now = crate::telemetry::unix_timestamp_ms();
    let (snapshot, fetched_at_unix_ms) = if last_windows.is_empty() {
        match seen {
            Some(LastGood {
                snapshot,
                fetched_at_unix_ms,
            }) => (Some(snapshot), fetched_at_unix_ms),
            None => (None, now),
        }
    } else {
        let meters: Vec<_> = last_windows
            .iter()
            .filter(|v| v.meter.resets_at_unix_ms.is_some_and(|t| t > now))
            .map(|v| v.meter.clone())
            .collect();
        let fetched = last_windows
            .iter()
            .filter_map(|v| v.sampled_at_unix_ms)
            .max()
            .unwrap_or_default();
        (
            (!meters.is_empty()).then(|| claude_snapshot(meters)),
            fetched,
        )
    };
    ProviderQuota {
        provider_id: profile.id.as_str().to_owned(),
        display_name: if profile.display_name.trim().is_empty() {
            profile.driver.display_name().to_owned()
        } else {
            profile.display_name.clone()
        },
        driver: profile.driver,
        launch_revision: Some(launch_revision),
        fetched_at_unix_ms,
        cached: true,
        background_refresh: None,
        error: if profile.driver == ProviderDriverKind::ClaudeCode {
            (snapshot.is_none() && last_windows.is_empty()).then(|| QuotaFailure {
                kind: QuotaFailureKind::Unsupported,
                message: "No recent usage windows reported by Claude Code. The next turn can refresh them.".into(),
            })
        } else {
            Some(QuotaFailure {
                kind: QuotaFailureKind::Unsupported,
                message: "CodeBuddy Code cannot read the remaining balance; only a refused request reports its quota".to_owned(),
            })
        },
        snapshot,
        last_windows,
    }
}

fn provider_quota(
    profile: &ProviderProfileConfig,
    launch_revision: String,
    background_refresh: Option<bool>,
    reading: QuotaReading,
) -> ProviderQuota {
    let (snapshot, error, fetched_at_unix_ms) = match reading.outcome {
        Ok(snapshot) => (Some(snapshot), None, reading.fetched_at_unix_ms),
        // A passing failure keeps the probe's last good answer, dated when it was read.
        Err(QuotaFailed {
            failure,
            last_good:
                Some(LastGood {
                    snapshot,
                    fetched_at_unix_ms,
                }),
        }) => (Some(snapshot), Some(failure), fetched_at_unix_ms),
        Err(QuotaFailed {
            failure,
            last_good: None,
        }) => (None, Some(failure), reading.fetched_at_unix_ms),
    };
    ProviderQuota {
        provider_id: profile.id.as_str().to_owned(),
        display_name: if profile.display_name.trim().is_empty() {
            profile.driver.display_name().to_owned()
        } else {
            profile.display_name.clone()
        },
        driver: profile.driver,
        launch_revision: Some(launch_revision),
        fetched_at_unix_ms,
        cached: reading.cached,
        background_refresh,
        last_windows: Vec::new(),
        snapshot,
        error,
    }
}

/// A profile with configured API-key auth signs its CLI in with that key (resolvable or not);
/// a CLI-login profile still does when the gateway passes down a non-empty key variable the
/// CLI reads. Either way there is no plan quota to read.
fn probe_login(
    driver: QuotaDriver,
    profile: &ProviderProfileConfig,
    env: impl Fn(&str) -> Option<String>,
) -> ProbeLogin {
    match profile.auth {
        ApiKeySource::Env { .. } | ApiKeySource::Stored => ProbeLogin::ApiKey,
        ApiKeySource::None => {
            let inherited = driver
                .env_api_keys()
                .iter()
                .any(|key| env(key).is_some_and(|v| !v.trim().is_empty()));
            if inherited {
                ProbeLogin::ApiKey
            } else {
                ProbeLogin::Cli
            }
        }
    }
}

fn resolve_program(
    driver: QuotaDriver,
    profile: &ProviderProfileConfig,
    ctx: &QuotaContext,
) -> PathBuf {
    let default_name = profile.driver.default_binary_name().unwrap_or("agy");
    let agy = matches!(driver, QuotaDriver::Agy(_))
        .then(|| ctx.agy.as_ref().map(|launch| launch.binary.clone()))
        .flatten();
    // A bare name is looked up on the child's `PATH` by the read itself, off the async workers.
    agy.or_else(|| profile.command.clone())
        .unwrap_or_else(|| PathBuf::from(default_name))
}

fn build_probe(
    driver: QuotaDriver,
    profile: &ProviderProfileConfig,
    data_dir: Option<&Path>,
    proxy: Option<&ProxyUrl>,
    ctx: &QuotaContext,
    env: impl Fn(&str) -> Option<String>,
) -> QuotaProbe {
    let program = resolve_program(driver, profile, ctx);
    let args = if driver.accepts_profile_args() && !profile.command_args.is_empty() {
        profile.command_args.clone()
    } else {
        driver.default_args(&program)
    };
    let (env_set, env_remove) = match driver {
        QuotaDriver::Agy(_) => {
            // `agy acp` runs behind the proxy it was started with, whatever the profile says.
            let proxy = ctx
                .agy
                .as_ref()
                .map_or(proxy, |launch| launch.proxy.as_ref());
            let child = acp_child_env(proxy);
            (
                child
                    .set
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v))
                    .collect(),
                child.remove.into_iter().map(str::to_owned).collect(),
            )
        }
        // The turn child's environment minus the key: an API-key login answers `unsupported`
        // before anything starts.
        QuotaDriver::Codex(_) | QuotaDriver::Grok(_) | QuotaDriver::Omp(_) => (
            stateful_child_env(profile, None, proxy, data_dir),
            crate::provider_runtime::inherited_key_envs(profile, None, data_dir),
        ),
    };
    // An isolated agy instance reads the quota of its own sign-in, in its own home. Where it
    // has none, or its arguments choose a directory `agy usage` cannot be pointed at, the read
    // could only answer for the user's own state, which need not be this instance's.
    let agy_sign_in = matches!(driver, QuotaDriver::Agy(_)).then(|| {
        liftgate_provider_instances::agy_sign_in(profile, data_dir, ctx.state_root.as_deref())
    });
    let unreadable = agy_sign_in == Some(AgySignIn::Unavailable)
        || (agy_sign_in.is_some() && liftgate_provider_instances::has_agy_state_dir_arg(profile));
    let login = if (profile.uses_default_isolated_dir() || profile.local_account.is_some())
        && data_dir.is_none()
    {
        ProbeLogin::Unsupported {
            reason: "isolated login directory is unavailable",
        }
    } else if unreadable {
        ProbeLogin::Unsupported {
            reason: "`agy usage` cannot read this instance's own sign-in",
        }
    } else {
        probe_login(driver, profile, |key| {
            if data_dir.is_none() { env(key) } else { None }
        })
    };
    let home = match agy_sign_in {
        Some(AgySignIn::Own(home)) => Some(home),
        Some(AgySignIn::Shared | AgySignIn::Unavailable) | None => None,
    };
    let folder = liftgate_provider_instances::agy_session_folder(
        profile,
        data_dir,
        ctx.state_root.as_deref(),
    );
    // Oh My Pi is found where a turn finds it: on `PATH`, else where its installers put it.
    let installed_at = if matches!(driver, QuotaDriver::Omp(_)) && profile.command.is_none() {
        liftgate_executable_path::omp_install_paths()
    } else {
        Vec::new()
    };
    QuotaProbe {
        login,
        program,
        installed_at,
        args,
        cwd: ctx.cwd.clone(),
        env: env_set,
        env_remove,
        home,
        folder,
        limits: ctx.limits,
    }
}
