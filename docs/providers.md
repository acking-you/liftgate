# Providers

Liftgate started as a way to put Google Antigravity behind standard APIs. Since
0.3.0 the same gateway can route any harness to **any provider**: Antigravity,
the OpenAI, Anthropic and Gemini platform APIs, local CLI agents (`codex
app-server`, `grok`, `claude`, `codebuddy`, `pi`), Grok Bot (`grok-bot`, over Cursor's `GrokBotService`
Connect RPC), the Gemini App web chat (`gemini-app`), or any OpenAI-, Anthropic- or Gemini-compatible endpoint
(vLLM, LM Studio, a company proxy). The harness keeps speaking OpenAI Responses
or Anthropic Messages to Liftgate; Liftgate translates, optimizes, and forwards.

[中文](providers.zh-CN.md)

## At a glance

```bash
lg provider                      # list providers, readiness, the default (★)
lg provider login openai         # store an API key (hidden prompt) and test it
lg cx -P openai                  # one Codex session on OpenAI; nothing global changes
lg cc -P anthropic@passthrough   # Claude Code on Anthropic, context forwarded verbatim
lg provider use anthropic        # make it the default for new sessions
lg provider show anthropic       # capabilities, models, base URLs for SDKs
```

The dashboard's **Providers** view (`#/providers`) manages everything
interactively. Its tabs are grouped by how instances sign in: **Sign in**
(Antigravity, Codex, Grok, Claude Code, CodeBuddy, Pi, Oh My Pi, Grok Bot, Gemini App), **Official API key** (OpenAI, Anthropic, Gemini at
their own endpoints) and **Custom** (every instance on a URL of your choosing,
such as an OpenAI- or Anthropic-compatible server). Each tab draws its
**instance flow**: the gateway, the kind and every instance, with dots moving
along the wire of an instance while it answers a request, the default marked,
and instances that share an account labelled. Select an instance for its
sign-in, launch command and SDK URL, settings, clients and quota, and to make it
the default, test, fork, edit, disable or delete it. **Delete** asks first and
lists what goes: the instance, its stored key and its own sign-in directory
(`~/.liftgate/providers/<id>`, deleted once nothing of it runs any more). A
directory another instance still signs in with, or any directory that is not the
instance's own, stays, and your own CLI sign-in is never touched. For Claude Code, **Sign in** shows a command to run in the host terminal. For other instances it runs the sign-in inside the gateway, with no terminal window: the
page shows the link, device code or question the CLI prints (Grok's account menu answered as
you chose), sends your answer back, and **Cancel** stops it and removes what it made. A key
you type there, for an API provider or for Pi, stays in the gateway's memory until the CLI or
the vault takes it: it is never in the sign-in's record, a log or the metrics, and what the
CLI echoes of it is scrubbed. **Sign-in diagnostics** lists recent sign-ins: how long
each step took and where a failed one stopped. The editor stores keys (write-only), picks models from
the endpoint's live catalog and resets built-in providers. The **Routing** view (`#/routing`) shows which instance each
recent request reached and which rule chose it. `lg top` shows the default
provider and optimization mode in its header.

## When Liftgate starts a provider

Built-in entries are templates. Installing a CLI or saving an unrelated setting
does not start it. The gateway automatically discovers models and reads quotas
for eligible instances you add, select as the default, name in a route, configure
or verify. With no saved default, requests still fall back to `agy`. A direct
request, **Test** or a refresh in an individual quota inspector can use that
instance on demand. A dashboard-wide refresh only shows cached observations
for untouched templates. CLI auto-update settings are separate.

Concurrent model checks for the same instance and configuration share one
probe. Reloading an unrelated instance keeps existing sessions and pending
tool calls. Changes to the account, command or effective proxy retire the
affected sessions. On macOS the gateway starts one helper on demand to stop
its registered CLI process groups if the gateway exits abruptly.

## Install a missing provider CLI

