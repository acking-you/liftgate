# API

Liftgate serves OpenAI Responses, Images, Chat Completions and Anthropic Messages
at `http://127.0.0.1:8787` by default. Every `/v1/...` route also answers
without the `/v1` prefix, and every client route also answers under
`/p/<spec>/...` to pin a provider (see [Providers](#providers)).

| Route | Purpose |
| --- | --- |
| `POST /v1/responses` | OpenAI Responses, streamed (SSE) or not |
| `GET /v1/images/models` | Image models available to this route, separate from the chat catalog |
| `POST /v1/images/generations` | [Generate images](#images) from text and optional reference images |
| `POST /delegate/<owner>/v1/responses` | Codex task within one catalog owner. Preserves the outer route and its model mappings. Fails if the owner leaves the graph or cannot serve the request. |
| `POST /v1/chat/completions` | [OpenAI Chat Completions](#openai-chat-completions) over Responses, streamed (SSE) or not |
| `GET /v1/responses/{id}` | a completed response, kept in memory (16, 64 or 256 by [machine capacity](resources.md)) |
| `POST /v1/messages` | Anthropic Messages, streamed (SSE) or not |
| `POST /v1/messages/count_tokens` | Anthropic token count (a local estimate) |
| `GET /v1/models`, `GET /v1/models/{id}` | Standard model cards available on the selected route |
| `GET /v1/models?client_version=<version>` | The same `data` field plus the Codex `models` catalog for [native gateway discovery](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/app-server/tests/suite/v2/model_list.rs#L267-L337). Both come from one authenticated route lookup. |
| `GET /v1/codex-models?default_model=<id>` | Codex `model_catalog_url` endpoint or `model_catalog_json` file with per-model Effort choices and `liftgate_provider` for uniquely owned models. `liftgate_delegation` signals support for enforcing the owner on delegated turns. |
| `GET /claude-desktop/v1/models`, `POST /claude-desktop/v1/messages` | Claude Desktop 3P gateway namespace (encodes ACP models into Claude-safe `claude-*-lg--<id>` route IDs and unwraps them automatically) |
| `GET /healthz` | liveness |
| `GET /api/telemetry/snapshot?view=launch` | authenticated launch defaults for the active and named providers, the gateway's agy startup model, and the active catalog from cache. This view skips account probing, task history and usage. Clients can read the same fields from older servers' full snapshots |
| `GET /api/telemetry/snapshot`, `GET /api/telemetry/events` | dashboard data (snapshot and SSE stream). Each task's `provider_id` names the provider that served it and `route` the rule that chose it: `path`, `header`, `session_pin` or `default`. A task's id is its response id (`response.id` / `message.id` of the stream), and while it runs `output_tail` holds the last 2 KB of its answer. Task metrics include `ttft_ms`, estimated `cost_usd` and provider-reported `credits_milli` (thousandths of a credit) when available |
| `GET /api/telemetry/agy/models` | Built-in Antigravity account’s raw ACP models for local sign-in checks. Excludes menu fallbacks and overrides. An empty list means no account models or sign-in required. Busy and offline workers return `503`. An instance that is turned off is not started and returns `404`. Uses the private dashboard checks. |
| `GET /api/telemetry/low-cache-hits`, `GET /api/telemetry/low-cache-hits/{task_id}` | persisted low-cache-hit audit records and full captured request payloads |
| `POST /api/telemetry/low-cache-hits/clear`, `POST /api/telemetry/cache-config` | clear low-cache records or update retention cap, threshold, and payload capture live |
| `POST /api/telemetry/vision-offload` | live toggle for optional `>=300k` ephemeral vision sub-session offload (`false` by default) |
| `POST /api/telemetry/mcp-tool-bridge` | live toggle for the hybrid loopback MCP tool bridge. If the gateway cannot save a change of its settings, it uses it until the next start and answers `500 settings_not_saved`. This also applies to `cache-config`, `vision-offload`, `context-capture` and the default model |
| `POST /api/telemetry/sessions/{id}/close` | close an idle or MCP-suspended pooled session |
| `GET /api/telemetry/tool-calls[?since=<revision>]`, `GET /api/telemetry/tool-calls/{call_id}` | per-call tool I/O from a bounded in-memory ring buffer (route, status, timing, sizes, wire vs. forwarded arguments, output blocks); `since` returns only records changed after that revision |
| `GET /api/telemetry/sessions/{id}/tool-catalog` | how a pooled MCP session's client tools were virtualized: tier per tool, client vs. wire definitions, wire tools, bridge rules, and the latest context composition |
| `GET /api/telemetry/live-conversations`, `GET /api/telemetry/live-conversations/{task_id}[?history=false]` | the dashboard's **Live** page. The list opens (or renews) a 30-second watch and answers `watching_until_unix_ms` and the turns kept while it lasts, newest first. While a watch holds, each main-agent turn that starts keeps a bounded in-memory copy of its conversation (newest messages first, up to 512 KiB of text counting copied names and IDs, 768 KiB of images, 400 messages and 1,000 parts; longer parts cut in the middle) and of its answer and reasoning as they stream (the last 128 KiB each); at most 12 turns, of which 6 finished. One turn's answer includes `messages` unless `history=false` (poll with it once `history_revision` is unchanged) and renews the watch too; `404` when the turn is not kept. Nothing is written to disk; once the watch lapses, the next turn that starts, or the next watch, drops every copy. Same origin and auth checks as the other telemetry reads, `no-store` |
| `GET /api/telemetry/context-captures`, `GET /api/telemetry/context-captures/{task_id}` | full-context and failed-turn captures (newest first) and one captured turn. Use a trace's `task` to look up its capture. `payload.rewrites` holds observed changes. The optional top-level `prompt_reference` holds the gateway's previous and current Codex catalog templates for comparison only. Both quotas discard the oldest completed turn first, regardless of outcome |
| `GET /api/telemetry/usage[?from=<ms>&to=<ms>]`, `POST /api/telemetry/usage/reset` | per-model token usage (uncached input, cached input, cache write, output) and its USD cost, costliest first: everything since the last reset, or only `[from, to)` when both bounds (unix ms) are given; each entry of `providers` lists the `models` that instance served; reset starts counting again |
| `GET /api/telemetry/usage/series?bounds=<t0,t1,…>` | usage per interval between consecutive bounds (2 to 400 strictly ascending unix-ms instants): calls, tokens, cost, cache savings, and unpriced calls. Usage is kept in quarter-hour buckets counted toward the interval their start falls in, so passing local midnights yields local days in any time zone; `history_from_unix_ms` says where bucketed history starts |
| `GET /api/telemetry/scheduler` | Scheduler snapshot. `now`, event `at` and job `due` are monotonic milliseconds since the scheduler started; `wheel.cursor` is an absolute tick (the first level's current slot is `cursor` modulo `config.slots`) and `wheel.levels` counts allocated rings (rings above the first have 64 slots). A job's `bucket` is null or a physical `[level, slot]` (level from 1, slot from 0); cascade and expiry events carry optional `from` and `to` addresses, and events with `seq` below `geometry_seq` predate the current wheel size. `initial` and `retry` mark first-run and busy-retry deadlines; a deferred attempt does not increment `completed`. A finished event's `details`, and a job's latest, carry `reason` (why the run failed or was deferred, at most 200 characters) and per-target `{target, outcome, reason}`; a job's `last_at` is when its latest result arrived. `updates` counts auto-update `attempts`, `deferred` sweeps and `updated_targets` since the gateway started (a partially deferred sweep still counts the targets it updated). Uses the quota endpoint's origin and auth checks and `no-store` |
| `POST /api/telemetry/scheduler` | Saves one edit, then returns a snapshot: `{"type":"wheel","tick_ms":1000,"slots":64,"concurrency":3}` (250–5000 ms, 32/64/128/256 slots, 1–8 workers), `{"type":"group","id":"quota","policy":{"enabled":true,"period_secs":300,"jitter_secs":30}}`, the same with `"type":"task"` and a registered job ID, or `{"type":"reset","id":"quota/agy"}`. Periods are 15–86400 s; the random delay is drawn from 0 through `jitter_secs`, at most 3600 s and the period. `auto-update` takes only task overrides of at least 300 s (its group default follows the fleet interval); reset it to inherit again. `session-cleanup` stays enabled, with its period plus random delay at most 3600 s, because it frees the idle sessions upgrades wait for. Upgrade results carry `details.targets` as `{target, outcome, reason}` (`reason` only for a failed target) and an optional `details.reason` saying why the sweep was deferred or stopped; a `retry` event replaces the job's previous deadline. Invalid edits and unknown IDs are `400`, with `{"error":{"message","type"}}` bodies. A corrupt `scheduler.json` turns edits (`409`), quota warming and upgrades off until it is repaired and the gateway restarted |
| `POST /api/telemetry/scheduler/run` | `{"id"}`: queues one run of a registered job now, ahead of its next deadline, which stays unless the run is deferred with a retry. Answers `{"run"}`: `queued`, `pending` (already queued or running), `paused`, or `unknown` with `404`. `auto-update` still waits for idle. Same checks as the scheduler endpoint |
| `POST /api/telemetry/auto-update` | `{"targets"?: {"<target>": bool}, "interval_mins"?, "reset"?}` with targets `liftgate`, `agy`, `codex`, `claude`, `opencode`, `omp`, `pi`, `dsh`: saves the fleet's idle auto-update switches and check interval (5–1440 minutes) to `settings.json`, as `lg auto-update enable|disable|interval|reset` do, and answers `{"auto_update"}` with the summary that follows. `reset` restores the default switches first (`lg` and `agy` on, harnesses off). A target a gateway start flag pins reports `pinned: true`. `503` when the gateway runs no auto-update. Same checks as the scheduler endpoint |
| `GET /api/telemetry/quota?cache_only=1[&provider=<id>]` | The last completed answer of each matching probe, even while a refresh runs; probes never read are omitted. Never starts a CLI and overrides `refresh=1`. `background_refresh` is `true` for profiles the scheduler warms, `false` when that job is paused and absent for on-demand profiles. Same origin, auth and `no-store` rules as below |
| `GET /api/telemetry/quota[?provider=<id>][&refresh=1]` | remaining plan quota of every enabled stateful provider (or only `provider`), read through its official CLI: `agy usage --json` or an advertised ACP `/usage` session (an isolated agy instance in its own `HOME`), `codex app-server` `account/read` + `account/rateLimits/read`, `grok usage --json`, `omp usage --json --redact` (a group per account). Each entry has a `snapshot` (plan, credits, groups of meters with `remaining` in `0..1`, `window_mins`, `resets_at_unix_ms` and `status` `active` / `exhausted` / `paused`, plus `blocked: true` when the provider says plan usage is refused right now, whatever the meters show: Codex `ordinaryUsageAllowed: false` or a reached spend control) or an `error` with a stable `kind` (`not_installed`, `signed_out`, `unsupported`, `timeout`, `upstream`, `malformed`). Both at once mean the newest read failed for a passing reason (`timeout`, `upstream`) and `snapshot` is the last good answer of the same login. `fetched_at_unix_ms` is when the read behind `snapshot` started. `launch_revision` is that of the profile the entry was read with (see `GET /api/telemetry/providers`). Scheduled profiles return the latest completed answer when warm. On-demand answers are cached for 60 s (transient failures for 15 s); `refresh=1` takes only an answer whose read started less than 5 s ago, so it reads again at most once per 5 s per provider, and a provider never runs two quota CLIs at once. An empty `provider` is `400`. API-key logins answer `unsupported` without starting the CLI. A CodeBuddy instance starts no CLI either: its `error` is `unsupported` (CodeBuddy Code cannot read the balance), and its `snapshot`, when there is one, is the last quota a refused request reported (`cached: true`). Error messages carry only what the gateway knows (program, exit status, JSON-RPC method and code), never CLI output. The authenticated HTTPS listener accepts a matching browser session or paired terminal on its configured IP or DNS name. On the direct listener, browser requests must come from the dashboard origin (on a keyless gateway exactly `http://<host>:<port>`, unless page and gateway are both on loopback), and a keyless gateway answers only requests addressed to a loopback or IP-literal host; on a non-loopback address, a request without `Origin` must also be `Sec-Fetch-Site: same-origin` or send `X-Liftgate-Client` (any value; the dashboard does) (`403 cross_origin_rejected` otherwise). Every response on the path, errors, `405` and `OPTIONS` included, is `Cache-Control: no-store` |
| `GET /api/telemetry/quota/estimates[?provider=<id>][&lookback_hours=<1–336>]` | Estimates each meter's `window_usd`, `remaining_usd` and `used_usd` from matched quota drops and API costs. See [Quota estimates](#quota-estimates) for sample selection and confidence. Never starts a CLI. Same origin, auth and `no-store` rules as `/api/telemetry/quota`. |
| `GET /api/telemetry/pricing`, `POST /api/telemetry/pricing` | per-1M-token prices of every model family (shipped defaults, scheduled changes, custom prices, and the catalog models each covers); post `{"key", "price": {"input", "cached_input", "cache_write", "cache_write_1h"?, "output"}}` to set a custom price or `"price": null` to restore the default |
| `POST /api/telemetry/context-capture`, `POST /api/telemetry/context-captures/clear` | toggle full-context capture and set its quota (`enabled`, `capture_failures`, `max_records`, `max_total_mib`), or delete every capture |
| `GET /api/telemetry/providers` | every provider with readiness (`ready` / `missing_credentials` / `disabled`), driver, default models, credential source (never the key), `launch_revision` (an opaque value that changes when the provider's driver, command, arguments, credential source, endpoint or effective proxy changes), `shares_sign_in_with` (the other instances that sign in to the same account: the same CLI login state, environment variable or stored key; only their IDs, never the credential) and `native_login` (whether `POST /api/telemetry/providers/login` can open the instance's official sign-in), plus the active provider and optimization policy |
| `POST /api/telemetry/providers/instances` | `{"driver":"agy_acp","provider_id"?:"agy-work"}`: creates an instance with driver defaults that signs in on its own (a CLI driver in its own state directory, an API driver with a key of its own) under `provider_id`, or a free ID that reuses no retained state directory; `201` with `provider_id`, `409 provider_exists` when the requested ID is in use or has retained state. Same origin and auth checks as the other provider mutations |
| `POST /api/telemetry/providers/{id}/fork` | `{"new_id"?, "display_name"?}`: copies the instance as `new_id` (default `<id>-fork`, then `<id>-fork-2`, …) signing in to the same account: the same login directory (for a built-in instance, the CLI's default state, saved as `"cli_default_state": true`), the same environment variable, or a copy of the stored key; `201` with `provider_id`, `404` for an unknown instance, `409 provider_exists` for a taken ID. Same origin and auth checks as the other provider mutations |
| `GET /api/telemetry/browser`, `POST /api/telemetry/browser`, `DELETE /api/telemetry/browser` | the browser that works for this gateway (Gemini App): `{"connected": "Microsoft Edge"}` or `null`. `POST` writes the extension to the state directory and answers `{extension, key, folder}`, with which the dashboard pairs it. The key is new each time, and the browser that first asks with it replaces the one before. `DELETE` ends the pairing. Both keep the same-origin guard of the other writes |
| `POST /api/browser/next`, `POST /api/browser/report` | for the paired extension alone, which sends its key in `X-Liftgate-Browser` (`401` otherwise; a gateway key does not stand in): the next job, or `204` after 20 seconds without one, and what came of it, answered with whether it is still wanted |
| `POST /api/telemetry/providers/login` | `{"provider_id":"agy-2"}`, or `{"driver":"codex_app_server","provider_id"?:"codex-2"}` for a new instance, with `method` (`cli_oauth` default, `cli_device_code`, `api_key`, `env_var`), `upstream_provider` (Pi and Oh My Pi: the provider `pi auth login` / `omp login` signs in to, default `google-ai-ultra`; Grok: `grok` or `cursor`; CodeBuddy: `internal`, `external`, `iOA` or `selfhosted`), `api_key` (write-only, held in memory) and `env_var`. The gateway runs the sign-in itself, headless: the official CLI sign-in on a pseudo-terminal no window shows (`agy acp --login` with the instance's directory as `HOME`, `codex login [--device-auth]` in its `CODEX_HOME`, `grok login --oauth\|--device-auth` in its `GROK_HOME`, `pi auth login <provider> [--api-key\|--no-browser]` or `omp login <provider>` in its `PI_CODING_AGENT_DIR`), CodeBuddy's ACP `authenticate` (its sign-in page is the session's `auth_url`), Grok Bot's browser sign-in, or a key. A new instance is created only once the sign-in succeeds (the agy ACP model catalog or `agy usage --json` / `codex login status` / `grok whoami` / `pi auth check` / `omp models` must confirm it, a session CodeBuddy opens for CodeBuddy, and for agy a new, empty home must start signed out before and after the sign-in), then the instance is tested and disabled when the test fails. Answers `202` with `session`, `provider_id` and `new_instance`; `409 provider_exists` when a new instance's ID is taken; `400` for an invalid Pi or Oh My Pi provider or an `env_var` sign-in without a variable. Requires `X-Liftgate-Client: dashboard` and either the local loopback dashboard with matching `Origin` and gateway authentication, or a verified browser session on the configured [HTTPS origin](#authentication). Paired terminal credentials cannot start a provider sign-in. Profiles with a custom launch command, arguments, proxy, endpoint or state path may get `422` and must use `lg provider login`; an instance that holds an API key can still ask for its CLI's own sign-in. A second launch within five seconds, while the last one runs, is `429` |
| `GET /api/telemetry/providers/login/{session}`, `POST …/login/{session}/input`, `DELETE …/login/{session}` | where a sign-in stands (`no-store`): `{provider_id, driver, new_instance, state, message?, updated_at_unix_ms, method?, upstream_provider?, auth_url?, device_code?, prompt?, notices?, metrics}` with `state` `waiting` / `signing_in` / `testing` / `ready` / `disabled` (signed in, but the test failed) / `failed` / `cancelled`. `auth_url` is the link the CLI printed (`https://`, or `http://` on a loopback host), `device_code` its one-time code, `prompt` (`{seq, kind: auth_code\|text\|secret\|select, message, placeholder?, allow_empty, options?}`) what it asks, `notices` what it said with links (terms, how the sign-in goes) and `metrics` the phases so far. `POST …/input` (`{prompt_seq?, value}`) answers the open prompt, in memory only; `409` when the session is not running here, `429` when answers pile up, `413` for a value over 16 KiB (so is a start request's `api_key`). `DELETE` cancels it: the CLI and everything it started stop, a new instance is never created and the login directory its run made is removed (by that run as it stops; `DELETE` answers once it has, waiting up to 5 s); from `testing` on (reported before the instance is saved), `DELETE` answers the session as it stands. A `testing` session whose run ended with the gateway reads as `saved_unverified` once no test could still be running (10 minutes). Same origin and auth checks as the other provider mutations |
| `GET /api/telemetry/providers/login-metrics` | how recent sign-ins went (`no-store`): totals by outcome, `success_rate_bps` (of the ones not cancelled), median and p95 duration, average time to the first link or prompt and to the test, breakdowns by driver, upstream provider, failure stage and failure kind, and the last 200 attempts with their phases. Never a credential; diagnostics are redacted. Same origin and auth checks |
| `GET /api/telemetry/providers/pi-catalog[?provider_id=<id>]`, `POST /api/telemetry/providers/pi-logout`, and the same two under `omp-catalog` / `omp-logout` | the providers `pi auth login` (or `omp login`) signs in to (name, category, whether it takes an account sign-in, a device code or a key, its key variable), whether the host can run the CLI (`installed`; when it cannot, `setup`: the `pi` and Node.js versions found against the ones Pi needs, whether `omp` is installed, and the commands that install each), and for an instance (`provider_id`) the providers it is signed in to (`connected_providers`, from the models it lists); the logout (`{provider_id, upstream_provider}`) runs `pi auth logout <provider>` in the instance's agent directory, or signs every account of the provider out through `omp --mode rpc` (`404 logout_failed` when it stores no sign-in of that provider: a key from its environment or configuration is not one), and answers the providers still signed in. Same origin and auth checks |
| `GET /api/telemetry/providers/cli-setup?driver=<driver>[&provider_id=<id>]` | whether the CLI `driver` runs is on the gateway host (`codex_app_server`, `grok_acp`, `codebuddy_acp`, `pi_rpc`, `omp_rpc`; anything else is `400 unknown_cli_driver`), found where the provider looks for it (`installed`, `path`; an instance's `configured_command` first), `found_off_path` when it is only in a directory installers use that is not on the gateway's `PATH` (npm's global directory as `npm prefix -g` gives it; a Pi there only when new enough), `host_path` when an instance's `configured_command` is missing (for Pi, also too old) but the provider would find the CLI without it (on `PATH`; for Pi and Oh My Pi also where their installers put it), when it is not there, the install commands its publisher documents (`plans`, else empty: `{method: npm\|bun\|brew\|script, command, blocked}`, `blocked` `null` when the host can run it, with what the host lacks for each, `{kind: missing, program}` or `{kind: node_too_old, found?, needed}`, the runnable ones first), `can_install` for managed installs (a loopback listener reached by a loopback `Host`), optional `terminal` (`posix`, `cmd`, `powershell`, `pwsh` or `null`) for prefilling a missing CLI command on an eligible dashboard. This hint grants no access. The terminal still requires its own grant. The response also includes the proxy a managed install goes through (`proxy`: `{source: liftgate\|environment\|direct\|unset, host?}`, `unset` when none is set and the installer's own settings apply, never a user or password), the current install of this CLI (`job`), and for Pi and Oh My Pi the `pi-catalog` `setup` (`pi_setup`). Same origin and auth checks; `no-store` |
| `POST /api/telemetry/providers/cli-install`, `GET …/cli-install`, `DELETE …/cli-install` | `{"driver", "method", "provider_id"?}` runs that plan's command as shown, in `bash -o pipefail` (else `sh`) or PowerShell, with stdin closed, in a session and process group of its own (no terminal: an installer that asks for a password, such as `sudo`, fails rather than waits), for at most 15 minutes, with npm set to log each download (`npm_config_loglevel=http`) and without the gateway's key and shutdown token, the providers' key variables (`OPENAI_API_KEY`, …) or the variables instances read their keys from; in PowerShell the command's exit code decides, as npm's log on stderr does not fail it. Downloads go through the proxy of the instance (`provider_id`), else the default proxy (set in `HTTP(S)_PROXY`, `ALL_PROXY` and npm's proxy settings); an instance set to connect directly goes direct (those variables removed, npm's `proxy` and `https-proxy` set to `false`, `NO_PROXY=*`, and for a PowerShell script its web proxy cleared); else the proxy the gateway's environment names (set in all those variables); with none, the environment is left as it is and the installer's own settings apply. A PowerShell script install uses the proxy as its web proxy, with the user and password in the address (one written without a scheme, `host:port`, is an `http://` one): Windows PowerShell 5.1 and PowerShell 7.0–7.1 take only an `http://` proxy and PowerShell 7.2 and later also `socks4`, `socks4a` and `socks5`; for any other it exits 1 before downloading. The proxy's address, its user information, and its user and password on their own (of 3 characters or more) are replaced in its output; its host and port may show. Answers `202` with `job`: `{id, tool, method, command, state: running\|succeeded\|failed\|cancelled, stage: checking\|downloading\|verifying\|extracting\|testing\|installing, percent?, proxy, log (its last 40 lines), started_at_ms, finished_at_ms?, elapsed_ms (by the gateway's clock), installed_path?, on_path, failure?}` (`failure`: `{kind: spawn\|exited\|timed_out\|lost\|not_found, code?}`); once the command succeeds the gateway looks for the CLI again: `succeeded` with `on_path: false` when it is only in a directory off the gateway's `PATH`, `failure: {kind: not_found}` when it is nowhere. `409 install_running` while another install runs, `409 install_blocked` or `no_shell` when the host cannot run the plan, `400 unknown_cli_driver`, or `unknown_install_method` for a method the CLI has no plan for. Requires a loopback `Host`, an `Origin` equal to `http://<Host>` and `X-Liftgate-Client: dashboard` (else `403`), and gateway auth; `422 install_on_the_host` when the listener is not a loopback one. `GET` answers the current or last install (`{"job"}`, `no-store`); `DELETE …/cli-install?id=<job id>` (`id` is a UUID, unique across gateway restarts) (from any dashboard that may read it) asks that install to stop, with every process it started, and answers at once (`{"cancelled"}`, `false` when it is not the running one; `400 missing_install_id` without `id`); `GET` shows `cancelled` once they are gone. Same origin and auth checks |
| `POST /api/telemetry/providers/active` | `{"provider_id"}`: the preferred instance, which the default graph hands models no instance serves and launchers take their default model from (rejects unknown or disabled providers; running sessions keep theirs) |
| `POST /api/telemetry/providers/test` | `{"provider_id"}`: live probe that checks the sign-in too: an agy instance must start a session, Codex and Grok instances signed in through their CLI must be signed in according to `codex login status` / `grok whoami --format json`, and the endpoint of an API instance, or another server of a Codex instance, must answer with its key. `200` with `latency_ms`, `models_discovered`, `endpoint` or `binary`, or `502` with a stable `kind` (`missing_credentials`, `authentication_failed`, `signed_out`, `session_failed`, `unreachable`, `binary_not_found`, …) and `error` |
| `POST /api/telemetry/optimization` | `{"mode": "optimized" \| "passthrough"}` or `{"policy": {…}}`: global optimization policy |
| `GET /api/telemetry/providers/{id}`, `GET /api/telemetry/provider-templates` | one provider's editable profile, `has_stored_key` and live model catalog (never the key); default profiles per driver |
| `POST /api/telemetry/providers/upsert`, `POST /api/telemetry/providers/remove`, `POST /api/telemetry/providers/enabled` | create or replace a provider (`{"profile", "api_key"?, "create"?}`; `api_key` is write-only and `""` deletes it. A key does not follow to another server: when the edit names another driver, or another endpoint for a Codex instance, a stored key is forgotten, and the variable the instance had counts only with an `api_key` of `""`), delete a custom / reset a built-in provider (`{"provider_id", "purge"?}`; `purge` also deletes the instance's own state directory `~/.liftgate/providers/<id>` once its backend has stopped, never a symlink, a directory the person chose or one another instance signs in with; `state_dir` reports `{"path", "outcome": "deleted" \| "kept" \| "shared" \| "custom" \| "failed", "shared_with"?}` or `null`), enable or disable one. Browser requests must be same-origin |
| `POST /api/admin/providers/reload` | re-read `providers.json` / `credentials.json` after an out-of-process edit (`lg provider` calls it). Local sign-in clients may pass `?signed_in=<provider_id>` to retire cached quota, sessions and the agy catalog for that CLI account. The reply echoes `signed_in` on supported gateways. |
| `POST /api/admin/agy/prepare-login` | Managed daemon owner only. Releases idle agy workers for a local terminal sign-in when all worker slots are occupied. Active turns or suspended tool calls can return 409. |
| `POST /api/admin/shutdown` | graceful shutdown for managed background daemons (requires `x-liftgate-shutdown-token`) |

For a task whose route graph rewrites the model, `route_model` is the name
presented to the graph. `requested_model` is the name sent to the provider
adapter and `resolved_model` is the model it selected.

Captured image parts use `media_type` for the format sent to the provider. If
the original request specified a different format, `declared_media_type` records
that label even when the image exceeded the capture preview limit.

When splitting a dashboard quota read into separate requests per provider,
include `background=1` on `GET /api/telemetry/quota`. This applies the same
discovery rules as an unfiltered read, even with `refresh=1`. An untouched
template can return a cached observation without launching a CLI. An explicit
read for one provider can still start its CLI.

For Claude Code the gateway reads the official CLI's status line during
turns. `last_windows` holds the last reported `five_hour` and `seven_day`
meters, each with its own `sampled_at_unix_ms` when known. Missing windows
do not advance the other timestamp. A reset removes that meter from the
live `snapshot`. A past reading stays in `last_windows` for display, even
when both windows have ended and there is no live snapshot. It cannot block
a turn or contribute another cost sample. A cold read may check the selected
CLI login before displaying private readings. `cache_only=1` never starts
a CLI. Neither read sends an inference request.

## Cache write duration

Claude reports writes in `usage.cache_creation` for Messages and
`usage.input_tokens_details.cache_creation` for Responses. The two optional
counts are `ephemeral_5m_input_tokens` and `ephemeral_1h_input_tokens`.
They describe the existing write total. Responses includes reads and writes
in `input_tokens`, while Messages reports uncached input separately.

In the usage ledger, `cache_write_5m` and `cache_write_1h` are subsets of
`cache_write`. Subtract both from the total to find writes of unknown duration.
Older records keep their original total and price. Explicit hourly writes use
the model's `cache_write_1h` rate when provided. All other writes use
`cache_write`, including custom price lists without a separate hourly rate.
The dashboard shows an API-equivalent estimate for subscription sessions.

## Quota estimates

Each meter uses the same instance, quota group and reset window for each pair of samples.
Groups that cannot be mapped to models alongside other groups have no estimate.
`window_usd` is `observed_usd / observed_fraction`. The latest remaining share splits it into
`remaining_usd` and `used_usd`. Usage outside Liftgate can affect accuracy.

By default each meter starts with 7 days of samples. It uses up to 14 days of retained
history if that restores a missing estimate or lets it rely entirely on fully priced spans.
An explicit `lookback_hours` fixes the range, including when set to 168. Each meter reports
its own `lookback_ms`. The report's `lookback_ms` is the longest of those ranges.

- `observed_fraction`, `observed_usd`, `windows` and `intervals` describe the selected sample spans. Fully priced spans take priority. A drop with no matching priced cost contributes nothing. Small rebounds within a window cancel earlier drops before spans are selected.
- `confidence` is `none` below 3% of a window, `low` from 3%, `medium` from 10% and `high` from 30%. If fully priced spans fall short, the gateway also uses spans with partial pricing. A positive `mixed_intervals` counts those spans. Only known costs are included, so the estimate may be low and confidence is capped at `low`.
- `unpriced_calls` includes calls in skipped spans. A quarter-hour usage bucket counts once per meter even if several samples overlap it. `unpriced` means the gateway saw unpriced calls but could not match priced cost to a drop. Neither `none` nor `unpriced` supplies a window estimate.
- `window_spend_usd` and `last_hour_usd` include all known costs since the current window began and over the past hour respectively, independent of sample selection. `last_hour_unpriced_calls` counts missing prices in that hour. The dashboard predicts exhaustion only when the estimate uses fully priced samples and the last hour has no unpriced calls.

## Reported tool activity

The dashboard snapshot and event stream expose `tool_transport` on each
active and recent task. Tool call records retain the same field. It describes
how the request exposed client tools, even if the model only returned text.

| `tool_transport.kind` | Meaning |
| --- | --- |
| `mcp` | A loopback MCP session or a Grok Bot desktop MCP plugin, including resumed calls |
| `xml_fallback` | XML instructions and nonce-delimited calls. The accompanying `reason` can be `mcp_disabled`, `listener_unavailable`, `desktop_plugin_unsupported`, `desktop_plugin_failed`, `session_without_plugin`, `chat_only` (Gemini App, whose chat has no other channel) or `unknown` |
| `native` | The provider's built-in interface for client tools |
| `none` | The request exposed no client tools |
| `unknown` or missing | The request ended before selection or the record predates this field |

XML tasks include `xml_fallback` counters. The gateway totals appear in
`metrics.xml_fallback`. The counters track `turns`, `calls`, `duplicates`,
`truncations`, `recovered_envelopes`, `dropped_tails`, `corrections` and
`aborts`. The `calls` count includes distinct valid calls parsed before a
batch was withheld. Use the tool call records to check actual delivery.

A task may include `orchestrator_mode` even when the model made no orchestrator call. In `GET /api/telemetry/tool-calls`, `route: "provider_hosted"` describes work the provider performed itself. Repeated progress, result and completion frames update the same record within the turn. A provider that omits start time or result content can leave the duration or output absent. A pending call left without a final report becomes `abandoned` when the turn ends. The gateway only keeps selected display fields under the normal retention limits.

For a Claude Code MCP round trip, a completed HTTP response with
`stop_reason` set to `tool_use` hands the client a tool call. The client
returns the result in a subsequent request. While the gateway holds a
session for that batch, the record contains `client_wait.parked_at_unix_ms`
and `client_wait.deadline_unix_ms`. The deadline reflects the configured
idle limit and the MCP channel lifetime. An earlier disconnect can end
the wait. Use the record's status and revision to determine the outcome.

- `pending` means the gateway is waiting for a matching client batch.
- `abandoned` with `client_wait.released_at_unix_ms` means the gateway
  released the session without a verified result. Execution on the client
  is unknown. A missing output size or duration gives no evidence of success.
- `ok` or `error` with `result_task_id` links the request carrying the verified
  result. If the record also has `released_at_unix_ms` under `client_wait`,
  the gateway accepted a late batch after an idle timeout. Only an eligible,
  single-use history handoff can make this transition. A disconnected bridge
  cannot authorize it.

Poll the incremental tool call endpoint when `tool_call_telemetry.revision`
changes in the event stream. A release can change the revision even if the
client sends no further requests. The tool ledger is in memory and restarts
with the process.

For recognized CodeMode scripts, `nested_tool_sites` maps tool names to static call-site counts. The field is optional. These counts are separate from the calls that reached the gateway.

In a captured agy turn, `payload.injected_system` can include a
`progress_reminder` alongside an MCP result. Its bytes count toward
`payload.upstream_wire.forwarded_system_bytes`. The client tool output and
`tools_delta_xml` keep their original contents.

## Local dashboard assistant

`POST /api/assistant` is a control route of the embedded dashboard. It requires a
loopback listener, its matching HTTP origin, `X-Liftgate-Client: dashboard-assistant`
and normal gateway authentication. It is excluded from the public MCP catalog.
`inspect` discovers clients. `run` streams a native turn (SSE) with the selected
`harness` and `model`, a `segment` UUID, `resume`, `prompt` and explicit
`access: "native"`. `history` supplies a requested page for a pending history event
using its one-use `id`. See [native access and session storage](architecture.md#dashboard-assistant).

The assistant's temporary MCP endpoint adds three read operations to the gateway catalog.

| Tool | Purpose |
| --- | --- |
| `liftgate_diagnose` | Correlate recent failures, traces, context and tool errors without an ID. Pass `task_id` for a particular request. |
| `liftgate_assistant_history` | List earlier turns of the active topic, newest first. Read a particular `turn` or continue at `next_offset`. |
| `liftgate_read_result` | Read a large result by `result_id` and optional JSON Pointer `path`. Follow `next_offset` for 16 KiB pages. The turn holds up to 12 results and 64 MiB in total. |

## Providers

Requests run on the instance a route graph picks. The graph is chosen in this
order: an explicit target, the session's tuned graph, the graph the session was
moved to, the graph its harness is bound to, then the default graph
([guide](providers.md)).

| Selector | Example | Effect |
| --- | --- | --- |
| Route prefix | `POST /p/openai/v1/responses` | provider `openai` with its default optimization |
| Route prefix with mode | `POST /p/anthropic@passthrough/v1/messages` | provider and optimization preset |
| Mode only | `POST /p/@passthrough/v1/responses` | pinned or active provider, `passthrough` |
| Route prefix, route graph | `POST /p/route:coding/v1/responses` | route graph `coding` (see below) |
| Header | `x-liftgate-provider: gemini` | same as a route prefix; a `/p/<spec>` instance or graph wins over it |
| Launch scope | `POST /l/codex/l1a2b3/v1/responses` | the request continues as `/v1/responses` with `x-liftgate-launch: codex/l1a2b3`: its harness and launch are known (launchers use it) |
| Header | `x-liftgate-optimization: passthrough` | overrides any route mode |

An unknown provider or malformed spec returns `404`; a disabled provider
`400` (`provider_disabled`). Upstream `429`s are returned as `429` on the
requested model; Liftgate never retries on another instance or model, except
along a transition a route graph names.

A `route:<id>` spec names a route graph instead of one instance. The graph
picks the instance: a pool by weight, priority, load or quota, keeping a session
on the member it got; a chain falls to its next stage when an attempt fails
before its first byte with a class the stage's condition names. A model no
instance of the graph serves goes to its preferred instance (or `404
model_not_found` when the graph rejects unknown models); `503
no_eligible_instance` when nothing can take the request. An unknown graph is
`404 route_not_found`.
`/p/<spec>/v1/models` and `/p/<spec>/v1/codex-models` list that provider's
models. Native version probes have a shared four-second wait for CLI discovery
and live provider catalogs. If discovery is still pending, Liftgate builds the
response from cached and configured models on that route. When a provider
finishes signing in or refreshing its model list, query the catalog again.

## Routing API

Everything about routing is an operation of the routing API. `GET /api/guide`
lists every operation with its MCP tool, `GET /api/guide/<topic>` explains one
area in Markdown (`overview`, `routing`, `changesets`, `sessions`,
`self-tuning`, `traces`, `instances`, `mcp`, `host`, `errors`), and
`GET /api/openapi.json` describes every operation; `/llms.txt` points at them.
Reads need the gateway key when it has one; writes also keep the dashboard's
same-origin check. Send `X-Liftgate-Client: dashboard | cli | agent` so
commits name their author.

| Endpoint | What it does |
| --- | --- |
| `GET /api/routing`, `GET /api/routing/history` | the whole picture (revision, default graph, graphs, harness bindings, cooldowns, open changesets, latest commits); the commit history |
| `GET`/`PUT /api/routing/settings` | whether an agent's commit waits for a person: `{"agent_commits": "direct" \| "review"}`. Only the dashboard or the CLI can change it (`403 person_only`) |
| `GET /api/routing/events` | routing changes as server-sent `routing` events: commits, drafts opened, edited, submitted for review, committed or dropped, settings and fragments |
| `GET /api/routes`, `GET /api/routes/{id}`, `…/catalog`, `…/revisions[/{rev}]`, `…/diff?from=&to=` | graphs; one graph in effect (`ETag: "r<revision>"`, `If-None-Match` answers `304`); the models it serves and each instance's share; saved revisions; how it changed between two revisions |
| `GET /api/harnesses` | each harness, its binding, the graph it uses, its launchers and sessions |
| `POST /api/changesets` | open a draft: `{"scope": "config"}` or `{"scope": {"session": "ses_… \| self"}}`; `"from": {"route", "revision"}` opens it on a kept revision of a graph (a rollback, committed like any change) |
| `GET /api/changesets[/{id}]`, `DELETE /api/changesets/{id}` | open drafts; one draft with its validation (`ETag: "v<version>"`); drop one |
| `POST /api/changesets/{id}/ops`, `…/undo`, `…/redo` | edit the draft (`{"ops": [...]}`, all or nothing; `If-Match: "v<version>"` applies it only to that version, `412 precondition_failed` otherwise, `409 changeset_busy` while the draft is being committed); undo or redo a batch |
| `GET …/diff`, `POST …/validate`, `POST …/simulate`, `GET …/catalog[?route=]` | what changes (and a `conflict` when others committed since); errors and warnings; the trace an imagined request would get (`{"model", "harness", "failures": [{"instance", "error"}]}`); the models the draft graph would serve |
| `POST …/commit` | apply the draft: `{"message", "apply": "next_user_turn" \| "next_request", "rebase", "expect_version"}`; `409 conflict` when the configuration moved on, `422 invalid_draft` with the report, `412 precondition_failed` for another version; `202` with `awaiting_review` when an agent's commit waits for a person |
| `POST …/save-as` | save a session draft's graph as a graph of its own (`{"id", "name", "switch_session", "bind_harness"}`) |
| `GET /api/sessions[?harness&route&instance&active&launch&limit]`, `GET /api/sessions/self`, `GET /api/sessions/{id}`, `…/traces`, `POST …/end` | sessions; the caller's own (by `x-liftgate-launch`); one session's routing; its traces; end it |
| `GET /api/traces[?session&route&instance&status&before_ms&limit]`, `GET /api/traces/{id}`, `GET /api/traces/stream`, `GET /api/traces/stats[?route&window_ms]` | route traces: the graph and why, every pool and chain decision, attempts and moves; live as server-sent `trace` events; failed attempts by error class and instance (a day by default) |
| `GET /api/fragments`, `GET`/`PUT`/`DELETE /api/fragments/{name}` | the fragment library: pieces of graphs to paste by name (`{"description", "fragment"}` or `{"from": {"route", "nodes"}}`; at most 64). Saving one never changes routing; `paste` takes `library: <name>` |
| `GET /api/instances`, `DELETE /api/instances/{id}/cooldowns[?model=]` | instances as routing sees them (readiness, automatic membership, models, requests in flight, cooldowns, whether the CLI runs, instances on the same account; `?models=true` lists the model ids); end cooldowns |
| `GET`/`PUT /api/settings/default-model`, `GET`/`PUT /api/settings/proxy` | the model requests that name none get (`{"model", "force"}`; `404 model_not_found` when no ready instance serves it); the outbound proxy (`{"proxy": "http://…" \| null}`, credentials hidden in answers). Both take effect at once. The model is kept in `settings.json`, the proxy in `proxies.json` |
| `POST /mcp` | MCP (Streamable HTTP, JSON answers): the operations above as `liftgate_<operation>` tools (except changing the routing settings and the event streams), guide topics as `liftgate://guide/<topic>` resources, and the routing in effect as `liftgate://routes[/{id}]`, `liftgate://sessions/self/route` and `liftgate://sessions/{id}/route`; `lg mcp` bridges it to stdio |

MCP batches accept up to [`channel_capacity`](resources.md) messages,
including notifications. Larger batches return HTTP 413 before any call runs.
The gateway sends replies in order as one JSON array, one result at a time.
A batch of notifications alone returns HTTP 202. If the connection breaks,
check the state before retrying any operation that changes it. The stdio
bridge accepts up to 8 MiB per line, or 17 MiB for a single image call, including
the newline. JSON-RPC batches use inline images only. For local files, send a
single tool call per line. A single call can generate several images with `n`.

## Authentication

Loopback requires no key by default. Other listener addresses require a
configured API key. For the private API listener set `AGY_GATEWAY_API_KEY` and
send `Authorization: Bearer <key>` or `x-api-key: <key>`. Keep keys out of URLs.

For public access use [the separate HTTPS dashboard listener](remote.md).
It accepts the exact configured origin via a trusted TLS proxy. The public
shell and `GET /api/web/session` allow sign-in. Login and CLI pairing use
`POST /api/web/login` and `POST /api/web/pair`. Browser sessions use a
Secure, HttpOnly, SameSite=Strict cookie. Use the dashboard to trust a browser
for 30 days, sign out or revoke a device. Paired terminals use revocable
credentials and `POST /api/web/unpair`. Provider sign-in on that listener
requires an authenticated browser. Local administrative endpoints remain private.

### Host operations

Host routes require the actual loopback listener and a loopback Host header,
or a verified device on the HTTPS dashboard. The usual gateway key still
applies where configured. A public HTTP API listener cannot serve these
operations. A terminal additionally needs the short-lived
`X-Liftgate-Terminal-Key` header on every request, including reads and
closure. Issue it with `lg terminal grant` in a trusted TTY on the gateway host.
Never put this key in a URL, a command argument or an MCP message.

The guide, OpenAPI document and MCP guide use the verified HTTPS origin for
paired connections. The terminal operations in OpenAPI require a grant in
addition to the authentication method for that listener.

| HTTP route | MCP tool | Request and result |
| --- | --- | --- |
| `GET /api/host/metrics` | `liftgate_host_metrics` | One host sample shared for `interval_ms` |
| `POST /api/host/terminal` | `liftgate_terminal_open` | `{"cols":100,"rows":30}` returns `id` and `expires_at` in Unix seconds |
| `GET /api/host/terminal/{terminal_id}` | `liftgate_terminal_read` | `after` is the last byte cursor, initially 0. `wait_ms` defaults to 0 and is capped at 15000 |
| `POST /api/host/terminal/{terminal_id}/input` | `liftgate_terminal_input` | `{"data":"pwd\r"}` writes 1–8192 UTF-8 bytes. A carriage return sends Enter |
| `POST /api/host/terminal/{terminal_id}/resize` | `liftgate_terminal_resize` | `cols` 2–500 and `rows` 2–300, the same dimensions as open |
| `DELETE /api/host/terminal/{terminal_id}` | `liftgate_terminal_close` | End the shell and release its slot |

`timestamp_ms` is wall time. `cpu_percent` is host utilization across
`logical_cpus`. Subtract `memory_available_bytes` from `memory_total_bytes`
for used memory. Swap has `swap_used_bytes` and `swap_total_bytes`.
`disk_read_bps`, `disk_write_bps`, `network_rx_bps` and `network_tx_bps`
are bytes per second over monotonic time. Rates can be null on first read,
after a long gap or when counters are unavailable or reset. The sampler adds
per-device changes. A newly visible disk or interface needs two readings before
it contributes to the rate. An unplugged device contributes nothing. These numbers
describe the host visible to the service, independent of the gateway's resource limits.

A read returns `{data, next, dropped_bytes, end}` with up to 16 KiB of UTF-8
and terminal control sequences. Use `next` as the next `after`, even when
`dropped_bytes` reports a gap. Only one read per terminal may wait at a time.
A non-null `end` reports exit (with an optional code) or closure.
A full output buffer evicts the oldest text and keeps the shell running.
The gateway rechecks access before acting on input and returning output,
including a read that waited for new data.
The final page is available for up to 15 seconds, subject to authorization
and eviction when new sessions open. Close and revocation discard access.
Treat output as untrusted data. Never repeat uncertain writes automatically.

The same device must make all calls. A browser uses the dashboard's REST
client. A paired CLI uses the MCP endpoint or `lg mcp --terminal-key-file PATH`
with a private local file (mode 0600 on Unix). The bridge reads it once and
does not inherit a launcher scope. Normal launches have no terminal authority.
See [operator instructions](remote.md#host-monitor-and-terminal) and
[the agent guide](../crates/liftgate-api-catalog/guide/host.md).

### Resource limits

`GET /api/telemetry/resources` returns `active`, `next` and `restart_required`.
The [settings reference](resources.md) lists all fields. A same-origin dashboard
can `PUT` a complete replacement object with `previous` equal to the last
`next.saved` and `saved` containing only explicit overrides. An empty `saved`
restores automatic sizing. Writes require `X-Liftgate-Client: dashboard` and the
trusted local dashboard origin or a verified browser session on the HTTPS listener. A stale snapshot returns `409 resources_changed`,
invalid combinations return `422 invalid_resources`, and success returns the
updated status. Restart the service when idle to apply it.
At capacity, generation requests return HTTP 503 with `gateway_busy` (OpenAI)
or `overloaded_error` (Messages).

## Images

Use a signed-in Antigravity CLI with image generation enabled.
`GET /p/agy/v1/images/models` lists `nano-banana` when the instance can serve
images. This checks routing and configuration. Account access and capacity
are checked by the official CLI when it runs. The installed CLI selects the
[Nano Banana version](https://antigravity.google/blog/nano-banana-3/).

Only `prompt` is required. This example uses the local gateway with no key
configured. For other gateways see [Authentication](#authentication).
The gateway sends `x-should-retry: false` on HTTP errors after image
dispatch, including hosted calls in Responses. Turn off SDK retries as well.
A lost connection can hide a generation that already used quota.

```python
import base64
from pathlib import Path
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8787/p/agy/v1",
                api_key="local-agy", max_retries=0)
result = client.images.generate(
    model="nano-banana",
    prompt="A small white sailboat at dawn on a teal sea",
    quality="high",
    output_format="webp",
    output_compression=88,
    extra_body={"aspect_ratio": "16:9", "image_size": "1K",
                "style": "woodblock print", "negative_prompt": "lettering"},
)
Path("sailboat.webp").write_bytes(base64.b64decode(result.data[0].b64_json))
```

The Images endpoint accepts JSON. The same image controls are available on
the [local image tool](harness-tools.md#image-generation).

| Field | Default | Meaning |
| --- | --- | --- |
| `prompt` | required | Include composition, exact text, colors and font names. The prompt, style and negative prompt share 32,000 UTF-8 bytes. |
| `model` | `auto` | Choose an image model from the route. On agy, `gpt-image-1`, `gpt-image-1.5` and `gpt-image-2` are compatibility aliases for `nano-banana`. |
| `n` | `1` | 1–10 independent generations on the same instance. Limit of 16,777,216 delivered pixels per request. |
| `size` | `auto` | Exact output in `WIDTHxHEIGHT`, 64–4096 per side and at most 8:1 in either direction. |
| `aspect_ratio` | `auto` | `W:H`, e.g. `16:9`, `9:16` or `3:2`. Also accepts `aspectRatio`. |
| `image_size` | `auto` | Long edge of `512px`, `1K`, `2K` or `4K` (512, 1024, 2048, 4096 pixels). Aliases include `imageSize` and `resolution`. |
| `fit` | `cover` | Center crop with `cover`, pad with `contain`, or rescale the whole picture with `stretch`. |
| `reference_images` | empty | Up to 14 inline PNG, JPEG or WebP images as base64 strings or data URLs, 16 MiB encoded and 16,777,216 pixels total. No file reads or URL fetching through HTTP. |
| `style`, `negative_prompt` | omitted | Free text describing the visual style and elements to avoid. |
| `quality` | `auto` | Requested detail level, `low`, `medium` or `high`. Also accepts `standard` and `hd`. |
| `background` | `auto` | `opaque` flattens onto white. `transparent` requires actual transparency in the output and PNG or WebP. |
| `output_format` | `png` | `png`, `jpeg` (also `jpg`) or `webp`. |
| `output_compression` | `100` | JPEG or WebP encoding quality, 0–100. WebP at 100 is lossless. JPEG uses a minimum quality of 1. |
| `response_format` | `b64_json` | Inline output only. |
| `stream`, `partial_images` | `false`, `0` | SSE with `stream: true` sends one `image_generation.completed` per finished image. Incremental previews are unavailable. |
| `moderation`, `user` | `auto`, omitted | The provider's moderation applies. The optional client identifier is ignored. |

Explicit dimensions, aspect ratio and long edge must agree. Automatic
dimensions follow the source within the batch pixel budget. The gateway
passes composition, style, detail and references to agy as guidance. It
enforces final pixel dimensions and encoding locally. Upscaling cannot
add native detail. Unknown options such as `seed`, URLs for output and
unsupported combinations fail with HTTP 400.

JSON returns `created`, `data[].b64_json`, `size`, `background`, `output_format`
and reported token `usage`. Capacity and quota failures recognized by the CLI
surface as HTTP 503 and 429 respectively, or an error event on an open stream.
A batch stops on failure. Streamed images arrive as each one finishes, with
its own `output_index` and usage. An error after an image does not revoke
that result. Check usage before resubmitting.

### Images in Responses

Declare `image_generation` on an image-capable chat route. The chat model
chooses whether to draw and supplies the prompt. To require a picture, send
the following body to `POST /p/agy/v1/responses` with an available chat model.

```json
{
  "model": "gemini-4-carbon-high",
  "input": "Draw a red origami crane icon.",
  "tools": [{"type": "image_generation", "size": "512x512", "background": "transparent"}],
  "tool_choice": {"type": "image_generation"}
}
```

Read the base64 `result` on the `output` item of type `image_generation_call`.
Streaming includes the in-progress, generating and completed events plus
`response.output_item.done`. If generation fails after the item was added,
`response.output_item.done` closes the same ID and output index with
`status: "failed"` and `result: null`. The final `response.failed` includes
that item and the error. Set `stream` at the request level. The tool
accepts image model, visual and encoding controls. A hosted call generates
one image, separately from other tool calls. Use Images for batches.

With `action: "auto"` (default), the last user message's inline `input_image`
parts are references. If absent, an explicit `previous_response_id` can
supply the last image from a [stored response](#openai-responses) still in
the gateway's memory. Use `action: "edit"` to require a reference, or
`"generate"` to ignore references. Edits rely on reference-guided generation.
References follow the Images API format and pixel limits. Invalid references
return HTTP 400 before the gateway calls either model.
The planner and generator run on the same instance. For a separate
image provider in a chat client, use [the launcher](usage.md#generate-images-in-chat).

## OpenAI Responses

Base URL `http://127.0.0.1:8787/v1`.

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8787/v1", api_key="local-agy")
reply = client.responses.create(model="gemini-4-carbon-high", input="Hello")
print(reply.output_text)
```

- Tools: `function`, `custom` and `namespace` tools, plus Codex `local_shell`
  and `apply_patch`; the client runs them and sends the results back.
- Hosted tools include `web_search`, server-side page fetching for `open_page`
  and [image generation](#images-in-responses) on supported routes.
- Reasoning: the model's thoughts stream as reasoning summary events. When a
  client asks for `reasoning.encrypted_content`, it gets a fixed placeholder;
  the thoughts themselves are only in the summary.
- `instructions` and `developer` / `system` items become
  `<developer_instructions>` blocks in the prompt
  ([why](architecture.md#translate)).
- `previous_response_id`: a request can name the response that it goes on from,
  the last one or an earlier one, and send only what is new. Every provider gets
  the conversation up to there, also when another provider gave that response. If
  the request begins with the last messages of that conversation, unchanged and
  up to the named response, they count once. Everything else in it is new.
  The first `instructions` of a conversation stay in effect, and later ones are
  ignored. Liftgate keeps conversations in memory, except those of requests with
  `store: false`. The recent ones are also in `~/.liftgate/continuations.json` for
  after a restart, about 8 MiB and without pictures over 192 KiB. A response that
  it does not know returns `400 previous_response_not_found`. Leave the name out
  then and send the whole conversation. If the request has earlier turns itself,
  Liftgate answers from these and ignores a name that it does not know.
- `item_reference`: an input item can refer to a message or tool call of an
  earlier response by its ID, so that the client need not send it again. The Vercel
  AI SDK does this unless `store` is `false`. The model gets the stored item, as if
  the client had sent it. Liftgate keeps these items where it keeps the
  conversations, the recent ones for after a restart, about 4 MiB. In place of one
  that it does not have, the model gets a note. References to reasoning, web
  searches and generated pictures are ignored, as these items are themselves.
- `max_output_tokens`: HTTP providers (OpenAI, Anthropic, Gemini and compatible
  endpoints) get it as their output cap, lowered to the model's own output limit
  when the catalog lists one. It covers the whole response: a call after a
  gateway-local tool gets only what the calls before it left (none when that is
  less than the provider accepts: 16 tokens, or the Claude thinking budget the
  call before it carried plus 1024), and a response that reaches the cap ends `incomplete` (reason
  `max_output_tokens`). CLI providers keep their CLI's own limit. A response the
  upstream's content filter ended (OpenAI `content_filter`, Anthropic `refusal`,
  Gemini's safety stops) is `incomplete` (reason `content_filter`), cap or not. A response the
  upstream ends early keeps its reason even after a tool call, and no
  gateway-local tool continues it.
- `usage`: Antigravity runs the tool calls of one model step in sequence, so
  each can arrive in its own response. The first one reports the tokens of that
  step. The others report zero input and output, and `total_tokens` holds the
  context size. Chat Completions behaves the same way. Anthropic Messages has
  no total, so its later responses repeat the context size in
  `cache_read_input_tokens`. Skip the ones without uncached input and output
  when you add up cache reads. A hosted image in such a response reports the
  context as cached input next to its own tokens.

  On any provider, one response can take several model calls, for example when the
  CLI or the gateway runs a tool itself. Each call sends the conversation again, so
  `usage` describes the latest call, whose size tells a client when to compact. The
  usage ledger and the dashboard count every call, and so does `max_output_tokens`,
  so a response can end at that cap with fewer `output_tokens`. This holds for Chat Completions
  and Messages too. A provider that reports only a sum for the whole prompt is passed
  on as it is.

## OpenAI Chat Completions

In an OpenAI-compatible client, set the base URL to
`http://127.0.0.1:8787/v1` and choose a model from `GET /v1/models`.
To pin CodeBuddy, use `http://127.0.0.1:8787/p/codebuddy/v1`.
Use the gateway key if configured. A client that requires a key can use a
placeholder on a keyless gateway.

In the dashboard, open **Connect → Clients → OpenAI Chat Completions** to
copy the Base URL or the full POST endpoint. **Pick an instance and probe**
opens the streaming tester. Select the instance and model, copy their
settings and send a prompt with up to 16 images to check the route. Probes
request up to 1024 output tokens. **Pass through all images** adds
`@passthrough` to the copied URLs and the probe without changing the
instance defaults. The dashboard drops the attachments after sending.
After an image probe, **Test text only** in the model list sends just a
greeting. Reattach images in **Probe** to retest vision. Probe results
and task links stay with the selected gateway. The gateway's normal
capture settings still apply.

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8787/v1", api_key="local-agy")
reply = client.chat.completions.create(
    model="gemini-4-carbon-high",
    messages=[{"role": "user", "content": "Hello"}],
)
print(reply.choices[0].message.content)
```

Send the conversation in `messages` on each turn. System and developer messages,
text parts, inline `image_url` data URLs, function and custom tools, assistant
`tool_calls` and `role: "tool"` results use the same execution path as Responses.
Chat defaults to `store: false`. Telemetry counts these turns as Responses.

- **Screenshot batches.** The default media policy forwards the latest 10
  images. For clients such as Dayflow that send more in a single batch, use
  `http://127.0.0.1:8787/p/codebuddy@passthrough/v1` (replace `codebuddy` with
  your instance) or turn off [media retention](providers.md#optimization-modes). Choose a vision
  model. The gateway does not download remote image URLs.
- **Streaming.** With `stream: true`, read `choices[0].delta` until `[DONE]`.
  Set `stream_options.include_usage` to get a final usage chunk with empty
  `choices`. If the stream fails, handle the error record as a failed turn.
- **Tool choice.** A named choice exposes only the selected client tool. See
  [tool selection across providers](harness-tools.md#explicit-tool-choice).
  For Chat Completions, Liftgate also checks returned names, tool types
  and call counts. A mismatch produces `tool_choice_mismatch` (HTTP 502 or a
  stream error).
- **Function schemas.** Chat functions default to `strict: false`. With
  `strict: true`, a native OpenAI Responses HTTP upstream receives the original
  schema and enforces it. Other drivers return HTTP 400 for strict functions.
  This option is separate from JSON formatting of the assistant's text.
- **Limits.** `max_completion_tokens` (or `max_tokens`) follows the Responses
  output cap above. `response_format` supports `text`, `json_object` and
  `json_schema`. JSON formats add prompt instructions and do not enforce a
  schema. The Responses path accepts `temperature` and `top_p` but does
  not forward them to providers. Reasoning effort depends on the model.
- **Unsupported requests.** Multiple choices (`n` other than 1), audio output,
  log probabilities, custom stop sequences and legacy `functions` return HTTP
  400. Use `tools` for function calls and Responses for hosted web search.

This endpoint accepts Chat Completions from clients. An OpenAI-compatible
HTTP **upstream** still needs to support Responses.

## Anthropic Messages

Base URL `http://127.0.0.1:8787` (the SDK adds `/v1/messages`).

```python
import anthropic

client = anthropic.Anthropic(base_url="http://127.0.0.1:8787", api_key="local-agy")
reply = client.messages.create(
    model="gemini-4-carbon-high",
    max_tokens=1024,
    messages=[{"role": "user", "content": "Hello"}],
)
print(reply.content[0].text)
```

- Extended thinking, parallel `tool_use` / `tool_result` and image input.
- Built in: `web_search_20250305` and `web_fetch_20250910`; fetches refuse
  private and loopback addresses.
- Claude Code titles use the configured title model. Classifiers and recaps use
  the fast model selector ([model routing](architecture.md#model-routing)).

## Models

Use any ID from `GET /v1/models`, such as `gemini-4-carbon-high` or
`gemini-3.8-flash-low`. An unknown or generic name (for example a client's
built-in default) maps to `--default-model`. The catalog reports a
500,000-token context window (`auto_compact_token_limit = 425,000`) for
`gemini-*` models, 200,000 / 170,000 for Claude models, and 128,000 / 110,000
for `gpt-oss*` models.
