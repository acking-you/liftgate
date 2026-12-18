# Local tools with a remote model

[简体中文](harness-tools.zh-CN.md) · [Remote gateways](remote.md) · [Resource limits](resources.md)

`lg cx`, `lg cc`, `lg oc`, `lg pi`, `lg omp` and `lg dsh` launch on the current computer. A paired gateway handles inference. Workspace access and approvals remain with the local client. Prompts, arguments and results can reach the gateway, so pair only with a host you trust. Keep the machine key out of prompts and project files.

## How tools are selected

Liftgate builds a compact index of names and required arguments from the final tool catalog. A version number alone cannot enable a tool. A warm session checks the active catalog again before forwarding a call. Long role overrides are kept unless they match a recognized built-in prologue. Use `--opt passthrough` to keep the original client prompt.

For [Antigravity ACP](https://antigravity.google/docs/cli/acp/), each Liftgate MCP endpoint has a short public server name. A shared agy process can rename a repeated name when its URL changes. Liftgate assigns a fresh name on registration and keeps it for warm turns. The model uses the exact current heading for `ServerName` in `call_mcp_tool`, the case-sensitive MCP name for `ToolName` and an object for `Arguments`. Direct tools use their listed names. Keep passing the original client tool name in `tool_choice`.

A restored session registers the tools allowed on the current turn. A previous `tool_choice: "none"` applies to that step only. Older optimized sessions with a fixed server in their prompt rebuild from the supplied conversation. `search_client_tools` queries the gateway catalog. The harness still handles its own deferred tools. After a tool failure, check permissions and the actual state of each affected file before retrying an edit.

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
| [Codex 0.178.0](https://github.com/openai/codex/tree/rust-v0.178.0/codex-rs/core/src/tools) | Code cells resume via `wait(cell_id)`, shell processes via `write_stdin(session_id)`. Discovery recognizes declared collaboration, agent models, clock, asynchronous input and context tools. Functions nested inside `--code-mode-only` stay nested. |
| [Claude Code 2.1.351](https://code.claude.com/docs/en/tools-reference) | Uses `Read`, `Edit`, `ToolSearch` and other declared tools. Slim profiles need no undeclared `Grep`, `Glob` or `MultiEdit` tools. |
| [OpenCode 1.19.6](https://github.com/anomalyco/opencode/blob/v1.19.6/packages/opencode/src/tool/code-mode.ts) | In this version `execute` orchestrates connected MCP tools. File access stays at the top level. Full Code Mode needs separate runtime support. |
| [Pi 1.10.0](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/src/core/tools/index.ts) | Uses direct tools or `codemode`, respecting the active schema for operations such as `edit(path,edits)`. |
| [Oh My Pi 19.7.1](https://github.com/can1357/oh-my-pi/blob/v19.7.1/packages/coding-agent/src/main.ts) | Direct workspace tools remain available. With `--no-extensions`, only the launch provider is explicitly added by Liftgate. An `eval` call requiring interactive approval in print mode reports a tool error. |
| [DSH 0.3.0-rc.3](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.3.0-rc.3/apps/cli/config/examples/ptc.yml) | The `tool-registry-*` rows enable `run_code(code,description)` by default. This TypeScript REPL displays values with `inspect(...)`. Use `lg dsh --no-code-mode` to keep native tools. The patch also supports older `tool-executor-*` rows. |

A tool named `apply_patch` can require `patch` in the Codex wrapper, `input` in DSH or `patchText` in OpenCode. Liftgate forwards arguments in the original client format and leaves execution permissions to the client.