When adding or signing in to an instance, choose **Open in terminal** beside a
command for Grok Build, Codex, CodeBuddy Code, Pi or Oh My Pi. Enter a
[temporary terminal grant](remote.md#host-monitor-and-terminal) from
`lg terminal grant` on the gateway. Liftgate fills in the command in a fresh
shell under its service account. Review or edit it and press **Enter** to
start. The terminal uses its own environment. The managed installer's proxy
settings and progress display apply only to the local **One-click install** button.

Wait for the command to finish, then select **Back and recheck**. Liftgate
closes the shell, checks the CLI again and keeps your instance form open.
You can also copy the command if the terminal is unavailable.

On Unix, a Pi command that upgrades Node with nvm or fnm initializes the
manager in the terminal before running npm. The running gateway keeps its own
`PATH`. If rechecking still finds the old Node, update the service's `PATH`
to include the new Node and Pi executables and restart it when idle.

## Add a second Antigravity login

![The Antigravity instances of the Providers page, agy-2 answering a request (demo data).](assets/provider-instance-flow.png)

1. Open **Providers**, pick the **Antigravity** tab and choose **Add instance** at the end of its list (or **Add provider**, then **Antigravity**). Keep the suggested ID, such as `agy-2`, or type one, and choose **Sign in and create**. The instance gets a login directory of its own, `~/.liftgate/providers/agy-2`, and never reuses another instance's account. The default provider stays unchanged.
2. On the local dashboard or in a signed-in [HTTPS dashboard](remote.md), follow the link in the sign-in dialog. The gateway runs the official `agy acp --login` command. Complete Google's authorization and return any requested code to the same dialog. This also works on a server without a desktop. Liftgate checks the new account through the instance's ACP model catalog or `agy usage --json` before creating the instance. Choose **Cancel sign-in** to stop the flow.
   If the UI asks you to run a command on the gateway, use the command it shows. Custom launch commands, arguments, proxies, endpoints or state directories can require CLI sign-in. For a standard second instance you can also run `lg provider login agy-2 --driver agy_acp` on the gateway.
3. Every sign-in, from the dashboard or `lg provider login`, ends with a test, and an instance that fails it is disabled at once (the default provider stays on and the failure is reported). **Test** runs the same check any time: an agy instance must start a session; Codex and Grok instances must be signed in according to `codex login status` and `grok whoami`; an API instance's endpoint must answer with its key. The CLI owns the login: the gateway never inspects tokens. A sign-in through Liftgate applies to the next message. A running Codex or Grok CLI keeps the account it started with. So after `codex login` or `grok login` in a terminal of your own, open conversations stay on the previous account, and new ones can still get it for up to 30 minutes. An agy instance starts its session in its own home, so its test fails until it is signed in there.
4. Route a client with `lg cx -P agy-2`, or select **Make default** for new unpinned requests. Open the instance directly at `#/providers/agy-2`. While it answers requests, dots move along its wire and its row shows **Answering** with a count.
5. The instance's panel shows its plan quota and what it cost: the gateway reads the instance’s own sign-in through ACP `/usage` or `agy usage --json`.

**How agy instances stay apart.** agy keeps its Google sign-in in the system keychain, which `--gemini-dir` does not move. Every `agy` process of an instance (`acp`, `acp --login`, `usage`) therefore runs with the instance's directory as `HOME` (and `USERPROFILE` on Windows), where agy keeps that instance's data (`.gemini`) and its sign-in. On macOS the directory holds a keychain of its own, `Library/Keychains/liftgate-agy.keychain-db`, as that home's only and default keychain. It has no password: the directory's owner-only permissions protect it, as they protect agy's own token file. On Linux an instance runs without the D-Bus session bus, so agy keeps the sign-in in its file under that `HOME`. On Windows an instance sets `USERPROFILE` to that directory, clears `HOMEDRIVE`/`HOMEPATH`, and sets `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, so agy skips Windows Credential Manager and keeps the sign-in in its file under that home. Your own `agy`, the built-in `agy` instance and forks of it keep your `HOME`, data and sign-in. Before a sign-in the run makes sure a new, empty home starts signed out, and it checks again afterwards, so an agy version that kept one sign-in for every home would be refused instead of replacing yours. Where no home keeps a sign-in apart (an unsupported platform, or a profile whose arguments set `--gemini-dir`), an instance cannot sign in on its own: fork `agy` to add one on your own sign-in. Instances added before this change used your own sign-in; sign each one in again.

**What you set up for agy itself.** Liftgate's sessions keep your agy settings, conversations and sign-in. The MCP servers, plugins, rules, skills and hooks in your `~/.gemini` stay out of them, except the skills in `~/.gemini/antigravity-cli/skills`. To use such a server, set it up in the client. The model does not get agy's own commands, file tools, workflows and subagents either, because they would work on the gateway host. It has agy's web search and the client's tools. This also holds for an instance on a directory that you chose with `--data-dir` or `--gemini-dir`. Liftgate keeps folders of its own in `~/.liftgate/agy-sessions/` for it. An agy that is too old for this is not used at all: requests, quota and drawing fail with an error that tells you to run `lg agy update`.

## Share a local login

Sign in to a [local client](usage.md#local-accounts) first. To use that login
with the API, choose **Use a local account** when adding an instance of the
same driver, or run `lg account link codex work cx-work`. Test the new
instance like any other provider. A second link or a fork shares the login
and quota. The next native launch choice is independent of every API route.

The provider stores an opaque login ID. You can edit its models and proxy.
To use other credentials or a custom executable, create another instance.
Removing a linked provider, even with `--purge`, leaves the native login in place.
If its login directory disappears or points to a symbolic link, requests,
model probes and quota checks stop. Restore the original directory or link
a new verified login. Reusing an instance ID for a new login starts a fresh
client process, including when a previous turn was still running.

## One account under another name: fork

An instance you add always signs in on its own: a local CLI (Antigravity, Codex,
Grok) logs in to an account in a new directory, and an API instance (OpenAI,
Anthropic, Gemini or a custom URL) asks for its own endpoint and key instead of
reading the built-in instance's environment variable. To use the *same* account
under another ID, for example a second `agy` with a faster default model or
passthrough optimization, fork the instance: **Fork** in its panel, or

```bash
lg provider fork agy agy-fast --name "Fast agy"
lg provider set agy-fast -m gemini-4-hydrogen-high
```

A fork copies the profile and signs in exactly like its source: the same login
directory (the CLI's own default state when the source is a built-in instance),
the same environment variable, or a copy of the stored key. The fork's ID
defaults to `<id>-fork`. Both instances then show **Same account as …**. A
shared login directory stays shared, so signing in again from either changes
the account of both; a copied key is independent from then on. `lg provider add
--from <id>` copies another instance's settings but not its sign-in.

## Built-in providers

| Id | Kind | Talks to | Credentials |
| --- | --- | --- | --- |
| `agy` | local CLI session | `agy acp` (Google Antigravity) | `lg agy login` (never read by Liftgate) |
| `openai` | HTTP API | OpenAI `/v1/responses` | `OPENAI_API_KEY` or `lg provider login openai` |
| `anthropic` | HTTP API | Anthropic `/v1/messages` | `ANTHROPIC_API_KEY` or `lg provider login anthropic` |
| `gemini` | HTTP API | Gemini `streamGenerateContent` | `GEMINI_API_KEY` / `GOOGLE_API_KEY` or `lg provider login gemini` |
| `codex-app-server` | local CLI session | `codex app-server` (stdio JSON-RPC) | the Codex CLI's own login, or a stored OpenAI key |
| `grok-acp` | local CLI session | `grok agent stdio` (ACP) | the `grok` CLI's own login, or a stored / exported `XAI_API_KEY` |
| `grok-bot` | cloud RPC session | `aiserver.v1.GrokBotService` (`api2.cursor.sh` Connect RPC) | the Grok Bot desktop app's sign-in, or Cursor's browser login via `lg provider login` |
| `gemini-app` | web chat | the chat page of `gemini.google.com` in your browser | the sign-in of that browser, which the dashboard connects |
| `claude-code` | local TUI session | interactive `claude` with official hooks | Claude subscription, signed in per instance |
| `codebuddy` | local CLI session | `codebuddy --acp` (CodeBuddy Code, ACP) | the `codebuddy` CLI's own login (a WorkBuddy / CodeBuddy plan), or a stored `CODEBUDDY_API_KEY` |
| `pi` | local CLI session | `pi --mode rpc` (Pi coding agent, JSONL RPC) | whatever `pi auth login` signed in to: a subscription (Google AI Ultra, ChatGPT, Claude, Copilot, …) or an API key Pi keeps |
| `omp` | local CLI session | `omp --mode rpc` (Oh My Pi coding agent, JSONL RPC) | whatever `omp login` signed in to: a subscription (Google AI Ultra, ChatGPT, Claude, Copilot, Cursor, …) or an API key Oh My Pi keeps |

**Grok Bot (`grok-bot`).** Grok Bot has no public API or local CLI server, so
Liftgate speaks `aiserver.v1.GrokBotService` over Connect RPC on
`https://api2.cursor.sh`, the way the Grok Bot desktop app does. Grok Bot picks
its cloud model itself, so an instance offers two models: `grok-bot-auto` for
coding harnesses, and `grok-bot-chat` for plain chat with Grok Bot's own web
and X search and none of the harness's tools or instructions (the instance
option `extra.native_chat: true`, a toggle in the dashboard editor, does the
same for every model). The built-in `grok-bot` instance and its forks use the
desktop app's sign-in (`sand-secrets.json`; the gateway reads it on demand, which
may show a keychain prompt, and never refreshes it). Any other instance signs in with
Cursor's browser login: `lg provider login grok-bot-2 --driver grok_bot` (or
**Sign in** in the dashboard) stores the credential in `credentials.json` and
refreshes it there. Each session runs on a hidden bot of its own, kept while the
conversation continues and deleted afterwards. Harness tools reach the bot as a
desktop MCP server named `lg` (shell, file, message and URL operations stay off,
so commands run only in your harness); where the bot cannot attach it, the tools
are described in the prompt and its XML tool calls are parsed from its reply.

If a turn settles before its reply arrives, Liftgate checks the current bot's transcript for the missing rows. It does not resend the user message. It waits for a final transcript row before accepting a simulated tool call. The dashboard can show searches and page reads reported by the bot, including any result details it provides.

