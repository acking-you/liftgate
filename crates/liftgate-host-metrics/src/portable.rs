//! Native counters through sysinfo on macOS and Windows. Never refresh processes.
#[cfg(not(target_os = "macos"))]
use sysinfo::{DiskRefreshKind, Disks};
use sysinfo::{Networks, System};

use super::{Observation, SampleError, Traffic};

#[derive(Default)]
pub(super) struct Counters {
    system: Option<System>,
    #[cfg(not(target_os = "macos"))]
    disks: Option<Disks>,
    networks: Option<Networks>,
}

impl Counters {
    pub(super) fn read(&mut self, traffic: &mut Traffic) -> Result<Observation, SampleError> {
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
        super::mac_disk::observe(&mut traffic.disks);
        #[cfg(not(target_os = "macos"))]
        if let Some(disks) = &mut self.disks {
            disks.refresh_specifics(true, DiskRefreshKind::nothing().with_io_usage());
            for disk in disks.iter() {
                let usage = disk.usage();
                let id = disk.id().map(u64::to_ne_bytes);
                let key = id.as_ref().map_or_else(
                    || disk.mount_point().as_os_str().as_encoded_bytes(),
                    <[u8; 8]>::as_slice,
                );
                traffic
                    .disks
                    .observe(key, [usage.total_read_bytes, usage.total_written_bytes]);
            }
        }
        if let Some(networks) = &mut self.networks {
            networks.refresh(true);
            for (name, network) in networks.iter() {
                let key = name.as_encoded_bytes();
                if !matches!(key, b"lo" | b"lo0") && !key.starts_with(b"Loopback Pseudo-Interface")
                {
                    traffic
                        .networks
                        .observe(key, [network.total_received(), network.total_transmitted()]);
                }
            }
        }
        Ok(Observation {
            uptime: System::uptime().ok(),
            cpus: system.cpus().len(),
            cpu: Some(system.global_cpu_usage()),
            memory: system.total_memory(),
            available: system.available_memory(),
            swap: system.total_swap(),
            swap_free: system.free_swap(),
        })
    }
}
