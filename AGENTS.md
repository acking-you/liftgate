# Working on Liftgate

Find the owning crate in the [workspace map](docs/architecture.md#workspace). Read its implementation and the relevant contract below before changing behavior. Keep the change local to that owner. Do not copy the workspace inventory, version numbers, or subsystem walkthroughs into this file.

## Rust and tests

- Before editing Rust, read and follow [the Rust guide](docs/2026-11-09-RUST.md). Prefer a focused workspace crate for a new subsystem, adapter, coordinator or TUI screen; use a module for trivial or inseparable code. Keep dependencies one-way and shared types below their consumers.
- No `unwrap()`/`expect()` on fallible paths, raw slice indexing in long-running server code, `#[async_trait]`, bare `#[allow]`, unbounded external buffers, or non-cancel-safe `select!` arms.
- Rust and web tests are limited to [the six core contracts](docs/2026-11-09-RUST.md#tests-and-lints): gateway wire translation with tools/MCP, routing and failover, one fake-peer turn per provider family, auth and isolation, reversible edits to user files, and download integrity. Extend an existing fixture first. Remove unused helpers. Do not add tests for help text, formatting, layout, parser details or every individual fix.

## Legitimacy & security boundary

- Talk to Antigravity **only** through the official `agy acp --process-per-session --dangerously-skip-permissions` JSON-RPC 2.0 interface over `stdio`, plus the official read-only `agy usage --json` for plan quota (no model turn; signed out it fails, where `agy -p /usage` would open a sign-in).
- Reach every other provider only through its public API with a key the user supplies, or through its official CLI server (`codex app-server`, `grok agent stdio`, `codebuddy --acp`, `pi --mode rpc`, `omp --mode rpc`) under that CLI's own login. Grok Bot is the one exception (next rule).
- **Grok Bot exception.** Grok Bot has no public API, so liftgate reaches it as a provider like the others the way the Grok Bot desktop app does: `aiserver.v1.GrokBotService` (Connect RPC on `api2.cursor.sh`), with the protocol read from the app's shipped JavaScript, the person's Cursor sign-in taken from where the app keeps it, and the client headers the app sends.
- Keys come from an environment variable or the owner-only `0600` `credentials.json` vault, which only `liftgate-provider-registry` reads and writes. They never go on `argv` (the `curl` transport reads its config from `stdin`) and are never returned by any API or log.
- **Never** reverse-engineer closed binaries, inspect internal credential stores, or bypass authentication gates, except as the Grok Bot exception allows.

## Before changing a subsystem

### Provider lifecycle and credentials

Read [Providers](docs/providers.md#managing-providers) and [Process supervision](docs/architecture.md#process-supervision).

- Run stateful provider children in `isolated_session_cwd`, never the gateway working directory. Use `liftgate-process-group` for process-tree cleanup, including cancellation and panic.
- New instances get isolated state and credentials. Clear inherited credential variables; only explicit forks share sign-in. Never read, copy or move agy credentials. Use the same isolated home for sign-in, usage and turns; refuse login if isolation is impossible. Verify a new home is signed out first.
- Use the registry and its cross-process lock for provider, credential and proxy writes. Fail on corrupt config or lock failure. Resolve proxies in order: forced direct, saved proxy, instance URL, default. Retain a masked password only for the same scheme, host and port.
- Keep dashboard login answers in memory and scrub echoes. Verify sign-in before saving; refresh only that instance. Serialize cancellation with saving. Let the sign-in owner clean up; only use orphan cleanup when `wait_for_owner` returns a record. Recheck directory ownership under the claim lock before removal so a late callback cannot delete a same-ID retry’s directory. Purge only unused, unshared, gateway-created directories belonging to the removed ID. Preserve symlinks and user-selected paths; reset built-ins.
- Only built-in Grok Bot and its forks may use desktop sign-in; never refresh that login. Other Grok Bot instances use their own browser sign-in and registry-managed credentials.

### Prompts, tools and sessions

Read [Translation and session reuse](docs/architecture.md#translate) and the [provider-specific rules](docs/providers.md#built-in-providers).

- Put caller instructions in `<developer_instructions>` message blocks, never agy system metadata. Strip billing noise; normalize volatile harness context only for prefix hashing. Require harness-specific evidence before rewriting prompts.
- Send warm deltas, tool updates and model switches without replaying history. Match `/compact` before retiring the old session. Persist only cleanly completed ACP sessions; resume a matching provider and prefix or rebuild cold. Auxiliary turns follow routing but never bind, mutate or evict primary sessions.
- The harness owns tools and workspace access. Pi and Oh My Pi require authenticated, acknowledged `/lg_sync`; Oh My Pi registers host tools separately. Keep provider-side extras and automatic retries off without modifying user settings. Escape prompts that could execute commands or expand files. Reject unavailable explicit `provider/model` IDs rather than silently substituting a model.
- Preserve native continuation IDs, custom tool types, Gemini thought signatures and Anthropic signed thinking. Derive Anthropic thinking/effort/tool options from model capabilities, not history. Bound stream buffers and require a terminal event. A preview is not a final answer.

### Routing, usage and quota

Read [Route graphs](docs/providers.md#route-graphs) and the [Routing API](docs/api.md#routing-api).

- Resolve path before header, then tuned session graph, moved session graph, harness binding and default graph. An explicit instance pins it. Honor existing bindings and the committed activation boundary. Drafts never affect traffic. Reject stale versions; MCP authors are agents even with client headers. Enforce review mode for non-human commits.
- Keep graph expansion bounded and acyclic. Preserve model-group membership and stage order. Automatic pools require user selection, stored credentials or verified sign-in, not merely a discovered executable or environment key. Reject disabled instances; never disable the active one.
- Classify failures at the adapter. Only a committed transition matching a typed failure may fail over, within attempt/time limits and before the first byte. Otherwise return the error, including 429, on the requested model. Respect retry/reset times and model versus instance cooldown scope. Trace transitions.
- Attribute usage per HTTP turn. Sum deltas and distinct calls, replace repeated keyed snapshots, and use prompt totals only as fallback. CodeBuddy reports `usage` or `_meta.usage`: key by message ID, falling back to request ID for credits only. Record charged `credits_milli`, not list price or a USD estimate.
- Probe quota through the instance's own supported sign-in surface. API-key profiles are unsupported; CodeBuddy uses reported refusals only, never billing endpoints or credential reads. Bound subprocess output and deadlines including queue time. Keep probes single-flight and cached; never infer blocked status from silence. Estimate costs only from existing samples and priced usage; withhold ambiguous estimates.

### Clients, launchers and dashboard

Read [Responses](docs/api.md#openai-responses), [Usage](docs/usage.md) and [Authentication](docs/api.md#authentication).

- Keep Codex overflow rollover specific to eligible sampling turns. Compaction, post-summary, repeated rollover and non-Codex requests retain normal overflow errors. Preserve commentary versus final-answer boundaries; late grounding metadata must not demote an answer. Alias colliding app-server tools reversibly.
- `-P` selects the provider; `-p` belongs to the harness. `--opt` alone must not guess the gateway's active provider. Scope credentials, routes, catalogs and MCP registration to the launch. Restore caller state; never rewrite global harness config unless explicitly invoked through `lg config`.
- Preserve `dashboard_origin_ok`, keyless host restrictions, write-only secrets, same-origin framing and no-store quota responses. Proxy writes/tests and routing review settings belong to dashboard/CLI, never MCP.

## Verify and deliver

Run checks relevant to the diff before committing. [CI](.github/workflows/syntax-check.yml) defines the gates; report what you could not run.

- Rust: use [CI's package selector](scripts/ci/affected_rust_packages.py) and [check runner](scripts/ci/check-rust.sh) for affected crates and dependents. Run format, Clippy, tests and docs with warnings denied where applicable. Check OS-specific changes on Linux, macOS and Windows. For local uncommitted edits, include the working diff when selecting scope.
- Web: `cd web && bun install --frozen-lockfile && bun test && bun run build`.
- Installers, packaging, release workflows or either README: `sh -n scripts/install.sh` and `python3 -m unittest discover -s scripts/release -p 'test_*.py' -v`. Check changed workflows and CI scripts against the CI gates.
- Use short imperative commits. Exclude secrets, local proxy URLs and runtime state. Record user-visible changes in `CHANGELOG.md`. Keep `version` first under `[workspace.package]` for release automation.
