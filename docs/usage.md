# Usage guide

English · [中文](usage.zh-CN.md)

Run Liftgate, then point Codex CLI, Claude Code, OpenCode, Oh My Pi, Pi,
DeepSeek Harness or any OpenAI / Anthropic client at it. Every address below
assumes the default `http://127.0.0.1:8787`; to run the gateway on another
machine and connect local `cx`, `omp`, `pi`, `dsh`, `cc`, or `oc` clients
(either via `lg remote` or copy-paste manual configs), see the
[Remote gateway guide](remote.md).

## Cheat sheet

Everyday commands at a glance; each is covered in detail further down.

```bash
lg agy install                   # once: the official Antigravity CLI, SHA-512 verified
lg up --open                     # choose the instance in Providers and sign in
lg resources                     # effective and pending resource limits
lg resources --live              # CPU, memory, disk and network on the selected host
lg resources --live --remote sg --json
lg terminal grant --minutes 10   # on the host, authorize an operator shell for ten minutes
lg terminal revoke               # invalidate the grant and end its shells
lg proxy 7890                    # optional: route agy through a proxy (lg proxy off: direct, the default)

lg                               # command center
lg cx                            # Codex CLI in this directory (lg cxa: Codex App)
lg cc                            # Claude Code (lg cd: Claude Desktop)
lg oc                            # OpenCode
lg omp                           # Oh My Pi
lg pi                            # Pi (QuickJS codemode)
lg dsh                           # DeepSeek Harness (web profile + PTC run_code)
lg wb                            # WorkBuddy desktop on the gateway (lg wba: WorkBuddy AI)
lg config workbuddy              # put the gateway's models in ~/.workbuddy (WorkBuddy closed; --uninstall removes them)
lg cx resume                     # resume a session (also lg cc -r, lg oc -c, lg omp -c, lg pi -c)

lg provider                      # providers, readiness and the default (★)
lg cc -P grok                    # this Claude Code session on your Grok plan (grok = grok-acp)
lg provider login openai         # store an API key (hidden prompt) and test it
lg provider login codebuddy --cli   # sign in to your WorkBuddy / CodeBuddy plan (the CLI's own sign-in)
lg provider login pi --pi-provider anthropic   # sign Pi in to a provider (`pi auth login`); lg cx -P pi
lg provider login omp                          # sign Oh My Pi in (`omp login`, no Node.js needed); lg cx -P omp
lg cx -P openai@passthrough      # Codex on OpenAI, context forwarded verbatim
lg provider use anthropic        # default for new sessions; running ones stay put

lg route add coding --member agy=70 --member codex-app-server=30 --fallback anthropic --commit
lg route bind codex coding --commit   # Codex sessions use the graph; others keep the default
lg route show coding             # the graph as a tree, its models and bindings
lg trace --follow                # where each request went, and why
lg session list                  # live sessions, their graph and instance
lg cx --mcp                      # Codex can read and tune its own routing over MCP

lg top                           # terminal dashboard: turns, sessions, models, logs
lg ui                            # web dashboard
lg st                            # gateway health, session pool, token totals
lg m -i                          # pick the default Antigravity model
lg agy                           # agy version, sign-in, proxy, idle auto-update
lg remote add sg 192.0.2.7       # pair over HTTPS and select sg
lg cc --remote sg                # choose sg for this launch
lg remote local                  # switch back and keep the pairings
lg cfg -g                        # write persistent harness configs (--uninstall removes them)
lg upgrade                       # update lg and liftgate
lg down                          # stop the background gateway
```

Launchers start the background gateway if needed and leave your configs as they
were when the session ends.

## Before you start

