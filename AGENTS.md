# Repository Guidelines

Rules for changing this repository. Design background: [docs/architecture.md](docs/architecture.md).

## Rust standard (mandatory)

Read [`docs/2026-11-09-RUST.md`](docs/2026-11-09-RUST.md) before touching any Rust code; every Rust change must follow it. Two rules come up most:

- **Crates first.** Put a new subsystem, coordinator, adapter or TUI screen in its own workspace crate instead of a `mod` in an existing one (`liftgate-core`, `liftgate-server`, `liftgate`). Fall back to a `mod` only when the code is too trivial to justify a crate. This keeps `rustc` pipelining, parallel builds and incremental compiles fast.
- **Never introduce** `unwrap()`/`expect()` on fallible paths, raw slice indexing in long-running server code, `#[async_trait]`, bare `#[allow]`, unbounded external buffers, or non-cancel-safe `tokio::select!` arms.

## Legitimacy & security boundary

- Talk to Antigravity **only** through the official `agy acp --process-per-session --dangerously-skip-permissions` JSON-RPC 2.0 interface over `stdio`, plus the official read-only `agy usage --json` for plan quota (no model turn; signed out it fails, where `agy -p /usage` would open a sign-in).
- Reach every other provider only through its public API with a key the user supplies, or through its official CLI server (`codex app-server`, `grok agent stdio`) under that CLI's own login.
- Keys come from an environment variable or the owner-only `0600` `credentials.json` vault, which only `liftgate-provider-registry` reads and writes. They never go on `argv` (the `curl` transport reads its config from `stdin`) and are never returned by any API or log.
- **Never** reverse-engineer closed binaries, inspect internal credential stores, or bypass authentication gates.

## Architecture

Workspace settings: `resolver = "3"`, `edition = "2024"`, `rust-version = "1.100.0"`. Dependencies point one way, from consumers to their dependencies:

