<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="packaging/icons/app_icon_dark.svg">
    <img src="packaging/icons/app_icon.svg" width="76" alt="Liftgate icon">
  </picture>
</p>

<h1 align="center">Liftgate</h1>

<p align="center">
  <strong>Lift</strong>&nbsp;+&nbsp;<strong>gate</strong>way · <em>Turn subscriptions into a safe API, run every model at its best in every harness, and keep improving from full traces.</em>
</p>

<p align="center">
  <a href="https://github.com/acking-you/liftgate/releases/latest"><img alt="CLI release" src="https://img.shields.io/github/v/release/acking-you/liftgate?color=355ACF&label=CLI"></a>
  <a href="https://github.com/acking-you/liftgate/actions/workflows/syntax-check.yml"><img alt="CI" src="https://github.com/acking-you/liftgate/actions/workflows/syntax-check.yml/badge.svg"></a>
  <a href="https://www.rust-lang.org"><img alt="rust 1.100.0" src="https://img.shields.io/badge/rust-1.100.0-355ACF.svg"></a>
  <a href="#license"><img alt="license" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-355ACF.svg"></a>
  <br><strong>English</strong> · <a href="README.zh-CN.md">中文</a>
</p>

> [!WARNING]
> Pre-1.0: flags, endpoints and defaults can change without notice. Bug reports and feedback are welcome.

Liftgate is a local gateway between coding agents (harnesses) and the models
behind them. The harness keeps speaking OpenAI Responses or Anthropic Messages;
Liftgate runs each turn on the provider you pick. One program, `lg` (=
`liftgate`), bundles the CLI, a terminal dashboard and a web dashboard.

## Harnesses

