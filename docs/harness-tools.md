# Local tools with a remote model

[简体中文](harness-tools.zh-CN.md) · [Remote gateways](remote.md) · [Resource limits](resources.md)

`lg cx`, `lg cxa`, `lg cc`, `lg oc`, `lg pi`, `lg omp` and `lg dsh` launch on the current computer. A paired gateway handles inference. Workspace access and approvals remain with the local client. Prompts, arguments and results can reach the gateway, so pair only with a host you trust. Keep the machine key out of prompts and project files.

## How tools are selected

Liftgate builds a compact index of names and required arguments from the final tool catalog. A version number alone cannot enable a tool. A warm session checks the active catalog again before forwarding a call. Long role overrides are kept unless they match a recognized built-in prologue. Use `--opt passthrough` to keep the original client prompt.

For [Antigravity ACP](https://antigravity.google/docs/cli/acp/), each Liftgate MCP endpoint has a short public server name. A shared agy process can rename a repeated name when its URL changes. Liftgate assigns a fresh name on registration and keeps it for warm turns. The model uses the exact current heading for `ServerName` in `call_mcp_tool`, the case-sensitive MCP name for `ToolName` and an object for `Arguments`. Direct tools use their listed names. Keep passing the original client tool name in `tool_choice`.

A restored session registers the tools allowed on the current turn. A previous `tool_choice: "none"` applies to that step only. Older optimized sessions with a fixed server in their prompt rebuild from the supplied conversation. `search_client_tools` queries the gateway catalog. The harness still handles its own deferred tools. After a tool failure, check permissions and the actual state of each affected file before retrying an edit.

## Image generation

On a route with an [image model](api.md#images), a fresh launch registers
`liftgate_generate_image` for drawing and reference-guided changes. Use
`--image-provider agy` to choose the image instance separately from chat.
Tool approvals stay with the harness.

- Codex CLI and App use the `liftgate_images` MCP server. In Code Mode the
  tool may appear inside the execution tool. On success the client can
  display the returned absolute path as a Markdown image. A turn started
  with `lg cxs start` uses its own provider and gateway for image calls.
  Start the turn in the App if a tool requires interactive approval.
- Claude Code, OpenCode and DeepSeek Harness use their session MCP settings.
  Check deferred tools or the harness's tool namespace if needed.
- Claude Desktop's temporary 3P profile adds the tool to Cowork. Allow
  the image call when prompted. For a native preview, Claude copies the
  result into the session's `outputs` directory and calls `present_files`
  on the copy. A Markdown link to the original file can show a broken image.
- WorkBuddy uses its managed home. On first use, open **Connectors →
  Custom connectors**, check the `liftgate_images` command, choose **Trust**
  and start a new task. WorkBuddy can call `present_files` on the saved
  image directly. A different gateway or executable can require fresh trust.
- Pi and Oh My Pi register the image tool in the launch extension so it is
  available on the first prompt.
- Other MCP clients can launch `lg mcp --images-only --image-route agy`.
  This server exposes just the generator when available. Launchers with
  `--mcp` use the full server where supported. Set `LIFTGATE_IMAGES=off`
  to disable automatic image registration on the next launch.

The stdio tool saves files in `<state-dir>/images/` on the client.
`reference_images` accepts inline image data or an original path from that store.
For follow-up edits keep the original even if the client displays a copy.
Only the image data crosses the network. For your own files, use inline
image data. A direct HTTP MCP call returns image content only.

## Codex App

In [either setup](usage.md#codex-app), local Codex owns the threads. History, tool arguments and results supplied to the model can reach the remote gateway. Check the intended host, thread and user authorization before reading or sending. Forwarded text cannot grant permission.

| Task | Owner | How to verify |
| --- | --- | --- |
| Find and restore chats | [App Server](https://developers.openai.com/codex/app-server/) | Use `thread/list` with `searchTerm` for titles and `thread/search` for message text. Check status with `thread/read`. Follow `nextCursor` in `thread/turns/list` or `thread/items/list`. Use `thread/resume` to load history or `thread/fork` for a new branch. |
| Start or continue | App Server | `thread/start` creates the thread. `turn/start` begins inference. Use `turn/steer` with the current `expectedTurnId` for live input and `thread/queue/add` for the next turn. |
| Message another chat | Desktop `codex_app` tools | Use `list_threads` with `mode: "history"` and keep `hostId` with `threadId`. `create_thread` can start a chat with a prompt. A `send_message_to_thread` receipt confirms submission only. During an active turn, use `wait_threads` with the previous `cursor` as `afterCursor`. On timeout or error, check the receipt’s `turnId` with `read_thread` before resending. |
| Coordinate workers | [Codex collaboration tools](https://learn.chatgpt.com/docs/agent-configuration/subagents) | `spawn_agent` starts work. `send_message` delivers to an active agent. `followup_task` can wake an idle non-root agent. Use `wait_agent` for updates. Query `thread/list` with `parentThreadId` or `ancestorThreadId` and source `subAgentThreadSpawn`. Check `subAgentActivity` and the actual replies. |
| Use the [in-app browser](https://learn.chatgpt.com/docs/browser) | Desktop `cua_repl.js` with `iab` | Open the chat in a desktop window. Select the current tab by URL or create a tab. Verify the page after input. A background thread can have the tool installed but lack a browser connection. |
| Use [Computer Use](https://learn.chatgpt.com/docs/computer-use) | Desktop `cua_repl.js` | Select the authorized application with `cua.getApp` on macOS. Use the bundle ID if the display name is ambiguous. Check the window after the action. |

The desktop host supplies chat tools. At startup, wait for `mcpServer/startupStatus/updated` and check `mcpServerStatus/list` for a connected `codex_app` before assuming a tool is missing. In strict code mode, inspect `ALL_TOOLS` inside `exec` and call the declared nested methods. A standalone App Server or a connection to `/v1/responses` alone grants no access to another window's desktop tools.

The desktop App owns browser tabs, app handles and approvals. For an integration test, create a chat through the desktop host and open it in a window before starting Browser Use. Use `navigate_to_codex_page` only when authorized to display that chat. A bare `thread/start` can lack local browser access. If the App reports `Browser is not available: iab`, finish first-run setup and open the project and chat. On macOS, `lg cxa --no-bypass -- .` opens the current project on first launch. When `open_in_codex` returns `queued`, wait for the target thread to appear in the window. Then check `cua_repl` availability. Follow the current tool's first-call instructions. Reuse the same binding in its persistent REPL. The separate `exec` sandbox has no `cua` global.

When a client returns a picture in a tool result, such as a Codex screenshot as `input_image`, Liftgate sends it to Antigravity as an ACP prompt block. In an MCP result, agy would save it as a file on the gateway and give the model only the path. Verify the round trip with a value visible only in an image, such as random digits on a test page's canvas. Compare it against the page's own record after the model answers.

For a separate macOS test profile, keep the normal macOS `HOME` and use `lg --state-dir <directory> cxa --no-bypass`. In a local test, replacing `HOME` with an empty temporary directory allowed browser access but produced `Sky Computer Use native pipe startup failed` for native apps. Restarting the test profile with the normal home restored access. The desktop and macOS still control app permissions.

A native child inherits its [parent's Codex provider](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/core/src/tools/handlers/multi_agents_tests.rs#L989-L1040). In a managed chat, that provider is the Liftgate gateway, so one worker can use Grok Build and another Antigravity. In the original signed-in window, native workers keep the subscription provider. Changing only the model string cannot switch a subscription worker to the gateway.

Liftgate advertises `multi_agent_version = "v2"` in its Codex catalog. It retains sender, recipient and plaintext in `agent_message` and treats the entire message as unreadable if any part is encrypted. For plaintext `collaboration` calls to spawn, send and follow up, JSON and SSE include the [empty list expected by Codex](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/tools/router.rs#L74-L92), `encrypted_function_args: []`. A `collab_spawn` worker uses its own thread ID for routing to keep it separate from its parent and siblings.

### Between profiles

`lg cxs link` registers a local stdio MCP server named `liftgate_sessions` using the official App Server configuration API. It checks the original entry and configuration version before writing. Keep the same state directory. If you moved the installation, run `link` to update its path or `unlink` to revoke it. A conflicting entry is left alone. Use a new chat to pick up tools after linking. Unlinking blocks further tool calls even in clients with cached tool lists.

New links use `direct`. The [per-tool approval setting](https://learn.chatgpt.com/docs/config-file/config-reference) is `approve` for `send_message` and `continue_session` only. The server default stays `auto`. Neither profile's global approval policy changes. Existing v0.3.44 links keep `codex`. Set `lg cxs link --approvals direct` or `lg cxs link --approvals codex` to change the pairing. A client started in the previous mode cannot make calls after the switch. The launcher takes the active profile lock and checks its desktop owner before mirroring the single MCP entry. Both writes use the App Server’s configuration version check. The native registration governs access even while an update of the managed copy is pending. Start new chats after both profiles refresh. Managed requirements still apply.

If the original App uses a separate database, run `link` with the same `CODEX_SQLITE_HOME`. The profile's `sqlite_home` setting takes precedence. The managed desktop always uses its own database directory. `lg cxs --codex-bin /path/to/codex link` pins an explicit official CLI for the session tools on both sides. Unlink first to change these paths.

With `lg cxs link --approvals delegate` the **original** profile also has three tools. This opt-in adds preapproval for `delegate_task` only. The managed profile cannot recursively delegate through the pairing.

| Tool | Inputs | Result |
| --- | --- | --- |
| `list_models` | Optional `provider`, `search`, `refresh` and `offset` | Up to 40 visible models with one owner, native effort choices, defaults and `nextOffset` |
| `delegate_task` | `model`, `task` and optional `provider` and `effort` | Persistent `threadId`, `messageId` and `turnId` in the managed profile |
| `wait_task` | Use the receipt's `threadId` as `id`, keep its `messageId` and optionally set `timeout` in seconds | Status and up to 64 KiB of the matching completed answer, with a truncation flag |

`wait_task` waits 15 seconds by default. Set `timeout` to 0 to check once. Even if you request 60 seconds, each call has a 30-second budget including the pairing check and App Server startup and shutdown. A pairing check that times out returns an error. After that check succeeds, a timeout returns the original receipt and the last known status. If the task is still running, poll again with the same receipt to avoid duplicate work. The CLI's `lg cxs wait` still supports waits of up to 600 seconds.

The worker obtains the sender's local project directory from App Server thread metadata, rechecks the native registration and starts a fresh managed thread. The local bridge preserves the active gateway, launch scope and SSH tunnel. Only the existing App token enters the managed CLI's environment. Task text travels over a private pipe after the worker verifies the selected model and returns a thread ID. It uses `thread/start` followed by `turn/start` with a client message ID. A background worker cannot approve interactive client requests. It interrupts its own turn after an hour. Reopen the thread in the desktop for subsequent work. The original App remains signed in.

Each client addresses the other profile. `list_sessions` searches titles, `read_session` reads selected text, `continue_session` creates or reopens a branch on this side, `send_message` queues text there and `message_status` checks the receipt. Ask for the user's authorization before sending or moving a conversation. The MCP tools queue without switching windows by default. Set `open` to true to bring the thread forward. When Codex supplies the sender's thread ID, a peer message includes it as a return address. A peer request carries no authority to approve work or send a reply.

- For a delegated task, pass its `threadId` as `parentId` to `list_sessions`. Each direct subagent can report `agentPath`, `agentNickname`, `model` and `reasoningEffort`. Give `read_session` its `id`. The App Server can omit agents with no preview from a lookup by ID alone. Liftgate keeps up to 256 recent child and parent ID pairs in a private file per profile pair and side. It stores no titles or messages. Each read checks the relationship again. If a lookup misses, list the children again or pass `parentId`. An explicit `parentId` must match. Both operations check that the parent is visible to the current account and request `subAgentThreadSpawn` entries using the App Server's [direct parent filter](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/app-server-protocol/src/protocol/v2/thread.rs#L1609-L1618). The thread metadata and spawn source must agree. A subagent is read-only across profiles. To reach it, send a message to the owning interactive chat and ask that parent to use its collaboration tools.
- The helper uses an official [App Server](https://learn.chatgpt.com/docs/app-server) for each home, with `currentAccountOnly` and a separate SQLite home. This requires a recent Codex build with thread pagination, queue and fork APIs. Local CLI queries work without MCP registration. `list --archived` also supports older chats. Reuse a page's `nextCursor` with `--cursor` and the same filters or thread. Archived chats accept no messages.
- A provider change can make `thread/resume` fail with `modelProviderMismatch`. A temporary private text snapshot lets `thread/fork` build a new thread even when the source stores paginated history. The temporary file is removed after the fork. Later session operations also reclaim abandoned snapshots under the source lock. The source workspace path is retained. Hidden reasoning, developer instructions, raw tool exchanges, attachments, credentials and approvals are excluded. Redaction of secrets pasted into ordinary text is best effort. Inspect the content before sharing it. The snapshot limit is 2,000 turns and 8 MiB of text. Select fewer turns with `--last` if needed.
- Messages are limited to 64 KiB including any peer label. A receipt matches `clientUserMessageId` to `userMessage.clientId` in the last 50 turns. The receiver can temporarily show an unfinished turn as interrupted until it sees the completion record. `delivered` reports that case. If the receipt is unknown, check the destination before sending anything else. The helper never resends automatically.

### Verifying concurrent chats

Give each chat a different random marker. On the next turn ask it to repeat its previous answer without providing the marker again. Check the status and text for each `threadId` and `turnId`. For sibling agents, verify the delivery in the sender's history and a new reply in the recipient's history.

If a single turn succeeds but three concurrent chats trigger `gateway_busy`, check `lg resources` on the gateway. On a test host with one execution slot and a 210 MiB memory limit, `lg resources set max_queued_turns=3 queue_timeout_secs=20` followed by a service restart let four short requests finish in sequence. Long turns can still time out in the queue. Run `lg resources reset max_queued_turns queue_timeout_secs` and restart the service to restore automatic limits. See [resource limits](resources.md).

## Explicit tool choice

Chat Completions, Responses and Messages can select a declared client tool by name.
Liftgate recognizes the harness before narrowing the catalog. Required client calls
(`required` or Messages `any`) stay separate from forced web search and fetch.
Setting `parallel_tool_calls: false` or `disable_parallel_tool_use: true` limits
parallelism without requiring a tool when the choice is automatic.

- [OpenAI Responses](https://developers.openai.com/api/docs/guides/function-calling)
  and compatible [Claude models](https://platform.claude.com/docs/en/agents-and-tools/tool-use/define-tools)
  receive native choices. Claude models that reject forced calls get a one-step
  instruction. [Gemini](https://cloud.google.com/vertex-ai/generative-ai/docs/model-reference/function-calling)
  uses `ANY` and an allowlist for a named function.
- CLI prompts refer to the active tool name, including Codex aliases, the
  Grok and CodeBuddy MCP namespaces, and Antigravity's direct or lazy tools.
  A fresh prompt on a reused session gets its own instruction. A tool result
  continues the pending operation. An automatic follow-up inherits no requirement
  to repeat the call.

Instructions guide a model. They do not grant tool permissions or guarantee a
particular response time. Chat Completions additionally rejects mismatched replies.

## Versions checked

These are reference versions. Flags, extensions and permissions can change the active tools.

| Client | Behavior |
| --- | --- |
| [Codex 0.179.0](https://github.com/openai/codex/tree/rust-v0.179.0/codex-rs/core/src/tools) | Code cells resume via `wait(cell_id)`, shell processes via `write_stdin(session_id)`. Discovery recognizes declared collaboration, agent models, clock, asynchronous input and context tools. Functions nested inside `--code-mode-only` stay nested. |
| [Claude Code 2.1.351](https://code.claude.com/docs/en/tools-reference) | Uses `Read`, `Edit`, `ToolSearch` and other declared tools. Slim profiles need no undeclared `Grep`, `Glob` or `MultiEdit` tools. |
| [OpenCode 1.19.6](https://github.com/anomalyco/opencode/blob/v1.19.6/packages/opencode/src/tool/code-mode.ts) | In this version `execute` orchestrates connected MCP tools. File access stays at the top level. Full Code Mode needs separate runtime support. |
| [Pi 1.10.0](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/src/core/tools/index.ts) | Uses direct tools or `codemode`, respecting the active schema for operations such as `edit(path,edits)`. |
| [Oh My Pi 19.7.1](https://github.com/can1357/oh-my-pi/blob/v19.7.1/packages/coding-agent/src/main.ts) | Direct workspace tools remain available. With `--no-extensions`, only the launch provider is explicitly added by Liftgate. An `eval` call requiring interactive approval in print mode reports a tool error. |
| [DSH 0.3.0-rc.3](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.3.0-rc.3/apps/cli/config/examples/ptc.yml) | The `tool-registry-*` rows enable `run_code(code,description)` by default. This TypeScript REPL displays values with `inspect(...)`. Use `lg dsh --no-code-mode` to keep native tools. The patch also supports older `tool-executor-*` rows. |

A tool named `apply_patch` can require `patch` in the Codex wrapper, `input` in DSH or `patchText` in OpenCode. Liftgate forwards arguments in the original client format and leaves execution permissions to the client.
