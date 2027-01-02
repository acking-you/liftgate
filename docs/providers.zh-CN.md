# Provider（上游）

Liftgate 最初是把 Google Antigravity 接到标准 API 之后。从 0.3.0 起，同一个网关可以把任意
Harness 路由到**任意 Provider**：Antigravity、OpenAI / Anthropic / Gemini 官方平台 API、本地
CLI Agent（`codex app-server`、`grok`、`claude`、`codebuddy`、`pi`）、Grok Bot（`grok-bot`，通过 Cursor 的
`GrokBotService` Connect RPC）、Gemini App 网页聊天（`gemini-app`），以及任何兼容 OpenAI、Anthropic 或 Gemini 协议的端点
（vLLM、LM Studio、公司内部代理）。Harness 仍然只和 Liftgate 说 OpenAI Responses 或 Anthropic
Messages；翻译、优化与转发都由 Liftgate 完成。

[English](providers.md)

## 一分钟上手

```bash
lg provider                      # 列出 Provider、就绪状态与默认项（★）
lg provider login openai         # 保存 API Key（隐藏输入）并自动测试连通
lg cx -P openai                  # 只让这一个 Codex 会话走 OpenAI，不改任何全局配置
lg cc -P anthropic@passthrough   # Claude Code 走 Anthropic，并原样透传上下文
lg provider use anthropic        # 设为新会话的默认 Provider
lg provider show anthropic       # 能力、模型列表与 SDK 接入地址
```

监控面板的 **Provider**（`#/providers`）页面可交互式完成全部管理。标签按登录方式分为三组：**账号登录**（Antigravity、Codex、Grok、Claude Code、CodeBuddy、Pi、Oh My Pi、Grok Bot、Gemini App）、**官方 API Key**（OpenAI、Anthropic、Gemini 的官方端点）和**自定义**（你自己指定 URL 的实例，例如兼容 OpenAI 或 Anthropic 的服务）。每个标签展开它的**实例流向**：网关、这一类和每个实例连成一张图，实例正在处理请求时连线上有流动的圆点，默认实例和共用账号的实例都有标注。选中一个实例即可登录、复制启动命令和 SDK 地址、查看配置、客户端与额度，并设为默认、测试、Fork、编辑、停用或删除。**删除**会先弹出确认，列出会删掉的内容：实例本身、保存的密钥，以及它自己的登录目录（`~/.liftgate/providers/<id>`，等它不再有任何进程在运行后才删除）。还有其他实例在用的目录、任何不是它自己的目录都会保留，你本机 CLI 自己的登录也不会被碰。Claude Code 的**登录**显示主机终端命令。其他实例在网关内部完成登录，不打开终端窗口：页面显示 CLI 打印的链接、设备码或问题（Grok 的账号菜单与 CodeBuddy 的站点类型按你的选择自动作答），把你的回答传回去；**取消**会停止它，并删掉它创建的内容。你在页面里输入的密钥（API Provider 或 Pi 的）只留在网关内存里，直到 CLI 或保险库收下：它不会出现在登录记录、日志或指标里，CLI 回显出来的部分也会被抹掉。**登录诊断指标**列出最近的登录：每一步花了多久、失败的停在哪一步。编辑器负责保存密钥（只写）、从端点实时模型目录中选择模型，以及把内置 Provider 恢复默认。**路由**（`#/routing`）页面展示最近每个请求去了哪个实例、由哪条规则决定。`lg top` 顶栏显示默认 Provider 与优化模式。

## 什么时候会启动 Provider

内置条目是模板。仅安装 CLI 或保存其他设置不会启动它。对于支持模型发现和额度读取的实例，网关只会在用户添加实例、设为默认、写入路由、配置或验证后自动探测。未指定默认实例时，请求仍会回退到 `agy`。直接发请求、点击**测试**或在单个实例中手动刷新额度可以按需启动对应的 CLI。刷新整个仪表盘时，未配置的模板只显示已有缓存。CLI 自动更新由独立开关控制。

同一实例在配置不变时会共用正在进行的模型探测。重载其他实例的配置会保留原会话，包括正在等待结果的工具调用。账号、命令或实际使用的代理变化时，网关会回收受影响的会话。macOS 上，每个网关按需启动一个辅助进程，网关异常退出时由它清理已登记的 CLI 进程组。

## 安装缺少的 CLI

