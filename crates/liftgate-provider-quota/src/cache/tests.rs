use std::sync::atomic::{AtomicBool, AtomicUsize};

use super::*;

fn snapshot(n: usize) -> QuotaSnapshot {
    QuotaSnapshot {
        plan: Some(n.to_string()),
        ..QuotaSnapshot::default()
    }
}

/// A deadline no test reaches.
fn far() -> Instant {
    Instant::now() + Duration::from_secs(3600)
}

fn plan(reading: &QuotaReading) -> Option<&str> {
    reading
        .outcome
        .as_ref()
        .ok()
        .and_then(|s| s.plan.as_deref())
}

/// A fetch that counts its calls, optionally taking `delay` to answer.
fn counting(
    calls: &Arc<AtomicUsize>,
    delay: Duration,
) -> impl FnOnce() -> std::pin::Pin<Box<dyn Future<Output = Result<QuotaSnapshot, QuotaError>> + Send>>
+ use<> {
    let calls = Arc::clone(calls);
    move || {
        Box::pin(async move {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::time::sleep(delay).await;
            Ok(snapshot(n))
        })
    }
}

#[tokio::test(start_paused = true)]
async fn ttl_force_fingerprint_and_error_ttls() {
    let cache = QuotaCache::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let fetch = || counting(&calls, Duration::ZERO);

    assert!(
        !cache
            .read_with("agy", 1, false, far(), fetch())
            .await
            .cached
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    let second = cache.read_with("agy", 1, false, far(), fetch()).await;
    assert!(second.cached);
    assert_eq!(plan(&second), Some("1"));

    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(
        plan(&cache.read_with("agy", 1, true, far(), fetch()).await),
        Some("2")
    );
    // Forced refreshes are throttled to one read per `min_refresh`.
    tokio::time::advance(Duration::from_secs(1)).await;
    let throttled = cache.read_with("agy", 1, true, far(), fetch()).await;
    assert!(throttled.cached);
    assert_eq!(plan(&throttled), Some("2"));
    // A reconfigured provider (new fingerprint) is read again right away.
    assert_eq!(
        plan(&cache.read_with("agy", 2, false, far(), fetch()).await),
        Some("3")
    );
    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(
        plan(&cache.read_with("agy", 2, false, far(), fetch()).await),
        Some("4")
    );

    // Transient failures expire after `error_ttl`.
    let timeout = || async {
        Err(QuotaError::Timeout {
            after: Duration::from_secs(1),
        })
    };
    assert!(
        cache
            .read_with("codex", 1, false, far(), timeout)
            .await
            .outcome
            .is_err()
    );
    tokio::time::advance(Duration::from_secs(10)).await;
    assert!(
        cache
            .read_with("codex", 1, false, far(), fetch())
            .await
            .cached
    );
    tokio::time::advance(Duration::from_secs(6)).await;
    assert!(
        cache
            .read_with("codex", 1, false, far(), fetch())
            .await
            .outcome
            .is_ok()
    );

    // Lasting failures keep the full TTL.
    let signed_out = || async { Err(QuotaError::SignedOut) };
    assert!(
        cache
            .read_with("grok", 1, false, far(), signed_out)
            .await
            .outcome
            .is_err()
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    assert!(
        cache
            .read_with("grok", 1, false, far(), fetch())
            .await
            .outcome
            .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn concurrent_forced_reads_share_one_fetch() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let cache = Arc::clone(&cache);
        let fetch = counting(&calls, Duration::from_secs(1));
        readers.spawn(async move { cache.read_with("grok", 7, true, far(), fetch).await });
    }
    while let Some(done) = readers.join_next().await {
        assert!(done.unwrap().outcome.is_ok());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_caller_neither_kills_nor_repeats_the_read() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let first = {
        let (cache, fetch) = (
            Arc::clone(&cache),
            counting(&calls, Duration::from_secs(10)),
        );
        tokio::spawn(async move { cache.read_with("agy", 1, true, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    first.abort();
    assert!(first.await.is_err_and(|e| e.is_cancelled()));

    // A forced read right after joins the running read instead of spawning another CLI.
    let joined = cache
        .read_with("agy", 1, true, far(), counting(&calls, Duration::ZERO))
        .await;
    assert_eq!(plan(&joined), Some("1"));
    assert!(!joined.cached);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Its answer is cached for the next caller too.
    let next = cache
        .read_with("agy", 1, false, far(), counting(&calls, Duration::ZERO))
        .await;
    assert!(next.cached);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Sets its flag when dropped, i.e. when the read holding it is cancelled.
struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(start_paused = true)]
async fn dropping_the_cache_stops_running_reads() {
    let cache = QuotaCache::default();
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = DropFlag(Arc::clone(&dropped));
    let reader = cache.read_with("agy", 1, false, far(), move || async move {
        let _flag = flag;
        std::future::pending::<Result<QuotaSnapshot, QuotaError>>().await
    });
    // Start the read, then give up on it and drop the cache.
    assert!(
        tokio::time::timeout(Duration::from_secs(1), reader)
            .await
            .is_err()
    );
    let reads = cache.reads.clone();
    drop(cache);
    reads.close();
    reads.wait().await;
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn retain_drops_removed_providers() {
    let cache = QuotaCache::default();
    for id in ["a", "b"] {
        lock(&cache.slots).insert(id.to_owned(), Slot::default());
    }
    cache.retain(|k| k == "a");
    assert_eq!(lock(&cache.slots).len(), 1);
}

/// Counts reads running at once and remembers the most ever seen.
#[derive(Default)]
struct Concurrency {
    now: AtomicUsize,
    max: AtomicUsize,
}

/// A running read; leaving (finished or dropped) counts it out.
struct Running(Arc<Concurrency>);

impl Running {
    fn enter(seen: &Arc<Concurrency>) -> Self {
        let now = seen.now.fetch_add(1, Ordering::SeqCst) + 1;
        seen.max.fetch_max(now, Ordering::SeqCst);
        Self(Arc::clone(seen))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.now.fetch_sub(1, Ordering::SeqCst);
    }
}

type BoxedFetch = std::pin::Pin<Box<dyn Future<Output = Result<QuotaSnapshot, QuotaError>> + Send>>;

/// A read that answers `snapshot(n)` after `delay`, counted in `seen` while it runs.
fn tracked(
    seen: &Arc<Concurrency>,
    n: usize,
    delay: Duration,
) -> impl FnOnce() -> BoxedFetch + use<> {
    let seen = Arc::clone(seen);
    move || {
        Box::pin(async move {
            let _running = Running::enter(&seen);
            tokio::time::sleep(delay).await;
            Ok(snapshot(n))
        })
    }
}

#[tokio::test(start_paused = true)]
async fn changed_profiles_queue_behind_the_running_read_and_keep_their_own_answers() {
    let cache = Arc::new(QuotaCache::default());
    let seen = Arc::new(Concurrency::default());
    let mut callers = Vec::new();
    // Three versions of one provider's profile, each asked while the previous one runs.
    for (n, fingerprint) in [(1, 10), (2, 20), (3, 30)] {
        let (cache, fetch) = (
            Arc::clone(&cache),
            tracked(&seen, n, Duration::from_secs(5)),
        );
        callers.push(tokio::spawn(async move {
            cache
                .read_with("codex", fingerprint, false, far(), fetch)
                .await
        }));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    for (n, caller) in callers.into_iter().enumerate() {
        let expected = (n + 1).to_string();
        assert_eq!(plan(&caller.await.unwrap()), Some(expected.as_str()));
    }
    assert_eq!(seen.max.load(Ordering::SeqCst), 1, "two CLIs ran at once");
}

#[tokio::test(start_paused = true)]
async fn a_provider_removed_and_added_back_still_runs_one_cli() {
    let cache = Arc::new(QuotaCache::default());
    let seen = Arc::new(Concurrency::default());
    let first = {
        let (cache, fetch) = (
            Arc::clone(&cache),
            tracked(&seen, 1, Duration::from_secs(5)),
        );
        tokio::spawn(async move { cache.read_with("grok", 1, false, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    cache.retain(|_| false);
    let second = cache
        .read_with("grok", 2, false, far(), tracked(&seen, 2, Duration::ZERO))
        .await;
    assert_eq!(plan(&second), Some("2"));
    assert_eq!(plan(&first.await.unwrap()), Some("1"));
    assert_eq!(seen.max.load(Ordering::SeqCst), 1, "two CLIs ran at once");
    // Once nothing runs, the removed provider's slot goes.
    cache.retain(|_| false);
    assert!(lock(&cache.slots).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_passing_failure_keeps_the_last_good_answer_of_the_same_probe() {
    let cache = QuotaCache::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let timeout = || async {
        Err(QuotaError::Timeout {
            after: Duration::from_secs(30),
        })
    };
    let good = cache
        .read_with("agy", 1, false, far(), counting(&calls, Duration::ZERO))
        .await;
    tokio::time::advance(Duration::from_secs(61)).await;

    let failed = cache.read_with("agy", 1, false, far(), timeout).await;
    let Err(failed) = failed.outcome else {
        panic!("the read timed out");
    };
    let last_good = failed.last_good.expect("the good answer is kept");
    assert_eq!(last_good.snapshot.plan.as_deref(), Some("1"));
    assert_eq!(last_good.fetched_at_unix_ms, good.fetched_at_unix_ms);

    // Another passing failure still carries it; a lasting one drops it.
    tokio::time::advance(Duration::from_secs(16)).await;
    let again = cache.read_with("agy", 1, false, far(), timeout).await;
    assert!(again.outcome.is_err_and(|f| f.last_good.is_some()));
    tokio::time::advance(Duration::from_secs(16)).await;
    let signed_out = cache
        .read_with("agy", 1, false, far(), || async {
            Err(QuotaError::SignedOut)
        })
        .await;
    assert!(signed_out.outcome.is_err_and(|f| f.last_good.is_none()));
    // It replaced the good answer, so no later hiccup brings that back.
    tokio::time::advance(Duration::from_secs(61)).await;
    let after = cache.read_with("agy", 1, false, far(), timeout).await;
    assert!(after.outcome.is_err_and(|f| f.last_good.is_none()));

    // Another probe (a changed profile) never inherits it.
    cache
        .read_with("codex", 1, false, far(), counting(&calls, Duration::ZERO))
        .await;
    let other = cache.read_with("codex", 2, false, far(), timeout).await;
    assert!(other.outcome.is_err_and(|f| f.last_good.is_none()));
}

#[tokio::test(start_paused = true)]
async fn a_read_queued_past_its_deadline_times_out_without_starting() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let first = {
        let (cache, fetch) = (
            Arc::clone(&cache),
            counting(&calls, Duration::from_secs(20)),
        );
        tokio::spawn(async move { cache.read_with("grok", 1, false, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    // A changed profile queues behind the running read; its deadline counts the wait.
    let deadline = Instant::now() + Duration::from_secs(5);
    let queued = cache
        .read_with("grok", 2, false, deadline, counting(&calls, Duration::ZERO))
        .await;
    let Err(failed) = queued.outcome else {
        panic!("the queued read answered");
    };
    assert_eq!(failed.failure.kind, QuotaFailureKind::Timeout);
    assert_eq!(Instant::now(), deadline, "it gave up at its deadline");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "its CLI never started");
    assert!(first.await.unwrap().outcome.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_profile_changed_back_joins_its_running_read() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let ask = |fingerprint| {
        let (cache, fetch) = (Arc::clone(&cache), counting(&calls, Duration::from_secs(5)));
        tokio::spawn(async move {
            cache
                .read_with("codex", fingerprint, false, far(), fetch)
                .await
        })
    };
    // A, then B while A runs, then A again while B waits for A.
    let a = ask(1);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let b = ask(2);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let a_again = ask(1);
    let (a, b, a_again) = (a.await.unwrap(), b.await.unwrap(), a_again.await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 2, "A was read twice");
    assert_eq!(plan(&a), Some("1"));
    assert_eq!(plan(&a_again), Some("1"));
    assert_eq!(plan(&b), Some("2"));
    // Its answer is cached.
    let cached = cache
        .read_with("codex", 1, false, far(), counting(&calls, Duration::ZERO))
        .await;
    assert!(cached.cached);
    assert_eq!(plan(&cached), Some("1"));
}

#[tokio::test(start_paused = true)]
async fn a_failure_after_the_cli_named_its_login_keeps_no_answer() {
    let cache = QuotaCache::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let timed_out = |login: LoginSeen| {
        move || async move {
            Fetched::from_cli(
                Err(QuotaError::Timeout {
                    after: Duration::from_secs(30),
                }),
                login,
            )
        }
    };
    cache
        .read_with("codex", 1, false, far(), counting(&calls, Duration::ZERO))
        .await;
    // A hiccup before the CLI said anything about its login keeps the last good answer...
    tokio::time::advance(Duration::from_secs(61)).await;
    let early = cache
        .read_with("codex", 1, false, far(), timed_out(LoginSeen::Unseen))
        .await;
    assert!(early.outcome.is_err_and(|f| f.last_good.is_some()));
    // ...but once it named a login it cannot pin to that answer (another workspace, say),
    // nothing earlier stands in, now or after.
    for login in [LoginSeen::Unconfirmed, LoginSeen::Unseen] {
        tokio::time::advance(Duration::from_secs(16)).await;
        let failed = cache
            .read_with("codex", 1, false, far(), timed_out(login))
            .await;
        assert!(failed.outcome.is_err_and(|f| f.last_good.is_none()));
    }
}

#[tokio::test(start_paused = true)]
async fn a_permit_freed_at_the_deadline_starts_nothing() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let first = {
        let (cache, fetch) = (Arc::clone(&cache), counting(&calls, Duration::from_secs(5)));
        tokio::spawn(async move { cache.read_with("grok", 1, false, far(), fetch).await })
    };
    tokio::task::yield_now().await;
    // The running read ends exactly at the queued one's deadline: permit and deadline are
    // ready together, and the queued read still must not start its CLI.
    let deadline = Instant::now() + Duration::from_secs(5);
    let queued = cache
        .read_with("grok", 2, false, deadline, counting(&calls, Duration::ZERO))
        .await;
    assert!(
        queued
            .outcome
            .is_err_and(|f| f.failure.kind == QuotaFailureKind::Timeout)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "its CLI started");
    assert!(first.await.unwrap().outcome.is_ok());
}

#[tokio::test(start_paused = true)]
async fn forced_reads_count_age_from_the_read_start() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    // A slow read: started at 0 s, answered at 3 s, dated when it started.
    let slow = cache
        .read_with(
            "codex",
            1,
            false,
            far(),
            counting(&calls, Duration::from_secs(3)),
        )
        .await;
    assert!(unix_now_ms() - slow.fetched_at_unix_ms >= 3000);
    // 4 s after it answered but 7 s after it started, a forced read reads again.
    tokio::time::advance(Duration::from_secs(4)).await;
    let forced = cache
        .read_with("codex", 1, true, far(), counting(&calls, Duration::ZERO))
        .await;
    assert_eq!(plan(&forced), Some("2"));

    // Nor does a forced read join a read that started before its throttle window: it
    // queues its own behind it.
    tokio::time::advance(Duration::from_secs(61)).await;
    let running = {
        let (cache, fetch) = (
            Arc::clone(&cache),
            counting(&calls, Duration::from_secs(10)),
        );
        tokio::spawn(async move { cache.read_with("codex", 1, false, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(6)).await;
    let fresh = cache
        .read_with("codex", 1, true, far(), counting(&calls, Duration::ZERO))
        .await;
    assert_eq!(plan(&running.await.unwrap()), Some("3"));
    assert_eq!(plan(&fresh), Some("4"));
}

#[tokio::test(start_paused = true)]
async fn a_provider_removed_and_added_back_shares_nothing_but_the_permit() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Concurrency::default());
    let first = {
        let (cache, fetch) = (
            Arc::clone(&cache),
            tracked(&seen, 1, Duration::from_secs(5)),
        );
        tokio::spawn(async move { cache.read_with("grok", 1, false, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    cache.retain(|_| false);
    // Same id, same probe: still a read of its own, queued behind the removed one's CLI.
    let again = cache
        .read_with("grok", 1, false, far(), tracked(&seen, 2, Duration::ZERO))
        .await;
    assert_eq!(plan(&again), Some("2"));
    assert_eq!(plan(&first.await.unwrap()), Some("1"));
    assert_eq!(seen.max.load(Ordering::SeqCst), 1, "two CLIs ran at once");
    // The removed provider's late answer was not stored for the new one.
    let cached = cache
        .read_with("grok", 1, false, far(), counting(&calls, Duration::ZERO))
        .await;
    assert!(cached.cached);
    assert_eq!(plan(&cached), Some("2"));
}

/// A fetch answering plan `n` after `delay`.
fn answer(
    n: usize,
    delay: Duration,
) -> impl FnOnce() -> std::pin::Pin<Box<dyn Future<Output = Result<QuotaSnapshot, QuotaError>> + Send>>
+ use<> {
    move || {
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(snapshot(n))
        })
    }
}

#[tokio::test(start_paused = true)]
async fn a_joiner_gives_up_at_its_own_deadline() {
    let cache = Arc::new(QuotaCache::default());
    let first = {
        let cache = Arc::clone(&cache);
        let fetch = answer(1, Duration::from_secs(10));
        tokio::spawn(async move { cache.read_with("grok", 1, false, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    let soon = Instant::now() + Duration::from_secs(2);
    let joined = cache
        .read_with("grok", 1, false, soon, answer(9, Duration::ZERO))
        .await;
    assert!(Instant::now() <= soon + ANSWER_GRACE);
    assert!(
        joined
            .outcome
            .is_err_and(|f| f.failure.kind == QuotaFailureKind::Timeout)
    );
    // The read went on for its own caller and stored its answer.
    assert_eq!(plan(&first.await.unwrap()), Some("1"));
    let cached = cache
        .read_with("grok", 1, false, far(), answer(9, Duration::ZERO))
        .await;
    assert!(cached.cached);
    assert_eq!(plan(&cached), Some("1"));
}

#[tokio::test(start_paused = true)]
async fn a_removed_providers_late_answer_is_never_stored() {
    let cache = Arc::new(QuotaCache::default());
    let first = {
        let cache = Arc::clone(&cache);
        let fetch = answer(1, Duration::from_secs(5));
        tokio::spawn(async move { cache.read_with("grok", 1, false, far(), fetch).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    cache.retain(|_| false);
    // Added back with the same probe: its read times out queued behind the removed CLI.
    let soon = Instant::now() + Duration::from_secs(1);
    let again = cache
        .read_with("grok", 1, false, soon, answer(9, Duration::ZERO))
        .await;
    assert!(again.outcome.is_err());
    assert_eq!(plan(&first.await.unwrap()), Some("1"));
    let next = cache
        .read_with("grok", 1, false, far(), answer(9, Duration::ZERO))
        .await;
    assert_ne!(
        plan(&next),
        Some("1"),
        "the removed provider's answer was stored"
    );
}

#[tokio::test(start_paused = true)]
async fn a_caller_gives_up_at_its_deadline_even_if_its_read_is_stuck() {
    let cache = QuotaCache::default();
    let deadline = Instant::now() + Duration::from_secs(30);
    // A read that ignores its deadline (say, a launch blocked on a hung file system).
    let stuck = cache
        .read_with(
            "codex",
            1,
            false,
            deadline,
            answer(1, Duration::from_secs(3600)),
        )
        .await;
    assert!(Instant::now() <= deadline + ANSWER_GRACE);
    assert!(
        stuck
            .outcome
            .is_err_and(|f| f.failure.kind == QuotaFailureKind::Timeout)
    );
}

#[tokio::test(start_paused = true)]
async fn each_probe_keeps_its_own_newest_answer() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let ask = |fingerprint, force, delay| {
        let (cache, fetch) = (Arc::clone(&cache), counting(&calls, delay));
        tokio::spawn(async move {
            cache
                .read_with("agy", fingerprint, force, far(), fetch)
                .await
        })
    };
    assert_eq!(
        plan(&ask(1, false, Duration::ZERO).await.unwrap()),
        Some("1")
    );
    // B is read while A's answer stays cached, and neither evicts the other.
    let b = ask(2, false, Duration::from_secs(5));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(ask(1, false, Duration::ZERO).await.unwrap().cached);
    assert_eq!(plan(&b.await.unwrap()), Some("2"));
    let (a, b) = (
        ask(1, false, Duration::ZERO).await.unwrap(),
        ask(2, false, Duration::ZERO).await.unwrap(),
    );
    assert!(a.cached && b.cached);
    assert_eq!((plan(&a), plan(&b)), (Some("1"), Some("2")));
    // A newer answer replaces its probe's older one, whatever is queued behind it.
    tokio::time::advance(Duration::from_secs(6)).await;
    let forced = ask(1, true, Duration::from_secs(10));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let other = ask(3, false, Duration::from_secs(10));
    assert_eq!(plan(&forced.await.unwrap()), Some("3"));
    let cached = ask(1, false, Duration::ZERO).await.unwrap();
    assert!(cached.cached);
    assert_eq!(plan(&cached), Some("3"));
    assert_eq!(plan(&other.await.unwrap()), Some("4"));
}

#[tokio::test(start_paused = true)]
async fn external_reads_coalesce_serve_cached_for_and_handle_transient_vs_signed_out() {
    let cache = Arc::new(QuotaCache::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let key = ("grok-bot-rev-1", "https://api2.cursor.sh");

    assert!(cache.cached_for("grok-bot", &key).is_none());
    assert!(cache.latest("grok-bot").is_none());

    // 1. Concurrent external reads on the same key coalesce into a single fetch.
    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let cache = Arc::clone(&cache);
        let calls = Arc::clone(&calls);
        readers.spawn(async move {
            cache
                .begin_external("grok-bot", &key, false, far(), move || {
                    let calls = Arc::clone(&calls);
                    async move {
                        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        Ok(snapshot(n))
                    }
                })
                .wait()
                .await
        });
    }
    while let Some(done) = readers.join_next().await {
        let reading = done.unwrap();
        assert_eq!(plan(&reading), Some("1"));
        assert!(!reading.cached);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 2. `cached_for` returns the stored answer without invoking a new fetch, and `latest` sees it.
    let cached = cache
        .cached_for("grok-bot", &key)
        .expect("cached entry present")
        .wait()
        .await;
    assert!(cached.cached);
    assert_eq!(plan(&cached), Some("1"));
    assert_eq!(
        cache.latest("grok-bot").and_then(|g| g.snapshot.plan),
        Some("1".to_owned())
    );
    // Different key misses `cached_for`.
    let other_key = ("grok-bot-rev-2", "https://api2.cursor.sh");
    assert!(cache.cached_for("grok-bot", &other_key).is_none());

    // 3. Fresh cache hit does not even invoke the `fetch` closure.
    let invoked = Arc::new(AtomicBool::new(false));
    let invoked_flag = Arc::clone(&invoked);
    let hit = cache
        .begin_external("grok-bot", &key, false, far(), move || {
            invoked_flag.store(true, Ordering::SeqCst);
            async { Ok(snapshot(99)) }
        })
        .wait()
        .await;
    assert!(hit.cached);
    assert_eq!(plan(&hit), Some("1"));
    assert!(!invoked.load(Ordering::SeqCst));

    // 4. After TTL expires, a transient Upstream failure preserves `last_good` and `latest`.
    tokio::time::advance(Duration::from_secs(61)).await;
    let transient = cache
        .begin_external("grok-bot", &key, false, far(), || async {
            Err(QuotaFailure {
                kind: QuotaFailureKind::Upstream,
                message: "Grok Bot quota service returned an upstream error".to_owned(),
            })
        })
        .wait()
        .await;
    let Err(failed) = transient.outcome else {
        panic!("expected transient upstream failure");
    };
    assert_eq!(failed.failure.kind, QuotaFailureKind::Upstream);
    assert_eq!(
        failed
            .last_good
            .as_ref()
            .and_then(|g| g.snapshot.plan.as_deref()),
        Some("1")
    );
    assert_eq!(
        cache.latest("grok-bot").and_then(|g| g.snapshot.plan),
        Some("1".to_owned())
    );

    // 5. After ERROR_TTL, a lasting SignedOut failure evicts `last_good` and clears `latest`.
    tokio::time::advance(Duration::from_secs(16)).await;
    let signed_out = cache
        .begin_external("grok-bot", &key, false, far(), || async {
            Err(QuotaFailure {
                kind: QuotaFailureKind::SignedOut,
                message: "Grok Bot is not signed in or its Cursor session expired".to_owned(),
            })
        })
        .wait()
        .await;
    let Err(failed) = signed_out.outcome else {
        panic!("expected signed_out failure");
    };
    assert_eq!(failed.failure.kind, QuotaFailureKind::SignedOut);
    assert!(failed.last_good.is_none());
    assert!(cache.latest("grok-bot").is_none());

    // 6. A hung external fetch respects `deadline` and fails with `Timeout`.
    tokio::time::advance(Duration::from_secs(61)).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let timed_out = cache
        .begin_external("grok-bot", &key, false, deadline, || async {
            tokio::time::sleep(Duration::from_secs(600)).await;
            Ok(snapshot(42))
        })
        .wait()
        .await;
    assert_eq!(Instant::now(), deadline);
    assert!(
        timed_out
            .outcome
            .is_err_and(|f| f.failure.kind == QuotaFailureKind::Timeout)
    );

    // 7. `retain` forgets removed external providers cleanly.
    cache.retain(|id| id != "grok-bot");
    assert!(cache.cached_for("grok-bot", &key).is_none());
}
