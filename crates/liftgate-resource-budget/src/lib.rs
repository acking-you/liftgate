//! Machine-aware defaults and admission for local CLI processes. A service
//! manager supplies a separate hard limit for the gateway and its descendants.

mod config;
#[cfg(target_os = "linux")]
mod linux;
mod machine;
mod worker;

pub use worker::{WorkerGate, WorkerPermit, WorkerTurn};

pub use config::{BudgetError, Limits, Overrides, Report, Status};
use liftgate_state_file::{read_json_bounded, update_json_private_bounded};
pub use machine::Machine;
use std::{path::Path, sync::OnceLock, time::Duration};
use tokio::sync::{Semaphore, SemaphorePermit};

pub const FILE: &str = "resources.json";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

// Keep newer settings across a downgrade or an edit from an older CLI.
// Unknown values stay on disk and never enter the dashboard or runtime budget.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct StoredOverrides {
    #[serde(flatten)]
    known: Overrides,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

pub fn read(root: &Path) -> Result<Overrides, BudgetError> {
    Ok(
        read_json_bounded::<StoredOverrides>(&root.join(FILE), MAX_CONFIG_BYTES)?
            .unwrap_or_default()
            .known,
    )
}

/// Validate the whole edit before writing any fields. A reset removes the
/// override, so the next startup can choose a different value on a new host.
pub fn edit(
    root: &Path,
    baseline: &Report,
    change: impl FnOnce(&mut Overrides) -> Result<(), BudgetError>,
) -> Result<Report, BudgetError> {
    let saved = update_json_private_bounded(
        &root.join(FILE),
        MAX_CONFIG_BYTES,
        |stored: &mut StoredOverrides| {
            let saved = &mut stored.known;
            change(saved)?;
            baseline.with_saved(*saved)?;
            // Reject a saved value that will break startup once a temporary override is removed.
            Report::resolve(
                baseline.machine,
                *saved,
                Overrides::default(),
                Overrides::default(),
            )?;
            Ok::<_, BudgetError>(())
        },
    )?;
    baseline.with_saved(saved.known)
}

fn env_bool(key: &str) -> Option<bool> {
    match std::env::var(key).as_deref() {
        Ok("0") => Some(false),
        Ok("1") => Some(true),
        _ => None,
    }
}

fn environment() -> Overrides {
    Overrides {
        low_memory: env_bool("LIFTGATE_LOW_MEMORY"),
        runtime_threads: std::env::var("TOKIO_WORKER_THREADS")
            .ok()
            .and_then(|v| v.parse().ok()),
        quota_warmup: env_bool("LIFTGATE_QUOTA_WARMUP"),
        agy_cpus: std::env::var("GOMAXPROCS")
            .ok()
            .and_then(|v| v.parse().ok()),
        agy_heap_mib: std::env::var("GOMEMLIMIT").ok().and_then(|v| {
            if v == "off" {
                return Some(0);
            }
            let (digits, scale) = if let Some(d) = v.strip_suffix("GiB") {
                (d, 1024_u64.pow(3))
            } else if let Some(d) = v.strip_suffix("MiB") {
                (d, 1024_u64.pow(2))
            } else if let Some(d) = v.strip_suffix("KiB") {
                (d, 1024)
            } else {
                (v.strip_suffix('B').unwrap_or(&v), 1)
            };
            usize::try_from(digits.parse::<u64>().ok()?.checked_mul(scale)? / 1_048_576).ok()
        }),
        ..Overrides::default()
    }
}

pub fn preview(saved: Overrides) -> Result<Report, BudgetError> {
    Report::resolve(
        Machine::detect(),
        saved,
        environment(),
        Overrides::default(),
    )
}

/// Called once by each CLI or daemon process, before any worker can start.
pub fn initialize(root: &Path) -> Result<(), BudgetError> {
    let report = preview(read(root)?)?;
    let _ = RUNTIME.set(Runtime::new(report));
    Ok(())
}

struct Runtime {
    report: Report,
    workers: Semaphore,
    worker_starts: tokio::sync::Mutex<()>,
    requests: Semaphore,
    turns: Semaphore,
    waiting: Semaphore,
}

impl Runtime {
    // The unlimited setting still needs to exclude maintenance while a turn
    // is between checkout and recording the first session lease.
    fn turn_capacity(limits: &Limits) -> usize {
        if limits.max_active_turns == 0 {
            Semaphore::MAX_PERMITS.min(u32::MAX as usize)
        } else {
            limits.max_active_turns
        }
    }

