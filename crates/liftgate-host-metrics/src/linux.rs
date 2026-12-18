//! Read aggregate counters directly. No task walk, external process, or background monitor.
use std::{fs::File, io::Read as _, path::Path};

use super::{Observation, SampleError, Traffic};

#[derive(Default)]
pub(super) struct Counters {
    scratch: String,
    cpu_ticks: Option<(u64, u64)>,
}

impl Counters {
    pub(super) fn read(&mut self, traffic: &mut Traffic) -> Result<Observation, SampleError> {
        let mem = self
            .read_proc("/proc/meminfo")
            .ok_or(SampleError::Unavailable)?;
        let bytes = |key: &str| {
            mem.lines()
                .find_map(|line| {
                    line.strip_prefix(key)?
                        .split_ascii_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()?
                        .checked_mul(1024)
                })
                .ok_or(SampleError::Unavailable)
        };
        let memory = bytes("MemTotal:")?;
        let available = bytes("MemAvailable:")?;
        let swap = bytes("SwapTotal:")?;
        let swap_free = bytes("SwapFree:")?;
        let stat = self
            .read_proc("/proc/stat")
            .ok_or(SampleError::Unavailable)?;
        let cpus = stat
            .lines()
            .take_while(|line| line.starts_with("cpu"))
            .count()
            .saturating_sub(1);
        let ticks = stat.lines().next().and_then(cpu_ticks);
        let cpu = ticks
            .zip(self.cpu_ticks)
            .and_then(|((total, idle), (prior, waiting))| {
                let delta = total.checked_sub(prior)?;
                let busy = delta.checked_sub(idle.checked_sub(waiting)?)?;
                (delta > 0).then(|| 100.0 * busy as f32 / delta as f32)
            });
        self.cpu_ticks = ticks;
        let uptime = self
            .read_proc("/proc/uptime")
            .and_then(|v| v.split_once('.')?.0.parse().ok());
        if let Some(stats) = self.read_proc("/proc/diskstats") {
            for (disk, bytes) in stats.lines().filter_map(disk_bytes) {
                traffic.disks.observe(disk.as_bytes(), bytes);
            }
        }
        if let Some(stats) = self.read_proc("/proc/net/dev") {
            for (interface, bytes) in stats.lines().filter_map(network_bytes) {
                traffic.networks.observe(interface.as_bytes(), bytes);
            }
        }
        Ok(Observation {
            uptime,
            cpus,
            cpu,
            memory,
            available,
            swap,
            swap_free,
        })
    }

    fn read_proc(&mut self, path: &str) -> Option<&str> {
        const LIMIT: u64 = 512 * 1024;
        self.scratch.clear();
        let mut file = File::open(path).ok()?.take(LIMIT + 1);
        file.read_to_string(&mut self.scratch).ok()?;
        (file.limit() != 0).then_some(&self.scratch)
    }
}

fn cpu_ticks(line: &str) -> Option<(u64, u64)> {
    // user and nice already include guest and guest_nice. Count iowait as idle.
    let mut fields = line.strip_prefix("cpu ")?.split_ascii_whitespace();
    let mut total = 0_u64;
    let mut idle = 0_u64;
    for i in 0..8 {
        let value = fields.next()?.parse().ok()?;
        total = total.checked_add(value)?;
        if i == 3 || i == 4 {
            idle = idle.checked_add(value)?;
        }
    }
    Some((total, idle))
}

fn disk_bytes(line: &str) -> Option<(&str, [u64; 2])> {
    let mut fields = line.split_ascii_whitespace();
    let device = fields.nth(2)?;
    // Partitions and stacked devices (dm, md, loop) would double count the same IO.
    if !Path::new("/sys/block").join(device).join("device").exists() {
        return None;
    }
    // Linux diskstats counts 512-byte sectors even on 4K devices.
    let read = fields.nth(2)?.parse::<u64>().ok()?.checked_mul(512)?;
    let write = fields.nth(3)?.parse::<u64>().ok()?.checked_mul(512)?;
    Some((device, [read, write]))
}

fn network_bytes(line: &str) -> Option<(&str, [u64; 2])> {
    let (name, counters) = line.rsplit_once(':')?;
    let name = name.trim();
    if name == "lo" || name.is_empty() {
        return None;
    }
    let mut fields = counters.split_ascii_whitespace();
    Some((
        name,
        [fields.next()?.parse().ok()?, fields.nth(7)?.parse().ok()?],
    ))
}
