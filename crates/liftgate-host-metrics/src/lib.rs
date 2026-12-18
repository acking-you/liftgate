//! One lazy, bounded host sampler shared by dashboard and agent requests.
#![cfg_attr(not(target_os = "macos"), forbid(unsafe_code))]

#[cfg(target_os = "macos")]
mod mac_disk;

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(not(target_os = "linux"))]
#[path = "portable.rs"]
mod platform;

#[derive(Debug, thiserror::Error)]
pub enum SampleError {
    #[error("host counters unavailable")]
    Unavailable,
    #[error("host sampling task stopped")]
    Stopped(#[from] tokio::task::JoinError),
}

/// The host visible to the gateway. Missing rates have no valid pair of observations.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Sample {
    pub timestamp_ms: u64,
    pub interval_ms: u64,
    pub uptime_secs: Option<u64>,
    pub logical_cpus: usize,
    pub cpu_percent: Option<f32>,
    pub memory_total_bytes: u64,
    pub memory_available_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub disk_read_bps: Option<u64>,
    pub disk_write_bps: Option<u64>,
    pub network_rx_bps: Option<u64>,
    pub network_tx_bps: Option<u64>,
}

struct Device {
    totals: [u64; 2],
    seen: bool,
}

/// Subtract before summing. Hot-plug, removal and counter reset must not
/// contribute any historical traffic or mask another device's activity.
#[derive(Default)]
struct Devices {
    previous: HashMap<Box<[u8]>, Device>,
    delta: [Option<u64>; 2],
}

impl Devices {
    fn observe(&mut self, key: &[u8], totals: [u64; 2]) {
        let current = Device { totals, seen: true };
        let Some(device) = self.previous.get_mut(key) else {
            self.previous.insert(key.into(), current);
            return;
        };
        if device.seen {
            return;
        }
        for ((sum, prior), total) in self.delta.iter_mut().zip(device.totals).zip(totals) {
            if let Some(increase) = total.checked_sub(prior) {
                *sum = Some(sum.unwrap_or(0).saturating_add(increase));
            }
        }
        *device = current;
    }

    fn finish(&mut self, elapsed: Option<Duration>) -> [Option<u64>; 2] {
        self.previous
            .retain(|_, device| std::mem::take(&mut device.seen));
        std::mem::take(&mut self.delta).map(|delta| {
            let scaled = u128::from(delta?) * 1_000_000_000;
            u64::try_from(scaled.checked_div(elapsed?.as_nanos())?).ok()
        })
    }
}

#[derive(Default)]
struct Traffic {
    disks: Devices,
    networks: Devices,
}

struct Observation {
    uptime: Option<u64>,
    cpus: usize,
    cpu: Option<f32>,
    memory: u64,
    available: u64,
    swap: u64,
    swap_free: u64,
}

#[derive(Default)]
struct Cache {
    counters: platform::Counters,
    traffic: Traffic,
    last: Option<(Instant, Sample)>,
}

#[derive(Clone)]
pub struct HostMetrics {
    interval: Duration,
    cache: Arc<Mutex<Cache>>,
}

impl HostMetrics {
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            interval: interval.clamp(Duration::from_secs(1), Duration::from_secs(60)),
            cache: Arc::default(),
        }
    }

    /// No timer runs between requests. Move the owned lock into the blocking task so a
    /// cancelled request cannot start a second sample while the first is still running.
    pub async fn sample(&self) -> Result<Sample, SampleError> {
        let mut cache = Arc::clone(&self.cache).lock_owned().await;
        let interval = self.interval;
        if let Some((when, value)) = &cache.last
            && when.elapsed() < interval
        {
            return Ok(*value);
        }
        tokio::task::spawn_blocking(move || {
            let Cache {
                counters,
                traffic,
                last,
            } = &mut *cache;
            let current = counters.read(traffic)?;
            let now = Instant::now();
            // A newly opened tab shouldn't show an average since yesterday's visit.
            let elapsed = last
                .as_ref()
                .map(|(at, _)| now.duration_since(*at))
                .filter(|d| *d <= interval * 4);
            let [disk_read_bps, disk_write_bps] = traffic.disks.finish(elapsed);
            let [network_rx_bps, network_tx_bps] = traffic.networks.finish(elapsed);
            let value = Sample {
                timestamp_ms: millis(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default(),
                ),
                interval_ms: millis(interval),
                uptime_secs: current.uptime,
                logical_cpus: current.cpus,
                cpu_percent: elapsed
                    .and(current.cpu)
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0., 100.)),
                memory_total_bytes: current.memory,
                memory_available_bytes: current.available.min(current.memory),
                swap_total_bytes: current.swap,
                swap_used_bytes: current.swap.saturating_sub(current.swap_free),
                disk_read_bps,
                disk_write_bps,
                network_rx_bps,
                network_tx_bps,
            };
            *last = Some((now, value));
            Ok(value)
        })
        .await?
    }
}

fn millis(value: Duration) -> u64 {
    u64::try_from(value.as_millis()).unwrap_or(u64::MAX)
}