    fn new(report: Report) -> Self {
        let limits = report.effective;
        Self {
            report,
            workers: Semaphore::new(limits.max_workers),
            worker_starts: tokio::sync::Mutex::const_new(()),
            requests: Semaphore::new(limits.max_inflight_requests),
            turns: Semaphore::new(Self::turn_capacity(&limits)),
            waiting: Semaphore::new(limits.max_queued_turns),
        }
    }

    fn turn(&'static self, exclusive: bool) -> Option<Permit> {
        let n = if exclusive {
            u32::try_from(Self::turn_capacity(&self.report.effective)).ok()?
        } else {
            1
        };
        Some(Permit {
            _slot: Some(self.turns.try_acquire_many(n).ok()?),
        })
    }
}

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        // Embedded users without a state directory get hardware defaults.
        let machine = Machine::detect();
        let environment = environment();
        let report = Report {
            machine,
            defaults: Limits::automatic(machine, None),
            environment,
            effective: environment.apply(Limits::automatic(machine, environment.low_memory)),
            saved: Overrides::default(),
            command_line: Overrides::default(),
        };
        Runtime::new(report)
    })
}

#[must_use]
pub fn report() -> &'static Report {
    &runtime().report
}

#[must_use]
pub fn limits() -> &'static Limits {
    &report().effective
}

/// Sample outside the request data path. Linux reports the smaller of host
/// headroom and usable cgroup headroom, excluding reclaimable page cache.
#[must_use]
pub fn available_mib() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        linux::available_mib()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Cumulative task creation failures in this Linux cgroup. A change during
/// a probe describes the service as a whole, not necessarily that one child.
#[must_use]
pub fn task_limit_hits() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        linux::task_limit_hits()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Serialize cold catalogs and quota CLI probes across provider accounts.
/// Take this before a turn or worker permit, never while holding one.
pub async fn worker_probe() -> tokio::sync::MutexGuard<'static, ()> {
    static PROBES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    PROBES.lock().await
}

pub fn agy_env() -> impl Iterator<Item = (&'static str, String)> {
    let limits = limits();
    [
        ("GOMAXPROCS", limits.agy_cpus, ""),
        ("GOMEMLIMIT", limits.agy_heap_mib, "MiB"),
    ]
    .into_iter()
    .filter(|(key, value, _)| *value > 0 && std::env::var_os(key).is_none())
    .map(|(key, value, unit)| (key, format!("{value}{unit}")))
}

#[derive(Debug)]
pub struct Permit {
    _slot: Option<SemaphorePermit<'static>>,
}

impl Permit {
    fn take(slot: &'static Semaphore, limit: usize) -> Option<Self> {
        let guard = if limit == 0 {
            None
        } else {
            Some(slot.try_acquire().ok()?)
        };
        Some(Self { _slot: guard })
    }

    /// Bound JSON parsing before the provider is selected. The turn permit
    /// separately covers the entire response stream.
    #[must_use]
    pub fn request() -> Option<Self> {
        Self::take(&runtime().requests, limits().max_inflight_requests)
    }

    /// Maintenance must not park a worker between checkout and its first
    /// registered lease, even when several turns may run at once.
    #[must_use]
    pub fn maintenance() -> Option<Self> {
        runtime().turn(true)
    }

    /// Never let a background refresh take a place in the user queue.
    #[must_use]
    pub fn try_turn() -> Option<Self> {
        runtime().turn(false)
    }