- `liftgate` → `liftgate-tui`: the thin `[[bin]]` entrypoints `liftgate` and `lg`.
- `liftgate-tui` → `liftgate-core`, `liftgate-routing-cli`, `liftgate-cli-ui`, `liftgate-auto-update-tui`: the shared CLI command dispatcher, interactive Ratatui cockpit, and live `lg top` view (compiled once as an `rlib` instead of duplicated across both binaries).
- `liftgate-routing-cli` → `liftgate-core`, `liftgate-cli-ui`, `liftgate-routing`, `liftgate-api-catalog`: the `lg route` / `lg session` / `lg trace` / `lg cooldown` engines (through a running gateway's routing API, or the local `routing/` store when none runs), `lg guide`, the `lg mcp` stdio bridge, their calls to the gateway, their errors with recovery hints (`RoutingError`, carried in core's `CliError::Command`), and their terminal output.
- `liftgate-cli-ui` → `liftgate-core`: the CLI's terminal output (headlines, key-value blocks, tables, spinners, transfer progress) honouring `NO_COLOR` and pipes, and the flag the full-screen cockpit sets so they stay quiet.
- `liftgate-auto-update-tui` → `liftgate-auto-update`: the standalone Ratatui Auto-Update Manager UI.
- `liftgate-core` → `liftgate-cli-args`, `liftgate-server`, `liftgate-harness`, `liftgate-auto-update`: the shared control plane (daemon lifecycle, embedded UI, `lg provider` engine, the gateway client and SSE event stream other command crates build on, `CliError` with its `Command` variant for their failures, config sync, terminal/desktop harness launchers, `agy`/proxy management, doctor, self-upgrade).
- `liftgate-cli-args` → `liftgate-session-aliases`, `liftgate-config-defaults` for the shared CLI grammar, native harness argument forwarding, help and shell completions.
- `liftgate-auto-update` → `liftgate-harness`: zero-session-gated fleet update sweeps (the gateway's scheduler decides when they run), the `auto-update-state.json` ledger and supervised harness updaters. No HTTP, server or TUI dependencies.
- `liftgate-harness`: synchronous per-harness adapters (`claude/`, `codex/`, `opencode/`, `omp/`, `pi/`, `dsh/`), structure-preserving YAML/TOML/JSON editors, displaced-config ledgers and executable/shim discovery. No async runtime, HTTP or server dependencies.
- `liftgate-server` → the provider, catalog and telemetry crates below: HTTP/SSE ingress, provider-aware turn runners (`provider_runtime.rs`: stateless HTTP 0-RTT loop and stateful dialect dispatch), ACP transport, the session pool, provider-hosted web activity (no local URL fetch/search) and telemetry.
  - `liftgate-agy-instances`: per-instance `agy acp` backend pool (`AgyBackendPool`, `ManagedAgyBackend`), revisioned backend caching, cancel-safe pending-spawn invalidation fencing, and supervised backend lifecycle.
  - `liftgate-provider-instances` → `liftgate-agy-home`: shared instance defaults, how each Antigravity instance signs in (`AgySignIn`), scoped Antigravity arguments and managed directory helpers for the CLI, registry and server. No HTTP or async runtime.
  - `liftgate-agy-home`: the home each isolated Antigravity instance runs in (`HOME`; on macOS a keychain of its own as that home's only and default keychain, made with `/usr/bin/security` and unlocked before every start; on Linux no D-Bus session bus), so `agy` keeps its sign-in apart from the user's. No async runtime or HTTP.
  - `liftgate-scheduler` → `liftgate-timing-wheel`: recurring policies (the `scheduler.json` shape), jitter, FIFO dispatch, run tokens and the bounded event history shown on the Scheduler dashboard. No async runtime, HTTP or I/O.
  - `liftgate-task-runner` → `liftgate-scheduler`: runs admitted jobs as Tokio tasks, one async closure per job group.
  - `liftgate-timing-wheel`: dependency-free hierarchical timer index, reference-counted `ReferenceWheel` and one-shot `TimingWheel`.
  - `liftgate-login-sessions` → `liftgate-provider-registry`: dashboard sign-in session records and cancel marks under `<state root>/logins/`, shared by the gateway and `lg provider login`. No async runtime or HTTP.
  - `liftgate-routing` → `liftgate-route-graph`, `liftgate-route-orchestrator`, `liftgate-routing-store`, `liftgate-session-registry`, `liftgate-state-file`: the routing coordinator. Picks each request's graph, plans it, keeps sessions (bindings, pins, tuned graphs, pending changes and timeline notes in memory), cooldowns and the bounded trace ring, and edits the rules only through changesets that a commit applies (conflict check, rebase, versions, revisions, snapshot swap, review of agents' commits). Also the fragment library, the routing settings and routing events. No async runtime or HTTP.
  - `liftgate-route-graph`: the route graph model (instance leaves, pools, chains, graph references, transitions, error classes), compile (references expanded in place), validation, structural diff, edit operations and fragments, session routes and route traces. No async runtime, HTTP or I/O.
  - `liftgate-route-orchestrator` → `liftgate-route-graph`: the per-request plan (pins, sticky bindings, preferred instance, `weighted` / `priority` / `least_busy` / `quota` picks, chain stages, failover along transitions) and instance health (cooldowns by error class). No async runtime, HTTP or I/O.
  - `liftgate-routing-store` → `liftgate-state-file`: `routing/` on disk: graphs, bindings, revisions (50 per graph), the commit history (200), config drafts, the fragment library (64) and the routing settings, written atomically. No async runtime or HTTP.
  - `liftgate-session-registry`: routing sessions (`ses_` ids, aliases, launch scope, per-graph routes) and `session-affinity.json` (version 2; older files import). No async runtime or HTTP.
  - `liftgate-state-file`: lenient and strict JSON state reads and owner-only atomic writes.
  - `liftgate-api-catalog`: the operation registry: every HTTP operation declared once, with the agent guide (`/api/guide`), the OpenAPI document, `llms.txt` and the MCP tool list generated from it. No async runtime, HTTP or I/O.
  - `liftgate-mcp-gateway` → `liftgate-api-catalog`: MCP JSON-RPC handling for `POST /mcp`; a tool call becomes the operation it names, which the server runs through its own router. Resources are the guide topics and the routing in effect (`liftgate://routes[/{id}]`, `liftgate://sessions/{self|id}/route`). No async runtime, HTTP or I/O.
  - `liftgate-provider-registry`: `providers.json`, the credential vault, instance resolution (`resolve_instance`), which instances automatic pools take in, continuation / thinking-signature stores, typed `ProviderRegistryError` and atomic state writes. No async runtime or HTTP.
  - `liftgate-desktop-catalog`: shared Claude Desktop picker, profile generation and session slot bindings for the launcher and HTTP server.
  - `liftgate-acp-banners`: stream filtering and upstream error classification used by the direct and MCP turn runners.
  - `liftgate-grounding-redirect` → `liftgate-http-transport`: allowlisted non-following `HEAD` `Location` unwrapper for Google Search `vertexaisearch.cloud.google.com/grounding-api-redirect/` tokens (never fetching target sites).
  - `liftgate-http-transport` → `liftgate-process-group`: bounded HTTP/SSE over `TcpStream` or supervised `curl --config -`.
  - `liftgate-provider-http` → `liftgate-http-transport`, `liftgate-provider-stateful`: streaming codecs for OpenAI `/v1/responses`, Anthropic `/v1/messages` (`cache_control` breakpoint alignment) and Gemini `streamGenerateContent`.
  - `liftgate-provider-quota` → `liftgate-provider-stateful`, `liftgate-agy-home`: plan-quota reads for stateful providers. Zero-sized `QuotaSource` implementations (`agy usage --json`, `codex app-server` `account/read` + `account/rateLimits/read`, `grok usage --json`) behind the one-byte `QuotaDriver`, the sign-in checks `check_sign_in` (`codex login status`, `grok whoami --format json`), bounded supervised one-shot / JSON-RPC probes, pure parsers and the single-flight `QuotaCache`.
  - `liftgate-provider-stateful`: the `liftgate-process-group` supervision API, `StdioRpcPeer`, the stateful session pool, the `codex-app-server` / `grok-acp` dialects and their typed upstream failures (`UpstreamFailure`).
  - `liftgate-tool-virtualizer`: the zero-cost `HarnessToolProfile` 3-tier tool virtualizer (`AcpLoopbackMcp` and unprefixed `NativeApiTools` modes, slack-slot backfill, 0-RTT search and preflight). No async runtime, HTTP or I/O.
  - `liftgate-tool-failures`: tool-output failure classification (`SubprocessError`, `SandboxRejected`), stable diagnostic categories, and the bounded owner-only `tool-failures.jsonl` ledger. No async runtime or HTTP.
  - `liftgate-usage-ledger`: per-model quarter-hour token usage ledger (`usage-ledger.json`) and historical USD price book (`model-pricing.json`). No async runtime or HTTP.
  - `liftgate-context-capture`: bounded full-context and failed-turn payload store (`context-captures/`). No async runtime or HTTP.
  - `liftgate-media-retention`: the outbound multimodal retention pass (`OptimizationPolicy::media_retention`, default on). Only the 10 most recent media parts are forwarded; older ones become a text note on the outbound copy only, never on hashed or stored history. No async runtime, HTTP or I/O.
- `liftgate-config-defaults` shares the default settings and limit bounds between the CLI and gateway configuration validation.
- `liftgate-session-aliases` translates session shortcuts into native harness arguments for both the CLI parser and harness adapters.
- `liftgate-executable-path` provides executable checks, PATH discovery and Antigravity binary lookup to core, server and harness adapters.
- `liftgate-proxy-env` owns outbound proxy variable names and NO_PROXY merging for the server, launchers and HTTP transport.
- `liftgate-display-format` formats metrics and timestamps for both terminal interfaces.
- `liftgate-transfer-progress` owns the progress snapshots, transfer rate and ETA used by the installers and TUI. It has no async runtime or I/O.
- `liftgate-types` → `liftgate-tool-parser`, `liftgate-prompt-compact`, `liftgate-codemode-js`: pure protocol, wire, `ProviderCapabilities`, `OptimizationPolicy`, route spec and config types. No async runtime, HTTP or I/O.
- `liftgate-tool-parser` → `liftgate-codemode-js`, `liftgate-v4a`: streaming `<agy_tool_call>` parser. Native tools and streamed calls share V4A validation, conversion and repair. No async runtime, HTTP or I/O.
- `liftgate-prompt-compact` → `liftgate-ts-sdk-compact`: structural prompt and XML catalog compaction, with a standalone TypeScript SDK compactor.
- `liftgate-codemode-js`: the zero-dependency Code Mode JS template-literal healer and bare-V8 `btoa`/`atob` polyfill injector.

Outside the Rust workspace:

- `web/` is the real-time observability dashboard (TypeScript, Bun, Vite, React 19, Tailwind CSS v4, Radix Dialog). Release builds embed `web/dist` via `crates/liftgate-core/build.rs`, and `liftgate` serves it at `/`.
- `run-gateway.{ps1,cmd,sh}` build `web/dist` (when Bun is present) and `liftgate` (`--release --locked`), then start the gateway.

Child supervision (`crates/liftgate-process-group/src/lib.rs`, re-exported by the stateful provider and server): a Win32 Job Object (`KILL_ON_JOB_CLOSE`) on Windows; `process_group(0)` + `killpg` on Unix, plus `prctl(PR_SET_PDEATHSIG, SIGTERM)` on Linux; all backed by a chained panic hook. Every stateful provider child (`agy`, `codex app-server`, `grok`) runs in the isolated empty session directory (`GatewayRuntimeConfig::isolated_session_cwd`), never in the gateway's working directory.

## Invariants

### Prompts and session reuse

- OpenAI `/v1/responses` `instructions` and `developer`/`system` items, and Anthropic `/v1/messages` `system` prompts, normalize into `<developer_instructions>` blocks in `messages`, never into `_meta.antigravity.systemPrompt.append`. This avoids upstream `429` rejections on large harness prompts and keeps `SessionPool` prefix hashes deterministic across turns.
- `session_key::strip_billing_noise` strips billing/telemetry noise (`x-anthropic-billing-header`, `cch=...`, `<fast_mode_info>`) from forwarded prompts. Legitimate harness context signals (`<current_time_reminder>`, `<timestamp>`, `<budget:token_budget>`, `<context_window>`, `<rollout_budget>`) stay in forwarded prompts and are normalized only for prefix hashing, in `session_key::strip_unstable_harness_noise`.
- Warm sessions sync incrementally: client tool list changes as `<client_tools_update>`, mid-session model/effort switches as `session/set_model`. A `/compact` summarization turn matches its warm session via `compaction_lookup` before the pre-compaction session is retired.
- Auxiliary requests (titles, memory) that carry a session's key follow its routing but never change it: they are never a user turn and record no binding.
- Session titles use the TUI-selected title model (default `gemini-4-hydrogen-low`). Other auxiliary requests use the fast model selector, which skips Gemini 3.8 Flash. Both run in ephemeral sessions and never evict or mutate cached primary sessions.
- `detect_harness_by_tools` needs harness-specific evidence: the lowercase `read`/`write`/`edit`/`bash` set counts as OpenCode only with OpenCode's `filePath`/`oldString` schema or an OpenCode-only tool, as Pi with Pi's `edit.edits[].oldText` schema or `codemode`, and as DeepSeek Harness (`dsh`) with DSH's `file_path`/`old_string` schema plus DSH companion tools (`todo_write`, `subagent`, `run_code`, …). Bare 4-tool snake_case or unknown harnesses keep their prompts.

### Routing and failures

- Route graph resolution order is fixed: an explicit target (`/p/<instance>` is that instance alone; `/p/route:<id>` or the `x-liftgate-provider` header names a graph; the path's target before the header's) → the session's tuned graph → the graph the session was moved to → the graph the request's harness is bound to → the default graph. Within a graph a session keeps its bindings (pins first, then the members its pools gave it). Changing a rule, the active (preferred) instance or the optimization policy must never move a running session before its next user turn (or next request, when the commit says so).
- Routing rules (graphs, the default graph, harness bindings, a session's own routing) change only when a changeset is committed; drafts never affect requests. Config drafts persist in `routing/changesets/`; session drafts and tuned graphs live in memory and end with the session or the gateway. Bounds: 64 graphs, 64 nodes and 4 levels per graph (512 nodes with the graphs it uses expanded), 8 stages per chain, 500 edits per changeset, 32 open config changesets, 64 saved fragments, 2048 sessions (7 days idle, 16 timeline notes each), 2048 traces, 64 earlier configurations for sessions that have not reached their next user turn.
- A graph uses another through a `route` node, expanded in place when compiled (the referenced root takes the node's id, weight and `when`; nodes inside are named `<node>:<id>`). References that name no graph, loop, or nest deeper than 4 levels are validation errors and compile to nothing; a graph another graph uses cannot be deleted. A `paste` of a saved fragment (`library`) is resolved before it is applied, so the edit log keeps the nodes, never the name.
- With `agent_commits: review` (`routing/settings.json`, default `direct`; an unknown value reads as `review`), a commit whose author is not a person (an agent, or a caller without `X-Liftgate-Client`) is only submitted (`202 awaiting_review`) until the dashboard or the CLI commits it, recording `proposed_by`. Only they change the setting (`PUT /api/routing/settings`, never an MCP tool); editing a submitted draft withdraws it. The author is what a REST caller declares in `X-Liftgate-Client` (the CLI inside a launch is `agent`); MCP tool calls are always `agent`, whatever headers the client sent. `If-Match` / `expect_version` with another draft version is `412`, never a commit.
- Automatic pools (the default graph) take in only instances the person chose: the active instance, instances they added, ones with a stored key, and built-ins that passed a sign-in or connection test (`verified_ms`). A built-in that only finds a key in the environment, or a CLI nobody signed in to, stays out; a graph can still name it.
- Disabled providers are rejected, and the active provider cannot be disabled. A `providers.json` / `credentials.json` that fails to parse is reported, never overwritten with defaults.
- A new instance signs in on its own: a CLI driver in its own state directory (`~/.liftgate/providers/<id>`: agy `HOME`, Codex `CODEX_HOME`, Grok `GROK_HOME` and `XDG_CONFIG_HOME`), an API driver with its own stored key. It never takes another instance's key, login or environment variable, nor a removed instance's retained state directory. Only a fork shares a sign-in: the source's login directory (for a built-in instance, the CLI's default state, `cli_default_state`), environment variable, or a copy of its stored key.
- agy keeps its sign-in in the system credential store, which `--gemini-dir` does not move. An isolated agy instance therefore runs every `agy` process (`acp`, `acp --login`, `usage`) with its state directory as `HOME` (`liftgate-agy-home`: on macOS with a keychain of its own, never the user's; on Linux with a session bus address that connects nowhere, so no keyring is reachable). Only a directory the gateway made gets a home: a directory the person chose keeps the `--gemini-dir` layout. The built-in instance and forks of it keep the user's `HOME`. Where no home keeps a sign-in apart (Windows, a `--gemini-dir` argument), an instance cannot sign in at all, since that would replace the user's own. An agy sign-in starts only after a new, empty home answers `agy usage` as signed out, is checked the same way afterwards, and counts once `agy usage` answers in the instance's home. Never read, copy or move an agy credential.
- Deleting an instance with its sign-in (`lg provider remove --purge`, the dashboard's **Delete**, `POST /api/telemetry/providers/remove` with `purge`) deletes only its own state directory: a real directory `<state root>/providers/<id>` of its own ID that no remaining profile's directory lies in or around (`ProviderRegistry::settle_removed_state_dir`), and over HTTP only once its `agy` backend has stopped and no turn of it runs; one still in use after the stop deadline is kept and reported. A symlink, a directory the person chose (even under `providers/`), another instance's and one another instance signs in with are kept; a built-in is reset, never deleted.
- A dashboard sign-in runs the gateway's own `lg provider login … --session <id>` in a terminal, which reports each step to `<state root>/logins/<id>.json` (`liftgate-login-sessions`). A cancel is a mark of its own (`<id>.cancelled`) that stops the sign-in until it has created its instance (`testing`), and removes only the new instance's directory that sign-in made itself (exclusively, before it reports `signing_in`). A new instance is created only once its official sign-in succeeds (the CLI login exits `0`, then `agy usage --json` / `codex login status` / `grok whoami` confirm it). Every sign-in is followed by a test that checks the login (agy: a session starts; Codex / Grok: their status command; HTTP: the endpoint with the key), and a failing test disables the instance; the default provider is never disabled, only reported.
- Stateful upstream failures are typed where the CLI says why: Codex `codexErrorInfo` (by its `http_status_code` when it gives one, so a 429 stays a rate limit), ACP `-32000` (sign-in required) from grok's `session/new` and agy's ACP methods, and a missing agy binary (`AgentNotInstalled`, class `connection`). Starting an instance (its own agy backend) is part of its attempt, so a start failure fails over like any other. An HTTP `Retry-After` sets a `rate_limited` cooldown; an `auth_failed` cooldown ends when the instance signs in or passes a test again.
- Never silently fail over across models **or instances** on upstream `429` / capacity errors: abort stalled upstream retries immediately and return `429` (`rate_limit_error`) on the requested model. The one exception is a transition the person committed in a route graph: a failure before the first byte whose class (judged from typed errors only) a pool's `failover` or a later chain stage's `when` takes moves the request there, within `max_attempts` and `max_failover_ms`, cooling the failed instance as the transition says and recording the move in the trace. After the first byte, and on any class no transition takes, the error is returned. `quota_exhausted`, `rate_limited` and `auth_failed` cool the instance even when nothing takes the request over.
- Native HTTP providers keep the state their stateless APIs need: `previous_response_id` history, Gemini thought signatures, Anthropic signed thinking and custom-tool output item types. A stream that ends without a terminal event is a protocol error, and every upstream buffer (chunks, SSE frames, curl output) is bounded.
- Stateful usage is attributed per HTTP turn (Grok per-call `response_completed`, Codex cumulative-total deltas), never by keeping only the last update.

### Codex and `/v1/responses`

- A context overflow (`GatewayError::context_overflow_tokens`) on a Codex caller's `/v1/responses` sampling turn (`originator` `codex*` / `Codex …`) completes as `status: "completed"`, `end_turn: false`, with usage above the model's window, so Codex compacts mid-turn and samples again (`codex_rollover.rs`). Compaction requests, the first request after a Codex compaction summary, an identical resend of a rolled-over request (bounded `RolloverLedger` in `SessionPool`) and non-Codex clients keep the `context_length_exceeded` / `prompt is too long` error.
- `/v1/responses` closes an assistant message as `phase: "commentary"` when a tool call, provider-hosted web search/fetch or reasoning step follows it; a turn's remaining text is one `final_answer`. Only interactive Codex UIs (`originator` `codex-tui` / `codex_tui` / `codex_vscode` / `codex_desktop` / `Codex …`, no `x-openai-subagent`) with tools declared also close a sentence-ended message after a 450 ms idle pause, which restores their "Working" indicator. Web activity a provider reports as metadata after the answer (Gemini grounding / URL Context, `TurnEvent::AnswerComplete`) never closes it as commentary.
- `codex app-server` dynamic tools: caller tools named `mcp`/`mcp__*`, invalid identifiers, or a Codex built-in (`apply_patch`, `update_plan`, …, which Codex would silently prefer) are exposed under reversible `lg_*` aliases. The app-server's own permissions/environment/skills context stays disabled, because the caller harness owns the workspace.

### Launchers

- Launchers select providers with uppercase `-P/--provider <id>[@optimized|passthrough]` plus `--opt`; lowercase `-p` always belongs to the harness (Codex `--profile`, Claude Code / Oh My Pi / Pi `--print`, OpenCode `--prompt`, DSH profile app flags). `--opt` alone routes as `/p/@<mode>`, so it never guesses a (possibly remote) gateway's active provider.
- Built-in CLI/GUI launchers (`lg cx`, `lg cc`, `lg oc`, `lg omp`, `lg pi`, `lg dsh`, `lg cxa`, `lg cd`, in `crates/liftgate-core/src/harness/` and `desktop.rs`) scope gateway credentials, the `/p/<spec>` provider route and live model catalogs to the launched child session only, and restore caller state cleanly on exit. Every launcher gives each launch a scope (`/l/<harness>/<launch>`, sent on as `x-liftgate-launch`; `lg cd` under `claude-desktop`, `lg cxa` under `codex`), and CLI launchers and `lg cxa` set `LIFTGATE_URL`, `LIFTGATE_LAUNCH_ID` (and `LIFTGATE_API_KEY` on a keyed gateway) in the child. `--mcp` adds `lg mcp` to Codex, Claude Code, OpenCode, Oh My Pi, Pi or DeepSeek Harness for that session only (Oh My Pi and Pi through the session's provider extension, DeepSeek Harness through a session `--patch`). Never mutate `~/.codex/config.toml`, `~/.config/opencode/opencode.json`, `~/.omp/agent/`, `~/.pi/agent/`, `~/.dsh/` or global `OPENAI_*` variables unless `lg config` is explicitly invoked.

### Dashboard and quota endpoints

- Provider-mutating dashboard endpoints (`/api/telemetry/providers/*`, active provider, optimization), routing writes (`POST`/`DELETE /api/changesets*`, `POST /api/sessions/{id}/end`, `DELETE /api/instances/{id}/cooldowns`, `PUT /api/routing/settings`, `PUT`/`DELETE /api/fragments/{name}`), the default model and proxy settings (`PUT /api/settings/default-model`, `PUT /api/settings/proxy`), `POST /mcp`, the scheduler and auto-update settings (`/api/telemetry/scheduler*`, `/api/telemetry/auto-update`) and the quota endpoint keep the same-origin guard (`dashboard_origin_ok`):
  - A present `Origin` must be the gateway's own authority (exactly `http://<host>:<port>` on a keyless gateway; loopback pages may call a loopback gateway). Without `Origin`, `Sec-Fetch-Site: cross-site` is rejected.
  - A keyless gateway serves browsers only on loopback or IP-literal hosts and answers quota only on such hosts. On a non-loopback one, a quota request without `Origin` must be `Sec-Fetch-Site: same-origin`/`none` or carry `X-Liftgate-Client`.
  - Quota responses are `Cache-Control: no-store`, dashboard files are served with `frame-ancestors 'self'` / `X-Frame-Options: SAMEORIGIN`, and API keys are write-only over HTTP.
- Plan quota (`GET /api/telemetry/quota`) is read only through each stateful CLI's official interface, started exactly like that provider's turn child (program, arguments, environment, home, proxy, isolated session directory) under the CLI's own login:
  - API-key logins (an env or stored key on the profile) answer `unsupported` without spawning anything; a key the CLI would only inherit decides nothing (Codex's is removed from its environment, Grok prefers its own sign-in). Failures carry only gateway-known facts (program, exit status, JSON-RPC method and code), never CLI output.
  - Every read is bounded: one 30 s deadline covering the queue, the `PATH` lookup (off the async workers) and the CLI round trip; 1 MiB of stdout; stderr discarded; process group killed on drop.
  - Reads run on a `QuotaCache` task: single-flight per probe, one CLI per provider at a time, 60 s TTL (15 s for transient failures), forced refreshes at most once per 5 s. Every caller gives up at its own deadline.
  - Each probe keeps its own newest answer. A transient failure keeps that probe's last good answer; a lasting failure, or any failure after Codex `account/read` answered (it has no stable workspace id), replaces it. A provider removed from `providers.json` loses its answers and reads at once.
  - `snapshot.blocked` comes only from an explicit provider verdict, never from silence.

## Verification

CI gates live in `.github/workflows/syntax-check.yml`. Run every check relevant to your change before committing:

- **Rust** (formatting, lints, tests, docs):
  ```bash
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
  cargo test --workspace --all-features --locked
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  ```
- **Platform-gated Rust** (`job.rs`, `platform.rs`, `desktop.rs`): when editing OS-specific blocks, also cross-check `--target x86_64-unknown-linux-gnu`, `--target x86_64-apple-darwin` and `--target x86_64-pc-windows-msvc`.
- **Web dashboard** (`web/`):
  ```bash
  cd web && bun install --frozen-lockfile && bun test && bun run build
  ```
- **Installers and release scripts** (`scripts/`, `packaging/`, release workflows, either README):
  ```bash
  sh -n scripts/install.sh
  python3 -m unittest discover -s scripts/release -p 'test_*.py' -v
  ```

## Commits, PRs & releases

- Keep commits short and imperative. Never commit secrets, local proxy URLs or runtime state (`.agy-runtime/`, `.claude/`, `claude-carbon.settings.json`).
- Keep `version` as the first key under `[workspace.package]` in `Cargo.toml` (`.github/workflows/release.yml` reads it on `vX.Y.Z` tags), and record user-visible changes in `CHANGELOG.md`.
