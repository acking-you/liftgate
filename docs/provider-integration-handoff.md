# Provider integration handoff: OMP, Pi, CodeBuddy

Branch: `feat/omp-provider-pi-diagnostics-and-codebuddy-fixes` (base: `main`). This is a review handoff, not a merge sign-off. Use a temporary gateway state root and disposable provider instances when reproducing sign-in or logout. Do not capture keys, device codes, authorization URLs, or subprocess credential state in issue reports.

## What changed

| Area | Original problem | Branch behavior |
| --- | --- | --- |
| Oh My Pi (OMP) | No OMP provider. During implementation, the `/lg_sync` completion could end the request before the user's actual prompt; disabling built-ins with `--no-tools` also conflicted with loading the bridge extension. | `omp_rpc` runs `omp --mode rpc` with `--tools ""`, registers only caller tools, and resumes suspended host-tool calls in the same child. The turn matches `prompt_result` to the active prompt ID. The gateway lists models, exposes upstream sign-in choices and available quota meters, and supports per-upstream logout. |
| Pi | Older Pi on Node 20 interpreted `pi auth login` as a model prompt and failed with “No API key found.” | CLI and dashboard preflight distinguish missing/outdated Pi and unsupported Node, show remediation (Pi ≥ 1.9.0, Node ≥ 22.19.0), and offer OMP as an alternative. |
| CodeBuddy | Dashboard login sent people to a gateway-host terminal; CodeBuddy models and account telemetry were incomplete. | Dashboard sign-in uses official ACP `initialize` / `authenticate`, surfaces the returned sign-in link, and supports cancellation. Model catalog uses ACP session data. Telemetry records observed quota refusals and per-turn credits; it does **not** report a live account balance. |

## Where to start

- **OMP:** `crates/liftgate-omp-catalog/src/` (auth choices, model discovery, bridge); `crates/liftgate-provider-stateful/src/adapters/omp.rs` (prompt and tool event correlation); `crates/liftgate-server/src/provider_runtime/omp.rs` (turn entry); `crates/liftgate-provider-quota/src/omp.rs` (redacted usage parsing). Login and logout entry points are in `crates/liftgate-core/src/provider_cmd/login/`.
- **Pi:** `PiOmpRuntimeDiagnostics` in `crates/liftgate-executable-path/src/lib.rs`; the CLI preflight in `crates/liftgate-core/src/provider_cmd/login/cli.rs`; the dashboard check in `crates/liftgate-server/src/routes/instances.rs` and `web/src/components/providers/{InstanceDialogs,PiProviderPicker}.tsx`.
- **CodeBuddy:** `crates/liftgate-provider-stateful/src/codebuddy.rs` (ACP login/models); `crates/liftgate-server/src/provider_runtime/codebuddy.rs` (runtime and quota observation); `crates/liftgate-core/src/provider_cmd/login/gateway.rs` (dashboard login dispatch).

## Verification before handoff

- At handoff, the warm stateful subprocess regression passed, along with six focused unit tests across the stateful-provider, quota and executable-path crates.
- After the final Rust fixes: workspace format check, strict Clippy, binary build, and cross-checks for x86_64 Linux and Windows passed. The earlier full Rust test suite and strict rustdoc passed **before** the last preflight and prompt-ID fixes. Intel macOS was not checked.
- Dashboard unit tests and `bun run build` passed after the dashboard changes. Browser interaction was not verified.
- Live CLI/gateway smoke exercised outdated/missing Pi on Node 20, missing OMP, the two auth-catalog endpoints, and installed OMP against a loopback **mock upstream**: model discovery, system prompt, caller-only tool list, native tool call and resume via `/v1/responses`. This did not exercise a real subscription or live quota.
- Installed CodeBuddy ACP returned an authorization link; the test canceled the login. OAuth completion and live account balance were not verified. Independent code/security review did not finish.

## Continue here before merge

1. **OMP account lifecycle.** On a supported OMP release, complete Google AI Ultra OAuth from the dashboard on an isolated instance, then test restart, model discovery, real quota and per-upstream logout. Exercise one API-key setup too. The curated catalog still lists `google-antigravity`, which one tested CLI rejected as a login target; compare advertised choices with the installed CLI and hide or label unsupported choices. Check that isolated profiles do not pick up ambient sign-ins or keys. With two accounts for one upstream provider, verify quota group/meter IDs do not collide and unavailable quota stays unknown.
2. **OMP and Pi subprocess review.** Review `/lg_sync` notification buffering/deadline handling and `probe_cli_version` stdout teardown when a child leaves stdout open. Verify ordinary prompt text cannot be misrouted as an OMP control command. Run gateway regression `warm_codex_grok_and_pi_stateful_pools_reuse_single_child_process_across_tool_and_followup_turns` in `crates/liftgate-server/tests/multi_provider_tests/session_affinity.rs`; its fake peer sends the sync completion and real prompt completion separately.
3. **Dashboard and CodeBuddy.** In a real browser, rerun Pi preflight while the provider form is dirty and verify it preserves the draft. Complete CodeBuddy OAuth on a test account; check cancellation, model metadata, and one charged turn. Look for an official read-only balance method in the supported CLI or ACP surface; if none exists, leave live balance unavailable. Check Windows runtime sign-in and Intel macOS build separately from cross-compilation.