    pub async fn wait_for_turn() -> Option<Self> {
        let runtime = runtime();
        if let Some(permit) = runtime.turn(false) {
            return Some(permit);
        }
        let _waiting = runtime.waiting.try_acquire().ok()?;
        let wait = Duration::from_secs(runtime.report.effective.queue_timeout_secs);
        let slot = tokio::time::timeout(wait, runtime.turns.acquire())
            .await
            .ok()?
            .ok()?;
        Some(Self { _slot: Some(slot) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_residency_is_opt_in_and_independent_of_general_idle_time() {
        let machine = Machine {
            physical_mib: Some(4096),
            cgroup_mib: Some(1536),
            cpus: 2,
        };
        let resolve =
            |saved| Report::resolve(machine, saved, Overrides::default(), Overrides::default());
        let mut saved = Overrides {
            idle_session_secs: Some(120),
            max_workers: Some(5),
            ..Default::default()
        };
        let defaults = resolve(saved).unwrap().effective;
        assert_eq!((defaults.claude_idle_secs, defaults.claude_slots), (0, 0));
        saved.set("claude_slots", Some("5")).unwrap();
        saved.set("claude_idle_secs", Some("60")).unwrap();
        assert_eq!(defaults.claude_tool_wait_secs, 0);
        saved.set("claude_tool_wait_secs", Some("586")).unwrap();
        assert!(resolve(saved).is_err());
        saved.set("claude_tool_wait_secs", Some("150")).unwrap();
        let running = resolve(saved).unwrap().effective;
        assert_eq!(running.claude_tool_wait_secs, 150);
        assert_eq!(
            (
                running.claude_idle_secs,
                running.claude_slots,
                running.idle_session_secs
            ),
            (60, 5, 120)
        );
        saved.set("claude_idle_secs", Some("2701")).unwrap();
        assert!(resolve(saved).is_err());
        saved.set("claude_idle_secs", None).unwrap();
        saved.set("claude_slots", Some("17")).unwrap();
        assert!(resolve(saved).is_err());
        saved.set("claude_slots", None).unwrap();
        assert_eq!(resolve(saved).unwrap().effective.claude_tool_wait_secs, 150);
        saved.set("claude_tool_wait_secs", None).unwrap();
        assert_eq!(resolve(saved).unwrap().effective, defaults);
    }

    #[test]
    fn staged_edits_preserve_other_overrides_and_reset_to_service_capacity() {
        let root = std::env::temp_dir().join(format!("lg-resources-{}", uuid::Uuid::new_v4()));
        let machine = Machine {
            physical_mib: Some(16_384),
            cgroup_mib: Some(210),
            cpus: 8,
        };
        let active = Report::resolve(
            machine,
            Overrides::default(),
            Overrides {
                agy_cpus: Some(2),
                ..Overrides::default()
            },
            Overrides {
                max_stored_responses: Some(20),
                ..Overrides::default()
            },
        )
        .unwrap();
        assert_eq!(active.effective.max_active_turns, 1);
        assert_eq!(active.effective.runtime_threads, 2);
        let future = serde_json::json!({"next_version": {"limit": 42}});
        liftgate_state_file::write_json_private(&root.join(FILE), &future).unwrap();
        let first = edit(&root, &active, |saved| {
            saved.set("max_stored_responses", Some("8"))?;
            saved.set("max_active_turns", Some("2"))
        })
        .unwrap();
        assert_eq!(first.effective.max_inflight_requests, 3);
        assert_eq!(first.effective.max_stored_responses, 20);
        assert_eq!(first.effective.agy_cpus, 2);

        // Another writer edits from the same active snapshot. Losing its
        // sibling's staged changes, or writing only half a batch, is unsafe.
        let next = edit(&root, &active, |saved| {
            saved.set("queue_timeout_secs", Some("15"))
        })
        .unwrap();
        assert_eq!(next.saved.max_stored_responses, Some(8));
        let invalid = edit(&root, &active, |saved| {
            saved.set("queue_timeout_secs", Some("12"))?;
            saved.set("max_stored_responses", Some("0"))
        });
        assert!(matches!(invalid, Err(BudgetError::Invalid(_))));
        assert_eq!(read(&root).unwrap(), next.saved);

        let reset = edit(&root, &active, |saved| saved.set("max_active_turns", None)).unwrap();
        assert_eq!(reset.effective.max_active_turns, 1);
        assert_eq!(reset.effective.queue_timeout_secs, 15);
        let moved = Report::resolve(
            Machine {
                cgroup_mib: None,
                ..machine
            },
            read(&root).unwrap(),
            Overrides::default(),
            Overrides::default(),
        )
        .unwrap();
        assert!(moved.effective.max_active_turns > 1);
        assert_eq!(moved.effective.max_stored_responses, 8);
        assert_eq!(moved.effective.runtime_threads, machine.cpus);
        assert_eq!(moved.saved.max_active_turns, None);
        edit(&root, &active, |saved| {
            *saved = Overrides::default();
            Ok(())
        })
        .unwrap();
        let preserved =
            read_json_bounded::<serde_json::Value>(&root.join(FILE), MAX_CONFIG_BYTES).unwrap();
        assert_eq!(preserved, Some(future));
        std::fs::remove_dir_all(root).unwrap();
    }
}
