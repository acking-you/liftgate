# Architecture

Liftgate sits between coding harnesses and model providers. Clients send
OpenAI Responses, Chat Completions or Anthropic Messages requests. Liftgate normalizes them once,
routes each turn to a provider — Google Antigravity through the official
`agy acp` CLI, a stateful CLI agent (`codex app-server`, `grok`, `codebuddy`), Grok Bot
over Cursor's `aiserver.v1.GrokBotService` Connect RPC (`grok-bot`), the Gemini App web
chat (`gemini-app`), or a stateless platform HTTP API (OpenAI, Anthropic, Gemini, or a compatible endpoint) —
reshapes the context for that provider, and streams the answer back in the
format the client asked for. Contributor rules for this design are in
[AGENTS.md](../AGENTS.md); the user-facing view is the
[providers guide](providers.md).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/how-it-works-dark.svg">
  <img src="../assets/readme/how-it-works-light.svg" width="100%" alt="Clients send stateless HTTP to Liftgate, which translates, reuses warm sessions, streams events back, and talks JSON-RPC over stdio to one agy acp process per account; only agy holds the credentials for Google Antigravity.">
</picture>

## Why ACP

Many proxies scrape local OAuth tokens, patch closed binaries or spoof private
headers. Those break easily, can leak credentials and may violate the terms of
service. Liftgate does none of that:

- It talks to Antigravity only through `agy acp`, the JSON-RPC 2.0 over stdio
  interface the CLI ships for editors and IDEs.
- Login (`agy acp --login`), token refresh, quota and upstream TLS stay inside
  the `agy` process. Liftgate never reads credentials.
- No binary patching, no injected certificates, no private endpoints. Two
  documented exceptions have no public API or local CLI server. For `grok-bot`,
  Liftgate speaks `aiserver.v1.GrokBotService` (Connect RPC on
  `api2.cursor.sh`) as the Grok Bot desktop app does, with the app's sign-in on
  the built-in instance or Cursor's browser login stored in `credentials.json`.
  For `gemini-app` it works on the chat's own page in the person's browser, through an
  extension they allowed. The page makes every request and keeps the sign-in.

## The request path

At the HTTP edge, `liftgate-chat-completions` maps Chat messages and tools to
a typed Responses request. The server calls the same Responses turn in process,
with the same route and session headers. Collected responses become one Chat choice
before serialization. For streams, the adapter consumes complete events from
the local Responses renderer before HTTP framing, maps output indices to
contiguous tool indices and forwards only Chat deltas and terminal records.
The client drives the stream directly, so disconnects drop the Responses
receiver. Providers, routing and telemetry still see a Responses turn.
Optional tool constraints travel with the normalized turn so each routing
attempt can check provider support. The native Responses HTTP encoder preserves
the caller's selection, parallelism and strict schemas. The adapter checks
returned calls against the same declarations for both JSON and streaming.

### Route

Each request first picks its route graph: an explicit `/p/<spec>` base URL or
`x-liftgate-provider` header wins (an instance alone, or `route:<id>`), then the
session's own tuned graph, the graph the session was moved to, the graph its
harness is bound to, and the default graph, which pools every instance the
person set up. Sessions are recognized from session ids, thread ids,
`previous_response_id`, a first-exchange anchor or a launcher's scope
(`/l/<harness>/<launch>`), and kept in `session-affinity.json` for 7 days. A
graph is a tree of instance leaves: pools put members side by side (a model
several serve is split by weight, priority, load or quota, and a session sticks
to its member), chains put stages one below the other, each taking the failure
classes its condition names before the first byte. An instance can stand in several
places with a model of its own in each, and a pool can limit how many of its accounts
have their CLI running (`max_online`). `liftgate-routing` plans
each request, keeps sessions, cooldowns and traces, and changes the rules only
when a changeset is committed. The optimization policy resolves the same way
(`@<mode>` in the route, the `x-liftgate-optimization` header, the policy the
session started with, a node's or per-provider default, then the global
policy). Provider profiles live in `providers.json`, keys in the
`0600` `credentials.json` vault or environment variables, all owned by
`liftgate-provider-registry`. The resolver also reports which rule matched
(`ProviderRouteSource`); task telemetry carries it as `route`, so the
dashboard's Routing view explains each decision instead of inferring it.

Two provider families then diverge:

- **Stateful sessions** (`agy acp`, `codex app-server`, `grok agent stdio`,
  `codebuddy --acp` and `grok-bot`) keep warm upstream sessions and forward only the new turn
  (below). agy, Codex app-server and Grok run the sessions of one sign-in in one supervised
  child, the other local CLIs run one child per session; `grok-bot`
  runs each session on a hidden bot of its own over Connect RPC, with one
  transcript stream per instance, and serves the harness's tools to the bot as a
  reverse desktop MCP server (shell, files, messages and URL transfers off), or
  as XML tool calls in the bot's text where it cannot attach that server.
  `gemini-app` shares their pipeline but gets the whole history in a new chat for each
  request, and always uses XML.
- **Stateless HTTP APIs** (`/v1/responses`, `/v1/messages`,
  `streamGenerateContent`) receive the full conversation each step. Liftgate
  replays Gemini thought signatures and Anthropic signed thinking on tool
  continuations, puts the results of a step right behind its calls and in their
  order for both (`liftgate-wire-turns`), aligns Anthropic `cache_control`
  breakpoints, and answers gateway-local tool calls (tool search, `web_fetch`)
  as automatic 0-RTT continuation steps on the same client stream. Plain
  `http://` endpoints use a pure-Rust HTTP/1.1 client; `https://` goes through
  a supervised `curl` that reads its config, including the key, from stdin.
  Upstream bodies, chunks and SSE frames are size-bounded, and a stream that
  ends without its terminal event is an error, never a truncated success.

A request that names a response in `previous_response_id` gets the conversation
of that response in front and is then one like any other. Only messages at its
start that are the end of that conversation again, word for word, are left out.
An `item_reference` gives way to the message or call that it refers to, before
the request is normalized. `liftgate-response-history` keeps the conversations
and these items for both families, in memory and in `continuations.json`. Every
tool call ends a response, so the responses of a conversation share its
messages. A stateful provider goes on in the session that ended with the named
response, or in one with the same history, and otherwise starts a new session
from the history. A session that has gone on since then, or was stopped after
another question, is another branch. Where a call waits in it, only its result
goes there.

Every request records a three-stage summary — raw harness input, gateway
optimization, final upstream wire — for the dashboard's full-context captures.

### Translate