**Gemini App (`gemini-app`).** Gemini App has no public API, so this opt-in provider
works the way a person does: on Google's own page at `gemini.google.com`, in the browser
you already use. Liftgate's extension opens the page in a background tab, writes the
message, picks the model and reads the answer. The page itself makes every request, and
your sign-in never leaves the browser. Google does not offer the chat for this. Its
[terms](https://policies.google.com/terms) restrict automated access and it can limit or
suspend an account, so decide for yourself whether to use yours. The
[Gemini API](https://ai.google.dev/) (`gemini`) is the supported way.

To connect, open the dashboard in Chrome, Edge, Brave or Vivaldi on the gateway's
computer, choose **Gemini App** and **Connect browser**. The first time, the dialog has
you load the extension from Liftgate's state directory (`browser-extension`): turn on
Developer mode on the browser's extensions page, choose **Load unpacked** and pick the
folder. The browser then asks you to allow this gateway. The extension updates with
Liftgate. It can reach `gemini.google.com` and gateways on this computer, nothing else.

- **Keep the browser open.** The page is one tab in a group called **Liftgate**, closed
  after five minutes without work. While it is open, the browser shows that Liftgate is
  debugging it: that is how a background tab runs at full speed. Cancelling it closes
  the tab. If you open a chat of your own in that tab, it is yours: Liftgate neither
  reads nor deletes that chat, and goes on in another tab.
- **Disconnecting.** **Disconnect** on the instance's page, or the extension's button in
  the browser's toolbar, ends the pairing. One browser works for a gateway at a time, so
  connecting another replaces the first.
- **Pace.** A coding agent sends far more messages than a person, so Liftgate slows it
  down. All sessions share one line: one message at a time, with a pause of at least 5
  seconds after each, longer when the page had trouble. Up to 30 messages can follow each
  other like that, then one is added every 90 seconds, which is about 70 in the first
  hour and 40 an hour after it. A long task gets slow from there. Titles, recaps and
  suggestions are left out once half of the 30 are used.
- **Models.** `gemini-app-carbon`, `gemini-app-neon` and `gemini-app-helium` are the
  entries of the chat's model menu, and the efforts low, medium and high its thinking
  levels. Your plan decides which there are; any other name in your menu works as
  `gemini-app-<name>`. The page remembers the last choice for your own chats too.
- **Chats.** Every request is a chat of its own with the whole history of the session,
  deleted once it is answered. Titles, recaps and suggestions use a temporary chat, for
  which Gemini chooses the model.
- **Speed.** Gemini takes about five seconds before it begins an answer, on its own page
  as well. A step of a coding agent takes 10 to 20 seconds.
- **Tools.** The chat has no tool interface, so the harness's tools are described in the
  prompt and called in the reply's text. A reply's calls are checked together before any
  of them reaches the harness, and a malformed batch is sent back once for correction.
  Images are not sent, and the prompt says so.
- **Context.** Google gives the chat
  [32k tokens without a plan, 128k on AI Plus and 1M above it](https://support.google.com/gemini/answer/16275805)
  and drops what no longer fits. Liftgate assumes 128k. Set the real window under
  **Models & context** in the instance's settings. The chat reports no token counts, so
  clients get an estimate to compact by and the usage page shows none.
- **Checks.** Google can still ask whether a person is there. It judges the network
  address too, so a proxy or VPN that many people share makes it more likely. Liftgate
  never answers the check and sends nothing more. Open `gemini.google.com` in that
  browser, answer it, and test the instance. Messages then start again at the slow pace.
- **Limits.** **Plan quota** and `lg quota` show the 5-hour and weekly limits from
  Gemini's usage page, read at most every five minutes and only when someone looks.
  Coding agents use them up quickly. A model that is used up is
  reported as a quota error with the time it is back.

### Antigravity images

The [image generator](api.md#images) uses the official
[headless CLI](https://antigravity.google/docs/cli/headless/) with the selected
instance's sign-in and proxy. It supports the normal agy home and isolated
homes managed by Liftgate. Profiles with extra ACP arguments or a custom
`--gemini-dir` cannot share that sign-in reliably and are excluded from
image discovery. Attach a picture that you want to edit. A path in the prompt
is not opened. This needs agy 1.5.30 or newer. Verify account access in agy and
check image quota if an otherwise available route fails.

### Codex (`codex app-server`)

The MCP servers and plugins that you set up for Codex stay out of these sessions. To use such a
server, set it up in the harness. The `AGENTS.md` in Codex's home folder (`~/.codex`) is still part
of the prompt, and the hooks that you trusted in Codex still run on the gateway.

### Grok (`grok agent stdio`)

- **Tools.** Only the harness's tools run, through the gateway's MCP server `lg`. Grok 2 also
  offers the model a shell and file tools. Liftgate runs Grok sessions in
  `~/.liftgate/grok-sessions/`, where `.grok/config.toml` denies these. The model gets an
  error for such a call and goes on. `WebSearch` and `WebFetch` run only when the request allows
  hosted web access.
- **Your own settings.** The MCP servers that you set up for Grok, also with plugins, stay out of
  these sessions. To use such a server, set it up in the harness. Grok also reads the instructions,
  rules, skills, hooks and MCP servers that you set up for Claude Code and Cursor. Liftgate turns
  that off. Grok's own instructions, skills and hooks still apply. The first two are part of the
  prompt, and the hooks run on the gateway.
- **Long input.** Grok takes 40,000 bytes of a tool result and about 100,000 of a prompt. Liftgate
  shortens anything longer, and the model reads the rest with `read_context_spill`. This also
  applies in passthrough mode.

### Claude Code (subscription, experimental)

On macOS or Linux, install the official [Claude Code CLI](https://code.claude.com/docs/en/setup)
on the gateway host. The driver currently supports the 2.1 series from 2.1.332.
Use the host terminal for the first sign-in, including when the dashboard shows this command.

```bash
lg provider login claude-code
lg provider test claude-code
lg cx -P claude-code
```

Choose your Claude subscription. Check the empty `work` directory under the instance
before trusting it. Answer any Code Mode prompt yourself, then press Ctrl+C twice at
the input prompt to return to Liftgate. The test checks the CLI version and sign-in
without sending a model request. Each instance needs its own directory and login.
For a second account run `lg provider login cc-work --driver claude-code`.
The `claude` alias still selects the `anthropic` API provider. `lg cc` still launches
the downstream client.

The instance menu is a curated list based on the installed CLI and the plan
reported by `claude auth status`. Starting with
[2.1.354](https://code.claude.com/docs/en/changelog#2-1-354), it offers Opus 5.6,
Sonnet 5.6 and Haiku 5.5. Earlier supported CLIs use Opus and Sonnet 5.5.
`opus` follows the installed generation. `Opus5.6`, `claude-opus-5.6` and
`claude-opus-5-6` all request the same explicit version. After changing the
subscription or CLI, run `lg provider test claude-code` to refresh the list.
Only an identified Max or Ultra plan adds Fable. The driver skips
[separately billed Fable usage](https://support.claude.com/en/articles/15424964-claude-fable-models-on-your-plan)
on Pro and declines direct requests for it before starting a session.

Codex may request cached web search by default. This route does not provide that service.
If Codex reports a cached search error, set `web_search = "disabled"` in the active
Codex configuration or pass `-c 'web_search="disabled"'` to Codex for this run.

**Native Code Mode defaults to off for new instances.** Enable it in the instance editor
or run `lg provider add claude-code --code-mode true`. Use `false` to turn it off.
The preview omitted the field when enabled. Previously verified instances without the
field keep the old behavior. Explicit choices are preserved.
This setting is independent of Liftgate's client tool optimizations. A supported model
can filter large results inside Claude's REPL. Small tasks may take longer. Older models
use ordinary mode. The dashboard shows the configured preference and the last accepted
session's model, CLI version and actual mode. If setup or consent is incomplete, run
the login command again.

Sign-in, status checks, new terminals and resumed conversations use the same private
`work` directory for that instance. Keep it separate from your projects. Each conversation
has its own terminal and session ID. Liftgate stores instructions and callback settings
in a private temporary directory outside `work` for that process. Each message gets
its own image directory. With `--restricted` in ordinary mode this directory is inside
the trusted `work` folder. In Code Mode it is outside. Liftgate deletes each image as
soon as the CLI acknowledges it and requests no extra directory access. Liftgate starts
terminals one at a time until the prompt appears. Ready sessions can run concurrently.

Responses and Messages receive text from official hooks. Workspace tools stay with
the calling client over loopback MCP. To receive one call at a time, set
`parallel_tool_calls` to `false` in Responses or `disable_parallel_tool_use` to `true`
in Messages tool choice. Return one result per call ID
in the current batch, in any order. A partial batch can be corrected while the original
session is waiting. Each batch can wait up to 9 minutes 45 seconds. Aim for nine
minutes or less to leave time for delivery. A new client tool batch and its matched
results each renew the response timer. Keepalives do not. A cancelled
or disconnected turn is discarded. Keep the conversation history for cold starts.
A restart loses pending calls and REPL state.

If another provider requested the tools, send the original user request, the
assistant's tool calls and one result for each call. Omit `previous_response_id`.
Messages and Responses can continue this completed batch in a fresh Claude Code
session. Liftgate passes the results as conversation history. It never dispatches
those calls again. New calls still go through the client's normal tool channel.
The last batch may contain up to 128 distinct calls. Missing, duplicate or
ambiguous replies and stale Liftgate MCP IDs still fail.

**Session recovery** distinguishes live tool results (P0), a matching live
prefix or verified native checkpoint (P1), a new session with imported history
(P2) and safe fallback (P3). The prefix belongs to the caller's normalized
messages and returned answer. It includes tool identities and results. Neither
an attachment placeholder nor a transport prompt becomes the caller's history.
A live or resumed session receives only the change.

On a cold start, Liftgate can split at a completed text answer followed by a
user message. It saves the older conversation and images as an archive block
and the actual last answer as the second record in a private JSONL export.
The official CLI opens the export using [`--resume <file> --fork-session`](https://code.claude.com/docs/en/cli-reference).
Liftgate checks the new session ID, project path and fork hook before submitting
the remaining messages. The archive retains the full catalog. The CLI discovers
active tools over MCP, so the pasted suffix carries calls and results without a
second copy of the tool schemas. The CLI owns its transcripts. A tool call,
a partial tool batch or reasoning without a final answer is not a boundary.

Long tool exchanges can make even this suffix slow to display. When the
structured suffix exceeds 32 KiB or the configured paste threshold, Liftgate
can put argument and result strings of at least 512 bytes in a data table in
the same archived user message. The submitted messages keep the user's text,
call IDs, error flags, attachments and order. Each reference names a table
entry by number, call ID and field. The data is already in the CLI context.
This step requires no file tool, extra model turn or new permission. The
original conversation still determines reuse and replay protection. The full
data and reference overhead count toward the context limit.

The default direct paste threshold is 128 KiB (adjustable from 16 to 1024 KiB).
The hard terminal limit is 1 MiB. If no safe boundary fits the threshold, a
short external tool history can be sent inline. Large histories without such
a boundary use a private read-only MCP reader with a one-use acknowledgement
after every fragment. Client tools stay locked until the final acknowledgement.
Reader steps stay private. Public summaries can resume only after the CLI records
the confirmed final cursor, its matching tool call and the successful receipt
in the same prompt. A missing receipt leaves transcript summaries off.
A scope mismatch, missing confirmation or insufficient model context stops
delivery. Only typed tool definitions, arguments, results and errors accompany
the messages. Authentication and opaque reasoning state are excluded.

The receipt shows the session reference, prefix and delta sizes, input bytes,
paste timings, Enter, visible suffix, exact hook acknowledgement and reader
calls. Missing confirmation never triggers another Enter. For the current
verified prompt, Liftgate enables public thinking summaries, forwards visible
summaries when available and streams body text from MessageDisplay. Stop or a
matching completed message can fill a missing suffix. Empty or opaque blocks
do not produce summaries. A summary may arrive as one block. The dashboard
retains sources and first-event timings, never the summary or answer.

Claude Code accepts up to 16 images and 24 MiB of encoded image data per turn.
Only its outgoing copy receives placeholders for older images, oldest first.
Required current attachments are preserved or rejected explicitly if lossless
repacking cannot bring them within budget. Later routes keep the original input.

Import files are private and deleted after acknowledgement. The dashboard shows
metadata and related Usage IDs. Operators can configure capacity and retention,
run collection or retire an inactive session. Loading, running and waiting
sessions remain protected during manual and automatic cleanup. By default,
idle sessions retire after 30 minutes. Failed files remain for 5 minutes and
retired metadata for 7 days.

Liftgate checks the CLI's sign-in before each turn, including tool results. A stored
response or item reference belongs to one instance, account and sign-in. After a
new Liftgate login or an account change, start a new conversation. When the CLI
withholds a stable identity, only independent turns without tools are available.

An expired `previous_response_id` fails even when you include the conversation. To start
a new conversation with your own copy, omit the ID and send the full messages without
item references. After an interrupted launch, Liftgate can try to resume again if the
native transcript still matches the last completed turn. When continuing a saved response,
repeating a request whose tool may have run returns 400. Check the tool's actual result
before sending a different follow-up. The recovery index (`liftgate-claude-resume.json`)
keeps three separate lists of up to 64 entries for 24 hours each. Ordinary first
turns, imported or multi-turn conversations, and tool replay guards have independent
limits. A burst of new requests cannot evict a restored conversation. On a fork,
the CLI may attach the same prompt ID to the archived user and the new input.
The gateway excludes the exact archived answer ID and waits for the live final
answer before sealing the checkpoint. A public summary alone cannot seal it.
Once a record expires or is lost, Liftgate cannot use it to detect a duplicate.
Closing a terminal or changing accounts does not delete conversation text. The gateway's
`continuations.json` keeps response history under its own size limit. Manage the CLI's
[local transcript retention](https://code.claude.com/docs/en/data-usage) separately.
The CLI manages sign-in and transcripts under the instance's `CLAUDE_CONFIG_DIR`
(`config`). Liftgate reads usage and public output only for matching sessions and prompts. It can use
`--resume` for a completed conversation once the original terminal has closed. A
session with an outstanding tool call must finish in its original terminal.
Quota windows appear when the status line reports them. An absent or stale window
means the balance is unknown.
Use the official CLI to manage the subscription. This provider accepts no API keys.

### CodeBuddy (WorkBuddy plans)

The `codebuddy` instance serves a WorkBuddy or CodeBuddy plan through the official
[CodeBuddy Code](https://www.codebuddy.ai/docs/cli/overview) CLI in its ACP mode
(`codebuddy --acp --strict-mcp-config`). Install `codebuddy` on the gateway
host, then:

```bash
lg provider login codebuddy --cli   # CodeBuddy's own sign-in, over ACP
lg cx -P codebuddy                  # Codex on the model the CLI has selected
```

- **Sign-in.** CodeBuddy Code has no login command: Liftgate signs it in over ACP
  (`authenticate`) and shows the sign-in page it answers with, in the dashboard or from
  `lg provider login codebuddy --cli` (`--codebuddy-site intl` for the international site, `iOA`
  for Tencent iOA; the Chinese site by default). The international option opens a waiting tab.
  Keep the dashboard dialog open while the CLI prepares the link. If the tab was blocked
  or closed, use the link in the dialog once it appears. The sign-in is kept in the instance's own
  `CODEBUDDY_CONFIG_DIR` and `HOME` (a new instance never shares the built-in one's account), and
  a session the CLI then opens confirms it. `CODEBUDDY_API_KEY` (from
  `lg provider login codebuddy`) works too.
- **Models.** The models the CLI lists when a session opens (at start-up, on a test and after
  a sign-in) are the instance's catalog, with the context window, vision and reasoning support
  it gives for each. `codebuddy-default` keeps whichever model the CLI has selected.
  If a harness requests an unlisted alias, the completed task reports the model used by the session.
- **Tools.** The gateway registers its loopback MCP server `lg` in `session/new`.
  With client tools, the default launch uses `--tools 'WaitForMcpServers,NoDefer(mcp__lg__*)'`
  for [eager MCP discovery](https://www.codebuddy.ai/docs/cli/mcp). The gateway waits
  for `tools/list` before sending the first prompt. Permission is granted once per
  request for `mcp__lg__*` in the same session. CodeBuddy's workspace tools stay off.
  With no client tools the default is `--tools ""`. A printed invocation is never
  executed. After a text-only attempt Liftgate can ask once for a native tool call.
- **Limits and quota.** A refusal is typed: `6004` is a rate limit (`rate_limited`
  until its `resetAt`), or `quota_exhausted` when its quota says it is used up;
  `quotaExceed` is `quota_exhausted` until the cycle ends; `11140` (a restricted
  account) and `-32000` are `auth_failed`. CodeBuddy Code cannot read the remaining
  balance, so **Plan quota** shows the last quota a refusal reported and says the
  balance is not available.
- **Credits.** The credits each request spent (`usage_update`) are recorded beside the
  tokens and shown on the **Usage** page; they are not priced.

### Pi (`pi --mode rpc`)

The `pi` instance serves the models of whatever [Pi](https://pi.dev) is signed in to, through
Pi's own RPC mode. Install `pi` (1.9 or later) on the gateway host, then:

```bash
lg provider login pi --pi-provider anthropic   # Pi's own sign-in (`pi auth login anthropic`)
lg provider login pi-2 --driver pi_rpc --pi-provider deepseek --pi-api-key
lg cx -P pi                                    # Codex on Pi's models
```

- **Sign-in.** `--pi-provider` names one of the providers `pi auth login` lists (default
  `google-ai-ultra`); `--pi-api-key` saves a key at Pi's own prompt instead of an account sign-in,
  and `--no-browser` takes Pi's device-code or copy-code flow. In the dashboard, pick the
  provider from Pi's list. One instance can be signed in to several providers; its panel lists
  them, and **Disconnect** runs `pi auth logout` for one. The built-in `pi` uses your own Pi
  (`~/.pi/agent`); any other instance signs in in its own `PI_CODING_AGENT_DIR`, without the
  provider key variables of the gateway's environment.
- **Models.** The catalog is what Pi lists for the instance's sign-ins, Liftgate's own `agy`
  provider in Pi left out. A model several providers serve is listed under its bare id for the
  first subscription (as Pi's provider list ranks them) and as `<provider>/<id>` for the others.
  An instance that still has the driver's default models takes the best one its sign-ins serve.
  A bare id Pi does not list (a harness's own default) keeps the session's model; a
  `<provider>/<id>` it does not list is refused (`404 model_not_found`), never answered by
  another account's model.
- **Tools and prompt.** Pi's own tools, extensions, MCP servers, skills, prompt templates,
  context files and project files are off. A bridge extension Liftgate writes
  (`~/.liftgate/pi/liftgate-bridge.mjs`) registers the harness's tools and system prompt in the
  session; a tool call waits in Pi until the harness ran the tool.
- **Errors.** Each retry Pi starts is stopped before it sends anything, so a `429` comes back at
  once (your Pi settings are never changed). Pi reports failures as text, and they are classed
  from its wording (plan or balance used up, rate limit, context overflow, sign-in, unavailable)
  for routing and failover. A context overflow Pi recovers from by compacting is not an error.

### Oh My Pi (`omp --mode rpc`)

The `omp` instance serves the models of whatever
[Oh My Pi](https://github.com/can1357/oh-my-pi) is signed in to, through its RPC mode. Oh My Pi
is a fork of Pi that needs no Node.js, where Pi 1.9 needs Node.js 22.19 or later: when `pi`
cannot run on the gateway host, the sign-in says what the host has and gives the commands that
install either. Install `omp` (tested with Oh My Pi 19), then:

```bash
lg provider login omp                            # `omp login google-ai-ultra`
lg provider login omp-2 --driver omp_rpc --omp-provider openai-codex
lg cx -P omp                                     # Codex on Oh My Pi's models
```

- **Sign-in.** `--omp-provider` names one of the providers `omp login` lists (default
  `google-ai-ultra`); one that takes a key asks for it at Oh My Pi's own prompt, and
  `--no-browser` takes Codex's device-code sign-in. One instance can be signed in to several
  providers; its panel lists them, and **Disconnect** signs every account of one out. The
  built-in `omp` uses your own Oh My Pi (`~/.omp/agent`); any other instance signs in in its own
  `PI_CODING_AGENT_DIR`, without your profile, credential broker or the provider key variables
  of the gateway's environment.
- **Models and quota.** The catalog is what `omp models` lists for the instance's sign-ins,
  named and selected as for Pi. **Plan quota** shows what `omp usage` reports for each account, with account
  names masked; providers signed in to with a key report none.
- **Tools and prompt.** Oh My Pi's own tools, LSP, PTY, extensions, MCP servers, skills, rules,
  context files, title generation and prewalk are off; so are, for the run only (your `config.yml` is never
  written), its retries and model fallback, magic keywords, cache warming and idle compaction.
  The harness's tools are registered through the RPC itself (`set_host_tools`), and a tool call
  waits in Oh My Pi until the harness ran the tool; a bridge extension Liftgate writes
  (`~/.liftgate/omp/liftgate-bridge.mjs`) replaces the system prompt. A prompt reaches the model
  as text only: Oh My Pi runs no slash command from it, and an `@path` that could name a file
  outside the session's empty directory (`@/etc/hosts`, `@~/notes`, `@../x`) gets an invisible
  character before the `@`, so no file of the gateway's host is read into it (`@Override` and
  the like are left as they are). It still adds the date and its working directory before the
  first user message, and its provider client retries a `429` for about 15 seconds before
  reporting it. A signed-out instance fails a turn as a closed connection: **Test** says it is
  signed out.

**Readiness.** Each provider is `ready`, `missing_credentials` (its key source
resolves to nothing), or `disabled`. `lg provider`, `lg top` and the dashboard
show it; `lg top`'s `p` hotkey and the dashboard's "Make default" only offer
ready providers, and the dashboard warns when the default cannot serve requests.

## Choosing a provider per request

Every request is routed by a route graph, chosen in this order; the first match
wins:

1. **Explicit.** A launcher flag (`-P/--provider <spec>`), a `/p/<spec>/…` base
   URL, or an `x-liftgate-provider` header: an instance alone, or a graph
   (`route:<id>`).
2. **The session's own.** A session tuned with a graph of its own, or moved to
   another graph (`lg session`, the dashboard, an agent).
3. **The harness's.** The graph the harness is bound to (`lg route bind`).
4. **Default.** The default graph, which pools every instance you set up and
   sends each model to an instance that serves it. A model none serves goes to
   the preferred instance (`lg provider use <id>`).

Within a graph a session keeps the instance it started on, even if the rules
change meanwhile. Liftgate recognizes sessions from caller session ids (Codex
thread ids, Claude Code session metadata, OpenCode / Oh My Pi session headers,
`previous_response_id`, the first exchange for clients that send none, or a
launcher's scope) and keeps them in `~/.liftgate/session-affinity.json` for 7
days.

The dashboard's **Routing** view draws this live: each client, the gateway and
every instance, wired the way recent requests went, with the rule that chose
each request. Task telemetry reports that rule as `route`: `path`, `header`,
`session_pin`, `overlay`, `session`, `harness` or `default`, with the graph
(`route_graph`) and the trace (`route_trace`).

![The Routing view: clients, the gateway and instances, wired by recent requests (demo data).](assets/routing/overview.webp)

A `<spec>` is `<provider>`, `<provider>@<mode>` or `@<mode>`, where mode is
`optimized` or `passthrough`. `@passthrough` keeps the provider rule above and
only changes the optimization.

Liftgate never fails over between instances or models on its own: a `429` or
quota error from the chosen instance reaches the client as `429` on the model it
asked for. The one exception is a fallback you set up in a route graph.

### Route graphs

A route graph arranges instances. A **pool** puts them side by side: together
they offer every model any of them serves, and a model several serve is split
by weight (or taken in order, by load or by plan quota), each session staying on
the instance it got. A **chain** puts stages one below the other: when an
attempt fails before its first byte with an error class the next stage's
condition names (say `quota_exhausted`), the request moves down. Pools and
chains nest, and a graph can use another graph as a member or a stage
(`{"kind": "route", "route": "backup"}`), so one fallback serves many graphs.

Harness model menus name each model's instance (`Claude Opus 5.5 · Kiro Gateway`).
A model that instances share side by side is listed once per instance as
`model@instance`, so you can pick where it runs; picking one pins that instance,
which then takes no fallback. Every other model keeps its id, and a request for a
plain id is still shared out by weight. A graph's **Model menus** setting
(`catalog.listing`) can list every model once instead (`merged`) or both (`all`).

A **model group** offers several instances' models under one name: say
`claude-opus-5-5` on `anthropic` and `kiro` with weights 1 and 3, or a name of your
own for models the instances call differently. Only its members serve the name, and
`<group>@<instance>` picks one. Add groups under **Model groups** on a graph in the
dashboard, or with a `set_model_group` edit.

**A member can use its own model.** A pool takes instances of different providers.
Under **Model for requests**, choose **Always one** to send every request there with
that model, whichever one the client asked for. The same instance can come again with
another model, in the pool or in a later stage:

```bash
lg route add coding --member agy --member anthropic:claude-sonnet-5-6 \
  --fallback agy:claude-opus-5-5-high --fallback-on quota_exhausted,rate_limited \
  --select priority --commit
```

After a rate limit, a timeout or an overloaded upstream, only the model that failed
cools down, so the other place of the instance can take the request. A used-up quota
holds back every model that shares it.

**Accounts can take turns.** Add each account as an instance of its own. A fork is the
same account and shares its quota. Then start an empty graph with **Accounts in turn**,
or run:

```bash
lg route add turns --member agy --member agy-2 --member agy-3 \
  --select priority --max-online 3 --commit
lg cx -P route:turns
```

Requests use the first account until its quota runs out, then the next. A conversation
that moves takes its history along, but not the upstream cache, and stays where it is.
`--max-online` limits how many accounts have their CLI running. An account starts when
it is needed, and goes offline once its quota is used up and its turns have ended. At
the limit, an idle account makes room. When all are busy, new conversations join an
account that is online, and a conversation whose own account is offline waits up to
`queue_timeout_secs`. Requests that name an account (`/p/agy-2`) are not limited.
Some providers may treat frequent switching to get around a quota as abuse, so check
their terms first. The default graph never switches accounts.

```bash
lg route add coding --member agy=70 --member codex-app-server=30 --fallback anthropic --commit
lg route bind codex coding --commit      # Codex sessions use it; others keep the default
lg cx -P route:coding                    # or /p/route:coding/v1, or x-liftgate-provider: route:coding
lg route show coding                     # the graph as a tree, its models and bindings
lg route edit coding                     # the JSON in $EDITOR, staged in a draft
lg route diff && lg route commit -m "why"
lg route compare coding 3                # how a graph changed since revision 3
lg route fragment save claude-backup --from coding --node backup
lg route fragment paste claude-backup writing --axis vertical   # as a fallback stage
lg session rebind self anthropic --commit  # inside a launched harness: move this session
lg trace --follow                        # why each request went where it went
```

Edits go into a draft (a changeset) and change nothing until it is committed;
`--commit` does both. A commit reaches running sessions at their next user turn
(`--now`: their next request). Conditions take error classes: `quota_exhausted`,
`rate_limited`, `auth_failed`, `model_unavailable`, `context_overflow`,
`upstream_unavailable`, `timeout`, `connection`, `protocol`, `invalid_request`,
`slow_start` or `any`; the failed instance is passed over for an automatic
cooldown (quota until it resets, rate limits by `Retry-After`, …) that
`lg cooldown clear <instance>` ends early. After the first byte nothing moves.
The default graph takes in an instance you added, one with a stored key, or a
built-in that passed a test (`lg provider test`); a built-in that only finds a
key in your environment stays out until then. Graphs, bindings, revisions and
saved fragments are kept under `~/.liftgate/routing/`.

Agents can change routing too. To decide each of their changes yourself, turn on
**Agents' commits wait for me** under **Routing settings** (or
`lg route settings --agent-commits review`): an agent's commit then waits among
the uncommitted changes until you commit or drop it. Only you can turn it off.

The dashboard's **Routing** page edits the same graphs (stages, members,
conditions, copy and paste, drag and drop, graphs inside graphs, saved
fragments), shows which instance serves each model, harness bindings, sessions
and traces, and tells you when someone else commits. Agents read
`GET /api/guide` and can tune their own session through the REST API or MCP
(`--mcp` on `lg cx`, `lg cc`, `lg oc`, `lg omp`, `lg pi` and `lg dsh`); see
[api.md](api.md).

### Launchers

All launchers take the same two flags, scoped to that one session:

```bash
lg cx  -P openai                 # Codex CLI
lg cxa -P anthropic              # Codex App
lg cc  -P anthropic@passthrough  # Claude Code
lg cd  -P openai                 # Claude Desktop
lg oc  --provider gemini         # OpenCode
lg omp -P my-vllm --opt passthrough
lg pi  -P codex-app-server       # Pi
lg dsh -P grok-acp               # DeepSeek Harness
lg cx  -P grok-bot               # Codex CLI on Grok Bot (Cursor RPC)
lg cc  -P gemini-app             # Claude Code on the Gemini App web chat
```

`-P` is uppercase on purpose: lowercase `-p` always belongs to the harness
(Codex `--profile`, Claude Code, Oh My Pi and Pi `--print`, OpenCode
`--prompt`, DeepSeek Harness profile flags such as `lg dsh headless -p`).
The launcher fetches the provider's model catalog for the harness's model
picker and points the child at `/p/<spec>`, so global configs stay untouched.

### SDKs and other harnesses

```bash
export OPENAI_BASE_URL=http://127.0.0.1:8787/p/openai/v1      # OpenAI SDKs, Codex-style clients
export ANTHROPIC_BASE_URL=http://127.0.0.1:8787/p/anthropic   # Anthropic SDKs, Claude-style clients
```

Ingress and upstream protocols are independent: a Claude Code session can run
on OpenAI, and a Codex session on Anthropic or Gemini. When they match (OpenAI
Responses → `openai`, Anthropic Messages → `anthropic`) Liftgate uses an
isomorphic fast path.

## Managing providers

```bash
lg provider list|ls                               # table (default when no subcommand)
lg provider show|info <id>                        # details + routing snippets
lg provider add|set <id> [options]                # register or reconfigure
lg provider fork <id> [<new-id>] [--name N] [--use] # same account under another ID
lg provider login|key <id> [--env VAR] [--no-test]
lg provider logout <id>                           # forget the stored key
lg provider use|select <id>                       # default for new sessions
lg provider enable|disable <id>
lg provider test [<id> | --all]
lg provider models [<id>]
lg provider opt [optimized|passthrough] [--prompt-distillation BOOL ...]
lg provider remove|rm <id> [--purge]              # custom: delete (--purge: and its own sign-in directory); built-in: reset
```

Every subcommand accepts `--json`.

**Custom endpoints.** Any OpenAI Responses, Anthropic Messages or Gemini
compatible server works:

```bash
lg provider add my-vllm --driver openai --endpoint http://127.0.0.1:8000/v1 \
  -m qwen3-coder --clear-auth
lg provider add corp --driver anthropic --endpoint https://llm.corp.example \
  -m claude-sonnet-5-5 --api-key-env CORP_LLM_KEY --proxy http://127.0.0.1:7890
```

A `codex-app-server` instance takes an endpoint as well. Codex then sends the
instance's conversations to that OpenAI-compatible server, with the key you give
for it. A ChatGPT sign-in is for OpenAI only and never goes there. If the server
needs no key, give any text as one. When you change the address, give the key or
its variable again. The other CLI providers use the address of their CLI and
refuse one:

```bash
lg provider add corp-codex --driver codex-app-server \
  --endpoint https://llm.corp.example/v1 --api-key-stdin
```

Models: HTTP providers list the models their endpoint actually serves (discovered
at startup, after edits, and on `test`), so harness pickers stay accurate.

Hosted web search and URL fetch run on the selected provider, never the gateway. Custom endpoints must opt in to native web tools. Restrictions the upstream cannot enforce are rejected instead of silently dropped.

Useful `add` options: `--fast-model` / `--title-model` (auxiliary requests
such as titles and classifiers), `--bin` (executable of a stdio provider),
`--proxy <url|port|direct|inherit>`, `--opt <optimized|passthrough|inherit>`
(per-provider default), and `--use` (also make it the default). Custom
endpoints are treated conservatively: hosted web search and OpenAI freeform
custom tools are only assumed on the official hosts.

**Credentials.** Keys come from an environment variable read at request time
(`--api-key-env VAR`, or `login --env VAR`) or from the owner-only (`0600`)
vault `~/.liftgate/credentials.json` (`login`, or `add --api-key-stdin`). A new
instance never inherits another instance's key, login or variable: without key
options an added API instance waits for its own key (`lg provider login <id>`),
and only `fork` shares a sign-in. Keys never travel on a command line: `login`
prompts with hidden input on a terminal and reads standard input when piped:

```bash
printf %s "$OPENAI_API_KEY" | lg provider login openai
```

**Where the state lives.** Profiles, the default provider and the optimization
policy are in `~/.liftgate/providers.json` (unknown keys are preserved; a file
that does not parse is reported, never overwritten). With a local gateway
running, every change is hot-reloaded. Against a remote gateway (`lg remote
…`) the CLI reads through the gateway's API; `use` and `opt` apply remotely,
while profiles and keys must be edited on the gateway host.

**Plan quota.** Use `lg quota` or `lg quota --remote sg --refresh`. Smaller hosts use the official ACP `/usage` command when the session advertises it. See [resource settings](resources.md). For subscription providers (`agy`, `codex-app-server`,
`grok-acp`, `grok-bot`), the dashboard's **Usage** view shows, on its **Plan quota** tab, the plan
allowance that is left in each window (5-hour, weekly, billing period), when it resets, and any
credits. The gateway reads it through each CLI's own official interface and
login: `agy usage --json` (no model turn; signed out it fails instead of opening a sign-in, and an
isolated instance reads it in its own home),
`codex app-server` `account/rateLimits/read`, `grok usage --json` (Grok Build 2,
read with the instance's own `GROK_HOME`), `omp usage --json --redact` (a group per account
Oh My Pi is signed in to), and Grok Bot's
`DashboardService/GetSandUsageStatus`. On-demand answers are cached for a minute. CodeBuddy has no such
interface: it shows the last quota a refused request reported. API-key logins have no plan
quota and are not shown. The data is also available from
`GET /api/telemetry/quota` (see the [API reference](api.md)).

Under each meter the dashboard also says what is left in USD. The gateway keeps the
quota answers it reads as samples and sets how far a window fell between two of them
against what the instance's usage cost meanwhile at API prices, which gives what a
full window is worth (`GET /api/telemetry/quota/estimates`). The gateway
first uses periods when every call had a price. Once matching costs and quota drops
cover 3% of a window, the estimate appears. For example, $8 spent over a 20% drop
implies a $40 window, even if other periods include unpriced calls.
The gateway starts with the last 7 days of samples. It uses up to 14 days for a
meter if that yields an estimate or lets it use only fully priced periods.

If those samples fall short, the gateway includes periods with partial pricing and
flags the result as potentially low. A drop with no matching cost adds no evidence.
Using the same account outside Liftgate can still affect accuracy. Setting missing
prices under **Usage** recalculates the recorded costs and the estimate.

### Background reads and the Scheduler

The gateway keeps eligible quotas warm on its own, even with every dashboard
closed: it reads each one at startup (or when the profile is added) and then
every 300 seconds plus a random 0–30 seconds, failures included. Only profiles
that run the CLI's own command with default arguments and state directory
qualify; the rest are read on demand. Visible quota panels check the shared
cache every 30 seconds and when the tab becomes visible, which never starts a
CLI; manual refresh still reads at once, and on-demand profiles are read again
after a completed turn or a window reset. Set `LIFTGATE_QUOTA_WARMUP=0` before
starting the gateway to turn background reads off.

Open **Scheduler** to see each job's next run, last outcome and the latest 128
events. Quota warming, idle-session cleanup and auto-update share one timing
wheel.

- **Jobs.** One row per job: its schedule, its next run as a local time with a
  countdown, its last result (a failure's reason in full) and how long that run
  took. **Run now** queues one run at once and leaves the next scheduled one
  where it is; it is off for a paused job. Click a job to see its schedule and
  last result and to change its period, random delay or whether it runs, for
  that job alone or for its whole group (an override follows the job ID across
  restarts). Pausing stops future runs and lets a running one finish.
  **Scheduler settings** at the top right sets the wheel's tick, the first
  level's slots and how many jobs run at once. Settings persist in
  `scheduler.json`; quota answers and events stay in memory.
- **Auto-update.** Inherits the fleet interval (normally 30 minutes) plus up to
  30 seconds. An override may set 300–86400 seconds, the random delay and
  whether it runs; resetting it restores inheritance, and no wheel setting
  enables a disabled target. The first idle check waits 45 seconds and a busy
  retry 60, each plus a random delay. Active requests, sessions, clients and the
  quiet cooldown all defer an upgrade. Countdowns tell first checks, regular
  checks and busy retries apart; events show why a sweep was deferred and each
  target's result. Attempts, deferrals and confirmed target upgrades are counted
  separately since the gateway started, since one sweep may upgrade several
  targets or none.
- **Timeline.** The last 20 hours and the next 4 (or the last hour), one lane
  per job: a mark for each finished run coloured by its outcome, the running
  one, and the runs planned next (estimates, since each adds its own random
  delay). Failed runs in the window are listed below it with their reason.
  **Recent activity** lists results; **Failures** keeps only failures and
  **All** adds the wheel's own moves. Clicking a lane, a failure or an event
  opens that job in the table.

## Optimization modes

Liftgate rewrites harness traffic before forwarding it. The policy has five
switches:

| Switch | Optimized | Effect |
| --- | --- | --- |
| Prompt distillation | on | replaces 15–45 KB built-in harness prompts with compact contracts; project rules, environment and runtime signals stay |
| Tool virtualization | on | folds tool catalogs over the provider's budget into namespace hubs with gateway-local (0-RTT) search |
| Code Mode enhancements | on | heals Code Mode scripts (template literals, V4A patches) and steers batched orchestration |
| Strip billing noise | on | drops billing headers and terminal control noise |
| Media retention | on | forwards only the 10 most recent images (and other media) of a conversation; older ones become a one-line note |
| Spill | per provider | writes oversized tool output to `~/.liftgate/spills/` and keeps head and tail in context; automatic only where the provider has a per-turn limit (`agy`) |

On agy ACP, a custom policy with tool virtualization off keeps direct tool
names. Liftgate also offers read-only `search_client_tools`. Use
`{"names":["edit"]}` to inspect an active tool's input schema without reading
host files. The universal dispatcher stays off. Before forwarding calls, the
bridge rejects definite schema violations such as invalid array items, enum
values and string lengths, with the field path. The client remains
authoritative for unsupported constraints. Raw passthrough adds neither the
lookup nor the extra validation.

`passthrough` turns everything off and forwards the harness context verbatim
while still recording telemetry, which makes it easy to compare a harness's
raw behaviour with the optimized one. Any other combination shows as `custom`.

Set the global policy with `lg provider opt …`, the dashboard, or `O` in
`lg top`; a provider can carry its own default (`add --opt`); a session can
override both (`--opt`, `/p/<id>@<mode>`, or the `x-liftgate-optimization`
header). Changes never affect sessions already running.

## How providers differ under the hood

| | Stateful sessions (`agy`, `codex-app-server`, `grok-acp`, `claude-code`, `codebuddy`, `pi`, `grok-bot`, `gemini-app`) | HTTP APIs (`openai`, `anthropic`, `gemini`, custom) |
| --- | --- | --- |
| Process / transport | local CLIs: a supervised child in an isolated empty directory, one per sign-in for agy, Codex and Grok and one per session for the others; `grok-bot`: Connect RPC streams on `api2.cursor.sh`, one hidden bot per session; `gemini-app`: a page in your browser, one chat per request | none; pure-Rust HTTP/1.1, or `curl` reading its config (and the key) from stdin for HTTPS |
| Reuse | warm session pool; only the new turn or tool result is sent | the whole conversation is sent each time |
| `previous_response_id`, `item_reference` | conversations and output items are kept in memory and in `~/.liftgate/continuations.json` ([details](api.md#openai-responses)) | same |
| Tools | `agy` uses a [per-registration MCP name](harness-tools.md), Grok uses `lg__*`, Claude Code and CodeBuddy use `mcp__lg__*`; `codex`: dynamic tools; `pi`: tools of a bridge extension, unprefixed; `omp`: host tools of its RPC, unprefixed; `grok-bot`: a reverse desktop MCP server (`lg`); `gemini-app`: XML blocks in the conversation | native API tools, unprefixed |
| Gateway-local tools | tool-catalog search and spill reads answered without a model round-trip | same, as automatic 0-RTT continuation steps on one open client stream |
| Caching | session KV | implicit prefix caching; Anthropic `cache_control` breakpoints aligned automatically |
| Reasoning replay | in-session | Gemini thought signatures and Anthropic signed thinking replayed on tool continuations |

Each request records a three-stage summary — raw harness input, gateway
optimization, final upstream wire — shown on full-context captures in the
dashboard, and usage and cost are broken down per provider.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `401` / `missing_api_key` | `lg provider login <id>`, or export the variable from `lg provider show <id>` before `lg start` |
| `provider_disabled` | `lg provider enable <id>` |
| `lg cc -p …` became a provider | it does not anymore: `-p` passes through; use `-P` for providers |
| new sessions still use the old provider | expected for running sessions (sticky); start a new session |
| `providers.json is not valid provider state` | fix the JSON, or move the file away to start from defaults |
| a stdio provider fails to start | `lg provider test <id>` checks the executable; set it with `lg provider add <id> --bin <path>` |