添加实例或登录时，如果网关缺少 Grok Build、Codex、CodeBuddy Code、Pi 或 Oh My Pi，点击对应命令旁的 **填入终端**。在网关主机上运行 `lg terminal grant` 获取[临时授权码](remote.zh-CN.md#主机监控与终端)，填入授权码后会打开一个新终端。命令已经填好，可以修改，按 **Enter** 才会执行。

终端使用运行 Liftgate 的服务账号和终端环境。面板里的安装代理和进度提示仅用于本机的 **一键安装** 按钮。等命令执行完，点击 **返回并重新检测**，面板会关闭终端并重新检查 CLI，保留已填写的实例信息。终端不可用时仍可复制命令。

在 Unix 上，Pi 的安装命令如果需要用 nvm 或 fnm 升级 Node，会先在终端内加载版本管理器，再执行 npm。网关进程保留原有的 `PATH`。如果重新检测仍然只找到旧版 Node，请把新版 Node 和 Pi 所在的目录加进服务的 `PATH`，再等网关空闲时重启。

## 添加第二个 Antigravity 登录

![Provider 页面的 Antigravity 实例，agy-2 正在处理请求（演示数据）。](assets/provider-instance-flow.png)

1. 打开 **Provider**，切到 **Antigravity** 标签，点列表末尾的 **添加实例**（或点 **添加 Provider** 再选 **Antigravity**）。保留建议的 ID（例如 `agy-2`）或自己填写，点 **登录并创建**。新实例有自己的登录目录 `~/.liftgate/providers/agy-2`，不会沿用其他实例的账号；默认路由保持不变。
2. 在本机面板或已登录的 [HTTPS 远程面板](remote.zh-CN.md) 中打开登录对话框给出的链接。网关会在后台运行官方的 `agy acp --login`。完成 Google 授权后，如需输入授权码，回到同一个对话框填写即可。服务器无需桌面环境。Liftgate 会通过该实例的 ACP 模型列表或 `agy usage --json` 确认登录成功，再创建实例。点 **取消登录** 可终止流程。
   如果面板提示在网关主机运行命令，请按提示操作。自定义启动命令、参数、代理、端点或状态目录的实例可能需要通过 CLI 登录。普通的第二个实例也可以在网关主机运行 `lg provider login agy-2 --driver agy_acp`。
3. 每次登录（无论来自面板还是 `lg provider login`）结束后都会自动测试，测试不通过的实例会被立即禁用（默认 Provider 不会被禁用，只报告失败）。**测试** 按钮随时做同样的检查：agy 实例要能建立会话；Codex、Grok 实例要 `codex login status`、`grok whoami` 显示已登录；API 实例的端点要能用它的密钥访问。账号由 CLI 自己管理，网关从不读取令牌。通过 Liftgate 登录后，下一条消息就使用新账号。运行中的 Codex 和 Grok 会一直沿用启动时的账号。所以自己在终端里运行 `codex login` 或 `grok login` 后，已有的对话仍用原来的账号，新对话在 30 分钟内也可能用到它。agy 实例在自己的 HOME 里建立会话，所以它在那里登录之前，测试都会失败。
4. 用 `lg cx -P agy-2` 为新客户端指定实例，或点 **设为默认**。可通过 `#/providers/agy-2` 直接打开这个实例。它正在处理请求时，连线上会有流动的圆点，实例行显示「回答中」和请求数。
5. 实例面板会显示它的套餐额度和费用：网关用实例自己的登录状态执行 ACP `/usage` 或 `agy usage --json`。

**agy 实例如何彼此隔开。** agy 把 Google 登录保存在系统钥匙串里，`--gemini-dir` 挪不走它。所以实例的每个 `agy` 进程（`acp`、`acp --login`、`usage`）都以实例目录作为 `HOME`（Windows 上同时设 `USERPROFILE`）运行，agy 把这个实例的数据（`.gemini`）和登录都放在那里。macOS 上这个目录里有一个只属于它的钥匙串 `Library/Keychains/liftgate-agy.keychain-db`，是这个 HOME 唯一且默认的钥匙串。它没有密码，靠目录「仅所有者可访问」的权限保护，和 agy 自己的令牌文件一样。Linux 上实例不连接 D-Bus 会话总线，agy 会把登录存进这个 `HOME` 下的文件。Windows 上实例将该目录设为 `USERPROFILE`、清除 `HOMEDRIVE`/`HOMEPATH` 并设置 `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`，让 agy 跳过 Windows 凭据管理器，把登录存进这个目录下的文件。你自己的 `agy`、内置的 `agy` 实例和它的 Fork 继续使用你的 `HOME`、数据和登录。登录前会先确认一个全新的空 HOME 处于未登录状态，登录后再确认一次；如果某个 agy 版本对所有 HOME 只保留一份登录，登录会被拒绝，而不会覆盖你的登录。无法按 HOME 隔开登录的情况（不支持的平台，或参数里指定了 `--gemini-dir` 的配置）下，实例不能单独登录：请 Fork `agy`，添加一个共用你账号的实例。此前添加的实例用的其实是你自己的登录，需要各自重新登录一次。

**你为 agy 自己配置的内容。** Liftgate 的会话沿用你的 agy 设置、对话记录和登录，但不加载 `~/.gemini` 里的 MCP 服务、插件、规则、技能和钩子，只有 `~/.gemini/antigravity-cli/skills` 里的技能例外。要用哪个 MCP 服务，就在客户端里配置。agy 自带的命令、文件工具、工作流和子智能体也不会交给模型，因为它们会在网关主机上运行。模型能用的是 agy 的网页搜索和客户端的工具。用 `--data-dir` 或 `--gemini-dir` 自己指定目录的实例也一样。为此 Liftgate 会在 `~/.liftgate/agy-sessions/` 里保留自己的目录。如果 agy 太旧，做不到这一点，Liftgate 就不会使用它：对话、额度和生图都会报错，并提示运行 `lg agy update`。

## 同一个账号换个名字：Fork

添加的实例总是单独登录：本地 CLI（Antigravity、Codex、Grok）在新目录里登录一个账号，API 实例（OpenAI、Anthropic、Gemini 或自定义地址）需要填写自己的地址和密钥，不再读取内置实例的环境变量。想让**同一个**账号以另一个 ID 出现，例如再来一个默认模型更快或使用透传模式的 `agy`，就对实例使用 Fork：在它的详情面板点 **Fork**，或者

```bash
lg provider fork agy agy-fast --name "Fast agy"
lg provider set agy-fast -m gemini-4-hydrogen-high
```

Fork 复制整个配置，并且和源实例完全一样地登录：同一个登录目录（源实例是内置实例时，就是 CLI 自己的默认登录）、同一个环境变量，或一份保存的密钥副本。新 ID 默认为 `<id>-fork`，两个实例都会显示「与 … 共用账号」。共用的登录目录始终共用，在任一实例上重新登录都会同时改变两者的账号；复制的密钥此后各自独立。`lg provider add --from <id>` 只复制配置，不复制登录。

## 内置 Provider

| Id | 类型 | 上游 | 凭据 |
| --- | --- | --- | --- |
| `agy` | 本地 CLI 会话 | `agy acp`（Google Antigravity） | `lg agy login`（Liftgate 从不读取） |
| `openai` | HTTP API | OpenAI `/v1/responses` | `OPENAI_API_KEY` 或 `lg provider login openai` |
| `anthropic` | HTTP API | Anthropic `/v1/messages` | `ANTHROPIC_API_KEY` 或 `lg provider login anthropic` |
| `gemini` | HTTP API | Gemini `streamGenerateContent` | `GEMINI_API_KEY` / `GOOGLE_API_KEY` 或 `lg provider login gemini` |
| `codex-app-server` | 本地 CLI 会话 | `codex app-server`（stdio JSON-RPC） | Codex CLI 自身登录，或保存的 OpenAI Key |
| `grok-acp` | 本地 CLI 会话 | `grok agent stdio`（ACP） | `grok` CLI 自身登录，或保存/导出的 `XAI_API_KEY` |
| `grok-bot` | 云端 RPC 会话 | `aiserver.v1.GrokBotService`（`api2.cursor.sh` Connect RPC） | Grok Bot 桌面应用的登录，或用 `lg provider login` 走 Cursor 浏览器登录 |
| `gemini-app` | 网页聊天 | 你浏览器里的 `gemini.google.com` 聊天页面 | 那个浏览器的登录，由面板连接 |
| `claude-code` | 本地 TUI 会话 | 交互式 `claude` 和官方 Hooks | 按实例登录的 Claude 订阅 |
| `codebuddy` | 本地 CLI 会话 | `codebuddy --acp`（CodeBuddy Code，ACP） | `codebuddy` CLI 自身登录（WorkBuddy / CodeBuddy 套餐），或保存的 `CODEBUDDY_API_KEY` |
| `pi` | 本地 CLI 会话 | `pi --mode rpc`（Pi coding agent，JSONL RPC） | `pi auth login` 登录的任何账号：订阅（Google AI Ultra、ChatGPT、Claude、Copilot 等），或 Pi 自己保存的 API Key |
| `omp` | 本地 CLI 会话 | `omp --mode rpc`（Oh My Pi coding agent，JSONL RPC） | `omp login` 登录的任何账号：订阅（Google AI Ultra、ChatGPT、Claude、Copilot、Cursor 等），或 Oh My Pi 自己保存的 API Key |

**Grok Bot（`grok-bot`）。** Grok Bot 没有公开 API，也没有本地 CLI 服务，因此 Liftgate 像 Grok Bot
桌面应用一样，通过 `https://api2.cursor.sh` 上的 `aiserver.v1.GrokBotService` Connect RPC 接入。Grok Bot
自己选择云端模型，所以每个实例提供两个模型：给编码 Harness 用的 `grok-bot-auto`，以及纯对话用的
`grok-bot-chat`（保留 Grok Bot 自带的 Web 与 X 搜索，不注入 Harness 的工具和指令；在实例上设置
`extra.native_chat: true`，或在面板编辑框里勾选，可让所有模型都走纯对话）。内置的 `grok-bot` 实例及其分叉使用桌面应用的
登录（`sand-secrets.json`；网关按需读取，可能弹出系统钥匙串提示，且从不刷新它）。其他实例通过 Cursor 的浏览器登录：
`lg provider login grok-bot-2 --driver grok_bot`（或在面板点 **登录**）把凭据存入 `credentials.json` 并在那里续期。
每个会话使用一个专属的隐藏 Bot，对话继续时复用，结束后删除。Harness 工具以名为 `lg` 的桌面 MCP 服务提供给 Bot
（Shell、文件、消息和 URL 操作一律关闭，命令只在你的 Harness 里执行）；Bot 无法挂载它时，工具写进提示词，
并从回复中解析 Bot 写出的 XML 工具调用。

如果上游已结束本轮但回复还没送达，Liftgate 会回读同一个 Bot 的会话记录，不重发用户消息。模拟工具调用需要正式记录确认参数，预览不会触发执行。Bot 报告的网页搜索、读取和返回内容可在工具记录中查看。

**Gemini App（`gemini-app`）。** Gemini App 没有公开 API，这个需要主动连接才能用的 Provider 和人一样工作：在你平时用的浏览器里，用 Google 官方的 `gemini.google.com` 页面对话。Liftgate 的扩展在后台标签页打开页面、写入消息、选择模型并读取回答。所有请求都由页面自己发出，登录信息不会离开浏览器。Google 并没有为这种用法开放网页聊天，它的[服务条款](https://policies.google.com/terms)限制自动化访问，也可能限制或停用账号，请自行判断是否用自己的账号。官方支持的方式是 [Gemini API](https://ai.google.dev/)（`gemini`）。

连接方法：在网关所在的电脑上，用 Chrome、Edge、Brave 或 Vivaldi 打开面板，选择 **Gemini App**，点击**连接浏览器**。第一次需要按对话框的提示加载扩展：在浏览器的扩展页打开开发人员模式，点击「加载解压缩的扩展」，选择 Liftgate 状态目录里的 `browser-extension` 文件夹。随后浏览器会请你允许这个网关。扩展随 Liftgate 自动更新，它只能访问 `gemini.google.com` 和本机的网关。

- **保持浏览器打开。** 页面是名为 **Liftgate** 的标签组里的一个标签页，五分钟没有任务就会关闭。页面打开期间，浏览器会提示 Liftgate 正在调试，这样后台标签页才能全速运行；点击取消会关闭该标签页。如果你在这个标签页里打开了自己的对话，它就归你使用：Liftgate 不会读取或删除那个对话，会换一个标签页继续。
- **断开连接。** 在实例页点击**断开连接**，或在浏览器工具栏点击扩展图标撤销配对。一个网关同时只用一个浏览器，连接新的会替换旧的。
- **节奏。** 编码 Agent 发消息远比人多，所以 Liftgate 会主动放慢。所有会话共用一条队列：同一时间只发一条，每次答完至少停 5 秒，页面出问题后停得更久。最多连续发 30 条，之后每 90 秒恢复一条，相当于第一小时约 70 条，之后每小时约 40 条，长任务从这里开始会变慢。30 条用掉一半后，标题、回顾和建议就不再发送。
- **模型。** `gemini-app-carbon`、`gemini-app-neon` 和 `gemini-app-helium` 对应网页的模型菜单，思考强度 low、medium、high 对应菜单里的思考等级。有哪些取决于你的订阅，菜单里的其他名称可以写成 `gemini-app-<名称>`。网页会记住最后一次的选择，你自己对话时也会沿用。
- **对话。** 每次请求都是一个独立的对话，带上会话的完整历史，答完即删。标题、回顾和建议使用临时对话，由 Gemini 自己选择模型。
- **速度。** Gemini 开始回答前大约需要 5 秒，在它自己的网页上也一样。编码 Agent 的每一步大约 10 到 20 秒。
- **工具。** 网页聊天没有工具接口，所以 Harness 的工具写在提示词里，由模型在回复文本中调用。一次回复里的调用会先整批校验，再交给 Harness；格式有误时会退回给模型修正一次。图片不会发送，提示词里会说明这一点。
- **上下文。** Google 给网页聊天的窗口是[无订阅 32k、AI Plus 128k、更高套餐 1M](https://support.google.com/gemini/answer/16275805)，装不下的内容会被直接丢掉。Liftgate 按 128k 处理，可在实例设置的**模型与上下文**里改成实际值。网页聊天不返回 Token 数，因此客户端拿到的是用于触发压缩的估算值，用量页面不计。
- **人工验证。** Google 仍可能要求确认是真人在使用。它也会看网络地址，所以多人共用的代理或 VPN 更容易触发。Liftgate 不会代答，并且不再发送任何消息。请在那个浏览器里打开 `gemini.google.com` 完成验证，再测试一次实例，之后会从慢速重新开始。
- **限额。** **套餐额度**和 `lg quota` 显示 Gemini 用量页上的 5 小时和每周限额，有人查看时才读取，最多每五分钟一次。编码 Agent 消耗得很快。某个模型用完时会报限额错误，并给出恢复时间。

### Antigravity 生图

[生图接口](api.md#images)通过[官方无界面 CLI](https://antigravity.google/docs/cli/headless/) 使用所选实例的登录状态及代理。支持 agy 默认目录和 Liftgate 管理的独立主目录。带有额外 ACP 启动参数或自定义 `--gemini-dir` 的实例无法保证使用同一账号，因此不会出现在生图目录里。要修改的图片必须随请求附上，提示词里写的路径不会被打开。为此需要 agy 1.5.30 或更新的版本。已列出的路由如果调用失败，请检查 agy 账号的权限和图片额度。

### Codex（`codex app-server`）

你为 Codex 配置的 MCP 服务和插件不会出现在这些会话里，要用哪个 MCP 服务，就在 Harness 里配置。Codex 主目录（`~/.codex`）里的 `AGENTS.md` 仍会进入提示，你在 Codex 里信任过的钩子也仍会在网关上运行。

### Grok（`grok agent stdio`）

- **工具。** 只有 Harness 自己的工具会运行，经由网关的 MCP 服务 `lg`。Grok 2 还会给模型提供 Shell 和文件工具。Liftgate 让 Grok 会话运行在 `~/.liftgate/grok-sessions/` 里，那里的 `.grok/config.toml` 会拒绝这些工具。模型调用时会收到错误，然后继续。只有请求允许使用托管联网时，`WebSearch` 和 `WebFetch` 才会运行。
- **你自己的设置。** 你为 Grok 配置的 MCP 服务不会出现在这些会话里，插件带来的也一样；要用哪个，就在 Harness 里配置。Grok 还会读取你为 Claude Code 和 Cursor 准备的说明、规则、技能、钩子和 MCP 服务，Liftgate 会关掉这些。Grok 自己的说明、技能和钩子仍然有效：前两者会进入提示，钩子在网关上运行。
- **长内容。** Grok 一次最多接收 40,000 字节的工具结果和约 100,000 字节的提示。更长的内容由 Liftgate 缩短，模型用 `read_context_spill` 读取其余部分。直通模式下同样如此。

### Claude Code 订阅（实验性）

在网关所在的 macOS 或 Linux 上安装官方 [Claude Code CLI](https://code.claude.com/docs/en/setup)，
当前支持从 2.1.332 起的 2.1 系列。网页会给出登录命令，首次设置在网关主机终端完成。

```bash
lg provider login claude-code
lg provider test claude-code
lg cx -P claude-code
```

选择 Claude 订阅登录，核对实例下的 `work` 空目录后再决定是否信任。出现 Code Mode 提示时请亲自确认。
看到输入框后按两次 Ctrl+C 返回 Liftgate。测试只检查 CLI 版本和登录状态，不发送模型请求。
每个实例独立登录。第二个账号可以用 `lg provider login cc-work --driver claude-code`。
`claude` 仍指向 `anthropic` API，`lg cc` 仍用于启动下游客户端。

模型目录由 CLI 版本与 `claude auth status` 返回的订阅类型共同决定。
[2.1.354 起](https://code.claude.com/docs/en/changelog#2-1-354)列出 Opus 5.6、Sonnet 5.6 和 Haiku 5.5，
此前支持的版本列出 Opus 5.5 和 Sonnet 5.5。`opus` 跟随版本，`Opus5.6`、`claude-opus-5.6` 和
`claude-opus-5-6` 都指定同一版本。更换订阅或升级 CLI 后可用 `lg provider test claude-code` 刷新。
只有明确识别为 Max 或 Ultra 才会列出 Fable。Pro 上使用 Fable
[需要额外付费](https://support.claude.com/en/articles/15424964-claude-fable-models-on-your-plan)，
直接指定也会在启动会话前拒绝。

部分 Codex 版本默认请求缓存网页搜索，这条路由不支持。若看到缓存搜索错误，可以只给当前
Codex 命令追加 `-c 'web_search="disabled"'`，也可以在生效的 Codex 配置中设置 `web_search = "disabled"`。

**新实例默认关闭原生 Code Mode。** 在实例编辑页开启，或运行 `lg provider add claude-code --code-mode true`，
改用 `false` 可关闭。旧预览版开启时省略字段，因此已验证且缺字段的旧实例沿用原行为。显式配置值保持不变。
这个选项和 Liftgate 对客户端工具的优化互相独立。
支持的模型能在 REPL 内筛选大批结果，小任务可能更慢。旧模型使用普通模式。实例详情显示配置偏好，
以及最近一次成功会话的实际模式、模型和 CLI 版本。若首次设置或授权尚未完成，重新执行登录命令。

同一实例登录、检查状态、启动和恢复会话都使用同一个私有的 `work` 目录。请将它与项目目录分开。
每个会话有独立的交互式终端和会话 ID。指令和回调配置保存在每个进程自己的私有临时目录。
运行配置始终放在 `work` 外。每条消息的图片另用一个私有临时目录。普通模式使用
`--restricted`，图片临时目录位于已信任的 `work` 内。Code Mode 的图片目录在 `work` 外。
CLI 确认接收图片后即删除文件。网关不会为图片请求额外的目录信任。
新终端依次启动，看到输入框后即可启动下一个，已经就绪的会话可以并发运行。

Responses 和 Messages 从官方 Hook 获取文本，工作区工具通过本机回环 MCP 交由客户端授权执行。按本批调用 ID 各返回一个结果，
顺序不限。只返回部分结果时可在原会话仍等待期间补齐整批。需要串行时，Responses 设 `parallel_tool_calls: false`，
Messages 在 `tool_choice` 中设 `disable_parallel_tool_use: true`，每次响应只交付一个调用。建议在四分钟内完成，给回传留出时间。
取消或断连会丢弃当前回合。请为冷启动保留对话历史。网关重启会丢失未完成的工具调用和 REPL 内存。

如果工具由其他模型发起，请通过 Messages 或 Responses 一起发送原始用户请求、助手的工具调用和每个调用的结果，
省略 `previous_response_id`。Liftgate 会新建 Claude Code 会话，把已完成的调用作为历史传入，避免重复执行。
后续的新工具调用仍交给客户端处理。最近一批最多支持 128 个不同的调用。结果缺失、重复、配对不明或引用了
已失效的 Liftgate MCP 调用时，请求仍会报错。

**会话恢复** 记录等待中的工具续接（P0）、在线前缀命中或官方检查点恢复（P1）、
新会话历史导入（P2）和安全回退（P3）。会话按客户端规范化消息、实际回复和工具调用结果匹配。
传输用的短提示、缩减附件后的副本及内部读取事件均不改变匹配依据。复用时只交付新增内容。

冷启动优先以最后一条已完成且后面有用户消息的文字回复为界。旧消息与图片合成一块历史，
加上真实的最后一条回复，组成两条记录的私有 JSONL 文件。官方 CLI 使用
[`--resume <file> --fork-session`](https://code.claude.com/docs/en/cli-reference)
打开副本。Liftgate 核对新会话编号、项目路径与 fork 回调后才提交增量，不改写 CLI 内部会话文件。
工具调用、未配对的结果和没有正文的推理都不能充当完成边界。

终端硬上限为 1 MiB，直贴阈值默认 128 KiB，可在回收策略中调为 16 至 1024 KiB。
没有可用边界时，较短的外部工具历史直接以结构化数据提交。没有边界或新增内容仍超出阈值时，
大输入使用单次会话独占的只读 MCP 工具分段传递。每段均需确认，最后一段确认前锁定业务工具。
上下文不足、归属不符或缺失确认时停止。导入保留工具定义、参数、结果和错误状态，
排除认证信息和不透明的上游推理数据。

回执包括匿名会话、匹配前缀、新增消息、粘贴字节与耗时、尾部可见性、回车、精确确认和 Reader 次数。
确认缺失不会重复按回车。仅为当前已核验会话开启公开摘要，正文由 MessageDisplay 流式交付。
Stop 回调或匹配的完整回复可补齐缺失的正文后缀。签名、密文和空块不会生成摘要。
公开摘要可能整段到达。恢复记录仅保留来源与首段延时，不保存摘要或正文。

单次最多发送 16 张图片，编码后合计 24 MiB。如果超限，只在发给 Claude Code 的副本中从最早的附件
开始替换为占位文字。保留当前用户输入，无法无损放入时明确报错。原始请求可继续用于其他路由。

原始 JSON 和附件仅在加载期间存放于受保护的临时目录中，确认后立即删除。页面仅列出脱敏元数据和
关联的 Usage 编号。可在页面更改容量、定时回收和保留策略。加载、推理、等待工具中的会话受保护，
手动回收也不会删除。已完成会话默认空闲 30 分钟后回收，失败文件默认保留 5 分钟，回收记录保留 7 天。

每轮请求和工具回传前，Liftgate 都通过官方 CLI 核对登录状态。已保存的响应和条目引用绑定到实例、账号和登录代次。
通过 Liftgate 重新登录或切换账号后，请新建对话。CLI 无法提供稳定身份时，只能使用不带工具的独立请求。

即使提供完整历史，已失效的 `previous_response_id` 也会报错。要用自己的记录新开会话，请移除旧 ID 和条目引用，直接发送完整消息。
恢复启动中断后，只要原生历史仍与上次完成位置一致，就能再次恢复。对于从已保存响应继续的请求，
如果工具可能已执行，重复原请求会返回 400。请先检查工具实际结果，再发送不同的追问。
`liftgate-claude-resume.json` 按普通首轮、导入或多轮会话、工具防重放标记分开计数，每类最多 64 条，每条至多保留 24 小时。单轮请求突增不会挤掉已恢复的会话。
原生导入时，CLI 可能给旧消息和新输入分配相同的提示 ID。网关用本次导出的回答 ID 排除旧回答，等新回答写完再保存恢复点。仅有公开思考摘要时不会保存恢复点。
记录过期或丢失后，请勿依赖网关判断操作是否已执行。退出终端或换号不会删除对话正文。
网关的 `continuations.json` 按容量保留响应历史。请单独管理[官方 CLI 的本地记录期限](https://code.claude.com/docs/en/data-usage)。
官方 CLI 在实例的 `CLAUDE_CONFIG_DIR`（`config`）下管理登录和会话记录。Liftgate 只读取匹配当前会话与提示的用量和公开输出。
已完成的会话在原终端退出后可以通过 `--resume` 恢复。尚未返回的工具调用必须在原终端完成。
状态行上报后才显示订阅额度，缺失或过期表示未知。账号由官方 CLI 管理，该 Provider 不接受 API Key。

### CodeBuddy（WorkBuddy 套餐）

`codebuddy` 实例通过官方 [CodeBuddy Code](https://www.codebuddy.ai/docs/cli/overview) CLI 的 ACP 模式
（`codebuddy --acp --strict-mcp-config`）使用 WorkBuddy 或 CodeBuddy 套餐。先在网关主机安装 `codebuddy`，然后：

```bash
lg provider login codebuddy --cli   # CodeBuddy 自己的登录，通过 ACP 完成
lg cx -P codebuddy                  # 用 CLI 当前选中的模型跑 Codex
```

- **登录。** CodeBuddy Code 没有登录命令：Liftgate 通过 ACP（`authenticate`）为它登录，并把它返回的登录页显示在监控面板里，
  或由 `lg provider login codebuddy --cli` 打开（`--codebuddy-site intl` 为国际站，`iOA` 为腾讯 iOA，默认国内站）。
  选择国际站会先打开等待页。请保持控制台的登录弹窗开启，直到 CLI 返回授权链接。若等待页被拦截或关闭，可以在登录弹窗中打开或复制链接。
  登录保存在实例自己的 `CODEBUDDY_CONFIG_DIR` 和 `HOME` 中（新实例不会共用内置实例的账号），随后 CLI 能打开会话即确认登录成功。
  也可以用 `lg provider login codebuddy` 保存 `CODEBUDDY_API_KEY`。
- **模型。** CLI 打开会话时列出的模型（网关启动、测试和登录之后）就是实例的模型目录，带有它给出的上下文窗口、
  多模态与思考能力。`codebuddy-default` 沿用 CLI 当前选中的模型。若客户端请求的别名不在列表中，任务完成后可查看会话实际使用的模型。
- **工具。** 网关在 `session/new` 中注册本地回环 MCP 服务 `lg`。客户端提供工具时，默认以
  `--tools 'WaitForMcpServers,NoDefer(mcp__lg__*)'` [预加载工具](https://www.codebuddy.ai/docs/cli/mcp)，
  收到 `tools/list` 后再发送首条提示。网关只对本会话的 `mcp__lg__*` 请求逐次放行，CodeBuddy 自带的工作区工具保持关闭。
  没有客户端工具时默认使用 `--tools ""`。网关不会执行回复里的调用文本。若模型只输出了调用标记且未调用工具，网关可在同一会话请求一次原生调用。
- **限额与额度。** 拒绝会被分类：`6004` 是限流（`rate_limited`，到 `resetAt` 为止），额度显示已用完时为
  `quota_exhausted`；`quotaExceed` 在周期结束前都是 `quota_exhausted`；`11140`（账号受限）和 `-32000` 为
  `auth_failed`。CodeBuddy Code 读不到剩余余额，所以**套餐额度**显示最近一次拒绝报告的额度，并注明余额不可用。
- **Credits。** 每个请求消耗的 credits（`usage_update`）与 tokens 一起记录，显示在**用量**页，不计入费用。

**就绪状态。** 每个 Provider 处于 `ready`（就绪）、`missing_credentials`（缺少密钥）或
`disabled`（已停用）。`lg provider`、`lg top` 与面板都会显示；`lg top` 的 `p` 键和面板的
「设为默认」只会选择就绪的 Provider，默认 Provider 不可用时面板会醒目提示。

### Pi（`pi --mode rpc`）

`pi` 实例通过 [Pi](https://pi.dev) 自己的 RPC 模式，提供 Pi 已登录账号下的模型。先在网关主机安装 `pi`（1.9 或更高），然后：

```bash
lg provider login pi --pi-provider anthropic   # Pi 自己的登录（`pi auth login anthropic`）
lg provider login pi-2 --driver pi_rpc --pi-provider deepseek --pi-api-key
lg cx -P pi                                    # 用 Pi 的模型跑 Codex
```

- **登录。** `--pi-provider` 指定 `pi auth login` 列出的某个 Provider（默认 `google-ai-ultra`）；`--pi-api-key` 在 Pi 自己的提示里保存密钥，而不是账号登录；`--no-browser` 改用 Pi 的设备码或复制授权码流程。在监控面板里从 Pi 的列表中选择即可。一个实例可以同时登录多个 Provider，面板会列出它们，**断开**会对其中一个执行 `pi auth logout`。内置 `pi` 使用你自己的 Pi（`~/.pi/agent`）；其他实例在各自的 `PI_CODING_AGENT_DIR` 中登录，并且不会继承网关环境里的各家 Provider 密钥变量。
- **模型。** 模型目录就是 Pi 为该实例已登录账号列出的模型，Pi 里 Liftgate 自己的 `agy` Provider 会被排除。多个 Provider 都提供的同名模型，按 Pi 列表中订阅的顺序，第一个用原始 ID，其余用 `<provider>/<id>`。仍是驱动默认模型的实例，会改用它已登录账号里最合适的模型。Pi 没有列出的裸 ID（某个 harness 自带的默认模型）沿用会话当前的模型；Pi 没有列出的 `<provider>/<id>` 会被拒绝（`404 model_not_found`），不会由另一个账号的模型顶替。
- **工具与提示词。** Pi 自己的工具、扩展、MCP 服务、技能、提示模板、上下文文件和项目文件全部关闭。Liftgate 写入的桥接扩展（`~/.liftgate/pi/liftgate-bridge.mjs`）把 Harness 的工具和系统提示词注册到会话里；工具调用会在 Pi 中等待，直到 Harness 执行完毕。
- **错误。** Pi 每次开始自动重试时都会在发出请求前被中止，所以 `429` 会立即返回（不会改动你的 Pi 设置）。Pi 只用文字报告失败，网关按它的措辞归类（套餐或余额用尽、限流、上下文溢出、登录、不可用），用于路由与故障转移。Pi 通过压缩上下文自行恢复的溢出不算错误。

### Oh My Pi（`omp --mode rpc`）

`omp` 实例通过 [Oh My Pi](https://github.com/can1357/oh-my-pi) 的 RPC 模式提供它已登录账号的模型。Oh My Pi 是 Pi 的分支，
不依赖 Node.js，而 Pi 1.9 需要 Node.js 22.19 或更高：网关主机上 `pi` 无法运行时，登录会说明主机上有什么，并给出两者的安装命令。
先安装 `omp`（已用 Oh My Pi 19 验证），然后：

```bash
lg provider login omp                            # `omp login google-ai-ultra`
lg provider login omp-2 --driver omp_rpc --omp-provider openai-codex
lg cx -P omp                                     # 用 Oh My Pi 的模型跑 Codex
```

- **登录。** `--omp-provider` 指定 `omp login` 列出的某个提供方（默认 `google-ai-ultra`）；只接受密钥的提供方会在
  Oh My Pi 自己的提示里要求输入，`--no-browser` 使用 Codex 的设备码登录。一个实例可以同时登录多个提供方，面板会列出它们，
  **断开**会登出其中一个提供方的全部账号。内置的 `omp` 使用你自己的 Oh My Pi（`~/.omp/agent`）；其他实例在自己的
  `PI_CODING_AGENT_DIR` 中登录，不带你的 profile、凭据代理和网关环境里的各家密钥变量。
- **模型与额度。** 模型目录是 `omp models` 为实例已登录的提供方列出的模型，命名和选择规则与 Pi 相同。**套餐额度**显示
  `omp usage` 为每个账号报告的用量，账号名已打码；用密钥登录的提供方没有用量可报。
- **工具与提示词。** Oh My Pi 自己的工具、LSP、PTY、扩展、MCP 服务、技能、规则、上下文文件、标题生成和 prewalk 全部关闭；
  它的重试与模型回退、魔法关键词、缓存预热和空闲压缩也只在本次运行中关闭（不会写你的 `config.yml`）。Harness 的工具通过
  RPC 本身注册（`set_host_tools`），工具调用会在 Oh My Pi 中等待 Harness 执行完毕；Liftgate 写入的桥接扩展
  （`~/.liftgate/omp/liftgate-bridge.mjs`）替换系统提示词。提示词只作为文本到达模型：Oh My Pi 不会把它当作斜杠命令执行；
  可能指向会话空目录之外的 `@路径`（`@/etc/hosts`、`@~/notes`、`@../x`）会在 `@` 前加一个不可见字符，网关主机上的文件不会被读进提示词
  （`@Override` 之类保持原样）。它仍会在第一条用户消息前加上日期和工作目录，它的提供方客户端在报告 `429`
  之前会自行重试约 15 秒。未登录的实例在请求时表现为连接关闭：**测试**会说明它未登录。

## 每个请求如何选择 Provider

每个请求都由一张路由图决定交给哪个实例。用哪张图按以下顺序，先命中者生效：

1. **显式指定**：启动器参数 `-P/--provider <spec>`、`/p/<spec>/…` 形式的 base URL，或
   `x-liftgate-provider` 请求头：单个实例，或一张路由图（`route:<id>`）。
2. **会话自己的**：这个会话被特调过，或被改用了另一张图（`lg session`、面板或 agent）。
3. **harness 绑定的**：这个 harness 绑定的图（`lg route bind`）。
4. **默认图**：由你配置好的所有实例横向组成，按模型交给能服务它的实例；没有实例服务的模型交给首选实例（`lg provider use <id>`）。

在一张图里，会话始终留在它开始时的实例上，期间规则变化也不受影响。Liftgate 根据调用方的会话标识
（Codex thread id、Claude Code 会话元数据、OpenCode / Oh My Pi 会话头、`previous_response_id`、
不带标识的客户端的首轮对话指纹，或启动器给的启动范围）识别会话，保存在
`~/.liftgate/session-affinity.json`，7 天未使用自动过期。

面板的 **路由** 页面会实时画出这一过程：每个客户端、网关和所有实例按最近的请求连线，并标出每个请求命中的规则。任务遥测用 `route` 字段记录这条规则：`path`、`header`、`session_pin`、`overlay`、`session`、`harness` 或 `default`，并带上所用的图（`route_graph`）和轨迹（`route_trace`）。

![路由页面：客户端、网关与实例按最近的请求连线（演示数据）。](assets/routing/overview.webp)

`<spec>` 的写法是 `<provider>`、`<provider>@<mode>` 或 `@<mode>`，mode 为 `optimized` 或
`passthrough`。`@passthrough` 沿用上面的 Provider 选择规则，只改变优化模式。

Liftgate 从不自行在实例或模型之间切换：所选实例返回的 `429` 或配额错误，会以 `429`
原样返回给客户端，并保留它请求的模型。唯一的例外是你在路由图里配置的兜底。

### 路由图

路由图把实例组织起来。**并列组**让实例横向并列：合起来提供它们服务的所有模型；同一个模型有多个实例能服务时按权重分配（也可以按顺序、按负载或按剩余额度），每个会话固定在分到的实例上。**兜底链**让各层纵向排列：一次尝试在首字节之前失败、而错误类别命中下一层的条件（例如 `quota_exhausted`）时，请求转到下一层。并列组和兜底链可以互相嵌套；一张图还可以把另一张图当作成员或一层（`{"kind": "route", "route": "backup"}`），同一套兜底可以给多张图共用。

Harness 的模型菜单会标出每个模型所在的实例（`Claude Opus 5.5 · Kiro Gateway`）。多个实例并列分担的模型按实例分别列为 `model@instance`，可以直接选在哪个实例上跑；选了就固定在这个实例上，不再走兜底。其余模型保留原来的 ID，直接请求原 ID 仍按权重分配。图的**模型菜单**设置（`catalog.listing`）可以改成每个模型只列一次（`merged`）或两种都列（`all`）。

**组合模型**把多个实例的模型合成一个名字：比如 `claude-opus-5-5` 由 `anthropic` 和 `kiro` 按 1 : 3 分担，或者给各实例叫法不同的模型起一个统一的名字。只有成员接这个名字的请求，`<组合名>@<实例>` 指定单个成员。在面板里路由图的**组合模型**处添加，或用 `set_model_group` 编辑。

**成员可以固定使用自己的模型。** 并列组里可以放不同提供商的实例。在**请求时使用的模型**里选**固定模型**后，请求到这里都用这个模型，不管客户端要的是哪个。同一个实例可以换个模型再加一次，放在同一组或后面的兜底层都行：

```bash
lg route add coding --member agy --member anthropic:claude-sonnet-5-6 \
  --fallback agy:claude-opus-5-5-high --fallback-on quota_exhausted,rate_limited \
  --select priority --commit
```

被限流、超时或上游过载时，只冷却出错的模型，同一实例的另一处仍可接手。额度用完时，共用这份额度的模型都会冷却。

**多个账号可以轮换使用。** 先把每个账号添加为一个实例。复制出来的实例是同一个账号，额度也是同一份。然后新建空图并选择**多账号轮换**，或者运行：

```bash
lg route add turns --member agy --member agy-2 --member agy-3 \
  --select priority --max-online 3 --commit
lg cx -P route:turns
```

请求先用第一个账号，额度用完再用下一个。换账号的会话会带上历史，但用不上原来的上游缓存，之后就留在新账号上。`--max-online` 限制同时运行 CLI 的账号数：用到才启动，额度用完且正在进行的回答结束后就下线。达到上限时，先让空闲的账号下线。全部在忙时，新会话加入已经在线的账号，而自己的账号不在线的老会话最多等待 `queue_timeout_secs`。直接指定账号的请求（`/p/agy-2`）不受限制。有的服务商可能把为绕开额度而频繁换账号视为滥用，请先确认使用条款。默认图不会自动换账号。

```bash
lg route add coding --member agy=70 --member codex-app-server=30 --fallback anthropic --commit
lg route bind codex coding --commit      # Codex 的会话用这张图，其它照旧用默认图
lg cx -P route:coding                    # 或 /p/route:coding/v1，或 x-liftgate-provider: route:coding
lg route show coding                     # 以树形显示这张图、它的模型和绑定
lg route edit coding                     # 在 $EDITOR 里编辑 JSON，改动进入草稿
lg route diff && lg route commit -m "原因"
lg route compare coding 3                # 这张图从修订 3 以来改了什么
lg route fragment save claude-backup --from coding --node backup
lg route fragment paste claude-backup writing --axis vertical   # 作为兜底层
lg session rebind self anthropic --commit  # 在启动器打开的 harness 里：改绑当前会话
lg trace --follow                        # 每个请求为什么去了那个实例
```

改动先进入草稿（变更集），提交后才生效；`--commit` 一步完成。提交后进行中的会话在下一个用户轮次切换（`--now`：下一个请求）。条件按错误类别选择：`quota_exhausted`、`rate_limited`、`auth_failed`、`model_unavailable`、`context_overflow`、`upstream_unavailable`、`timeout`、`connection`、`protocol`、`invalid_request`、`slow_start` 或 `any`；失败的实例会按类别自动冷却（额度到重置为止、限流按 `Retry-After` 等），可用 `lg cooldown clear <instance>` 提前结束。首字节之后不会切换。默认图只收你添加的实例、存了密钥的实例，以及通过测试（`lg provider test`）的内置实例；只是在环境变量里找到密钥的内置实例，测试通过前不会加入。路由图、绑定、修订和保存的片段都在 `~/.liftgate/routing/`。

agent 也能修改路由。想逐个确认它们的改动，就在路由总览的 **路由设置** 里打开 **agent 的提交需要我确认**（或 `lg route settings --agent-commits review`）：agent 的提交会停在未提交的变更里，由你提交或丢弃。只有你能关掉这个开关。

面板的 **路由** 页面可以编辑同样的图（分层、成员、条件、复制粘贴、拖动、图中引用图、保存的片段），查看每个模型由哪些实例服务，管理 harness 绑定和会话，查看轨迹；别人提交时会通知你。agent 读 `GET /api/guide` 后，可以通过 REST 接口或 MCP（`lg cx`、`lg cc`、`lg oc`、`lg omp`、`lg pi`、`lg dsh` 加 `--mcp`）调整自己会话的路由；见 [api.md](api.md)。

### 启动器

所有启动器都支持同样的两个参数，只作用于这一次会话：

```bash
lg cx  -P openai                 # Codex CLI
lg cxa -P anthropic              # Codex App
lg cc  -P anthropic@passthrough  # Claude Code
lg cd  -P openai                 # Claude Desktop
lg oc  --provider gemini         # OpenCode
lg omp -P my-vllm --opt passthrough
lg pi  -P codex-app-server       # Pi
lg dsh -P grok-acp               # DeepSeek Harness
lg cx  -P grok-bot               # Codex CLI 走 Grok Bot（Cursor RPC）
lg cc  -P gemini-app             # Claude Code 走 Gemini App 网页聊天
```

`-P` 特意使用大写：小写 `-p` 永远属于 Harness 自己（Codex 的 `--profile`、Claude Code、
Oh My Pi 与 Pi 的 `--print`、OpenCode 的 `--prompt`、DeepSeek Harness Profile 参数如
`lg dsh headless -p`）。启动器会拉取该 Provider 的模型目录供 Harness
的模型选择器使用，并把子进程指向 `/p/<spec>`，全局配置保持不变。

### SDK 与其它 Harness

```bash
export OPENAI_BASE_URL=http://127.0.0.1:8787/p/openai/v1      # OpenAI SDK、Codex 类客户端
export ANTHROPIC_BASE_URL=http://127.0.0.1:8787/p/anthropic   # Anthropic SDK、Claude 类客户端
```

入口协议与上游协议相互独立：Claude Code 会话可以跑在 OpenAI 上，Codex 会话也可以跑在 Anthropic
或 Gemini 上。两者一致时（OpenAI Responses → `openai`、Anthropic Messages → `anthropic`），
Liftgate 走同构快路径。

## 管理 Provider

```bash
lg provider list|ls                               # 列表（无子命令时的默认行为）
lg provider show|info <id>                        # 详情与接入示例
lg provider add|set <id> [选项]                    # 注册或修改
lg provider fork <id> [<new-id>] [--name N] [--use] # 同一个账号，换一个 ID
lg provider login|key <id> [--env VAR] [--no-test]
lg provider logout <id>                           # 删除保存的密钥
lg provider use|select <id>                       # 设为新会话的默认 Provider
lg provider enable|disable <id>
lg provider test [<id> | --all]
lg provider models [<id>]
lg provider opt [optimized|passthrough] [--prompt-distillation BOOL ...]
lg provider remove|rm <id> [--purge]              # 自定义：删除（--purge 连同它自己的登录目录）；内置：恢复默认
```

所有子命令都支持 `--json`。

**自定义端点。** 任何兼容 OpenAI Responses、Anthropic Messages 或 Gemini 的服务都可以接入：

```bash
lg provider add my-vllm --driver openai --endpoint http://127.0.0.1:8000/v1 \
  -m qwen3-coder --clear-auth
lg provider add corp --driver anthropic --endpoint https://llm.corp.example \
  -m claude-sonnet-5-5 --api-key-env CORP_LLM_KEY --proxy http://127.0.0.1:7890
```

`codex-app-server` 实例也可以设置端点。Codex 会用你为它提供的 Key 把该实例的对话发到这个兼容 OpenAI 的服务。ChatGPT 登录只用于 OpenAI，不会发到那里。如果该服务不需要 Key，填写任意内容即可。更换端点后，需要重新提供 Key 或环境变量。其他 CLI Provider 使用 CLI 自己的地址，设置端点会报错：

```bash
lg provider add corp-codex --driver codex-app-server \
  --endpoint https://llm.corp.example/v1 --api-key-stdin
```

模型：HTTP Provider 会列出端点实际提供的模型（启动时、修改后及每次 `test` 时自动发现），Harness 的模型选择器因此保持准确。

托管网页搜索和抓取只由所选 Provider 执行；自定义端点需显式启用原生能力。Provider 无法表达的访问限制会报错，网关不会自行联网兜底。

`add` 的常用选项：`--fast-model` / `--title-model`（标题、分类器等辅助请求使用）、`--bin`
（本地 CLI Provider 的可执行文件）、`--proxy <url|端口|direct|inherit>`、
`--opt <optimized|passthrough|inherit>`（该 Provider 的默认优化模式）、`--use`（同时设为默认）。
对自定义端点 Liftgate 采取保守策略：只有官方域名才默认启用托管 Web 搜索与 OpenAI freeform 自定义工具。

**凭据。** 密钥来自请求时读取的环境变量（`--api-key-env VAR` 或 `login --env VAR`），或仅属主
可读写（`0600`）的 `~/.liftgate/credentials.json`（`login`，或 `add --api-key-stdin`）。新实例
不会继承其他实例的密钥、登录或环境变量：不带密钥参数添加的 API 实例会等待它自己的密钥（`lg provider login <id>`），
只有 `fork` 会共用登录。密钥从不出现在命令行参数里：`login` 在终端中以隐藏输入提示，在管道中则读取标准输入：

```bash
printf %s "$OPENAI_API_KEY" | lg provider login openai
```

**配置保存在哪里。** Provider 配置、默认 Provider 与优化策略保存在 `~/.liftgate/providers.json`
（未知字段会保留；无法解析的文件只会报错，绝不会被默认值覆盖）。本地网关运行时，所有修改即时热加载。
连接远程网关（`lg remote …`）时，CLI 通过网关 API 读取；`use` 与 `opt` 直接作用于远程网关，
Provider 配置与密钥则需要在网关所在主机上修改。

**套餐额度。** 可用 `lg quota` 或 `lg quota --remote sg --refresh` 查询。小内存机器优先使用当前会话明确支持的 ACP `/usage` 命令，详见[资源设置](resources.zh-CN.md)。对订阅制 Provider（`agy`、`codex-app-server`、`grok-acp`、`grok-bot`），仪表盘「用量与费用」页的
「套餐额度」标签页会显示每个窗口（5 小时、每周、计费周期）还剩多少额度、何时重置，以及积分余额。网关通过各 CLI
自己的官方接口和登录状态读取：`agy usage --json`（不发起模型调用；未登录时直接报错，不会打开登录页；
独立实例在自己的 HOME 里读取）、`codex app-server` 的 `account/rateLimits/read`、`grok usage --json`（Grok Build 2，
使用实例自己的 `GROK_HOME`）、`omp usage --json --redact`（Oh My Pi 登录的每个账号一组），以及 Grok Bot 的 `DashboardService/GetSandUsageStatus`。CodeBuddy 没有这样的接口，显示的是最近一次被拒请求报告的额度。按需查询的结果缓存一分钟。API Key 登录没有套餐额度，不会显示。也可以直接调用
`GET /api/telemetry/quota`（见 [API 参考](api.md)）。

每个额度条下方还会显示剩余额度折合多少美元。网关把读到的额度结果留作样本，用两次样本之间额度下降的比例，
对照同一时段这个实例按 API 价计的用量，推算一个完整窗口值多少美元（`GET /api/telemetry/quota/estimates`）。
网关优先选用全部调用都有价格的时段。可配对的费用和额度降幅累计覆盖一个窗口的 3% 后，就会显示估算金额。
例如，完整计价的时段花了 8 美元，额度下降 20%，就按每个窗口约 40 美元估算。其他时段有未定价调用也能看到这个结果。
每个额度条默认使用近 7 天的样本。样本不足时，如果回看近 14 天能算出金额或避免使用部分计价的时段，网关会自动扩大取样范围。
如果完整样本不足，网关会纳入只有部分调用有价格的时段，按已知费用给出参考值，并提示金额可能偏低。
完全没有对应费用的额度下降不会计入样本。在其他地方使用同一账号仍可能影响准确度。
在「用量」页补全模型价格后，网关会自动重算已记录的用量和额度估值。

### 后台读取与「后台调度」

即使关闭所有页面，网关也会自行预热符合条件的额度：启动时（或新增实例后）读取一次，之后每 300 秒加 0–30 秒随机延迟读取一次，失败也按同一周期重试。只有使用 CLI 自带命令、默认参数和默认状态目录的实例会被预热，其余实例按需查询。可见的额度面板每 30 秒以及切回标签页时读取共享缓存，不会启动 CLI；手动刷新仍会立即查询，按需查询的实例还会在请求完成或额度窗口重置后重新读取。启动网关前设置 `LIFTGATE_QUOTA_WARMUP=0` 可关闭后台读取。

打开「后台调度」可查看每个任务的下次执行时间、最近结果和最近 128 条事件。额度预热、空闲会话清理和自动升级共用一个时间轮。

- **任务。** 任务表每行一个任务：执行周期、下次运行（本地时间和倒计时）、上次结果（失败时完整显示原因）和那次运行的耗时。「立即运行」马上排队执行一次，不改变下次计划时间；已暂停的任务不能立即运行。点开任务可查看计划和最近结果，并修改周期、随机延迟或启停，可只改此任务，也可改整组（单独设置按任务 ID 保留，重启后仍生效）。暂停会阻止之后的执行，已开始的任务会继续完成。右上角的「调度器设置」可设置时间轮每格时长、首层槽数和最多同时执行的任务数。设置保存在 `scheduler.json`，额度结果和事件只在内存中。
- **自动升级。** 默认继承升级设置的周期（通常 30 分钟），再加最多 30 秒随机延迟。可单独设置 300–86400 秒的周期、随机延迟和启停；恢复继承后重新跟随升级设置，时间轮不会启用已关闭的升级目标。首次空闲检查等 45 秒，忙碌重试等 60 秒，二者也加随机延迟。活跃请求、会话、客户端和静默冷却都会推迟升级。倒计时区分首次检查、常规检查和忙碌重试；事件记录暂缓原因和各目标结果。调度次数、忙碌暂缓次数和实际升级的目标数自网关启动起分别统计，因为一次检查可能升级多个目标，也可能一个都没有。
- **时间线。** 显示过去 20 小时和接下来 4 小时（也可切到最近 1 小时），每个任务一行：每次执行完的运行按结果着色标出，另有正在执行的运行和接下来计划中的运行（计划时间是估算，每次还会加上随机延迟）。这段时间内失败的运行列在下方，附带原因。「最近活动」默认只列执行结果，「失败」只看失败，「全部」还包括时间轮自身的移动。点击时间线的一行、一条失败或一条活动，会在任务表中展开对应任务。

## 优化模式

Liftgate 在转发前会改写 Harness 的流量。优化策略包含五个开关：

| 开关 | optimized 下 | 作用 |
| --- | --- | --- |
| 提示词蒸馏 | 开 | 把 15–45 KB 的 Harness 内置提示词替换为紧凑契约，保留项目规则、环境与运行时信号 |
| 工具虚拟化 | 开 | 工具目录超出 Provider 预算时折叠为命名空间入口，并由网关本地（0-RTT）完成搜索 |
| Code Mode 增强 | 开 | 修复 Code Mode 脚本（模板字符串、V4A 补丁）并引导批量编排 |
| 清理计费噪声 | 开 | 去掉计费头与终端控制字符 |
| 大输出落盘 | 按 Provider | 超长工具输出写入 `~/.liftgate/spills/`，上下文保留首尾；仅对有单轮上限的 Provider（`agy`）自动启用 |

使用 agy ACP 时，自定义模式下关闭工具虚拟化仍会保留直接调用的工具名。
Liftgate 会提供只读的 `search_client_tools`，例如用 `{"names":["edit"]}` 查询当前可用工具的
参数定义，无需读取宿主机文件。通用分发器仍保持关闭。
网关会在转发前拦截明确违反数组元素类型、枚举值、字符串长度等约束的调用，并指出字段路径。
其他约束仍由客户端校验。完全透传模式不会添加这项查询能力或额外校验。

`passthrough` 关闭所有改写，原样转发 Harness 上下文但照常记录遥测，方便对比 Harness 原始行为与
优化后的效果。其它组合显示为 `custom`。

全局策略可通过 `lg provider opt …`、监控面板或 `lg top` 的 `O` 键设置；每个 Provider 可以有自己的
默认值（`add --opt`）；单个会话还可以覆盖两者（`--opt`、`/p/<id>@<mode>` 或
`x-liftgate-optimization` 请求头）。修改从不影响已在运行的会话。

## 两类 Provider 的内部差异

| | 有状态会话（`agy`、`codex-app-server`、`grok-acp`、`claude-code`、`codebuddy`、`pi`、`grok-bot`、`gemini-app`） | HTTP API（`openai`、`anthropic`、`gemini`、自定义） |
| --- | --- | --- |
| 进程 / 传输 | 本地 CLI：受监管子进程（隔离空目录），agy、Codex 和 Grok 每个登录一个，其他 CLI 每个会话一个；`grok-bot`：`api2.cursor.sh` 上的 Connect RPC 长连接，每个会话一个隐藏 Bot；`gemini-app`：HTTPS 请求，每个会话一个 Google 对话 | 无子进程；HTTP 走纯 Rust HTTP/1.1，HTTPS 由 `curl` 从标准输入读取配置（含密钥） |
| 复用 | 热会话池，只发送新一轮或工具结果 | 每次发送完整对话 |
| `previous_response_id`、`item_reference` | 对话和输出项保存在内存和 `~/.liftgate/continuations.json` 中（[详情](api.md#openai-responses)） | 同上 |
| 工具 | `agy` 使用[按端点注册的 MCP 名称](harness-tools.zh-CN.md)，Grok 使用 `lg__*`，Claude Code 和 CodeBuddy 使用 `mcp__lg__*`；`codex`：动态工具；`pi`：桥接扩展注册的工具，无前缀；`omp`：它的 RPC 注册的 host 工具，无前缀；`grok-bot`：反向桌面 MCP 服务（`lg`）；`gemini-app`：对话里的 XML 块 | 原生 API 工具，无前缀 |
| 网关本地工具 | 工具目录搜索与 Spill 读取 无需模型往返 | 同上，以 0-RTT 续接步骤在同一条客户端流中自动完成 |
| 缓存 | 会话 KV | 隐式前缀缓存；Anthropic `cache_control` 断点自动对齐 |
| 推理回放 | 会话内 | 工具续接时回放 Gemini thought signature 与 Anthropic 签名思考块 |

每个请求都会记录三段式摘要——Harness 原始输入、网关优化、最终上游载荷——在面板的完整上下文中展示；
用量与费用也会按 Provider 拆分统计。

## 常见问题

| 现象 | 处理 |
| --- | --- |
| `401` / `missing_api_key` | 运行 `lg provider login <id>`，或在 `lg start` 前导出 `lg provider show <id>` 中显示的环境变量 |
| `provider_disabled` | `lg provider enable <id>` |
| `lg cc -p …` 被当成 Provider | 已不会：`-p` 原样传给 Harness；Provider 请用 `-P` |
| 新会话仍在用旧 Provider | 运行中的会话会保持粘性，这是预期行为；开启新会话即可 |
| `providers.json is not valid provider state` | 修正 JSON，或把文件移走以恢复默认 |
| 本地 CLI Provider 启动失败 | `lg provider test <id>` 会检查可执行文件；用 `lg provider add <id> --bin <路径>` 指定 |
