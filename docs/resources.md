# Resource limits

Start with `lg up`. **Session pool → Pool settings → Resource limits** shows
current concurrency, queue depth and request size. Select **Adjust** and fill
only fields to pin. Clear a field to restore automatic sizing. The dashboard
and command line share the same file.

```sh
lg resources
lg resources --remote sg --json
lg resources set queue_timeout_secs=15 idle_session_secs=120
lg resources reset queue_timeout_secs
lg resources reset
```

- The first command inspects this computer. The second reads the paired server.
  To change a remote, sign in to its dashboard or run the command on the server.
- Saving stages a change. When idle, use the original service manager to restart.
  Use `lg restart` for a managed daemon or `sudo systemctl restart liftgate` for
  the systemd example. If you change a unit file, run `sudo systemctl daemon-reload` first.
- Startup flags take precedence over the environment, then saved values in
  `resources.json` in the state directory (normally `~/.liftgate`), then automatic
  sizing. The environment layer reads `LIFTGATE_LOW_MEMORY`, `LIFTGATE_QUOTA_WARMUP`
  (both 1 or 0), `TOKIO_WORKER_THREADS`, `GOMEMLIMIT` and `GOMAXPROCS`.
- The saved file is limited to 64 KiB. An edit that exceeds this limit leaves
  the original file intact. Editing or resetting known settings preserves fields
  written by newer versions.
- `lg resources --json` returns the running service as `active` and a preview for
  the same service as `next`. Each includes machine capacity, automatic defaults,
  overrides by source and effective values. Without a managed daemon the preview
  uses the caller's environment. Every startup rechecks capacity.

## Automatic sizing

Use the smaller of physical RAM and all applicable Linux cgroup v2 `memory.max`
limits. N is concurrent agy turns. CPU counts reflect parallelism available to
the process.

- Small, up to 768 MiB, uses one turn.
- Compact, over 768 through 2048 MiB, uses the available CPU count capped at two
  below 1280 MiB and four otherwise.
- Standard, above 2048 MiB or unknown, uses the smaller of twice the CPU count
  and one slot per 384 MiB, clamped to 1–64. When RAM is unknown only CPUs count.

