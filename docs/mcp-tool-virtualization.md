# Adaptive MCP Tool Virtualization for `agy acp`

Liftgate gives high-priority coding tools a direct place in the session’s loopback MCP catalog and groups less frequently used tools. The ACP host decides whether to show each mounted tool eagerly or lazily.

## Server names

A single agy process can retain a name across ACP sessions. With agy 1.6.0, registering the same name and URL twice kept the name. Changing the URL under that name produced a suffixed name. Liftgate assigns a public name per endpoint without using its capability secret. The session prompt stays independent of that name. The current turn and ACP activity matching use the live registration. An eager tool can appear as `mcp_<server>_<tool>`. A lazy call uses the unprefixed local name as `ToolName`.

The historical measurements and diagrams below use `lg` as an example server name. See [tool selection](harness-tools.md) for the current behavior.

## 1. Background & Empirical `agy acp` Constraints

Liftgate bridges caller-declared tools (from Codex App, Codex CLI, Claude Code, OpenCode, Oh My Pi (`omp`), Pi (`pi`), DeepSeek Harness (`dsh`), and API clients) into `agy acp` over an authenticated loopback Streamable HTTP MCP server (`http://127.0.0.1:<port>/mcp/<token>`), suspending and resuming in-flight `session/prompt` turns in-place (`mcp-cont`) with ~90%–96% KV-cache retention.

Live production telemetry on 128-tool Codex App sessions (`exec` + `wait` + `exec_command` + `node_repl` + `codex_tui` + `multi_agent_v1` + 79 GitHub connector tools = `183.7 KB` of tool definitions) exposed three compounding bottlenecks when `lg` naively exposed up to 64 tools:

1. **Upstream `~55–58 KiB` Serialized Eager Byte Ceiling (`lazy: 0` Silent Drop)**:
   While older `agy acp` builds enforced a `50`-tool Eager count cap, `agy acp 1.5.18` lifted the raw count cap (`75`–`120` compact tools at `~48 KB` stay 100% Eager) and instead enforces a **`~55–58 KiB` cumulative serialized `tools/list` schema byte budget** across *all* configured MCP servers (host plugins + `lg`). When that byte ceiling is exceeded, `agy acp` packs tools **ascending by serialized tool size (`schema_bytes`)** and **silently drops** the largest tools (`lazy: 0`, without mounting `call_mcp_tool` for overflow):
   - In a 128-tool session (`1` host plugin tool + `64` `lg` tools = `65` MCP tools, `94.4 KB`), the smallest `lg` tools (`schema_bytes <= 1,663 B`, `48.6 KB` total) stayed Eager while all **15 tools `>= 1,669 B`** were dropped — including `exec` (`3,663 B`), `exec_command` (`3,202 B`), `write_stdin` (`1,859 B`), `multi_agent_v1.send_input` (`2,756 B`), and `multi_agent_v1.spawn_agent` (`9,296 B`).
   - Even with `<= 40` tools, inflating `tools/list` past `~55–58 KiB` silently drops the largest schemas (`exec`, `execute`, `eval`, `spawn_agent`). Liftgate therefore conservatively bounds `lg` at `<= 40` tools and `<= 34 KiB` wire schema bytes.
