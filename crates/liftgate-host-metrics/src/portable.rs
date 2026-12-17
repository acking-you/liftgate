//! Native counters through sysinfo on macOS and Windows. Never refresh processes.
#[cfg(not(target_os = "macos"))]
use sysinfo::{DiskRefreshKind, Disks};
use sysinfo::{Networks, System};

use super::{Observation, SampleError, add};

#[derive(Default)]
pub(super) struct Counters {
    system: Option<System>,
    #[cfg(not(target_os = "macos"))]
    disks: Option<Disks>,
    networks: Option<Networks>,
}

impl Counters {
    pub(super) fn read(&mut self) -> Result<Observation, SampleError> {
        if self.system.is_none() {
            self.system = System::new().ok();
            #[cfg(not(target_os = "macos"))]
            {
                self.disks = Disks::new().ok();
            }
            self.networks = Networks::new().ok();
        }
        let system = self.system.as_mut().ok_or(SampleError::Unavailable)?;
        system.refresh_memory();
        system.refresh_cpu_usage();
        if system.total_memory() == 0 {
            return Err(SampleError::Unavailable);
        }
        #[cfg(target_os = "macos")]
        let disk = super::mac_disk::totals();
        #[cfg(not(target_os = "macos"))]
        let disk = self.disks.as_mut().and_then(|disks| {
            disks.refresh_specifics(true, DiskRefreshKind::nothing().with_io_usage());
            disks
                .iter()
                .map(|d| {
                    let io = d.usage();
                    (io.total_read_bytes, io.total_written_bytes)
                })
                .reduce(add)
        });
        let network = self.networks.as_mut().and_then(|networks| {
            networks.refresh(true);
            networks
                .iter()
                .filter(|(name, _)| {
                    let name = name.to_string_lossy();
                    !matches!(name.as_ref(), "lo" | "lo0")
                        && !name.starts_with("Loopback Pseudo-Interface")
                })
                .map(|(_, n)| (n.total_received(), n.total_transmitted()))
                .reduce(add)
        });
        Ok(Observation {
            uptime: System::uptime().ok(),
            cpus: system.cpus().len(),
            cpu: Some(system.global_cpu_usage()),
            memory: system.total_memory(),
            available: system.available_memory(),
            swap: system.total_swap(),
            swap_free: system.free_swap(),
            disk,
            network,
        })
    }
}