| Field | Small | Compact | Standard | Purpose |
| --- | ---: | ---: | ---: | --- |
| `low_memory` | true | false | false | Select the small or standard preset. Leave unset to detect all three tiers |
| `runtime_threads` | ≤ 2 | ≤ 4 | ≤ 256 | Gateway worker threads, up to the available CPU count by default. Override with 1–256 |
| `max_workers` | 1 | N | 0 | agy main processes. Linux shares slots across lg processes for the same user |
| `max_active_turns` | 1 | N | N | Concurrent agy turns through end of stream |
| `max_queued_turns` | 1 | N | N | Waiting agy turns. Zero rejects immediately |
| `queue_timeout_secs` | 8 | 8 | 8 | Maximum queue wait in seconds |
| `max_inflight_requests` | 2 | 2N | 2N | Admission before parsing. Follows active plus queued turns |
| `idle_session_secs` | 90 | 300 | 2700 | Seconds before idle sessions qualify for cleanup |
| `claude_slots` | 0 | 0 | 0 | Zero keeps the Claude Code defaults of 2 PTYs per instance and 4 per gateway. Values 1–16 set both ceilings, subject to the worker and turn budgets |
| `claude_idle_secs` | 0 | 0 | 0 | Zero keeps the normal 2700 s idle and 585 s tool wait limits. Values 1–2700 shorten both limits and start a timer when a PTY is parked. Active turns are exempt |
| `park_idle_worker` | true | true | false | Release the worker of an account once its active, idle and suspended sessions have cleared |
| `process_per_session` | false | false | false | Pass `--process-per-session` to agy. Each session then takes a process of over 100 MiB, and a crash stops only that one. See [agy processes](architecture.md#agy-processes) |
| `lazy_workers` | true | true | false | Start agy on the first catalog query or turn |
| `quota_warmup` | false | false | true | Background quota cache warmup |
| `quota_guard` | true | true | false | Serialize CLI quota probes and share the worker and turn limits |
| `allocator_eager_commit` | false | false | true | Commit Rust gateway pages ahead of use |
| `allocator_purge_ms` | 1 | 2 | 10 | Delay before returning pages, 0–60000 ms. Zero means immediate |
| `allocator_collect_interval` | 1000 | 1000 | 10000 | Generic allocations between mimalloc collection checks, 1–1000000 |
| `allocator_park_ms` | 2000 | 2000 | 0 | Minimum interval per Rust worker between extra collections when parking, 100–60000 ms. Zero disables them. No periodic wakeups. |
| `agy_quota_acp` | true | true | false | Check the plan through the instance’s ACP worker in a separate `/usage` session |
| `agy_usage` | false | true | true | Allow the heavier `agy usage` and standalone `agy models` |
| `version_probes` | false | false | true | Background version checks and unattended external CLI upgrades |
| `catalog_timeout_secs` | 30 | 30 | 30 | Seconds allowed for a catalog probe |
| `catalog_backoff_secs` | 15 | 15 | 15 | Seconds before another failed catalog probe can retry |
| `worker_stop_secs` | 2 | 2 | 2 | Grace period in seconds before stopping the process group |
| `min_start_mib` | 165 | 300 | 0 | Minimum start headroom in MiB |
| `critical_mib` | 32 | 64 | 0 | Release agy immediately below this headroom in MiB |
| `pressure_mib` | 56 | 96 | 0 | Release agy after sustained low headroom in MiB |
| `pressure_samples` | 2 | 2 | 2 | Consecutive low samples before release |
| `memory_poll_ms` | 1000 | 1000 | 1000 | Time between memory samples in milliseconds |
| `agy_heap_mib` | 96 | 160 | 0 | Go memory target per process in MiB, a soft limit. At twice this size, or 512 MiB when it is zero, another process takes the new sessions |
| `agy_cpus` | 1 | ≤ 2 | 0 | Go parallelism per process |
| `host_sample_ms` | 2000 | 1000 | 1000 | Minimum interval between on-demand host samples, 1000–60000 ms |
| `terminal_sessions` | 1 | 1 | 2–4 by CPU count | Concurrent interactive shells, 0–8. Zero disables them. A grant is always required |
| `terminal_scrollback_kib` | 64 | 64 | 256 | Retained UTF-8 output per shell in KiB, 16–1024. New output replaces the oldest text without stopping the command |
| `terminal_idle_secs` | 120 | 120 | 300 | Close a disconnected terminal after 30–3600 seconds without client activity. The grant can expire sooner |
| `snapshot_interval_ms` | 500 | 250 | 0 | Coalesce completed sessions and cache metrics for 0–5000 ms. Zero disables batching |
| `max_body_bytes` | 4 MiB | 16 MiB | 64 MiB | HTTP body limit, enter bytes |
| `max_line_bytes` | 12 MiB | 32 MiB | 96 MiB | ACP line limit, enter more bytes than the body limit |
| `channel_capacity` | 32 | 64 | 256 | Messages buffered per stream and maximum messages per MCP batch |
| `max_idle_sessions` | 1 | N | 64 | Cached idle sessions |
| `max_stored_responses` | 16 | 64 | 256 | In-memory responses for `GET /v1/responses/{id}` and for edits of their pictures |
| `turn_timeout_secs` | 1800 | 1800 | 1800 | Turn deadline in seconds |

Only completed sessions and cumulative cache diagnostics share this timer. The first write after an idle period runs immediately. Bursts share a single pending update per file. A graceful stop flushes pending changes. A crash can lose recent cache diagnostics and resume points within the interval plus the time spent writing. Session invalidations, explicit clears and the usage and quota ledgers bypass this timer.

The conversations that clients continue with `previous_response_id` and the output items that they refer to with `item_reference` take up to six times `max_body_bytes` of memory together, but no more than 192 MiB. By default that is 24, 96 or 192 MiB. Only a single conversation may be larger.

## Operating notes

- Zero removes the corresponding worker, active-turn or intake limit. Set the queue
  to zero with unlimited turns. Go settings of zero leave runtime defaults alone.
  Use `true` or `false` for switches. `low_memory=false` selects the standard tier.
  The next scheduled `session-cleanup` checks expired sessions. A suspended tool
  exchange keeps its worker.
- The three headroom thresholds apply on Linux. Zero disables the corresponding
  check. Live headroom uses the smaller of host `MemAvailable` and estimated cgroup
  room after anonymous pages, kernel allocations, shared memory and pending file
  writes. The gateway can decline a new worker or stop one under pressure, which
  can interrupt an active turn. The next request can start agy again. A worker
  exit does not cause an already submitted prompt to be replayed.
- Overload returns `503`. An oversized request body returns `413`. Check
  `lg resources` and the separate limits in your [TLS proxy and systemd unit](remote.md).
  The nginx example uses a 64 MiB `client_max_body_size`. The service manager's
  `MemoryMax` covers the whole service, including its children. A gateway setting
  cannot raise either external cap.
- The [systemd example](../packaging/remote/liftgate.service) sets `MIMALLOC_ARENA_EAGER_COMMIT=0` and `MIMALLOC_EAGER_COMMIT=0` for allocations made before settings load. After initialization, `allocator_eager_commit` controls new allocations. The address space reserved by mimalloc can exceed resident memory.
- Both executable names select [better_mimalloc_rs](https://github.com/acking-you/better_mimalloc_rs) and its nested [mimalloc](https://github.com/acking-you/mimalloc) submodule. The Rust process sets its policy before starting the runtime. The Go settings apply to agy separately. A source build with `cargo build --locked --release -p liftgate --no-default-features` uses the system allocator and ignores allocator tuning.
- With `version_probes=false`, status views do not spawn CLIs to read versions. Scheduled upgrades of external tools are skipped. Explicit commands such as `lg auto-update run agy` still work. The systemd example allows at most 64 MiB of existing swap for the service. It does not allocate any swap on the host.
- Check **Usage → Plan quota** or run `lg quota`. Use `lg quota --remote sg -P agy --refresh` for a specific instance. `--cache-only` reads the last completed answer without starting a probe. `--json` emits the dashboard report. Concurrent readers share the same refresh. Normal reads reuse a good answer for one minute. A refresh that finds all turns busy preserves the previous reading and its timestamp.
- With `quota_guard=true`, CLI quota reads run one at a time, sharing the same lock with background CLI catalog refreshes. Grok Build, Codex and Oh My Pi use the worker slots and Linux startup headroom check too. Queue time counts toward the 30-second quota deadline. Cache hits and HTTP-only reads use no worker slot. A busy gateway keeps the last successful reading for that account. The switch is independent of `quota_warmup`.
- If Grok signs in but a quota read hits the service task limit, check `systemctl show liftgate -p TasksMax -p TasksCurrent`. The limit includes threads. We measured 83 tasks during one refresh. The example uses 128. On an existing systemd service, `sudo systemctl set-property liftgate.service TasksMax=128` applies that limit immediately and persists it. Size it for the host and concurrent workload.
- If the service has swap available and the `max` counter in its `memory.swap.events` rises during a refresh, check the swap budget too. On a small host with 1 GiB of swap, `sudo systemctl set-property liftgate.service MemorySwapMax=128M` allowed a measured 96 MiB peak without changing `MemoryMax`.
- With `low_memory=true` and `max_active_turns=1`, Antigravity, Grok Build, CodeBuddy, Codex App Server, Pi and Oh My Pi share one active turn. A suspended parent can reuse its CLI and keep a child warm for follow-up messages. A cold start or memory pressure retires unrelated idle processes. Pending tool calls keep their original processes. Conversations on the same Antigravity, Codex App Server or Grok Build sign-in share one. With the other CLIs even two models from the same provider can require room for two.
- With a worker limit, cold model lists and plan refreshes across accounts run in sequence. A new account can use a free slot immediately. If the pool is full, the gateway releases one idle worker, preferring one without cached sessions and then the least recently used account. On Linux, a worker in another gateway under the same user can fill the last slot. Only a local idle worker can be retired, and reservation is retried once. A memory refusal alone never evicts a worker. Active turns and outstanding tool calls keep their sessions. Concurrent requests for the same cold account share one reservation.
- `lg agy models` on a small host reads the local gateway’s Antigravity catalog when available. A single account model is valid. The fallback shown in harness menus does not count as a signed-in account.
- Signing in to an existing instance refreshes its model list and quota on this gateway. Forks sharing the same CLI state refresh together. A login clears those accounts' previous session handles and keeps usage history. `lg agy login` and `lg provider login agy` both honor `AGY_BIN`. Select **Providers** on the dashboard for a remote login.
- With `agy_quota_acp=true`, the gateway opens a clean session with no client tools. Only a session advertising `usage` gets the slash command. Update an older CLI if it does not advertise the command. `agy_usage` permits separate, heavier commands. With the small preset `lg agy usage` uses the local ACP path and its `--json` returns the dashboard format. Standard hosts keep the native command's output.
- Use `lg models` or `lg agy models` for the catalog. Running standalone `agy` directly is outside these controls. Leave room
  for other programs, large images and long contexts.
