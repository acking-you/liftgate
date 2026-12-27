//! Shared process entry for both CLI names. Libraries and provider processes
//! keep their own allocator.

#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: better_mimalloc_rs::MiMalloc = better_mimalloc_rs::MiMalloc;

pub(super) fn run() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    if let Some(code) = liftgate_process_group::macos::entry() {
        return code;
    }
    if let Some(code) = liftgate_claude_tui::run_hook_helper() {
        return code;
    }
    liftgate_tui::entry(|builder| {
        #[cfg(not(feature = "mimalloc"))]
        let _ = builder;
        #[cfg(feature = "mimalloc")]
        {
            let limits = liftgate_resource_budget::limits();
            configure_allocator(limits);
            if limits.allocator_park_ms != 0 {
                let interval =
                    std::time::Duration::from_millis(u64::from(limits.allocator_park_ms));
                builder.on_thread_park(move || release_unused_pages(interval));
            }
        }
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

/// Keep the first park cheap. Subsequent parks collect on the same worker
/// at most once per interval, without a timer task or a shared lock.
#[cfg(feature = "mimalloc")]
fn release_unused_pages(interval: std::time::Duration) {
    use std::{cell::Cell, time::Instant};
    thread_local! {
        static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    LAST.with(|last| {
        let now = Instant::now();
        if let Some(prior) = last.get() {
            if now.duration_since(prior) < interval {
                return;
            }
            // SAFETY: mi_collect always selects the calling thread's default
            // heap. No heap pointer is shared, moved or kept across callbacks.
            unsafe { better_mimalloc_sys::mi_collect(true) };
        }
        last.set(Some(now));
    });
}
