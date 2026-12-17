//! Shared process entry for both CLI names. Libraries and provider processes
//! keep their own allocator.

#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: better_mimalloc_rs::MiMalloc = better_mimalloc_rs::MiMalloc;

pub fn run() -> std::process::ExitCode {
    liftgate_tui::entry(|| {
        #[cfg(feature = "mimalloc")]
        configure_allocator(liftgate_resource_budget::limits());
    })
}

/// The C library's process options must be set before spawning runtime
/// threads. Nothing is checked or locked on the allocation fast path.
#[cfg(feature = "mimalloc")]
fn configure_allocator(limits: &liftgate_resource_budget::Limits) {
    use better_mimalloc_rs::{MiMalloc, MiMallocConfig};

    let eager = limits.allocator_eager_commit;
    MiMalloc::init_with(&MiMallocConfig {
        eager_commit: Some(eager),
        arena_eager_commit: Some(if eager { 2 } else { 0 }),
        purge_decommits: Some(true),
        purge_delay: Some(i64::from(limits.allocator_purge_ms)),
        arena_purge_mult: Some(if eager { 10 } else { 1 }),
        purge_extend_delay: Some(i64::from(limits.allocator_purge_ms > 0)),
        generic_collect: Some(i64::from(limits.allocator_collect_interval)),
        ..MiMallocConfig::default()
    });
}