Each request is normalized into one ACP `session/prompt`: instructions,
multi-turn history, images and the client's tool definitions. OpenAI
`instructions` / `developer` / `system` items and Anthropic `system` prompts go
into the prompt as `<developer_instructions>` blocks rather than ACP's
system-prompt extension, which avoids upstream `429`s on large harness prompts
and keeps session hashes stable. Billing headers (`cch=...`) are stripped from prompts, while volatile
reminders (timestamps, token budgets, context-window counters) are preserved for
the model and normalized only during session hashing. The same goes for what
WrongStack, known by its system prompt, changes in messages it already sent: the
`[live_context]` blocks at the end of a user message or in one of their own, the
`<nextsteps>` in a reply, and the `[nextsteps_required]` question with its
answer. In any other conversation they are ordinary text. In an MCP
continuation the model gets only the blocks that changed, or all of them when
one is gone. Tool outputs scrub ANSI
escape sequences and carriage-return progress-bar overwrites on the wire while
persisting raw unmodified bytes on spill, and schema-aware argument coercion
unwraps JSON-stringified `array` / `object` tool fields and `null` envelopes.
Multimodal images inside both user turns and tool outputs (`view_image`, `Read`)
become native ACP image blocks by default (`vision_offload = false`). A step
suspended on an MCP call is cancelled for that, because agy saves a picture in
an MCP result as a file on the gateway and gives the model only its path. They can
optionally offload to a zero-history `-low`-effort ephemeral ACP sub-session on
warm `>=300k`-token coding sessions when `vision_offload` is enabled.

### Inference-only sessions

