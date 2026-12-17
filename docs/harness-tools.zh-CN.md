# 本机工具和远端模型

[English](harness-tools.md) · [远端网关](remote.zh-CN.md) · [资源限制](resources.zh-CN.md)

`lg cx`、`lg cc`、`lg oc`、`lg pi`、`lg omp` 和 `lg dsh` 在当前机器上启动客户端。指定远端后，模型请求经过已配对的网关，工作区读写和审批仍由本机客户端处理。提示、工具参数和返回内容可能经过远端，只连接自己信任的网关。不要把机器密钥写进提示或项目配置。

## 工具如何决定

Liftgate 根据每次启动实际声明的工具生成调用说明。工具的名称和必填参数取自最终发给模型的目录。未启用的工具不会因版本号较新而自动获得授权。对话中途收窄工具权限时，旧会话也要通过当前目录的校验。长角色说明只有在匹配内置开头时才会按对应客户端模板压缩。要逐字保留客户端的原始提示，可用 `--opt passthrough`。

在 [Antigravity CLI](https://antigravity.google/docs/changelog/?tab=cli) 1.5.32 的 ACP 会话里，`lg` 工具既可能直接声明，也可能延迟加载。直接调用使用 `mcp_lg_` 前缀。延迟调用走 [`call_mcp_tool`](https://antigravity.google/docs/hooks/)，服务器为 `lg`，工具名保留大小写并去掉前缀。`search_client_tools` 查询网关现有目录，客户端自己的延迟发现工具仍由客户端处理。工具失败或需要审批时，先查看调用结果和权限，不要假设出错的多文件修改已整体回滚。

## 指定工具

Chat Completions、Responses 和 Messages 都可以指定已声明的客户端工具。网关先识别客户端，再按名称筛选工具。要求调用客户端工具（`required` 或 Messages 的 `any`）和指定网页搜索、抓取分别处理。自动选择时，`parallel_tool_calls: false` 或 `disable_parallel_tool_use: true` 只限制并行调用。

OpenAI Responses 和支持强制调用的 Claude 模型使用原生参数。Gemini 使用 `ANY`，指定函数时附带允许调用的名称。CLI 和不支持强制调用的 Claude 模型按本轮提示选择工具，名称以实际注册的别名为准。后续切回自动选择时，不会把上轮的强制要求写进复用的会话指令。调用仍需客户端授权，Chat Completions 还会检查返回结果是否符合约束。

## 已核对的版本

下表记录本次核对的客户端和上游实现。命令行选项、扩展和权限都会改变最终目录。

| 客户端 | 本次验证的行为 |
| --- | --- |
| [Codex 0.178.0](https://github.com/openai/codex/tree/rust-v0.178.0/codex-rs/core/src/tools) | 区分代码单元的 `wait(cell_id)` 和进程的 `write_stdin(session_id)`。按声明识别协作、模型列表、时钟、异步提问和上下文工具。`--code-mode-only` 下仅通过脚本提供的函数保持嵌套调用。 |
| [Claude Code 2.1.351](https://code.claude.com/docs/en/tools-reference) | 按实际声明使用 `Read`、`Edit`、`ToolSearch` 等。不会要求精简模式使用未声明的 `Grep`、`Glob` 或 `MultiEdit`。 |
| [OpenCode 1.19.6](https://github.com/anomalyco/opencode/blob/v1.19.6/packages/opencode/src/tool/code-mode.ts) | 此版的 `execute` 只编排已连接的 MCP 工具。文件工具仍从顶层调用。完整代码模式需要运行时另行声明支持。 |
| [Pi 1.10.0](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/src/core/tools/index.ts) | 区分直接调用和 `codemode`，按本轮参数声明使用 `edit(path,edits)` 等接口。 |
| [Oh My Pi 19.7.1](https://github.com/can1357/oh-my-pi/blob/v19.7.1/packages/coding-agent/src/main.ts) | 保留独立读写工具。`--no-extensions` 关闭自动发现时显式传入本次启动的 provider。`eval` 在非交互模式下可能因无法审批而被拒绝，网关会记录错误。 |
| [DSH 0.3.0-rc.3](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.3.0-rc.3/apps/cli/config/examples/ptc.yml) | 默认按 `tool-registry-*` 启用 `run_code(code,description)`。此版 TypeScript REPL 用 `inspect(...)` 显示结果。`lg dsh --no-code-mode` 保留原生工具。仍兼容旧的 `tool-executor-*` 配置。 |

同名的 `apply_patch` 工具可能要求 Codex 的 `patch`、DSH 的 `input` 或 OpenCode 的 `patchText`。Liftgate 在转换后按调用方原始格式交还参数。工具仍需遵守客户端自己的执行权限。
