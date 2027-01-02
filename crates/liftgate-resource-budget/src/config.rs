use crate::Machine;
use liftgate_config_defaults::{
    DEFAULT_CHANNEL_CAPACITY, DEFAULT_MAX_BODY_BYTES, DEFAULT_MAX_IDLE_SESSIONS,
    DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STORED_RESPONSES, DEFAULT_TURN_TIMEOUT_SECS,
};
use liftgate_state_file::StateFileError;
use serde::{Deserialize, Serialize};
use thiserror::Error;

const MIB: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum BudgetError {
    #[error(transparent)]
    File(#[from] StateFileError),
    #[error("invalid resource settings: {0}")]
    Invalid(&'static str),
    #[error("unknown resource setting. Run `lg resources` to see supported names")]
    Unknown,
    #[error("expected KEY=VALUE with an unsigned integer or true/false")]
    Assignment,
    #[error("resource settings changed in another window. Refresh and retry")]
    Conflict,
    #[error("invalid resource value")]
    Value(#[source] serde_json::Error),
}

// One list keeps saved JSON, CLI overrides and the resolved runtime types in sync.
// Missing fields stay automatic, including after moving to a different machine.
macro_rules! resource_fields {
    ($($(#[$attrs:meta])* $key:ident: $value:ty),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub struct Limits { $($(#[$attrs])* pub $key: $value),+ }

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct Overrides {
            $(#[serde(skip_serializing_if = "Option::is_none")]
            pub $key: Option<$value>),+
        }

        impl Overrides {
            fn over(self, prior: Self) -> Self {
                Self { $($key: self.$key.or(prior.$key)),+ }
            }

            pub(crate) fn apply(self, defaults: Limits) -> Limits {
                Limits { $($key: self.$key.unwrap_or(defaults.$key)),+ }
            }

            pub fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), BudgetError> {
                match name {
                    $(stringify!($key) => {
                        self.$key = value.map(serde_json::from_str).transpose().map_err(BudgetError::Value)?;
                    }),+
                    _ => return Err(BudgetError::Unknown),
                }
                Ok(())
            }
        }
    };
}

resource_fields! {
    low_memory: bool,
    #[serde(default)]
    runtime_threads: usize,
    max_workers: usize,
    max_active_turns: usize,
    max_queued_turns: usize,
    queue_timeout_secs: u64,
    max_inflight_requests: usize,
    idle_session_secs: u64,
    #[serde(default)]
    claude_idle_secs: u64,
    #[serde(default)]
    claude_tool_wait_secs: u64,
    #[serde(default)]
    claude_slots: usize,
    park_idle_worker: bool,
    process_per_session: bool,
    lazy_workers: bool,
    quota_warmup: bool,
    #[serde(default)]
    quota_guard: bool,
    #[serde(default)]
    agy_quota_acp: bool,
    agy_usage: bool,
    version_probes: bool,
    catalog_timeout_secs: u64,
    catalog_backoff_secs: u64,
    worker_stop_secs: u64,
    min_start_mib: u64,
    critical_mib: u64,
    pressure_mib: u64,
    pressure_samples: u32,
    memory_poll_ms: u64,
    agy_heap_mib: usize,
    agy_cpus: usize,
    #[serde(default)]
    allocator_eager_commit: bool,
    #[serde(default)]
    allocator_purge_ms: u32,
    #[serde(default = "default_collect_interval")]
    allocator_collect_interval: u32,
    #[serde(default)]
    allocator_park_ms: u32,
    #[serde(default)]
    snapshot_interval_ms: u64,
    #[serde(default)]
    host_sample_ms: u64,
    #[serde(default)]
    terminal_sessions: usize,
    #[serde(default)]
    terminal_scrollback_kib: usize,
    #[serde(default)]
    terminal_idle_secs: u64,
    max_body_bytes: usize,
    max_line_bytes: usize,
    channel_capacity: usize,
    max_idle_sessions: usize,
    max_stored_responses: usize,
    turn_timeout_secs: u64,
}

const fn default_collect_interval() -> u32 {
    10_000
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub machine: Machine,
    pub defaults: Limits,
    pub saved: Overrides,
    pub environment: Overrides,
    pub command_line: Overrides,
    pub effective: Limits,
}

impl Report {
    pub fn resolve(
        machine: Machine,
        saved: Overrides,
        environment: Overrides,
        command_line: Overrides,
    ) -> Result<Self, BudgetError> {
        let selected = command_line.over(environment).over(saved);
        let defaults = Limits::automatic(machine, None);
        let mut effective = selected.apply(match selected.low_memory {
            Some(force) => Limits::automatic(machine, Some(force)),
            None => defaults,
        });
        if selected.max_line_bytes.is_none() && effective.max_line_bytes <= effective.max_body_bytes
        {
            effective.max_line_bytes = effective
                .max_body_bytes
                .saturating_add(effective.max_body_bytes / 2)
                .saturating_add(1);
        }
        if selected.max_queued_turns.is_none() && effective.max_active_turns == 0 {
            effective.max_queued_turns = 0;
        }
        if selected.max_inflight_requests.is_none() {
            effective.max_inflight_requests = if effective.max_active_turns == 0 {
                0
            } else {
                effective
                    .max_active_turns
                    .saturating_add(effective.max_queued_turns)
            };
        }
        effective.validate()?;
        Ok(Self {
            machine,
            defaults,
            saved,
            environment,
            command_line,
            effective,
        })
    }

    pub fn with_saved(&self, saved: Overrides) -> Result<Self, BudgetError> {
        Self::resolve(self.machine, saved, self.environment, self.command_line)
    }

    pub fn with_command_line(&self, flags: Overrides) -> Result<Self, BudgetError> {
        Self::resolve(self.machine, self.saved, self.environment, flags)
    }
}

impl Limits {
    /// Use capacity, not transient free memory, for stable startup defaults.
    /// Live headroom is checked separately before and during each worker.
    pub(crate) fn automatic(machine: Machine, force: Option<bool>) -> Self {
        let mib = machine.memory_mib().unwrap_or(u64::MAX);
        let small = force.unwrap_or(mib <= 768);
        let compact = small || (force.is_none() && mib <= 2048);
        let cpus = machine.cpus.max(1);
        let parallel = if small {
            1
        } else if compact {
            let by_memory = if mib < 1280 { 2 } else { 4 };
            cpus.min(by_memory)
        } else {
            // Headroom for a per-session CLI and its buffers. Keep request
            // admission bounded on larger hosts too, including single-vCPU VMs.
            let by_memory = usize::try_from(mib / 384).unwrap_or(usize::MAX);
            cpus.saturating_mul(2).min(by_memory).clamp(1, 64)
        };
        let queue = parallel;
        let linux_guard = compact && cfg!(target_os = "linux");
        Self {
            low_memory: small,
            // A container can see dozens of CPUs but only a few hundred MiB.
            // Limit per-thread stacks and allocator caches independently of agy.
            runtime_threads: cpus.min(if small {
                2
            } else if compact {
                4
            } else {
                256
            }),
            // Larger hosts can keep all configured accounts warm. Their turn
            // and intake limits still bound concurrent requests.
            max_workers: if compact { parallel } else { 0 },
            max_active_turns: parallel,
            max_queued_turns: queue,
            queue_timeout_secs: 8,
            max_inflight_requests: parallel + queue,
            // Zero preserves the native Claude pool's separate idle and tool deadlines.
            claude_idle_secs: 0,
            claude_tool_wait_secs: 0,
            claude_slots: 0,
            idle_session_secs: if small {
                90
            } else if compact {
                300
            } else {
                45 * 60
            },
            park_idle_worker: compact,
            process_per_session: !small,
            lazy_workers: compact,
            allocator_eager_commit: !compact,
            // A short reuse window avoids repeatedly faulting the same
            // scratch pages while translating a large request.
            allocator_purge_ms: if small {
                1
            } else if compact {
                2
            } else {
                10
            },
            allocator_collect_interval: if compact {
                1000
            } else {
                default_collect_interval()
            },
            allocator_park_ms: if compact { 2_000 } else { 0 },
            host_sample_ms: if small { 2_000 } else { 1_000 },
            terminal_sessions: if compact { 1 } else { cpus.clamp(2, 4) },
            terminal_scrollback_kib: if compact { 64 } else { 256 },
            terminal_idle_secs: if compact { 120 } else { 300 },
            snapshot_interval_ms: if small {
                500
            } else if compact {
                250
            } else {
                0
            },
            quota_warmup: !compact,
            quota_guard: compact,
            agy_quota_acp: compact,
            agy_usage: !small,
            version_probes: !compact,
            catalog_timeout_secs: 30,
            catalog_backoff_secs: 15,
            worker_stop_secs: 2,
            min_start_mib: if linux_guard {
                if small { 165 } else { 300 }
            } else {
                0
            },
            critical_mib: if linux_guard {
                if small { 32 } else { 64 }
            } else {
                0
            },
            pressure_mib: if linux_guard {
                if small { 56 } else { 96 }
            } else {
                0
            },
            pressure_samples: 2,
            memory_poll_ms: 1000,
            agy_heap_mib: if small {
                96
            } else if compact {
                160
            } else {
                0
            },
            agy_cpus: if small {
                1
            } else if compact {
                cpus.min(2)
            } else {
                0
            },
            max_body_bytes: if small {
                4 * MIB
            } else if compact {
                16 * MIB
            } else {
                DEFAULT_MAX_BODY_BYTES
            },
            max_line_bytes: if small {
                12 * MIB
            } else if compact {
                32 * MIB
            } else {
                DEFAULT_MAX_LINE_BYTES
            },
            channel_capacity: if small {
                32
            } else if compact {
                64
            } else {
                DEFAULT_CHANNEL_CAPACITY
            },
            max_idle_sessions: if compact {
                parallel
            } else {
                DEFAULT_MAX_IDLE_SESSIONS
            },
            max_stored_responses: if small {
                16
            } else if compact {
                64
            } else {
                DEFAULT_MAX_STORED_RESPONSES
            },
            turn_timeout_secs: DEFAULT_TURN_TIMEOUT_SECS,
        }
    }

    fn validate(self) -> Result<(), BudgetError> {
        use BudgetError::Invalid;
        if !(1_000..=60_000).contains(&self.host_sample_ms) {
            return Err(Invalid("host_sample_ms must be 1000..60000"));
        }
        if self.terminal_sessions > 8 {
            return Err(Invalid("terminal_sessions must be 0..8"));
        }
        if !(16..=1024).contains(&self.terminal_scrollback_kib) {
            return Err(Invalid("terminal_scrollback_kib must be 16..1024"));
        }
        if !(30..=3600).contains(&self.terminal_idle_secs) {
            return Err(Invalid("terminal_idle_secs must be 30..3600"));
        }
        if self.snapshot_interval_ms > 5_000 {
            return Err(Invalid("snapshot_interval_ms must be 0..5000"));
        }
        if !matches!(self.allocator_park_ms, 0 | 100..=60_000) {
            return Err(Invalid("allocator_park_ms must be 0 or 100..60000"));
        }
        if self.allocator_purge_ms > 60_000
            || !(1..=1_000_000).contains(&self.allocator_collect_interval)
        {
            return Err(Invalid(
                "allocator_purge_ms must be 0..60000 and allocator_collect_interval 1..1000000",
            ));
        }
        if self.max_line_bytes <= self.max_body_bytes || self.max_body_bytes == 0 {
            return Err(Invalid(
                "max_line_bytes must exceed a positive max_body_bytes",
            ));
        }
        if self.channel_capacity == 0
            || self.max_idle_sessions == 0
            || self.max_stored_responses == 0
        {
            return Err(Invalid(
                "channel_capacity, max_idle_sessions and max_stored_responses must be positive",
            ));
        }
        if !(1..=256).contains(&self.runtime_threads) {
            return Err(Invalid("runtime_threads must be 1..256"));
        }
        if self.claude_tool_wait_secs > 585 {
            return Err(Invalid("claude_tool_wait_secs must be 0..585"));
        }
        if self.claude_idle_secs > 2700 || self.claude_slots > 16 {
            return Err(Invalid(
                "claude_idle_secs must be 0..2700 and claude_slots must be 0..16",
            ));
        }
        if self.max_workers > 1024
            || [
                self.max_active_turns,
                self.max_queued_turns,
                self.max_inflight_requests,
                self.max_idle_sessions,
                self.max_stored_responses,
                self.channel_capacity,
            ]
            .into_iter()
            .any(|v| v > 1_048_576)
        {
            return Err(Invalid(
                "worker count exceeds 1024 or queue capacity exceeds 1048576",
            ));
        }
        if self.max_active_turns == 0 && self.max_queued_turns > 0 {
            return Err(Invalid(
                "max_queued_turns requires a positive max_active_turns",
            ));
        }
        if self.max_queued_turns != 0 && self.queue_timeout_secs == 0 {
            return Err(Invalid(
                "queue_timeout_secs must be positive when queuing is enabled",
            ));
        }
        if self.max_inflight_requests != 0 && self.max_inflight_requests < self.max_active_turns {
            return Err(Invalid(
                "max_inflight_requests cannot be smaller than max_active_turns",
            ));
        }
        if self.pressure_mib > 0 && self.critical_mib > self.pressure_mib {
            return Err(Invalid("critical_mib cannot exceed pressure_mib"));
        }
        if self.pressure_samples == 0 || self.memory_poll_ms == 0 {
            return Err(Invalid(
                "pressure_samples and memory_poll_ms must be positive",
            ));
        }
        if self.catalog_timeout_secs == 0
            || self.turn_timeout_secs == 0
            || self.idle_session_secs == 0
        {
            return Err(Invalid(
                "catalog_timeout_secs, turn_timeout_secs and idle_session_secs must be positive",
            ));
        }
        if [
            self.catalog_timeout_secs,
            self.catalog_backoff_secs,
            self.worker_stop_secs,
            self.turn_timeout_secs,
            self.idle_session_secs,
            self.queue_timeout_secs,
            self.memory_poll_ms / 1000,
        ]
        .into_iter()
        .any(|v| v > 31_536_000)
        {
            return Err(Invalid("a duration exceeds one year"));
        }
        Ok(())
    }
}

/// Active service values and a preview for the next start in that same service
/// context. A caller outside the cgroup must not replace the daemon's inputs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub active: Option<Box<Report>>,
    pub next: Box<Report>,
    pub restart_required: bool,
}

impl Status {
    pub fn new(active: Option<Box<Report>>, next: Report) -> Self {
        Self {
            restart_required: active
                .as_deref()
                .is_some_and(|a| a.effective != next.effective),
            active,
            next: Box::new(next),
        }
    }
}