The gateway runs all sessions of an Antigravity instance in one `agy acp` process
([below](#agy-processes)). It sets `--include-default-customizations=false`
and uses an isolated empty directory, `mcpServers: []`, non-interactive
git/updater environment isolation (`GIT_TERMINAL_PROMPT=0`, `GIT_PAGER=cat`,
`AGY_FAST_AUTO_UPDATE=off`, `NO_UPDATE_NOTIFIER=1`), and explicit bridge rules
prohibiting internal host or plugin MCP tools (`call_mcp_tool`, `mcp_*`).
The client executes forwarded tools under its own permissions. Liftgate
serves `web_search` and `web_fetch` directly. The fetcher blocks private,
loopback and link-local addresses.

The CLIs load instructions, hooks and MCP servers from the directory they run
in. The default one is therefore the first `liftgate-cwd-<uid>[-n]` in the
temporary directory that belongs to the user and has nothing left in it (on
Windows `liftgate-empty-cwd[-n]`). On Linux an empty `.git` file there keeps agy
from also loading what anyone puts into `/tmp`.

agy's own main agent has commands, file tools, workflows and subagents that work
on the gateway host, and agy's permission rules do not hold all of them. Its
`browser` subagent reads the pages in the Chrome of the person there by itself,
and several others send the model any picture there that a prompt names. So the
gateway runs two main agents of its own, with only agy's web search and the
client's tools. Both are defined in the session folder (below). The general one,
`--agent=liftgate`, keeps the part of agy's prompt that lists the MCP servers.

agy says nothing when it does not find the agent that it is told to run, and
takes its own. So each installed agy first has to name both agents in `agy
agents`, asked for the session folder, and to accept the options that `agy acp`
gets. Otherwise the gateway opens no session, reads no quota and draws nothing
with it, and the error says to update agy. The gateway still starts, for the
other providers and for that update. The answer holds until the file of agy
changes. The gateway looks at it before each session, because an update starts
another process for it, and puts back what is missing in the folder. The folder and the
agent come last on the command line, so an instance's own arguments cannot
replace them.

A conversation stays with the agent it began with. Older gateways did not notice
when that was agy's own, so their conversations start over once from the
client's history.

In `auto` mode the built-in account can run both. A new conversation with a
declared shell and an editor or patch tool can start the
`--agent=liftgate-client` worker on demand. This agent excludes agy's default
components. If the empty catalog probe cannot connect, a new turn can fall back
to the general agent before sending a prompt.
Both workers share the process budget. Checkout, eviction and restoration track
the agent that owns each session. The client agent's prompt lists no MCP server,
so the first prompt of a session names the gateway's. In passthrough mode
nothing in the prompt describes the client's tools. These requests go to the
general agent, which lists them all, and the gateway marks up to 48 KB of them
for agy to declare with their full schemas. In a conversation that began with
the client agent they stay there while a call waits for its result, or if they
name only the last answer, because only that session has the history. The client
agent shows just the marked tools. Nothing shortens a tool result
to agy's limit there either. agy keeps one over 10 KB in a file on the gateway,
so the step is cancelled and the result goes on in a prompt, as a picture does.

Grok sessions run in `grok-sessions/` under the state root. Grok reads
permission rules from the folder a session runs in, and these deny its own
shell, file and web tools and every MCP server but `lg`. The gateway writes them
before each session, and refuses to open one if it cannot. What no rule covers
is asked for, and only a tool of `lg` is allowed.

The MCP servers that the user set up for a CLI stay out of the gateway's
sessions, and the CLI does not start them. Pi, Oh My Pi and CodeBuddy have an
option for that. Codex names its servers in `config/read`, and the thread's
settings switch each off, together with plugins. `grok inspect --json` names
Grok's, and the session's folder switches each off. Both are asked again for
every new session, because the settings can change while the process runs.

agy looks up MCP servers, plugins, rules, skills, hooks and permission rules in
`config` in its Gemini folder. The gateway starts it with a folder of its own
in `agy-sessions/` under the state root, as `--gemini-dir`. There
`antigravity-cli` links to the data in the instance's Gemini folder, also in
one that the user chose, so the settings, conversations and sign-in file stay.
Instances on the same data share a folder. An empty `config/.migrated`
keeps agy from copying what its older versions left there into `config`. The
two agents are in `config/agents/`. The folder's rules deny commands and file
tools to any other agent, such as the one that draws. agy tells the model so and
the turn goes on. agy's workflows are Python scripts that these rules do not
always cover, so in sessions `ANTIGRAVITY_PYTHON` also names an interpreter that
does not exist. Plan quota reads and image drawing use the same folder.

The gateway answers what agy still asks for. For an active prompt it selects
`allow_once` for each call to the prompt's registered MCP server, which itself
rejects a tool that the client does not have, and for agy's own web tools. The
client agent gets those only if the prompt enables them. Other requests are
cancelled, which ends the turn. The client still decides whether a forwarded
tool can run. Both normal session restore and compaction require the recorded
main agent profile to match the live backend.

The official agy 1.6.1 ACP client can append a second literal `/compact` to
the end of a request when a standalone token appears in a text block, even
inside replayed history. On this handshake version only, the stdio encoder
splits the token between adjacent text blocks. The CLI scans each block for
commands and concatenates the text without separators. The bytes, canonical
history, cache keys and logical prompt capture stay unchanged.

### agy processes

One process runs the sessions of an instance, the built-in account up to two: one
for each of its main agents. A session takes about 10 to 30 MiB there. With a process
of its own it took more than 100. A process does not take new sessions forever.
The next one opens in another process when this one

- has run for 30 minutes, so that settings and sign-ins changed outside Liftgate
  reach new conversations,
- has grown to 512 MiB, or twice `agy_heap_mib` where that is set, because agy keeps
  memory of sessions that it has closed,
- is not the installed agy any more, or was refused as signed out.

Open sessions stay in their process, which ends with the last of them. At most two
earlier processes keep idle sessions. Those of older ones close, and the next turn
resumes each in the current process. The same happens to the idle sessions of a
process that died and, after a new sign-in, to those of the previous account. Where
`max_workers` leaves no room for a second process, the one that runs goes on until
nothing uses it and then makes way.

A turn that runs when its process dies fails, and nothing is sent twice. With
`process_per_session=true` every session has a process of its own again, so a crash
stops only one.

### Session reuse

HTTP clients resend the whole conversation every turn. Liftgate hashes the
normalized message prefix and looks it up in `SessionPool`, a bounded LRU of
warm ACP sessions (`--max-idle-sessions`, up to 64 by default, with KV-cache warmth
telemetry across `<60s` hot / `1–5m` warm / `>=5m` cold tiers). The scheduler
reaps idle sessions after 90 seconds, 5 minutes or 45 minutes by capacity.
A parked process restarts on demand. Suspended tool calls keep their process. On a hit it sends only
the new turn or tool results (plus an incremental `<client_tools_update>` if
tools changed, or `session/set_model` if effort/model changed). Local `/compact`
summarization turns match the warm coding session via a dialogue hash and retire
it cleanly afterward.

After an idle reap or restart, agy's saved tool calls still name the old
MCP server. The restart ledger records whether the session called a tool
there. If it did, an optimized turn with client tools opens a new ACP session
from the client's history, as long as that holds at most about 128 KB of
text. This costs a cold prompt but keeps the old name out of the model's tool
history. Like any replay it sums up earlier patches and omits older images.
A longer history could lose most of its early turns, so it still uses
`session/resume`, and the prompt names the live server. So do sessions
without calls. Passthrough, compaction and scoped Pi branches keep their own
recovery paths.

Grok Bot, Grok ACP, CodeBuddy, Codex app-server, Pi and Oh My Pi find a session
by a separate hash of the history, kept in memory only. It covers tool results
and images in full and drops clocks and counters from message text. The
arguments of earlier calls are left out, because a harness may edit its own
copy: Claude Code fills in defaults and trims what it writes.

A CLI session must also hold the client's current tools. When a definition
changed between turns, the next turn starts a new session with the whole
history. When tools change while a call is open, Pi and Oh My Pi take the new
list. Grok and CodeBuddy keep theirs and reach an added tool through
`call_client_tool`. Codex reads its tools only when a thread starts, so the
conversation moves to a new session, unless its tools are folded and it has
that dispatcher too. An added MCP tool often changes the instructions as well,
because they name each group of tools with its size. Then the conversation
moves on any CLI. The session that waited for the call's result ends at once.
The scheduler ends the others after 45 minutes without use.

One Codex app-server or Grok process serves all conversations of a provider
instance. Each runs in a thread or ACP session of its own, and its messages are
sorted by that id. A running CLI keeps the account it started with, so a new
sign-in gets a new process. A process takes new conversations for 30 minutes,
or until its program file changes or the provider refuses its sign-in or quota.
The conversations it has go on in it. If it dies, hangs or loses its sign-in, they
move to a new one. When a client leaves in the middle of a turn, only its session
ends. So does a session with more than 8 MiB of unread messages, because it would
hold up the others. An ACP agent must advertise `sessionCapabilities.close` for
this, so an older Grok still gets a process per conversation. CodeBuddy, Pi and
Oh My Pi do too: CodeBuddy stops answering a session once another one opens, and
the other two have one session at a time.

Pi converts a hidden `custom` item into ordinary user text. The managed
extension records how the saved conversation ends and looks for the same
messages in the final Responses input. It marks up to four text items that
follow them, including those that other extensions add in
`context_with_system`. If another extension changed those messages, it only
trusts items it saw itself. After the first marked item the AGY session is
private to that Pi process, session and tree branch.

The pool checks the immediate predecessor under its lock. The provider,
model, client session keys, settings, remaining canonical messages and
pending call IDs must agree. Only the marked items can disappear, and only
all at once. A changed notice, replayed step, ambiguous match or missing
proof starts cold. Branch metadata stays out of model input and the restart
ledger. The gateway keeps bounded per-message digests in memory for this
check. It also remembers the last 16 completed branches, so `session/resume`
can restore one whose worker was closed. A gateway restart forgets them, and
the next turn starts cold.

A low-cache cold start needs a prior assistant message to qualify as a
mid-conversation rebuild. Its optional `cache_miss` object reports the
prior session state, pending-call flag, zero-based first differing message
and role, notice change and reason for declining reuse. Unknown evidence
stays unknown. These fields contain no text or identifiers.

Liftgate sends exactly one ACP prompt per client step, with a `176,000`-byte
text budget below Antigravity's `191,579`-byte single-turn `session/prompt`
truncation boundary and zero synthetic replay turns. Whenever any payload
(tool output, pasted log, tool call arguments, developer/system instructions,
client tool schemas, cold-history turns, or `web_fetch` page) requires
truncation or omission, `SpillStore` atomically writes 100% of the lossless
original content to a content-addressed file under `~/.liftgate/spills/`
before applying water-filling Head+Tail line truncation (~55% head, ~45% tail,
plus inline extraction of buried compiler/test failure diagnostics from omitted
middle sections on tool outputs)
and embeds the exact local file path and omitted line range in the notice,
while leaving smaller sibling tool results untouched and keeping the canonical
`SessionPool` prefix hash intact for subsequent warm turns.

The MCP reply limit is separate. With spill enabled, all text blocks in one
AGY `tools/call` reply share 9,600 bytes, including tool updates and follow-up
text. A macOS probe against the official `agy acp` 1.6.1 CLI recovered three
random markers at the start, middle and end of a 10,240-byte result. At
10,241 bytes it recovered none. Splitting 11,500 bytes across two blocks also
lost the markers. These measurements describe the model-visible text on
that macOS build. Other platforms and CLI versions need their own probe.

`output_spilled` tracks individual tool outputs shortened on the wire. File
counters count only newly created files. A single batch file can account for
multiple shortened replies, a reused file adds zero, and re-archiving old
tool output counts as history without changing the original live call.

Grok Bot, Grok ACP, CodeBuddy, Codex app-server, Pi and Oh My Pi can also
receive a large replay on a cold connection or an unusually large delta on
a warm one. (Gemini App is sent the whole history each time, as an API is, and reports its
size, so that the harness compacts it.) With spill enabled and a local reader available, the gateway
writes the rendered text of those messages to `spills/history/` when it
exceeds 32 messages or 96 KiB. Grok Bot first reserves space for its system
instructions, tool catalog and any pending replies. The prompt keeps up to
16 recent messages or both ends of one oversized message. What the user said
before those comes first, newest messages preferred, in up to a quarter of the
space. An outstanding native tool round keeps each reply in its original slot
with its call id. Images travel separately under the existing media policy.
For Grok ACP a prompt over 96 KiB is shortened in passthrough mode and without
client tools as well, and so is a tool result over 40,000 bytes. Grok would put
anything longer into a file, and its session rules keep files from the model.

The gateway serves `read_context_spill` locally. It can search for a message
number or keyword and page by line or byte offset. Each live session retains
at most 64 references issued to it. A missing file, a reference belonging to
another session or an unreadable path returns a local tool error. A failed
write stops the turn before any mention of a nonexistent file can be sent.
Routing traces record sizes, limits, reason and outcome without saving file
paths, tool arguments or message content.

When a genuine context-window overflow occurs, Liftgate returns the
standard reactive-compaction wire format expected by each client (`code:
"context_length_exceeded"` / `param: "input"` on OpenAI `/v1/responses` and
`prompt is too long: N tokens > M maximum` on Anthropic `/v1/messages`, across
both HTTP `400` and SSE failure frames).

Model metadata and generated client settings use empirically verified context
and auto-compact limits: Gemini `500k / 425k`, Claude `200k / 170k`, and GPT-OSS
`128k / 110k`. Codex uses per-model catalog entries, and Claude Code uses
per-model `autoCompactWindow` settings. Canonical Claude aliases shared by
Claude models or the launch model take the smallest limit. Claude Code caps that
setting at the window of the profile a model borrows, so third-party models that
compact past 200k never borrow a 200k profile. Upstream `agy acp` enforces an
internal post-turn auto-compaction cliff at `524,288` tokens (`50%` of the
`1,048,576`-token `usage_update` window) on Gemini sessions; keeping the
client window at `500k / 425k` triggers client `/compact` cleanly on the warm
session before upstream compaction wipes context. If `UsageUpdate` still
detects post-turn upstream compaction, Liftgate delivers the current response
and retires the session afterward. See [context configuration](usage.md#context-windows).

### Streaming

ACP `session/update` notifications (`agent_thought_chunk`,
`agent_message_chunk`, tool calls) become OpenAI Responses or Anthropic
Messages SSE events frame by frame. `agy` retry banners are filtered out of the
text.

### Model routing

- **Transparent rate-limit errors (no silent downgrade).** When `agy` reports
  an upstream `429 RESOURCE_EXHAUSTED` or quota error, Liftgate aborts `agy`'s
  retry wait at once and returns HTTP `429` (`rate_limit_error`) / SSE failure
  directly on the exact model you requested, never silently switching models.
- **Background requests.** Titles and topics use `gemini-4-hydrogen-low` by default.
  In `lg tui`, press `3` for Models, highlight a model, and press `t` to use it
  for subsequent titles. Classifiers, web search sub-requests, and away recaps
  use the fast model selector, which skips Gemini 3.8 Flash. All run in short-lived sessions.
- **Defaults.** An unknown or generic model name maps to `--default-model`.

## Process supervision

Liftgate owns every child it starts: `agy acp`, `codex app-server`, `grok`, `codebuddy`,
and the `curl` transport. On Windows they run in a Job Object with
`KILL_ON_JOB_CLOSE`; on Unix in their own process group, killed with `killpg`,
plus `PR_SET_PDEATHSIG` on Linux. A panic hook cleans up too, so closing or
crashing the gateway never leaves children behind. Stateful agents run in the
same isolated empty directory as `agy` sessions, never in the gateway's own
working directory.

## Image generation

The image catalog projects the same route graph onto image-capable
instances. A generation is an auxiliary operation. It preserves the coding
session's affinity and never retries a billable call. A hosted Responses
image stays on the planner's instance. The planner releases its worker
before image generation starts, including on single-worker machines.

To add a provider, implement `ImageProvider` with its public model ids,
compatibility aliases and one asynchronous generation operation. Register
the driver and its eligibility, preparation and error mapping in
`liftgate-server/src/provider_runtime/images.rs`. The generic runner owns
batching and bounded pixel processing. HTTP, Responses and MCP share the
same request validation and renderer.

In Antigravity App 2.42.0, the Electron entry point (`dist/main.js`)
starts and monitors the language server and loads the Hub. The Hub UI
served by agy 1.6.1 recognizes the `image-generator` subagent and renders
`generateImage` using the prompt, model name and returned media. These are
display fields. Google [describes Nano Banana as a built-in subagent](https://antigravity.google/blog/nano-banana-3/).
Liftgate does not depend on the app bundle or its UI protocol.

With agy, the official [headless CLI](https://antigravity.google/docs/cli/headless/)
receives the prompt on stdin in a private workspace. Only newly written
raster files under the conversation identified by both structured CLI
events are eligible. Model text never identifies a file to read. agy's drawing
tool would open any picture on the host that a prompt names. A hook in the
workspace therefore asks the gateway's binary about each call. It allows the
request's references, the pictures that agy drew for it and the
`image-generator` subagent. Before 1.5.30 agy did not follow what a hook answers
for these calls, so the gateway does not draw with an older one. The stdio
client independently chooses the local result filename.

## Provider activity and transcript delivery

The provider codecs report the start, progress and outcome of hosted tools through `liftgate-provider-activity`. It projects bounded display fields from provider events. The server keys ledger updates by turn and provider operation id, so a repeated completion can supply missing sources without adding a second call. Web events share their existing wire item across updates. An unfinished hosted tool ends with its turn and cannot wait for a client reply.

Grok Bot tracks transcript creation order separately from the watch update cursor. An early settlement with missing text or an unresolved simulated call triggers bounded reads of the same bot's recent transcript. The driver reconciles message ids and preview text before passing the final tool suffix to the nonce-framed parser. It never replays a user prompt to recover missing output.

Gemini App is a page in the person's browser. `liftgate-browser-bridge` gives the
gateway a way to it: an extension cannot be called, so it asks for jobs over
`POST /api/browser/next`, held open for 20 seconds, and reports on them over
`POST /api/browser/report`, both with the key the dashboard paired it with. A job names a
site, a function of that site's script in `extension/sites` and its arguments. What it
reports streams back to the caller, and a caller that goes away stops the script. The
bridge knows no site, so another website needs a script and a provider, not another
bridge. The gateway keeps the extension's files in its state directory. An extension that
runs other ones loads these.

One browser works for a gateway. The dashboard gets a new key each time it pairs, the
browser asks the person, and the first request with that key puts it in place of the one
before. A request and a job end with the pairing they began under, so nothing of theirs
goes to another one. Browsers end and start the extension's script as they see fit: each
run names itself, and what an earlier one had in hand fails at once instead of waiting.

The script writes the message, picks the model and shows the answer as Markdown blocks
again and again, the last of which may still change. The provider gives out what is
settled and keeps the calls for the end. Each request is a chat of its own with the whole
history, so no session has to be recognized. The script sends a message once more when the
page gives it back, and opens a chat again when nothing on it moves for a minute: the
server may have the answer by then. When a page gets stuck before an answer began, the
provider sends the message once more on a fresh one.

A site has one page and one job at a time. How often the chat is used is up to the
provider's `pace`, which all sessions share: a first-come line, a pause after each message
that triples with every failure in a row, and an allowance that refills slowly. Messages a
harness can do without are refused while little of it is left. Google's check for a person
stops all of them until a test of the instance passes, and the allowance is then spent.

Antigravity, Grok Bot and Gemini App share the XML fallback instructions, nonce-delimited
parser, argument checks, duplicate detection and recovery policy. A reply
can contain multiple calls. Only declared custom tools accept literal
`exec` scripts or V4A `apply_patch` bodies. A function of the same name
keeps its object arguments. Recovery can supply a missing outer JSON brace
only when the argument object is already complete and unambiguous.

Antigravity streams tool starts and custom input. At clean EOF it can also
recover an object without the closing XML tag. An unrecoverable tail can
be dropped only after an earlier call completed and before the tail's start
reached the client. An open client item or a malformed closed block fails
the turn.

After a repair or a dropped tail, the ACP transcript differs from the
client's reply. Liftgate retires that worker. The next request starts a new
session from the conversation as the client has it.

Grok Bot and Gemini App wait for the closing tag and validate the entire batch before
releasing client calls. Both run behind the turn contract of `liftgate-provider-chat`,
which also lists the harness's tools, resolves calls and renders history as message
text. A delivered envelope repair retires that bot. The same bot can correct one rejected
batch after the transcript settles. Gemini App asks in another chat that carries the
first one. If a settled Grok Bot
reply still fails validation and has released no client call, a retry can match the
original input or the input with the streamed assistant text appended. An interrupted
run or a run with outstanding calls cannot use this shortcut.

## Dashboard assistant

Browser chat uses the normal Responses endpoint. The optional assistant uses a
separate local control route, `POST /api/assistant`, only on a loopback listener
with the embedded dashboard's exact origin, client header and normal gateway
authentication. The assistant endpoint is excluded from the MCP catalog.

The embedded CLI supplies the executable, listener address and state root. After
explicit enablement the gateway runs up to four topics concurrently, with one
supervised native process group per topic. It starts the optimized `lg cx`,
`lg pi`, `lg omp` or `lg oc` launcher in `<state root>/assistant/workspace`.
Native bypass permits commands and file changes with the gateway account's
permissions, including outside this directory. A stop names a specific run.
Steering stops that run and starts a new turn on the same native segment once
the old group has been dropped. Neither action undoes completed work.

The gateway atomically records admission and completion in the owner-only
`assistant/topics.json`. Live progress is in memory. The dashboard uses a
revision and a progress cursor to reattach by long polling. Disconnects leave
jobs alone. After a gateway restart an unfinished turn appears interrupted
and commands are never replayed automatically. Topics migrate from IndexedDB
without replacing existing server records. Access consent, personal notes and
read-only session copies stay in the browser. Only enabled notes and selected
evidence accompany new messages. Images have generated names in the private
`assistant/images` directory. The native client receives its supported file
arguments. Continuing an interrupted request reuses its original attachments
without copying the files. Native clients can also retain their own copies.

A segment binds to the first client-reported session ID. Changing models keeps
the segment and launch scope. Switching harnesses creates a new segment on
confirmation. A missing binding for an established session fails explicitly.
The local MCP relay authenticates each client, forwards gateway operations as
an agent and honors routing's review policy. Its history tool reads a frozen
view of earlier messages in that topic. It excludes private notes and attachment
bodies. The routing ring retains the launch internally so failures can be
matched even before a new session has a binding.

Only **Create GitHub issue** on a reply or in Diagnostics sets `issue: "publish"`
on an authenticated native turn. The gateway checks this permission when
listing and invoking the private filing tool and before acknowledging the
submission. Normal messages, drafts and Continue never grant it. The assistant
investigates relevant requests and checks for similar reports. Its filing tool uses the
signed-in `gh` CLI for `acking-you/liftgate`. It checks for an exact duplicate,
creates the issue and attaches a Markdown issue artifact containing redacted
findings and selected diagnostic fields. It checks the returned issue and file
against GitHub. A lost response triggers a readback. A unique marker in the
issue body distinguishes a recovered submission from a title collision. The
gateway persists progress before each public write and saves returned links
even if verification fails. A storage failure stops the next write. The
filing tool is also absent when the source already has a submission.
The gateway's public MCP catalog has no assistant history or filing
operation.

See the [dashboard walkthrough](assistant-console.zh-CN.md).

## Workspace

| Path | Owns |
| --- | --- |
| `crates/liftgate-codemode-js` | zero-dependency Code Mode JavaScript healer (template literals, V4A patches) and the bare-V8 `btoa`/`atob` polyfill |
| `crates/liftgate-codex-output` | Codex `exec` and `wait` text boundaries, command result formatting and byte budgets for multi-item previews |
| `crates/liftgate-prompt-compact` | structural prompt and XML skills/docs catalog compaction |
| `crates/liftgate-ts-sdk-compact` | lossless TypeScript tool declaration compaction |
| `crates/liftgate-v4a` | validation and repair shared by native and streamed patch tools |
| `crates/liftgate-desktop-catalog` | immutable Claude Desktop slot plans, picker metadata and gateway profile generation |
| `crates/liftgate-acp-banners` | streaming ACP banner classification for direct and suspended turns |
| `crates/liftgate-process-group` | shared child-process supervision on Unix and Windows |
| `crates/liftgate-spill` | bounded local spill files, session-scoped history references, search and paged reads |
| `crates/liftgate-http-transport` | bounded HTTP, SSE and binary transport shared by the native HTTP and Grok Bot providers |
| `crates/liftgate-provider-chat` | what the providers reached through a chat share, Grok Bot and Gemini App: the turn they run (request, events, session and error traits), the harness's tools in a chat, and history rendered as message text |
| `crates/liftgate-browser-bridge` | works with a web page in the person's browser through Liftgate's extension, whose files it holds: pairing, jobs and what they report. It knows no site; the scripts in `extension/sites` do |
| `crates/liftgate-provider-gemini-app` | the Gemini App runtime (`GeminiAppRuntime`): turns on the chat's page, how its answers are read, the models it offers and the plan quota |
| `crates/liftgate-grok-bot-proto` | Grok Bot wire formats: the `aiserver.v1` messages liftgate uses (`prost`), Connect framing and errors, the desktop app's request headers, transcript and desktop MCP JSON; no async runtime, HTTP or I/O |
| `crates/liftgate-grok-bot-auth` | Grok Bot sign-in: the desktop app's `sand-secrets.json` (Chromium `safeStorage`; re-read, never refreshed), Cursor's browser PKCE login, the stored credential and the per-instance session cache that refreshes stored sessions |
| `crates/liftgate-provider-grok-bot` | the Grok Bot runtime (`GrokBotInstancePool`): a hidden bot per session, the transcript stream, the reverse desktop MCP tool bridge with its XML fallback, warm reuse by history prefix, the connection test and plan quota |
| `crates/liftgate-xml-tools` | shared XML instructions, call validation, delivery and recovery policy, and per-turn counters |
| `crates/liftgate-tool-parser` | streaming `<agy_tool_call>` parser and V4A `apply_patch` validator, unified-diff converter and repairer |
| `crates/liftgate-types` | protocol, wire, provider and config types (`ProviderCapabilities`, `OptimizationPolicy`, route specs): no async runtime, HTTP or I/O |
| `crates/liftgate-request-context` | what a harness sends with one request only, or takes out of a reply before it resends it (WrongStack's `[live_context]` and `<nextsteps>`); no dependencies |
| `crates/liftgate-tool-input` | bounded, read-only checks for nested client-tool arguments |
| `crates/liftgate-pi-replay` | branch-scoped recognition and exact replay checks for Pi context notices |
| `crates/liftgate-tool-virtualizer` | zero-cost, trait-driven (`HarnessToolProfile`) 3-tier tool virtualizer for loopback MCP (session-scoped names for agy) and native API tools, slack-slot backfill, 0-RTT search index and preflight validator: no async runtime, HTTP or I/O |
| `crates/liftgate-tool-failures` | tool-output failure classification, stable diagnostic categories, and bounded owner-only `tool-failures.jsonl` ledger |
| `crates/liftgate-usage-ledger` | per-model quarter-hour token usage ledger (`usage-ledger.json`) and historical USD price book (`model-pricing.json`) |
| `crates/liftgate-pending-calls` | the calls a JSON-RPC connection waits for, and the replies that come after their caller has gone; no I/O |
| `crates/liftgate-shared-processes` | CLI processes that run many sessions: when another one takes the new sessions (age, size, updated program, sign-in), and which process each open session is in; starting and ending them is the caller's side; no async runtime |
| `crates/liftgate-quota-groups` | which models draw on which plan-quota group, and the share left and reset time of one model's group; no async runtime or I/O |
| `crates/liftgate-quota-ledger` | plan-quota samples per instance meter (`quota-samples.json`) and the USD size of each quota window estimated from them against priced usage |
| `crates/liftgate-context-capture` | bounded full-context and failed-turn payload store (`context-captures/`) |
| `crates/liftgate-resumable-sessions` | bounded owner-only ledger of cleanly completed ACP sessions (`resumable-sessions.json`) resumable via `session/resume` across idle reaps, `agy` upgrades and gateway restarts; no async runtime or HTTP |
| `crates/liftgate-response-history` | what Responses clients name instead of sending it again: the conversations behind `previous_response_id` and the output items behind `item_reference`, bounded in memory, the recent ones in `continuations.json`; needs an async runtime only to write in the background |
| `crates/liftgate-media-retention` | outbound multimodal retention pass keeping the 10 most recent media parts without mutating stored/hashed history |
| `crates/liftgate-wire-turns` | the turns of a conversation as Anthropic and Gemini take them: one result for each tool call of a step, right behind its calls and in their order, then all else, with a line for what stood between two results; no async runtime, HTTP or I/O |
| `crates/liftgate-live-conversations` | bounded memory-only copy of watched turns (history, streamed answer and reasoning) behind the dashboard's Live page; nothing kept unless a page watches |
| `crates/liftgate-images` | Image provider contract, validated options, bounded raster processing and result encoding |
| `crates/liftgate-provider-agy-images` | Official Antigravity image subagent and conversation artifact selection |
| `crates/liftgate-response-images` | Hosted Responses image tool options, planner arguments, references and result items |
| `crates/liftgate-image-files` | Private local image storage and bounded reads of provider artifacts and saved references |
| `crates/liftgate-provider-instances` | Shared instance defaults, managed state paths, how each Antigravity instance signs in (`AgySignIn`: the user's own sign-in, one of its own in its home, or none) and official Antigravity argument policy. No registry, terminal, HTTP or async dependencies. |
| `crates/liftgate-agy-home` | The home of its own each isolated Antigravity instance runs in: `HOME` for every `agy` process; on macOS a keychain of its own, made that home's only and default keychain with `/usr/bin/security` and unlocked before every start; on Linux no D-Bus session bus; on Windows `USERPROFILE` and `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` so Windows Credential Manager is bypassed. agy then keeps the instance's sign-in apart from the user's. Also the Gemini folder that the gateway's sessions run with, which keeps the user's own setup and agy's own commands out of them. No async runtime or HTTP. |
| `crates/liftgate-agy-instances` | Revisioned, cancel-safe lifecycle pool for AGY backends. |
| `crates/liftgate-agy-catalogs` | the models each Antigravity instance last listed (`agy-catalogs.json`), which routing goes by until the instance runs again; no async runtime or HTTP |
| `crates/liftgate-provider-registry` | `providers.json`, the `0600` credential vault, instance resolution (with each instance's outbound proxy), which instances automatic pools take in, and thinking-signature stores, with typed errors and atomic writes: no async runtime or HTTP |
| `crates/liftgate-proxy-registry` | `proxies.json` (`0600`): saved outbound proxies, the default one, IDs made from names, edits that keep stored credentials, and the seed from the earlier single `agy_proxy` setting; no async runtime or HTTP |
| `crates/liftgate-route-graph` | the route graph model: instance leaves, pools, chains, transitions and error classes; compile, validation, diff, edit operations, fragments and route traces; no async runtime, HTTP or I/O |
| `crates/liftgate-online-accounts` | how many accounts of a pool have their local CLI running: turns in progress on each, and the step that makes room for another one (start, take an idle one offline, wait); what runs and how it ends is the gateway's side (`provider_runtime/online.rs`) |
| `crates/liftgate-route-orchestrator` | the per-request plan (pins, sticky bindings, preferred instance, weighted / priority / least-busy / quota picks, chain stages, failover along transitions) and instance cooldowns; no async runtime, HTTP or I/O |
| `crates/liftgate-routing` | the routing coordinator: graph choice, sessions, traces, cooldowns, and changesets that only a commit applies (conflict check, rebase, revisions); no async runtime or HTTP |
| `crates/liftgate-routing-store` | `routing/` on disk: graphs, bindings, revisions, commit history and config drafts, written atomically |
| `crates/liftgate-session-registry` | routing sessions (`ses_` ids, aliases, launch scope, per-graph routes) and `session-affinity.json` |
| `crates/liftgate-resource-budget` | machine and cgroup capacity, persisted overrides, worker slots and bounded request admission |
| `crates/liftgate-web-access` | HTTPS origin checks, machine identity, browser sessions and terminal pairing for the protected listener |
| `crates/liftgate-host-metrics` | coalesced host CPU, memory, swap, disk and network counters, sampled only on demand |
| `crates/liftgate-host-terminal` | short-lived operator grants, device-bound service account shells, bounded output and cleanup over the existing PTY adapter |
| `crates/liftgate-remotes` | named remote profiles and endpoint-scoped device credentials |
| `crates/liftgate-state-file` | lenient and strict JSON state reads, owner-only atomic writes and owner-only directories |
| `crates/liftgate-api-catalog` | every HTTP operation declared once; the agent guide, OpenAPI document, `llms.txt` and MCP tools are generated from it |
| `crates/liftgate-assistant` | Local dashboard client discovery, native launcher supervision and turn-scoped MCP relay |
| `crates/liftgate-assistant-workspace` | Gateway-owned topics, job admission, private images and paged topic history |
| `crates/liftgate-assistant-issues` | Redaction, supervised GitHub CLI writes and issue artifact verification |
| `crates/liftgate-assistant-sessions` | Persistent workspace and validated native session bindings, with owner-only storage |
| `crates/liftgate-assistant-inspection` | Correlation of gateway incidents, image signature checks and JSON result pages |
| `crates/liftgate-mcp-gateway` | MCP JSON-RPC for `POST /mcp` and `lg mcp`: tools are the operations of the catalog, run through the gateway's own router |
| `crates/liftgate-provider-stateful` | cross-platform process-tree supervision (`job.rs`), `StdioRpcPeer` (JSON-RPC 2.0 and Pi's and Oh My Pi's JSONL records), the stateful session pool, the processes that the sessions of one sign-in share, the rules that keep Grok's own tools off the host, the `codex app-server` dialect, the `grok` / `codebuddy` ACP dialects (with CodeBuddy's quota refusals and credits) the `pi --mode rpc` dialect (its bridge sync, suspended tool calls and failures classed from Pi's wording) and the `omp --mode rpc` dialect, which streams as Pi does and takes the caller's tools as host tools |
| `crates/liftgate-pi-catalog` | the providers `pi auth login` signs in to, which listed Pi model serves a requested id (never Liftgate's own `agy` provider in Pi), and the bridge extension a Pi session loads; no async runtime, HTTP or I/O |
| `crates/liftgate-omp-catalog` | what Oh My Pi (`omp --mode rpc`) has beyond Pi, which it is a fork of: the providers `omp login` signs in to, how its models rank, and the bridge extension and settings overlay its sessions start with; no async runtime, HTTP or I/O |
| `crates/liftgate-pi-setup` | whether the host can run `pi` (1.9 or later, on Node.js 22.19 or later) and `omp`, and the commands that install them, for sign-in errors and the dashboard |
| `crates/liftgate-cli-install` | the official install commands of `codex`, `grok`, `codebuddy`, `pi` and `omp`, which of them the host can run, and the one supervised install the dashboard starts (progress, cancel, Liftgate's proxy or the environment's) |
| `crates/liftgate-login-sessions` | dashboard sign-in sessions under `<state root>/logins/` (what the page shows, never an answer), cancel marks, and the bounded `metrics.json` ledger of how sign-ins went, secrets redacted |
| `crates/liftgate-headless-pty` | a child on a pseudo-terminal no window shows (`openpty`, Windows ConPTY), stopped with everything it started, its output bounded and decoded across reads |
| `crates/liftgate-login-runner` | a CLI's own sign-in run headless for the dashboard: links, device codes, menus and prompts parsed into the sign-in session, the page's answers typed back from memory, typed secrets scrubbed from what is kept, and the running sign-ins answers and cancels reach |
| `crates/liftgate-timing-wheel` | Dependency-free hierarchical index, generic reference wheel and one-shot callbacks. |
| `crates/liftgate-task-runner` | Async group callbacks and supervised Tokio workers. |
| `crates/liftgate-scheduler` | Recurring policies, FIFO dispatch, run tokens and bounded history over the timer index. |
| `crates/liftgate-provider-quota` | plan quota of stateful providers through their official CLIs (`agy usage --json`, `codex app-server` `account/rateLimits/read`, `grok usage --json`, `omp usage --json --redact`) and their sign-in checks (`codex login status`, `grok whoami`, `omp models`): zero-sized `QuotaSource` drivers dispatched by a one-byte enum, bounded supervised probes, pure parsers and a single-flight TTL cache that also keeps the quota a CodeBuddy refusal reported |
| `crates/liftgate-chat-completions` | Client-side Chat Completions request, response and SSE translation over Responses |
| `crates/liftgate-provider-http` | dual-mode HTTP/SSE transport and streaming codecs for OpenAI Responses, Anthropic Messages and Gemini |
| `crates/liftgate-harness` | synchronous per-harness client adapters (`claude`, `codex`, `opencode`, `omp`, `pi`, `dsh`), structure-preserving YAML/TOML/JSON editors, displaced-config ledger, invocation classifiers, and executable & Windows shim discovery: no async runtime, HTTP or server dependencies |
| `crates/liftgate-home-links` | links from the homes `lg cx` and `lg wb` run their harness in, and from the folder of agy sessions, to the user's own home (Windows: directory junctions): history directories created there when missing, other entries linked once they exist, a dangling link removed, and the home's id |
| `crates/liftgate-codex-home` | the private `CODEX_HOME` of `lg cx`, one per native home and endpoint: the native `config.toml` and `-p` profile without endpoint or login keys, the gateway's API-key `auth.json`, recorded project trust, and links (Windows: directory junctions) to the native history, skills and instructions; also which `-c` keys belong to the gateway |
| `crates/liftgate-workbuddy-home` | the persistent `WORKBUDDY_CONFIG_DIR` of `lg wb` / `lg wba`, one per build, native home and endpoint: links (Windows: directory junctions) to the native history, plans, skills, agents and instructions, its own settings, MCP config and approvals, and the `models.json` merge that keeps the gateway's OpenAI Responses entries current while the user's entries and edits survive; never reads CodeBuddy credentials |
| `crates/liftgate-package-manager` | ownership-verified Homebrew (`brew` Formulae and Casks) and Node (`npm`, `pnpm`, `bun`, including plain-text `cmd-shim` unwrapping) fallback chains for coding harnesses; no async runtime or HTTP |
| `crates/liftgate-auto-update` | zero-session-gated update sweeps, `auto-update-state.json` ledger and supervised harness updaters |
| `crates/liftgate-auto-update-tui` | the Ratatui Auto-Update Manager screen |
| `crates/liftgate-server` | HTTP/SSE routes, provider-aware turn runners (`provider_runtime.rs`), ACP transport, `SessionPool`, `web_fetch`, telemetry (tool I/O ring buffer, session tool catalog, full-context capture, per-provider usage) |
| `crates/liftgate-config-defaults` | gateway defaults and bounds shared by CLI flags and configuration validation |
| `crates/liftgate-session-aliases` | native resume, continue and fork argument rewriting shared by the CLI parser and harness adapters |
| `crates/liftgate-executable-path` | cross-platform executable detection, PATH expansion, canonicalization and Antigravity and Pi discovery |
| `crates/liftgate-proxy-env` | outbound proxy variable names and NO_PROXY merging for loopback and gateway endpoints |
| `crates/liftgate-display-format` | terminal formatting for sizes, durations, token counts, timestamps and progress bars |
| `crates/liftgate-transfer-progress` | installation progress snapshots, sampled download rates and ETA |
| `crates/liftgate-cli-args` | command-line grammar for `lg` and `liftgate`, harness argument forwarding, help and shell completions |
| `crates/liftgate-core` | shared control plane: daemon lifecycle, embedded `web/dist`, gateway client, `lg provider`, `agy` & proxy manager, zero-side-effect CLI/GUI launchers, terminal spawner, non-destructive `config` sync, verified self-upgrade |
| `crates/liftgate-tui` | shared CLI command dispatcher, interactive `ratatui` cockpit TUI, and live `lg top` view |
| `crates/liftgate` | thin `[[bin]]` entrypoints `liftgate` and `lg` delegating to `liftgate-tui` |
| `web/` | the dashboard (Bun, Vite, React 19, Tailwind CSS v4, Radix Dialog), embedded into release builds via `crates/liftgate-core/build.rs` |

Dependencies point one way:

```text
liftgate                   -> liftgate-tui -> liftgate-core, liftgate-auto-update-tui
liftgate-auto-update-tui   -> liftgate-auto-update
liftgate-core              -> liftgate-cli-args, liftgate-server, liftgate-harness, liftgate-auto-update
liftgate-core, liftgate-harness -> liftgate-codex-home -> liftgate-home-links -> liftgate-state-file
liftgate-core              -> liftgate-workbuddy-home -> liftgate-home-links -> liftgate-state-file
liftgate-tui               -> liftgate-cli-args
liftgate-cli-args          -> liftgate-session-aliases, liftgate-config-defaults
liftgate-types             -> liftgate-config-defaults
liftgate-harness           -> liftgate-session-aliases
liftgate-core, liftgate-server, liftgate-harness -> liftgate-executable-path, liftgate-proxy-env
liftgate-http-transport    -> liftgate-proxy-env
liftgate-core, liftgate-tui, liftgate-auto-update-tui -> liftgate-display-format
liftgate-core, liftgate-tui -> liftgate-transfer-progress
liftgate-auto-update       -> liftgate-harness, liftgate-package-manager
liftgate-package-manager   -> liftgate-executable-path, liftgate-types
liftgate-server            -> liftgate-chat-completions -> liftgate-types
liftgate-server            -> liftgate-provider-registry, liftgate-provider-http,
                              liftgate-provider-grok-bot, liftgate-provider-gemini-app,
                              liftgate-provider-chat, liftgate-provider-quota,
                              liftgate-task-runner, liftgate-scheduler, liftgate-provider-stateful,
                              liftgate-tool-virtualizer, liftgate-tool-failures,
                              liftgate-usage-ledger, liftgate-quota-ledger, liftgate-context-capture,
                              liftgate-media-retention, liftgate-live-conversations,
                              liftgate-response-history,
                              liftgate-login-runner, liftgate-pi-catalog,
                              liftgate-omp-catalog, liftgate-pi-setup, liftgate-cli-install,
                              liftgate-assistant
liftgate-assistant          -> liftgate-assistant-sessions, liftgate-assistant-inspection,
                              liftgate-assistant-workspace, liftgate-assistant-issues, liftgate-route-graph,
                              liftgate-harness, liftgate-mcp-gateway, liftgate-api-catalog,
                              liftgate-process-group, liftgate-state-file
liftgate-assistant-sessions -> liftgate-state-file
liftgate-assistant-workspace -> liftgate-assistant-sessions, liftgate-types, liftgate-state-file
liftgate-assistant-issues   -> liftgate-process-group
liftgate-assistant-inspection -> liftgate-types
liftgate-core              -> liftgate-login-runner, liftgate-pi-catalog, liftgate-omp-catalog,
                              liftgate-pi-setup, liftgate-provider-stateful
liftgate-login-runner      -> liftgate-headless-pty, liftgate-login-sessions, liftgate-state-file
liftgate-provider-stateful -> liftgate-pi-catalog, liftgate-omp-catalog
liftgate-omp-catalog       -> liftgate-pi-catalog
liftgate-pi-setup          -> liftgate-executable-path
liftgate-cli-install       -> liftgate-pi-setup, liftgate-executable-path, liftgate-process-group,
                              liftgate-proxy-env, liftgate-transfer-progress
liftgate-provider-grok-bot -> liftgate-grok-bot-auth, liftgate-grok-bot-proto,
                              liftgate-http-transport, liftgate-provider-stateful, liftgate-route-graph,
                              liftgate-xml-tools, liftgate-tool-virtualizer, liftgate-provider-chat
liftgate-provider-gemini-app -> liftgate-browser-bridge, liftgate-provider-chat,
                              liftgate-route-graph, liftgate-spill, liftgate-types,
                              liftgate-xml-tools
liftgate-browser-bridge    -> liftgate-state-file
liftgate-provider-chat     -> liftgate-provider-activity, liftgate-route-graph,
                              liftgate-tool-virtualizer, liftgate-xml-tools, liftgate-spill,
                              liftgate-types
liftgate-grok-bot-auth     -> liftgate-http-transport, liftgate-process-group,
                              liftgate-route-graph, liftgate-types
liftgate-provider-http     -> liftgate-http-transport, liftgate-provider-stateful,
                              liftgate-wire-turns
liftgate-wire-turns        -> liftgate-types
liftgate-http-transport, liftgate-provider-stateful -> liftgate-process-group
liftgate-core, liftgate-server -> liftgate-desktop-catalog -> liftgate-types
liftgate-server -> liftgate-acp-banners, liftgate-xml-tools
liftgate-route-graph, liftgate-route-orchestrator, liftgate-quota-ledger, liftgate-server
                              -> liftgate-quota-groups -> liftgate-types
liftgate-xml-tools -> liftgate-tool-parser
liftgate-tool-parser -> liftgate-v4a
liftgate-prompt-compact -> liftgate-ts-sdk-compact
liftgate-provider-quota    -> liftgate-provider-stateful (process supervision, JSON-RPC),
                              liftgate-agy-home
liftgate-provider-instances -> liftgate-agy-home -> liftgate-home-links -> liftgate-state-file
liftgate-provider-registry -> liftgate-route-orchestrator, liftgate-proxy-registry,
                              liftgate-agy-catalogs
liftgate-proxy-registry    -> liftgate-state-file, liftgate-types
liftgate-types             -> liftgate-tool-parser, liftgate-xml-tools,
                              liftgate-prompt-compact, liftgate-codemode-js,
                              liftgate-codex-output, liftgate-request-context
liftgate-server            -> liftgate-request-context, liftgate-pending-calls,
                              liftgate-shared-processes
liftgate-provider-stateful -> liftgate-shared-processes
```

Leaf crates compile in parallel; heavy dependencies (`axum`, `clap`,
`ratatui`, process supervision) stay in the crates that need them.

## Recurring gateway work

Quota warming, idle-session cleanup and fleet auto-updates share one
hierarchical timing wheel owned by the gateway. The
[design notes](timing-wheel-design.md) (Chinese) walk through ownership, the
call chain and a worked example; [benchmarks](timing-wheel-benchmarks.md)
list costs and limits.

- `liftgate-timing-wheel`: `TimerIndex` links dense `u32` IDs into buckets by
  absolute tick; the level is the highest bit in which deadline and cursor
  differ, and a jump visits each ring at most once. `ReferenceWheel<T>` holds
  one `Arc<T>` per placement, as in
  [netpoll-cpp](https://github.com/acking-you/netpoll-cpp/blob/master/netpoll/net/inner/timing_wheel.h):
  placing an object again clones its `Arc`, cascades move only the index, and
  the object lives until its last placement expires. `TimingWheel` runs a
  one-shot callback on that final release; cancelling or dropping the wheel
  disarms it.
- `liftgate-scheduler`: recurring policies on top of the reference wheel. Each
  job keeps one `Arc` that every placement clones, so renewal does not
  allocate. An expired placement is dropped outside the scheduler lock, queues
  one run (missed periods coalesce) and places the next one with fresh jitter.
  The scheduler also owns the FIFO queue, the worker limit, run tokens that
  fence results of replaced jobs, busy retries and the last 128 events.
- `liftgate-task-runner`: binds each job group to an async closure and runs it
  on Tokio. A panicking worker still returns its slot.
- `liftgate-server` (`scheduler.rs`): the gateway clock, `scheduler.json` and
  the job list, rebuilt every five seconds from eligible provider profiles.
  Only profiles that run the gateway's own executable with default arguments
  are warmed unattended, and the launch revision is checked again before each
  read. Edits are validated and saved before they take effect. The control
  plane supplies the auto-update sweep: the wheel inherits the fleet interval,
  and a busy sweep replaces the next deadline with a jittered retry. Upgrades
  still require zero active sessions.

The Scheduler page draws each level from the physical `[level, slot]` address of each
job and the `from`/`to` addresses recorded with cascades and expirations.
