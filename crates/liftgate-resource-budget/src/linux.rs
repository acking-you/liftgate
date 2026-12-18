//! A systemd slice or container can have a much lower limit than the host.
//! Remember the limiting scopes, not the instantaneous amount of free RAM.
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

const MIB: u64 = 1024 * 1024;

struct Scope {
    dir: PathBuf,
    limit: u64,
}

const ROOT: &str = "/sys/fs/cgroup";

static CGROUP: LazyLock<PathBuf> = LazyLock::new(|| {
    let mut dir = PathBuf::from(ROOT);
    if let Ok(membership) = fs::read_to_string("/proc/self/cgroup")
        && let Some(path) = membership.lines().find_map(|l| l.strip_prefix("0::/"))
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        dir.push(path);
    }
    dir
});

pub(super) fn task_limit_hits() -> Option<u64> {
    fs::read_to_string(CGROUP.join("pids.events"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("max ")?.trim().parse().ok())
}

static SCOPES: LazyLock<Vec<Scope>> = LazyLock::new(|| {
    CGROUP
        .ancestors()
        .take_while(|p| p.starts_with(ROOT))
        .filter_map(|dir| {
            let limit = fs::read_to_string(dir.join("memory.max"))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()?;
            Some(Scope {
                dir: dir.to_path_buf(),
                limit,
            })
        })
        .collect()
});

fn meminfo(name: &str) -> Option<u64> {
    fs::read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find_map(|line| {
            let kib = line
                .strip_prefix(name)?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()?;
            kib.checked_mul(1024)
        })
}

pub(super) fn total_mib() -> Option<u64> {
    meminfo("MemTotal:").map(|n| n / MIB)
}

pub(super) fn limit_mib() -> Option<u64> {
    SCOPES.iter().map(|scope| scope.limit / MIB).min()
}

impl Scope {
    fn available(&self) -> Option<u64> {
        // memory.current includes the executable and its reclaimable page
        // cache. Counting those pages as pinned repeatedly kills a healthy
        // worker after a cold start. Shared memory is not reclaimable file IO.
        let stats = fs::read_to_string(self.dir.join("memory.stat")).ok()?;
        let mut used = 0_u64;
        let mut has_anon = false;
        for row in stats.lines() {
            let Some((key, value)) = row.split_once(' ') else {
                continue;
            };
            if matches!(
                key,
                "anon" | "kernel" | "shmem" | "file_dirty" | "file_writeback"
            ) {
                has_anon |= key == "anon";
                used = used.saturating_add(value.parse::<u64>().ok()?);
            }
        }
        has_anon.then(|| self.limit.saturating_sub(used))
    }
}

pub(super) fn available_mib() -> Option<u64> {
    meminfo("MemAvailable:")
        .into_iter()
        .chain(SCOPES.iter().filter_map(Scope::available))
        .min()
        .map(|bytes| bytes / MIB)
}

/// Linux abstract sockets are released on process exit, work with PrivateTmp
/// and need no lockfile or extra service. No messages are read or sent.
pub(super) fn worker_lock(slots: usize) -> std::io::Result<std::os::unix::net::UnixDatagram> {
    use std::os::{
        linux::net::SocketAddrExt as _,
        unix::{
            fs::MetadataExt as _,
            net::{SocketAddr, UnixDatagram},
        },
    };
    let uid = fs::metadata("/proc/self")?.uid();
    for index in 0..slots {
        let mut name = format!("liftgate.agy.low-memory.{uid}");
        if index != 0 {
            use std::fmt::Write as _;
            let _ = write!(name, ".{index}");
        }
        match UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?) {
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            result => return result,
        }
    }
    Err(std::io::ErrorKind::AddrInUse.into())
}
