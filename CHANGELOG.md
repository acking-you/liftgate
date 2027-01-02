# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- Several accounts can take turns in a route graph. Requests use them in order and move to the next one when a quota runs out. `max_online` (`lg route add … --max-online 3`) limits how many have their CLI running: an account starts when it is needed and goes offline once its quota is used up. The graph editor has a starting point for this, and warns when two instances are the same account.
- A route graph member can send every request with one fixed model, whichever model the client asks for. The same instance can stand in several places, in one pool or in later stages, each with its own model.

### Changed

- All conversations of an Antigravity account now share one agy process. Three accounts with four conversations each took 0.5 GB instead of 1.9 GB in a test. Another process takes the new conversations after 30 minutes, when it has grown too large and after an agy update. Open ones stay where they are. To give each conversation a process of its own again, set `lg resources set process_per_session=true`.
- On small servers an idle account's agy process ends even while another account is busy.
- `lg route add --member <instance>:<model>` now always uses that model, as its help says. Before, it did so only for models the instance does not serve itself.
- A conversation no longer goes back to an account whose quota is used up before it moves on, and a request does not try further accounts that are used up as well. Instances that share a sign-in cool down together.

### Fixed

- After an agy process died, the next request of each idle conversation failed once. It now goes on in a new process.
- After a new Antigravity sign-in, a conversation that was running at that moment could go on with the previous account.
- The first requests of an Antigravity instance, sent together, each started a process. Now only one does.

## [0.3.71] - 2027-01-02

### Added