2. **Code Mode Child Footer Inflation**:
   When Codex runs with `features.code_mode_host=true`, it appends an `exec tool declaration:\n```ts\ndeclare const tools: ...` block to nearly every nested tool description. Matching `desc.contains("declare const tools")` blindly promoted 115+ ordinary tools to `tier = 0` orchestrator status and bypassed standard description compaction, doubling `lg` wire schema size to `94.4 KB`.
3. **Sequential `tools/call` Execution & `10,163 B` Tool-Output Cliff**:
   `agy acp 1.5.18` executes `mcp_lg_*` `tools/call` RPCs **strictly sequentially** (`max_concurrent == 1`, `~820 ms–1.3 s` per call) and middle-truncates any MCP `CallToolResult` where `raw_text_bytes + 78 B > 10,240 B` (`raw >= 10,163 B` -> retains `9,894 B`). Liftgate therefore pairs tool virtualization with **Elastic I/O** (`CodexExec` / `ClaudeCodeRepl` / `ClaudeBashFirst` / `OpenCodeExecute` / `OmpPolyglotEval` compound `<= 8 KB` reads, multi-file `apply_patch` coalescing, and `< 9.6 KB` lossless context spills via 0-RTT `mcp_lg_read_context_spill`).

## 2. Design Goals

- **Keep core tools reachable.** The default planner targets up to 40 tools and 34 KiB of wire schemas. When the host lists tools under `Lazy`, use the current server heading and the mounted tool name with `call_mcp_tool`. Codex bridge rules include the nested command result shape so the model can write its first cell without a separate schema lookup.
- **Zero Overhead on Small & Medium Sessions**: Sessions with **`<= 36` eligible tools** and **`<= 28 KiB` non-orchestrator wire schema** (`30 KiB` for `omp`) bypass virtualization completely and expose every tool 1:1 with zero `ns__*` hub wrapping.
- **100% Client Protocol Transparency**: Callers still send flat `tools` arrays on `/v1/responses` or `/v1/messages` and still receive standard `function_call` / `custom_tool_call` / `tool_use` items with exact original tool names (`mcp__codex_apps__github._fetch_pr`, `exec`, etc.).
- **Zero Client Round-Trips for Discovery, Spill Slices & Preflight**: Resolve `search_client_tools`, `read_context_spill`, and V4A/JSON schema preflight errors **inside Liftgate's loopback MCP driver (`< 0.1 ms`)** without ending or suspending the caller's HTTP stream.

## 3. Three-Tier Adaptive Tool Virtualization Architecture

When a session's eligible MCP tools exceed the direct passthrough budget (`> 36` tools or `> 28 KiB` non-orchestrator wire bytes), `partition_tools_for_mcp` partitions tools into three native MCP layers:

```text
Caller Tool Catalog (e.g. 128 tools, 183.7 KB)
  │
  ├── Layer 1: Direct Native MCP Tools (1:1, never collapsed, <= 16..18 core coding tools)
  │     • Code Mode & REPL orchestrators: exec ({code}), execute, eval, wait, REPL
  │     • Core workspace primitives: apply_patch ({patch}), exec_command, write_stdin, Bash,
  │       Read, Edit, Write, MultiEdit, Glob, Grep, LS, NotebookEdit, view_image, Agent, Task,
  │       TodoWrite, WebSearch, WebFetch, ToolSearch / tool_search
  │
  ├── Layer 2: Namespace Action Hubs (grouped by connector/subsystem prefix)
  │     • mcp_lg_ns__github          (79 actions -> ~550 B single MCP tool)
  │     • mcp_lg_ns__codex_tui       (12 actions -> ~550 B with action enum)
  │     • mcp_lg_ns__multi_agent_v1  (5 actions, absorbing 9.3 KB spawn_agent -> ~500 B)
  │     • mcp_lg_ns__node_repl / cua_repl / mcp_resources / user_input / clock / goals ...
  │     • mcp_lg_call_client_tool    (universal dispatcher for standalone & mid-session tools)
  │
  └── Layer 3: Gateway-Local 0-RTT Discovery & Lossless Spill Tools
        • mcp_lg_search_client_tools (in-memory lexical + exact-name schema & TS lookup)
        • mcp_lg_read_context_spill  (0-RTT line/byte/query reader for >9.6 KB tool outputs)
```

### Zero-Cost `HarnessToolProfile` Trait & Static Dispatch (`crates/liftgate-tool-virtualizer`)

All virtualization planning, harness adaptation, 0-RTT lexical search, and schema preflight validation live in the standalone, zero-I/O crate **`crates/liftgate-tool-virtualizer`** (`liftgate_tool_virtualizer` → `liftgate_types`, zero `tokio`/`axum` dependencies). Each coding harness is modeled as a zero-sized unit struct (`size_of::<P>() == 0`) implementing `HarnessToolProfile: Copy + Default + Send + Sync + 'static`, monomorphized directly into `plan_virtualization<P, S>`:

- **`CodexToolProfile` (`"codex"`)**: Emits `McpOrchestratorContract::CodexExec` when `exec` is present; prioritizes Code Mode (`exec` + `wait`) at Tier 0 and PTY/workspace primitives (`apply_patch`, `exec_command`, `write_stdin`, `local_shell`/`shell`, `view_image`, `update_plan`, `tool_search`) at Tier 1 (`max_direct_core_tools = 26`); strips `mcp__codex_apps__` cleanly (`ns__github`, `ns__linear`); unifies dotted (`multi_agent_v1.*`, `clock.*`) and top-level un-namespaced Codex families (`spawn_agent`..`close_agent`, `request_user_input*`, `get_goal*`, `js_repl*`); and dehydrates trailing `exec tool declaration:` TypeScript footers out of wire `tools/list` while preserving them in 0-RTT search.
  - Freeform `apply_patch` (`CanonicalToolKind::Custom`) is bridged natively at Tier 1 (`mcp_lg_apply_patch` with `custom_unwrap_key: Some("patch")`), coalescing surgical edits across `1–4` files into a single atomic call, auto-merging duplicate `*** Update File:` targets, repairing stripped Lark blank context lines (`""` -> `" "`), translating unified git diffs, and validating hunk syntax in 0-RTT preflight.