`lg <launcher>` starts the gateway if needed, wires the harness for that session
only and leaves your config as it was. Every harness below gets a distilled
system prompt, its tool catalog folded into searchable hubs, and steering plus
script and patch repair for its Code Mode tool
([optimization modes](docs/providers.md#optimization-modes)).

| | Harness | Launch | Tuned for |
| :-: | --- | --- | --- |
| <img src="assets/readme/codex.svg" width="18" alt=""> | [Codex CLI · App](docs/usage.md#codex-cli) | `lg cx` · `lg cxa` | Code Mode `exec`, V4A `apply_patch` |
| <img src="assets/readme/claude.svg" width="18" alt=""> | [Claude Code · Desktop](docs/usage.md#claude-code) | `lg cc` · `lg cd` | Bash-first orchestration, `REPL` |
| <img src="assets/readme/opencode.svg" width="18" alt=""> | [OpenCode](docs/usage.md#opencode) | `lg oc` | Code Mode `execute` |
| <img src="assets/readme/omp.svg" width="18" alt=""> | [Oh My Pi](docs/usage.md#oh-my-pi-omp) | `lg omp` | Code Mode `eval` |
| <img src="assets/readme/pi.svg" width="18" alt=""> | [Pi](docs/usage.md#pi-pi) | `lg pi` | QuickJS `codemode` |
| <img src="assets/readme/dsh.svg" width="18" alt=""> | [DeepSeek Harness](docs/usage.md#deepseek-harness-dsh) | `lg dsh` | PTC `run_code`, V4A `apply_patch` |
| <img src="assets/readme/workbuddy.svg" width="18" alt=""> | [WorkBuddy · WorkBuddy AI](docs/usage.md#workbuddy-wb) | `lg wb` · `lg wba` | OpenAI Responses `models.json`, shared history |
| <img src="assets/readme/openai.svg" width="18" alt=""> <img src="assets/readme/anthropic.svg" width="18" alt=""> | [SDKs, other clients](docs/api.md) | `/v1/responses` · `/v1/chat/completions` · `/v1/messages` | generic tool hubs |

## Providers

| | Provider | `-P` | Access |
| :-: | --- | --- | --- |
| <img src="assets/readme/antigravity.svg" width="18" alt=""> | **Antigravity** (default) | `agy` | your plan, via the official `agy acp` |
| <img src="assets/readme/codex.svg" width="18" alt=""> | **Codex** | `codex` | your ChatGPT plan, via the official `codex app-server` |
| <img src="assets/readme/grok.svg" width="18" alt=""> | **Grok Build** | `grok` | your Grok plan, via the official `grok agent stdio` |
| <img src="assets/readme/grok.svg" width="18" alt=""> | **Grok Bot** | `grok-bot` | the Grok Bot app's or Cursor's sign-in ([details](docs/providers.md#built-in-providers)) |
| <img src="assets/readme/gemini.svg" width="18" alt=""> | **Gemini App** | `gemini-app` | Google's own chat page, in the browser you use ([details and caveats](docs/providers.md#built-in-providers)) |
| <img src="assets/readme/codebuddy.svg" width="18" alt=""> | **CodeBuddy** | `codebuddy` | your WorkBuddy / CodeBuddy plan, via the official `codebuddy --acp` ([details](docs/providers.md#codebuddy-workbuddy-plans)) |
| <img src="assets/readme/pi.svg" width="18" alt=""> | **Pi** | `pi` | whatever Pi signs in to (Google AI Ultra, ChatGPT, Claude, Copilot, Token Plans, API keys), via the official `pi --mode rpc` ([details](docs/providers.md#pi-pi---mode-rpc)) |
| <img src="assets/readme/omp.svg" width="18" alt=""> | **Oh My Pi** | `omp` | whatever Oh My Pi signs in to (Google AI Ultra, ChatGPT, Claude, Copilot, Cursor, Token Plans, API keys), via the official `omp --mode rpc` ([details](docs/providers.md#oh-my-pi-omp---mode-rpc)) |
| <img src="assets/readme/openai.svg" width="18" alt=""> <img src="assets/readme/anthropic.svg" width="18" alt=""> <img src="assets/readme/gemini.svg" width="18" alt=""> | **OpenAI · Anthropic · Gemini** | `openai` · `anthropic` · `gemini` | your API key |
| | **Compatible** (vLLM, LM Studio, proxies) | your id | `lg provider add <id> --driver openai --endpoint …` |

`-P <id>[@passthrough]` applies to one session (`codex` and `grok` are short for
`codex-app-server` and `grok-acp`); `lg provider use <id>` sets the default.
Route graphs pool instances and fall back between them
([providers guide](docs/providers.md)).

## Why Liftgate

- **Your subscription becomes a safe API.** Liftgate drives your Antigravity,
  Codex, Grok Build, CodeBuddy, Pi or Oh My Pi plan's official agent CLI the way an editor does. The
  credentials stay in the CLI, the CLI runs in an empty directory, tool calls
  run in your harness under its own permissions, and nothing is
  reverse-engineered ([why ACP](docs/architecture.md#why-acp)).
- **Every model at its best in every harness.** Distilled prompts, tool hubs,
  Code Mode steering and repair, plus each provider's specifics (Anthropic cache
  breakpoints, Gemini thought signatures, `previous_response_id`). `@passthrough`
  forwards the context verbatim so you can compare.
- **Full traces keep it improving.** Every tool call, every failed turn and,
  on request, every turn as sent, as rewritten and as received is recorded;
  those records, failures above all, drive the next refinement
  ([dashboard](docs/usage.md#dashboard)).
- **Routing you decide and can read back.** Pool plans, keys or accounts by
  weight, order, load or quota, fall back on the error classes you name (say
  `quota_exhausted`), bind a graph per harness, commit drafts explicitly and
  trace every request. Without a fallback, a `429` comes back as is. Agents can
  tune their own routing over REST or MCP ([routing API](docs/api.md#routing-api)).

## See it in action

<p align="center">
  <img src="assets/readme/demo/lg-menu.gif" width="100%" alt="Running lg opens the command center menu; lg m -i filters the models every instance serves, and lg session list shows live sessions with their harness, route graph and instance.">
</p>

<details>
<summary>More clips: harness sessions, <code>lg top</code>, routing and the web dashboard</summary>

Harness sessions and `lg top` are real recordings routed to Grok 4.7
(`-P grok-acp`); the routing clips run against a local stand-in upstream, and
the other dashboard clips play its built-in demo data.
[`scripts/readme-demo`](scripts/readme-demo) records them all again.

<table>
  <tr>
    <td width="50%"><img src="assets/readme/demo/lg-cx.gif" width="100%" alt="lg cx -P grok-acp starts Codex CLI; Codex plans, edits fib.py with functools.lru_cache and runs it."><br><sub><b>Codex CLI</b> · <code>lg cx -P grok-acp</code></sub></td>
    <td width="50%"><img src="assets/readme/demo/lg-cc.gif" width="100%" alt="lg cc -P grok-acp starts Claude Code, which writes unittest tests for fib() and runs them."><br><sub><b>Claude Code</b> · <code>lg cc -P grok-acp</code></sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/lg-oc.gif" width="100%" alt="lg oc -P grok-acp starts OpenCode, which adds a command-line argument to fib.py and runs it with 15."><br><sub><b>OpenCode</b> · <code>lg oc -P grok-acp</code></sub></td>
    <td width="50%"><img src="assets/readme/demo/lg-omp.gif" width="100%" alt="lg omp -P grok-acp starts Oh My Pi, which adds type hints and a docstring to fib() and shows git diff."><br><sub><b>Oh My Pi</b> · <code>lg omp -P grok-acp</code></sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/lg-top.gif" width="100%" alt="lg top lists turns from Codex, Claude Code, OpenCode and Oh My Pi with hit rate, tokens and latency, opens a turn inspector, and switches to the models tab."><br><sub><b><code>lg top</code></b> · turns, cache hit rate, inspector</sub></td>
    <td width="50%"><img src="assets/readme/demo/lg-route.gif" width="100%" alt="lg provider lists the instances; lg route add creates a coding graph with openai and openai-team at 70/30 and an openai-backup fallback, lg route bind binds it to Codex, lg route show draws it as a tree with the models it serves, and lg trace lists its requests and shows one that moved from openai-team to openai after a quota error."><br><sub><b><code>lg route</code> · <code>lg trace</code></b> · pool, fall back, bind, trace</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-routing.gif" width="100%" alt="The Routing view wires Codex, Claude Code and OpenCode through the gateway to their instances; the coding graph gets an openai-backup fallback stage, a simulation with openai and openai-team out of quota ends on openai-backup, the change is committed, and a trace shows a request moved from openai-team to openai after a quota error."><br><sub><b>Routing</b> · simulate, commit, trace a fallback</sub></td>
    <td width="50%"><img src="assets/readme/demo/web-overview.gif" width="100%" alt="The Overview view shows running turns from four harnesses, the per-turn cache hit-rate chart and tool pulse, harness filter chips, and a turn detail sheet."><br><sub><b>Overview</b> · live turns, cache hit rate, tool activity</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-context.gif" width="100%" alt="A captured Oh My Pi turn: the three-stage pipeline shows the harness's 23 tools going upstream as 9; the timeline, the request structure with its tool definitions, lg rewrites (7 rewrites, 71.4 KB sent as 15.5 KB) and model output tabs follow."><br><sub><b>Full context</b> · harness input → rewrites → upstream</sub></td>
    <td width="50%"><img src="assets/readme/demo/web-tools.gif" width="100%" alt="The Tool calls view: per-harness scorecards, the I/O skyline, the call stream filtered to patches and then CodeMode, and an inspector showing an apply_patch the gateway's preflight rejected, with its diff, and a Codex exec script that batches shell commands and a patch."><br><sub><b>Tool calls</b> · patches as diffs, Code Mode scripts</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-cache-usage.gif" width="100%" alt="The Cache view filters low-hit records by cause and opens one with its routing and context composition; the Usage view shows daily cost, tokens and cache hits, the token mix, and per-provider and per-model totals."><br><sub><b>Cache · Usage</b> · miss causes, cost by day, model, provider</sub></td>
    <td width="50%"><img src="assets/readme/demo/web-providers.gif" width="100%" alt="The Providers view: three Antigravity instances wired from the gateway, Codex with its plan quota, Anthropic with its API key, an instance's models with a test answer streaming in, and the Add provider dialog."><br><sub><b>Providers</b> · sign-in, forks, quota, model tests</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-scheduler.gif" width="100%" alt="The Scheduler view: a 3D timing wheel with jobs standing on their slots, a quota job and the auto-update job opened with their schedule and results, the failures list, and the wheel settings."><br><sub><b>Scheduler</b> · quota warming, cleanup, auto-update</sub></td>
    <td width="50%"></td>
  </tr>
</table>

</details>

## Install

macOS / Linux / FreeBSD:

```bash
curl -fsSL https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.ps1 | iex
```

The scripts verify the binaries against `SHA256SUMS`. `LIFTGATE_VERSION=v0.3.6`
pins a tag, `LIFTGATE_BIN_DIR` sets the directory, `LIFTGATE_NO_MODIFY_PATH=1`
leaves `PATH` alone, and `lg upgrade` updates in place. Also:
`cargo binstall liftgate`, `cargo install --path crates/liftgate --locked`
(Rust 1.100.0; embeds the web UI when Bun is installed) or the 17-target
archives on the [latest release](https://github.com/acking-you/liftgate/releases/latest).

For source builds run `git submodule update --init --recursive` first to fetch the allocator and its C sources.

## Quick start

```bash
lg agy install                   # install the official Antigravity CLI and verify SHA-512
lg up --open                     # select an instance in Providers and sign in
lg                               # command center
lg cx                            # Codex CLI here; likewise cc, oc, omp, pi, dsh, cxa, cd
lg cc -P grok                    # this session on your Grok plan
lg provider login openai         # store an API key (hidden prompt) and test it
lg web                           # reopen the dashboard
lg quota                         # show subscription windows and reset times
lg install sidebar --launch      # optional desktop usage and quota panel
lg sidebar                       # open it again or bring the existing panel forward
lg resources                     # inspect automatic sizing and overrides
```

The [desktop sidebar](sidebar/README.md) opens at the top of the screen on macOS
and above the bottom-right corner on Windows and Linux. Use `lg sidebar update`
to update it independently of the CLI.

Loopback works without a key by default. For terminal sign-in, use `lg agy login`.
To use a [remote gateway](docs/remote.md), pair once with `lg remote add sg 192.0.2.7`,
then run `lg cx` or `lg cc`. Use `lg remote local` to switch back.
[Resource limits](docs/resources.md) adapt to available memory and CPUs.

Open [Host](docs/remote.md#host-monitor-and-terminal) in the dashboard to see CPU,
memory, swap, disk and network activity. A shell runs as the gateway account and
requires a separate, temporary `lg terminal grant` on that machine.

`lg cx --native` and `lg cxa --native` default to the official client’s existing login and project history.
To switch [local accounts](docs/usage.md#local-accounts), run `lg account add codex work`
and `lg account use codex work`. Codex and Antigravity each have independent CLI and App
selections. These launches also work with the gateway stopped.

To draw in chat, run `lg cx -P agy` or `lg cxa -P agy` and ask for a picture.
Use `--image-provider agy` to keep a different provider for chat.
See [image options](docs/api.md#images) and [harness setup](docs/usage.md#generate-images-in-chat).

See [Local tools with a remote model](docs/harness-tools.md) for each client’s tools and approval behavior.

Routing, sessions, traces, remote gateways and the rest:
[command cheat sheet](docs/usage.md#cheat-sheet) and [usage guide](docs/usage.md).

## How it works

Each request is routed by a route graph (explicit target, then the session's
graph, its harness's graph, then the default graph that pools every instance)
and its context is adapted to the instance it lands on. CLI providers reuse a
warm session and get only the new turn; HTTP APIs get the state they need
replayed. Events stream back as OpenAI or Anthropic events
([architecture](docs/architecture.md)).

<details>
<summary>Diagram</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/how-it-works-dark.svg">
  <img src="assets/readme/how-it-works-light.svg" width="100%" alt="Codex CLI, Claude Code and SDKs send stateless HTTP requests to Liftgate, which translates them, reuses a warm session, and streams events back; it talks JSON-RPC over stdio to one agy acp process per session, and only agy holds the credentials for Google Antigravity.">
</picture>

</details>

## Docs

[Liftgate Bench](bench/README.md#english-quick-start) is a separate `lg-bench` binary with a bilingual dashboard, CLI and REST API. Its 114 coding tasks support Chinese and English prompts and ten difficulty tiers.
It compares direct tools and CodeMode across models and harnesses through `lg`. Results are stored
locally or in ClickHouse. Trace collection is off by default.

[Usage](docs/usage.md) · [Providers](docs/providers.md) ·
[Remote gateway](docs/remote.md) · [API](docs/api.md) ·
[Architecture](docs/architecture.md) · [All pages](docs/README.md) ·
[Changelog](CHANGELOG.md). Contributing: [AGENTS.md](AGENTS.md) has the build,
lint and test commands and the [Rust standard](docs/2026-11-09-RUST.md); note
user-visible changes in the changelog.

## License

Either [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option. The marks in `assets/readme/` come from Simple Icons (CC0), lobe-icons
(MIT) and the OpenCode and Oh My Pi projects (MIT); the Pi and DeepSeek Harness
marks are Liftgate's own. Brand names and marks belong to their owners
([notice](assets/readme/NOTICE.txt)).