- **Liftgate (`lg` / `liftgate`)**, installed in one command:
  ```bash
  # macOS / Linux / FreeBSD
  curl -fsSL https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.sh | sh
  ```
  ```powershell
  # Windows (PowerShell)
  irm https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.ps1 | iex
  ```
  You can also install via `cargo binstall liftgate`, download an archive from
  [GitHub Releases](https://github.com/acking-you/liftgate/releases/latest),
  or build from source with **Rust 1.100.0**:
  ```bash
  git submodule update --init --recursive
  cargo install --path crates/liftgate --locked
  ```
  When **Bun** is installed at build time, `build.rs` compiles `web/` and embeds
  the production React dashboard directly into the single `liftgate` binary (no
  external `web/dist` folder needed at runtime). Without Bun, every API still
  works and `/` serves a lightweight built-in SSE telemetry page.
- **Antigravity CLI (`agy`)**: if `agy` is not on your machine yet, run
  `lg agy install` to download and SHA-512-verify the official platform binary,
  then run `lg up --open` and sign in under **Providers**. The terminal option
  is `lg agy login`. Liftgate finds
  `agy` on `PATH`, in standard install locations, or in `~/.liftgate/settings.json`
  (override with `--agy-bin <path>` or `AGY_BIN`).

## Manage the gateway service (`lg` / `liftgate` CLI)

Every archive and `cargo install` ships both `liftgate` and its short alias
`lg` (you can also install custom aliases via `liftgate alias --name <cmd>`).
Manage the background gateway, live TUI, and embedded Web UI from any directory
(state and logs live in `~/.liftgate`, configurable via `--state-dir` or
`LIFTGATE_HOME`):

```bash
lg                              # open interactive command center (on a TTY)
lg agy                          # inspect agy binary, version, login status, proxy & auto-update
lg agy install                  # download, SHA-512-verify & install official agy CLI
lg agy login                    # interactive Google login via official `agy acp --login`
lg proxy 7890                   # force outbound proxy into agy (`lg proxy off` restores direct default)
lg remote list                  # list saved gateways
lg remote use sg                # change the default
lg top                          # full-screen live TUI dashboard (aliases: tui, dash, monitor)
lg up                           # start background gateway + embedded Web UI (full: start)
lg up --open                    # start and open http://127.0.0.1:8787/ in your browser
lg st                           # live health, PID, session pool, tokens & active turns (full: status, --json)
lg l -n 100 -f                  # tail & follow ~/.liftgate/gateway.log (full: logs, --acp includes agy stderr)
lg web                          # open the browser dashboard (full: ui, --print prints URL)
lg m -i                         # interactively filter & switch default model (full: models --pick)
lg doc                          # check agy, claude, codex, opencode, omp, pi, dsh, proxy, embedded UI & auth readiness (full: doctor)
lg r                            # restart preserving (or overriding) settings (full: restart)
lg down                         # gracefully stop the background service and ACP process tree (full: stop)
lg upgrade                      # check GitHub Releases (`-c` / `--check`) and self-upgrade `lg` + `liftgate` (aliases: update, self-update)
lg alias --name lg              # install or remove (`--uninstall`) short executable alias on PATH
lg completions zsh              # generate shell completions (bash, zsh, fish, powershell, elvish)
liftgate serve                  # run in the foreground
```

In `lg tui`, press `3` to open Models, select a model, and press `t` to save it for future titles (default `gemini-4-hydrogen-low`), or press `b` / `v` to live-toggle the Hybrid MCP Tool Bridge and `>=300k` vision offload.

## Antigravity CLI (`lg agy`) & Proxy Management (`lg proxy`)

Liftgate manages the official `agy` CLI lifecycle, outbound proxy injection,
and background idle updates directly from `lg`:

```bash
# 1. Inspect agy presence, version, upstream release, login state, proxy & auto-update
lg agy                                  # or `lg agy --json`, `lg agy status --offline`

# 2. Install or manually update agy across Windows, macOS, Linux (glibc/musl) & Android
lg agy install                          # SHA-512 verified from official Antigravity manifest
lg agy update                           # check & update agy now (restarts running daemon)

# 3. Configure forced proxy for agy (DEFAULT: no proxy / direct connection)
lg proxy                                # show current proxy policy (alias: `lg px`)
lg proxy 7890                           # shorthand -> http://127.0.0.1:7890
lg proxy socks5h://127.0.0.1:1080       # HTTP, HTTPS, SOCKS5 and SOCKS5H supported
lg proxy system                         # import OS / environment proxy once
lg proxy test                           # test connectivity to official Antigravity manifest
lg proxy off                            # clear forced proxy (back to default direct mode)

# 4. Toggle background idle auto-update of agy (DEFAULT: enabled)
lg agy auto-update                      # show current policy & last auto-update telemetry
lg agy auto-update off                  # disable background idle auto-update
lg agy auto-update on                   # re-enable background idle auto-update

# 5. Delegate official agy operations (with forced proxy applied automatically)
lg agy login                            # runs `agy acp --login` (--install installs agy first if missing)
lg agy models                           # runs `agy models`
lg agy mcp -- --help                    # forwards to `agy mcp ...` (any subcommand works)
```

- **Default direct mode**: out of the box, Liftgate strips ambient
  `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` variables and does **not** inject
  any OS proxy into `agy`. Only when you configure a proxy via `lg proxy`
  (persisted in `~/.liftgate/settings.json`) or `--agy-proxy` / `AGY_PROXY`
  does Liftgate forcibly inject `HTTP_PROXY`, `HTTPS_PROXY`, and `ALL_PROXY`
  (with loopback `127.0.0.1,localhost,::1` kept in `NO_PROXY`).
- **Safe idle auto-update**: while the gateway is running and
  `agy_auto_update` is enabled (`true` by default), Liftgate periodically
  checks the official Antigravity manifest. When a newer version is available,
  it waits until **zero** HTTP turns or ACP streams are active, drains pooled
  idle sessions, verifies the SHA-512 digest, hot-swaps the `agy` binary
  (rolling back automatically if the new binary fails ACP handshake), and
  resumes serving without dropping configuration.

## Local accounts

To run a client directly on its own subscription, open **Local accounts** on
the loopback dashboard (`#/accounts`). **Local default** (`@local`) uses the
official client’s existing login, projects and sessions. For example, run
`lg cxa --native` without a directory to let Codex App restore its workspace.
The dashboard and `lg account list` check sign-in through the official CLI.
CodeBuddy has no standalone status check. Pi can confirm the default upstream
only. If the status is unknown, you can still open the client.

For a separate profile, add a login, name it and complete the
official sign-in. Choose the login for the next launch, then **Open** the
desktop app or copy the terminal command. **⌘K** (Windows/Linux **Ctrl+K**)
finds a client and login together. Type `codex cli work` and press Enter.

Terminal commands work with the gateway stopped. Adding a login leaves the
current choice in place. Previous selections are preserved on upgrade. Choose
**Local default** to return to the original profile. The CLI and App each keep their own choice.
They can share a login or use different ones. If a saved client replaced
`HOME` for its shell, launch `@local` from your regular terminal so it can
access the original profile.

Each Liftgate state directory has its own list and selections. If the gateway
uses a custom directory, copy the command from that dashboard to include
its `--state-dir`. In a terminal, use the same prefix for every step, for
example `lg --state-dir ~/work-lg account list`.

```sh
lg cxa --native-account @local          # original Codex App for one launch
lg account add codex work
lg account add codex-app personal
lg account use codex work
lg account use codex-app personal
lg cx --native                          # work
lg cxa --native                         # personal
lg account use codex personal
lg cx --native                          # personal
lg cx --native-account work             # one launch only
lg account use codex work
lg cx --native                          # work again
lg account use codex-app @local         # return the App to its original profile
lg account list                         # * marks the next launch
```

| Local client | Name for `lg account` | Launch |
| --- | --- | --- |
| Codex CLI | `codex` | `lg cx --native` |
| Codex App | `codex-app` | `lg cxa --native [DIR]` |
| Antigravity CLI | `agy` | `lg native agy` |
| Antigravity App | `agy-app` | `lg native agy-app` |
| Grok Build | `grok` | `lg native grok` |
| CodeBuddy Code | `codebuddy` | `lg native codebuddy` |
| Pi | `pi` | `lg native pi` |
| Oh My Pi | `omp` | `lg native omp` |

Use `lg native <client> --account <name>` for a single launch. For a CLI, put
its arguments after `--`. For a desktop app, add `--wait` to wait until
the selected profile closes, even when it was already running.
For Pi and Oh My Pi, choose an upstream at login
with `--upstream` (for example `lg account add pi work --upstream anthropic`).
CodeBuddy accepts a sign-in site there. `--no-browser` requests a device or
manual flow where supported.

Pass model and prompt options as usual. Options that replace the selected
login, its session directory or its server are rejected. For example, use
`lg native pi --account work` to select a login and leave out `--agent-dir`.

[Antigravity shares sign-in across surfaces](https://antigravity.google/docs/learn/choosing-a-surface/).
Sign in once with `lg account add agy work`, then run `lg account use agy-app work`
and `lg native agy-app`. The App uses the same isolated home and its own
desktop data directory. Install both the official CLI and the App. For a
custom installation set `AGY_APP_BIN` to the desktop executable.
Grok Bot's desktop login stays in its app.

Each new login gets a fresh home, including its own client settings and
history. Separate Codex CLI logins require `--no-daemon` support. Native launches
leave gateway settings, regular `lg cx` / `lg cxa` behavior and already open
windows unchanged. Liftgate does not import credentials from existing apps.
`@local` is a launch option. It cannot be removed or linked to an API instance.

### Optional API instance

In **Providers**, add an instance of the matching driver and choose **Use
a local account**. The terminal equivalent is `lg account link codex work cx-work`.
The new instance follows ordinary provider routing. It stays bound to that
login even when the next local launch uses another account. The login and
quota are shared. Signing out in the official client also affects linked instances.

`lg account forget codex work` removes the login from both Codex selectors.
The files and linked instances remain. Reusing the name creates a new login.
To end a login, sign out in the corresponding official client before removing
it from the list.

## Zero-side-effect launch (`lg cx` / `lg cc` / `lg oc` / `lg omp` / `lg pi` / `lg dsh` / `lg cxa` / `lg cd` / `lg wb`)

Run Codex CLI, Claude Code, **OpenCode**, **Oh My Pi (`omp`)**, **Pi (`pi`)**, **DeepSeek Harness (`dsh`)**, **Codex App**, or **Claude Desktop**
across Windows, macOS, and Linux without polluting project files,
`~/.claude/settings.json`, `~/.codex/config.toml`,
`~/.config/opencode/opencode.json`, `~/.omp/agent/`, `~/.pi/agent/`, `~/.dsh/`, native desktop profiles, or your caller shell:

```bash
cd /path/to/your/project
liftgate codex                              # interactive Codex CLI with Code Mode (`exec` + `wait`) enabled by default
liftgate codex --code-mode-only             # run workspace tools through Code Mode
liftgate codex --no-code-mode               # disable Code Mode (`tool_mode = "direct"`) for this session
liftgate claude                             # interactive Claude Code (`CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1` by default)
liftgate opencode                           # interactive OpenCode TUI (alias: `lg oc`; `@opencode/codemode` active by default)
liftgate opencode --full-code-mode          # enable OpenCode full Code Mode (`OPENCODE_FLAGS=full_codemode`)
liftgate opencode --no-code-mode            # expose all OpenCode MCP & namespace tools directly (virtualized by Liftgate)
liftgate omp                                # interactive Oh My Pi TUI (alias: `lg oh-my-pi`; polyglot `eval` + `tools.commands`)
liftgate omp --full-code-mode               # mount MCP servers directly into `eval` globals (`mcp.evalNamespaces: true`)
liftgate omp --no-code-mode                 # disable `eval` (`PI_PY=0 PI_JS=0`) and run direct tool calls
liftgate pi                                 # interactive Pi TUI (alias: `lg pi-agent`; QuickJS `codemode` enabled via `--tools +codemode`)
liftgate pi --no-code-mode                  # disable Pi `codemode` and run direct tool calls
liftgate dsh                                # DeepSeek Harness `web` profile with PTC TypeScript `run_code` enabled
liftgate dsh headless -p "run cargo test"   # non-interactive DeepSeek Harness `headless` profile
liftgate dsh --no-code-mode                 # keep DeepSeek Harness native tool registry instead of PTC `run_code`
liftgate codex exec "run cargo test"        # native flags & subcommands forward directly
liftgate claude --model gemini-4-hydrogen-low -p "summarize recent commits"
liftgate opencode run "run cargo test"      # non-interactive OpenCode prompt (`lg oc run -c "..."`)
liftgate omp -p "run cargo test"            # non-interactive Oh My Pi print prompt

# Native session browsing, resumption, forking, worktrees & background agents
lg cx resume                                # interactive Codex session picker (`--all` across projects; alias: `lg cx -r`)
lg cx resume --last -m gemini-3.8-pro-high  # continue latest session & switch model (Liftgate flags work in any position)
lg cx fork --last                           # fork most recent Codex session into a new thread
lg cx agents                                # open Codex Agent Command Center (`archive`, `unarchive`, `delete`, `queue` also work)
lg cx review --uncommitted                  # run a non-interactive Codex code review via Liftgate
lg cc -r                                    # interactive Claude session picker (alias: `lg cc resume`; `Ctrl+A` shows all projects)
lg cc -c                                    # continue most recent Claude session (aliases: `lg cc continue`, `lg cc resume --last`)
lg cc fork --last                           # fork most recent Claude session (`--continue --fork-session`)
lg cc -w feat-auth                          # start Claude Code in an isolated git worktree
lg cc --bg "refactor parser"                # background session (`lg cc agents`, `attach`, `logs`, `stop`, `rm` all work)
lg oc -c                                    # continue most recent OpenCode session (aliases: `lg oc continue`, `lg oc resume`)
lg oc -s ses_42                             # continue or create a specific OpenCode session (alias: `lg oc resume ses_42`)
lg oc models                                # list configured providers and live Antigravity models
lg oc session list                          # list project sessions (`delete`, `export`, `import`, `web`, `serve`, `acp`)
lg omp -c                                   # continue most recent Oh My Pi session (aliases: `lg omp continue`, `lg omp resume --last`)
lg omp -r                                   # interactive Oh My Pi session picker (alias: `lg omp resume`; `lg omp resume <ID>`)
lg omp --fork <ID>                          # fork an existing Oh My Pi session into a new branch
lg omp models agy                           # list live Antigravity models (`commit`, `session`, `acp` also work)
lg pi -c                                    # continue most recent Pi session (aliases: `lg pi continue`, `lg pi resume --last`)
lg pi resume <ID>                           # open a specific Pi session (`--session <ID>`; bare `lg pi resume` opens picker)
lg pi --list-models                         # list models registered on Liftgate's ephemeral `agy` provider

# Desktop GUI apps (Windows MSIX/Squirrel/standalone, macOS .app bundles, Linux .deb/Flatpak/AppImage)
lg codex-app                                # alias: `lg cxa` or `lg cx --app` (isolated CODEX_HOME + --user-data-dir)
lg cxa --gateway-info -P agy                # print native gateway settings and refresh the catalog without opening the App
lg cxa --no-bypass --restart-app            # restart only the selected Liftgate profile with its usual sandbox
lg codex-app --ephemeral                    # discard both Codex history and Electron data when the window closes
lg claude-desktop                           # alias: `lg cd` or `lg cc --desktop` (scoped 3P profile, auto-restored on exit)
lg claude-desktop --restart-app             # gracefully restart a running Claude Desktop instance into Liftgate
lg claude-desktop --restore                 # manually replay rollback journals if needed
lg wb                                       # alias of `lg workbuddy`: WorkBuddy (China build) on a persistent Liftgate config home
lg wba                                      # alias of `lg workbuddy-ai` and `lg wb --build ai`: WorkBuddy AI (international build)
lg wb -P openai --restart                   # quit a running WorkBuddy, then start it on one provider's route
```

- **Codex CLI (`lg cx`)** preserves the provider ID of a resumed thread. Both `openai` and `agy` point at Liftgate, including when you switch tasks in `codex agents`. The launcher runs Codex in a private home under `<state-dir>/codex-cli/`, one per Codex home and gateway endpoint. It starts from your `config.toml` and `-p` profile (a `[profiles.<name>]` table or a `<name>.config.toml` file) with every endpoint and login setting removed, adds the gateway's credentials, and keeps the projects you trust there across launches. History, skills, rules, agents, plugins, memories and `AGENTS.md` are linked from your Codex home rather than copied, so threads stay where they are. Your native Codex login is not used, and `-c` overrides of endpoint or login settings are rejected. On Windows, folders are linked with directory junctions, which need no special permission; `history.jsonl`, `session_index.jsonl` and instruction files are linked only where symbolic links are allowed (for example, Developer Mode).
- If the background gateway is not running yet, `liftgate codex`,
  `liftgate claude`, `liftgate opencode`, `liftgate omp`, `liftgate pi`,
  `liftgate dsh`, and the desktop launchers start it automatically.
- **OpenCode (`lg oc` / `lg opencode`)** injects an in-memory
  `OPENCODE_CONFIG_CONTENT` overlay (non-destructively preserving any caller
  `OPENCODE_CONFIG_CONTENT` keys) without touching `./opencode.json` or
  `~/.config/opencode/opencode.json`, and automatically passes `--standalone` on
  OpenCode v2 (`>= 2.0.0`) so a private server reads the session's gateway
  routing instead of attaching to an older background daemon.
- **Oh My Pi (`lg omp` / `lg oh-my-pi`)** writes an ephemeral TypeScript
  provider extension (`pi.registerProvider("agy", ...)`) and YAML overlay under
  `~/.liftgate/ephemeral/` loaded via `PI_CONFIG_FILES` (inheriting any existing
  user/project `extensions`), keeping `~/.omp/agent/{models.yml,config.yml}` and
  `.omp/` 100% untouched and cleaning up both ephemeral files on exit.
- **Pi (`lg pi` / `lg pi-agent`)** writes an ephemeral TypeScript provider
  extension under `~/.liftgate/ephemeral/`, loads it with `-e`, and passes the
  gateway key only as `LIFTGATE_PI_API_KEY` in the child environment, keeping
  `~/.pi/agent/` and `.pi/` untouched.
  With AGY ACP, the managed extension identifies up to four hidden custom
  text items that other extensions add at the end of a request, in `context`
  or `context_with_system`, without saving them. If they are gone in the next
  request, Liftgate can reuse the same session after verifying the branch,
  remaining history and pending calls. It can also restore that session after
  an idle cleanup, but not after a gateway restart. A literal `[mem-cue]` in
  user text has no special meaning. This requires the extension hooks (tested
  with Pi 1.10.0 and 1.11.0) and a client session key. A standalone
  `models.json` setup keeps ordinary prefix matching.
- **DeepSeek Harness (`lg dsh` / `lg deepseek-harness`)** writes an ephemeral
  Cordis overlay under `~/.liftgate/ephemeral/` and passes it as
  `--patch <overlay.yml>` ahead of the profile's own arguments, with the
  gateway key only in `LIFTGATE_DSH_API_KEY`, keeping `$DSH_HOME` (`~/.dsh/`)
  and `.dsh/` untouched.
- Scoped environment variables and temporary settings/catalog files (under
  `~/.liftgate/ephemeral/`) apply **only** to the spawned child process and are
  deleted immediately when the CLI exits.
- **Codex App (`lg cxa`)** keeps threads and archives in `<state-dir>/desktop/sessions/codex-app-default/codex-home`. You can also add Liftgate to your existing window. See [Codex App](#codex-app).
- The dashboard’s **Connect** page lists each harness's data directories on the gateway host. When opened on the loopback gateway’s own origin, the dashboard also shows recent titles from the Codex CLI and Codex App indexes. Use `lg cxa --history-profile <ID>` to reopen a surviving older home in place. Older homes already deleted on exit cannot be recovered by Liftgate.
- **Claude Desktop (`lg cd` or `lg ccd`)** snapshots existing `Claude` / `Claude-3p` state
  into an atomic rollback journal (`~/.liftgate/desktop-journals/`), activates a
  scoped Third-Party Inference (`deploymentMode: "3p"`) profile pointed at
  `/claude-desktop` (including Windows MSIX `LocalCache` and Linux Flatpak
  paths), watches the GUI process in the background, and surgically restores the
  original `deploymentMode` and profile library when Claude Desktop closes
  while keeping conversations and preferences written to the 3P data directory.
- **WorkBuddy (`lg wb`, `lg wba` for WorkBuddy AI)** starts the desktop app with
  `WORKBUDDY_CONFIG_DIR` set to a persistent home under `<state-dir>/workbuddy/`,
  one per build, native home and gateway endpoint. The native home is
  `WORKBUDDY_CONFIG_DIR`, then `CODEBUDDY_CONFIG_DIR`, then `~/.workbuddy`
  (`~/.workbuddy-ai` for WorkBuddy AI). Its history (`projects/`,
  `file-history/`) is linked from there, created empty when missing so the
  first conversation already lands in your own history, and its plans, blobs,
  agents, plugins, skills, commands and `CODEBUDDY.md` are linked once they
  exist (directory junctions on Windows); settings, MCP servers and approvals
  belong to the Liftgate home. Its `models.json` lists the gateway's
  models as OpenAI Responses entries pointed at
  `/l/workbuddy/<launch>/v1/responses`, with context lengths, output limits and
  reasoning efforts from the gateway catalog. Entries you added yourself, and
  the output limit or default effort you changed in an entry Liftgate wrote,
  are kept on the next launch. Liftgate writes the file only while WorkBuddy
  is closed: a WorkBuddy that is already running is left alone unless you pass
  `--restart`. Each WorkBuddy conversation (`X-Conversation-ID`) is its own
  session of the `workbuddy` harness. Apart from those two empty history
  directories, `lg wb` never writes `~/.workbuddy` or `~/.workbuddy-ai` (only
  `lg config workbuddy` does, below), and Liftgate never reads CodeBuddy
  credentials (`workbuddy-desktop*.info`). Use `--workbuddy-bin <PATH>` (or
  `WORKBUDDY_BIN`, `WORKBUDDY_AI_BIN` for WorkBuddy AI) when the app is not in a
  standard install location.
- Codex CLI and Claude Code default to autonomous mode (`--dangerously-bypass-approvals-and-sandbox`
  for Codex, `--dangerously-skip-permissions` for Claude Code); pass
  `--no-bypass` (or explicit permission/sandbox flags) to keep standard prompts.
- Native subcommands and flags work without needing `--`: local inspection/utility
  commands (`lg cx queue|archive|delete|mcp|plugin|features|-V`, `lg cx resume --help`,
  `lg cc logs|attach|stop|rm|mcp|plugin|purge|-v`, `lg cc agents --json`) run
  directly without booting the gateway, while Liftgate flags (`-m`, `--no-bypass`,
  `--no-code-mode`, `--code-mode-only`, etc.) can appear before or after native
  arguments. Pass `--` (`lg cx -- --help`, `lg cc -- --help`) whenever you want
  verbatim raw argument forwarding.

### Generate images in chat

After signing in with `lg agy login`, start a new chat with one of these commands.

```bash
lg cx -P agy                         # Codex CLI
lg cxa -P agy                        # Codex App
lg cd -P agy                         # Claude Desktop (Cowork)
lg wba -P agy                        # WorkBuddy AI (lg wb for WorkBuddy)
lg cc -P grok --image-provider agy   # Grok for chat, Antigravity for pictures
```

Try “Draw a 512×512 red origami crane icon on a transparent background. Return a PNG.”
For a variation, ask the agent to use the previous file as a reference.
The tool returns the picture and saves a private copy under `<state-dir>/images/`
on the harness computer, even with a remote gateway. Remote generation sends
the prompt and reference pixels to the selected gateway and provider.

The image tool follows the launch route. Use `--image-provider` or
`LIFTGATE_IMAGE_PROVIDER` to select an image route independently. Each output
uses provider quota. Existing approval settings still apply. For a running
Codex App that has not loaded the tool, save work and relaunch with
`lg cxa -P agy --restart-app`. In WorkBuddy, trust `liftgate_images` under
**Connectors → Custom connectors** before starting the first image task.

See [tool discovery](harness-tools.md#image-generation) for other harnesses,
manual MCP setup and opt-out, and [Images](api.md#images) for the full parameter list.

### Codex App

**Use your existing window and history.** Run `lg cxa --gateway-info -P agy` (also `lg cx --app --gateway-info`). In Settings → Model Providers & Gateways → Add → Gateway or custom provider, enter the name and Base URL as described in the [official setup guide](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway?gateway-auth=api-key). Keep the selected route and `/v1`, for example `http://127.0.0.1:8787/p/agy/v1`. Avoid copying a temporary `/l/codex/…` launch URL. Start a new chat to check the default. Existing threads can retain their provider.

- Choose None for an unkeyed loopback gateway. For a keyed gateway, choose Environment Variable and enter the name `AGY_GATEWAY_API_KEY`. The process starting the App needs that variable. Keep secrets out of URLs, command arguments and TOML. For paired HTTPS remotes, use the launcher below. The machine sign-in key cannot serve as an inference API key.
- **Local gateway.** Run `lg cxa --local --gateway-info -P grok-acp`. Put the printed `model_catalog_url` line in the existing `[model_providers.<id>]` table for this provider. For example, with `base_url = "http://127.0.0.1:8787/p/grok-acp/v1"`, use `model_catalog_url = "http://127.0.0.1:8787/p/grok-acp/v1/codex-models"`. The printed URL also preserves your default model and tool mode. Keep the origin and provider path identical. The URL only affects this provider.
- **HTTPS gateway with an inference API key.** Recent Codex versions can [discover the catalog](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/model-provider/src/models_endpoint.rs#L87-L108) from a custom HTTPS Base URL without a query string. Liftgate 0.3.50 includes picker metadata on versioned `GET /v1/models` probes. If the response exceeds [Codex's 1 MiB limit](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/model-provider/src/models_endpoint.rs#L285-L295), use an explicit `model_catalog_url` ending in `/codex-models` on the same provider path. Continue using `lg cxa --remote` for paired or SSH connections.
- **File fallback.** On clients without URL support, put the printed `model_catalog_json` line before the first TOML table. This static setting affects the entire profile and [takes precedence over the URL](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway?gateway-auth=api-key#configure-your-model-catalog). Rerun the command when models change. Remove the file setting before switching to native discovery. After a cold start, refresh the picker once the providers are ready if it initially shows fallback models. Restart Codex after editing settings. The command saves a catalog in Liftgate's state directory and leaves the original Codex configuration untouched.
- Codex [defaults to cached web search](https://developers.openai.com/codex/config-basic/#web-search) and can send this tool even on a plain text turn. For a route without cached search, such as Antigravity, set `web_search = "disabled"` at the top of `config.toml`. Choose `"live"` only if you want live searches. Other profiles using the same file can inherit this setting. The built-in browser and Computer Use are separate desktop tools.
- In a managed home, `lg cxa` and `lg cx` keep your explicit search setting. Liftgate uses its existing live-search default when the source has no search preference. A gateway that cannot honor cached search rejects the request before starting inference.

**Open Liftgate beside your signed-in App.** Start in a project directory with any of these commands.

```sh
lg cxa                          # start once, then focus the same profile
lg cxa ../another-project       # open a project in that instance
lg cxa --local                  # select the local gateway
lg cxa --remote sg              # a paired remote or an explicit endpoint
lg cxa --remote ssh://workbox   # OpenSSH host, gateway on remote loopback port 8787
lg cxa --resume THREAD_UUID     # reopen a thread from this App profile
```

A fresh launch uses your configured gateway. While the window is open, a plain invocation keeps its current destination. An explicit change applies to the next request in every open thread. A streaming response finishes on the original gateway. Launch overrides leave the global selection unchanged. See [paired remotes](remote.md) for HTTPS setup.

On macOS the launcher asks the bundled App Server to refresh the model picker when the catalog changes. The official CLI remains the App's direct child and handles desktop tools and approvals. A custom CLI on Unix can opt in with `--codex-bin` at launch. If the App still shows the old catalog, run `lg cxa --restart-app` after the current turn finishes. This can also be necessary on Windows.

OpenSSH uses noninteractive authentication and checks the host key. An optional private file at `~/.liftgate/desktop/ssh/workbox.conf` can define `Host workbox`, `HostName`, `User` and `IdentityFile`. This also enables the short form `--remote workbox`. A saved gateway with that name takes precedence. The launcher forwards each connection over SSH without opening a public port.

The launcher isolates `CODEX_HOME`, SQLite and Electron data, including on macOS builds named `ChatGPT.app`. One Liftgate profile keeps its projects, threads and archives across local and remote launches. Your personal account and its history stay separate. The App gets a temporary loopback token. The watcher cleans up the token, route and generated settings on exit. Use `--restart-app` to reopen only the selected Liftgate profile after changing binaries or tool mode. Use `--ephemeral` for a disposable window.

**Choose a model once, then set Effort.** Codex App and CLI share the picker. Hydrogen offers Low through XHigh when the provider lists all four variants. Carbon with three variants ends at High. Old suffixed IDs still work in saved threads and as `-m` defaults. Shared catalogs qualify families with `@instance` to keep similarly named models on the intended provider. Direct API clients can still use the original IDs from `/v1/models`.

To use [Grok Build](https://github.com/xai-org/grok-build), sign in to the official CLI on the gateway host and run `lg provider test grok-acp` there. Launch `lg cxa -P grok-acp` for just that account. For a shared picker use the default route with verified providers. Use `lg cxs models --refresh` to update the running App’s menu without changing its gateway. The provider test opens an ACP session without sending a prompt.

On a new optimized Grok ACP session, Liftgate identifies the Codex workspace tools in the first prompt. The names and accepted inputs come from the registered MCP catalog. This helps distinguish the caller's tools from similarly named host tools. It does not enforce process isolation. In **Overview**, check the actual tool calls to see which requests reached Codex. A single command can go through `exec_command` in hybrid mode.

- Grok Build supplies the account's available models, active windows and per-model presets. For example, a CLI listing Low through XHigh for Grok 4.7 and Low through High for Grok 4.5 produces exactly those two menus. A fixed model has no Effort control. Selecting a model never requires appending the effort to its ID.
- CodeBuddy uses each model’s ACP `effortOptions` and reads the updated thought-level setting after a model switch. When no specific default is supplied, the picker prefers High if supported. [Pi](https://github.com/earendil-works/pi/blob/v1.10.0/packages/ai/src/models.ts#L1316-L1329) maps `off` to Codex `none`, removes disabled levels and opts into XHigh or Max per model. Oh My Pi uses the listed `thinking` choices or the RPC effort list and default. An explicit signed-out response from either Pi CLI clears unavailable models.
- To delegate from a Liftgate chat, ask Codex to use the model ID in `list_agent_models` with a separate reasoning effort. For example, ask a Gemini parent to spawn a `grok-4.7` worker with Low effort, wait for its answer, and follow up with that worker. Use an explicit `@instance` where the picker supplies one. The parent and child can use different gateway providers and consume their respective quotas.

For a verified Codex App Server subscription, Liftgate asks the official CLI for its visible models, effort levels and defaults through `model/list` at startup and on `lg provider test`. If the CLI is unavailable it keeps the last successful list in memory, falling back to built-in presets on a cold start. API key profiles use their own settings. An explicit `codex_efforts` entry can set the preferred level within the supported list.

For providers with a native effort field, the picker follows the specific model and transport. The [Responses API](https://developers.openai.com/api/docs/guides/reasoning) and Codex App Server can offer different settings for the same model. If a compatible service has its own limits, add a `codex_efforts` map to its existing provider profile in `providers.json` on the gateway host. This setting applies to field-based drivers. It can narrow the levels advertised by a CLI or supported by the Anthropic and Gemini codecs. An unavailable setting is omitted. Antigravity uses its listed variants. Grok Bot and Gemini App keep their fixed controls. Use the provider's exact model ID. The first value is the default. An empty list disables the control.

```json
{
  "codex_efforts": {
    "my-model": ["medium", "low", "high"],
    "fixed-model": []
  }
}
```

Only list settings the service supports. The recognized levels are `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra` and `persistent`. A model marked `supports_reasoning: false` stays disabled. Reselect the gateway to refresh the catalog.

For [Browser Use](https://learn.chatgpt.com/docs/browser), open the target chat in a desktop window. For [Computer Use](https://learn.chatgpt.com/docs/computer-use) on macOS, check Settings → Computer use → Any App, Accessibility and Screen Recording. The persistent launcher remembers the bundled browser and computer plugin switches. Explicit settings in your source profile take precedence. It does not save new site or app approvals in those switches. Tool results and screenshots can reach the gateway and its model provider. Use a trusted endpoint.

**Choose permissions.** A fresh `lg cxa` launch defaults to [Full Access](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/utils/approval-presets/src/lib.rs#L50-L61). With `approval_policy = "never"` and unrestricted file and network access, Codex can act outside the project without prompting. Use a trusted provider. The original window keeps its own settings.

- `lg cxa --approve-for-me` uses the workspace-write sandbox, `approval_policy = "on-request"` and `approvals_reviewer = "auto_review"`. [Codex](https://learn.chatgpt.com/docs/config-file/config-reference) decides what needs review. Guardian runs separately with its selected model and effort. It can deny a request or refer it to the user. For a single CLI session use `lg cx --approve-for-me`.
- `lg cxa --full-access --restart-app` switches the managed profile back to Full Access. `lg cxa --no-bypass --restart-app` instead inherits the configured sandbox and review policy. Save active work before restarting. Reusing a running window or changing its gateway keeps its current mode. Pass `--approve-for-me` again after a full quit to opt in on a new launch.
- The App can select permissions for an individual thread. Organization requirements, browser, desktop and operating system permissions still apply. Session tools use native MCP approval rules. Waking a closed managed window for a peer message uses the configured policy.
- On Windows, a Full Access launch sets `windows.sandbox = "unelevated"` in the managed profile, because the App turns Full Access off until a sandbox is ready and the elevated one cannot be set up in this mode. Threads you switch to a sandboxed mode in that window use the unelevated sandbox. `--approve-for-me` and `--no-bypass` keep the sandbox from your configuration, and the App may ask you to finish its Windows setup. Your own Codex settings do not change.

### Use both Codex windows

`lg cxs` pairs the original Codex home (`native`) and the default `lg cxa` home (`liftgate`) on this computer. Start each desktop once. Use the CLI directly for individual operations. To let both models use the tools, opt in with `lg cxs link` from the installed binary. This changes one MCP entry in the original Codex configuration. A running Liftgate desktop can pick up the same entry without restarting. Open a new chat in each window.

```sh
lg cxs link
lg cxa --remote sg --approve-for-me  # substitute your remote, or use --local
lg cxs list --side native --search 'release'
lg cxs read THREAD_UUID --limit 3
lg cxs list --parent THREAD_UUID
lg cxs read AGENT_UUID
lg cxs continue THREAD_UUID
lg cxs open THREAD_UUID
printf '%s' 'Which checks passed?' | lg cxs send THREAD_UUID --wait 60
lg cxs status THREAD_UUID MESSAGE_UUID
```

A new link lets either model send messages and continue selected chats without a second approval prompt. Messages can start a turn on the receiving side. Link only profiles and providers you trust. Repeat `link` to keep the current policy. Existing v0.3.44 links keep Codex review. Choose `lg cxs link --approvals direct` for direct delivery or `lg cxs link --approvals codex` to use the current Codex approval policy. Check `managedRefresh` after changing the link. With `updated` or `current`, use new chats. With `nextLaunch`, start the managed App or repeat the command after the current launch finishes. With `deferred`, check for a conflicting entry and retry.

- **Resume or branch.** `open` returns to the owner. `continue` takes completed user and assistant text into a new thread with the receiving profile's login, model and permissions. Repeat it to reuse the branch. Later edits are independent. Use `--fresh` for a new snapshot or `--last 5` for a new branch with only the last five completed turns.
- **Check delivery.** `send` reads standard input and queues a new user turn in the original thread. `--queue-only` skips opening the window. A sleeping chat can wait until you resume it. Save `messageId`, check `status` before retrying and use `read` for the reply. `queued` and `delivered` do not confirm that the turn finished.
- **Inspect native subagents.** As of 0.3.48, `list --parent` shows direct subagents with their model and Effort. From 0.3.49, `read` takes the returned agent ID and checks its parent in the current account. Supply `--parent THREAD_UUID` on 0.3.48, for an agent you have not listed recently or to require an exact parent. Use a child's ID as the next parent to look deeper. In a paired chat try “Check which subagents the last Liftgate task used. Verify their models, effort and final replies.” Ask the parent to send messages or follow up with its workers.
- **Control access.** [Session tools and limits](harness-tools.md#between-profiles) covers what the other model can see. Tool results and continued history may reach its provider. `lg cxs unlink` revokes the managed MCP connection. It keeps existing conversations and previously sent messages.

### Ask a subscription chat to run a Liftgate task

Keep your ChatGPT subscription as the original window's provider. Start your persistent Liftgate App once and explicitly enable delegation on this computer. Use v0.3.47 or later on the launcher and gateway. The gateway enforces the selected provider inside the original route and refuses delivery if that provider leaves the graph.

```sh
lg cxa --remote sg .       # or lg cxa --local .
lg cxs link --approvals delegate
lg cxs models --refresh --provider grok-acp
```

Start a new chat in the original App. Try asking “Use the Liftgate session tools to start an independent task with Grok Build `grok-4.7` at Low effort. Review the pending diff without editing files. Wait for the reply and summarize it.” The task runs in the sender's workspace with the **managed profile's permissions**. Full Access lets it execute commands and change files on this computer. Its provider receives the task, workspace instructions and any context the agent reads. The helper passes no parent conversation history.

The original App's [native subagents inherit their parent's provider](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/core/src/tools/handlers/multi_agents_tests.rs#L989-L1040). A delegated Liftgate conversation has its own persistent ID. It appears in the managed profile and can be reopened, messaged or continued. A worker requiring desktop interaction should be continued in its owning App. Browser and Computer Use depend on the desktop and operating system granting access.

The CLI can start the same kind of task without enabling MCP delegation. Run it inside the project, or pass `--cwd`. Use standard input for the task.

```sh
lg cxs models --search carbon
printf '%s\n' 'Review the diff and report regressions. Leave files unchanged.' |
  lg cxs start --provider grok-acp --model grok-4.7 --effort low --wait 60
lg cxs wait THREAD_ID MESSAGE_ID --timeout 60
lg cxs open THREAD_ID
```

- `start` returns the model, provider, effective effort and a receipt. Omit `--effort` for the picker default. A fixed model takes no effort. Use a listed `@instance` ID or `--provider` to disambiguate identical names. Hidden aliases and multi-owner routes are excluded.
- `--wait` controls how long the caller waits. The worker continues after the terminal exits. It keeps the gateway and provider route selected at startup for every tool round, even if the managed window switches gateways. Its native subagents also stay on that provider. To mix providers, start separate tasks or use the managed window with a shared picker. A timeout is not a reason to start another task. Reuse the receipt with `wait`. For a follow-up, ask to send a message to the thread and open it to wake the managed App.
- `lg cxs link --approvals direct` turns off new delegation while retaining messages and continuations. `lg cxs unlink` removes the pairing. The grant is checked again after the task text arrives. Revocation waits for a submission already being written. Accepted tasks keep running.

## Providers (`lg provider`, `-P`)

Every launcher runs on the default provider unless you pick one for that
session with `-P/--provider <id>[@optimized|passthrough]` (and optionally
`--opt <mode>`). Lowercase `-p` always passes through to the harness.

```bash
lg provider                      # providers, readiness, the default (★)
lg provider login openai         # store a key (hidden prompt) and test it
lg cx -P openai                  # this Codex session on OpenAI
lg cc -P anthropic@passthrough   # Claude Code on Anthropic, context verbatim
lg oc --opt passthrough          # default provider, no gateway rewriting
lg provider use anthropic        # default for new sessions
```

SDKs pin a provider with a `/p/<id>` base URL (`http://127.0.0.1:8787/p/openai/v1`).
The full guide — built-in providers, custom endpoints, credentials, routing and
optimization modes — is [Providers](providers.md).

## Context windows

Use `lg cx` or `lg cc` to load the running gateway's context policy. Liftgate
uses warm ACP sessions, single-turn `session/prompt` calls, and client-side
compaction with zero background replay turns:

| Model family | Declared window | Auto-compact threshold |
| --- | --- | --- |
| Gemini | 500,000 | 425,000 |
| Claude | 200,000 | 170,000 |
| GPT-OSS | 128,000 | 110,000 |

Upstream `agy acp` enforces an internal post-turn auto-compaction threshold at
`524,288` tokens (`50%` of the `1,048,576`-token `usage_update` window) on
Gemini sessions; advertising `500,000 / 425,000` leaves safe output headroom so
client `/compact` runs on the warm session before upstream compaction fires.
Codex reads the policy per model from its catalog. Claude Code uses
`modelSettings.autoCompactWindow` (requires v2.1.288 or later); when Claude
models, or the model you start with, share a canonical Claude name, the smaller
threshold wins. That can compact sooner than the table. Other vendors' models
keep their own threshold, whether you start with them or switch with `/model`. See the official
[Claude context settings](https://code.claude.com/docs/en/model-config#context-window-and-auto-compaction).

Every ACP `session/prompt` has a `176,000`-byte text budget (safely below
Antigravity's `191,579`-byte single-turn truncation boundary). When an active turn or tool
result exceeds that single-turn budget, Liftgate automatically middle-truncates
only the oversized block(s) on clean line boundaries (preserving ~55% of the
beginning and ~45% of the end), atomically saves 100% of the lossless original
payload to `~/.liftgate/spills/`, and cites the exact local file path and
omitted line range in the marker so client agents can read any needed middle
lines on demand—while keeping smaller sibling tool results untouched and
preserving warm `SessionPool` reuse on subsequent turns. Cold replays, compacted
tool catalogs, and oversized `web_fetch` pages follow the same lossless spill
policy, and genuine context-window overflows emit standard
auto-compactable errors (`context_length_exceeded` for Codex and `prompt is too
long: N tokens > M maximum` for Claude Code). Client `/compact` reuses a
matching warm session before retiring it.

## Hybrid MCP Tool Bridge

By default (`--mcp-tool-bridge`, `AGY_MCP_TOOL_BRIDGE=true`, or
`mcp_tool_bridge: true` in `~/.liftgate/settings.json`), Liftgate runs an
authenticated loopback-only (`127.0.0.1`) HTTP MCP server with a per-session
256-bit token and mounts caller tools onto each `agy acp` session within an
Eager-safe budget (`<= 24` MCP slots) so `agy acp`'s 50-tool Eager ceiling never
evicts large coding tools (`exec`, `exec_command`, `Bash`):

- **Single-prompt native suspension**: when the model invokes a bridged client
  tool, Liftgate parks the live `session/prompt` turn on the loopback MCP
  call, immediately streams standard OpenAI `function_call` / `custom_tool_call`
  or Anthropic `tool_use` items to the client, and resumes the parked MCP
  channel as soon as the next HTTP request supplies matching tool results
  (whether via stateful `previous_response_id` or stateless `input` / `messages`
  arrays)—keeping multi-step tool cascades inside one `session/prompt` turn for
  consistent ~93%+ prompt KV cache hits without replica-sharding misses.
- **Adaptive namespace hubs & 0-RTT `search_client_tools`**: small sessions
  (`<= 20` tools and `<= 22 KiB` wire schemas) expose every tool 1:1. When large
  connector packs are attached (e.g. 128+ tools across GitHub, TUI, and
  multi-agent plugins), core coding tools (`exec`, `wait`, `REPL`,
  `exec_command`, `write_stdin`, `Bash`, `Read`, `Edit`, `Write`, `Grep`, `Glob`)
  stay 1:1 while connector families collapse into `ns__<namespace>` hubs
  paired with `call_client_tool` and gateway-local
  `search_client_tools` (resolved in-memory in `< 0.1 ms` with zero
  client round-trips and automatic required-parameter preflight self-healing;
  see [MCP tool virtualization](mcp-tool-virtualization.md)).
- **Client tools on MCP.** The bridge carries custom tools such as
  `apply_patch` as well as function tools. Connector additions update the
  live routing table. A tool-bearing `agy` turn falls back to XML when
  the bridge is disabled or the loopback listener is unavailable. User `Esc` interrupts,
  new user messages without tool results, mid-session model switches, and
  `/compact` unwind suspended turns non-destructively via `session/cancel` so
  the warm session stays reusable.
- **Live toggle**: pass `--no-mcp-tool-bridge` (`AGY_MCP_TOOL_BRIDGE=false`) at
  startup, press `b` in `lg top`, click **MCP 原生工具挂起桥接** in the Web
  Dashboard, or `POST /api/telemetry/mcp-tool-bridge` to switch between
  MCP and XML for `agy`. CodeBuddy requires MCP. Grok Bot uses its own
  desktop MCP plugin and falls back to XML when it cannot attach the plugin.
  Gemini App always uses XML.

### Keep workspace operations in the client

The built-in `agy` instance defaults to `--agy-client-workspace auto`. For a
new conversation, Liftgate looks for both a shell and a file editor or patch
tool in the client's declarations. It can use direct tools or explicit Code
Mode bindings. If it finds both, a [custom main agent](https://antigravity.google/docs/subagents/)
leaves file and shell operations to the client. The client enforces its
permissions. Partial toolsets and passthrough mode use a general agent. Neither
has tools of its own on the gateway host. An agy that is too old for these
agents is not used. The error then says to run `lg agy update`.

The two profiles can serve different clients on one gateway. A continuation
keeps its original profile even when it omits the tools. Other `agy` instances
keep their launch settings. Code Mode remains an independent choice.

| `lg start`, `lg serve` or `lg restart` option | Built-in instance |
| --- | --- |
| `--agy-client-workspace auto` | Choose from the tools for each new session. |
| `--agy-client-workspace true` or the bare flag | Require the client profile for all sessions. |
| `--agy-client-workspace false` | Always use the general agent. |

An ordinary restart retains the saved choice, including older boolean settings.
Run `lg restart --agy-client-workspace auto` to restore automatic selection.
Switching to an incompatible profile starts a fresh ACP session. The agents live
in Liftgate's own `~/.liftgate/agy-sessions/` and leave project and global agent
files untouched.

## Configure local or global client files (`liftgate config`)

If you prefer running bare `claude`, `codex`, `opencode`, `omp`, `pi`, or `dsh`
directly, let
`liftgate config` (alias `liftgate setup` / `lg cfg`) generate or
non-destructively merge the live model catalog and provider config for you:

```bash
liftgate config                     # write .claude/settings.local.json + .codex + opencode.json + .omp + .pi + .dsh
liftgate config claude --global     # merge into ~/.claude/settings.json
liftgate config codex --global      # merge [model_providers.agy] + catalog into ~/.codex/
liftgate config opencode --global   # merge provider.agy into ~/.config/opencode/opencode.json (alias: `oc`)
liftgate config omp --global        # merge providers.agy + modelRoles into ~/.omp/agent/{models.yml,config.yml}
liftgate config pi --global         # merge providers.agy + defaultProvider into ~/.pi/agent/{models.json,settings.json}
liftgate config dsh --global        # merge llm-pi-ai-liftgate into ~/.dsh/cordis.patch.yml + 0600 ~/.dsh/.credentials.yaml
liftgate config --print             # preview generated config without writing files
liftgate config --uninstall         # remove only Liftgate-managed keys (--global for ~/)
```

Existing unrelated user settings (`mcpServers`, `hooks`, `[mcp_servers.*]`,
`[projects.*]`, custom `env` entries) are preserved, and a one-time
`*.liftgate.bak` backup is created before updating an existing file.

## Codex CLI

Prefer `lg cx` for automatic configuration. For manual setup, **1. export the
model catalog** so `/model` has the correct per-model window and compaction policy:

```bash
mkdir -p ~/.codex
curl -fsS "http://127.0.0.1:8787/v1/codex-models?default_model=gemini-4-carbon-high" -o ~/.codex/agy-models.json
```

```powershell
New-Item -ItemType Directory -Force -Path "$HOME\.codex" | Out-Null
Invoke-WebRequest "http://127.0.0.1:8787/v1/codex-models?default_model=gemini-4-carbon-high" -OutFile "$HOME\.codex\agy-models.json"
```

**2. Add the provider** to `~/.codex/config.toml`:

```toml
model = "gemini-4-carbon-high"
model_provider = "agy"
# Absolute path from step 1; on Windows use forward slashes, e.g. "C:/Users/you/.codex/agy-models.json"
model_catalog_json = "/Users/you/.codex/agy-models.json"
web_search = "live"

[model_providers.agy]
name = "Liftgate"
base_url = "http://127.0.0.1:8787/v1"
wire_api = "responses"
# If the gateway runs with --api-key <key>, uncomment and export AGY_GATEWAY_API_KEY=<key>:
# env_key = "AGY_GATEWAY_API_KEY"
```

**3. Run `codex`.** Behind an HTTP proxy, keep loopback off it first:
`export NO_PROXY="127.0.0.1,localhost,::1"`.

Remove old blanket `model_context_window` / `model_auto_compact_token_limit`
overrides when migrating an existing setup, or rerun `lg config codex --global`
to update the managed keys. The new catalog's `max_context_window` also caps
old global overrides in current Codex versions; older clients may not honor
that cap, so clearing stale overrides is still recommended. Keep the exported
catalog synchronized with the gateway's current mode.

**Code Mode in the CLI and App.** `lg cx` and new `lg cxa` profiles default to
hybrid mode. Select it explicitly with `--code-mode`, use `--code-mode-only`
to run workspace tools through JavaScript, or use `--no-code-mode` for direct
tools. Codex may keep host controls such as collaboration separate even in
strict mode. For manual setup, pair `-c features.code_mode=true` with
`/v1/codex-models?tool_mode=code_mode`.

With Code Mode enhancements on, Liftgate checks which methods Codex actually
declares inside `exec`. A cell can combine independent reads, search and
follow-up lookups, or a check with a permitted plan update.
A standalone command, long build, terminal
session or patch can use its direct tool when available. Use `wait` with a
cell ID and `write_stdin` with a command session ID. If Codex declares
both `image` and `tools.view_image`, a cell can inspect a successful
render by its absolute path. A successful render alone does not establish
that the image is correct.

On the loopback MCP bridge, a model can use `exec` to read a definition
and its callers together. It can submit a patch alone or include local
checks in the same call. Checks start only after Codex confirms the edit. A
running check returns a session ID. Use `write_stdin` with empty input
to get its exit status. Each batch accepts up to 12 commands, with at
most 6 calls in flight. Keep dependent steps in one command so a formatter
finishes before a build reads the files it changes.
The client still handles approvals and sandboxing. See
[command batches](mcp-tool-virtualization.md#codex-command-batches).

With Code Mode enhancements enabled, invalid fields in a declared MCP
function can be reported by path before dispatch. A long output preview
can include a numbered failure or a short result field. Its reader range includes
any line split at a preview boundary. For batches of successful searches
and numbered reads, the preview may show a filename once above a group of
matches. The saved result retains the original paths and line numbering.

For large results, filter at the source and use a separate `text()` for
each excerpt. When spilling is enabled, the gateway can keep short items in
view and share the remaining space across long ones. If the full result
still needs a spill, one `read_context_spill` reference serves the whole
cell. It can recover only the data Codex sent. See the
[output limits](mcp-tool-virtualization.md#codex-cell-output).

**Progress in Codex App and CLI.** The default workspace prompt leaves the
opening message and choice of workflow to the model. Caller instructions
and the requested output format still apply. Codex can show a checklist
when it offers `update_plan` and the current mode permits it.

When checking an external job, the model can use `clock.sleep` between checks
and show the next check in the App's Up Next area with `update_up_next`.
Liftgate keeps these controls directly available when Codex supplies them.
A running shell command uses `write_stdin` with its session ID and `chars=""`
to check progress. A yielded JavaScript cell uses `wait` with its cell ID.

During interactive agy work, a minute without a chat update or reminder
can trigger a short reminder alongside a completed workspace tool result.
It asks the model to share a new finding or blocker if there is one.
The gateway skips native sleeps, running command polls and yielded cells.
Open **System prompt → Progress reminder** on that turn to read the text.

## Claude Code

Prefer `lg cc` for model-specific settings. This manual example uses a
conservative 110k auto-compact window for every model. Set the variables for one shell:

```bash
export ANTHROPIC_BASE_URL="http://127.0.0.1:8787"
export ANTHROPIC_AUTH_TOKEN="local-agy"
export ANTHROPIC_MODEL="gemini-4-carbon-high"
export ANTHROPIC_SMALL_FAST_MODEL="gemini-4-hydrogen-low"
export CLAUDE_CODE_AUTO_COMPACT_WINDOW="110000"
export NO_PROXY="127.0.0.1,localhost,::1"
claude
```

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:8787"
$env:ANTHROPIC_AUTH_TOKEN = "local-agy"
$env:ANTHROPIC_MODEL = "gemini-4-carbon-high"
$env:ANTHROPIC_SMALL_FAST_MODEL = "gemini-4-hydrogen-low"
$env:CLAUDE_CODE_AUTO_COMPACT_WINDOW = "110000"
$env:NO_PROXY = "127.0.0.1,localhost,::1"
claude
```

Or keep them in `~/.claude/settings.json` (or a project's
`.claude/settings.local.json`):

```json
{
  "model": "gemini-4-carbon-high",
  "env": {
    "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787",
    "ANTHROPIC_AUTH_TOKEN": "local-agy",
    "ANTHROPIC_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_SMALL_FAST_MODEL": "gemini-4-hydrogen-low",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "110000",
    "NO_PROXY": "127.0.0.1,localhost,::1"
  }
}
```

Without `--api-key`, any non-empty `ANTHROPIC_AUTH_TOKEN` passes Claude Code's
local check; with `--api-key <key>`, set it to `<key>`.

> **Note on Claude Code Mode (`REPL`)**: Liftgate's `/v1/messages` adapter
> supports `REPL` sandbox schemas, `claude-fable-*` family resolution,
> `container` / `allowed_callers` / `caller` fields, and Auto Mode code-review
> classifiers, and when a turn declares `REPL` its bridge rules make one `REPL`
> script the default for multi-step workspace work (`claude_repl` in the
> dashboard). Upstream Claude Code Mode is experimental and off by default
> (`CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1`, `v2.1.323+`), runs only in an
> interactive terminal `claude` session with Opus 5.5, Sonnet 5.5, Haiku 5.5 or
> Fable 5.2, and "can't be used through a gateway": with `ANTHROPIC_BASE_URL`
> set, Claude Code starts with "it isn't offered yet through a gateway or proxy"
> ([official docs](https://code.claude.com/docs/en/code-mode)). `lg cc`
> sessions therefore send `Bash`/`Read`/`Edit` and get the Bash-first contract
> (`claude_bash_first`); the `REPL` contract applies once Claude Code offers
> Code Mode through gateways.

## OpenCode

Prefer `lg oc` (`liftgate opencode`) for zero-side-effect automatic setup across
both OpenCode v1.x and OpenCode v2.x (`v2.3+`), or run
`lg config opencode --global` to sync `~/.config/opencode/opencode.json`
(respects `OPENCODE_CONFIG_DIR` and `XDG_CONFIG_HOME`).

For manual setup, add the `agy` provider to `~/.config/opencode/opencode.json`
(or `./opencode.json` in your project):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "model": "agy/gemini-4-carbon-high",
  "small_model": "agy/gemini-4-hydrogen-low",
  "experimental": {
    "full_codemode": true
  },
  "provider": {
    "agy": {
      "npm": "@ai-sdk/anthropic",
      "name": "Antigravity (Liftgate)",
      "options": {
        "baseURL": "http://127.0.0.1:8787/v1",
        "apiKey": "local-agy",
        "timeout": 1800000
      },
      "models": {
        "gemini-4-carbon-high": {
          "name": "Gemini 4 Carbon (High)",
          "tool_call": true,
          "limit": { "context": 500000, "output": 64000 },
          "modalities": { "input": ["text", "image"], "output": ["text"] }
        },
        "gemini-4-hydrogen-low": {
          "name": "Gemini 4 Hydrogen (Low)",
          "tool_call": true,
          "limit": { "context": 500000, "output": 64000 },
          "modalities": { "input": ["text", "image"], "output": ["text"] }
        }
      }
    }
  }
}
```

- **Code Mode (`@opencode/codemode`)**: `lg oc` and `lg config opencode` enable
  OpenCode v2 full Code Mode (`experimental.full_codemode: true` /
  `OPENCODE_FLAGS=full_codemode`, and `OPENCODE_EXPERIMENTAL_CODE_MODE=true` on
  OpenCode v1.x) by default so built-in file/shell/edit tools, `Bun.file` /
  `Bun.write` / `Bun.Glob`, and MCP/namespace tools compose inside `execute`;
  pass `lg oc --mcp-code-mode` to keep built-in file/shell tools direct while
  retaining `execute` for MCP/namespace tools, or `lg oc --no-code-mode` to
  expose all tools directly (virtualized within `<= 24` Eager slots by
  Liftgate's `OpenCodeToolProfile`). OpenCode 1.x has no full Code Mode:
  `OPENCODE_EXPERIMENTAL_CODE_MODE=true` only adds `execute` for MCP tools
  (OpenCode drops it when no MCP server is configured), so built-in tools stay
  direct calls there and `--full-code-mode` has no effect.
- **Calibrated compaction & fast lanes**: `limit.context = 500000` aligns
  OpenCode's default `15%` buffer directly with `425,000` tokens (safely below
  `agy acp`'s `524,288` internal ceiling), while OpenCode's `patch`
  (`{ "patchText": "..." }`) receives 0-RTT Lark V4A preflight self-healing and
  session titles / summaries route to ephemeral Flash sessions.

## Oh My Pi (`omp`)

Prefer `lg omp` (`liftgate omp`, alias `lg oh-my-pi`) for zero-side-effect
automatic setup, or run `lg config omp --global` to sync
`~/.omp/agent/models.yml` + `~/.omp/agent/config.yml` (honoring `OMP_PROFILE` /
`PI_PROFILE`, `PI_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, and `$XDG_DATA_HOME/omp`).
Running `lg config omp` inside a project writes `.omp/liftgate-agy-provider.ts`
and merges `.omp/config.yml` without touching global `~/.omp/agent` files.

For manual global setup, add `providers.agy` to `~/.omp/agent/models.yml` and
point `modelRoles` in `~/.omp/agent/config.yml` at `agy/<model>`:

```yaml
# ~/.omp/agent/models.yml
providers:
  agy:
    baseUrl: http://127.0.0.1:8787/v1
    apiKey: local-agy
    api: openai-responses
    authHeader: true
    compat:
      supportsStore: false
      statefulResponses: false
      supportsDeveloperRole: true
      supportsReasoningEffort: true
      supportsReasoningSummary: true
      supportsToolChoice: true
      streamIdleTimeoutMs: 1800000
    models:
      - id: gemini-4-carbon-high
        name: "Gemini 4 Carbon (High)"
        api: openai-responses
        reasoning: true
        thinking:
          mode: effort
          efforts: [low, medium, high]
          defaultLevel: high
        input: [text, image]
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
        contextWindow: 500000
        maxTokens: 64000
        preferWebsockets: false
```

```yaml
# ~/.omp/agent/config.yml
inlineToolDescriptors: "off"
modelRoles:
  default: agy/gemini-4-carbon-high
  slow: agy/gemini-4-carbon-high
  plan: agy/gemini-4-carbon-high
  task: agy/gemini-4-carbon-high
  vision: agy/gemini-4-carbon-high
  smol: agy/gemini-4-hydrogen-low
  commit: agy/gemini-4-hydrogen-low
  tiny: agy/gemini-4-hydrogen-low
  memory: agy/gemini-4-hydrogen-low
  widget: agy/gemini-4-hydrogen-low
```

- **Code Mode and permissions**. Liftgate keeps independently declared file
  and shell tools available alongside `eval` and `wait`. A print-mode client may
  reject `eval` when it cannot ask for approval. Direct tools keep their own
  schemas and permissions. Use `lg omp --full-code-mode` to expose MCP servers
  inside `eval` or `lg omp --no-code-mode` to disable `eval`. When OMP receives
  `--no-extensions`, Liftgate supplies its provider explicitly and skips automatic
  extension discovery. See [harness tools](harness-tools.md).
- **Hashline-safe `edit` & MCP virtualization**: Oh My Pi's default `hashline`
  `edit` tool (`[path#TAG]` + `PUT N.=M:` envelopes inside `*** Begin Patch`,
  both JSON `{ input }` and custom Lark grammar) passes through untouched without
  false OpenAI V4A rejections, while `apply_patch` receives 0-RTT V4A healing and
  large `mcp__<server>_<tool>`, `memory`, and `session_state` toolsets fold
  cleanly into `ns__*` hubs via `OmpToolProfile`.

## Pi (`pi`)

Prefer `lg pi` (`liftgate pi`, alias `lg pi-agent`) for zero-side-effect sessions: Liftgate registers an ephemeral TypeScript extension via `-e <provider.ts>` (`LIFTGATE_PI_API_KEY` in memory), selects `--provider agy --model <model>`, and activates QuickJS Code Mode via `--tools +codemode` unless `--no-code-mode` or custom tool flags are passed.

For persistent setup, run `lg config pi --global` (merges `providers.agy` into `~/.pi/agent/models.json` with `0600` permissions and sets `defaultProvider` / `defaultModel` / `defaultTools: ["+codemode"]` in `~/.pi/agent/settings.json`, honoring `PI_CODING_AGENT_DIR`) or `lg config pi` inside a project (`.pi/settings.json` + `.pi/extensions/liftgate-agy-provider.ts`). For project setup, set `LIFTGATE_PI_API_KEY` to the gateway key (`local-agy` for a keyless gateway) in the environment that launches Pi, then approve the project in Pi. Run `lg config pi --uninstall` in the configured scope to restore displaced settings.

- **QuickJS `codemode` & line-1 `// @options:` preservation**: `PiToolProfile` pins `codemode` at Tier 0, preserves line-1 `// @options: {"max_output_tokens": ..., "timeout_ms": ...}` pragmas when injecting `btoa`/`atob` shims, leaves Pi's `edit` (`edits: [{ oldText, newText }]`) untouched by V4A checks, and folds `@earendil-works/pi-mcp` `mcp__<server>__<tool>` registrations into `ns__*` hubs.

## DeepSeek Harness (`dsh`)

Prefer `lg dsh` (`liftgate dsh`, alias `lg deepseek-harness`) for zero-side-effect sessions: Liftgate parses `@deepseek-ai/dsh`'s two-stage launcher prefix (`--profile`, `--from-default-profile`, `--patch`), defaults to `--profile web` when omitted, and injects an ephemeral Cordis `--patch <overlay.yml>` (`LIFTGATE_DSH_API_KEY` in memory) strictly ahead of inner profile arguments.

Run `lg config dsh --global` to add the Liftgate provider to `$DSH_HOME/cordis.patch.yml` and its credential reference to the owner-only `$DSH_HOME/.credentials.yaml`. In a project, `lg config dsh` generates `.dsh/liftgate.patch.yml`. Set `LIFTGATE_DSH_API_KEY` to the gateway key (`local-agy` for a keyless gateway) in the environment you use to run `dsh --profile web --patch .dsh/liftgate.patch.yml`. Uninstall in the same scope with `lg config dsh --uninstall` (add `--global` for a global installation). The selected DSH profile must include the `llm-pi-ai` adapter. Cordis uses the Liftgate route table while its patch is active and restores the underlying routes when the patch is removed.

- **PTC TypeScript `run_code` & V4A `apply_patch`**: `DshToolProfile` pins `run_code` (`{ code, description }`, `inspect(...values)`) at Tier 0 without rewriting TypeScript syntax, applies 0-RTT V4A preflight validation and auto-repair to `dsh`'s `apply_patch` (`input` field), and groups built-in plugin families (`terminal_*`, `schedule_*`, `team_task_*`, `stagehand_*`, `im_*`, `document_*`, `job_*`, `session_*`, `goals`) plus `mcp__*` servers into semantic `ns__*` hubs.

## WorkBuddy (`wb`)

`lg wb` (`liftgate workbuddy`) starts the WorkBuddy desktop app on the gateway, and
`lg wba` (`lg workbuddy-ai`, `lg wb --build ai`) does the same for WorkBuddy AI.
Each launch gets a persistent Liftgate config home whose `models.json` lists the
gateway's models as OpenAI Responses entries, while your history, skills and plugins
stay shared with your own WorkBuddy home. `lg wb` writes nothing there but its
empty history directories when missing, and Liftgate never reads CodeBuddy
credentials. Details are under
[Zero-side-effect launch](#zero-side-effect-launch-lg-cx--lg-cc--lg-oc--lg-omp--lg-pi--lg-dsh--lg-cxa--lg-cd--lg-wb).

To use the gateway from WorkBuddy started on its own, run `lg config workbuddy` (`lg
config workbuddy-ai` or `lg config wba` for WorkBuddy AI) while WorkBuddy is closed.
It writes the same OpenAI Responses entries into the native home's `models.json`
(`WORKBUDDY_CONFIG_DIR`, then `CODEBUDDY_CONFIG_DIR`, then `~/.workbuddy` or
`~/.workbuddy-ai`), pointed at `/l/workbuddy/config/v1/responses`, and keeps your
own entries and your edits to Liftgate's. `--print` shows the result without writing
(with every key hidden, and with `--uninstall` what removal would leave), and
`--uninstall` takes Liftgate's entries out again. It needs a running gateway (no `--offline`) and an existing WorkBuddy home,
and `lg config -g` without a target leaves WorkBuddy alone.

The `max_output_tokens` a WorkBuddy entry carries (or any Responses client sends)
reaches HTTP providers as their output cap, lowered to the model's own limit when
the catalog lists one.
To use your WorkBuddy plan as a provider instead, see
[CodeBuddy](providers.md#codebuddy-workbuddy-plans).

## Other clients

Point an OpenAI Responses client at `http://127.0.0.1:8787/v1` and an Anthropic
Messages client at `http://127.0.0.1:8787` ([API](api.md)).

## Desktop sidebar

To see usage and quota without keeping a browser open, run the following commands
on the desktop where you want the panel. A remote gateway does not need the GUI.

```sh
lg install sidebar --launch
lg sidebar                       # open again or expand the existing panel
lg sidebar --remote work         # use a saved gateway
lg sidebar --edge top --lang en --expanded
lg sidebar snapshot --json       # works without the desktop package
```

The sidebar follows your system appearance. Click the bar to expand and click
the same spot again to collapse. Click **×** to hide the bar. Use the tray
icon, the shortcut or `lg sidebar` to open the panel. Settings remembers
whether to show the compact bar when collapsed.

On macOS and Windows, **Ctrl + \`** (backtick) opens the translation editor.
Change it in **Settings → Translation shortcut**. A file drag can reveal a
temporary drop target even in tray mode. Drop to stage files, then confirm
before sending. Open **Clipboard** on the home panel to pair devices and
grant clipboard and file permissions separately. They persist until revoked,
unpaired or connections are disabled. Use **System → Start at login** to
reopen Sidebar automatically. Locking suspends clipboard sharing, input mappings
and wake until unlock. A manual pause survives both unlock and restart.
Only new clipboard copies are shared. On macOS, open **Input** on the home
panel to adjust pointer speed and choose Windows or macOS habits separately
for the mouse and keyboard. Turn on **Enable mappings** to apply them.

On new installations the translation shortcut imports selected text and sends
it to the current translation model. Upgrades preserve both settings. Change
either step in **Settings**. On macOS use lg 0.3.69 or later and allow
Accessibility for Liftgate Sidebar only. Drag the app card into the list in
System Settings and turn on its switch. If OCR needs screen recording, open
its separate entry in **System & permissions** and drag the same card. If the warning persists, quit and
reopen Sidebar. Unsupported editors may require a temporary
copy. Sidebar suppresses its own sync for that copy and attempts to restore
the clipboard. Other clipboard tools may still record it.

By default, the idle scheduler checks an installed Sidebar for stable releases.
It never installs or restarts Sidebar. Use `lg auto-update disable sidebar` to
turn off these checks and `lg auto-update enable sidebar` to restore them.
Use `lg auto-update run sidebar --check` for a one-time check, even when disabled.

Select an account to inspect quota windows
or today's totals to see usage history. Right-click the tray icon to quit
before updating with `lg sidebar update`. Check the installed version and paths
with `lg sidebar status`. Remove the app with `lg uninstall sidebar`, adding
`--purge` to delete the panel's preferences.

The panel reads cached quota on a timer. Use the refresh button or
`lg sidebar snapshot --refresh` for an explicit live probe. See the
[sidebar guide](../sidebar/README.md) for shortcuts, display placement, version
selection and troubleshooting.

## Dashboard

- **Overview** shows request latency, TTFT, price or credits and the tools each turn used. A neutral `CodeMode · exec ×0` means the contract was enabled and the gateway recorded no orchestrator calls for that turn. A positive count shows recorded calls, including failed attempts. Counts inside a script refer to recognizable call sites. Loops, branches and dynamic calls can change what actually ran.
- In **Overview → Recent requests**, open **Filters** and select **XML fallback** under **Client tool transport**. Open a request to see the reason and counts for recovered calls, discarded tails or corrections. The badge shows how the model received client tools, even on a text-only reply. You can also filter by **MCP**, **Native tools**, **No client tools** or **Unrecorded**.
- In **Live conversations**, search for a conversation and pick a turn. Scroll up to pause following, then jump back to the latest turn. Expand a provider action to see its query, outcome and any sources the provider sent. Watching is read-only and does not enable full-context capture.
- In **Routing → Traces**, open a request and select **System prompt**. The same comparison is available in **Full context** or at `#/context/<task_id>:prompts`. It shows the captured input, edits, removals and gateway additions. Use **Wait rule** to isolate the Codex monitoring change or **Full diff** to see the entire instruction block. **Compare templates** shows the two built-in catalog versions separately when the client already supplied one unchanged.
- The comparison needs a saved capture. Routing traces contain only the task reference. Viewing a trace leaves capture settings unchanged. On a reused agy session the byte counts cover this turn's delivery, while the comparison also marks instructions carried over from earlier turns.
- Open **Providers** and choose **Chat** on an instance to start an independent browser chat with that endpoint. The assistant is available across the dashboard. Drag her or focus her and use the arrow keys to move her. Open the mini window and expand it to manage the local harness, model, history and memory.
- **Auto-update** (`#/updates`) lets you enable individual clients, set the check interval and see the last outcome. The link to **Scheduler** opens the corresponding job. A manual run still respects the idle checks.

Liftgate serves the observability dashboard directly at `http://127.0.0.1:8787/`
(embedded inside release binaries at compile time, or opened via `liftgate ui`):
in-flight and recent turns with their token counts and cache hit rates, every
tool call with its full input and output (CodeMode scripts highlighted, patches
as diffs, gateway-local 0-RTT replies and preflight rejections included), each
session's tool catalog (picked from a list: how client tools were virtualized
onto `lg`, client vs. wire definitions, context composition, and what the terms
mean), opt-in full-context captures, the
session pool (idle or MCP-suspended sessions can be closed by hand, and the
Hybrid MCP Tool Bridge and `>=300k` vision offload can be toggled live from its
settings), the
providers (each driver's instances wired from the gateway with
their live requests, readiness, sign-in, forks that share an account,
connectivity tests, quota, the default provider and the optimization policy; the
model catalog and outbound proxies are tabs of the same page), how recent requests
were routed, the background scheduler (quota warming, idle-session cleanup and
auto-update in one table with next runs, last results and why a run failed, a
timeline of recent and planned runs, and **Run now**) and the last lines of `agy`
stderr (on the session pool page, when there are any). A usage view prices every request
from its model's API price (defaults follow each provider's published standard
price and can be overridden per model) and totals tokens and cost per model, for
today, yesterday, the last 7 or 30 days, any single day, or everything recorded,
with a daily chart in the browser's own time zone, a count of calls whose model has
no price (their cost is left out), and one table of cost by provider and model (or
by either) that sorts by any column. A Connect page gathers each harness's launch commands, config
snippet and data directories, and shows how to connect an agent over MCP or REST and
every operation it can call. In
`lg top`, `p` cycles the default among ready providers and `O` toggles
`optimized` / `passthrough`. The
dashboard follows the system language (Chinese or English) and can be switched
from the top bar. With `--api-key`, `liftgate ui` passes the key automatically
(or enter it in the dashboard's connection settings). Serve an extra dedicated
UI port with `--ui-listen <addr>` or override assets on disk with `--ui-dir <dir>`.

## Flags and environment

| Flag | Environment | Default |
| --- | --- | --- |
| `--state-dir` | `LIFTGATE_HOME` | `~/.liftgate` |
| `--listen` | `AGY_GATEWAY_LISTEN` | `127.0.0.1:8787` |
| `--ui-listen` | `AGY_UI_LISTEN` | none (served on `--listen`) |
| `--agy-bin` | `AGY_BIN` | found on `PATH` or in standard install paths |
| `--agy-proxy` (`<port\|url>` or `off`) | `AGY_PROXY` | none (direct; or `agy_proxy` in `~/.liftgate/settings.json`) |
| `--agy-auto-update` / `--no-agy-auto-update` | `AGY_AUTO_UPDATE` | `true` (or `agy_auto_update` in `~/.liftgate/settings.json`) |
| `--mcp-tool-bridge` / `--no-mcp-tool-bridge` | `AGY_MCP_TOOL_BRIDGE` | `true` (or `mcp_tool_bridge` in `~/.liftgate/settings.json`; also live-toggleable via `POST /api/telemetry/mcp-tool-bridge`, Web UI & `b` in `lg top`) |
| `--vision-offload` / `--no-vision-offload` | `AGY_VISION_OFFLOAD` | `false` (or `vision_offload` in `~/.liftgate/settings.json`; optional `>=300k` sub-session offload, also live-toggleable in Web UI & `lg top`) |
| `--max-low-cache-records` | `AGY_MAX_LOW_CACHE_RECORDS` | `1000` (`0..=50000`; persisted in `~/.liftgate/cache-telemetry.json`, live-configurable in Web UI) |
| `--low-cache-threshold-pct` | `AGY_LOW_CACHE_THRESHOLD_PCT` | `50` (`0..=100%`; turns below threshold are persisted as low-cache-hit records) |
| `--low-cache-capture-payload` / `--no-low-cache-capture-payload` | `AGY_LOW_CACHE_CAPTURE_PAYLOAD` | `true` (persists full low-cache request payloads under `~/.liftgate/low-cache-payloads/`, live-toggleable in Web UI) |
| `--capture-full-context` / `--no-capture-full-context` | `AGY_CAPTURE_FULL_CONTEXT` | `false` (or `capture_full_context` in `~/.liftgate/settings.json`; writes every turn's full context — message history, reasoning, ACP prompt, output — to `~/.liftgate/context-captures/`, live-toggleable in the Web UI) |
| `--max-context-captures` | `AGY_MAX_CONTEXT_CAPTURES` | `200` (`1..=10000`; oldest captures are deleted first) |
| `--max-context-capture-mib` | `AGY_MAX_CONTEXT_CAPTURE_MIB` | `512` (`16..=65536` MiB disk quota for full-context captures) |
| `--default-model` (used for unknown or generic model names) | `AGY_DEFAULT_MODEL` | `gemini-4-carbon-high` (or `default_model` in `~/.liftgate/settings.json`) |
| `--acp-mode` (`auto`, `accept-edits`, `default`, `plan`) | `AGY_ACP_MODE` | `default` |
| `--acp-cwd` | `AGY_ACP_CWD` | an isolated empty directory under the system temp dir |
| `--agy-client-workspace` | — | `auto` selects from declared tools, `true` forces client tools, `false` keeps the general agent |
| `--api-key` (required as `Authorization: Bearer` or `x-api-key`) | `AGY_GATEWAY_API_KEY` | optional on loopback, required on other listeners |
| `--web-origin` | `LIFTGATE_WEB_ORIGIN` | disabled by default. Use an HTTPS origin with a [TLS proxy](remote.md) |
| `--ui-dir` | `AGY_UI_DIR` | embedded `web/dist` bundle |
| `--max-idle-sessions` | | [parallelism / parallelism / 64](resources.md) |
| `--max-stored-responses` | | [16 / 64 / 256](resources.md) |
| `--turn-timeout-secs` | Overall gateway deadline per turn, in seconds | `1800` |
| `--max-body-bytes` | | [4 / 16 / 64 MiB](resources.md) |
| `--max-line-bytes` (one ACP JSON-RPC line) | | [12 / 32 / 96 MiB](resources.md) |
| `--channel-capacity` (per stream) | | [32 / 64 / 256](resources.md) |

`lg restart` and updates keep what the start gave for the default model, vision
offload, the MCP tool bridge, low-cache records and context captures. Where it
gave nothing, `~/.liftgate/settings.json` counts, also after you edit the file.
A change in the dashboard is saved there and replaces the option of the start.

Logs follow `RUST_LOG` (default `info`). `liftgate --help` prints the same list.

## Resource limits

Open **Session pool → Pool settings → Resource limits** or run `lg resources`
to see current and pending values. Only set fields you want to pin.
For example, `lg resources set queue_timeout_secs=15` changes the queue deadline.
Use `lg resources reset queue_timeout_secs` to restore automatic sizing.
Restart through the original service manager when idle.
See [all fields and sizing rules](resources.md).

## Troubleshooting

- **Requests hang or go to a proxy** — add `127.0.0.1,localhost,::1` to
  `NO_PROXY`. If `agy` itself needs an outbound proxy to reach Google
  Antigravity, run `lg proxy 7890` (or `lg proxy <url>`).
- **`could not locate agy executable`** — run `lg agy install`, or pass
  `--agy-bin <path>` / set `AGY_BIN`.
- **`401`** — the client's key does not match `--api-key`.
- **Quota exhausted (`Individual quota reached` / `insufficient_quota`)** — your
  Antigravity account or model quota is exhausted (the error includes the reset
  countdown when `agy` reports one); switch models with `/model` or wait for the
  reset window.
- **Logs from a background run** — run `liftgate logs -f` (`~/.liftgate/gateway.log`).