- **`ClaudeCodeToolProfile` (`"claude-code"`)**: Emits `McpOrchestratorContract::ClaudeCodeRepl` (`"claude_repl"`) when Claude Code Mode declares `REPL`, making one `REPL` script the default for multi-step workspace work (direct `Read`/`Edit`/`Write`/`Bash` only for single steps, images/PDFs/notebooks and checkpointed edits), and `McpOrchestratorContract::ClaudeBashFirst` when `Bash` is declared alongside `Read`/`Edit`/`Write` without `REPL` (its rules name `Grep`/`Glob`/`MultiEdit` only when declared, via `ClaudeFileTools`; Claude Code 2.1.3xx declares none of them and searches through `Bash`); prioritizes `REPL` (Tier 0) and `Bash`, `Read`, `Edit`, `Write`, `MultiEdit`, `Grep`, `Glob`, `LS`, `Agent`/`Task`, `LSP`, `NotebookEdit`, `ToolSearch` (Tier 1, `max_direct_core_tools = 18`); groups underscore-free PascalCase built-in families into inline-`enum` hubs (`ns__tasks`, `ns__workflow`, `ns__teams`, `ns__schedule`, `ns__mcp_resources`); deduplicates repeated plugin server slugs (`mcp__plugin_playwright_playwright__*` → `ns__playwright`) and `mcp__claude_ai_*` cloud connectors (`ns__linear`); and ranks `AskUserQuestion`, `Skill`, `SlashCommand`, and `Config` first for **Slack-Slot Backfill** into 1:1 Direct Eager slots.
- **`OpenCodeToolProfile` (`"opencode"`)**: Prioritizes `@opencode/codemode` / `@opencode-ai/codemode` `execute` at Tier 0 (emitting `McpOrchestratorContract::OpenCodeExecute` for both v2 `full_codemode` `FullInput` with `Bun.file`/`tools.*` and partial/v1 MCP catalog mode while preserving `36 KiB` inline catalog descriptions) and lowercase core coding primitives (`shell`/`bash`, `read`, `edit`/`multiedit`/`patch`/`apply_patch`, `write`, `grep`/`glob`/`ls`/`list`, `subagent`/`task`/`batch`, `lsp`/`codesearch`) at Tier 1 (`max_direct_core_tools = 18`); groups built-in OpenCode families (`ns__session`, `ns__opencode`, `ns__automation`, `ns__machine`, `ns__todo`) and `<server>_<tool>` MCP registrations (`ns__playwright`, `ns__github`) at Tier 2; prioritizes `question`, `skill`, `websearch`, and `webfetch` for **Slack-Slot Backfill**; and applies 0-RTT Lark V4A preflight self-healing + duplicate-file coalescing to OpenCode's `patch` (`{ "patchText": "..." }`).
- **`OmpToolProfile` (`"omp"`)**: Tailored to Oh My Pi (`@oh-my-pi/pi-coding-agent`) with `VirtualizerBudget::OMP_AGY_ACP` (`<= 36` Direct Eager passthrough / `30 KiB` non-orchestrator / `64 KiB` orchestrator budget); pins polyglot `eval` (`py` Python + `js` Bun persistent kernels with `<prelude>` / `<browser>` / `<computer>` / `<dsm>` docs and `mcp.evalNamespaces`) and `wait` at Tier 0; when `eval` Code Mode is active, elides subordinate built-in tools (`read`, `bash`, `grep`, `glob`, `find`, `lsp`, `todo`, `web_search`, etc.) into `mcp_lg_eval` (`ToolPlacement::FoldedIntoOrchestrator`, appending dehydrated `<eval_session_tools>` `tool.<name>(args)` signatures onto `mcp_lg_eval`) while keeping direct mutation and interactive tools (`edit`/`apply_patch`/`ast_edit`, `write`, `task`/`yield`/`resolve`/`reject`/`propose`, `ask`) mounted top-level (or passing all built-ins through 1:1 under `--no-code-mode`); folds single-underscore `mcp__<server>_<tool>` (including two-token server names like `google_drive`), `memory` (`retain`..`learn`), `session_state` (`checkpoint`..`new_context`), and `irc_*` into `ns__*` hubs; and leaves `omp`'s `hashline` `edit` (`[path#TAG]` + `PUT`) untouched while V4A-healing `apply_patch` (`input`).
- **`PiToolProfile` (`"pi"`)**: Tailored to Pi (`@earendil-works/pi-coding-agent` / `@mariozechner/pi-coding-agent`); pins QuickJS `codemode` (`tools.<name>(args)`, `ALL_TOOLS`, `searchTools()`, `describeTool()`, `text()`, `store`/`load`, optional line-1 `// @options:`) and `tool_search` at Tier 0 (emitting `McpOrchestratorContract::PiCodemode` for both normal and `codemode.mode == "only"` sessions), keeps core coding tools (`bash`/`powershell`, `read`, `edit`, `write`, `grep`, `find`, `ls`) at Tier 1, folds `@earendil-works/pi-mcp` `mcp__<server>__<tool>` families into `ns__*` hubs, preserves line-1 `// @options:` pragmas during `btoa`/`atob` JS normalization, and leaves Pi's `edit` (`{ path, edits: [{ oldText, newText }] }`) untouched by V4A checks.
- **`DshToolProfile` (`"dsh"`)**: Tailored to DeepSeek Harness (`@deepseek-ai/dsh`); pins PTC TypeScript `run_code` (`{ code, description }`, `await tools.<name>(args)`, `inspect(...values)`) at Tier 0 (`McpOrchestratorContract::DshRunCode`) without applying bare-V8 JS rewrites to TypeScript syntax, keeps core coding/agent primitives (`bash`/`pwsh`, `read`, `read_image`, `edit`, `apply_patch`, `str_replace_editor`, `write`, `glob`, `grep`, `subagent`, `wait_agent`, `send_message`, `todo_write`, `ask_user_question`, `exit_plan_mode`, …) at Tier 1, groups built-in plugin suites (`ns__terminal`, `ns__schedule`, `ns__team_task`, `ns__stagehand`, `ns__im`, `ns__document`, `ns__job`, `ns__session`, `ns__goals`, `ns__worktree`) and `mcp__<server>__<tool>` servers at Tier 2, and applies 0-RTT V4A preflight validation and auto-repair to `dsh`'s `apply_patch` (`{ "input": "*** Begin Patch..." }`).
- **`GenericToolProfile` (`"generic"`)**: Fallback profile supporting `mcp__<server>__<tool>`, `mcp__<server>.<tool>`, repeated single-underscore `mcp__<server>_<tool>` servers, dotted namespaces, and case-insensitive core coding primitives.
- **Closed-set static dispatch & warm rebuild**: `DetectedHarness` (`Codex` | `ClaudeCode` | `OpenCode` | `Omp` | `Pi` | `Dsh` | `Generic`) dispatches exhaustively without `dyn` trait objects, while `McpRoutingTable` stores a monomorphized `fn` pointer (`build_routing_table_for_profile::<P>`) so dynamic warm-turn tool updates re-index under the exact same zero-cost profile `P`.

