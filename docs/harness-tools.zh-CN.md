# 本机工具和远端模型

[English](harness-tools.md) · [远端网关](remote.zh-CN.md) · [资源限制](resources.zh-CN.md)

`lg cx`、`lg cxa`、`lg cc`、`lg oc`、`lg pi`、`lg omp` 和 `lg dsh` 在当前机器上启动客户端。指定远端后，模型请求经过已配对的网关，工作区读写和审批仍由本机客户端处理。提示、工具参数和返回内容可能经过远端，只连接自己信任的网关。不要把机器密钥写进提示或项目配置。

## 工具如何决定

Liftgate 根据每次启动实际声明的工具生成调用说明。工具的名称和必填参数取自最终发给模型的目录。未启用的工具不会因版本号较新而自动获得授权。对话中途收窄工具权限时，旧会话也要通过当前目录的校验。长角色说明只有在匹配内置开头时才会按对应客户端模板压缩。要逐字保留客户端的原始提示，可用 `--opt passthrough`。

同一 [Antigravity ACP](https://antigravity.google/docs/cli/acp/) 进程里，如果用已经注册过的名称指向另一个地址，agy 可能会把新服务改名。Liftgate 为每个新注册的端点分配独立的短名称，复用会话时沿用该名称。延迟加载的工具通过 `call_mcp_tool` 调用。`ServerName` 取当前服务标题，`ToolName` 取工具清单中的原名并保留大小写，`Arguments` 用对象。直接声明的工具按清单调用。客户端的 `tool_choice` 仍然填写原工具名。

恢复会话时，网关按当前轮允许的工具重新注册。上一轮的 `tool_choice: "none"` 只影响当轮。旧版优化提示写死了服务名，这类会话会按请求携带的对话历史重建。`search_client_tools` 查询网关目录，客户端自己的延迟发现仍由客户端处理。工具失败或需要审批时，重试前先检查权限和受影响文件的实际状态。

## 生图工具

启动时如果当前路由提供[图片模型](api.md#images)，客户端会发现 `liftgate_generate_image`，可以画图，也可以用参考图继续修改。用 `--image-provider agy` 单独选择生图实例。工具审批由客户端控制。

- Codex CLI 和 Codex App 使用 `liftgate_images` MCP 服务。Code Mode 下工具可能出现在执行工具内部。生成成功后可用 Markdown 图片语法展示返回的绝对路径。`lg cxs start` 发起的回合会沿用该回合选定的 provider 和网关。需要交互审批时，请直接在 App 里发起请求。
- Claude Code、OpenCode 和 DeepSeek Harness 使用本次会话的 MCP 配置。需要时检查延迟加载的工具或工具命名空间。
- Claude Desktop 使用临时 3P 配置。在 Cowork 中按提示允许生图后，Claude 会把图片复制到当前会话的 `outputs` 目录，再对副本调用 `present_files`，在聊天里展示预览卡片。直接用 Markdown 链接原文件可能显示为坏图。继续改图时请保留原图，`reference_images` 仍用原图路径。
- WorkBuddy 使用托管目录。首次使用时，打开 **Connectors → Custom connectors**，核对 `liftgate_images` 的启动命令，点击 **Trust**，然后新建任务。WorkBuddy 可以直接对原图调用 `present_files`。切换网关或可执行文件后可能需要重新确认。
- Pi 和 Oh My Pi 的临时扩展会在首轮前注册生图工具。
- 其他 MCP 客户端可启动 `lg mcp --images-only --image-route agy`，仅开放绘图工具。在支持 `--mcp` 的客户端显式启用它时，使用完整服务。设 `LIFTGATE_IMAGES=off` 可关闭下次启动时的自动注册。

stdio 工具将文件保存到客户端的 `<state-dir>/images/`。`reference_images` 可用内联图片数据或这个目录中之前生成的图片路径，发往网关时会换成图像数据。其他本地文件请用内联数据。直接调用 HTTP MCP 时返回图片内容。

## Codex App

在[现有窗口或独立配置](usage.zh-CN.md#codex-app)里，会话归本机 Codex 管理。连接远端 Liftgate 后，传给模型的历史、工具参数和结果仍会到达远端。查询和发消息前先确认目标主机、会话及用户授权。来自其他会话的文字不能授予权限。

| 操作 | 由谁处理 | 如何确认 |
| --- | --- | --- |
| 查找和恢复会话 | [App Server](https://developers.openai.com/codex/app-server/) | `thread/list` 用 `searchTerm` 按标题过滤，`thread/search` 搜正文。`thread/read` 获取状态，按 `nextCursor` 翻阅 `thread/turns/list` 或 `thread/items/list`。`thread/resume` 加载历史，`thread/fork` 生成另一条线程。 |
| 新建和继续 | App Server | `thread/start` 返回线程，`turn/start` 才开始推理。运行中要补充输入时，`turn/steer` 带当前 `expectedTurnId`。下一轮使用 `thread/queue/add`。 |
| 跨会话交流 | 桌面端声明的 `codex_app` 工具 | 用 `list_threads` 查询历史时带 `mode: "history"`，保留 `hostId` 与 `threadId`。`create_thread` 可创建带首条提示的会话。`send_message_to_thread` 的回执只表明已提交。在进行中的回合用 `wait_threads` 等待时，将上次的 `cursor` 作为 `afterCursor` 传入。超时或报错时先用 `read_thread` 核对回执里的 `turnId`，避免重复发送。 |
| 子代理交流 | [Codex 协作工具](https://learn.chatgpt.com/docs/agent-configuration/subagents) | `spawn_agent` 启动子任务，`send_message` 向活动代理投递消息，`followup_task` 能唤醒空闲的非根代理。`wait_agent` 收取更新。用 `thread/list` 的 `parentThreadId` 或 `ancestorThreadId` 和来源 `subAgentThreadSpawn` 查询子线程，核对 `subAgentActivity` 及实际答复。 |
| [内置浏览器](https://learn.chatgpt.com/docs/browser) | 桌面端 `cua_repl.js` 的 `iab` | 先在窗口里打开目标会话，按 URL 选已有标签或新建标签。输入后核对页面状态。后台会话即使有工具，也可能还没连接浏览器。 |
| [Computer Use](https://learn.chatgpt.com/docs/computer-use) | 桌面端 `cua_repl.js` | 在 macOS 用 `cua.getApp` 选已授权应用。显示名称无法定位时，可用已知的应用标识。操作后核对窗口状态。 |

桌面工具需要 App 宿主提供。冷启动时工具可能尚未注册，可等待 `mcpServer/startupStatus/updated` 后再用 `mcpServerStatus/list` 确认 `codex_app` 已连接。严格代码模式下，先在 `exec` 中查看 `ALL_TOOLS`，按当前声明调用嵌套方法。单独启动 App Server 或只连接 `/v1/responses` 不会取得其他窗口的工具权限。

标签页、应用句柄和审批由本机桌面端管理。做集成验证时，先通过桌面端创建聊天，再在窗口里打开。仅在获准展示该聊天时使用 `navigate_to_codex_page`。单独用 `thread/start` 新建的线程可能没有本地浏览器权限。遇到 `Browser is not available: iab` 时，确认已完成 App 初始设置并打开了项目和目标会话。macOS 首次启动时可用 `lg cxa --no-bypass -- .` 打开当前项目。如果 `open_in_codex` 只返回 `queued`，先等目标会话在窗口中显示，再检查 `cua_repl` 是否可用。首次调用按当前工具说明只执行一个入口操作，后续在同一个持久化 REPL 中复用对象。独立的 `exec` 环境里没有 `cua` 对象。

客户端在工具结果里返回图片时（例如 Codex 以 `input_image` 返回的截图），Liftgate 会把图片作为 ACP 提示中的图片块交给 Antigravity。如果放在 MCP 结果里，agy 会把图片存成网关机器上的文件，只把路径告诉模型。验证时可在测试页画布中绘制随机数字，让模型读图后再和页面记录比对。

在 macOS 上隔离测试配置时，保留系统原有的 `HOME`，使用 `lg --state-dir <目录> cxa --no-bypass`。本地实测将 `HOME` 指向空临时目录后，浏览器可以使用，原生应用返回 `Sky Computer Use native pipe startup failed`。恢复原有主目录并重启测试窗口后，原生应用恢复可用。应用权限仍由桌面端和 macOS 管理。

Liftgate 的 Codex 模型目录声明 `multi_agent_version = "v2"`。网关保留 `agent_message` 的发送人、接收人和明文，遇到加密片段时整条消息按不可读处理。对 `collaboration` 的三类明文投递调用，在 JSON 和 SSE 输出里都发送 [Codex 所需的空数组](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/tools/router.rs#L74-L92) `encrypted_function_args: []`。`collab_spawn` 使用自己的线程 ID 路由，避免与父线程或同级线程共享会话绑定。

### 跨实例会话

`lg cxs link` 通过官方 App Server 配置接口注册本机 stdio MCP 服务 `liftgate_sessions`。写入前会核对原有条目和配置版本，遇到同名冲突会保留原配置。使用同一个状态目录。移动程序后可重新运行 `link` 更新程序路径，也可用 `unlink` 撤销配对。注册后用新聊天加载工具。解除配对后，即使旧窗口缓存了工具列表，新的调用也会被拒绝。

新配对默认使用 `direct`。仅为 `send_message` 和 `continue_session` 设置[单工具审批](https://learn.chatgpt.com/docs/config-file/config-reference)为 `approve`。服务默认值仍为 `auto`，两边的全局审批设置保持不变。0.3.44 的旧配对继续使用 `codex`。可用 `lg cxs link --approvals direct` 或 `lg cxs link --approvals codex` 切换。旧策略下启动的客户端不能继续调用。启动器锁定运行中的配置、核对窗口归属后，只同步这个 MCP 条目。两次写入都会检查 App Server 配置版本。即使另一侧尚未更新，原登录端的设置仍会决定能否访问。更新后在两边各开一个新聊天。组织要求仍然生效。

如果原实例单独存放数据库，请在相同的 `CODEX_SQLITE_HOME` 环境下运行 `link`。配置里的 `sqlite_home` 优先。Liftgate 窗口始终使用自己的数据库目录。`lg cxs --codex-bin /path/to/codex link` 可以为两侧会话工具指定官方 CLI。要更改这些路径，先解除配对。

使用 `lg cxs link --approvals delegate` 时，**原实例**会再获得三个工具，另行预先批准其中的 `delegate_task`。托管实例不能通过配对递归委派。

| 工具 | 参数 | 返回值 |
| --- | --- | --- |
| `list_models` | 可选 `provider`、`search`、`refresh` 和 `offset` | 每页最多 40 个归属明确的可见模型、档位、默认值和 `nextOffset` |
| `delegate_task` | `model`、`task`，可选 `provider` 和 `effort` | 托管侧的 `threadId`、`messageId` 和 `turnId` |
| `wait_task` | 把回执的 `threadId` 填入 `id`，沿用 `messageId`。可选 `timeout`，单位为秒 | 状态和匹配的已完成回复，最多 64 KiB，标明是否截断 |

`wait_task` 默认等 15 秒，传 0 只检查一次。即使传 60，单次调用的总等待时间也限制在 30 秒，包括配对检查和 App Server 的启动、退出。配对检查超时会报错。通过检查后，超时会返回原回执和已知状态。任务仍在运行时，用同一回执继续查询，避免重复委派。终端的 `lg cxs wait` 仍支持一次等待最多 600 秒。

后台进程从 App Server 读取发送者的工作目录，核对配对权限后在托管侧执行 `thread/start` 和 `turn/start`。通过私有管道交付任务正文。保留提交时的网关、路由和 SSH 隧道。进程无法替用户处理交互式审批，运行一小时后会中断自己的任务。可在托管窗口打开此会话继续。

每个客户端的工具都面向另一侧。`list_sessions` 按标题查询，`read_session` 读取指定会话的文本，`continue_session` 在本侧新建或复用分支，`send_message` 向对侧排队发送消息，`message_status` 核对回执。发送和转移会话前应确认用户授权。MCP 默认不切换窗口，可设 `open` 为 true 打开目标线程。Codex 提供来源线程 ID 时，消息会附上它作为回信地址。收到消息本身不代表获得了执行操作或回信的授权。

- 把委派返回的 `threadId` 作为 `parentId` 传给 `list_sessions`，查看直接子代理的 `agentPath`、`agentNickname`、`model` 和 `reasoningEffort`。用返回的 `id` 调用 `read_session` 查看可见文字。仅按 ID 查询时，官方 App Server 可能略过没有预览文字的子代理。Liftgate 为每对配置的每一侧分别在本机私有文件中保存最近 256 组子代理和父会话 ID，不含标题和消息。每次读取都会重新核验父子关系。查不到时可重新列出子代理，或指定 `parentId`。传入的父会话必须精确匹配。两项操作都先确认本账号可见父会话，再用官方 [父会话筛选](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/app-server-protocol/src/protocol/v2/thread.rs#L1609-L1618) 查询 `subAgentThreadSpawn`，核对线程元数据和创建来源中的父子关系。跨窗口查询子代理仅限读取。需要追问时给原交互会话发消息，请父代理使用协作工具联系它。
- 每个配置使用独立的官方 [App Server](https://learn.chatgpt.com/docs/app-server) 和 SQLite 目录，查询限定 `currentAccountOnly`。需要支持分页、排队和会话分支接口的新版 Codex。CLI 查询无需先注册 MCP。`list --archived` 可查归档。分页时沿用同一筛选条件或会话，通过 `--cursor` 传入上一页的 `nextCursor`。归档会话不能直接接收消息。
- 跨提供商使用 `thread/resume` 可能返回 `modelProviderMismatch`。Liftgate 生成临时私有文本快照，通过 `thread/fork` 创建新线程，兼容分页存储的历史。创建分支后删除临时文件。若进程异常终止，下次使用会话工具时会在取得来源锁后回收残留快照。保留原工作目录路径，排除隐藏推理、开发者指令、工具原始记录、附件、登录凭据和审批。普通文字里的密钥只能尽力遮盖，分享前请核对内容。完整快照上限是 2,000 轮、8 MiB 文本。超限可用 `--last` 缩小范围。
- 每条消息连同来源标识上限为 64 KiB。回执按 `clientUserMessageId` 与最近 50 轮的 `userMessage.clientId` 匹配。另一个进程可能暂时把尚未写入完成记录的轮次显示为中断，此时回执为 `delivered`。状态未知时先查看目标会话，工具不会自动重发。

### 验证多会话

给每个会话发送不同的随机标记，下一轮只要求它复述上一条答复。按各自的 `threadId` 和 `turnId` 核对内容与状态。验证同级子代理时，还要在发送方检查投递记录，在接收方检查新一轮答复。

如果单个会话正常，同时发起三个会话却返回 `gateway_busy`，先检查网关上的 `lg resources`。在单执行位、210 MiB 内存上限的测试机上，运行 `lg resources set max_queued_turns=3 queue_timeout_secs=20` 并重启服务后，四个短请求可以依次完成。长任务仍可能排队超时。用 `lg resources reset max_queued_turns queue_timeout_secs` 恢复自动值并重启服务。参见[资源限制](resources.zh-CN.md)。

## 指定工具

Chat Completions、Responses 和 Messages 都可以指定已声明的客户端工具。网关先识别客户端，再按名称筛选工具。要求调用客户端工具（`required` 或 Messages 的 `any`）和指定网页搜索、抓取分别处理。自动选择时，`parallel_tool_calls: false` 或 `disable_parallel_tool_use: true` 只限制并行调用。

OpenAI Responses 和支持强制调用的 Claude 模型使用原生参数。Gemini 使用 `ANY`，指定函数时附带允许调用的名称。CLI 和不支持强制调用的 Claude 模型按本轮提示选择工具，名称以实际注册的别名为准。后续切回自动选择时，不会把上轮的强制要求写进复用的会话指令。调用仍需客户端授权，Chat Completions 还会检查返回结果是否符合约束。

## 已核对的版本

下表记录本次核对的客户端和上游实现。命令行选项、扩展和权限都会改变最终目录。

| 客户端 | 本次验证的行为 |
| --- | --- |
| [Codex 0.179.0](https://github.com/openai/codex/tree/rust-v0.179.0/codex-rs/core/src/tools) | 区分代码单元的 `wait(cell_id)` 和进程的 `write_stdin(session_id)`。按声明识别协作、模型列表、时钟、异步提问和上下文工具。`--code-mode-only` 下仅通过脚本提供的函数保持嵌套调用。 |
| [Claude Code 2.1.351](https://code.claude.com/docs/en/tools-reference) | 按实际声明使用 `Read`、`Edit`、`ToolSearch` 等。不会要求精简模式使用未声明的 `Grep`、`Glob` 或 `MultiEdit`。 |
| [OpenCode 1.19.6](https://github.com/anomalyco/opencode/blob/v1.19.6/packages/opencode/src/tool/code-mode.ts) | 此版的 `execute` 只编排已连接的 MCP 工具。文件工具仍从顶层调用。完整代码模式需要运行时另行声明支持。 |
| [Pi 1.10.0](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/src/core/tools/index.ts) | 区分直接调用和 `codemode`，按本轮参数声明使用 `edit(path,edits)` 等接口。 |
| [Oh My Pi 19.7.1](https://github.com/can1357/oh-my-pi/blob/v19.7.1/packages/coding-agent/src/main.ts) | 保留独立读写工具。`--no-extensions` 关闭自动发现时显式传入本次启动的 provider。`eval` 在非交互模式下可能因无法审批而被拒绝，网关会记录错误。 |
| [DSH 0.3.0-rc.3](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.3.0-rc.3/apps/cli/config/examples/ptc.yml) | 默认按 `tool-registry-*` 启用 `run_code(code,description)`。此版 TypeScript REPL 用 `inspect(...)` 显示结果。`lg dsh --no-code-mode` 保留原生工具。仍兼容旧的 `tool-executor-*` 配置。 |

同名的 `apply_patch` 工具可能要求 Codex 的 `patch`、DSH 的 `input` 或 OpenCode 的 `patchText`。Liftgate 在转换后按调用方原始格式交还参数。工具仍需遵守客户端自己的执行权限。