- Claude Code can continue from completed tool results and large conversations. The recovery view shows how each turn resumed, which client tools are waiting and when idle sessions were released. [#195](https://github.com/acking-you/liftgate/pull/195)

### Fixed

- Claude Code now lists models for the installed CLI and signed-in plan. Switching accounts refreshes the list and isolates prior sessions. Five-hour and weekly limits keep separate reset times. [#195](https://github.com/acking-you/liftgate/pull/195)
- Usage reports price Claude cache writes by duration and show token counts per request. Tool calls that share a Claude reply count its usage once, even when the transcript arrives late. [#194](https://github.com/acking-you/liftgate/pull/194) [#195](https://github.com/acking-you/liftgate/pull/195)
- Antigravity preserves long conversations after idle cleanup and can release idle workers after an unanswered session request. [#199](https://github.com/acking-you/liftgate/pull/199) [#202](https://github.com/acking-you/liftgate/pull/202)
- Switching models with `/model` in `lg cc` no longer cuts GPT and Grok to a 200K context window. They now keep the window Liftgate advertises, as they do when you start with them. The model you start with also keeps its window when Claude Fable, Opus, Sonnet and Haiku 5.x are all on the menu, and Claude models listed per account (`model@instance`) no longer take the window of the model you start with. After a switch, these models use the same default effort as a direct start. [#196](https://github.com/acking-you/liftgate/issues/196)
- After an idle cleanup, an update or a restart, an Antigravity conversation of up to about 128 KB of text no longer shows the model tool calls under the old MCP server name. The model could repeat that name, and `agy` refuses it. Liftgate now starts a new session from the client's history, so the first turn costs more uncached input. A longer conversation is still restored in full and only told the new name. [#198](https://github.com/acking-you/liftgate/pull/198)
- Claude Code no longer leaves an extra `agy` process behind each time it refreshes the progress label of a background agent. A session that `agy` opens after its request was cancelled is closed too. A cancelled request that `agy` never answers no longer counts as activity, so the idle process can still be released. [#200](https://github.com/acking-you/liftgate/pull/200)
- Clients no longer compact a conversation too early when one response takes several model calls. Codex, Claude Code, Grok, CodeBuddy, Pi, Oh My Pi and API providers now report the latest call, which shows how full the context window is. The dashboard and the usage ledger still count every call. [#201](https://github.com/acking-you/liftgate/pull/201)

## [0.3.70] - 2026-12-29

### Fixed

- Gemini API requests with client tools no longer fail with HTTP 400 when a tool uses an unsupported schema annotation such as `encrypted`. Liftgate filters annotations in nested objects, arrays and `anyOf` branches while keeping actual parameter names and required fields. [#192](https://github.com/acking-you/liftgate/pull/192)

## [0.3.69] - 2026-12-29

### Fixed

- On macOS, `lg sidebar` and login startup now open the signed app through Launch Services so the Accessibility grant belongs to Liftgate Sidebar. Grant access only to Sidebar.

### Sidebar 0.3.1

- Fix the blank macOS input panel when a keyboard or mouse is connected. Open **Input** to adjust mouse speed and choose keyboard and mouse presets independently.
- Drag the running Sidebar app from a floating card into the macOS permission list for Accessibility or screen recording.
- On new installations, the translation shortcut imports and translates selected text. Existing installations retain their settings. Disable either step in Settings. Other clipboard managers may see temporary copies made for apps without selection support.

### Sidebar 0.3.0

- Restore enabled desktop services and per-device file and clipboard permissions on launch. Manual pause survives a restart. Unlocking restores only services that were enabled.
- Follow a dragged file to the display under the pointer. Opt in to translate selected text directly from the shortcut. Standalone Isthmus settings and pairings stay separate.

### Sidebar 0.2.2

- On macOS and Windows, press Ctrl + backtick to focus Translate. Change or disable the shortcut in Settings. Confirming an input method candidate no longer submits the draft.
- Drag a file to reveal a temporary drop target even when the bar is hidden. Dropping adds files to a local draft. Choose a device and confirm before anything is sent.
- Open clipboard sharing and system tools directly from the home panel or tray. Clipboard sharing remains off until you pair a device and choose a direction.

## [0.3.68] - 2026-12-28

### Added

- When Liftgate is idle, it now checks for stable updates to Sidebar installations managed by `lg`. Checks are on by default and never download, quit or restart the app. If Sidebar is absent, Liftgate skips the request.
- Control Sidebar checks independently in the dashboard, in `lg auto-update`, or with `lg auto-update disable sidebar` and `lg auto-update enable sidebar`. Run `lg auto-update run sidebar --check` for a one-time check even when automatic checks are off.

## [0.3.67] - 2026-12-28

### Added

- Liftgate now streams translations to Sidebar. Reuse a dedicated translation session for consecutive passages or choose independent mode. Results show cache reads when reported by the provider.
- Sidebar 0.2.1 adds a movable panel, editable translation drafts and text extraction. Run `lg install sidebar --launch` or update an existing installation with `lg sidebar update --launch`.
- On macOS and Windows, drag files and folders onto Sidebar and send them to a paired computer over the local network. Grant incoming files and plain-text clipboard directions separately for each device. These permissions start off and expire when the device service stops.
- Quit standalone Isthmus before enabling Sidebar device connections. Pause any other clipboard synchronization between the same devices to avoid duplicate writes. See [the desktop guide](https://github.com/acking-you/liftgate/blob/v0.3.67/docs/usage.zh-CN.md#文件与设备) for setup and troubleshooting.

## [0.3.66] - 2026-12-28

### Added

- Run `lg install sidebar --launch` to install the optional desktop panel for usage, estimated cost and quota. Open it again with `lg sidebar`. The panel has its own checksummed releases for macOS, Windows and Linux.
- Use `lg sidebar snapshot --json` to read the same gateway data without a GUI. Only `--refresh` requests a live quota probe.
- macOS releases of Liftgate, Bench and Sidebar now require Developer ID signing and Apple notarization on Apple Silicon and Intel. Sidebar requires macOS 13 or later and includes a stapled ticket.

## [0.3.65] - 2026-12-27

### Added

- On macOS and Linux, you can now use a Claude subscription from Codex and other Responses or Messages clients. Run `lg provider login claude-code` in a terminal on the gateway host, then `lg provider test claude-code`. Each instance uses its own sign-in and a stable working directory. The client keeps control of workspace tools. This provider is experimental, and native Code Mode is off by default for new instances. The `claude` alias still selects the Anthropic API (#172, #179).
- Claude Code can resume a completed conversation after a restart. If recovery stops halfway through, Liftgate keeps the last verified checkpoint. If a tool may already have run, Liftgate refuses to replay the call. Pending calls and REPL state do not survive a restart.

### Fixed

- Starting the gateway, refreshing the dashboard or reloading settings no longer runs a provider CLI just because it is installed. Configured providers still discover models automatically. Overlapping checks share one probe, and editing an unrelated instance keeps live conversations and pending tool calls intact (#179).
- On macOS, a helper now cleans up registered CLI process groups if the gateway is killed before it can shut them down itself (#179).
- Antigravity's standalone `([{thought continues silently}])` placeholder no longer appears in streamed replies or conversation history. Literal mentions in an explanation and replies from other providers are preserved (#178).

## [0.3.64] - 2026-12-26

### Fixed

- Codex works on Anthropic providers with tool hooks that add context. Codex puts what a hook adds between the tool call and its result, or between two calls. Anthropic refuses that, and Gemini refuses it between two calls. Liftgate now sends all calls of a step together, and their results right behind them.
- Codex works on Anthropic and Gemini providers when a script in its Code Mode calls `notify()`. This gives one call a second result, which can also come after later calls, and these providers refuse both. The model now gets it as part of the first one, or, after later calls, with what comes at that time and with a line that names the call.
- On Anthropic and Gemini providers, a conversation goes on after more than 10 pictures if the model read several of them at once. These providers want the results of parallel calls together. But each picture stood behind its own result, and so did the note that Liftgate puts in the place of a picture as soon as there are more than 10. With such a note, every further request failed. Now all results come first. A line in front of a picture says which result it belongs to if that is not clear.
- Gemini gets the results of parallel calls in the order of the calls. Claude Code sends the result first that is done first, so Gemini could take it for the result of another call.
- `lg restart` and updates keep what was changed on the Cache page. Liftgate went back to the values of the last start, so it saved the contents of requests again after you had turned that off. Restarts now also use what you edit in `~/.liftgate/settings.json`, and keep the options of the last start. An option no longer gets into that file when you change another setting on the same page. The default model from the dashboard also survives `lg stop` and `lg start`. A low-cache threshold such as 85.5 % is no longer cut to 85 %. If a change cannot be saved, the dashboard and `lg top` say so. An earlier version did not write down which options its start had, so this update can lose some of them. If you give these settings as options or environment variables, run `lg stop` and start Liftgate that way once more. Where it is not clear whether the contents of requests may be saved, they are not (#175).
- The built-in Antigravity instance does not run while it is turned off. `lg agy` started it to check the sign-in and left the process behind, about 140 MB. The check now uses a process of its own that ends with it. If you turn off an Antigravity instance while it runs, its process ends about a minute later, once nothing uses it. `lg status` shows the built-in one as off (#174).

## [0.3.63] - 2026-12-25

### Fixed

- A client that continues a conversation on Antigravity with `previous_response_id` keeps the conversation when the gateway restarts. The model also lost it, and answered as if nothing had been said before, when the request named an earlier response or the same one again, after a failed turn, after 45 minutes without use and on another account. Liftgate now keeps these conversations where it keeps those of all other providers, so they can also move between providers. A response that it does not know returns `400 previous_response_not_found`. This includes the conversations on Antigravity from before this update.
- Clients that send answers of the model next to a `previous_response_id` keep the conversation before them, on every provider. The Vercel AI SDK does this in a tool loop, where it names the same response at each step, and other clients repeat the last messages. Any answer in the request counted as the whole conversation, which left out everything before it. In such a loop, the CLI providers also go on in the same session. Each step started a new one.
- The model sees its own earlier answers when a client only refers to them with `item_reference`, as the Vercel AI SDK does by default. Liftgate ignored such references on every provider, so the model got only the user's messages, and each follow-up question started a new session on the CLI providers. AI SDK 5 refers to its tool calls, too. The model got the results without the calls there, and HTTP providers refused such a request. Now the model gets the stored answers and calls, also after a restart, and a note in place of one that Liftgate does not have.
- One agent at work no longer pushes the conversations of all others out of what Liftgate keeps for `previous_response_id`. Every tool call ends a response, and only the last 256 were kept, 64 of them for after a restart. Now it is up to 4096, and for after a restart the last response of each conversation comes first. Responses share the messages that they have in common, and all together take at most 192 MiB of memory, less on small machines. Each one had a copy of its whole conversation before, without a limit.
- `instructions` next to a `previous_response_id` take effect if the conversation had none until then. They were dropped.
- A tool loop that names each response with `previous_response_id` and asks for JSON with `text.format` works on Anthropic providers. The instruction for the format stood between the tool call and its result, which Anthropic refuses.
- On the CLI providers, a client that sends the whole conversation each time, as Codex does, stays in the same session after an answer with a web search between two texts. Each following turn started a new session there.
- Runs of the same prompt on Antigravity at the same time go on in their own sessions when their tool calls return. One could take the session of another and stop the turn there.

## [0.3.62] - 2026-12-25

### Changed

- Requests to Antigravity take about 14,000 fewer input tokens each, because agy's own agent no longer adds its long prompt and 18 tools. This does not change requests that bring a shell and an editor to the built-in instance, which went without them before. After the update, each Antigravity conversation starts over once from the client's history.

### Security

- The MCP servers that you set up for Antigravity, Codex, Grok or Oh My Pi stay out of Liftgate's sessions, and these CLIs no longer start them there. This includes the servers of Antigravity, Codex and Grok plugins. Until now the model saw them next to the client's tools. On Antigravity and Oh My Pi it could run their tools and on Codex those marked as read-only, and the client did not see it. On Grok it could read their resources. To use such a server, set it up in the client. A new Grok conversation takes about 0.1 seconds longer, because Grok is asked each time which servers there are.
- Antigravity's model no longer has tools of its own on the gateway host. It could run commands and workflows there, change files, and start agy's subagents, one of which works in the Chrome that is open there. This was open to requests without a shell and an editor among their tools, and to every request on another instance than the built-in one. The other requests lost their protection when the system cleaned the temporary folder, which macOS does with files that nothing read for three days. The client did not see any of it. Sessions now run with an agent of Liftgate's own, which has agy's web search and the client's tools. An agy that is too old for that is no longer used: requests, quota and drawing fail with an error that says to run `lg agy update`. The rules, plugins, hooks and skills that you set up for agy no longer load in Liftgate's sessions either, except the skills in `~/.gemini/antigravity-cli/skills`. Your agy settings, conversations and sign-in stay.
- Drawing with Antigravity uses only the pictures that come with the request. agy also opened any picture on the gateway host that a prompt named, and the result showed it. Drawing now needs agy 1.5.30 or newer.
- Sessions no longer start in a folder that has something left in it. Antigravity's model could write to the folder that all sessions run in, and agy loads instructions, hooks and MCP servers from there. On Linux, other users of the computer could also put such files in `/tmp` for it.

### Fixed

- An Antigravity account that used up its weekly quota is no longer tried again every 5 minutes. Liftgate now reads the reset time from Antigravity's message ("Resets in 73h3m40s"), and a reset more than a day away no longer falls back to 5 minutes. The account is passed over until its quota resets; when that is days away, it is tried again once a day. The wait also survives a gateway restart and ends when you sign in to the account again. ([#161](https://github.com/acking-you/liftgate/issues/161))
- Used-up Gemini quota on an Antigravity account no longer holds back its Claude and GPT models, or the other way around. Pools with `select: quota` compare accounts by the quota that the requested model uses, and a cooldown covers only the models that share the used-up quota. ([#161](https://github.com/acking-you/liftgate/issues/161), [#162](https://github.com/acking-you/liftgate/issues/162))
- After a gateway restart, requests reach every healthy Antigravity account again. Liftgate used to know only a few built-in models of an account until its CLI ran, so it passed the account over for all others and could answer 429 while accounts with quota sat idle. It now keeps the models that each account last listed. An Antigravity instance that you turned off no longer starts a process with the gateway. ([#160](https://github.com/acking-you/liftgate/issues/160))
- Updates of Antigravity and of Liftgate itself finish on slow connections. A download was stopped after 10 minutes and began again from zero the next time. It may now take up to 2 hours while data keeps coming. When the connection breaks, or almost nothing arrives for a minute, it goes on from where it was, and it gives up after five such tries in a row that bring nothing new. This needs `curl`, which Windows, macOS and most Linux systems have. ([#163](https://github.com/acking-you/liftgate/issues/163))
- [WrongStack](https://github.com/WrongStack/wrongstack) (`wstack`) keeps its session and prompt cache on `/v1/messages` and `/v1/responses`. It changes messages that it already sent: the live state at the end of your message is gone from the next request, and so are the suggested next steps of a finished reply. Liftgate took that for another conversation and sent everything again, about 26,000 uncached tokens for each tool call in the report. It now recognizes the conversation on Antigravity, Codex app-server, Grok, Grok Bot, CodeBuddy, Pi and Oh My Pi. On Antigravity, a tool result brings only the live state that changed. ([#165](https://github.com/acking-you/liftgate/issues/165))
- Antigravity finds the client's tools when it lists them by name only, which it seems to do for a client with many tools. Such a call has to name Liftgate's tool server, and only Codex was told that name in a new conversation. The model of any other client had to guess it and could get "tool is not enabled for server". ([#165](https://github.com/acking-you/liftgate/issues/165))
- WrongStack with all of its tools is no longer taken for DeepSeek Harness, whose instructions came before its own.
- Pictures in tool results reach the model on Antigravity from every client, such as an image that Claude Code reads. Until now that worked only for Codex. For other clients agy saved any picture over about 10 KB on the gateway host and told the model just the path.
- Antigravity's model gets client tools with very long names, as some MCP servers have. agy silently dropped a tool with 52 or more characters once the gateway had opened about 15 sessions. Liftgate now shortens such names further.
- In passthrough mode and with tool virtualization off, Antigravity's model gets all of the client's tools. Beyond about 40, they were left out without notice.
- In passthrough mode, Antigravity's model gets the client's tools with their arguments, up to 48 KB of them, and the names of the rest. It used to get only names, and nothing at all when the client brought a shell and an editor. It also tried agy's own tools first, which work on the gateway host.
- In passthrough mode, Antigravity's model gets tool results of up to about 170 KB in full. agy keeps one over 10 KB in a file on the gateway host and shows only its beginning and end. When the client brought a shell and an editor, the model could not open that file.

## [0.3.61] - 2026-12-24

### Added

- Run any harness on the Gemini App with `lg cx -P gemini-app`. It works on Google's own page in the browser you use, through a Liftgate extension the dashboard connects, so your sign-in stays there. Pick Carbon, Neon or Helium and a thinking level in the harness's model menu. All sessions share a modest pace, so that Google is less likely to ask for a human check or limit the account. **Plan quota** and `lg quota` show its 5-hour and weekly limits. Read the [caveats](docs/providers.md#built-in-providers) first: Google's terms restrict automated access and the account is yours. ([#114](https://github.com/acking-you/liftgate/issues/114))

### Changed

- All conversations on the same Codex app-server or Grok sign-in now share one CLI process. Each keeps a session of its own, so instructions, tools and results stay apart. Nine conversations take about 110 MB instead of 850 MB on Codex and about 130 MB instead of 650 MB on Grok, and a new Grok conversation starts in about 0.2 seconds instead of 2. Every sign-in still has its own process. If you sign in with `codex login` or `grok login` in your own terminal, new conversations can stay on the previous account for up to 30 minutes. CodeBuddy, Pi and Oh My Pi keep one process per conversation, because each of their processes serves only one at a time.
- Liftgate itself now shortens a tool result over 40,000 bytes or a prompt over 96 KiB for Grok, also in passthrough mode and in requests without tools. Grok takes no more at once and used to put the rest into a file on the gateway host. The model reads the rest with `read_context_spill`.

### Security

- Grok's model can no longer run commands or read and change files on the gateway host. Grok 2 ignores the list of tools it may use, so with Liftgate 0.3.60 and earlier its own shell and file tools ran there without asking, and the client did not see it. The MCP servers in your own Grok, Claude Code and Cursor settings were open to it too. Rules in a folder of Liftgate's own now deny all of these. The model gets an error and goes on with the client's tools. Grok sessions also no longer run the hooks, or read the instructions and skills, that you set up for Claude Code and Cursor.

### Fixed

- The `--endpoint` of a `codex-app-server` instance takes effect. Codex no longer reads the variable that Liftgate passed it in, so conversations and the key went to OpenAI instead of the server you chose. That server gets the key you give for it, never a ChatGPT sign-in. An address that you set before applies from now on. If its instance has no key, it asks for one; `--endpoint ""` brings it back to OpenAI. The dashboard has a field for the address and no longer clears it when you save the instance, and testing the instance asks that server. Grok, CodeBuddy, Pi, Oh My Pi and Antigravity cannot use another address, and now say so.
- An instance that you give another `--driver`, or make from one with `--from`, no longer takes the old vendor's address or key along.
- In passthrough mode, Grok and CodeBuddy get all of the client's tools. From the 41st on, they were left out without notice.
- When Grok Bot's XML tool list runs out of room, the remaining tools are listed by name instead of disappearing.
- Quota errors no longer name Antigravity when another provider refused the request.
- When Claude Code loads an MCP tool in the middle of a turn, the conversation leaves nothing running behind on Codex app-server, Grok or CodeBuddy. Until now each such tool left one more process.
- Conversations on Codex app-server, Grok, CodeBuddy, Pi and Oh My Pi end after 45 minutes without use, and their processes with them. They used to stay until the next request to one of these agents.
- On Windows, `lg cxa` opens the Codex App with Full Access again. The App asked to finish a Windows setup that could not succeed, and choosing Full Access went straight back to asking for approval. Run `lg cxa --restart-app` once if the window is already open.

## [0.3.60] - 2026-12-23

### Fixed

- With Codex app-server, the model can use a tool that the client adds in the middle of a turn, as Claude Code does after a `ToolSearch`. Some of these tools, such as `NotebookEdit`, stayed out of reach for the rest of the session.
- The result of a `ToolSearch` in Claude Code now names the tools it loaded. It used to reach every model empty.
- When Liftgate has to send a long conversation again to Codex app-server, Grok, CodeBuddy, Pi, Oh My Pi or Grok Bot, the prompt keeps what you said earlier. Only the newest messages were left before, so in the middle of a long run of tool calls the model no longer saw what it was working on.
- When the client changes a tool's description or parameters between two turns, these agents no longer go on with the old version.

## [0.3.59] - 2026-12-23

### Fixed

- Follow-ups on Codex app-server, Grok, CodeBuddy, Pi, Oh My Pi and Grok Bot no longer continue in another conversation's session when the two differ only in a tool result or image of equal length. The model could answer from a result that belonged to the other conversation. Liftgate now compares results and images by content instead of length.
- `lg omp` starts again. Since v0.3.56 every launch stopped at `Failed to load extension: "await" can only be used inside an "async" function` unless `LIFTGATE_IMAGES=0` turned the image tool off.

## [0.3.58] - 2026-12-23

### Fixed

- When Liftgate restores an Antigravity conversation after an idle cleanup, an update or a restart, it tells the model the new MCP server name in every client. Only Codex received it before. In Pi, Claude Code and OpenCode the first tool calls could go to the old name and fail.
- Responses and Chat Completions clients no longer count the same cached tokens again when Antigravity makes several tool calls in one model step. `total_tokens` still shows the context size. Messages has no such field, so its clients keep seeing the repeated cache reads.
- Managed Pi sessions keep their Antigravity session when an extension adds a hidden notice in `context_with_system`, or when up to four notices arrive in one turn. Only a single notice from the `context` hook worked before. After an idle cleanup Liftgate can restore these sessions. After a gateway restart they start again from the full history.
- A turn that is still running while you sign in to Antigravity with another account no longer leaves its conversation to be restored later. Until now, a message after an idle cleanup could continue the conversation from the previous account.

## [0.3.57] - 2026-12-22

### Added

- Run paired direct-tool and CodeMode evaluations with [Liftgate Bench](https://github.com/acking-you/liftgate/tree/v0.3.57/bench). The separate `lg-bench` binary includes a bilingual dashboard, a JSON CLI and a loopback REST API.
- Choose from 114 coding tasks with Chinese and English prompts, six scoring checks per task and ten difficulty tiers. Compare models on matched tasks by partial credit, time, tokens and USD cost.
- Store results locally or connect ClickHouse from the dashboard, CLI or REST API. Both support indexed search. Trace collection is opt-in.

### Changed

- Liftgate and Bench share release verification and installation. Bench updates independently while idle and restarts on the same port. Use `lg-bench serve --no-auto-update` to disable automatic checks.

### Fixed

- Fast responses now retain routing details even when the provider finishes before the gateway forwards its first event. Host prompt traces report the new session when the gateway replays a request after a provider disconnect.

## [0.3.56] - 2026-12-21

### Added

- The built-in Antigravity instance now uses the caller's workspace when it declares a shell and an editor or patch tool. `--agy-client-workspace auto` is the default. Use `true` or `false` to override it.
- The optimized Antigravity MCP bridge can look up active tool schemas even with tool virtualization off. Exact names take priority over suffix matches. The gateway reports invalid nested arguments and missing required fields before sending a call to the client.
- The dashboard separates live tool output files from archived history and shows why a session could not be reused when that information is available.

### Changed

- Codex CLI and App can combine quick checks and plan updates in one Code Mode cell when the client declares the nested tools. Hybrid mode keeps direct commands and patches available.
- Oversized `exec` and `wait` results share the preview across text items and arrays of command results. Short checks stay visible between long logs. Line numbers and byte offsets point into one saved copy of the output.
- Codex follow-ups share the 9,600-byte MCP reply budget with tool results and catalog changes. Larger follow-ups continue in a new prompt on the same session. Failed patches retain the original hunk length and failure location.

### Fixed

- Native HTTP requests that preserve a forced tool or strict schema keep the full result when the gateway cannot offer its spill reader.
- Managed Pi sessions can reuse the same Antigravity session after a one-turn hidden notice disappears, provided the branch, history and tool calls match. First turns with multiple user messages are now classified as cold starts.
- Antigravity CLI 1.6.1 receives literal `/compact` text without appending a second copy to the request.
- Tool calls report when the model received an excerpt even if Liftgate reused an existing file. Long outputs keep buried failure and receipt lines visible.

## [0.3.55] - 2026-12-20

### Fixed

- Native launches now default to the official client's existing profile. Run `lg cxa --native` without a directory to let Codex App restore its workspace and conversations. Gateway launches keep their separate configurations.
- Adding a login leaves the next launch unchanged. Existing selections are preserved. Choose **Local default** or run `lg account use codex-app @local` to return to the original profile. Use `lg cxa --native-account @local` for one launch.

### Added

- **Local accounts** and `lg account list` check the original sign-in through supported official CLIs. An unknown status does not block launching the client. Liftgate does not import credentials or expose the original profile as a linked API instance.

## [0.3.54] - 2026-12-20

### Fixed

- A few calls without a model price no longer hide the USD estimate under a quota meter. Liftgate uses fully priced periods first and skips quota drops with no matching cost.
- Meters with too few fully priced samples in the last 7 days can use up to 14 days of history. Explicit `lookback_hours` limits still apply.
- When only a mix of priced and unpriced calls provides enough data, the dashboard displays a low-confidence estimate and explains why it may be low. The quota API reports how many mixed periods it used in `mixed_intervals`.
- Small quota rebounds cancel earlier drops across gaps in pricing. A partially priced last hour no longer produces a time-to-exhaustion warning.

## [0.3.53] - 2026-12-20

### Added

- Choose a saved login for the next native launch in **Local accounts** or with `lg account`. Codex CLI and Codex App keep independent choices, as do Antigravity CLI and Antigravity App. Open either desktop app from the local dashboard without closing existing windows.
- Use `lg cx --native`, `lg cxa --native` or `lg native <client>` with the gateway stopped. Grok Build, CodeBuddy Code, Pi and Oh My Pi also support native launches. Use `--account` with `lg native` to override the selection once.
- Create a fixed API instance from a saved login in **Providers** or with `lg account link codex work cx-work`. The instance stays on that login when the local client switches accounts.

### Fixed

- Isolated clients and quota checks discard inherited API keys and parent tool connections. A missing or redirected login directory stops the request.
- An in-flight response from a previous login can no longer return a reusable client process to an instance that has since changed accounts.
- When a desktop app is already open, `--wait` follows the selected profile until it closes. Other profiles stay open.

## [0.3.52] - 2026-12-20

### Added

- Generate and edit images with Antigravity's Nano Banana in Codex CLI, Codex App, Claude Desktop, WorkBuddy and other supported harnesses. Use `--image-provider agy` with a different chat provider and reuse saved pictures as references.
- Discover models with `GET /v1/images/models`, call `POST /v1/images/generations` or declare `image_generation` in Responses. The image tool and API share controls for composition, dimensions, transparency, quality and encoding.
- Compare the original system prompt with the instructions Liftgate sent in the dashboard's Traces and Context views. Inspect the Codex wait rule, tool instructions and progress reminders separately.

### Changed

- Codex prompts for external models now ask for a short opening update and meaningful progress in chat. Long tasks use the client's plan, command and sleep tools when available. In Persistent mode the model delivers the result before starting follow-up monitoring.

## [0.3.51] - 2026-12-19

### Fixed

- Codex can request a longer wait on a delegated task, including the CLI's 60-second default. Each MCP call waits up to 30 seconds and returns the same receipt for further checks. The tool also accepts the receipt's `threadId` as an alias for `id`.

## [0.3.50] - 2026-12-19

### Added

- Recent Codex clients can discover models and Effort presets from a compatible HTTPS gateway. Versioned model probes receive the Codex picker and the ordinary OpenAI model list for the same route.
- For local HTTP gateways, `lg cxa --gateway-info` prints a provider-specific `model_catalog_url`. The saved catalog file is still available for older clients.

### Fixed

- A canceled Antigravity catalog lookup no longer blocks the next turn. Model lists fall back to the selected account's catalog when an isolated CLI takes too long to start.

## [0.3.49] - 2026-12-19

### Fixed

- After listing a task's native subagents, read their visible replies by ID in paired Codex chats and the CLI. Liftgate verifies the parent and child in the current account even when the caller omits the parent ID. A supplied parent must still match. Message delivery and conversation forks remain limited to regular chats.

## [0.3.48] - 2026-12-19

### Added

- Inspect native Codex subagents across paired profiles. Use `lg cxs list --parent THREAD_ID` to see the model and Effort, then `lg cxs read AGENT_ID --parent THREAD_ID` for visible replies. The paired list and read tools accept `parentId`. Messages and continuations still target regular conversations.

## [0.3.47] - 2026-12-19

### Added

- Use `lg cxs link --approvals delegate` to let subscription chats start a separate task with a selected Liftgate provider, model and Effort. Existing pair permissions stay unchanged on upgrade.
- `lg cxs models --refresh` updates the running App's menu in place. `lg cxs start` and `lg cxs wait` run background tasks with stable receipts and retrieve the corresponding reply.

### Fixed

- Resume a pending Codex `wait_agent` when the desktop supplies only a mailbox update. Bind suspended calls to their own threads so that identical sibling prompts cannot consume another worker’s reply.
- Retire unrelated idle CLI processes before starting a model on single-turn low-memory hosts. Allow cold model menus to finish loading over SSH.
- Honor CodeBuddy's per-model ACP efforts, hide signed-out Pi and Oh My Pi model lists, and reduce startup delays for multiple CLI catalogs on machines with spare capacity.

## [0.3.46] - 2026-12-19

### Added

- Grok Build publishes its per-account ACP models, context windows and Effort presets to the Codex App and CLI. The same picker understands CodeBuddy configuration options, Pi thinking maps and Oh My Pi level lists. Providers sharing a model can offer different levels and defaults.

### Fixed

- Keep native ACP levels such as `none`, `minimal` and `max` intact across model changes. Verify the selection when the CLI reports it. A cold Codex picker briefly waits for in-flight CLI discovery, and Grok Build receives its own MCP instructions for Codex collaboration.

## [0.3.45] - 2026-12-19

### Fixed

- New `lg cxs link` pairs preapprove only `send_message` and `continue_session` so workspace mode can deliver an authorized message without a second prompt. Existing links keep their policy. Use `lg cxs link --approvals direct` to opt in or `lg cxs link --approvals codex` to return to Codex review. Changing policy invalidates clients using the previous mode. A running managed desktop can pick up the change in a new chat without a restart.

## [0.3.44] - 2026-12-19

### Added

- Use `lg cxs` to find chats in the signed-in Codex App and the managed desktop, continue a text branch in the other window and check message receipts. `lg cxs link` makes those actions available to both desktops through a local MCP server.
- Enable Codex **Approve for me** with `lg cxa --approve-for-me`. Use `--full-access` to switch back. New launches default to the complete Full Access preset. Guardian reviews use independent model sessions while retaining the selected reviewer model and effort.

## [0.3.43] - 2026-12-19

### Fixed

- Codex App and CLI keep explicit web search settings when building a managed home. A disabled or cache-only setting no longer becomes live search.
- `lg cxa --gateway-info` now includes the configuration for providers without cached search. A rejected cache-only request explains how to turn off the hosted tool in Codex. Browser and Computer Use remain available independently.

## [0.3.42] - 2026-12-19

### Added

- Run `lg cxa` to open a persistent Codex App alongside your signed-in desktop. Reuse the same app and chat history across local, paired remote and SSH gateways. Open an existing chat with `--resume` or print native gateway settings with `--gateway-info`.
- Choose a model once and change its reasoning effort in Codex. Liftgate groups Antigravity variants, translates each turn for the selected provider and keeps legacy model IDs working. Verified Codex App Server subscriptions discover per-model presets through the official CLI.
- Codex desktop tools can query and start chats, exchange messages between sessions, and coordinate subagents. Browser and Computer Use results retain their images and tool context when the app exposes these tools.

### Fixed

- Switching gateways keeps running requests on their original route. The macOS launcher refreshes the model picker without replacing the desktop tool connection or changing the signed-in app's profile.

## [0.3.41] - 2026-12-18

### Fixed

- Antigravity sessions now register separate MCP servers and resolve tool names against the active catalog. Resumed sessions regain direct tools, and activity updates no longer appear as duplicate tool calls.
- Small and compact hosts now run CLI quota checks one at a time and coordinate them with background model discovery. A missing CLI no longer causes idle workers to be reclaimed.
- When Linux blocks a Grok quota check because the cgroup has reached its task limit, the error now identifies that limit.

## [0.3.40] - 2026-12-18

### Added

- Open **Host** in the dashboard or run `lg resources --live` to see CPU, memory, swap, disk and network activity. Select a paired machine with `--remote NAME`. Concurrent viewers share samples and polling stops when nobody is watching.
- Open an [interactive terminal](https://github.com/acking-you/liftgate/blob/v0.3.40/docs/remote.md#host-monitor-and-terminal) in the dashboard. Run `lg terminal grant` in a trusted terminal on the gateway machine first. The temporary grant gives the shell the **full permissions of the gateway service account**. A dashboard login alone cannot open a shell. Use `lg terminal revoke` to close access or set `terminal_sessions` to zero to disable it.
- [REST and MCP](https://github.com/acking-you/liftgate/blob/v0.3.40/docs/api.md#host-operations) expose the same host metrics and five terminal operations. A dedicated `lg mcp` bridge can use a private `--terminal-key-file`. Ordinary agent launches receive no terminal grant.
- When a provider needs Grok Build, Codex, CodeBuddy Code, Pi or Oh My Pi, **Open in terminal** fills in an editable installation command. Press Enter to run it. **Back and recheck** keeps the instance form and checks the installation again.

### Changed

- Terminal output uses a rolling buffer. A slow viewer sees how many bytes were skipped and the command keeps running. Authorization is checked again before processing input and returning output.
- MCP batches return results in order without buffering the whole response. The [resource setting](https://github.com/acking-you/liftgate/blob/v0.3.40/docs/resources.md) `channel_capacity` limits messages per batch. Larger batches return HTTP 413 before executing any calls. The stdio bridge stops on input lines over 8 MiB.

### Fixed

- CLI and HTTP providers now honor each turn's tool choice, including required, named and disabled tools. The gateway resolves current tool aliases at dispatch and reuses prompt buffers across turns.

## [0.3.39] - 2026-12-18

### Fixed

- The RISC-V 64 Linux musl download now runs without a system musl loader or shared libraries. Release builds check every musl executable for an interpreter and shared library dependencies before packaging.

### Upgrading

- This patch keeps the [v0.3.38 changes](https://github.com/acking-you/liftgate/releases/tag/v0.3.38), including named gateways, subscription quota and adaptive resource limits. Loopback stays keyless by default. Non-loopback listeners require an API key. See the [remote setup guide](https://github.com/acking-you/liftgate/blob/v0.3.39/docs/remote.md).

## [0.3.38] - 2026-12-18

### Added

- Run the [remote dashboard](https://github.com/acking-you/liftgate/blob/v0.3.38/docs/remote.md) behind HTTPS. Sign in with the machine key, trust a browser for up to 30 days, revoke individual devices and sign in to provider instances from the dashboard.
- Pair a terminal once with `lg remote add NAME HOST`. Switch with `lg remote use NAME` or choose a gateway for one launch with `--remote NAME`. Use `lg remote local` or `--port` for local sessions.
- Check a subscription's plan, remaining quota and reset times with `lg quota`. Use `--refresh` to request a new reading or `--cache-only` to read the cache without waking a worker.
- [Resource limits](https://github.com/acking-you/liftgate/blob/v0.3.38/docs/resources.md) adapt to RAM, Linux cgroup limits and available CPUs. Small gateways use up to two runtime threads by default, even when the host has many CPUs. Inspect or override them with `lg resources` or in **Session pool → Pool settings**.

### Changed

- **Upgrade note for network listeners.** Non-loopback listeners require an API key. Local loopback stays keyless by default. Use the separate authenticated listener behind HTTPS for public access.
- Small hosts share one on-demand Antigravity worker across model discovery, quota reads and turns. When a bounded pool fills, switching accounts releases only one idle worker and preserves active turns and pending tool calls. A full queue returns a busy response.
- Antigravity uses the `default` session mode. Sign-in checks recognize an account with a single model and exclude the menu fallback.
- A new provider sign-in invalidates the previous account's quota, sessions and Antigravity catalog for every instance sharing that sign-in. Remote launches use the gateway's selected provider and default model.
- [Harness tool instructions](https://github.com/acking-you/liftgate/blob/v0.3.38/docs/harness-tools.md) follow the current session's tool names, required arguments, code mode and permissions. DSH supports the current PTC registry. Oh My Pi keeps its direct file tools.
- Both executables use mimalloc with host-specific memory settings. Source builds require `git submodule update --init --recursive`. On smaller hosts the gateway batches session indexes and cache diagnostics during bursts and flushes pending updates on shutdown. Set `snapshot_interval_ms=0` to disable batching.

## [0.3.37] - 2026-12-16

### Added

- Clients that use OpenAI Chat Completions can now send requests directly to `POST /v1/chat/completions` or pin an instance with `/p/<spec>/v1/chat/completions`. The adapter uses the existing Responses pipeline for multi-turn chat, streaming, inline images, tools and usage reporting. See the [setup guide and compatibility limits](https://github.com/acking-you/liftgate/blob/v0.3.37/docs/api.md#openai-chat-completions) ([#117](https://github.com/acking-you/liftgate/issues/117)).
- Open **Connect → Clients → OpenAI Chat Completions** in the dashboard to copy the Base URL and test a model with text or screenshots. For batches over 10 images, **Pass through all images** disables context optimization for the selected URL. Probe results stay with their gateway, and text-only retests never resend screenshots.

### Removed

- Removed the legacy source-checkout launch scripts. Use `liftgate serve` in the foreground or `lg up` and `lg down` to manage the background gateway.

## [0.3.36] - 2026-12-14

### Fixed

- CodeBuddy 2.191 turns record their token usage and credits again. Credits from each model call in a request add up, and a model call that reports more than once is counted once.

## [0.3.35] - 2026-12-14

### Added

- Grok Bot and stateful CLI sessions with a local history reader archive large replays and bursts of new messages under `spills/history/`. The model can search or page through the original messages with `read_context_spill`.
- Routing traces in the dashboard, CLI and API explain why content spilled, how much fit and where it was stored. History traces also identify the message range and the kind of turn.

### Fixed

- Grok Bot handles literal multiline patches with embedded quotes. Incomplete, stale or invalid tool batches stay out of chat and cannot release sibling client calls. A settled format failure with no client dispatch can reuse the bot on retry.
- Failed warm turns report their actual new messages. A cold replay that would exceed Grok Bot’s message limit now uses the available history budget or reports a context limit before sending.

## [0.3.34] - 2026-12-14

### Fixed

- The dashboard releases live connections when a tab goes into the background. If older tabs still occupy the browser's connections after an upgrade, the active tab switches to periodic refresh so pages, chat and the assistant can load. Running assistant jobs continue on the gateway.

## [0.3.33] - 2026-12-14

### Added

- Liftgate Assistant accepts images and text files by upload, paste or drag and drop. Keep working in another topic while a reply runs, interrupt with a message, or stop and continue later. Refreshing the dashboard reconnects to the gateway job.
- Choose **Create GitHub issue** on a reply or in Diagnostics. The assistant investigates, checks for duplicates, files the issue, attaches one sanitized document and verifies the links. Ordinary messages, drafts and continued turns have no access to the GitHub writer.

### Fixed

- The assistant reads paged history directly from the gateway, including earlier clients in the same topic. This removes the browser callback that timed out after 12 seconds ([#110](https://github.com/acking-you/liftgate/issues/110)).
- Grok Bot accepts literal multiline Code Mode scripts on the XML fallback. It can request one format correction on the same bot before releasing any calls from a malformed batch ([#111](https://github.com/acking-you/liftgate/issues/111)).
- CodeBuddy now loads the harness's MCP tools before the first prompt and recognizes the CLI's permission metadata. Liftgate withholds a printed MCP invocation and can ask for a native call once, without executing text as a command. Completed tasks show the model selected by the CLI.

## [0.3.32] - 2026-12-13

### Added

- Open **Auto-update** in the sidebar to manage each installed client, the check interval and the next run. See what is keeping a sweep idle, or jump to its scheduler job. The manager also works on gateways without Antigravity.
- Choose **Chat** on a provider instance to start a separate browser conversation pinned to that instance. A missing or disabled instance cannot silently switch the request to another provider.
- Inspect provider-hosted searches, page reads and other reported tools alongside client calls. The overview shows tool names, counts, CodeMode and script call sites. Open an individual call for the query, status and any results the provider returned. Static call sites exclude runtime loop counts.

### Changed

- **Live conversations** groups requests by conversation. Search, follow the newest turn or pause on a specific reply. Inspect reasoning, Markdown, tool results, TTFT and cost together. Missing live copies fall back to an existing capture or preview without enabling capture.
- Liftgate Assistant has a 2.5D companion who looks toward the pointer, waves, reacts to dragging and shows progress. Choose one of three sizes or hide her without interrupting a running turn. Restore her in **Chat → Liftgate Assistant → Assistant settings**. The mini window opens near her saved position and shares drafts with the full page. The animations respect reduced motion.

### Fixed

- CodeBuddy international sign-in opens a waiting tab while the official CLI prepares its link. The dialog keeps an open and copy fallback if the browser blocks or closes the tab.
- A Grok Bot settlement can precede the reply. Liftgate checks the same bot's transcript for missing rows without resending a message. It waits for final tool arguments and separates adjacent calls from prose, including multiline CodeMode bodies.

## [0.3.31] - 2026-12-13

### Changed

- **Liftgate Assistant now runs with native permissions.** Enable it once in Assistant settings on the local dashboard. It starts the regular optimized Codex, Pi, Oh My Pi or OpenCode launcher in a persistent Liftgate workspace. Native bypass allows commands and file changes anywhere your account can access, without a prompt per action. The dashboard still requires a local, same-origin connection and gateway authentication. [How sessions and access work](https://github.com/acking-you/liftgate/blob/v0.3.31/docs/assistant-console.zh-CN.md).
- Keep the native session and routing scope when sending another message or changing models. Switching harnesses prompts before starting another session. The assistant can look up earlier turns of the same topic on demand.
- The assistant gets the full gateway MCP catalog plus recent failure diagnosis, browser topic history and paged inspection of large results. Attach a page with its address, visible structure and selected request information. Investigate failures without finding a trace ID first.
- **Recent requests** shows TTFT, duration, tokens, cache hit rate, estimated USD or reported credits, session filters, tool activity and direct links to tool calls and context. Chat, Live and the assistant share GitHub-flavored Markdown. Loading indicators cover first paint, view changes and initial data requests.

### Fixed

- Full context rolls forward in completion order at both storage limits. Old failures and tool errors no longer displace new successful requests. A single oversized record cannot empty the window.
- Web chat and both gateway protocols check image signatures so JPEG data mislabeled as PNG reaches the provider with the correct type. When the gateway corrects an incoming image, its capture records both types even without preview bytes.
- The CLI consumes its own `--mcp` option before forwarding arguments to a harness.

## [0.3.30] - 2026-12-12

### Added

- A draggable pixel companion opens **Liftgate Assistant** on any dashboard page. Expand it to choose a locally installed Codex, Pi, Oh My Pi or OpenCode client and a gateway model. Topics, editable memory and optional read-only session copies live in this browser. Switch clients without handing over a native session.
- The local assistant uses a temporary workspace and a scoped set of Liftgate MCP tools. Review each proposed configuration, routing or price change before it runs. Select excerpts from requests, tool failures, session exports and public GitHub source to prepare a Markdown issue locally. [Setup and limits](https://github.com/acking-you/liftgate/blob/v0.3.30/docs/assistant-console.zh-CN.md).
- Ordinary browser chat has optional provider-hosted web search for one turn, source links when available, drafts and last-answer comparison. **Live** can follow a conversation or stay on a specific request. **Connect** guides the first request and verifies it against new traffic.
- **Scheduler** shows timer buckets, dispatcher order, occupied workers and failures. Step through a job's recent events independently of the live sample. The job table and configuration remain available.

### Fixed

- Opening the old Diagnostics link takes you to the connection check. Starting a check uses a fresh gateway snapshot, and delayed tool previews stay with the connection that produced them.

## [0.3.29] - 2026-12-12

### Added

- The dashboard's **Live** page (`#/live`) follows running conversations as a chat: what was asked, the tools called and their results, reasoning, and the answer as it streams, one conversation per routing session with its turns. **Overview**'s in-flight cards and a request's sheet open it. The gateway keeps no new state on disk for it: only while the page is open (a 30-second watch the page renews) does each turn that starts keep a bounded in-memory copy (new crate `liftgate-live-conversations`; at most 12 turns, about 0.5 MiB of text and 0.75 MiB of images each, plus the last 128 KiB of the answer and of the reasoning), dropped when the next turn starts after the page closed, or when the page opens again. Endpoints `GET /api/telemetry/live-conversations` and `GET /api/telemetry/live-conversations/{task_id}`.
- A **Chat** page in the dashboard (`#/chat`, first in the menu under **Use**): talk to the gateway's models from the browser. Pick a model on the default route graph (the graph picks the instance, and each reply says which one answered) or a model on one instance, with its reasoning effort; replies stream with their reasoning, formatted markdown and code blocks, token counts and time, and can be stopped or generated again. A reply the gateway ended early (output limit, content filter) keeps its text and says why. Images can be attached, pasted or dropped (PNG, JPEG, WebP, GIF, up to 8 a message; large ones are scaled to a 2048 px edge). Conversations are kept only in this browser's IndexedDB, never on the gateway: by default the latest 5 conversations with up to 200 messages each (older conversations and messages are deleted and no longer sent), both adjustable in the page's settings along with an optional system prompt. A conversation stays with the gateway it was held with: once the dashboard connects to another one, it sends nothing until you move the conversation there. Deleting a conversation, or clearing them all, says so when the browser could not delete it. A reply keeps streaming while another page is open, and the menu item counts replies in progress.
- When a Codex, Grok, CodeBuddy, Pi or Oh My Pi instance is added in the dashboard and the gateway host has no such CLI, the dialog says so and lists each official way to install it (npm, Homebrew or the publisher's install script for Codex; xAI's script for Grok; npm, with Node.js 18.20 or later, for CodeBuddy; npm or Bun for Pi; Bun or the standalone script for Oh My Pi), recommended first, each with a copy button. When the dashboard is opened on the gateway's own host, an **Install** button runs that command there (new crate `liftgate-cli-install`) and shows its stage, progress, elapsed time and output, with a cancel button; the download goes through the proxy Liftgate uses for that instance (its own, else the default) when one is set, directly for an instance set to connect directly (npm's and curl's own proxy settings are turned off too), else through the `HTTPS_PROXY` / `ALL_PROXY` / `HTTP_PROXY` the gateway runs with; with none of these the installer's own settings apply, and the dialog says which. On Windows, an install script stops before downloading anything when PowerShell cannot use the proxy (Windows PowerShell 5.1 takes only an `http://` proxy, PowerShell 7.2 and later a SOCKS one too) rather than going around it. The installer runs without a terminal, so one that asks for a password fails at once rather than waiting. It does not see the gateway's or the providers' API keys, nor the variables instances read their keys from. A CLI installed somewhere not on the gateway's `PATH` (a custom npm prefix, which the gateway asks npm for) is reported with its path, and a Pi there counts only when it is new enough. When an instance's own command is missing but the host has the CLI, the dialog says the instance will not use it until its command is cleared or changed, and an install says it landed on the host only. Cancel stops only the install it names. New endpoints: `GET /api/telemetry/providers/cli-setup` and `GET` / `POST` / `DELETE /api/telemetry/providers/cli-install`.

### Changed

- **Cache** leads with three numbers: the cache hit rate (the same figure as Overview's, from the same calculation), low-hit turns, and sessions whose cache is still warm. A low-hit turn picked in the list says right under it where its prefix parted from the turn before (the full attribution is one click further), each pooled session's own hit rate sits beside the list, and the settings fold into one row at the bottom. **Full context** opens on the saved turns: capturing is one switch at the top with how full the store is, its other settings fold under **Capture settings**, the list filters like Overview (a search box, a **Filters** panel and removable chips for what is on) and pages, and on a wide screen the picked turn's request structure shows beside the list.
- The **Session pool** page opens on its sessions: four figures (running, parked against the limit, MCP continuations, stored responses), then the session table (harness, provider and model, state, turns, hit rate, context, last active). The runtime switches, the agy ACP process and component auto-update moved into **Pool settings** at the top right, and `agy`'s error output shows only while there are lines, can be collapsed, and opens again when a newer line arrives.
- The **Scheduler** page drops the 3D timing wheel for a job table (when each job runs, its next run as a local time and a countdown, its last result with a failure's reason in full, how long the run took, and **Run now**), a timeline of the last 20 hours and the next 4 (or the last hour) with each run marked and failed runs listed with their reason, and the event log. The wheel's tick, slots and worker limit moved into **Scheduler settings** at the top right.
- **Usage** says each figure once: the fourth stat counts **unpriced calls** (calls whose model has no price in the price list, so their cost is left out; clicking it goes to the price list) in place of the cache share, which **Cache** shows; the tokens stat reads input / output; and the per-instance and per-model tables are one **By provider and model** table that groups by provider and model, provider, or model and sorts by any column header. **Tool catalog** picks its session from a list at the top (the side-by-side session table opens from **Compare all sessions**, and `#/catalog/<session>` still selects one), and a **Terms** card and tooltips explain CodeMode, wire tools, eager, hubs, slack backfill, the search index and 1:1 direct.

## [0.3.28] - 2026-12-12

### Added

- An `omp` provider (driver `omp_rpc`, new crate `liftgate-omp-catalog`): the models of whatever [Oh My Pi](https://github.com/can1357/oh-my-pi) is signed in to, through its official RPC mode (`omp --mode rpc`, tested with Oh My Pi 19). Oh My Pi is a fork of Pi that needs no Node.js, and the provider shares Pi's stream handling, model naming and `/lg_sync` protocol. The harness's tools are registered through the RPC itself (`set_host_tools`; a call waits as `host_tool_call` until the harness answers it), and a bridge extension Liftgate writes owner-only (`~/.liftgate/omp/liftgate-bridge.mjs`) replaces the system prompt. Oh My Pi runs with its own tools, LSP, PTY, extensions, skills, rules, context files, title generation, prewalk and `report_issue` off, and with a settings overlay for the run only (`--config`, your `config.yml` is never written): no retry or model fallback, no magic-keyword notice, no cache warming or idle compaction. A prompt reaches the model as text and nothing else: Oh My Pi would run a leading `/name` as one of its commands and read the file an `@path` names (on the gateway's host) into the prompt, so a leading `/` gets a space and an `@` that could name a path outside the session's empty directory gets an invisible character before it. Its chunked protocol is negotiated, so the model list of an instance signed in to an aggregator (over Oh My Pi's 1 MiB reply limit) still arrives (up to 16 MiB; a larger answer fails as too large instead of waiting), and each streamed update carries its delta alone. `lg provider login <id> --omp-provider <provider>` runs `omp login` (54 providers listed, Google AI Ultra by default; `--no-browser` for Codex's device code); an instance other than the built-in one signs in in its own `PI_CODING_AGENT_DIR`, without your profile, credential broker or the gateway's provider key variables. The dashboard lists the providers to choose from and the ones an instance is signed in to, and signs every account of one out. **Plan quota** shows what `omp usage --json --redact` reports, a group per account (`unsupported` when its sign-ins report none). Known limits: a signed-out instance fails a turn as a closed connection (**Test** says it is signed out), Oh My Pi still adds its date and working-directory reminder before the first user message, and its provider client retries a `429` for about 15 seconds before the gateway sees it.
- When the gateway host has no `pi` new enough or no `omp`, the sign-in says why and what to do (new crate `liftgate-pi-setup`): `pi` missing or older than 1.9 (which has no `pi auth login`: it would send the words to a model as a prompt, so nothing is started), and with it whether the Node.js on `PATH` is older than the 22.19 Pi's npm package needs, the command that installs each (for the Node version manager the host has), and Oh My Pi, which needs no Node.js, as the way around. `lg provider login`, `lg provider test` and the dashboard's sign-in dialog show it; the dialog can switch the sign-in to Oh My Pi and check again. `lg pi`'s own "not found" names the Node.js version Pi's npm package needs and `lg omp`.

### Changed

- CodeBuddy signs in over ACP (`authenticate`), in the dashboard and in `lg provider login codebuddy --cli` alike: the sign-in page the CLI answers with is shown (and opened, in a terminal), no browser opens on the gateway's host, and no terminal window either. `--codebuddy-site` (the dashboard's method list) picks the Chinese site, the international site or Tencent iOA. An instance with a directory of its own now keeps its sign-in there (its `HOME` too, where CodeBuddy Code keeps the account), so one that was signed in before signs in again; the built-in `codebuddy` is unchanged.
- A CodeBuddy instance's catalog is what its CLI lists when a session opens (at start-up, on a test and after a sign-in), with each model's context window (`maxInputTokens`, and a smaller `defaultContextWindow` as what a harness is told), vision and reasoning support; `codebuddy-default` takes the limits of the model the CLI has selected. Its reasoning effort is set through the `thought_level` option, and an unchanged effort is no longer sent again every turn (Grok's `reasoning_effort` neither).
- The dashboard's sign-in for a Codex, Grok or CodeBuddy instance that holds an API key can switch it to the CLI's own sign-in, as `lg provider login --cli` does.
- A Pi or Oh My Pi request for a `<provider>/<id>` its CLI does not list (the instance signed out of that provider since the catalog was read) is refused with `404 model_not_found`, and routing cools that model. It used to run on the session's model under the asked-for name. A bare id that is not listed, a harness's own default, still runs on the session's model.
- The dashboard's **Models** and **Proxies** pages are tabs of **Providers** (Instances, Models, Proxies), so the infrastructure menu has five items. The instance flow graph stays as the Instances tab. `#/models` and `#/proxies` links still open their tab, and the Providers menu item shows running probes.
- The dashboard's route graph editor (**Routing → Route graphs**) is laid out as a workspace: the graphs in a list on the left with their bound harnesses, the graph in the middle, and a side panel that stays open with the selected card's settings, the graph's own settings, its model groups and the draft's issues (an issue selects its card, or opens its graph when it is about another one). Stages read top to bottom from where requests enter to where errors go back to the client; the condition that moves a request to the next stage sits between them and shows in red while unset; a stage's policies are chips that open their settings; and cards are one width and show their part of the stage's base weights in a stage split by weight (the configured split, not traffic), or their place in a stage that picks in order. Copy, cut, duplicate, save as fragment and delete show in a bar while cards are selected, the shortcuts behind a button. The draft bar sits at the bottom and says how many errors the draft has. Live and simulate are views beside edit, and an empty graph offers starting points: one instance, a split by weight, primary and fallback (in order, moving to the next member when quota runs out or a request is rate limited), or a fragment or another graph. A session's own graph keeps its settings in a sheet.
- The dashboard's **Agents**, **Launcher data** and **Diagnostics** pages are one **Connect** page (`#/connect`; the old links redirect there): the gateway's address and API key (masked until shown, copied in full), one row per harness (Codex, Claude Code, OpenCode, Oh My Pi, Pi, DeepSeek Harness, WorkBuddy) with every launch command and a copy button, its data directories and recent sessions, the selected harness's config snippet (key masked on screen), the agent MCP / REST setup, and a short self-check. `agy` stderr moved to the session pool page and shows only when there are lines.
- **Overview** says each thing once: the cache hit rate only in its stat, TTFT p50 / p90 in the requests stat, the tool pulse chart replaced by a link to Tool calls, and the Elastic I/O card moved to Tool calls. In-flight requests always have a card beside the cache trend, each with its latest output and a click through to the live output. The recent requests table drops to time, harness, provider, model (one line), hit rate, tokens, elapsed and status (session, TTFT, cost and links are in the request's sheet), and its filters fold into a search box, a **Filters** panel and removable chips for what is on.
- **Tool calls** opens on the calls: the per-harness stats are one strip, the I/O skyline is a thin strip you can collapse, and the call stream with its inspector comes right after, with categories as one segmented control and failed / spilled as switches.

### Build

- CI and release builds pin Forge v0.2.0 (was v0.1.10), with the SHA-256 of each runner archive checked as before. Windows CI test units, which unwind, now compile with Forge's MSVC unwinding instead of falling back to LLVM, and the build store keeps dependencies fresh across `clippy`, `test` and `doc`. The release cache key moves to the new version, so the first build after this change starts cold.

## [0.3.27] - 2026-12-11

### Added

- A `pi` provider (driver `pi_rpc`, new crate `liftgate-pi-catalog`): the models of whatever [Pi](https://pi.dev) is signed in to, through Pi's official RPC mode (`pi --mode rpc`, Pi 1.9 or later) with its own tools, extensions, MCP servers, skills, prompt templates, context files, project files and idle cache refreshes off; each retry Pi starts is stopped before it sends anything, so a `429` comes back at once and your Pi settings are never changed. A bridge extension Liftgate writes owner-only (`~/.liftgate/pi/liftgate-bridge.mjs`) hands the harness's tools and system prompt to the session through `/lg_sync`, which needs a token only that process got in its environment and must be acknowledged before a turn runs; a tool call waits in Pi until the harness ran it, and warm sessions take the next turn on the same process. The catalog is what Pi lists for the instance's sign-ins (Liftgate's own `agy` provider in Pi left out; a model several providers serve is listed by its bare id once and as `<provider>/<id>` otherwise), an instance still on the driver's default models takes the best one its sign-ins serve, and Pi's text-only failures are classed (a plan or balance used up, rate limit, context overflow, sign-in, unavailable) for routing; an overflow Pi recovers from by compacting is not an error, and the compaction's tokens are counted. `lg provider login <id> --pi-provider <provider>` runs `pi auth login` (`--pi-api-key` for a key Pi keeps, `--no-browser` for its device or copy-code flow); an instance other than the built-in one signs in in its own `PI_CODING_AGENT_DIR` and runs without the gateway's provider credentials (keys, tokens, credential files and cloud account variables). The dashboard lists Pi's sign-in providers to choose from, the ones an instance is signed in to, and signs one out (`pi auth logout`).
- Dashboard sign-ins run in the gateway, with no terminal window (new crates `liftgate-headless-pty` and `liftgate-login-runner`): the CLI's own sign-in (`agy acp --login`, `codex login`, `grok login`, `pi auth login`) on a pseudo-terminal no window shows, its link, device code, menu or question on the page, and your answer typed back; Grok Bot's browser sign-in shows its link the same way, and an API provider's key can be typed on the page. A key sent from the page stays in the gateway's memory until the CLI or the vault takes it, and what a CLI echoes of a secret answer is scrubbed from what is kept. Codex and Grok offer their device-code sign-in, Grok's account menu is answered as chosen, and **Cancel** stops the CLI and everything it started, as does closing the dialog, leaving the page or reloading it while a sign-in runs. Signing an instance in refreshes only that instance: other instances' sessions, warm or waiting on a tool result, keep running. CodeBuddy's own sign-in, a session you drive (`/login`), still opens a terminal on the host. **Sign-in diagnostics** (`GET /api/telemetry/providers/login-metrics`) shows how recent sign-ins went: each step's time, and where a failed one stopped, from the bounded `logins/metrics.json` (secrets redacted).
- `lg wb` / `lg wba` (`lg wb --build ai`) launch the WorkBuddy and WorkBuddy AI desktop apps through the gateway (new crate `liftgate-workbuddy-home`). WorkBuddy starts with `WORKBUDDY_CONFIG_DIR` set to a persistent Liftgate home that links the native `~/.workbuddy` (or `~/.workbuddy-ai`, `WORKBUDDY_CONFIG_DIR`, `CODEBUDDY_CONFIG_DIR`) history, plans, skills and instructions and keeps its own settings; its `models.json` lists the gateway's models as OpenAI Responses entries at `/l/workbuddy/<launch>/v1/responses`, with context lengths, output limits and reasoning efforts from the gateway catalog, and keeps the user's own entries and edits. `-P <id>[@mode]` and `--opt` pick the route, `--restart` quits a running WorkBuddy first (one already running is otherwise left alone), and each conversation (`X-Conversation-ID`) is a session of the new `workbuddy` harness. `lg wb` writes nothing in the native home but its two history directories (`projects/`, `file-history/`, created empty when missing so the first conversation lands in the user's own history), and Liftgate never reads CodeBuddy credentials. `WORKBUDDY_BIN` names the WorkBuddy app and `WORKBUDDY_AI_BIN` the WorkBuddy AI one.
- `lg config workbuddy` / `lg config workbuddy-ai` (`wb` / `wba`) write the same entries into the native WorkBuddy home's `models.json` for WorkBuddy started without `lg wb`, at `/l/workbuddy/config/v1/responses`. They refuse while WorkBuddy runs, keep the user's entries and edits, support `--print` (writes nothing, hides every key, and with `--uninstall` previews the removal) and `-m`, and `--uninstall` removes only Liftgate's entries. `lg config -g` without a target leaves WorkBuddy alone.
- A Responses request's `max_output_tokens` reaches HTTP providers (OpenAI, Anthropic, Gemini and compatible endpoints) as their output cap, lowered to the model's own limit when the catalog lists one. The cap covers the whole response, across the calls a gateway-local tool splits it into (a later call that would get less than the provider accepts, 16 tokens, or the thinking budget the call before it carried plus 1024, is not made), and a response that reaches it ends `incomplete` (`max_output_tokens`); one the upstream's content filter ended (OpenAI's `content_filter`, Anthropic's `refusal`, Gemini's safety stops) is `incomplete` (`content_filter`) whether or not a cap was set. A response the upstream ends early keeps its reason even after a tool call, and no gateway-local tool continues it. Before, they always got the model's default.
- A `codebuddy` provider for WorkBuddy / CodeBuddy plans, driving the official CodeBuddy Code CLI (`codebuddy --acp --tools "" --strict-mcp-config`, whatever the binary is called) in the instance's own `CODEBUDDY_CONFIG_DIR`. The harness's tools reach the model through the loopback MCP server (the CLI's own tools are off), also when the MCP tool bridge is switched off for agy; `codebuddy-default` keeps (or, later in a session, goes back to) the CLI's selected model and the models it lists join the catalog; `lg provider login codebuddy --cli` opens a `codebuddy` session for `/login`, or `CODEBUDDY_API_KEY` is stored. Refusals are typed (`6004` → `rate_limited` until `resetAt`, or `quota_exhausted` when the quota is used up; `quotaExceed` → `quota_exhausted` until the cycle ends; `11140` and `-32000` → `auth_failed`), the quota a refusal reported is served on **Plan quota** with the balance marked `unsupported` and counts for routing until it resets, when it speaks for the whole account (one model's used-up quota leaves the instance's other models alone: a refusal naming its model, used up or only rate-limited, cools only that model, until that model's reset), and each request's credits (`usage_update.usage.credit`) are recorded in the usage ledger (`credits_milli`) and shown on **Usage**, unpriced.

### Changed

- `lg provider login` and the dashboard's sign-ins share one engine: the same steps, checks and cancel rules, whichever starts them. `--no-browser` now also asks Codex and Grok for their device-code sign-in.
- A Codex, Grok or CodeBuddy instance that signs in in a directory of its own and has no key of its own no longer inherits `OPENAI_API_KEY` / `CODEX_API_KEY`, `XAI_API_KEY` or `CODEBUDDY_API_KEY` from the gateway's environment, in its turns and in `lg provider login`: it runs on its own sign-in, as an instance must. The built-in instances still run with the user's environment, as the CLIs do in their shell.
- `lg cx`'s Codex home and `lg wb`'s WorkBuddy home share their link handling through the new crate `liftgate-home-links`.
- Tests are kept to a small core (see `AGENTS.md`): wire translation at the gateway edge, routing and failover, one end-to-end turn per provider driver family, secrets and auth, writers to user-owned files, and download integrity. The other Rust tests (about 780) and web tests (51) were removed, with the test helpers only they used.
- The READMEs list WorkBuddy (Harnesses) and CodeBuddy (Providers, linked to its guide) with their lobe-icons marks (`assets/readme/workbuddy.svg`, `assets/readme/codebuddy.svg`), and the dashboard shows the same marks beside CodeBuddy instances and WorkBuddy sessions.
- The READMEs' Harnesses table shows marks for Pi and DeepSeek Harness too: original icons drawn for Liftgate (`assets/readme/pi.svg`, `assets/readme/dsh.svg`), not the projects' own logos.
- The READMEs (English and Chinese) are shorter and list what Liftgate supports at a glance: a **Harnesses** table (Codex CLI and App, Claude Code and Desktop, OpenCode, Oh My Pi, Pi, DeepSeek Harness, SDKs) with each launcher and the Code Mode tool it is tuned for, and a **Providers** table that adds the missing Grok Bot and gives each `-P` short name (`agy`, `codex`, `grok`, `grok-bot`, `openai`, `anthropic`, `gemini`). Both tables carry brand marks, the new ones (Antigravity, Codex, Gemini, Grok) copied from the dashboard's lobe-icons set. One clip stays in view and the rest share one collapsed gallery; the full command list moved to a new cheat sheet in the usage guide (`docs/usage.md#cheat-sheet`, `docs/usage.zh-CN.md#常用命令速查`).

## [0.3.26] - 2026-12-10

### Added

- Grok Bot provider (`grok-bot`, driver `grok_bot`), reached the way the Grok Bot desktop app reaches it: Cursor's `aiserver.v1.GrokBotService` over Connect RPC on `api2.cursor.sh`. The built-in instance and its forks use the desktop app's sign-in, which liftgate reads but never refreshes; `lg provider login <id>` signs other instances in through Cursor's browser login and stores the credential in `credentials.json`, refreshing it there. Two models: `grok-bot-auto` for coding harnesses, whose tools the bot calls through a reverse desktop MCP server (no shell, files or messages), and `grok-bot-chat` (or the instance option `extra.native_chat`) for plain chat with Grok Bot's own web and X search. Each session runs on a hidden bot of its own, reused while the conversation continues. `lg provider test` checks access, the dashboard shows plan quota, and route graphs fail over on its typed errors.
- Saved outbound proxies (`proxies.json`, new crate `liftgate-proxy-registry`): the dashboard's **Proxies** page picks the default proxy (or none) from one list, tests each proxy, opens it to rename, change its address or delete it (instances using it move to the default), and sets each instance's proxy: the default, none, a saved proxy or a URL of its own. An address edited with its password left masked keeps the stored password while it points to the same host and port; another endpoint needs the password typed again. `lg proxy <id>` and `lg provider add --proxy <id>` take a saved proxy's ID (a mistyped one is an error, not a host name); the earlier single proxy (`settings.json` `agy_proxy`) becomes the first saved one. The routes (`/api/proxies*`) keep the same-origin guard and are not MCP tools.
- Full-context captures of `agy acp`, `codex app-server` and `grok agent stdio` turns record how the CLI's own host prompt met the turn (`provider_host_prompt`): what the CLI brings, which host context, features and tools the gateway turned off or forbade, and the session prompt in effect on cold, warm and resumed turns. Captured `agy` turns also keep their `lg` tools and their wire summary (`upstream_wire`), which counts only the system context the turn sends: the messages new to the session and, on the turn that opens it (`session/new` or `session/resume`), the session prompt and the loopback MCP server's `initialize` instructions (`mcp_server_instructions`). The dashboard shows them under **Request structure**, **lg rewrites** and **Session request**.


### Fixed

- Harness auto-updates (`codex`, `claude`, `opencode`, `omp`, `pi`, `dsh`) download through the default proxy, `brew upgrade` refreshes its cask index first (`HOMEBREW_FORCE_API_AUTO_UPDATE=1`), and the version check finds the harness where the update moved it, so a Homebrew cask update of Codex no longer fails or reports the old version. `lg upgrade` also downloads through the default proxy (handed to curl on stdin, never on its command line), and the gateway's idle `agy` updates through the proxy the built-in `agy` instance uses.
- Stateless HTTP providers (OpenAI, Anthropic, Gemini and compatible endpoints) no longer spill large tool output by default: it is forwarded whole, without `read_context_spill` or extra round trips, unless the policy turns spill on (`lg provider opt --spill true` or **Spill: Always** in the dashboard, which spills above 16 KiB). `lg provider opt --spill auto` returns a provider to its default.
- `agy` 1.5.28+ sessions that list the `lg` MCP server under `Lazy:` work: the bridge rules and the server's `initialize` instructions explain `call_mcp_tool` with `ServerName: "lg"`, and the gateway tracks those calls like `mcp_lg_*` ones (reading the server from both `rawInput` and `args` before the tool). The bridge rules also forbid `agy` 1.5.28's `update_steps`, `list_resources` and `read_resource` and set aside its `~/.gemini/` `<skills>`, `<slash_commands>`, `<cli_overrides>` and `sidecar://` / `conversation://` URIs.
- Code Mode guidance and heal hints for all six harnesses cover bounded output slices, chaining lock-sharing builds (`cargo`) with `&&`, single-quoted `<<'EOF'` heredocs for Markdown, and scripts that call nested tools by their `mcp_lg_` wire names (`wire_prefix_in_codemode`).

### Build

- Release builds use Forge where supported and retain LLVM for the other targets. All 17 release archives are still built and checksum-verified. For ordinary PRs and pushes to `main`, Rust CI checks changed workspace crates and their dependents.

## [0.3.25] - 2026-12-10

### Added

- Ownership-verified package-manager fallback for harness auto-updates (new crate `liftgate-package-manager`). When a built-in updater (`claude update`, `codex update`, `opencode upgrade`, `pi update --self`, `omp update`) fails or is absent (`dsh`), idle auto-update sweeps fall back to the exact owning Homebrew (`brew upgrade --cask` / `--formula` across Apple Silicon, Intel macOS, custom prefixes, third-party taps, and verified `INSTALL_RECEIPT.json` artifact paths) or Node (`npm`, `pnpm` including global v5 sibling `.pnpm/` virtual stores, and `bun` including `bun pm ls -g` and Windows `<name>.bunx` sidecars) installation. Multiple candidate executables per manager are probed in order so a system `npm` on a daemon's minimal `PATH` never masks an NVM/FNM runtime, plain-text Unix/Windows/PowerShell `cmd-shim` scripts are unwrapped safely, and unmapped or coexisting standalone binaries are left untouched.

### Fixed

- Upstream content-safety and policy rejections in ACP turns (`liftgate-acp-banners`, `liftgate-server`) now classify as `400 invalid_request_error` and abort mid-turn rejections immediately instead of retrying or tripping provider rate-limit and capacity cooldowns.

## [0.3.24] - 2026-12-08

### Added

- Isolated Antigravity (`agy`) instance sign-ins on Windows. Each isolated instance runs `agy` with its state directory as `USERPROFILE` and `HOME`, clears `HOMEDRIVE`/`HOMEPATH`, and sets `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` so `agy` stores the sign-in under that home instead of the account-wide Windows Credential Manager.
- Persistent ACP session resumption (`session/resume`, new crate `liftgate-resumable-sessions`). Cleanly completed ACP turns record bounded owner-only resume metadata in `resumable-sessions.json` (scoped per `agy` instance and flushed off the async workers) so conversations rehydrate transparently with delta-only prompts after 45-minute idle reaps, LRU evictions, `agy` upgrades, or gateway restarts (`persisted_session_resume`), falling back to cold rebuild if `session/resume` fails.

### Fixed

- Cold archival history compaction (`archive.rs`) now anchors Claude Code and OpenAI Codex compaction summaries (up to 36 KB) alongside the initial user prompt instead of dropping or truncating them as middle history, and reclaims unused archival budget slack for recent tail messages before spilling.

## [0.3.23] - 2026-12-08

### Added

- Model groups. A route graph can offer several instances' models under one name (`model_groups`). The graph routes the group like any model, with each member's weight standing in for its node's weight, and a session stays on its member. A group can take over a real model's name (`claude-opus-5-5` on `anthropic` 1 : `kiro` 3) or join models the instances name differently; `<group>@<instance>` picks one member. Edit groups under **Model groups** on a graph in the Routing dashboard, or with the `set_model_group` / `remove_model_group` edits (REST and MCP); like every routing change they wait for a commit.
- An **Agents** page in the dashboard shows how to let an agent run Liftgate: what to copy for each harness (`lg <launcher> --mcp`, Codex, Claude Code, OpenCode, any MCP client, `curl`), the endpoints, a starter prompt to paste, every operation with its MCP tool, and the guide's rules, common tasks and topics. Nothing to copy carries a key; on a keyed gateway it sends `$LIFTGATE_API_KEY`.
- Plan quota in USD. The gateway keeps the quota answers it reads as samples and sets how far a window fell between two of them against what the instance's usage cost meanwhile at API prices, which says what a full 5-hour, weekly or monthly window is worth. `GET /api/telemetry/quota/estimates` (MCP `liftgate_quota_estimates`) returns it; the quota page shows what is left under each meter and warns when the last hour's pace would use a window up before it resets. It holds only while all of the account's usage goes through Liftgate. Where a figure would be wrong there is none: a quota group that does not say which models draw from it (Codex's extra limits) gets no estimate, and a window whose usage includes a call on a model without a price reads **Pricing incomplete** (`confidence: unpriced`) until that model is priced under Usage, since the quota fell for that call too while its cost is unknown.
- Each instance's panel under Providers shows its plan quota at once (no **Read quota** click) and its cost at API prices over the last 5 hours, today, the last 7 days and all time, with the models it served.

### Changed

- Usage & cost compares instances (**By instance**, with cache hit rates), and each row opens onto the models that instance served. `GET /api/telemetry/usage` lists them under each provider as `models`.
- Harness model menus name each model's instance (`Claude Opus 5.5 · Kiro Gateway`). A model that instances share side by side is listed once per instance as `model@instance`, so it can be picked on either; every other model keeps its id, and model groups come first. An instance in a fallback stage does not split a model: `model@instance` pins the instance and never falls back, so the plain id stays the entry that follows the chain. Requests for a plain id still route by weight, and Codex keeps unlisted ids as hidden catalog entries. A graph's **Model menus** setting (`catalog.listing`: `split`, the default, `merged` for one entry per model as before, or `all`) changes this; `catalog.qualified: true` reads as `all`.
- Codex's model picker offers every reasoning effort (`low` to `xhigh`) for models of providers that take the effort as a request field (OpenAI, Anthropic, Gemini, Codex app-server) instead of only `high`. A merged entry's description gives each instance's share.
- `GET /api/routes/{id}/catalog` marks an instance that only takes a model over after a failure (`fallback: true`), and `lg route show` says so.

### Fixed

- Anthropic Platform requests from Pi and Codex no longer fail with `"thinking.type.enabled" is not supported for this model`. Each Claude model now gets the thinking settings it accepts: adaptive thinking with `output_config.effort` on Claude 4.6 and newer (`xhigh` becomes `max` where a model has no `xhigh`), `between_tools` instead of `disabled` on Sonnet 5.5, thinking kept on where it cannot be turned off (Opus 5.5, Fable, Mythos), and extended thinking with a token budget on Claude 4.5 and older (only Opus 4.5 among them takes an effort). Models with adaptive thinking return their thinking summaries (`display: "summarized"`), and a forced `tool_choice` is left out on the models that refuse it (Opus 5.5, Sonnet 5.5, Fable and Mythos 5.1 and newer). Other vendors' models behind an Anthropic-compatible endpoint are sent as before: thinking only when an effort asks for it.
- Prompt caching on Anthropic Messages endpoints stays warm across tool loops. Thinking on Claude 4.6 and newer no longer switches off when an earlier assistant turn has no signed thinking block (a change to the thinking settings drops every message from the cache); and the user turn before the last one carries a cache breakpoint too, so a turn that adds more than 20 blocks still reads the previous prefix back.

## [0.3.22] - 2026-12-07

### Added

- `scripts/readme-demo` records the README clips again: the dashboard clips from the dashboard's demo data, and the Routing and `lg` clips from a throwaway gateway with its own state, stand-in upstreams and scripted clients, so no account or real provider is needed ([scripts/readme-demo/README.md](scripts/readme-demo/README.md)).

### Changed

- The READMEs show 0.3.21: new clips of the Routing view (a fallback stage added, simulated and committed, then a request moved after a quota error traced), the Providers and Scheduler views, `lg route` and `lg trace` in the terminal and the `lg` command center, the other dashboard clips recorded again, and route graphs in the feature list, the quick start and how a request is routed. Each clip says where it comes from.
- Open a spilled Tool Calls row to compare its original and forwarded output. Overview links each request to its own spill diffs, and Context can filter captures by spill count. Historical replays keep their own rewrites without overwriting the live call or duplicating its full details.

### Fixed

- `lg trace --instance <id>` and `GET /api/traces?instance=<id>` list every request that tried the instance, as documented, including ones that failed over from it to another instance; they used to match only the instance that ended the request.
- Warm ACP turns and resumed MCP tool calls allow more time for the first activity when the session already holds a large context. A genuinely silent warm request can still replay once; answering an internal tool does not re-arm that watchdog in the same HTTP step.
- Full-context capture records forwarded tool-result excerpts from native HTTP and ACP prompt compaction as well as suspended MCP replies.
- `lg cx` lets Codex restore a saved thread's provider instead of forcing `agy` on attach. Both `openai` and `agy` send inference to the selected Liftgate endpoint with gateway credentials. A Responses WebSocket probe can fall back to HTTP streaming without starting another thread.
- `lg cx` runs Codex in a private home per Codex home and gateway endpoint (`<state-dir>/codex-cli/`). It keeps your `config.toml`, `[profiles.*]` tables and `-p <name>` profile files without their endpoint and login settings, and the projects you trust there across launches. `-c` overrides of endpoint or login settings, at the root or in a profile, are rejected; other settings such as `stream_max_retries` pass through. On Windows, shared folders are directory junctions, so no symbolic-link permission is needed; a file Codex created where a link belongs is kept instead of failing the launch.
- A spilled tool result is counted once, and a later observation of its excerpt no longer replaces the exact forwarded reply. When compacting history clips one entry, the spill excerpts of the other entries stay recorded. Overview's spill link opens the request's context capture, or its Tool Calls rows when only those hold the spills.

## [0.3.21] - 2026-12-07

### Added

- Route graphs. Routing is a graph of instances: a pool puts instances side by side (together they offer every model any of them serves, and a model several serve is split by weight, order, load or plan quota, each session staying on the instance it got); a chain puts stages one below the other, and a request that fails before its first byte with an error class a stage's condition names (`quota_exhausted`, `rate_limited`, `auth_failed`, `model_unavailable`, `upstream_unavailable`, `timeout`, `any`, …) moves down to it, the failed instance cooling down by class. Pools and chains nest, and a graph can use another graph as a member or a stage (`{"kind": "route", "route": "backup"}`): it is expanded when compiled, so one fallback serves many graphs and a commit to it reaches them all. Pick a graph like a provider (`lg cx -P route:coding`, `/p/route:coding/v1`), bind a harness to one (`lg route bind codex coding`), or let the default graph route by model.
- Rules change only when committed. Every edit, from the dashboard, `lg route` / `lg session` or an agent, goes into a changeset (a draft) that can be validated, simulated with imagined failures, diffed and undone; a commit applies it at each running session's next user turn (or next request), with a conflict check and rebase when others committed meanwhile. Revisions and the commit history are kept under `~/.liftgate/routing/`; `lg route compare` (`GET /api/routes/{id}/diff`) shows how a graph changed between two revisions, and any kept revision can be rolled back to. Drafts carry versions (`ETag`, `If-Match`, `expect_version`), so nobody commits a draft someone else just changed, and `GET /api/routing/events` streams every commit, draft and settings change.
- Review for agents' commits. With **Agents' commits wait for me** in the Routing settings (`lg route settings --agent-commits review`, `PUT /api/routing/settings`), an agent's commit waits as `submitted` (the API answers `202` with `awaiting_review`) until you commit or drop it, and the commit then names the agent that proposed it. Only the dashboard and the CLI can change the setting. It is off by default.
- A fragment library. Save pieces of graphs by name (**Save as fragment** in the editor, `lg route fragment save`, `PUT /api/fragments/{name}`) and paste them from the **Fragments** tab of the editor's **+** dialog, with `lg route fragment paste` or with a `paste` edit that names a `library` fragment.
- Sessions. Each session has an id (`ses_…`), and launchers, `lg cd` and `lg cxa` included, give each launch a scope (`/l/<harness>/<launch>`, `LIFTGATE_LAUNCH_ID`). A session can be moved to another instance or graph, or tuned with a graph of its own that lives as long as the session, and saved as a graph. When the graph a tuned copy came from changes, the copy can be made again on the new version (`lg session rebase`). Each session keeps a timeline of the changes to its routing. `lg session` lists, shows, rebinds, tunes, rebases, saves and ends sessions.
- Traces. Every request leaves a trace of its routing: the graph and why, each pool and chain decision, every attempt and move. `lg trace [--follow]`, the dashboard and `GET /api/traces` show them, and `GET /api/traces/stats` counts failures by class and instance.
- The routing API (`/api/routing`, `/api/routes`, `/api/changesets`, `/api/sessions`, `/api/traces`, `/api/instances`, `/api/harnesses`), an agent guide (`/api/guide`, `lg guide`), an OpenAPI document (`/api/openapi.json`), `/llms.txt`, and MCP (`POST /mcp`, `lg mcp`, and `--mcp` on `lg cx`, `lg cc`, `lg oc`, `lg omp`, `lg pi` and `lg dsh`), so agents can read and tune their own routing. MCP resources show the routing in effect (`liftgate://routes`, `liftgate://sessions/self/route`).
- `GET`/`PUT /api/settings/default-model` and `/api/settings/proxy` read and change the default model and the outbound proxy at once; an `agy` instance whose proxy changed starts a new process at its next request.
- The Routing dashboard edits graphs (stages, members, conditions, copy and paste, drag and drop, arrow keys, undo, simulation, graphs inside graphs, saved fragments), shows which instances serve each model and how they share it, and draws requests moving through a graph live. It edits harness bindings and sessions, shows traces with the path each request took, lists every open changeset to review, commit or drop, and tells you when someone else commits. Its overview holds the routing settings, the default model and the outbound proxy.

### Changed

- Requests without an explicit target are routed by the default graph, by model, instead of all going to the default provider. The default graph takes in the instances you set up: the default one, instances you added, ones with a stored key, and built-ins that passed a test (`lg provider test`, **Test**); a built-in that only finds a key in your environment, or a CLI nobody signed in to, stays out. `lg provider use <id>` sets the preferred instance, which takes models no instance serves. `/v1/models` lists the models of the graph a request would use.
- `lg route` works on route graphs; edits are staged until `lg route commit` (or `--commit`). `lg cooldown` replaces `lg route clear-cooldown`.
- A pool with `select: quota` picks by the gateway's quota cache (an instance's tightest meter), and a `quota_exhausted` cooldown lasts until the reset time the CLI reported.
- Failures of the stateful CLIs are classified by type, so route conditions catch them: Codex's `codexErrorInfo` (usage limit, sign-in, context window, bad request, server errors, connection), a sign-in that `grok` or `agy` asks for (`auth_failed`), and a missing `agy` binary (`connection`).
- Sessions pinned by an earlier version carry over: each pin in `session-affinity.json` becomes a session of its own on the default graph, bound to the provider it was pinned to.

## [0.3.20] - 2026-12-06

### Added

- The Providers dashboard is an instance flow. Its tabs are grouped by how instances sign in: **Sign in** (Antigravity, Codex, Grok), **Official API key** (OpenAI, Anthropic, Gemini at their own endpoints) and **Custom** (instances on a URL of your choosing, which used to sit under the vendor whose API they speak). Each tab draws the gateway, the kind and each of its instances, with dots moving along the wire of an instance while it answers a request, the default marked and a details panel for the selected instance. **Add instance** ends each list, and **Add provider** offers the same three groups; a custom URL starts from an empty endpoint.
- **Delete** on an instance in the Providers dashboard asks first, listing what goes (the instance, its stored key, its own sign-in directory) and what stays (instances on the same account, your own CLI sign-in). It deletes the instance's own `~/.liftgate/providers/<id>` once nothing of it runs any more, and keeps a directory another instance still signs in with, a symlink, or any directory that is not the instance's own. `POST /api/telemetry/providers/remove` takes `purge` for this and reports what happened to the directory as `state_dir`; `lg provider remove --purge` follows the same rules.
- Each instance's panel on the Providers page has **Models**, which opens a sheet with every model the gateway serves for that instance (`/p/<id>/v1/models`). **Test** on a model sends `hi` through the instance's own route and streams the answer under its row, with time to first token, elapsed time and **Stop**. The **Models** page shows the same list for any instance, picked from a menu grouped like the Providers tabs.
- The fleet idle auto-update card on the Session pool page is a control panel: a switch for each managed CLI (`lg`, `agy`, Codex, Claude Code, OpenCode, Oh My Pi, Pi, DeepSeek Harness), the check interval, **Run now** and **Reset to defaults**, saved to `settings.json` as `lg auto-update` saves them and applied without a restart. A switch a gateway start flag decides says so and stays put. `POST /api/telemetry/auto-update` saves the switches and interval, and `POST /api/telemetry/scheduler/run` queues any scheduler job at once, still idle-gated for auto-update.
- Probes are observable. **Probe** in the header now picks any instance, streams through its route and shows the answer as it arrives instead of waiting for a non-streaming reply. A probe keeps running when its dialog closes or you open another page, the instance menu marks instances with a test in flight, and **View in Overview** opens the probe's task, which the Overview marks as a probe.
- `lg provider fork <id> [<new-id>]` and **Fork** in the dashboard copy an instance under another ID that signs in to the same account (the same login directory, or the CLI's default state for a built-in instance, the same environment variable, or a copy of the stored key), for example to give one account a second default model. Provider telemetry lists the instances that share an account (`shares_sign_in_with`) and says whether the dashboard can open an instance's sign-in (`native_login`).
- Signing in from the dashboard follows the sign-in to its end. The terminal it opens runs `lg provider login <id> --session …`; the dialog shows each step (waiting, signing in, testing) and the result, and **Cancel sign-in** stops it, ending the CLI's sign-in in the terminal too. Codex and Grok instances sign in from the dashboard too (`codex login`, `grok login`), also for a fork that shares another instance's login directory. `lg provider login <id> --driver <driver>` signs in a new instance from the CLI.
- Grok Build 2 support: plan quota comes from `grok usage --json` (Grok Build 2 dropped the `_x.ai/billing` ACP method, so quota reads failed), and `lg provider login <id> --cli` runs `grok login` and switches the instance to that login. Grok instances need Grok Build 2 or later, whose `grok whoami` confirms a sign-in.

### Changed

- The Overview's task panel follows the task it shows: it opens from `#/overview/<task id>`, keeps updating while the turn runs and shows the latest part of its answer as it streams. Running tasks in the telemetry snapshot carry that part as `output_tail` (the last 2 KB), which ends with the turn; running-task cards show it too and open the panel.
- A new instance always signs in on its own. Adding a local CLI instance (Antigravity, Codex, Grok) leads to signing in with an account in its own directory, and an API instance (OpenAI, Anthropic, Gemini) asks for its own key instead of reading the built-in instance's environment variable. `lg provider add --from <id>` copies settings but no longer the source's key or variable, `lg provider add` with a new ID never adopts a removed instance's retained login (pass `--data-dir` to reuse one on purpose), and `lg provider logout` leaves an instance waiting for a key of its own instead of switching it to the built-in instance's variable.
- Every sign-in ends with a test, and an instance that fails it is disabled at once; a passing test enables it again. The default provider is never disabled; its failure is reported. The dashboard tests a new API instance, or one given a new key, the same way.
- **Test** and `lg provider test` check the sign-in: an agy instance must start a session (a cached model list proved nothing), and Codex and Grok instances must be signed in according to `codex login status` and `grok whoami`, not just installed.
- Antigravity instances sign in on their own. agy keeps its Google sign-in in the system keychain, which `--gemini-dir` does not move, so every agy instance used your own account and signing one in replaced it. Each instance's `agy` processes now run with its directory as `HOME`, with a keychain of its own on macOS (`Library/Keychains/liftgate-agy.keychain-db`) and with no reachable D-Bus session bus on Linux; your own `agy` keeps its home, data and sign-in. A sign-in starts only once a new, empty home shows signed out, is checked again afterwards, and counts once `agy usage` answers for the instance. On Windows, whose Credential Manager belongs to the whole account, an agy instance cannot sign in on its own: fork `agy` instead. agy now keeps an instance's data in `.gemini` inside its directory; files an instance kept there before stay where they are. `lg agy login` signs in only your own `agy`; an instance signs in with `lg provider login <id>`. Sign existing agy instances in again.

### Fixed

- Adding an instance from the dashboard no longer creates it before you sign in. It is created only once the official sign-in in the terminal succeeds; a cancelled or failed sign-in creates nothing and removes the login directory it began.
- Antigravity plan quota reads `agy usage --json` instead of `agy -p /usage`, which opened a browser sign-in whenever the account was signed out. Isolated agy instances report their own quota instead of `unsupported`.
- Grok instances are isolated with `GROK_HOME`, and with `XDG_CONFIG_HOME` for earlier Grok CLIs. Grok Build 2 ignores `XDG_CONFIG_HOME`, so every Grok instance used to share the default account. Sign existing Grok instances in again.

## [0.3.19] - 2026-12-05

### Added

- Scheduler dashboard (`#/scheduler`): quota warming, idle-session cleanup and auto-update share one timing wheel, with next deadlines, outcomes and the last 128 events. Wheel settings, group defaults and per-job overrides persist in `scheduler.json`; jobs can be paused, resumed and edited inline, except that session cleanup, which frees the idle sessions upgrades wait for, stays on and runs at least hourly. A 3D column view shows each level as a strip of slots with jobs standing on them, traces the slots a job has moved through and replays recorded moves.
- Scheduler failures say why. Quota reads keep the gateway's own error message, upgrade sweeps keep each failed target's note, and a crashed job says so. The dashboard shows the reason on the job row, in its panel and beside the wheel, and the activity log can show failures only.
- The gateway reads eligible CLI plan quotas at startup and then every five minutes plus a random 0–30 seconds, even with no dashboard open. Visible quota panels read the shared cache every 30 seconds without starting a CLI. Set `LIFTGATE_QUOTA_WARMUP=0` to disable background reads.
- The Providers dashboard lists every instance with its brand mark, endpoint, recent clients and live requests. A row opens a panel for sign-in, launch command and SDK URL, settings, quota and the default switch, also reachable at `#/providers/<id>`. **Add provider** opens a catalog of local CLIs, which can be added more than once, and API providers. A same-origin loopback dashboard can open the official Antigravity login terminal for standard profiles.
- The Routing dashboard draws clients, the gateway and every instance, wired the way recent requests went, and says which rule chose each request. Task telemetry reports that rule as `route` (`path`, `header`, `session_pin` or `default`).

### Changed

- Auto-update runs on the scheduler. It inherits the fleet interval (normally 30 minutes) plus 0–30 seconds, retries about a minute after finding the gateway busy, and still requires zero active sessions before every target. Events show each target's result and why a sweep was deferred.
- New dashboard instances start from driver defaults. Explicit CLI clones no longer inherit Antigravity state-directory flags.
- Liftgate has a new mark: a gate whose lintel lifts, drawn in the dashboard's own colours, with a dark variant. It replaces the old icons in the README, docs, diagrams, dashboard, favicon and packaged PNG/ICO files.

### Fixed

- Provider changes from the dashboard and `lg provider` start from the files on disk, so an edit saved by the other one meanwhile is kept. A `providers.json` or `credentials.json` that no longer parses is reported and never overwritten, a failed write leaves the running gateway unchanged, and the default provider can no longer be disabled through an edit.
- Automatic instance IDs and dashboard suggestions skip retained login directories, and a stale dashboard create can no longer overwrite an existing instance or its key.
- On-demand quota panels refresh after completed turns and quota resets, show the age of the last reading and offer a manual refresh. A link to a deleted instance no longer opens another provider's controls.
- Codex key-based profiles keep their authentication mode in the suggested login command.

## [0.3.18] - 2026-12-04

### Fixed

- Root capture options such as `--capture-full-context true` can precede a launcher while keeping native flags such as `cx -p` intact. Piping `lg completions` into a reader that closes early now exits cleanly.

### Changed

- The CLI grammar, native session aliases, executable discovery, proxy environment rules, metric formatting and download progress can be used independently of the gateway. Existing public module paths remain available.
- Codex App reopens its saved Liftgate home across launches. Use `--ephemeral` for a disposable window. Claude Desktop (`lg cd` or `lg ccd`) keeps conversations created on its first 3P launch.
- The dashboard lists launcher data directories and commands to reopen surviving Codex App profiles. Loopback dashboards also show recently indexed Codex conversation titles. Routing and context optimization now have separate sidebar entries.

## [0.3.17] - 2026-12-04

### Fixed

- Background gateways remain manageable when a terminal disconnects during startup. Concurrent `lg start` calls wait for the same instance, and `lg status` shows its PID while it initializes.

## [0.3.16] - 2026-12-04

### Fixed

- Keep Claude tool-result continuations on the same Antigravity session when Claude Code fills in the built-in Edit tool’s optional `replace_all: false` or replays commentary across a gateway-local tool call as one text block (#58).
- Ignore cumulative ACP usage samples far above the advertised context window, including while waiting for a client tool result. Valid context drops still trigger compaction handling.

## [0.3.15] - 2026-12-04

### Fixed

- Support the default `max_uses: 8` on Claude Code and Claude Desktop’s dedicated WebSearch requests. Ordinary requests, custom caps and fetches retain their provider-specific validation (#54).
- Unwrap Google Search `https://vertexaisearch.cloud.google.com/grounding-api-redirect/` tokens via allowlisted non-following `HEAD` `Location` probes in a dedicated `liftgate-grounding-redirect` crate so `WebSearch` -> `WebFetch` workflows in Claude Code and Claude Desktop receive direct destination URLs in both `web_search_tool_result` and `Sources:` without fetching target pages (#54).
- Gemini verifies required Claude searches against upstream search evidence and includes sources supplied only in grounding metadata. Interleaved reasoning, search events and idle commentary preserve the order of text and split links.
- Recover a transient TLS handshake or proxy tunnel failure once within the turn deadline when curl confirms the provider request has not been transmitted. Preserve OpenAI streamed error codes so rate limits and context overflow reach callers correctly. Forward short caller-supplied prompt cache keys independently of session routing.

## [0.3.14] - 2026-12-04

### Added

- Multi-instance provider management across CLI, server, and dashboard: add or clone multiple independent instances of the same driver (`lg provider add --from <id>`, automatic default IDs and display names, `--data-dir` overrides, `lg provider remove <id> --purge`), sign in per instance (`lg provider login <id> [--cli]` and `lg agy login -P <id>`), and manage grouped instances with an Add Instance action in the web dashboard.
- Extracted the per-instance `agy acp` backend coordinator (`AgyBackendPool`, `ManagedAgyBackend`, invalidation fencing, and state-directory helpers) into the `liftgate-agy-instances` workspace crate, re-exported at `liftgate_server::agy_instances`.

### Changed

- Custom stateful provider profiles (`agy-acp`, `codex-app-server`, `grok-acp`) now default to isolated state directories under `~/.liftgate/providers/<id>/` instead of sharing the built-in CLI login directory. Existing custom stateful profiles created without an explicit `--data-dir` now authenticate independently in their isolated directories (`lg provider login <id>` / `lg provider login <id> --cli`). Built-in provider profiles keep their default CLI directories unless a `data_dir` override is configured.

### Fixed

- Gemini 3 and 4 can resume imported tool histories and conversations after a gateway restart. Liftgate preserves available signatures per provider account, endpoint and model, supplies Gemini’s documented history placeholder for unsigned call batches, and keeps new user prompts separate from tool responses.
- Optimized Gemini requests send up to 16 KiB per tool result. The model can retrieve omitted lines or search the complete output with `read_context_spill` inside the same request. Passthrough keeps full results inline.
- Official OpenAI GPT-6.2 Responses requests keep reusable developer instructions in the cacheable prefix, honor caller cache keys, and report cache writes separately from cache reads and uncached input.
- `lg proxy status` displays the current configuration without writing settings or restarting the gateway. Truncated curl streams report transport failures, and a completed OpenAI response can finish before the connection closes.
- Removing a provider with `--purge` preserves state directories used by other profiles. The built-in Antigravity worker and Codex CLI login honor per-profile proxy overrides. Native tool loops report an explicit error if the upstream exhausts the local continuation limit.

## [0.3.13] - 2026-12-03

### Fixed

- Strip Claude Desktop 6.x's Agent SDK identity banner (`..., running within the Claude Agent SDK.`) across prompt distillation and auxiliary-task classification, compact built-in Claude Desktop Code-tab boilerplate sections (including multi-paragraph `Starting other sessions` and `Task list and wrap-up` essays), and preserve `<preview_tools>`, project memory directory paths, and unfamiliar directives verbatim.

## [0.3.12] - 2026-12-03

### Fixed

- When a warm or tool-resumed `agy acp` session stays silent for 60–90 seconds, Liftgate replays the conversation once on a fresh worker within the original deadline. Fresh workers that stay silent time out after 90–150 seconds. Output and upstream errors already queued at the deadline take precedence over replay.
- Cancelling a multi-step `agy acp` MCP turn clamps cumulative token usage to the active window so warm sessions are not falsely retired as compacted on the next turn, and the background worker bounds each cancel or close operation to 5 seconds.

### Changed

- Parallelize ThinLTO release codegen, trim dev/test dependency debuginfo to workspace line tables, run PR checks with `huacnlee/cargo`, `cargo-nextest` and `lld`/`rust-lld`, and move ARM64/cross release builds onto native ARM runners and zero-`apt-upgrade` toolchains.

## [0.3.11] - 2026-12-02

### Fixed

- V4A verification errors identify the failing hunk when its target path and old lines match unambiguously. Patch guidance now covers repeated code and omitted tool output.
- Codex Desktop and TUI clients using the `codex_desktop` and `codex_tui` originators regain their working indicator during slow tool calls.
- Code Mode repairs broken backticks and empty interpolations in `String.raw` heredocs while preserving raw backslashes, valid interpolations and adjacent expressions.

## [0.3.10] - 2026-12-02

### Changed

- Extracted shared Desktop model selection, HTTP/SSE transport, process supervision, ACP banner filtering, V4A patch handling and TypeScript tool declaration compaction into workspace crates. The existing public entry points remain available.

### Fixed

- `lg cd` writes a Claude Desktop 6.x gateway profile, groups model variants under one Effort selector, and pins picker slots across catalog refreshes. Existing encoded Desktop routes remain supported.
- Claude Desktop title requests use the configured title model. Turning thinking off selects the low model tier when available and preserves the caller's choice on native providers.

## [0.3.9] - 2026-12-02

### Changed

- The READMEs, usage, provider and remote gateway guides (English and Chinese) cover Pi (`lg pi`) and DeepSeek Harness (`lg dsh`): the "Works with" table, launcher notes, `lg doctor` coverage, `-P` examples, `lg remote` launchers, `lg config pi|dsh --global` key storage, and manual remote configs for `~/.pi/agent/` and a DSH Cordis patch.
- DeepSeek Harness (`lg dsh`) and Pi (`lg pi`) match the full prompt and Code Mode optimization stack of Codex, Claude Code, OpenCode, and Oh My Pi: DSH PTC prompts distill prose while losslessly compacting `ToolArgsMap` / `ToolOutputMap` TypeScript declarations, `<system-reminder>` `<available_skills>` catalogs compact on outbound delivery without mutating session hashes, per-step `Time sampled...` clock preambles are normalized for warm `SessionPool` reuse and dashboard previews, DSH session-title requests route to the configured title model, missing hosted `web_search` / `web_fetch` tools auto-inject when undeclared, `run_code` / `bash` backfill required `description` from `toolSummary` and heal fenced or `mcp_lg_`-prefixed TypeScript, and `tool-failures.jsonl` classifies DSH sandbox denials (`[sandbox: file access denied`), `ToolCallError`, and Pi/DSH `edit` mismatches.
- Pi `<skills>` extraction deduplicates nested `<available_skills>` blocks, factors shared parent skill directories (`r0 = ...`), and retains a compact `<docs>` root pointer.
- Extracted five single-responsibility workspace crates (`liftgate-prompt-compact`, `liftgate-tool-parser`, `liftgate-usage-ledger`, `liftgate-context-capture`, and `liftgate-tui`) with compatible re-exports so `liftgate` and `lg` compile the Ratatui TUI once and leaf subsystems pipeline in parallel.

### Fixed

- Google Gemini API (`google_gemini` `:streamGenerateContent`) multi-turn and thinking TTFT hangs: custom tool (`exec`, `apply_patch`) history calls preserve their declared `functionCall.args` schema property (`code` / `patch`) alongside `thoughtSignature` instead of rewriting to `input`, `generationConfig.thinkingConfig` always enables `includeThoughts: true` on Gemini 2.5/3/4 chat models and maps `ReasoningEffort` to `thinkingLevel` (`LOW` / `MEDIUM` / `HIGH`) or `thinkingBudget`, non-`agy` providers strip Antigravity effort/window suffixes (`-low` / `-medium` / `-high` / `-xhigh`, `[1m]`) while forwarding the suffix effort, and `curl` HTTPS SSE uses HTTP/2 ALPN with `Expect:` suppression and TCP keepalive.

## [0.3.8] - 2026-12-02

### Added

- Launch Pi with `lg pi` and DeepSeek Harness with `lg dsh`. The launchers pass the selected gateway route, credentials and model catalog to the child session. The bundled DSH profiles support the PTC `run_code` executor.
- Sync project or global configuration with `lg config pi` and `lg config dsh`. Project files reference keys in the launch environment. Global DSH uninstall restores the managed credential reference and preserves other current entries.
- Pi and DSH appear in the dashboard, `lg doctor` and the opt-in idle update fleet. Liftgate uses their tool signatures to identify the harness and preserve workspace and Plan Mode instructions.
- Failed tool calls are grouped by diagnostic category in the Tool Calls dashboard. The bounded, owner-only ledger survives restarts and is available through `GET /api/telemetry/tool-failures` and `POST /api/telemetry/tool-failures/clear`. The ledger stores metadata and category counts. Existing captures remain available for tool arguments and output.

### Fixed

- Codex Desktop cross-thread delegations, automation heartbeats and other host outputs without a `call_id` reach the model as user messages. Delegations continue to reuse warm sessions.
- V4A conversion avoids repeated anchors from unified diffs. Patch failure diagnostics summarize the caller's hunk and identify files affected by an atomic rollback.
- Code Mode keeps declared `toolSummary` fields on nested tools and removes the MCP-only field where possible. Repair escapes shell-only expansions such as `${var:-default}` while preserving JavaScript interpolations.

## [0.3.7] - 2026-12-01

### Added
- **macOS system proxy detection for `lg proxy system`**: when `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` are unset in the shell, `lg proxy system` on macOS now reads `scutil --proxy` (`HTTPSProxy`, `HTTPProxy`, or `SOCKSProxy` via `socks5h://`) so `agy acp` subprocesses pick up the active macOS network proxy without manual URL entry.
- **OpenAI `/v1/responses` `text.format` structured JSON schema forwarding**: requests carrying `text.format` (`json_schema` or `json_object`) now forward an explicit `<developer_instructions>` JSON schema contract on ACP and non-OpenAI backends, matching Anthropic `output_config.format`.
- **README demo GIFs**: `README.md` and `README.zh-CN.md` have a new "See it in action" (实际效果) section with recordings of real sessions: the `lg` command center, `lg cx` / `lg cc` / `lg oc` / `lg omp` each completing a task through the gateway, `lg top`, and the dashboard's Overview, Full context (three-stage trace and lg rewrites), Tool calls and Cache & Usage views. The dashboard clips come in English and Chinese. The files are in `assets/readme/demo/`.

### Changed
- Codex, Claude Code and Desktop, OpenCode, and Oh My Pi receive persona-neutral workspace rules. The maintainer’s five interleaved Carbon High runs averaged 1,797 hidden thought tokens with the new rules versus 2,461 on the previous baseline.
- Codex Desktop preserves UI directives and custom rules while shortening familiar boilerplate. Background title requests can use the configured title model. Claude Code compacts deferred tools, agent descriptions and skills. OpenCode and Oh My Pi retain skill locations when shortening catalogs.
- ACP skips redundant mode changes and pipelines cold-session setup. HTTP and loopback MCP use TCP_NODELAY. Spill reads default to 250 lines, allow 400 and keep the 9,000-byte slice budget.
- **README rewritten around three goals**: `README.md` and `README.zh-CN.md` are shorter and open with a new tagline and a "Why Liftgate" (为什么用 Liftgate) section: subscriptions (Antigravity, Codex, Grok Build) as a safe API, every model at its best in every harness, and full traces that keep the optimizations improving. The provider table lists the three subscription CLIs first, and the quick start keeps the everyday commands (the full reference stays in the usage guide). The READMEs no longer say the gateway runs web search and `web_fetch` itself; web tools have run on the provider since 0.3.2.

### Fixed
- Gateway-local MCP operations now stamp first-token latency. The final step of an MCP cascade estimates its share of cache reads while the usage ledger reconciles to the provider totals.
- Responses continuations honor the current JSON format, and the response echoes the requested format. Unrecognized Anthropic callers retain their system identity instructions.

## [0.3.6] - 2026-12-01

### Added
- **Media retention** (on by default): harnesses resend every screenshot of a conversation on each turn, so long sessions with images kept growing until the gateway answered `413 Payload Too Large` or the model's context overflowed. The gateway now forwards only the 10 most recent images of a conversation and replaces each older one with a one-line note. Only the outbound copy changes: messages, roles, tool calls and tool-result ids keep their order, and session prefix hashes and stored `previous_response_id` history use the full request, so warm sessions keep matching. It applies to every provider (`agy`, native HTTP APIs, `codex app-server`, `grok`). Turn it off with the new **Media retention** switch in the dashboard's context optimization panel, `lg provider opt --media-retention false`, or `passthrough`. The new `liftgate-media-retention` crate classifies media parts with an exhaustive match, so future media kinds (audio, documents) are covered once they are added. Saved policies keep their mode: a saved `passthrough` policy keeps retention off.

### Changed
- The default HTTP request body limit is now `64 MiB` (was `32 MiB`), and the ACP line limit `96 MiB` (was `48 MiB`). A daemon running the old defaults picks up the new ones on restart or upgrade; limits set explicitly with `--max-body-bytes` / `--max-line-bytes` are kept. Reverse proxies in front of a remote gateway should allow `64m` bodies.

## [0.3.5] - 2026-11-30

### Fixed
- **Codex never auto-compacted after an upstream context overflow**: when a provider rejected a prompt as too long (for example `Prompt is too long: 1000001 tokens > 1000000 tokens for the model context window.`), the gateway returned `context_length_exceeded` as it should, but Codex (0.172) treats that error as the end of the turn, and its next pre-turn check reads a zeroed token count, so every later turn overflowed again until the thread was abandoned. For Codex callers (`originator` `codex_*`, `codex-tui` or `Codex …`) the gateway now completes such a turn with `end_turn: false` and a usage that fills the model's context window. Codex then runs its own mid-turn auto-compaction and samples again, as Claude Code already does with `prompt is too long`. This covers overflows reported before the stream opens (native HTTP providers) and during it (`agy`, stateful providers), streaming and not. The real error is still returned for compaction requests (Codex drops its oldest history item and retries those), for the first request after a compaction (compacting again would not shrink it), for an identical resend of a request that already got this answer (Codex with auto-compaction disabled would otherwise retry forever), and for every other client.

## [0.3.4] - 2026-11-30

### Fixed
- **Plain answers labeled `commentary` on `/v1/responses`** (#41): a pause of 450 ms or more after a sentence used to close the open message as `phase: "commentary"` even when no tool call followed. `codex exec` then printed only the text after the pause, and Hermes, finding no `final_answer`, repeated the answer and started an empty follow-up turn. That idle close now applies only to interactive Codex UIs (the TUI, VS Code and the desktop app, detected through Codex's `originator` header, excluding sub-agents), which need it to bring back their "Working" indicator while a tool call is generated. `codex exec`, the SDKs, Hermes and every other client close `commentary` only before a real tool call, web search/fetch or reasoning step, so the rest of the turn's text is one `final_answer`.
- **Gemini grounded answers closed as `commentary`** (#41): with hosted `web_search`, Gemini reports its grounding searches and URL Context page reads as metadata after the answer text, which closed a streamed answer as `commentary`. The answer now stays the turn's `final_answer`, followed by its `web_search_call` items.
- **pi and dsh detected as OpenCode** (#37): any four of `read`/`write`/`edit`/`bash`/`glob`/`grep`, or a `subagent` tool, made the gateway treat the caller as OpenCode and replace pi's and dsh's own system prompts with OpenCode's. These lowercase tool sets now count as OpenCode only with OpenCode's camelCase `filePath`/`oldString` file schema or an OpenCode-only tool (`webfetch`, `todowrite`, string-command `shell`, `question`, …). `skill` and `subagent` no longer count on their own, and a `file_path`/`old_string` or pi `edits` file schema also rules out a Codex match, so pi, dsh and other unknown harnesses keep their prompts.

Thanks to @lacioris for the detailed reports and reproductions (#37, #41).

## [0.3.3] - 2026-11-30

### Added
- **Plan quota for every subscription provider** (#36): the **Usage** view has a 套餐额度 (Plan quota) tab of its own (`#/usage/quota`), separate from usage and cost, showing what is left of each plan window of `agy`, `codex app-server` and `grok`, when it resets, and the plan's credits. Each meter is one aligned line (window, bar, share left, reset); used-up meters turn red, a plan the provider blocks is marked 已受限, and providers without a plan quota (CLI not installed, API-key login) are left out. Providers are read independently, again in the background after turns on them (at most once a minute) and after a window resets; a failed refresh keeps the last answer, marked 刷新失败.
- **`GET /api/telemetry/quota[?provider=<id>][&refresh=1]`** reads quota only through each CLI's official interface and login (`agy -p /usage --output-format json`, `codex app-server` `account/read` + `account/rateLimits/read`, `grok agent stdio` `_x.ai/billing`), starting the CLI exactly as a turn would. Reads are bounded (30 s, 1 MiB stdout, process group killed on drop) and single-flight cached (60 s, transient failures 15 s, forced refreshes at most every 5 s per provider). A transient failure answers with the same login's last good snapshot next to the `error`; failures carry a stable `kind` and never CLI output. API-key logins answer `unsupported` without starting anything.
- `GET /api/telemetry/providers` reports an opaque `launch_revision` per provider, so the dashboard never shows one login's quota under another.
- New `liftgate-provider-quota` crate: zero-sized `QuotaSource` drivers behind a one-byte `QuotaDriver` enum, pure parsers and the cache. Quota wire types live in `liftgate_types::quota`.

Thanks to @Lacia1803 for the idea and the first implementation, reading Antigravity's `/usage` through its official CLI (#35).

### Fixed
- On Windows, a `codex` or `grok` installed with npm starts through its `.cmd` shim instead of the extensionless shell script npm puts next to it.

### Security
- The provider endpoints' same-origin guard, now shared by the quota endpoint, also covers browser requests without `Origin` (`Sec-Fetch-Site: cross-site` is rejected) and DNS rebinding (a keyless gateway refuses browser requests addressed to a DNS name). A keyless gateway accepts a browser `Origin` only when it is exactly `http://<host>:<port>`; put a gateway key on one served through a TLS proxy before writing to it from the dashboard. On a non-loopback keyless gateway, a quota request without `Origin` must be same-origin or send `X-Liftgate-Client`, and quota responses are `Cache-Control: no-store`.
- Dashboard files are served with `Content-Security-Policy: frame-ancestors 'self'` and `X-Frame-Options: SAMEORIGIN`, so another site cannot frame the dashboard.

## [0.3.2] - 2026-11-30

### Fixed
- Hosted-web policy rejections now appear in failed-request telemetry on the requested provider. Malformed request previews stay within their 8 MiB UTF-8 budget even when the input contains invalid bytes.
- The provider editor distinguishes automatic capability detection from an explicit override. Both native web tools and freeform tools can be reset to automatic.
- **Gemini rejected Codex tool declarations** (`400 Invalid value at 'tools[0].function_declarations[N].parameters…enum[0]' (TYPE_STRING), true` under `lg cx`): the Gemini schema sanitizer now keeps only string `enum`s, folds `null` members into `nullable`, turns a string `const` into a one-member enum, and drops boolean/numeric enums.
- **Gemini web search with function tools**: the codec used to drop `googleSearch` on every harness turn that declared function tools, so web search silently disappeared. Gemini 3 and 4 models now send native `googleSearch` next to `functionDeclarations` with `toolConfig.includeServerSideToolInvocations` ("tool context circulation"), and hosted `GOOGLE_SEARCH_*` tool calls are counted as native web searches. Older models (`gemini-2.*`, `gemma-*`) keep their function tools without the built-in search.
- Missing provider-hosted web tools are requested separately for supported harnesses; caller tools are not replaced.
- **Hosted web activity ids**: provider-hosted web search/fetch events get unique per-response call ids (`ws_<resp>_<n>` / `wf_<resp>_<n>`). Empty Grok queries no longer lock in de-duplication, and OpenAI `action.queries` is read when `action.query` is empty. The dashboard labels these calls as provider built-in tools.
- **Harness launchers correct a stale `PWD`**: when `lg` is started by a parent that changed directory without updating `PWD` (for example Python `subprocess.run(cwd=...)`), the child harness now gets `PWD` set to the real working directory. OpenCode reports `$PWD` to the model, so it used to work in the parent's directory.
- **Claude Code bridge rules named tools the session lacks**: Claude Code 2.1.3xx no longer declares `Grep`, `Glob` or `MultiEdit` (it searches through `Bash`), but the Bash-first rules still told the model to call `Read`/`Grep`/`Glob` in parallel and to edit with `MultiEdit`. The rules (native HTTP, Grok ACP and agy paths) now name only the declared tools and, without search tools, put searches inside the `Bash` command.
- **Failed turns that were never captured**: turns rejected before their driver started (unknown or disabled provider, invalid `/p/<spec>` route, unreadable provider state, unknown `previous_response_id`, missing endpoint or API key, unsupported stateful dialect) and turns whose MCP continuation channel closed now appear as failed requests and save their request with the error. Authenticated requests whose body is not valid JSON, has an unexpected shape or does not normalize (no input, unsupported image URL) are saved as received (up to 8 MiB, `raw_request` in the payload, `raw_request_bytes` in the index) and open on a 原始请求 tab with an 未解析 pill. Only requests that fail authentication or whose body cannot be read in full are not saved.
- **OpenCode 1.x Code Mode docs**: the docs said `lg oc` puts OpenCode 1.x built-in file and shell tools inside `execute`. OpenCode 1.x only offers `execute` for MCP tools (and drops it when no MCP server is configured), so its built-in tools stay direct calls and `--full-code-mode` has no effect there; the docs and `--full-code-mode` help now say so.

### Changed
- **Turns with tool errors are saved like failed turns**: a turn that completes while carrying errored or preflight-rejected tool calls is kept with those calls even while full-context capture is off (`tool_error_count` in the capture index), is evicted after clean captures, and shows a 工具出错 pill and note on the 完整上下文 page; the 失败 filter includes it.
- **Claude Code Mode `REPL` contract**: when Claude Code declares `REPL`, the bridge rules (native HTTP, Grok ACP and agy paths) make one `REPL` script the default for multi-step workspace work and keep direct `Read`/`Edit`/`Write`/`Bash` for single steps, images/PDFs/notebooks and checkpointed edits (`claude_repl` in the dashboard). Claude Code currently refuses Code Mode through any gateway, so `lg cc` sessions keep the Bash-first contract.
- **OpenCode and Oh My Pi turns default to their Code Mode orchestrators**: like Codex `exec`, the bridge rules for OpenCode full Code Mode `execute` and Oh My Pi `eval` (native HTTP, `codex app-server` and Grok ACP paths) now name the orchestrator as the default for multi-step workspace work and no longer advertise native parallel tool calls next to it. Claude Code (Bash-first) and catalog-only OpenCode `execute` keep the parallel-call hint.
- **Failed turns are saved by default**: a turn that fails (upstream error, timeout, corrupted tool-call stream, empty reply) now writes its request (messages, client tools, forwarded tools, injected blocks), the error, and the tool calls it emitted or answered to `context-captures/`, even while full-context capture is off. Failures share the capture quota and are evicted after successful captures. The 完整上下文 page adds a "保存失败的请求" switch (`capture_failed_turns` in `settings.json`, `capture_failures` on `POST /api/telemetry/context-capture`), a 失败 filter, an error note and a 工具调用 tab.
- **Provider-only web tools**: removed local URL fetching and DuckDuckGo search. A legacy `gateway_web_search` setting no longer enables gateway network access. Hosted search/fetch events reflect actual upstream activity; unsupported restrictions fail explicitly.
- **Public and harness context windows**: `/v1/models` reports each model's publicly documented window plus `harness_context_window` / `harness_auto_compact_token_limit`. Models with a 1M-class window default to a 500K harness window with auto-compact at 425K; `/v1/codex-models` sends the harness value as `context_window` and the public value as `max_context_window`. Harness launchers (`lg cx`, `lg cc`, `lg omp`, …) use the harness values.
- **Providers view decluttered**: the provider editor is split into 连接 / 模型与上下文 / 高级 tabs (validation jumps to the tab with the error), provider cards show only model, endpoint and credential, and optimization switches and the SDK snippet are collapsed by default.
- **Per-model context table**: the models tab edits both the model's own window / compact limit and the harness default for every catalog model. Empty cells show the built-in default (from the new `default_catalog` in `GET /api/telemetry/providers/{id}`), each row can be reset, and an override equal to the default is dropped.
- **Full-context "请求结构" tab**: each captured turn is split into system/developer prompts (diffable against lg's rewrite), lg-injected blocks (bridge rules, `<web_tools>`, tool aliases, ACP append, tools delta, shown as additions), tool definitions (client declaration vs. the definition lg sent upstream: rewritten, added, folded or forwarded unchanged, each diffable) and messages. Captures now store `forwarded_tools` and `injected_system`; older captures show only the client tool declarations.
- **Code Mode `exec` preferred on Codex harness turns**: when the caller exposes Code Mode `exec`, bridge rules no longer advertise native parallel tool calls (native HTTP, Grok ACP and `codex app-server` rules, and the agy MCP contract) and instead make `exec` the default for any step with two or more commands, reads or checks. Top-level `exec_command` stays available for single commands, PTY sessions (`write_stdin`) and long-running processes.
- **Context window table corrected from provider docs**: OpenAI gpt-6.x / gpt-5.5 / gpt-5.4 at 1,050,000 (gpt-4.1 at 1,047,576, gpt-4o at 128K, o-series at 200K, others at 400K); Claude 4.6+ and Mythos at 1M with 128K output, older Claude at 200K; grok-4.5 at 500K, grok-4.20 at 1M; Gemini carbon/argon output at 32,768. Anthropic model discovery reads `max_input_tokens`.

## [0.3.1] - 2026-11-29

Follow-up from live testing every harness (Codex CLI, Claude Code, Oh My Pi) against real
OpenAI, an Anthropic-compatible gateway (Opus 5.5), `codex app-server` and `grok`.

### Added
- **Manage providers from the dashboard**: add, edit, enable/disable, delete (custom) or reset (built-in) providers, store or clear API keys (write-only, never shown), pick models from the endpoint's live catalog, set proxy, optimization and endpoint capabilities, and "Save & test" — backed by new `GET /api/telemetry/providers/{id}`, `GET /api/telemetry/provider-templates`, and `POST /api/telemetry/providers/{upsert,remove,enabled}`. Provider-changing requests from a browser must be same-origin (loopback or IP host without a gateway key), so a malicious page cannot re-point an endpoint at itself while keeping a stored key.
- **Routes** card in the Providers view: the implicit `default` route shown as a route with members, the groundwork for weighted, quota-aware multi-provider routes (#38).
- **Live model catalogs for HTTP providers**: the gateway discovers each endpoint's models (at startup, after edits, and on every test), so harness model pickers list what the endpoint really serves; OpenAI audio/image/embedding models are filtered out and stale curated ids are dropped.
- **Gateway-hosted web search fallback**: when a harness asks for hosted web search and the provider has none (custom endpoints), the gateway offers a `gateway_web_search` tool answered in 0-RTT from the public web, with standard web-search events and telemetry.
- Per-card usage (calls and cost) in the Providers view.

### Fixed
- **Sessions on HTTP providers no longer look new on every request**: each native conversation gets a stable session id (client session ids, the `previous_response_id` chain, or a first-message anchor) with real turn numbers and reuse flags, instead of one `native:<provider>:<model>` bucket marked cold every turn.
- **Anthropic cache hits were recorded as 0%**: usage is now taken from `message_delta` when present (Anthropic-compatible gateways report provisional prompt counts in `message_start` and the authoritative cache split at the end), fixing hit rates, costs and the usage returned to clients.
- **`codex app-server` refused or mis-routed caller tools**: names it reserves (`mcp__*`) or shadows with built-ins (`apply_patch`, `update_plan`, …) are exposed under reversible `lg_*` aliases, and its own read-only sandbox, environment and skills context is no longer injected (models refused edits the caller's tools would perform).
- **Usage of stateful providers was attributed to the wrong turn**: Grok's per-model-call `response_completed` usage is read from `_x.ai/session_notification`, Codex usage is diffed against cumulative totals (its rate-limit refreshes repeat the previous call's numbers), and whole-prompt totals are only a fallback.
- The built-in `grok-acp` profile uses the `grok` CLI's own login instead of requiring `XAI_API_KEY` (saved profiles with the old default migrate automatically; an exported key still reaches the child).

## [0.3.0] - 2026-11-29

Liftgate grows from "Antigravity behind standard APIs" into a gateway that runs
any harness on any provider (`#33`, `#34`). See the new
[providers guide](docs/providers.md).

### Added
- **Multiple upstream providers**: besides Google Antigravity (`agy acp`), turns can run on the OpenAI Platform (`/v1/responses`), Anthropic Platform (`/v1/messages`), Google Gemini API (`streamGenerateContent`), local `codex app-server` and `grok agent stdio` agents, and any OpenAI-, Anthropic- or Gemini-compatible endpoint (`lg provider add my-vllm --driver openai --endpoint …`). Ingress and upstream protocols are independent, with an isomorphic fast path when they match.
- **Provider routing**: an explicit route (`lg cx -P openai`, a `/p/<id>[@mode]` base URL, or the `x-liftgate-provider` header) wins, then the provider the caller's session started on (session pins survive restarts for 7 days, so changing the default never moves a running session), then the default provider. `@passthrough` / `@optimized` and `x-liftgate-optimization` override the optimization preset per session.
- **`lg provider`** (`pv`, `providers`): `list`, `show`, `add`, `login` (hidden-prompt API key entry that stores to an owner-only `0600` vault and tests the key), `logout`, `use`, `enable`, `disable`, `test [--all]`, `models`, `opt`, and `remove`, all with `--json` and recovery hints. Against a remote gateway (`lg remote`), listing and testing read through the gateway, `use` and `opt` apply remotely, and profile or key edits are refused with a pointer to the gateway host.
- **Launcher flags** `-P/--provider <id>[@mode]` and `--opt <mode>` on `lg cx`, `lg cxa`, `lg cc`, `lg cd`, `lg oc` and `lg omp`, scoped to that one session; the harness's model picker shows that provider's catalog.
- **Optimization modes**: `optimized` (prompt distillation, tool virtualization, Code Mode healing, billing-noise stripping, provider-aware spill) or `passthrough` (forward the harness context verbatim and only observe), plus any custom combination, globally (`lg provider opt`, dashboard, `O` in `lg top`), per provider, or per session.
- **Native provider runtime**: OpenAI / Anthropic / Gemini streaming codecs with gateway-local 0-RTT continuation steps (tool search, `web_fetch`) on one client stream; `previous_response_id` history restored from `continuations.json`; Gemini thought signatures, Anthropic signed thinking and custom-tool output types preserved across tool continuations; Anthropic `cache_control` breakpoints aligned automatically; warm pooled `codex app-server` / `grok` sessions with client tools, images and parked tool calls.
- **Dashboard**: a **Providers** view (routing rules, the default provider with undo, readiness-aware provider cards with connectivity tests and copyable launch commands / SDK base URLs, a full optimization policy editor, and a warning when the default provider cannot serve requests); a provider · mode chip in the top bar; per-provider usage and cost; provider filters and badges across requests, sessions, tool calls and contexts; and a three-stage "raw harness input → gateway optimization → upstream wire" summary on every full-context capture.
- **`lg top`**: default provider and optimization mode in the header, a provider column and per-provider cost, `p` to cycle the default among ready providers, and `O` to toggle `optimized` / `passthrough`.
- Pricing families for the new providers' models, kept separate where official prices differ (e.g. `gemini-2.5-flash-lite`, `o4-mini`).

### Changed
- Provider state moved into a new `liftgate-provider-registry` crate (`providers.json`, the credential vault, routing, session pins and continuation stores) with typed errors and atomic owner-only writes; the gateway wraps it with its stateful session pool and live probes.
- Provider telemetry now carries a `status` (`ready`, `missing_credentials`, `disabled`), and drivers / wire protocols serialize as their canonical slugs (`openai_responses`; the old `open_ai_responses` spelling is still read).
- `POST /api/telemetry/providers/test` returns `502` with a stable `kind` (`missing_credentials`, `authentication_failed`, `unreachable`, `binary_not_found`, …) on failure.
- The active provider cannot be disabled, and a disabled provider cannot become the default.

### Fixed
- Launchers no longer swallow the harness's own `-p` (Codex `--profile`, Claude Code / Oh My Pi `--print`, OpenCode `--prompt`): providers use uppercase `-P`.
- `--opt` without `--provider` no longer reads the local `providers.json` to guess the active provider (wrong for remote gateways); it routes as `/p/@<mode>`.
- A `providers.json` or `credentials.json` that fails to parse is reported instead of being silently replaced with defaults on the next change.
- `lg provider opt` sends the policy in the shape the gateway accepts instead of relying on a reload fallback.

### Security
- `codex app-server` and `grok` children run in the isolated empty session directory used for `agy`, never in the gateway's working directory.
- API keys are only read from environment variables or the `0600` vault, reach `curl` through `stdin` rather than `argv`, and are never returned by the API; upstream chunks, SSE frames and buffered probe responses are size-bounded, and streams that end without a terminal event fail instead of producing truncated answers or half-formed tool calls.

## [0.2.24] - 2026-11-28

### Added
- **Overview full-context & cross-view quick jumps**:
  - Added per-row shortcut buttons in the Overview "Recent requests" table to jump directly to a turn's recorded tool calls (`#/tools/<task_id>`) and captured full context (`#/context/<task_id>`) whenever those records exist.
  - Added a "Quick jump" action bar inside the request detail sheet (`TaskSheet`) linking directly to Full Context, Tool Calls, and Low-Cache Report, and wired `#/context/<task_id>` deep-link opening (with missing-record fallback notices) in `ContextView`.
- **Rich visual rendering for images, inline documents, and web search/fetch calls**:
  - Retained bounded, safe raster-only (`png`/`jpeg`/`gif`/`webp`) base64 previews under dedicated per-image and per-payload budgets across context captures (`2 MiB`/image, `8 MiB`/turn), low-cache captures (`256 KiB`/image, `1 MiB`/turn), and tool-call outputs (`384 KiB`/image) via `data` on `CapturedAcpPromptBlock::Image`, `CapturedFullPart::Image`, and `ToolOutputBlock::Image`.
  - Rendered zoomable image thumbnails with a fullscreen lightbox modal and direct download link across `MessageTimeline`, `PayloadViews`, and `ToolExchange` (falling back cleanly to aspect-ratio frames when pixels are absent or over budget).
  - Added structured/raw view switching (`TextPartView`) for inline XML-tagged document blocks (`<environment_context>`, `<system-reminder>`, `<file>`, etc.) in context text parts, and dedicated visual cards (`WebInputCard` / `WebOutputView`) for web search and web fetch tool calls showing queries, clickable source grids, fetched `<gateway_web_fetch_result>` pages, and raw toggles.

### Fixed
- **Section, file, and nested-call jump buttons in code & terminal outputs**:
  - Fixed `revealRow` in `CodeBlock` measuring `.lg-code-row` (`display: contents`, which always reports `offsetTop === 0` and an empty bounding box) by anchoring scroll calculations to its first laid-out grid cell via `getBoundingClientRect()`, with smooth scrolling inside clipped scrollers and `scrollIntoView` fallback when unclipped.
  - Updated terminal output section chips (`分段` / `Sections`), `PatchBlock` file list buttons, and orchestrator `inScript` nested tool chips to auto-expand collapsed blocks beyond 160 lines, re-scroll reliably on repeated clicks, and cycle through multi-occurrence nested tool call sites.

## [0.2.23] - 2026-11-28

### Added
- **Idle self-update for `lg` (`liftgate`), harness fleet auto-updates, and dedicated Auto-Update Manager TUI**:
  - Added periodic idle self-upgrade support for `lg` & `liftgate` (`lg_auto_update = true` by default in `~/.liftgate/settings.json`, overridable via `--lg-auto-update` / `--no-lg-auto-update` / `LG_AUTO_UPDATE`), verifying GitHub Releases `SHA256SUMS` + `--version` smoke checks and seamlessly respawning the managed background daemon onto the newly installed binary via `__daemon-respawn`.
  - Extended periodic idle auto-update management to all supported coding harnesses (`codex`, `claude`, `opencode`, and `omp` under `harness_auto_update`, all `false` by default) with supervised process-group / Win32 Job Object execution, bounded non-interactive I/O, and Homebrew / npm package-manager fallbacks.
  - Strictly gated both periodic update checks and binary installations on zero active sessions (`evaluate_idle_gate`): background checks pause whenever HTTP turns, ACP prompt streams, active/suspended `SessionPool` leases, open CLI harness wrappers (`lg cx`, `lg cc`, `lg oc`, `lg omp`), or desktop GUI sessions (`lg cxa`, `lg cd`) are active, or while session quiet cooldown is in effect.
  - Added a dedicated interactive **Auto-Update Manager TUI** (`lg auto-update` / `lg au`, Cockpit `[v]`, and `lg top` `[u]`), full non-interactive CLI subcommands (`status`, `on`/`enable`, `off`/`disable`, `interval`, `reset`, `run`), persistent `~/.liftgate/auto-update-state.json` history, and live SSE/Web dashboard fleet status (`auto_update` on `GatewayTelemetrySnapshot`).
  - Extracted the auto-update subsystem into two dedicated workspace crates — `liftgate-auto-update` (zero-session-gated scheduler, `auto-update-state.json` ledger, cached binary probes & supervised harness runners with zero HTTP/server/TUI dependencies) and `liftgate-auto-update-tui` (standalone Ratatui UI compiled once in parallel with `liftgate-server` and `liftgate-core`) — and codified the crate-first over `mod` rule in `docs/2026-11-09-RUST.md` and `AGENTS.md`.

### Fixed
- **Code Mode `mcp_lg_exec` general template-literal backtick healing & bare-V8 `btoa`/`atob` polyfill (`liftgate-codemode-js`)**:
  - Extracted `normalize_code_mode_exec_js` into a zero-dependency `liftgate-codemode-js` crate and extended it beyond V4A patches to repair unescaped inner backticks inside general JS template literals (such as Python heredocs or Rust/Markdown comments containing `` `lg` `` spans that previously failed in V8 with `SyntaxError: Unexpected identifier 'lg'`), while leaving all lexically valid JS programs untouched (`Cow::Borrowed`).
  - Lazily injects a pure-ECMAScript `globalThis.btoa` / `globalThis.atob` polyfill (preserving any first-line `// @exec:` pragma) whenever `btoa` or `atob` is referenced as an identifier in Codex's bare V8 isolate (eliminating `ReferenceError: btoa is not defined`), and added bare-V8 `ReferenceError:` recovery hints in `turn_runner`.

## [0.2.22] - 2026-11-28

### Added
- **Codex `update_plan` checklist & live milestone commentary**:
  - Enabled `tools.update_plan.enabled = true` by default across `lg cx` (`-c` ephemeral flag without mutating `~/.codex/config.toml`), isolated `lg cxa`, and `lg config` (`[tools.update_plan]`, cleanly removed on `lg config` uninstall while preserving explicit `enabled = false` or inline `[tools]` overrides).
  - Extended `McpOrchestratorContract::CodexExec` with `has_update_plan` detection (`update_plan` tool or `code_mode_only` `exec` declaration) so `<api_gateway_bridge_rules>` steers multi-step work into 0-RTT `await tools.update_plan({ explanation, plan })` inside `mcp_lg_exec` (or top-level `mcp_lg_update_plan` on non-`exec` turns, never in `Plan Mode`).
  - Updated `CODEX_DISTILLED_PROMPT`, compacted Default `<collaboration_mode>`, and `CodexExec` bridge rules to pair tool work and phase transitions with concise 1-sentence `commentary` updates (collapsing in Codex TUI once `final_answer` completes), added explicit `default_reasoning_summary = "auto"` on `/v1/codex-models` entries, and tightened `COMMENTARY_IDLE_FLUSH_DELAY` from `800ms` to `450ms`.

## [0.2.21] - 2026-11-28

### Added
- **What lg changed in each captured context**: full-context captures now record every place the gateway rewrote the harness context before forwarding it (`prompt_distilled`, `prompt_dropped`, `tool_result_sanitized`, `tool_result_spilled`, plus an `Unknown` catch-all for forward/rollback compatibility), retaining the harness's original text alongside what went upstream (`rewrites` on `FullContextPayload`, `rewrite_count` on `ContextCaptureRecord`, and effective warm/resumed `distill_harness` propagation). A new "lg rewrites" tab and inline timeline part comparisons show each change as a line diff or side by side with size deltas and cross-links.
- **Before/after diff for spilled tool outputs**: per-call tool telemetry (`ToolCallDetail`) now retains `forwarded_output` and `forwarded_output_bytes` whenever the gateway spills or annotates a client tool result, adding an `Original / Spill diff / Forwarded` switcher (and a "Spilled only" stream filter) to the Tool Calls inspector so operators can inspect exact head/tail boundaries and omitted ranges before and after each spill.
- **Full-context filters**: saved contexts filter by harness, session, and model, plus "rewritten by lg" and "hit rate below threshold" toggles and a search over ids, models, and prompt previews, each option showing its match count. Inside a capture, the timeline filters by role, part kind, and tool (including tool-result continuations whose calls sit in the resident prefix), shows only failed tool results or rewritten messages, and searches part text, tool names, and call ids.

### Fixed
- **Codex `exec` script reliability (`JSON.parse`, template-literal backticks, and nested `apply_patch`)**:
  - Clarified in `CodexExec` `<api_gateway_bridge_rules>` and `mcp_lg_exec`'s input schema that `tools.exec_command(...).output` merges `stdout` + `stderr` and prepends truncation headers past `max_output_tokens` (requiring `2>/dev/null` and single-document JSON before `JSON.parse`), and steered 1-4 file edits to top-level `mcp_lg_apply_patch` rather than `tools.apply_patch` inside `exec` (reserving `Promise.allSettled` for 5+ file patches after reading exact target lines).
  - Added 0-RTT `normalize_code_mode_exec_js` normalization on `mcp_lg_exec` to strip accidental outer markdown code fences and auto-escape unescaped literal backticks inside broken single V4A patch template literals (`` `*** Begin Patch\n...\n*** End Patch` ``) while preserving `${...}` interpolations, regex literals, tagged templates, and valid multi-template patch concatenations, eliminating `SyntaxError: missing ) after argument list` failures.
  - Added targeted recovery hints when `exec` fails with `JSON.parse` `SyntaxError`, JS template-literal `SyntaxError`, or uncaught `apply_patch verification failed:` rejections.

## [0.2.20] - 2026-11-28

### Fixed
- **Codex CLI & Codex App TTFT, live `Working` status indicator, and system-prompt compaction**:
  - `lg cx` and isolated `lg cxa` now disable ChatGPT cloud connectors and remote plugin sync (`features.apps = false`, `features.remote_plugin = false`, `features.recommended_plugins = false`) unless explicitly overridden via `-c`, eliminating ~2.0s of pre-request `chatgpt.com` blocking HTTP round-trips and ~670 KB of unused ChatGPT connector tool schemas per request.
  - Fixed Codex TUI's `Working` status indicator disappearing during tool-call argument generation and multi-step turns: OpenAI `/v1/responses` `message` items now carry explicit `phase` metadata (`"commentary"` vs `"final_answer"`), finalize mid-turn commentary immediately across ACP `tool_call` / `tool_call_update`, 0-RTT MCP calls, subsequent reasoning sub-steps, and an 800ms sentence-boundary idle flush while upstream models buffer large tool JSON payloads, and preserve warm `SessionPool` prefix hashes across multi-message assistant turns.
  - Updated `CODEX_DISTILLED_PROMPT` and `CodexExec` `<api_gateway_bridge_rules>` to invoke tools directly without routine pre-tool preamble chatter so Codex's live reasoning shimmer stays continuously active.
  - Hardened `transform_tag_blocks`, `extract_all_tag_inners`, and fenced-code skipping in `harness_prompt` to ignore backtick-quoted tag literals (such as `` `<collaboration_mode>...</collaboration_mode>` ``) without swallowing outer `<INSTRUCTIONS>` tags when `AGENTS.md` contains an unclosed code fence, and filtered non-executable ChatGPT cloud/bundled plugin skill roots out of compacted `<skills_instructions>`.

## [0.2.19] - 2026-11-28

### Added
- **Hosted `find_in_page` and native ACP `fetch` tool mapping**:
  - `mcp_lg_gateway_web_fetch` and XML `__gateway_web_fetch` accept an optional `pattern` filter to scan the full untruncated webpage before bounding to the 48 KB excerpt budget (while still persisting the full lossless webpage to `spills/` when oversized), emitting OpenAI Responses `web_search_call` items with `action.type = "find_in_page"` (`url` + `pattern`) alongside `open_page` and `search`.
  - Native ACP `fetch`-kind tool notifications (`kind: "fetch"` / `web_fetch` / `fetch_url` / `read_url_content` / `open_page`) now map into Liftgate's hosted `WebFetchStart` / `WebFetchComplete` pipeline across OpenAI `/v1/responses`, Anthropic `/v1/messages`, and live telemetry (`native_web_fetches`), including terminal `failed` / `cancelled` error outcomes (`status: "failed"` / `web_fetch_tool_error`).
  - Warm MCP sessions started without `web_search` / `web_fetch` automatically upgrade with lossless history preservation when a later turn enables hosted web fetching.
- **Harness on every request**: each recent and in-flight request records the harness it came from (`harness_profile` on `TaskSnapshot`: Codex, Claude Code, OpenCode, Oh My Pi, or generic), and the overview's recent-requests table, the running-request cards, and the request detail sheet show it.
- **Recent-request filters**: the overview's recent requests filter by harness, session, model, and protocol, plus "problems only" (failed, cancelled, or with failed / rejected tool calls) and "hit rate below threshold" toggles. Every option shows how many requests it would match, clicking a row's harness or session filters to it (click again to clear), and one button clears all filters.
- **Recent-request search and scope summary**: a search box matches task / session ids, models, and prompt, output, or error previews; while filters are active a strip summarizes the matching requests (count and sessions, problems, token-weighted hit rate, TTFT p50 / p90, total cost), the cache-trend chart plots only the matching requests, and the filter survives switching views and reloads within the tab.

### Fixed
- **ACP `session/update` `RawValue` deserialization**: replaced `#[serde(tag = "sessionUpdate")]` internal-tag buffering on `SessionUpdatePayload` with a two-step `RawValue` slice deserializer so `tool_call`, `tool_call_update`, and `error` notifications carrying non-null `args`, `rawInput`, or `error` payloads decode losslessly instead of failing `serde`'s `Content` buffer and dropping native `search_web` (`web_search_call` / `server_tool_use`) events.
- **Hosted web tool streaming & telemetry**: OpenAI `/v1/responses` SSE now emits the complete 5-frame lifecycle (`added` -> `in_progress` -> `searching` -> `completed` -> `done`) and closes incomplete or failed searches/fetches with `status: "failed"`; Anthropic `/v1/messages` gates `web_fetch` server blocks symmetrically via `emit_web_fetch` and pairs incomplete fetches with `web_fetch_tool_error`; gateway-local MCP tools (`gateway_web_fetch`, `read_context_spill`, `search_client_tools`) no longer flip `TaskPhase` to `calling_client_tool`.

## [0.2.18] - 2026-11-28

### Added
- **Per-request pricing and per-model usage**:
  - Every completed request is priced in USD from its model's API price, and its uncached input, cached input, cache write, and output tokens (thinking included in output) are added to a per-model usage ledger persisted in `usage-ledger.json` across restarts.
  - The ledger keeps exact all-time totals plus quarter-hour history (up to 50,000 buckets, about 520 days of one model in constant use), so usage can be totalled for any day or range in the viewer's own time zone: every UTC offset in use is a whole number of quarter hours, so local midnights always fall on a bucket boundary.
  - Defaults ship for every catalog family at the providers' published standard API prices, checked 2026-11-27: Gemini 4 Neon / Carbon / Argon / Hydrogen and Gemini 3.8 Flash (Gemini API), Claude Opus 5.5 and Sonnet 5.5 (Claude API), and GPT-OSS 120B (Vertex AI). Announced price changes (Gemini 4 Carbon and Argon on 2026-12-01, Gemini 3.8 Flash on 2027-01-01) take effect at their date without re-pricing earlier usage.
  - Any model's price can be overridden from the dashboard; custom prices persist in `model-pricing.json` and re-price all recorded usage. Models without a default show as unpriced until given one.
  - New `GET /api/telemetry/usage[?from=&to=]`, `GET /api/telemetry/usage/series?bounds=`, `POST /api/telemetry/usage/reset`, `GET /api/telemetry/pricing`, and `POST /api/telemetry/pricing`; the snapshot gains `usage` totals and every recent request a `cost_usd`.
- **Usage & cost view (`#/usage`)**: total cost, calls, tokens, the share of input served from cache with an estimate of what caching saved, the token mix, a per-model breakdown with totals and cost share, and the price list with scheduled changes and an editor. The overview shows today's cost next to the running total, the recent-requests table a cost column, and the models view each model's price.
- **Usage by day**: the usage view switches between today, yesterday, the last 7 or 30 days, any single day, and everything recorded, with every figure, the token mix, and the per-model table following the choice. A daily chart of the last 30 days (14 on phones) plots cost, tokens, calls, or cache hits per local day; hovering shows a day's figures, clicking selects it, and the arrows page back through history. Periods are linkable (`#/usage/today`, `#/usage/7d`, `#/usage/2026-11-25`).
- **Bilingual dashboard**: every view is available in Chinese and English, following the system language until switched from the top bar.

### Changed
- **Latency and failure cues in the dashboard**: recent requests show TTFT, and TTFT, request duration, and tool-call duration carry a traffic-light dot (green fast, blue normal, amber slow, red very slow) whose tooltip names the band. Requests and tool calls that failed, were rejected, or are still waiting get coloured stripes and pills, the overview's request rows show failed or rejected tool calls per request, and the tool-call navigation badge turns into a red failure count when calls fail.

## [0.2.17] - 2026-11-28

### Changed
- **Tool-signature-driven harness system prompt distillation**:
  - Added strict tool-fingerprint harness identification (`detect_harness_by_tools` in `liftgate-types::harness_prompt`) that identifies OpenAI Codex, Claude Code, OpenCode, and Oh My Pi (`omp`) exclusively from distinctive harness-owned tool definitions, JSON schemas, or multi-tool companion tuples — never from version-volatile system prompt prose or ambiguous single generic tool names (`shell`, `execute`, `Bash`, `Agent`) — while leaving generic SDK callers, zero-tool chats, auxiliary sub-requests (including Auto Mode safety classifiers with tools attached), and `/compact` summarization turns untouched.
  - Replaced multi-kilobyte raw built-in CLI system prompts (`15–45 KB`) on `/v1/responses` and `/v1/messages` (as well as `/v1/messages/count_tokens` and `/v1/codex-models` `base_instructions`) with compact ACP-aligned harness contracts (`< 600B`) that eliminate conflicting persona/tool tutorials while deterministically preserving workspace environment metadata (`<env>`, `<environment_context>`, `gitStatus:`), live runtime context signals (`<current_time_reminder>`, `<timestamp>`, `<budget:token_budget>`, `<context_window>`, `<rollout_budget>`), project/user rules (`AGENTS.md`, `CLAUDE.md`, `<project-context>`, `Instructions from:`, `--append-system-prompt`, specialized subagent roles), `<permissions instructions>`, Plan Mode contracts, and compact `SKILL.md` path indexes across stateful, stateless, `tool_choice: none`, mode-switch, and `/compact` turns.

## [0.2.16] - 2026-11-28

### Added
- **Per-call tool I/O telemetry (#21)**:
  - Every tool call the gateway sees is recorded in a bounded in-memory ring buffer (`2,000` calls, `128 KiB` per stored field, ids / tool names / model ids capped at `256` bytes, `64 MiB` total, oldest evicted first): suspended MCP round-trips and XML calls, `mcp_lg_ns__*` hub and `mcp_lg_call_client_tool` dispatcher unwrapping (wire vs. forwarded arguments), gateway-local 0-RTT `search_client_tools` / `read_context_spill` replies, preflight and disabled-tool rejections, and `gateway_web_fetch`.
  - Each record carries harness profile, orchestration mode, session, turn and step, route, status, duration, input/output bytes with token estimates, CodeMode orchestrator flag and script language, V4A auto-repair (reported by the virtualizer, so hub and dispatcher envelopes never look like repairs), terminal-control sanitization, spill, and image blocks with probed PNG / GIF / JPEG / WebP dimensions. Results are matched by call id whether they come back through the parked MCP reply or in the next request; CodeMode results that report `Script failed` count as script exceptions even when the harness leaves `is_error` unset.
  - New `GET /api/telemetry/tool-calls[?since=<revision>]` (incremental polling) and `GET /api/telemetry/tool-calls/{call_id}`; the snapshot gains `tool_call_telemetry`, whose per-process `store_id` lets clients detect a restarted gateway.
- **Session tool catalog (#21)**: `GET /api/telemetry/sessions/{id}/tool-catalog` explains how a pooled MCP session's client tools were virtualized — the tier of every tool (orchestrator, direct, folded into the orchestrator, hub action, slack backfill, search-index only), client vs. wire description and schema, wire tools with folded actions, the `<api_gateway_bridge_rules>` and orchestrator contract sent at `session/new`, and the context composition of the latest turn.
- **Opt-in full-context capture (#21)**: `--capture-full-context` (`AGY_CAPTURE_FULL_CONTEXT`, `capture_full_context` in `settings.json`, live toggle in the dashboard; off by default) writes each turn's message history (resident prefix vs. delta), reasoning, `session/prompt` blocks and output to `~/.liftgate/context-captures/`, bounded by `--max-context-captures` (`200`) and `--max-context-capture-mib` (`512`). Turns that suspend on an MCP tool call are captured even before upstream usage arrives, and reasoning or output beyond the `1 MiB` per-field cap is flagged as truncated. Payloads are written off the async workers with at most two writes pending; turns that complete while the disk is behind are skipped and counted (`skipped_records`) instead of being queued in memory, and clearing or switching capture off discards writes still in flight. New `GET /api/telemetry/context-captures[/{task_id}]`, `POST /api/telemetry/context-capture` and `POST /api/telemetry/context-captures/clear`; the snapshot gains `context_capture`.

### Changed
- **Redesigned web dashboard (`web/`)**:
  - Rewrote the single-file dashboard into a hash-routed console (`#/overview`, `#/tools`, `#/catalog`, `#/context`, `#/cache`, `#/sessions`, `#/models`, `#/diagnostics`) with light / dark themes that follow the system until toggled, a collapsible sidebar that becomes a drawer on phones, and tables that drop secondary columns on small screens.
  - `#/tools` shows a per-harness scoreboard, an I/O skyline (one column per call, output above and input below on one scale), a keyboard-navigable (`J` / `K`) call stream grouped by turn, and an inspector that draws each call's route and renders its payload by kind: highlighted CodeMode scripts with jump-to nested `tools.*` calls, V4A / unified patches as diffs with a file index, and harness result envelopes (`Script completed`, exit codes) as status pills over a terminal view.
  - `#/catalog` and `#/context` visualize the session tool catalog and full-context captures; gateways without these endpoints get an explanatory placeholder.
  - `vite dev` accepts `?demo` to run every view against a synthetic backend (excluded from production builds). Removed unused shadcn-era dependencies.

## [0.2.15] - 2026-11-27

### Added
- **Elastic I/O Orchestration Contracts (`CodexExec` & `ClaudeBashFirst`) & Calibrated `agy acp 1.5.18` Budgets**:
  - Added `McpOrchestratorContract::CodexExec` (`CodexToolProfile`) and `McpOrchestratorContract::ClaudeBashFirst` (`ClaudeCodeToolProfile` when `REPL` is absent) alongside `OpenCodeExecute` and `OmpPolyglotEval`, replacing obsolete "emit parallel `mcp_lg_*` calls" and "single-file `apply_patch` only" bridge prompts with calibrated sequential-aware compound I/O rules (`<= 8 KB` filtered `exec` / `execute` / `eval` / `Bash` reads, `store(key, raw)` / `load(key)`, `1–4` file atomic `mcp_lg_apply_patch` coalescing, `5+` isolated `tools.apply_patch` inside `exec`, and permission-gated bulk file streaming).
  - Calibrated `VirtualizerBudget` (`MAX_NATIVE_MCP_TOOLS = 40`, `max_eager_wire_bytes = 34 KiB`, `direct_passthrough_max_tools = 36`, `direct_passthrough_max_non_orchestrator_bytes = 28 KiB` / `30 KiB` for `omp`, `max_direct_core_tools = 16..18`) and raised `MAX_SYSTEM_APPEND_BYTES` to `48,000` (`compact_caller_system` threshold `24,000`) against `agy acp 1.5.18`'s empirical `~55–58 KiB` serialized `tools/list` Eager byte ceiling (`lazy: 0` silent drop, with the legacy `50`-tool count cap lifted) and verified `160.3 KB` lossless `systemPrompt.append` capacity, enabling `1:1` Direct Eager Passthrough for 21–36 tool sessions with zero `ns__*` hub wrapping.
- **Elastic I/O & Per-Session MCP Virtualization Telemetry Across API, Web Dashboard, CLI & TUI**:
  - Extended `/api/telemetry/snapshot` (`GatewayTelemetrySnapshot.elastic_io`, `SessionSummary.mcp`, `TaskSnapshot.{zero_rtt_mcp_ops,spilled_tool_results}`) and `SpillStore` to track `1:1` passthrough vs `ns__*` hub-virtualized sessions, compound orchestrator share, multi-file `apply_patch` coalescing, `< 9.6 KB` inline tool-result fit rate, lossless spill file counts/bytes, and `0-RTT` gateway-local searches, spill reads, and preflight self-heals.
  - Updated the embedded React observability dashboard (`web/`), `lg status`, and `lg top` with a real-time Elastic I/O & `agy acp 1.5.18` telemetry card, per-task `0-RTT` / `Spill` badges, and per-session harness profile, orchestrator mode, `1:1` passthrough vs `Hub×N`, and `Eager / Wire` budget utilization columns.

## [0.2.14] - 2026-11-27

### Added
- **Remote Endpoint Mode (`lg remote`, `--remote <endpoint>`, `AGY_REMOTE`)**:
  - Added `lg remote [<host:port>|local|status]` (alias `lg endpoint`, `--api-key`, `--clear-key`, `--no-verify`, `--json`) persisting `target_mode`, `remote_endpoint`, and `remote_api_key` in `~/.liftgate/settings.json` (honoring ambient `AGY_GATEWAY_API_KEY` / `LIFTGATE_API_KEY` during verification without leaking env secrets to disk), plus one-off `--remote <endpoint>` overrides across `lg cx`, `lg cxa`, `lg cc`, `lg cd`, `lg oc`, `lg omp`, `lg config`, `lg status`, `lg models`, `lg ui`, `lg doctor`, `lg logs --acp`, and `lg top` without spawning a local daemon or requiring a local `agy` binary.
  - Upgraded `GatewayClient` onto `GatewayEndpoint` supporting IPv4, bracketed IPv6 (`[fd00::1]:8787`), port shorthands, and DNS/Tailscale hostnames (`devbox.lan:8787`), and automatically merged the active gateway endpoint host into `NO_PROXY` / `no_proxy` across all CLI and desktop GUI harness launchers (`merge_endpoint_no_proxy`).
- **Zero-RTT `mcp_lg_read_context_spill` gateway tool & lossless `< 9.6 KB` MCP output spilling**:
  - Mounted `mcp_lg_read_context_spill` (`path`, `start_line`, `byte_offset`, `max_lines`, `query`) on `LoopbackMcpServer` when `SpillStore` is active and capped inline MCP `tools/call` text replies at `9,600` bytes (strictly below `agy acp`'s internal `~10 KiB` middle-truncation cliff) so oversized file reads and command outputs (including `> 16 MiB` logs and overlong single-line minified `.json` payloads) are persisted 100% losslessly in `~/.liftgate/spills/` and inspectable in `0-RTT` across both local sandboxes and `lg remote` clients.

### Fixed
- **Zero truncation of real `ToolCall` / assistant `output` payloads & `apply_patch` reliability**:
  - Exempted `CanonicalRole::Assistant` text and `CanonicalPart::ToolCall` arguments from Stage-4 active prompt waterfill truncation (`prompt_plan.rs`), raised recent-tail archival `max_tool_call_bytes` to `24 KiB` on cold history replays, steered `mcp_lg_apply_patch` to single-file surgical calls (parallelizing multi-file edits), and appended recovery hints on `apply_patch verification failed:` outputs.
- **Oh My Pi (`lg omp`) tool-calling accuracy, warm schema sync & multi-step MCP warm-session preservation**:
  - Rendered compact nested TypeScript parameter types and string union `enum` literals inside `<eval_session_tools>` (`planner.rs`), auto-backfilled required `"i": string` intent parameters from `"toolSummary"` before stripping `"toolSummary"`, enforced `0-RTT` non-nullable required-field preflight on direct bridged function tools (preserving OpenAI-strict nullable optional fields and refreshing direct-tool schema metadata on warm mid-session updates), exposed `codeModeTs` in `mcp_lg_search_client_tools` for `omp` `eval` sessions, and reconciled final multi-step MCP `wire_usage` / `committed_context_used` to single-window context occupancy so cumulative sub-call token sums no longer trigger false-positive ACP compaction session retirements.

## [0.2.13] - 2026-11-27

### Fixed
- **OpenCode (`lg oc` & `lg config opencode`) full Code Mode (`execute`) enabled by default**:
  - Enabled `experimental.full_codemode: true` by default in `merged_opencode_config_into` (`lg config opencode` and `lg oc`, with reversible ledger restoration on `lg config opencode --uninstall`) and automatically injected `OPENCODE_FLAGS=full_codemode` on OpenCode v2 (`OPENCODE_EXPERIMENTAL_CODE_MODE=true` on OpenCode v1.x) unless `--no-code-mode`, `--mcp-code-mode`, or an explicit caller `-full_codemode` / `experimental.full_codemode: false` opt-out is set, fixing OpenCode v2 release builds leaving `read`, `shell`, `edit`, `write`, `glob`, and `grep` outside `execute` by default.
  - Added `McpOrchestratorContract::OpenCodeExecute` on `OpenCodeToolProfile` (`liftgate-types` & `liftgate-tool-virtualizer`) so `<api_gateway_bridge_rules>` steers multi-step file reads, searches, edits, and shell commands into `mcp_lg_execute` (`{"code": "<plain JavaScript>", ...}` calling unprefixed `tools.<path>({ ... })`, `Bun.file`/`Bun.write`/`Bun.Glob`, and `search(...)` rather than `mcp_lg_call_client_tool` / `mcp_lg_search_client_tools`), while preserving full `36 KiB` inline MCP catalog descriptions on OpenCode v1 `execute` tools.
  - Classified OpenCode's hidden `summary` agent (`PROMPT_SUMMARY`) and multi-turn conversation title regeneration prompts as auxiliary tasks so background summaries and re-titling run on ephemeral fast-lane sessions without evicting warm primary coding sessions.

## [0.2.12] - 2026-11-27

### Fixed
- **Oh My Pi (`lg omp`) Code Mode (`eval`) tool elision & `inlineToolDescriptors: "off"`**:
  - Folded subordinate built-in tools (`read`, `bash`, `grep`, `glob`, `find`, `lsp`, `todo`, `web_search`, etc.) into `mcp_lg_eval` (`ToolPlacement::FoldedIntoOrchestrator`) when `omp` Code Mode is active while keeping direct mutation and interactive tools (`edit`, `apply_patch`, `ast_edit`, `write`, `task`, `ask`, `wait`) mounted top-level, appending dehydrated `<eval_session_tools>` `tool.<name>(args)` signatures onto `mcp_lg_eval` (plus fallback Code Mode docs when wire descriptions are empty) and preserving 1:1 direct passthrough under `lg omp --no-code-mode`.
  - Configured `inlineToolDescriptors: "off"` in `lg omp` session overlays and `lg config omp` (`~/.omp/agent/config.yml` and `.omp/config.yml`, with ledger-backed `--uninstall` restoration) so `omp` preserves tool and parameter descriptions on Gemini models instead of stripping them to empty strings under `inlineToolDescriptors: "auto"`, and aligned `<api_gateway_bridge_rules>` to steer workspace reads, searches, and shell commands into `mcp_lg_eval` (`await tool.read(...)` for `[FILENAME#TAG]` hashline anchors before `mcp_lg_edit`).
  - Classified `omp` startup skill routing-hint compression, commit message generation, and background memory extraction prompts as auxiliary tasks so cold-start skill indexing runs on ephemeral fast-lane sessions without polluting primary `SessionPool` cache telemetry.

## [0.2.11] - 2026-11-26

### Changed
- **Native multimodal image passthrough by default & `300k`-token opt-in vision offload**:
  - Disabled ephemeral vision sub-session offload by default (`vision_offload = false`) so incoming `Image` blocks in user turns and loopback MCP tool results (`view_image`, `Read`, `read`) pass natively to `agy acp` while preserving `97.7%–99.6%` upstream prompt cache hit rates without two-stage sub-session latency or lossy text re-encoding.
  - Raised `LONG_CONTEXT_VISION_OFFLOAD_THRESHOLD_TOKENS` from `150,000` to `300,000` tokens when explicitly opted in (`--vision-offload true`, `AGY_VISION_OFFLOAD=true`, `vision_offload` in `~/.liftgate/settings.json`, `POST /api/telemetry/vision-offload`, Web UI, or `v` in `lg top`), and routed opt-in vision sub-sessions to the lowest available reasoning effort tier of the active model family (`ReasoningEffort::Low`) to eliminate extended thinking overhead during visual inspection.

## [0.2.10] - 2026-11-25

### Added
- **First-class Oh My Pi (`omp`) support (`lg omp`, `lg config omp`, `OmpToolProfile`)**:
  - Added `lg omp` (alias `lg oh-my-pi`) zero-side-effect launcher injecting an ephemeral TypeScript `pi.registerProvider("agy", ...)` extension (`openai-responses` over `/v1/responses`, `preferWebsockets: false`, calibrated `500k` Gemini / `200k` Claude context windows, `64k` output tokens, `effort` thinking levels) and `PI_CONFIG_FILES` YAML overlay (`modelRoles`, `--full-code-mode` via `mcp.evalNamespaces: true`, `--no-code-mode` via `PI_PY=0 PI_JS=0`, `--no-bypass` via `tools.approvalMode: always-ask`) without touching `~/.omp/agent/` or `.omp/`, plus `[y] Launch Oh My Pi (omp)` in the interactive `lg` cockpit and `omp` detection in `lg doctor`.
  - Extended `lg config` (`all` and `omp` / `oh-my-pi`) to non-destructively merge and ledger-restore `~/.omp/agent/{models.yml,config.yml}` (`OMP_PROFILE` / `PI_PROFILE`, `PI_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, and `$XDG_CONFIG_HOME/omp` aware, preserving 2-space and 4-space YAML mappings, comments, inline flow maps, and flow `extensions` lists) and project-local `.omp/{config.yml,liftgate-agy-provider.ts}`, restoring any displaced `providers.agy` block and prior `modelRoles` on `--uninstall`.
  - Added zero-cost `OmpToolProfile` (`DetectedHarness::Omp`, `VirtualizerBudget::OMP_AGY_ACP`) preserving standard 16-tool `omp` sessions in 1:1 Direct Eager passthrough alongside polyglot `eval` (`py` + `js` persistent kernels with `<prelude>` / `<browser>` / `<computer>` / `<dsm>` docs and unprefixed `tool.<name>(args)` bridge rules) and `wait`, leaving `hashline` `edit` (`[path#TAG]` + `PUT` in both JSON `{ input }` and custom Lark grammar) untouched while V4A-healing `apply_patch` (`input`) and folding `mcp__<server>_<tool>`, `memory`, `session_state`, and `irc_*` into `mcp_lg_ns__*` hubs, plus auxiliary fast-lane routing for forked `<title-request>`, `tan-name`, `job-widget`, `job-caption`, and `omp` compaction summaries.

### Changed
- **Standalone `liftgate-harness` crate & modularized workspace internals**:
  - Extracted a zero-async, zero-HTTP `liftgate-harness` workspace crate consolidating shared cross-platform CLI/Windows-shim executable discovery, reversible installation ledgers, structure-preserving JSONC/TOML/YAML editors, and per-harness adapters (`claude`, `codex`, `opencode`, `omp`), while splitting `liftgate-core` (`cli/`, `config_sync/`, `harness/`), `liftgate-tool-virtualizer`, and `liftgate-types` (`session_key/`) into focused submodules for parallel compilation.

### Fixed
- Restore an existing OpenCode `provider.agy` on uninstall after config sync, unless it was edited or removed afterward.

## [0.2.9] - 2026-11-23

### Added
- **First-class OpenCode support (`lg opencode` / `lg oc`, `lg config opencode`, `OpenCodeToolProfile`)**:
  - Added `lg opencode` (short alias `lg oc`) zero-side-effect launcher injecting calibrated `OPENCODE_CONFIG_CONTENT` (`provider.agy` over `/v1/messages`, `500k` context / `64k` output limits, `small_model` fast routing, `--full-code-mode` via `OPENCODE_FLAGS=full_codemode`, `--no-code-mode`, and automatic OpenCode v2 `--standalone` private-server isolation without touching `./opencode.json` or `~/.config/opencode/opencode.json`), plus `[o] Launch OpenCode` in the interactive `lg` cockpit and OpenCode CLI detection in `lg doctor`.
  - Extended `lg config` (`all` and `opencode` / `oc`) to non-destructively merge and `--uninstall` Liftgate's `agy` provider across `./opencode.json` and `~/.config/opencode/opencode.json` (`OPENCODE_CONFIG_DIR` / `XDG_CONFIG_HOME` aware) using a schema subset verified clean across both OpenCode v1.x and OpenCode v2.x (`ConfigNormalize`).
  - Added zero-cost `OpenCodeToolProfile` (`DetectedHarness::OpenCode`) in `liftgate-tool-virtualizer` (Tier-0 `@opencode/codemode` `execute` orchestrator, Tier-1 `shell`/`bash`/`read`/`edit`/`write`/`patch`/`grep`/`glob`/`subagent`/`lsp`, Tier-2 `ns__session`/`ns__opencode`/`ns__automation`/`ns__machine`/`ns__todo`/`ns__<mcp_server>` hubs, and slack-slot backfill for `question`/`skill`/`websearch`/`webfetch`), 0-RTT Lark V4A preflight self-healing + duplicate-file coalescing on OpenCode `patch` (`{ patchText }`), and ephemeral fast-lane / warm compaction routing for OpenCode `PROMPT_TITLE`, `PROMPT_SUMMARY`, and session compaction turns.

## [0.2.8] - 2026-11-23

### Added
- **Zero-cost `liftgate-tool-virtualizer` crate & per-harness `HarnessToolProfile` ZST adapters (`CodexToolProfile`, `ClaudeCodeToolProfile`, `GenericToolProfile`)**:
  - Extracted the 3-tier MCP tool virtualization planner, 0-RTT lexical search index, and preflight validator into a standalone zero-I/O crate (`crates/liftgate-tool-virtualizer`), parameterized via compile-time monomorphized `HarnessToolProfile` unit structs and closed-enum static dispatch (`DetectedHarness`).
  - Tailored `CodexToolProfile` (Code Mode `exec`+`wait`, PTY `exec_command`/`write_stdin`, `update_plan`, `mcp__codex_apps__*` stripping, unified top-level & dotted `multi_agent_v1`/`user_input`/`goals`/`mcp_resources` hubs) and `ClaudeCodeToolProfile` (`REPL`+`Bash`/`Read`/`Edit`/`Write`/`Grep`/`Glob`/`Agent`/`LSP` Tier-0/1 direct slots, inline-`enum` hubs for PascalCase `tasks`/`workflow`/`teams`/`schedule`/`mcp_resources` families, `mcp__plugin_<x>_<x>__*` deduplication, and **Slack-Slot Backfill** promoting `AskUserQuestion`/`Skill`/`SlashCommand` into spare Eager slots).
  - Promoted freeform `apply_patch` (`Custom`) to a native Tier-1 Eager MCP tool (`mcp_lg_apply_patch`) with XML fallback coexistence, automatic V4A patch normalization (markdown fence/JSON/CRLF stripping, blank context/add line Lark repair, unified git diff conversion, and duplicate `*** Update File: <path>` hunk coalescing), and 0-RTT line-accurate structural preflight self-healing.
  - **100% Pure Native MCP Mode & Prefix-Cache Determinism**: Eliminated `<agy_tool_call>` XML simulation, `<client_tools>` schema dumps, `IncrementalToolParser` text interception, and random process nonces from all MCP sessions (retaining XML tool simulation exclusively when `--no-mcp-tool-bridge` is explicitly set). Bridged all freeform `Custom` tools (`exec`/`js_repl` -> `{code}`, `apply_patch` -> 1:1 `{patch}`, arbitrary custom grammars -> `{input}`), server-side `mcp_lg_gateway_web_fetch` (`{url}`), and dynamic mid-session tool hot-loading (`0`-tool -> `N`-tool warm turns) natively over MCP without ever restarting `session/prompt` or invalidating upstream KV prefix caches.

### Changed
- **Adaptive MCP tool virtualization (`<= 24` Eager-safe slots), namespace action hubs & 0-RTT gateway-local `search_client_tools` (`docs/mcp-tool-virtualization.md`)**:
  - Adapted loopback MCP tool partitioning (`partition_tools_for_mcp`) to `agy acp`'s 50-tool Eager ceiling (which otherwise evicts the largest tools by `schema_bytes` such as `exec`, `exec_command`, and `spawn_agent` when large connector packs are attached): sessions with `<= 20` tools and `<= 22 KiB` non-orchestrator wire schemas stay 1:1 passthrough, while larger catalogs keep core coding tools (`exec`, `wait`, `REPL`, `exec_command`, `write_stdin`, `Bash`, `Read`, `Edit`, `Write`, `Glob`, `Grep`, `view_image`, etc.) 1:1 direct and collapse connector families into compact `mcp_lg_ns__<namespace>` hubs (`~550 B` each) plus `mcp_lg_call_client_tool`.
  - Added zero-round-trip gateway-local `mcp_lg_search_client_tools` and required-parameter preflight self-healing inside `run_mcp_session_driver`'s `'substep_loop`, resolving lexical/namespace/exact-name schema + Code Mode TypeScript lookups and missing-parameter diagnostics in-memory (`< 0.1 ms`) without ending or polluting client HTTP/SSE turns.
  - Synced mid-session tool mutations into `McpSessionHandle`'s `RwLock` routing table across all stateful (`previous_response_id`), stateless (`prefix_hash` / `/compact`), and `mcp-cont` warm turns (`build_mcp_virtualized_tools_delta_xml_with_spill`), eliminating multi-kilobyte `<client_tools_update>` JSON schema spills.

### Fixed
- **Code Mode child TypeScript footer misclassification (`split_code_mode_ts_declaration`)**:
  - Excluded trailing `exec tool declaration:\n```ts\ndeclare const tools: ...` footers appended by Codex `features.code_mode_host=true` from `is_code_mode_orchestrator_tool` so ordinary nested tools no longer masquerade as `tier = 0` orchestrators or duplicate TypeScript signatures on wire MCP descriptions while keeping extracted signatures queryable via `search_client_tools`.

## [0.2.7] - 2026-11-23

### Added
- **Configurable Hybrid Loopback MCP Tool Bridge + XML Coexistence for high-cache multi-step client tool loops (enabled by default)**:
  - Added `--mcp-tool-bridge <true|false>` / `--no-mcp-tool-bridge` (`AGY_MCP_TOOL_BRIDGE`, persisted as `mcp_tool_bridge: true` in `~/.liftgate/settings.json` and tracked in `DaemonState`), with zero-restart live toggling via `POST /api/telemetry/mcp-tool-bridge`, `b` in `lg top`, and the StaticFlow Web Dashboard (`mcp_tool_bridge_enabled` across `lg st`, `ServeReadyInfo`, and `GatewayTelemetrySnapshot`).
  - Added an authenticated loopback-only (`127.0.0.1:0`) HTTP MCP server (`LoopbackMcpServer` with constant-time 256-bit per-session token verification) paired with a `SessionPool` `Suspended` continuation state machine (`previous_response_id` and stateless `prefix_hash` / `dialogue_hash` lookup, prefix-agnostic `call_` / `toolu_` correlation across OpenAI `/v1/responses` and Anthropic `/v1/messages`, zero-LLM sequential sibling tool-call popping, zero-drift cumulative `PromptTurnResult.usage` reconciliation, and non-destructive `session/cancel` unwind on user `Esc` interrupts, model switches, or `/compact`).
  - Routed Code Mode orchestrators (`exec` with lossless raw-JS unwrapping, `wait`, `REPL`) and up to 64 prioritized JSON `Function` tools over native MCP while coexisting seamlessly in the same session with `<agy_tool_call_{nonce}>` XML fallback for freeform `Custom` tools (such as raw multi-line `apply_patch` diffs), tools past the 64-tool eager cap, and mid-cascade `ToolSearch` `<client_tools_update>` deltas; surfaced `SessionSlotState::Suspended`, `suspended_mcp_sessions`, `mcp_continuations`, and `LowCacheRoutingStrategy::McpSuspendedContinuation` across CLI, TUI, and Web telemetry.

## [0.2.6] - 2026-11-22

### Added
- **Prompt cache hit rate observability, root-cause diagnostics & full low-cache payload inspector (`~/.liftgate/cache-telemetry.json` & `~/.liftgate/low-cache-payloads/`)**:
  - Computes per-turn, per-session, warm-continuation, and cumulative overall prompt cache hit rates (`cachedReadTokens / (inputTokens + cachedReadTokens + cachedWriteTokens)` in integer basis points) across `GatewayTelemetrySnapshot`, `GET /api/telemetry/low-cache-hits`, `GET /api/telemetry/low-cache-hits/{task_id}`, `lg st`, `lg top`, and the Web Dashboard, isolating one-shot background auxiliary requests (`SessionTitleOrTopic`, `AutoModeClassifier`, `AwayRecapOrSuggestion`) into separate `auxiliary_turns` / `auxiliary_prompt_tokens` counters so they never skew primary session hit rates.
  - Atomically persists turns below threshold (`50%` by default, configurable via `--low-cache-threshold-pct` / `AGY_LOW_CACHE_THRESHOLD_PCT` or live `POST /api/telemetry/cache-config`) into a bounded ring buffer (`1,000` records by default via `--max-low-cache-records` / `AGY_MAX_LOW_CACHE_RECORDS`, `0..=50,000`), paired with default-enabled full request payload capture (`--low-cache-capture-payload` / `--no-low-cache-capture-payload` / `AGY_LOW_CACHE_CAPTURE_PAYLOAD`) recording exact routing hashes, session idle age, content byte breakdowns, outbound ACP prompt blocks, tail-prioritized message sequences, and client tool schemas, plus fine-grained `LowCacheDiagnosticCause` classification (`warm_upstream_implicit_miss`, `warm_idle_ttl_expired`, `warm_model_switched`, `warm_large_delta_dilution`, `mid_conversation_cold_rebuild`, `first_turn_cold_start`).
- **Vision modality metadata on `/v1/models` cards**:
  - Advertises `chat.modalities` (`input: ["text", "image"]`, `output: ["text"]`) on `GET /v1/models` and `GET /v1/models/{id}` cards so downstream OpenAI-compatible routers detect multimodal support automatically.

### Changed
- **StaticFlow Warm Editorial Web Dashboard redesign**:
  - Redesigned the embedded React observability workbench (`web/`) to match the StaticFlow (`ackingliu.top`) Warm Parchment & Obsidian design system (zero external font requests, coalesced idle SSE updates, 1px hairline surfaces, collapsible sidebar + mobile drawer, interactive SVG cache trend chart, 4-tab full low-cache request inspector modal, and circular `ViewTransition` theme switch).

### Fixed
- **Warm ACP session preservation across `150k+` deep-thinking streams, steering interrupts & post-tool reasoning sub-steps**:
  - Added 15-second SSE `: keep-alive` heartbeat frames on streaming responses to prevent idle client/socket timeouts during long-context (`150k+` token) deep-thinking pauses.
  - Upgraded mid-stream client cancellations/steering interrupts and post-XML-tool internal ACP reasoning (`AgentThoughtChunk`) short-circuits from destructive `abort_session_nonblocking` teardown to non-destructive `session/cancel` (`cancel_prompt_for_reuse`), paired with `cancelled_turn_lookup`, `alt_post_turn_hash`, and `watch`-backed pending check-in coordination in `SessionPool` so follow-up turns reuse the live warm session instead of cold-rebuilding.
  - Normalized volatile `<current_date>` tags in `strip_unstable_harness_noise` so conversations crossing midnight retain deterministic `SessionPool` prefix hashes.
- **Resilient multi-format `apply_patch` tool parsing & bridge guidance**:
  - Extended `IncrementalToolParser` (streaming and buffered paths) to natively accept unescaped raw multi-line `*** Begin Patch ... *** End Patch` blocks, `apply_patch\n*** Begin Patch` labels, `{"name":"apply_patch"}\n*** Begin Patch` hybrid headers, and nested JSON object wrappers (`patch` / `input` / `diff` / `content`), automatically stripping inner Markdown code fences and normalizing `\r\n` line endings while guiding models in `<api_gateway_bridge_rules>` to emit unescaped multi-line patches directly.

## [0.2.5] - 2026-11-21

### Added
- **Configurable ephemeral vision sub-session offload for `>=150k`-token warm coding sessions (enabled by default)**:
  - When `vision_offload` is enabled (`true` by default, configurable via `--vision-offload <true|false>` / `--no-vision-offload`, `AGY_VISION_OFFLOAD`, `vision_offload` in `~/.liftgate/settings.json`, or live zero-restart toggle via `POST /api/telemetry/vision-offload`, Web Dashboard, and `v` in `lg top`), warm `SessionPool` sessions with `>= 150,000` context tokens inspect incoming `Image` blocks inside a zero-history ephemeral ACP sub-session on the requested model and forward a structured plain-text `<ephemeral_vision_inspection>` report to the primary coding session while keeping `SessionPool` prefix hashes 100% intact across subsequent turns.
- **KV-cache warmth classification, per-turn TTFT telemetry, and stale idle worker reaping**:
  - Added `PromptCacheWarmth` (`active`, `hot` `<60s`, `warm` `1–5m`, `cold` `>=5m`), per-session `last_context_tokens`, per-turn `ttft_ms`, and `vision_offloaded_images` across `/api/telemetry/snapshot`, SSE telemetry events, `lg st`, `lg top`, and the embedded Web dashboard, plus a periodic 45-minute idle `agy acp` worker reaper (`DEFAULT_MAX_IDLE_SESSION_AGE_MS`).
- **Terminal control scrubbing & root-cause diagnostic extraction on tool outputs**:
  - Scrubs ANSI escape sequences (`CSI`, `OSC`, `DCS`), backspace overstrikes, and bare `\r` progress-bar overwrites (preserving `\r\n` / `\r\r\n` ConPTY line endings) when forwarding `ToolResult` payloads to `agy acp`, while keeping 100% raw original content in `~/.liftgate/spills/` and leaving `SessionPool` hashes untouched.
  - Rescues buried compiler, test, and runtime failure diagnostics (`error[E...]`, `Caused by:`, `panicked at`, `FAILED`, etc., filtering structured info-log noise) from omitted middle sections when oversized tool outputs are head+tail truncated.
- **Host-installed Antigravity plugin isolation, parallel read-only batching & schema-aware argument coercion**:
  - Injects `GIT_TERMINAL_PROMPT=0`, `GIT_PAGER=cat`, `AGY_FAST_AUTO_UPDATE=off`, and `NO_UPDATE_NOTIFIER=1` into supervised `agy` subprocesses, prohibits internal host/plugin MCP tools (`call_mcp_tool`, `mcp_*`) in `<api_gateway_bridge_rules>`, guides parallel read-only XML batching in single turns, normalizes `null` function arguments to `{}`, and unwraps JSON-stringified `array` / `object` fields when declared in the client tool's JSON Schema.

### Removed
- **Removed experimental GPUI desktop client (`crates/liftgate-desktop`) and desktop installer workflows**:
  - Removed `liftgate-desktop` (`gpui-kit`), `DesktopUiPrefs`, `.github/workflows/release-ui.yml`, and OS-specific desktop packaging scripts while preserving `liftgate-core` as a clean headless Rust control plane for a future Flutter + Rust desktop client.

## [0.2.4] - 2026-11-19

### Fixed
- Disable Codex CLI's built-in update prompt in Liftgate sessions launched from the CLI or desktop terminal so the installer cannot inherit the session's gateway credentials or proxy settings. Run `codex update` or `lg cx update` from a regular shell to update with its original environment.

## [0.2.3] - 2026-11-19

### Added
- **Lossless local file spill (`~/.liftgate/spills/`) paired with every truncation and omission path**:
  - Added a bounded, atomic, content-addressed `SpillStore` (`256` files / `256 MiB` retention cap, private `0o700`/`0o600` permissions on Unix, deduplicated `<slug>-<sha256_16>.<ext>` filenames) wired into every single-turn truncation, compaction, and archival omission path across `liftgate-types` and `liftgate-server`.
  - Oversized tool outputs, pasted inputs, tool call arguments, `<developer_instructions>`, `<caller_system_instructions>`, `/compact` instructions, Code Mode TypeScript declarations, compacted `<client_tools>` / `<client_tools_update>` JSON catalogs, cold-history omitted turns and archival entries, and `web_fetch` extracted web pages now persist 100% of their original content locally before head+tail truncation and embed the exact local file path (plus omitted line ranges) directly inside the inline omission notice.

### Changed
- **Structured `thiserror` error hierarchy across workspace crates**:
  - Replaced hand-formatted error strings (`format!`, `Result<_, String>`, ad-hoc `io::Error::new`, and error-text substring checks) across `liftgate-types`, `liftgate-server`, `liftgate-core`, `liftgate`, and `liftgate-desktop` with typed `thiserror` enums (`ProxyUrlError`, `ProcessGroupError`, `SessionCwdError`, `RequestBodyError`, `WebFetchError`, `UpgradeInputError`, `TransferError`, `ArchiveError`, `GatewayTransportError`, `DaemonStopError`, `DesktopLaunchError`, `TuiActionError`, and `FormValidationError`) that preserve full `#[source]` chains via `format_error_chain`.

### Removed
- **Removed `--long-context` (`AGY_LONG_CONTEXT`) and multi-chunk Flash seed replay (`hydration`)**:
  - Live black-box verification against `agy acp` v1.5.11 confirmed that upstream enforces a hard post-turn auto-compaction cliff at `524,288` tokens (`50%` of `1,048,576`) on Gemini sessions and a `191,579`-byte single-turn `session/prompt` cutoff. Liftgate now exclusively uses zero-side-effect single-turn `176,000`-byte prompts paired with warm `SessionPool` reuse and `500,000 / 425,000` Gemini context limits.

## [0.2.2] - 2026-11-19

### Added
- **Live upgrade progress bars, transfer speed, and ETA across CLI and Desktop**:
  - Streamed verified HTTPS downloads (`lg upgrade`, `lg agy install`, `lg agy update`, and `liftgate-desktop`) with live `Content-Length` detection via `curl -D` response headers (handling HTTP proxy `CONNECT` tunnels and redirects), sliding-window transfer-rate estimation (`KiB/s` / `MiB/s` / `GiB/s`), and ETA calculation.
  - Added a 6-stage animated terminal progress bar (`TransferProgressDisplay`) on interactive TTYs (honoring `NO_COLOR`, `TERM=dumb`, `--json`, and raw TUI mode) plus final transfer-size and average-speed summaries.
  - Added a shared Warm Editorial progress panel (`transfer_progress_panel`) in `liftgate-desktop` across the System self-upgrade card, AGY lifecycle card, and Environment Doctor quick-install action.

### Changed
- **Gemini 4 Neon optimal routing & effort adaptation**:
  - Confirmed `gemini-4-neon-*` and `gemini-pro-orchestrator-neon` inherit Liftgate's 500k / 425k default context policy (`1M / 850k` under `--long-context`, `80,000`-byte Codex truncation cap, and Claude Desktop `supports1m`/`prefer1m`), matching upstream Antigravity's `1,048,576`-token ACP `usage_update` window.
  - Added `gemini-pro-orchestrator-neon` alias routing, ranked `neon` in `select_fastest_gemini_model` above Argon/Carbon when Hydrogen/Flash are unavailable, honored explicit effort lowering from `-xhigh` models (`xhigh` -> `high`/`medium`/`low`) without letting adaptive thinking accidentally downgrade explicit `-xhigh` selections, mapped `*-xhigh` to native Claude Code `effortLevel: "xhigh"`, aligned `neon-low`/`hydrogen-low` to the `claude-haiku-5-5` capability tier, prioritized Gemini 4 Neon in `/v1/codex-models`, and derived per-model `supported_reasoning_levels` dynamically from the live ACP catalog.

### Fixed
- **Raised `agy` and self-upgrade binary size limits (`1 GiB` for `agy`, `512 MiB` for Liftgate)** so `lg agy install` and `lg agy update` no longer fail with `extracted binary exceeded safety size bound` on larger Antigravity CLI v1.5.11+ builds (whose decompressed Unix binaries exceed 256 MiB and Windows `.exe` approaches 224 MiB), extended payload timeouts to 10 minutes, and refined recovery hints for local archive/extraction failures.

## [0.2.1] - 2026-11-18

### Added
- **One-line CLI installers (`scripts/install.sh` & `scripts/install.ps1`)**:
  - Added a strict POSIX `sh` installer (`curl -fsSL https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.sh | sh`) for Linux (`musl` static & `glibc`), macOS (Apple Silicon & Intel, preferring native `aarch64-apple-darwin` even under Rosetta 2), and FreeBSD, plus a PowerShell installer (`irm https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.ps1 | iex`) for Windows (`x64`, `ARM64`, and `x86`).
  - Enforces fail-closed `SHA256SUMS` verification, `--version` smoke checks, atomic same-directory staging safe while a background gateway is running, isolation from system-packaged (`dpkg`/`rpm`, including merged-`/usr` `/bin` symlinks) and Inno Setup desktop installs, login + interactive shell `PATH` setup, and `LIFTGATE_VERSION`, `LIFTGATE_BIN_DIR`, `LIFTGATE_NO_MODIFY_PATH`, `LIFTGATE_TARGET`, `LIFTGATE_REPO`, and `LIFTGATE_BASE_URL` overrides.

### Changed
- **500K default Gemini context window across `/v1/responses`, `/v1/messages`, `lg cc`, and `lg cx`**:
  - Raised default `gemini-*` context limits from `280,000 / 245,000` to **`500,000 / 425,000`** tokens across `GET /v1/models` (now including per-model `description` metadata), `GET /v1/codex-models`, Claude Code `modelSettings.autoCompactWindow`, CLI status, and `liftgate-desktop` (retaining `1,000,000 / 850,000` under explicit `--long-context`), and updated `infer_live_long_context` so 500k default gateways are never misclassified as experimental 1M mode.
  - Scaled Codex per-tool output `truncation_policy.limit` to `80,000` bytes on 500k+ models, raised default HTTP request body / ACP line limits to `32 MiB` / `48 MiB` (with pre-body authentication, streaming `413` payload caps, zero-clone message handoff, stateless history elision, and compact `Bytes`-backed response caching in `SessionPool`), doubled lossless cold-session Flash hydration capacity (`MAX_HYDRATION_SEED_CHUNKS = 10`, ~1.73 MB) and bounded cold-history tail retention, counted embedded `tool_result` image blocks in `POST /v1/messages/count_tokens`, unlocked extended >200k context (`supports1m` / `prefer1m`) for 500k Gemini models in Claude Desktop (`lg cd`), added `ANTHROPIC_DEFAULT_FABLE_MODEL` routing, and prevented `modelOverrides` from shadowing distinct selectable models (such as `claude-sonnet-4-6`) in Claude Code's `/model` picker.
- Refreshed `README.md`, `README.zh-CN.md`, and `docs/usage*.md` with one-line CLI install commands, a dedicated **Liftgate Desktop** overview, and direct download links to the latest `vX.Y.Z-ui` desktop installers.

### Fixed
- Warmed the model catalog and recorded `last_auto_updated_from` telemetry atomically before publishing a hot-swapped `LiveAcpClient` generation during idle `agy` auto-updates.

### Removed
- Removed obsolete `start-agy.{ps1,cmd,sh}` wrapper scripts from the repository and release archives (superseded by the single-binary `lg cx`, `lg cc`, `lg cxa`, and `lg cd` launchers).

## [0.2.0] - 2026-11-17

### Added
- **Standalone native GPUI desktop application (`liftgate-desktop`)**:
  - Built on `gpui-kit 0.9` with a Warm Editorial / StaticFlow (`ackingliu.top`) Light & Dark design palette (`#faf9f5` warm paper / `#141413` ink / `#c96442` terracotta accent / `.sf-term` `#111110` terminal panels), defaulting automatically to the current OS appearance (live-tracking system dark/light changes) and OS locale (`中文` / `English`), with one-click overrides persisted in `~/.liftgate/desktop-ui.json`.
  - Runs completely standalone with zero external `liftgate` / `lg` CLI binary dependency via built-in headless `serve`, `__desktop-watch`, and `__desktop-msix-launch` subcommands.
  - Covers 100% of CLI capabilities across six fully bilingual (`中文` / `English`) workspaces: **Overview & Gateway** (`ServeArgs` configuration, managed daemon lifecycle, embedded Web dashboard launcher), **Live Telemetry & Sessions** (auto-reconnecting `/api/telemetry/events` SSE stream with bounded `watch` coalescing, warm `SessionPool` eviction, searchable protocol-filtered turn inspector), **AI Launchers & Config Sync** (zero-side-effect Claude Code & Codex CLI system-terminal launchers with Code Mode toggles, reusable self-contained launcher scripts under `~/.liftgate/launchers/` when copying commands, zero-pollution Codex App & Claude Desktop GUI launchers + session journal restore, and non-destructive `config` dry-run/sync/uninstall), **Models Catalog** (live `/v1/models` explorer, context limits, one-click default & session title model switching, and harness launch), **Antigravity (`agy`) & Proxy** (`agy` SHA-512 install/update/reinstall, `agy acp --login`, idle auto-update toggle, arbitrary `agy` command runner, and proxy configuration + latency probe), and **Logs, Doctor & System** (live `gateway.log` & `agy` stderr viewer, environment doctor with quick-fix actions, `lg` PATH alias installer, shell completions preview, and SHA-256-verified atomic self-upgrade).
  - Bundled `liftgate-desktop` into macOS (Apple Silicon & Intel), Windows (x64 & ARM64), and Linux (`x86_64-unknown-linux-gnu`) release archives and `upgrade` workflows.
- **Dedicated cross-platform Desktop Release pipeline (`vX.Y.Z-ui`)**:
  - Automated `Release Liftgate Desktop` workflow publishing Windows x64 & ARM64 Inno Setup installers (`-setup.exe`) and portable `.zip` bundles, macOS Apple Silicon & Intel `Liftgate.app` `.dmg` disk images and `.zip` bundles (with Mach-O single-arch/dylib portability audit, optional Developer ID signing + notarization + stapling, and read-only mounted DMG verification), Linux x86_64 (`glibc 2.35+`) `.AppImage`, `.deb`, and `.tar.gz` packages, plus `release-manifest.json` (with Ed25519 signature support) and `SHA256SUMS` while keeping `vX.Y.Z` as GitHub's `Latest` release for seamless `lg upgrade` compatibility.

### Changed
- Codex and Claude Code title requests default to `gemini-4-hydrogen-low`. Select a model and press `t` in the Models tab of `lg tui` (or click **Set Title** in `liftgate-desktop`) to change it for subsequent titles. Automatic fast-model selection skips Gemini 3.8 Flash.
- `lg cx` and `lg cc` now allow 30 minutes of stream inactivity by default. Claude Code also waits up to 30 minutes for response headers. The gateway's default per-turn deadline is now 30 minutes.
- Extracted all shared control-plane logic (`agy_manager`, `cli`, `client`, `config_sync`, `daemon`, `desktop`, `error`, `format`, `harness`, `serve`, `state`, `terminal`, `upgrade`, and embedded `web/dist` asset bundling) into a dedicated `liftgate-core` library crate shared by `liftgate`, `lg`, and `liftgate-desktop`.

### Fixed
- **Isolated `CODEX_HOME` and auth routing in `lg codex-app` (`lg cxa`)**:
  - Fixed Windows MSIX activation (`OpenAI.Codex` via `Invoke-CommandInDesktopPackage`) dropping `CODEX_HOME`, `AGY_GATEWAY_API_KEY`, `NO_PROXY`, and `CODEX_CLI_PATH` across the out-of-process `IDesktopAppXActivator` COM boundary by launching through a headless in-container helper (`conhost.exe --headless <liftgate> __desktop-msix-launch` with `-PreventBreakaway`) that records the exact spawned GUI PID and preserves all environment variables without flashing a console window.
  - Stopped copying `~/.codex/auth.json` (user ChatGPT OAuth tokens) into the ephemeral `CODEX_HOME`; `lg cxa` now always synthesizes a dedicated API-key `auth.json` (`0o600`) paired with `cli_auth_credentials_store = "file"`, `forced_login_method = "api"`, `check_for_update_on_startup = false`, `features.{remote_control,in_app_updates,remote_plugin,recommended_plugins} = false`, and inline `requires_openai_auth = false` + `experimental_bearer_token` under `[model_providers.agy]` (stripping conflicting user `profile` / `openai_base_url` / `forced_chatgpt_workspace_id` overrides and host-scoped `[marketplaces.openai-bundled]` entries) so Codex App never signs into the user's ChatGPT account, queries the OS keyring, downloads unauthenticated MSIX runtime updates, or stalls startup on ChatGPT-only remote plugin catalogs.
  - Migrated the persistent isolated `--user-data-dir` profile from `desktop/codex-app` to `desktop/codex-app-isolated` and automatically retired/cleaned up stale v0.1.8 `desktop/codex-app` sessions whose Chromium storage had cached ChatGPT login cookies.
- **Daemon restart safety, CLI `logs --acp` fallback & Windows path quoting**:
  - Preserved all non-form daemon settings (`agy_bin`, `acp_cwd`, `ui_dir`, and `GatewayLimits`) across `liftgate-desktop` and `lg restart`, validating model/mode/limits/`agy` binary resolution and target-port availability before stopping an already-healthy daemon.
  - Preserved literal backslashes inside double-quoted and unquoted Windows paths in `parse_cli_tokens`, eliminated duplicate browser launches on `lg restart --open`, and restored `lg logs --acp` live `agy acp` stderr diagnostics when running `liftgate serve` in the foreground without a managed daemon PID.

## [0.1.8] - 2026-11-16

### Added
- **Full native command & session workflow support in `lg cx` (`liftgate codex`) and `lg cc` (`liftgate claude`)**:
  - **Position-independent Liftgate flag extraction & conflict resolution**: Liftgate options (`-m`/`--model`, `--fast-model`, `--no-bypass`, `--code-mode`, `--code-mode-only`, `--no-code-mode`, `--listen`, `--api-key`, etc.) now hoist cleanly from anywhere before an explicit `--` (e.g. `lg cx resume --last -m gemini-3.8-pro-high`, `lg cc -r <id> -m gemini-3.8-flash-low`, `lg cx review --uncommitted -m gemini-4-carbon-high`). Freed `-w` on `lg cc` for native `claude --worktree`, `--ephemeral` on `lg cx` for native `codex --ephemeral`, `--desktop` on `lg cc -c/-r` for native session handoff, inner child `--` arguments (`lg cx sandbox ... -- ...`), and subcommand `-h`/`--help` (`lg cx resume --help`, `lg cc mcp -h`).
  - **Cross-CLI ergonomic session aliases**: `lg cc resume` / `lg cc resume --last` / `lg cc resume <id>` / `lg cc continue` / `lg cc fork [--last | <id>]` map to Claude Code's `--resume`, `--continue`, and `--fork-session` flags, while `lg cx -r` / `--resume[=<id>]` / `--continue` map to Codex's `resume` / `resume --last` (preserving `-c` for `codex --config`).
  - **Subcommand-aware process dispatch**: local/offline commands (`codex queue`, `archive`, `unarchive`, `delete`, `mcp`, `plugin`, `features`, `sandbox`, `completion`, `app-server daemon`, `-V`; `claude logs`, `attach`, `stop`, `rm`, `agents --json`, `mcp`, `plugin`, `auth`, `auto-mode`, `purge`, `-v`) bypass gateway boot and preserve `argv[1]`, while gateway-backed non-bypass subcommands (`codex agents`, `review`, `doctor`, `debug`, `app-server`; `claude agents`, `respawn`, `doctor`, `ultrareview`) receive scoped gateway configuration without incompatible CLI flags.
- **Cross-platform zero-pollution desktop launchers for Codex App (`lg codex-app` / `lg cxa` / `lg cx --app`) and Claude Desktop (`lg claude-desktop` / `lg cd` / `lg cc --desktop`) across Windows, macOS, and Linux**:
  - **Codex App**: discovers macOS `.app` bundles, Windows standalone & Microsoft Store MSIX packages (`OpenAI.Codex` activated via `Invoke-CommandInDesktopPackage` with package identity), and Linux `.deb` / Flatpak / AppImage installs; synthesizes an isolated physical `CODEX_HOME` (read-only merge of `~/.codex/config.toml` + `auth.json` without touching `~/.codex`) and scoped Electron `--user-data-dir` (with OS-level `lockfile` / `SingletonLock` live-owner detection and `--ephemeral` mode) while keeping `HOME` / `USERPROFILE` / `APPDATA` intact for child developer shells.
  - **Claude Desktop**: routes Chat, Cowork, and embedded Code tabs through a new `/claude-desktop` Third-Party Inference (`deploymentMode: "3p"`) gateway namespace that encodes Antigravity ACP models into reversible Claude-safe route IDs (`claude-{opus|sonnet|haiku}-5-5-lg--<model_id>`); records atomic pre-modification journals (`~/.liftgate/desktop-journals/`) across macOS, Linux (XDG + Flatpak), and Windows (`%APPDATA%`, `%LOCALAPPDATA%`, and MSIX `Packages\Claude_*\LocalCache`), watches GUI exit via a detached reaper (or `--wait`), and surgically restores original configuration while preserving concurrent `mcpServers` / preference edits.
  - Added Codex App & Claude Desktop shortcuts to the interactive `lg` cockpit and readiness rows to `lg doctor`.

### Fixed
- **Real-time incremental XML client tool call streaming (`apply_patch`, `exec`, `tool_use`, `function_call`)**: `IncrementalToolParser` now emits `ToolCallStart` immediately upon recognizing a valid tool header inside `<agy_tool_call_{nonce}>` and streams decoded `ToolCallDelta` slices for raw/freeform custom tools before `</agy_tool_call_{nonce}>` arrives (failing cleanly with `response.failed` / SSE `error` if truncated mid-stream). OpenAI `/v1/responses` SSE immediately finalizes the preceding `AgentMessage`, opens `response.output_item.added` (`status: "in_progress"`), and streams live `response.custom_tool_call_input.delta` chunks (eliminating 50s+ silent buffering on large patches), while Anthropic `/v1/messages` SSE opens `content_block_start(tool_use)` immediately and Liftgate telemetry transitions to `CallingClientTool` in real time.
- **Zero-wait post-tool short-circuiting on internal `agy acp` sub-steps, native tool calls, and inline retry banners**: after capturing a client XML tool call or server-side `web_fetch`, `turn_runner` immediately short-circuits trailing `AgentThoughtChunk` sub-calls, unwanted native ACP `ToolCall` invocations (e.g. `edit_file` in `liftgate-empty-cwd`), transient `503` retry banners, and mid-line `⚠` banners glued directly after `</agy_tool_call_{nonce}>` without a newline (while leaving `⚠` diagnostics inside `<agy_tool_call_{nonce}>` payloads and ordinary assistant prose completely untouched, and failing cleanly if an open streamed tool call is interrupted before its closing tag), eliminating 8–26s post-tool turn hangs while keeping clean tool stops intact for warm `SessionPool` reuse.

### Changed
- Pinned workspace Rust toolchain to `1.100.0` and refreshed Rust and Web dashboard dependencies.

## [0.1.7] - 2026-11-16

### Added
- **End-to-end Code Mode (`exec` + `wait` / `REPL`) adaptation for OpenAI Codex CLI (`0.169+`) and Anthropic Claude Code**:
  - Preserved full multi-kilobyte embedded TypeScript declarations (`declare const tools: { ... }`, `ALL_TOOLS`, `store`/`load`/`yield_control` helpers, and Claude `REPL` Bun sandbox documentation) up to `36 KB` instead of truncating Code Mode orchestrator tool descriptions at `600` characters, seamlessly spilling `> 16 KB` catalogs into Turn 1's `<client_tools_update>` block without breaking `_meta.antigravity.systemPrompt.append` limits or warm `SessionPool` reuse.
  - Updated OpenAI `/v1/responses` SSE & input normalization for Codex `0.169+`: included `call_id` (and optional `namespace`) on `response.custom_tool_call_input.delta` / `done` and `CustomToolCall` items, added full round-trip support for `tool_search` (`tool_search_call` / `tool_search_output`), `additional_tools`, `mcp_tool_call_output`, `input_audio` tool outputs, mid-thread `configuration_update` reasoning-effort switches (including `"ultra"` / `"persistent"`), and recursive Codex Guardian v2 security classifier routing to ephemeral `gemini-*-flash-low` sessions.
  - Hardened `<agy_tool_call_{nonce}>` incremental parsing for multi-line Code Mode JavaScript (`// @exec:` pragmas, regexes, template literals, unescaped inner quotes, bare JS fallback when models follow `exec`'s `"not JSON"` prompt hint literally, and Claude `REPL` `{"code": "..."}` salvage).
  - Extended Anthropic `/v1/messages` and model resolution with `claude-fable-*` family mapping and `container`, `allowed_callers`, `defer_loading`, and `caller` wire fields.
  - Enabled Code Mode by default across `lg codex` (`lg cx`), `lg claude` (`lg cc`), `lg config`, `start-agy.*`, and `GET /v1/codex-models` (`tool_mode: "code_mode"` + `features.code_mode = true` on Codex; `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1` on Claude Code), with `--code-mode-only` for strict V8-only Codex orchestration and `--no-code-mode` (`?tool_mode=direct`) to opt out.

## [0.1.6] - 2026-11-15

### Fixed
- **Prevented multi-subcall `cached_read_tokens` inflation from prematurely triggering Codex / Claude Code auto-compaction**: when `agy acp` executes multiple internal `search_web` or retry sub-steps inside a single `session/prompt` RPC (multiplying a ~`100k` cached prefix into `~650k–720k` cumulative billable tokens), `turn_runner` now reconciles client-reported `usage` downward as well as upward against `UsageUpdate` single-window context occupancy (with a per-turn subcall-ceiling fallback when `UsageUpdate` is absent and full occupancy tracking across warm `SessionPool` commits), while preserving cumulative billable token totals in Liftgate telemetry.

## [0.1.5] - 2026-11-15

### Fixed
- **Automatic Head+Tail middle-truncation for oversized tool outputs & single-turn inputs**: replaced the hard `prompt is too long for the ACP single-turn limit` `400` rejection with a `176,000`-byte water-filling Head+Tail line-boundary truncator (`truncate_head_tail_lines` + `render_smart_bounded_active_slice`). Large command/file outputs (`~195 KB+`) now keep ~55% opening lines and ~45% closing lines intact with an explicit `[Gateway truncated ...: omitted M bytes across lines X..=Y ...]` notice, leave small sibling tool results 100% untouched, and preserve warm `SessionPool` prefix-hash hits on subsequent turns without interrupting agentic loops.
- **Standard reactive auto-compaction error wire contracts for OpenAI Codex & Claude Code**: mapped context-window overflows (`HydrationCompacted`, upstream ACP context-length errors, and directive overflows) across both HTTP JSON and SSE (`response.failed` / `event: error`) to OpenAI's `code: "context_length_exceeded"`, `param: "input"`, `"Your input exceeds the context window of this model. Please adjust your input and try again."` and Anthropic's `type: "invalid_request_error"`, `"prompt is too long: {used} tokens > {max} maximum"`, enabling automatic client-side reactive compaction.
- **Bounded tool-schema delta & `web_fetch` continuation payloads**: added progressive 3-tier schema slimming for large `<client_tools_update>` directives (`<= 48 KB`), bounded `/compact` directives, and Head+Tail clamping on oversized server-side `web_fetch` continuations.

## [0.1.4] - 2026-11-15

### Fixed
- Unify harness-agnostic system prompt handling across the canonical engine (`NormalizedTurnRequest::materialize_system_instructions`), OpenAI `/v1/responses`, and Anthropic `/v1/messages` (including `role: "system" | "developer"` message entries): caller system prompts always normalize into `<developer_instructions>` inside `messages` instead of `_meta.antigravity.systemPrompt.append`, eliminating false upstream `429 RESOURCE_EXHAUSTED` rejections across Claude Code, Codex CLI, OpenCode, and third-party harnesses while preserving warm `SessionPool` prefix reuse, `/compact` dialogue matching, and Auto Mode classification.
- Cap `_meta.antigravity.systemPrompt.append` at `16 KB` (`MAX_SYSTEM_APPEND_BYTES`), automatically spilling excess `<client_tools>` schemas (e.g. OpenCode or multi-MCP setups) into Turn 1's `<client_tools_update>` directive, and slim oversized `<developer_instructions>` blocks on single-turn prompts without ever truncating caller user inputs or tool outputs.
- Align `lg cc` ephemeral `effortLevel` with the selected model suffix (`-xhigh`/`-high`/`-thinking` -> `high`, `-medium` -> `medium`, `-low` -> `low`) unless `--effort` or `--model` is passed explicitly, preventing Claude Code's default `medium` effort from silently downgrading `-high` models.
- Clear `HANDLE_FLAG_INHERIT` on parent stdio handles while spawning the Windows background daemon and avoid combining mutually exclusive `DETACHED_PROCESS | CREATE_NO_WINDOW` flags so piped invocations (`lg start | Out-Null`, CI scripts) return immediately without holding parent pipes open.

### Changed
- Propagate live `--long-context` policy across `lg cc`, `lg cx`, `lg cfg`, `lg models`, `lg status`, and `lg top` without promoting legacy gateways, and resolve caller model aliases against the discovered catalog when computing per-model Claude Code `autoCompactWindow` thresholds.
- Resolve `opus`, `sonnet`, and `orchestrator` family aliases dynamically against the newest matching entries in the live ACP catalog (including `claude-opus-4-6-thinking`, `claude-sonnet-4-6`, and `gemini-pro-orchestrator-argon`).
- Preserve user-authored top-level Claude Code `autoCompactWindow` values during `lg cfg` merge and `--uninstall`, removing the `110000` fallback only when Liftgate's managed picker is present.
- Avoid duplicate active-turn rendering in single-turn prompt assembly and add compile-time context-window and chunk-size invariants.

## [0.1.3] - 2026-11-15

### Changed
- Default to one ACP prompt per client step with no Flash hydration or synthetic acknowledgement turns. Oversized cold histories retain bounded, marked archival context; oversized current input or tool updates return an explicit error instead of silently truncating the current request.
- Advertise transport-aware windows and compaction thresholds: Gemini 280k/245k, Claude 200k/170k, GPT-OSS 128k/110k. Codex catalogs now include a maximum window cap, and launchers no longer force every model to 1M. Claude uses per-model auto-compaction settings with conservative handling of shared canonical aliases.
- Make multi-turn Flash hydration and Gemini's advertised 1M/850k window experimental and opt-in via `--long-context[=true|false]`, `AGY_LONG_CONTEXT`, or `settings.json`'s `long_context`. Preserve the selected mode through managed restarts. This does **not** bypass upstream automatic compaction; the v0.1.2 description overstated that capability.

### Fixed
- Return non-retryable context errors when experimental hydration triggers upstream compaction or exceeds the seed-turn capacity, preventing repeated replay and silent loss of middle segments.
- Include cache reads/writes in OpenAI input usage and stop double-counting reasoning output. Report final context occupancy separately from cumulative internal call consumption, retaining pre-compaction occupancy so clients do not miss their compaction threshold.
- Keep warm `/compact` reuse, tool/model synchronization, multimodal forwarding, and direct requested-model quota/capacity errors intact.

## [0.1.2] - 2026-11-15

### Added
- **Lossless multi-chunk Flash context hydration & upstream compaction recovery**:
  - Bypasses upstream `agy acp`'s `191,578`-byte single-turn truncation cliff and ~`300k–320k` post-turn background compaction limit by streaming conversations above `160 KB` (up to `~900 KB` / `~300k–430k` tokens) losslessly across `<= 148 KB` hydration turns on `gemini-*-flash-low` before switching the same ACP session to the requested target model.
  - Monitors ACP `UsageUpdate` frames (`used` vs. `size`) to detect post-turn backend compaction drops (`>= 64k` peak dropping by `> 50%`), delivering the current turn's uncompacted response and retiring the compacted worker afterward so subsequent turns rehydrate cleanly.
  - Launches `agy acp` with `--include-default-customizations=false` by default (unless overridden via `--acp-arg`), stripping ~`4.5k` tokens of Antigravity IDE default skills/subagents/slash-commands per session while keeping built-in `search_web` enabled.
- **Warm `/compact` session reuse & tool/effort-invariant KV cache continuity**:
  - Added pure dialogue-hash matching (`compaction_lookup`) so Codex CLI (`CONTEXT CHECKPOINT COMPACTION`) and Claude Code (`/compact`) summarization turns reuse the already-warm coding ACP session instead of cold-replaying history, then retire the pre-compaction worker cleanly.
  - Decoupled client tool definitions and mid-session model/effort switches from `SessionPool` prefix hashes, syncing tool mutations incrementally via `<client_tools_update>` so Plan/Act mode switches, `ToolSearch`, lazy `mcp__codex_apps__*` connectors, and `/effort` changes never invalidate warm sessions.
- **Multimodal tool results & Codex async user-input capabilities**:
  - Extracted nested `input_image` / base64 `image` payloads inside OpenAI `/v1/responses` `function_call_output` / `custom_tool_call_output` items (`view_image`, Playwright/MCP screenshots) and Anthropic `/v1/messages` `tool_result` blocks into native `AcpPromptBlock::Image` frames instead of serializing raw base64 strings.
  - Advertised `request_user_input_async`, `send_user_message_async`, `send_message_to_user_async`, and `clock` in `experimental_supported_tools` (plus `supports_image_detail_original = true` and `web_search_tool_type = "text_and_image"`) on `GET /v1/codex-models` and generated Codex catalogs.
- **Antigravity CLI (`agy`) lifecycle, login & passthrough commands (`lg agy`)**:
  - `lg agy` (`lg agy status`, `--json`, `--offline`) inspects `agy` installation path, local vs. latest upstream version, Google account login status (via live gateway catalog or official `agy models` probe), active proxy policy, and idle auto-update status.
  - `lg agy install` and `lg agy update` download official platform releases (`windows_amd64`, `windows_arm64`, `darwin_arm64`, `darwin_amd64`, `linux_amd64`, `linux_arm64`, `linux_*_musl`, `android_*`), enforce fail-closed SHA-512 verification against the official Antigravity manifest, extract `antigravity` / `agy` archives in safe Rust, smoke-test `--version`, and register user `PATH` via `agy install --skip-aliases`.
  - `lg agy login` delegates interactive authentication to `agy acp --login` (`--install` auto-installs `agy` first if missing) and restarts any active managed background gateway afterward; `lg agy models`, `lg agy mcp`, `lg agy plugin`, `lg agy changelog`, `lg agy run`, and external subcommand passthrough run official `agy` commands with Liftgate's proxy policy applied.
  - Added `[i] Antigravity CLI (agy)` and `[l] Antigravity Sign-In` quick actions and live `AGY CLI` / `Proxy` / `Idle Auto-Update` status indicators to the `lg` interactive cockpit, `lg status`, `lg doctor`, `lg top`, and the embedded React Web dashboard.
- **Explicit forced `agy` proxy management (`lg proxy` / `lg px`)**:
  - Defaults strictly to **no proxy** (`direct` mode, stripping ambient `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` instead of implicitly inheriting OS registry proxies).
  - Supports shorthand port (`lg proxy 7890` -> `http://127.0.0.1:7890`), `host:port`, `http://`, `https://`, `socks5://`, `socks5h://`, opt-in OS proxy import (`lg proxy system`), connectivity testing (`lg proxy test`), and instant disable (`lg proxy off`), persisting in `~/.liftgate/settings.json` and forcibly injecting the proxy into `agy` on startup (also overridable via `--agy-proxy` / `AGY_PROXY`).
- **Configurable background idle auto-update for `agy` (`lg agy auto-update`)**:
  - Enabled by default (`true`) and toggleable via `lg agy auto-update [on|off|status]` or `--agy-auto-update` / `--no-agy-auto-update` / `AGY_AUTO_UPDATE`.
  - Periodically checks the official Antigravity manifest while the gateway is running, defers updates whenever HTTP turns or ACP streams are active, and hot-swaps `agy` during idle windows with SHA-512 verification, Windows `.exe` lock release, and automatic rollback if the new binary fails ACP handshake.

### Changed
- **Removed silent cross-model `429` failover**: upstream `429 RESOURCE_EXHAUSTED` / `MODEL_CAPACITY_EXHAUSTED` errors now abort in `0ms` and return directly to the caller as HTTP `429` (`rate_limit_error` / `rate_limit_exceeded`) or SSE `response.failed` / `event: error` on the exact requested model without silently downgrading or switching models.

### Fixed
- **Preserved timestamps & token-budget reminders without breaking session prefix hashes**: split billing-header scrubbing (`strip_billing_noise`: strips only `x-anthropic-billing-header`, `cch=...`, and `<fast_mode_info>`) from hash normalization (`strip_unstable_harness_noise`), ensuring `<current_time_reminder>`, `<current_time>`, `<timestamp>`, `<budget:token_budget>`, `<context_window>`, and `<rollout_budget>` reach the model intact while volatile reminder mutations never cause `SessionPool` misses.
- **Eliminated slash-command interception & compaction prompt misordering**: escaped leading `/` characters with `\u{200b}` in outbound ACP text blocks so user `/compact` or `/review` prompts are never intercepted by `agy acp`'s internal slash-command router, and placed Codex compaction `instructions` at the tail of `messages` rather than ahead of the transcript.

## [0.1.1] - 2026-11-15

### Added
- **In-place CLI self-upgrade (`lg upgrade` / `liftgate upgrade`)**:
  - Queries GitHub Releases (`--check` / `-c`, `--version <tag>`, `--force`, `--proxy <url>`, `--json`, `--no-restart`) with automatic redirect fallback when unauthenticated `api.github.com` requests hit HTTP 403/429 rate limits, and passes any `GITHUB_TOKEN` / `GH_TOKEN` via `stdin` rather than command-line arguments.
  - Verifies release archives fail-closed against `SHA256SUMS` (and GitHub's native `sha256:` asset digest), extracts `.tar.gz` / `.zip` bundles in pure safe Rust with per-file size caps, smoke-checks `--version`, atomically updates both `lg` and `liftgate` (with rollback and Windows running-`.exe` backup sweeping), and seamlessly restarts any active managed background gateway daemon.
  - Added `[p] Check & Upgrade CLI` quick action to the bare `lg` interactive command center.

## [0.1.0] - 2026-11-15

### Added
- **Short `lg` CLI alias & ergonomic subcommands**: shipped both `lg` and `liftgate` binaries out of the box, added `lg alias` (`--name`, `--dir`, `--force`, `--uninstall`) for installing custom short aliases onto `PATH`, `lg completions <shell>` for Bash/Zsh/Fish/PowerShell/Elvish tab completion, and short subcommand aliases (`up`, `down`, `r`, `st`, `l`, `web`, `m`, `cc`, `cx`, `cfg`, `doc`).
- **Interactive Terminal UI (`ratatui`) & visual CLI design**:
  - Bare `lg` (in an interactive terminal) opens a quick-action **Command Center** cockpit showing live gateway health, session pool, and single-key launchers.
  - `lg top` (`lg tui` / `lg dash`) launches a 4-tab real-time terminal observability dashboard (*Turns & Inspector*, *Session Pool* with `x` idle eviction, *Models* with `Enter` live default-model switching, and *Live Logs* toggling `agy` stderr vs `gateway.log`).
  - `lg models --pick` (`lg m -i`) provides an interactive live-filtered fuzzy model selector that hot-switches the managed gateway default model.
  - Upgraded `status`, `models`, `doctor` (`--json` supported), `start`/`stop`, `logs`, and error diagnostics with `NO_COLOR`-aware semantic styling, rounded UTF-8 tables (`comfy-table`), non-blocking Braille progress spinners, and actionable recovery hints.
- **Full cross-platform CLI & daemon lifecycle**: `start` / `stop` / `restart` / `status` / `logs` / `ui` / `models` / `doctor` / `config` / `claude` / `codex` / `serve`, keeping `liftgate --listen ...` foreground flags 100% backwards-compatible.
- Embedded the companion React observability dashboard (`web/dist`) directly into `liftgate` at compile time (`crates/liftgate/build.rs`), with an SSE live-telemetry fallback page when built without Bun, optional `--ui-listen` dedicated port binding, and automatic `#api_key` / `#base_url` bootstrap handoff via `liftgate ui`.
- Added `lg claude` (`lg cc`) and `lg codex` (`lg cx`) zero-side-effect launchers that auto-start the background gateway if needed, inject process-scoped environment variables and auto-cleaned ephemeral settings/catalogs (`~/.liftgate/ephemeral/`), forward native arguments directly, and leave project directories, `~/.claude`, `~/.codex`, and the caller shell completely untouched on exit.
- Added `lg config` (`lg cfg`: `all` / `claude` / `codex`, `--global`, `--dir`, `--print`, `--uninstall`) to non-destructively generate, merge, back up (`*.liftgate.bak`), or cleanly remove local/global Claude Code and Codex CLI configurations.
- **17-target multi-platform release pipeline**: automated GitHub Actions builds and `SHA256SUMS` verification across Linux static `musl` (`x86_64`, `aarch64`, `armv7hf`, `i686`, `riscv64gc`), Linux `glibc` (`x86_64`, `aarch64`, `armv7hf`, `riscv64gc`, `powerpc64le`, `s390x`), FreeBSD (`x86_64`), macOS (`aarch64` Apple Silicon & `x86_64` Intel), and Windows MSVC (`x86_64`, `aarch64`, `i686`), plus `cargo-binstall` metadata.
- **Core ACP Gateway**:
  - Cross-platform (`Windows`, `Linux`, `macOS`, `BSD`) Rust API gateway supervising `agy acp --process-per-session --dangerously-skip-permissions` over `stdio` JSON-RPC 2.0.
  - Full OpenAI Responses API (`POST /v1/responses`, `GET /v1/responses/{id}`) with streaming SSE, `function` / `custom` / `namespace` tools, Codex `local_shell` & `apply_patch`, `reasoning.encrypted_content`, native `web_search`, and server-managed `open_page` URL fetching.
  - Full Anthropic Messages API (`POST /v1/messages`, `POST /v1/messages/count_tokens`) with Extended Thinking, parallel `tool_use` / `tool_result`, native `web_search_20250305` + SSRF-safe `web_fetch_20250910`, volatile header stripping (`cch`, `<total_tokens>`), and automatic Flash routing for Auto Mode & auxiliary requests.
  - Unified model discovery (`GET /v1/models`, `GET /v1/models/{model_id}`) and Codex catalog endpoint (`GET /v1/codex-models`), plus bounded LRU `SessionPool` with canonical prefix-hash reuse and `0ms` upstream `429` capacity failover.

### Fixed
- Repaired malformed LLM JSON inside `<agy_tool_call_{nonce}>` blocks (`crates/liftgate-types/src/parser.rs`) so unescaped regex/Windows backslashes (`\.`, `\s`, `\d`, `\users`), raw control characters (`\n`, `\r`, `\t`) inside multi-line `apply_patch` diffs, trailing commas, unescaped inner quotes in freeform `"input"` envelopes, and accidental inline/fenced markdown backtick wrappers are cleanly decoded into structured tool calls instead of leaking raw XML/JSON into assistant text; also coerced mismatched `input`/`arguments` shapes between `function` and `custom` tools across both `/v1/responses` and `/v1/messages`.
- Eliminated mid-session conversation amnesia on cold ACP session replays (`crates/liftgate-types/src/session_key.rs`): bounded `build_acp_prompt_blocks` to `180 KB` (safely below upstream `agy acp`'s ~250 KB tail-truncation cliff) using a 4-tier priority compactor that pins `<developer_instructions>`, every conversational user turn, prior turn-completion summaries, recent working steps, and `### Current Caller Input` while compacting/pruning bulky archival tool outputs.
- Surfaced upstream Antigravity quota exhaustion (`⚠ Individual quota reached...` and quota-related ACP errors) directly to clients as non-retryable Anthropic `400 invalid_request_error` / SSE `event: error` and OpenAI `429 insufficient_quota` / SSE `response.failed` instead of returning blank `end_turn` replies or poisoning pooled sessions.
- Guarded against silent zero-output upstream turns by evicting the affected session and returning an explicit upstream error rather than fabricating an empty assistant message.
- Short-circuited `agy acp` internal `Malformed function call` retries immediately when a valid XML client tool call or `web_fetch` block has already been captured, and tightened `<api_gateway_bridge_rules>` against empty native function calls and post-tool trailing text.
- Fixed Windows `start-agy` / `run-gateway` launchers (`start-agy.ps1`, `start-agy.cmd`, `run-gateway.ps1`, `run-gateway.cmd`): resolved `Resolve-NodeExecutable` PowerShell `(if ...)` command-lookup crash on `-Codex`, preserved direct console TTY handles (`isTTY`) when launching interactive Claude Code / Codex TUIs instead of piping stdout through function return assignments, guarded candidate `Test-Path` probes under `$ErrorActionPreference = "Stop"`, expanded `%VAR%` `PATH` entries, and bypassed system proxies on loopback requests.