### End-to-End Execution Flow

```text
Gemini (agy acp)                 Liftgate (Loopback MCP + Driver)              Codex / Claude Code
       │                                        │                                       │
       │ 1. POST /mcp/{tok}                     │                                       │
       │    search_client_tools(ns="github",    │                                       │
       │                        query="review") │                                       │
       │───────────────────────────────────────►│                                       │
       │                                        │── Queries in-memory routing snapshot  │ (0 client round-trips;
       │ 2. Exact JSON inputSchema + TS sig     │   (<0.1ms), replies on reply_tx,      │  HTTP SSE stream stays open)
       │◄───────────────────────────────────────│   continues 'substep_loop             │
       │                                        │                                       │
       │ 3. POST /mcp/{tok}                     │                                       │
       │    ns__github(action="_add_review_to_pr", args={...})                          │
       │───────────────────────────────────────►│                                       │
       │                                        │── Preflight checks required fields,   │
       │        (parked in mcp-wait)            │   unwraps to canonical client tool ──►│ 4. SSE: function_call
       │                                        │                                       │    name="mcp__codex_apps__github._add_review_to_pr"
       │                                        │◄──────────────────────────────────────│ 5. Next request (mcp-cont)
       │ 6. oneshot delivers CallToolResult     │                                       │    function_call_output
       │◄───────────────────────────────────────│                                       │
```

## 4. Component Specifications

### 4.1 Code Mode Orchestrator Detection & TS Footer Splitting (`liftgate-types::session_key`)

- `split_code_mode_ts_declaration(raw_desc)` separates a tool's primary prose from any trailing `\nexec tool declaration:\n```ts...` block injected by Codex `code_mode_host`.
- `is_code_mode_orchestrator_tool` inspects **only** primary prose (plus `exec` / `*.exec` / `REPL` tool names), preventing ordinary nested tools from being misclassified as `tier = 0` orchestrators.
- Non-orchestrator MCP `wire_tools` descriptions strip the duplicate trailing TypeScript block (since `wire_tools` already carry structured JSON `inputSchema`), while the extracted TypeScript signature is retained in Liftgate's in-memory search index so `search_client_tools` can return it when the model writes multi-tool Code Mode `exec` scripts.

Codex can declare a nested workspace method in the corresponding direct
tool's TypeScript footer (hybrid) or in `exec` itself (strict). The bridge
checks both before advertising it. A top-level name alone gives no evidence
of a JavaScript binding. For a warm MCP session, a change in the availability
of a nested command, terminal, patch, plan or image method travels with the
tool delta, even if no top-level name changed. The same applies to
`image()`, `store()`/`load()` and the persistent UI REPL. When Codex
declares only a nested `tools.mcp__cua_repl__js`, the browser and native app
handles live in that REPL. The surrounding cell can forward screenshot
blocks with `image(block)` when available. See [desktop tools](harness-tools.md).

With virtualization and Code Mode enhancements enabled, the wire description
can use a shorter version of the known Codex V8 helper list. This requires
an exact match after whitespace cleanup. The nested declarations, search
index and the client's runtime remain unchanged. Turning off Code Mode
enhancements retains declarations embedded in `exec`.

On a fresh or resumed ACP registration, the first prompt identifies the
current public server name for lazy calls, and for Codex also the available
argument shapes. Without the name the model guesses one, and agy refuses
the call. The hint stays out of the reusable system instructions. Named tool
choices and passthrough skip it, and so does a restored session that only
compacts.

Grok ACP shows the model its own shell and file tools beside the caller's.
The bridge names the active MCP namespace and tool names in the first
prompt. `CallDynamicTool` takes a bare `toolName` and `arguments` in namespace
`lg`. Legacy `use_tool` takes `lg__<name>` and `tool_input`. Grok 2 ignores
the limited tool set that the host profile requests, so the rules in the
[session's folder](providers.md#grok-grok-agent-stdio) deny those tools.

For browser and desktop sessions the hint uses the caller's registered
REPL name from `tools/list` (for example, Grok's `mcp_cua_repl_js`).
If the REPL is available only through `exec`, the hint uses the literal
JavaScript binding `tools.mcp__cua_repl__js`. It omits unavailable tools.

When the client exposes both a direct shell tool and a nested command,
providers that support parallel calls can run independent direct reads in
one model turn. A Codex `exec` call runs alone and can batch work internally.
Strict mode only advertises the nested route for these commands.

Calling `exec` with a second JSON argument wrapper returns an
error before dispatch so the caller can resubmit the JavaScript source.
If a malformed standalone `await tools.apply_patch(...)` template needs
backtick repair, the bridge can also remove unified diff line numbers
from otherwise bare V4A hunk headers. It checks that the file operations,
context and changed lines are identical. This extra repair excludes
interpolation, other statements and unmodified JavaScript.

#### Shared Code Mode behavior

Direct MCP calls and calls through a dispatcher use the same live tool
declaration to identify the runtime. The JavaScript and TypeScript adapters
preserve a client's own `mcp_lg_*` names. A nested declaration of
`toolSummary` also keeps that field in JavaScript calls. An ordinary
function with a `code` argument keeps its original data.

The optimized agy MCP bridge checks direct and virtualized function
arguments against the current tool schema. Other loopback bridges do
this for preview-sized schemas with Code Mode and a live orchestrator.
It can report the offending path, such as `arguments.plan[1].status`,
before forwarding a call. Checks cover explicit types, required object
keys, closed objects, array elements, item counts, string lengths and
small string enums. For simple alternatives that each require one key,
the bridge can report when all choices are missing. References, ambiguous
alternatives and calls inside scripts retain the client's own validation.

#### Codex command batches

When Code Mode enhancements are on, the loopback MCP bridge accepts an
alternate argument shape for the Codex freeform `exec` tool. The nested
`exec_command` method must take a single flat object with `cmd: string` as
its only required field. When both the orchestrator and a standalone tool
declare the method, only their common arguments are available through
this shortcut. The tool index lists the input forms supported by this
client. The one-to-twelve command limit applies only to `commands`.
The `code` form retains the client's own API, including new methods and
parameters the shortcut cannot represent.

```json
{"commands":["rg -n -C 12 'fn parse' src","rg -n 'parse\\(' tests"]}
```

A nested `apply_patch` method taking a string also enables `patch`. An
edit with only `patch` runs without a shell. Including `commands` runs the
checks after the edit succeeds.

```json
{"patch":"*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-pub const LIMIT: usize = 8;\n+pub const LIMIT: usize = 16;\n*** End Patch","commands":["cargo test --lib","git diff --check"]}
```

The bridge rechecks the live declarations, validates the patch and sends
a single JavaScript cell to Codex. Shell commands and patch contents are
encoded as data. The tool record keeps the generated cell for inspection.
The client receives a copy of the fixed output renderer without source
comments or indentation. Cold replay recognizes both renderer versions.
This transformation never touches commands, patch text or custom scripts.
On a streaming Responses turn, the stateful bridge keeps the same
commentary boundaries that Codex returns with the tool result. This lets
it resume a pending call even when several progress messages preceded it.
On a cold replay, read-only history shows the normalized patch and commands
when they fit the budget and the complete cell matches the bridge template.
Custom scripts, active calls and the backup of the conversation keep their
original source.

In the tool inspector, **Model input** shows the submitted patch and ordered
commands. **Client script** shows what the gateway forwarded to Codex.
If the gateway repaired a patch, the inspector opens on the script. The
same controls are available on tool calls saved with a failed turn. For
complete records the inspector distinguishes the size of the MCP request
arguments from the size of the script sent to Codex.

The intermediate output token estimate uses the model's MCP arguments.
The gateway reconciles usage with the provider's totals when available.
The client applies its normal permissions to each nested
tool. A denied, failed or unrecognized edit result skips all commands.
A successful edit stays in place even when verification fails.
For a structured edit that fails V4A verification, the bridge uses the
submitted patch and the client's error to identify the unmatched hunk
when possible. It reports that the checks did not run. A custom script
can have other side effects, so its original error stays visible.

For direct V4A calls and structured edits, the normalizer accepts matching
outer markers such as `*** Begin Patch ***` and `*** End Patch ***`. The
same preflight checks still apply. When a direct edit misses a short hunk,
the stateful bridge can show one differing line from the last successful
patch to the same file. This comparison uses a unique run of added lines.
It never reads the workspace or changes the submitted hunk.
For a long failed hunk with an unambiguous match, the error identifies
long runs of unchanged context after the last addition. This helps locate
missing `+` prefixes without guessing which lines to insert.

For a direct `apply_patch` verification failure, the agy bridge analyzes the
complete error before shortening it. When the diagnosis fits, it reports
the original hunk length and whether any edits took effect. Oversized
errors stay available through the spill reader when storage is enabled.

The commands share one inline preview. At most six run at once. When a
call returns, the next queued command can start. Results stay in input
order. For checks after a patch, the bridge requests a 25-second wait
per call, or 12.5 seconds for batches of seven to twelve, if the client
declares the optional `yield_time_ms` argument. Other commands keep the client
default. A session ID means the command is still running. Poll it with
`write_stdin` and empty `chars` until you get an exit code. Use a single
command for dependent steps or separate calls when the next step needs a
result. Include a focused behavior check when a build alone cannot verify
the change.

For a completed, successful command the generated cell omits the per-command
chunk ID and wall time from the model response. It retains the exit code,
original token count when available and output. Failed and running commands
keep their metadata. This formatting applies only to the structured form.

Plain text keeps its line breaks, including CRLF, so the reader can return a
single diagnostic. If a command emits terminal control characters, each
line is quoted separately as a JSON string. The generated cell requests
24,000 output tokens. Within a 90,000-byte soft limit it keeps short
results intact and divides the remaining space among large ones. Each
shortened item has a notice, its beginning and its end. A gateway spill
preserves what the client returned. Use a narrower command to recover
text omitted by the client or the cell.

Use `{"code":"..."}` alone for custom V8 logic. Native HTTP tools and
other harnesses keep their existing contracts.

#### Codex cell output

Responses can carry a header followed by separate text items for `exec` and
`wait`. Liftgate keeps their byte offsets outside the canonical history.
For a single report, standalone `=== title ===` lines can supply boundaries.
With spill enabled, all text blocks in one agy MCP reply share 9,600
bytes. The bridge counts the rendered tool update, follow-up text,
wrappers and separators. With a spill reader it reserves up to 1,024 bytes
per result sharing the last reply, then distributes the remaining space.
If the combined text and those previews fit, the current prompt continues.
Otherwise the follow-up travels in a new ACP prompt on the warm session.
On macOS, the official agy 1.6.1 CLI retained test
markers at 10,240 bytes and lost them at 10,241 bytes. Splitting 11,500
bytes across two blocks also lost the markers. For stateless HTTP the
cell budget is 16 KiB with `spill_truncation` explicitly enabled.

On a stateful loopback MCP session, the bridge first tries the complete
result with repeated search paths grouped. If that still exceeds 20 KiB,
a recognized multi-item cell can use a 16 KiB preview. For a queued
commands-only batch of seven to twelve, the bridge keeps up to 32 KiB
inline when every command returned one successful item of at most 16 KiB.
Larger replies retain the usual 16 KiB preview. Previewing requires the
active Code Mode binding, history storage and a registered
`read_context_spill` tool. A shortened preview points into the original
client reply in that session, before filename grouping or any follow-up
message. A failed save falls back to the ordinary reply policy.

1. If rendering a recognized command envelope as status fields and unescaped
   output fits the whole result, forward it inline. Keep exit codes, running
   session IDs, chunk IDs, timing and token counts.
2. Otherwise retain a single copy of the complete result received after
   normal cleanup. Reserve space for the header and reader reference, keep
   short items intact, then share the remainder evenly across long items.
   A loop emitting more than 48 items is grouped into contiguous runs.
3. Each clipped section shows its start and end. For a multiline section,
   `[gap L25–L40]` marks the physical lines between the cuts in the shared
   result, including any partially displayed lines. Use `read_context_spill`
   with the indicated `path`, `start_line=25` and `max_lines=16` for that
   range. HTTP stores the result only for the current
   request. If boundaries cannot be verified, ordinary clipping applies.

For `text(await Promise.all(commands))` containing two or more native command
results, the array elements share the same budget as surrounding text items.
The gateway expands an array only if all its elements and the remaining
items fit the 48-section limit. A clipped element points to its original
line and zero-based `byte_offset` on that line. This also works when earlier
commands printed multibyte text. Mixed arrays and unknown envelopes keep
the normal text behavior. The gateway cannot recover bytes that the client
had already removed.

With a `query`, the reader pages through matching lines in order. Repeat
the query at the suggested `start_line` with `byte_offset=0` to see the
first omitted hit. To continue reading a long matching line instead, omit
the query and use that line's byte offset. Long queries are searched in
full even when the header shows only their byte count.

For a long command with escaped newlines, a compiler error can occur
thousands of bytes into one line. When an excerpt fits, the preview shows
context around the diagnostic and labels it with the physical line of the
saved cell. It also works for a single serialized command.
With many commands, some items receive less than 512 bytes. For a clipped
single-line command in this range, the preview prints its exit code or
running session ID and samples the encoded output directly. If the full
message fits, it remains intact. With very little space, one numbered
diagnostic takes priority over surrounding lines. The original command
metadata and byte offsets remain available in the shared result.

When no failure needs that space, the preview can include short CLI
records such as `key: value` or `EVENT key=value`. A fragment at either
cut cannot qualify as a complete record.

The reader range includes a partially omitted line at either end. In the
route trace, an archived tool result has reason `archive_budget`, while
a live MCP result has reason `tool_result_budget`. Reusing a stored result
does not create another file.

For a structured batch of successful numbered reads or searches, the
last display pass can group repeated filenames above their matches and
remove fixed-width padding from line numbers. Each heading gives the
row count. Line numbers and source indentation stay visible. Groups
restart after each gap so the tail retains its own filename. The gateway
keeps the original reply for the spill reader. In a mixed batch, the
gateway uses intact item boundaries to format only eligible commands.
An unsuccessful search, including a search with no matches, keeps its
original output and leaves successful searches eligible for grouping.
Context rows from `rg -n -C` retain their dash. Rows with ambiguous separators
such as `src/report-12-copy:7:hit` keep their full path. Other items keep their text.
For complete plain path lists from `find`, `rg --files`, `rg -l` and
`git ls-files`, consecutive files can share a directory heading with a
row count. Prepend that directory to each of those rows to recover the
exact paths in their original order. A change of directory ends the group.
This pass skips arbitrary JavaScript, patches, clipped mixed batches,
running sessions and error results.

#### Checking a Codex workflow

To compare the two modes, open fresh sessions on the same model and project
with `lg cx --code-mode` and `lg cx --no-code-mode`. For the App use `lg cxa`
with the same switches. Keep the provider and reasoning effort fixed.
Give both sessions the same task without naming tools. A useful check is
to follow a configuration file to its active profile, compare that profile
with a policy file and report the violations. If the task needs a plan,
check the plan in the client as well.

Compare the answer, client state, build and behavior checks first. Then
measure elapsed time, Responses requests, spills and subsequent
`read_context_spill` calls. Where available, record the provider's model
calls and total tokens with and without cache reads. Multiple direct calls
can share a model turn. A hybrid session may use only direct tools, so
count actual `exec` calls separately.

For a repeatable output check, run the same cell in a Codex session with
Code Mode enhancements and an active spill reader. This produces two long
logs with a short result in between, without executing any shell commands.

```js
text("first start\n" + "0123456789\n".repeat(900) + "first end")
text("check failed on line 27")
text("last start\n" + "9876543210\n".repeat(900) + "last end")
```

If all three items reach Liftgate, the preview should contain both ends of
each log, the short failure and a single reference to the full output.

### 4.2 Deterministic Namespace Clustering & Hub Schemas (`liftgate-server::mcp_bridge`)

Non-core `Function` tools are grouped deterministically:
1. `mcp__codex_apps__<connector>.<action>` / `mcp__claude_ai_<connector>__<action>` / `mcp__<server>__<action>` / `mcp__<server>.<action>` → namespace `<connector>` / `<server>`, short action `<action>`.
2. Dot-namespaced subsystems `<subsystem>.<action>` → namespace `<subsystem>`, short action `<action>`.
3. Cohesive built-in families (`*_mcp_resource*` → `mcp_resources`, `request_user_input*` / `send_message_to_user*` → `user_input`, `*_goal` → `goals`) and shared `<prefix>_*` families (`>= 3` tools).
4. **Small vs Large Hub Wire Schema**:
   - Small families (`<= 12` actions) embed `"enum": [...]` on `action` so self-explanatory calls execute in a single step without prior search.
   - Large families (`> 12` actions, e.g. `github` with 79 actions) omit `enum`, summarize action categories, and direct unfamiliar calls through `search_client_tools`.
   - If distinct namespaces exceed remaining MCP slots (`MAX_NATIVE_MCP_TOOLS = 40` / `34 KiB` wire cap minus core tools, `search_client_tools`, `call_client_tool`, and `read_context_spill`), lower-count long-tail namespaces fold cleanly into `call_client_tool`, while unused Eager slots backfill standalone and small-namespace tools 1:1 up to `40` tools and `34 KiB`.

### 4.3 Gateway-Local `search_client_tools` & Mixed Parallel Batches

With tool virtualization off, the optimized agy bridge can still add
`search_client_tools` in a free slot. It keeps the client's direct tools
and leaves `call_client_tool` disabled. At the slot limit the signature
index includes optional keys where space permits. A single full client
name or direct MCP name takes priority over suffix and short action
matches. With a unique match, `read_context_spill` can return the entire
schema even when a similarly named tool exists. Raw passthrough leaves
discovery unchanged.

- `search_client_tools` supports `query` (multi-token lexical ranking across canonical name, action, namespace, parameter names, and description), `namespace` filtering, `names` exact schema lookup, and `limit` (`1..=20`, default `8`).
- Inside `run_mcp_session_driver`'s `'substep_loop`:
  - **Pure local step** (only `search_client_tools` / preflight / disabled rejections): Liftgate answers every `oneshot::Sender<McpToolCallReply>` immediately and executes `continue 'substep_loop` with zero client SSE output.
  - **Mixed parallel batch** (e.g. `[search_client_tools(...), exec_command(...)]` in one model step): `search_client_tools` resolves its `reply_tx` immediately while `exec_command` suspends normally for client execution; when `mcp-cont` resumes `exec_command`, `agy acp` receives both HTTP responses and advances the turn cleanly.

### 4.4 Hub Unwrapping & Schema Preflight Self-Healing

When resolving `ns__<namespace>` or `call_client_tool`:
- Accepts flexible argument layouts (`{"action": "...", "args": {...}}`, `"arguments"` / `"params"` aliases, stringified JSON objects, or flattened top-level fields) and both short `action` names (`_fetch_pr` / `fetch_pr`) and full canonical tool names.
- **Unknown action self-healing**: Returns `is_error: true` locally inside `'substep_loop` with the closest available action names in that namespace instead of forwarding an invalid call to the client.
- **Argument checks** apply the existing top-level container conversion and required-key checks. On optimized agy sessions, nested fields get the same bounded checks as direct calls. The bridge leaves nested strings intact. A local error identifies the failing field so the model can retry in the same turn. `MAX_CONSECUTIVE_PREFLIGHT_MCP_REJECTIONS` limits repeated failures.
- **Schema alternatives** retain common required fields, property types, string lengths and closed objects at the root and on nested objects. When each `anyOf` or `oneOf` branch requires one key and all those keys are missing, the bridge lists the alternatives. The client resolves references and selects the applicable branch.

### 4.5 Warm Session Dynamic Tool Sync (`RwLock` Routing Table)

- `McpSessionHandle` separates immutable `wire_tools` (`session/new`) from a live `RwLock<Arc<McpRoutingTable>>` updated at the start of every warm or resumed turn (`sync_client_tools`).
- Mid-session tool additions (such as lazy connector activation or Plan ↔ Default mode transitions) become immediately searchable via `search_client_tools` and invokable via `call_client_tool` / existing `ns__*` hubs, while `<client_tools_update>` emits only a compact name delta instead of multi-kilobyte JSON schemas.

## 5. Impact Summary (128-Tool Codex App Benchmark)

| Metric | Before (`v0.2.7`) | After (Adaptive Virtualization) |
| --- | ---: | ---: |
| Client-declared tools | `128` (`183.7 KB`) | `128` (`183.7 KB`) |
| `lg` `tools/list` count | `64` (exceeded `agy` 50-tool Eager limit) | `16` (`34` Eager slots of headroom) |
| `lg` `tools/list` wire bytes | `94.4 KB` | `~12.0 KB` (`-87%`) |
| Cold XML overflow (`<client_tools>` + spill) | `64` tools (`~21.4 KB`) | **`0` tools (`0 KB`, `-100%` — 100% pure native MCP)** |
| `exec` / `exec_command` / `spawn_agent` availability | Evicted by `agy` size sort | **100% Eager / Natively Reachable** |
