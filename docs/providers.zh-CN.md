# Provider（上游）

Liftgate 最初是把 Google Antigravity 接到标准 API 之后。从 0.3.0 起，同一个网关可以把任意
Harness 路由到**任意 Provider**：Antigravity、OpenAI / Anthropic / Gemini 官方平台 API、本地
CLI Agent（`codex app-server`、`grok`）、Grok Bot（`grok-bot`，通过 Cursor 的
`GrokBotService` Connect RPC），以及任何兼容 OpenAI、Anthropic 或 Gemini 协议的端点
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

监控面板的 **Provider**（`#/providers`）页面可交互式完成全部管理。标签按登录方式分为三组：**账号登录**（Antigravity、Codex、Grok、Grok Bot）、**官方 API Key**（OpenAI、Anthropic、Gemini 的官方端点）和**自定义**（你自己指定 URL 的实例，例如兼容 OpenAI 或 Anthropic 的服务）。每个标签展开它的**实例流向**：网关、这一类和每个实例连成一张图，实例正在处理请求时连线上有流动的圆点，默认实例和共用账号的实例都有标注。选中一个实例即可登录、复制启动命令和 SDK 地址、查看配置、客户端与额度，并设为默认、测试、Fork、编辑、停用或删除。**删除**会先弹出确认，列出会删掉的内容：实例本身、保存的密钥，以及它自己的登录目录（`~/.liftgate/providers/<id>`，等它不再有任何进程在运行后才删除）。还有其他实例在用的目录、任何不是它自己的目录都会保留，你本机 CLI 自己的登录也不会被碰。编辑器负责保存密钥（只写）、从端点实时模型目录中选择模型，以及把内置 Provider 恢复默认。**路由**（`#/routing`）页面展示最近每个请求去了哪个实例、由哪条规则决定。`lg top` 顶栏显示默认 Provider 与优化模式。

## 添加第二个 Antigravity 登录

![Provider 页面的 Antigravity 实例，agy-2 正在处理请求（演示数据）。](assets/provider-instance-flow.png)

1. 打开 **Provider**，切到 **Antigravity** 标签，点列表末尾的 **添加实例**（或点 **添加 Provider** 再选 **Antigravity**）。保留建议的 ID（例如 `agy-2`）或自己填写，点 **登录并创建**。新实例有自己的登录目录 `~/.liftgate/providers/agy-2`，不会沿用其他实例的账号；默认路由保持不变。
2. 在本机同源面板上，网关会在本机打开一个终端，运行 `lg provider login agy-2 --driver agy_acp`，由它启动官方的 `agy acp --login`，在那里完成 Google 登录即可。对话框会实时显示每一步。只有登录成功、并且 `agy usage` 能为它回答时才会创建实例：关掉终端或点 **取消登录**，什么都不会创建。远程网关、无桌面环境或自定义命令、参数、代理、目录的实例，在网关主机运行页面给出的命令。Codex 和 Grok 实例同理，分别在它们自己的 `CODEX_HOME` 里执行 `codex login`、在自己的 `GROK_HOME` 里执行 `grok login`，并且要 `codex login status` 或 `grok whoami` 确认已登录才算登录成功（需要 Grok Build 2 或更新版本）。
3. 每次登录（无论来自面板还是 `lg provider login`）结束后都会自动测试，测试不通过的实例会被立即禁用（默认 Provider 不会被禁用，只报告失败）。**测试** 按钮随时做同样的检查：agy 实例要能建立会话；Codex、Grok 实例要 `codex login status`、`grok whoami` 显示已登录；API 实例的端点要能用它的密钥访问。账号由 CLI 自己管理，网关从不读取令牌。agy 实例在自己的 HOME 里建立会话，所以它在那里登录之前，测试都会失败。
4. 用 `lg cx -P agy-2` 为新客户端指定实例，或点 **设为默认**。可通过 `#/providers/agy-2` 直接打开这个实例。它正在处理请求时，连线上会有流动的圆点，实例行显示「回答中」和请求数。
5. 实例面板会显示它的套餐额度和费用：在实例自己的 HOME 里运行 `agy usage --json`，读到的是它自己账号的额度，不会是默认账号的。

**agy 实例如何彼此隔开。** agy 把 Google 登录保存在系统钥匙串里，`--gemini-dir` 挪不走它。所以实例的每个 `agy` 进程（`acp`、`acp --login`、`usage`）都以实例目录作为 `HOME`（Windows 上同时设 `USERPROFILE`）运行，agy 把这个实例的数据（`.gemini`）和登录都放在那里。macOS 上这个目录里有一个只属于它的钥匙串 `Library/Keychains/liftgate-agy.keychain-db`，是这个 HOME 唯一且默认的钥匙串。它没有密码，靠目录「仅所有者可访问」的权限保护，和 agy 自己的令牌文件一样。Linux 上实例不连接 D-Bus 会话总线，agy 会把登录存进这个 `HOME` 下的文件。Windows 上实例将该目录设为 `USERPROFILE`、清除 `HOMEDRIVE`/`HOMEPATH` 并设置 `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`，让 agy 跳过 Windows 凭据管理器，把登录存进这个目录下的文件。你自己的 `agy`、内置的 `agy` 实例和它的 Fork 继续使用你的 `HOME`、数据和登录。登录前会先确认一个全新的空 HOME 处于未登录状态，登录后再确认一次；如果某个 agy 版本对所有 HOME 只保留一份登录，登录会被拒绝，而不会覆盖你的登录。无法按 HOME 隔开登录的情况（不支持的平台，或参数里指定了 `--gemini-dir` 的配置）下，实例不能单独登录：请 Fork `agy`，添加一个共用你账号的实例。此前添加的实例用的其实是你自己的登录，需要各自重新登录一次。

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
| `grok-bot` | 云端 RPC 会话 | `aiserver.v1.GrokBotService`（`api2.cursor.sh` Connect RPC） | 本机 `Grok Bot.app` 登录（`sand-secrets.json`），或 `lg provider login grok-bot` 浏览器 PKCE 登录 |

**Grok Bot（`grok-bot`）。** Grok Bot 没有公开 REST API 或本地 CLI 服务，因此 Liftgate 通过
`https://api2.cursor.sh` 上的 `aiserver.v1.GrokBotService` Connect RPC 接入。由于标准账号上 Grok Bot
由云端自动路由模型（`GetGrokBotAgentPreference.enabled == false`），Liftgate 为其提供两个专属模型 ID：
`grok-bot-auto`（**Grok Bot Auto**，编码 Harness 模式，256K 上下文，支持 `"grok-bot"` 别名）与
`grok-bot-chat`（**Grok Bot Chat**，100% 原生纯对话模式，适用于翻译与直接 API 调用，支持 `"grok-bot-native"`
别名；也可在实例上配置 `extra.native_chat: true` / `extra.chat_only: true` 或在面板编辑框里勾选开启）。两者均可在默认池中无需 `-P grok-bot` 直接路由到 `grok-bot`，且不会与 `grok-acp` 的 `grok-4.5`/`4.6`/`4.7` 冲突。在原生纯对话模式下，Liftgate 零客户端工具注入、不注入 `<api_gateway_bridge_rules>`、不写入编码 Bot 描述/技能/插件、省略 `developer_mode` / `mcp_config_json` / `machine_id`，并关闭 `IncrementalToolParser` 以原样透传输出（包括字面 `<agy_tool_call>` 文本），同时完全保留 Grok Bot 自身云端内置工具（Web 搜索、X 搜索等），且热会话与 `grok-bot-auto` 严格隔离；若账号开启了模型选择
（`enabled == true`），`grok-bot-auto` 与 `grok-bot-chat` 保持首位，后接 `AiService/AvailableModels` 实时发现的可选模型。内置的
`grok-bot` 实例默认直接识别本机
`Grok Bot.app` 的 `sand-secrets.json`（macOS `~/Library/Application Support/Grok Bot/sand-secrets.json`、
Linux `$XDG_CONFIG_HOME/Grok Bot/sand-secrets.json`、Windows `%APPDATA%\Grok Bot\sand-secrets.json`
或环境变量 `SAND_USER_DATA_DIR`）：就绪探测只检查文件结构，保证 `lg start` 与 `lg provider list`
绝不触发系统钥匙串弹窗；仅在实际发起对话或读取额度时按需完成 `safeStorage` 解密并在内存中缓存派生密钥。
若本机未安装 `Grok Bot.app`，或希望并行接入多个相互隔离的 Cursor 账号（`grok-bot-2`、`grok-bot-3`……），
可运行 `lg provider login grok-bot` 或 `lg provider login grok-bot-2 --driver grok_bot`（或在面板点 **登录**），
通过 Cursor 官方浏览器 PKCE 登录流（`/loginDeepControl` + `/auth/poll`）将凭据包存入 `0600` 的
`~/.liftgate/credentials.json`，并由网关通过 `/oauth/token` 自动单飞续期。每个活跃 `grok-bot` 实例默认按会话 **1 对 1 创建专属隐藏 Bot**（每个编码会话拥有独立的隐藏 Temporal
`agent_id`，不在 `Grok Bot.app` 侧边栏展示、不触发桌面通知；并发会话在同一条
`WatchGrokBotTranscripts` 多路复用流上按 `agent_id` 严格隔离，`/compact` 或改写历史时自动分配新 Bot，
临时标题请求与 LRU 淘汰的自动 Bot 会通过 `DeleteGrokBotAgent` 静默清理）。如需在 `Grok Bot.app`
中直接观察对话，可在配置里设置 `extra.agent_id`（或 `extra.bot_id`）显式绑定已有 Bot：默认保持侧边栏可见（除非
`extra.hidden_from_sidebar: true`）、绝不自动删除、按 `agent_id` 串行化并发请求，且临时标题生成仍走独立临时
Bot 避免污染对话。客户端 Harness 工具与 0-RTT 虚拟化工具搜索 / Spill 读取在内存通过
`WatchGrokBotUserComputerRequests`（`desktop_mcp_op`）桥接（账号支持时通过 `SetGrokBotAgentPlugins`
挂载 `lg` 桌面 MCP 插件），同时显式关闭 `shell`、`messages_op` 与 `url_file_transfer`，确保宿主机命令始终只由本地
Harness 按其自身权限执行；当上游未开放单 Bot 桌面连接器时（如个人账号 Bot），自动回退到带前缀抑制的流式 XML
（`<agy_tool_call>`）工具调用通道，并压制消费级助手卡片与闲聊人设。

**就绪状态。** 每个 Provider 处于 `ready`（就绪）、`missing_credentials`（缺少密钥）或
`disabled`（已停用）。`lg provider`、`lg top` 与面板都会显示；`lg top` 的 `p` 键和面板的
「设为默认」只会选择就绪的 Provider，默认 Provider 不可用时面板会醒目提示。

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

![路由页面：客户端、网关与实例按最近的请求连线（演示数据）。](assets/provider-routing.png)

`<spec>` 的写法是 `<provider>`、`<provider>@<mode>` 或 `@<mode>`，mode 为 `optimized` 或
`passthrough`。`@passthrough` 沿用上面的 Provider 选择规则，只改变优化模式。

Liftgate 从不自行在实例或模型之间切换：所选实例返回的 `429` 或配额错误，会以 `429`
原样返回给客户端，并保留它请求的模型。唯一的例外是你在路由图里配置的兜底。

### 路由图

路由图把实例组织起来。**并列组**让实例横向并列：合起来提供它们服务的所有模型；同一个模型有多个实例能服务时按权重分配（也可以按顺序、按负载或按剩余额度），每个会话固定在分到的实例上。**兜底链**让各层纵向排列：一次尝试在首字节之前失败、而错误类别命中下一层的条件（例如 `quota_exhausted`）时，请求转到下一层。并列组和兜底链可以互相嵌套；一张图还可以把另一张图当作成员或一层（`{"kind": "route", "route": "backup"}`），同一套兜底可以给多张图共用。

Harness 的模型菜单会标出每个模型所在的实例（`Claude Opus 5.5 · Kiro Gateway`）。多个实例并列分担的模型按实例分别列为 `model@instance`，可以直接选在哪个实例上跑；选了就固定在这个实例上，不再走兜底。其余模型保留原来的 ID，直接请求原 ID 仍按权重分配。图的**模型菜单**设置（`catalog.listing`）可以改成每个模型只列一次（`merged`）或两种都列（`all`）。

**组合模型**把多个实例的模型合成一个名字：比如 `claude-opus-5-5` 由 `anthropic` 和 `kiro` 按 1 : 3 分担，或者给各实例叫法不同的模型起一个统一的名字。只有成员接这个名字的请求，`<组合名>@<实例>` 指定单个成员。在面板里路由图的**组合模型**处添加，或用 `set_model_group` 编辑。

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

**套餐额度。** 对订阅制 Provider（`agy`、`codex-app-server`、`grok-acp`、`grok-bot`），仪表盘「用量与费用」页的
「套餐额度」标签页会显示每个窗口（5 小时、每周、计费周期）还剩多少额度、何时重置，以及积分余额。网关通过各 CLI
自己的官方接口和登录状态读取：`agy usage --json`（不发起模型调用；未登录时直接报错，不会打开登录页；
独立实例在自己的 HOME 里读取）、`codex app-server` 的 `account/rateLimits/read`、`grok usage --json`（Grok Build 2，
使用实例自己的 `GROK_HOME`），以及对 `grok-bot` 通过 `api2.cursor.sh` 上的 `DashboardService/GetSandUsageStatus`
读取（同时支持桌面端 `sand-secrets.json` 与 `Stored` PKCE 账号）。按需查询的结果缓存一分钟。本地 CLI 的 API Key 登录没有套餐额度，不会显示。也可以直接调用
`GET /api/telemetry/quota`（见 [API 参考](api.md)）。

每个额度条下方还会显示剩余额度折合多少美元。网关把读到的额度结果留作样本，用两次样本之间额度下降的比例，
对照同一时段这个实例按 API 价计的用量，推算一个完整窗口值多少美元（`GET /api/telemetry/quota/estimates`）。
观察到一个窗口的 3% 之后才会给出数字；只有这个账号的用量都经过 Liftgate 时才准确，在别处的用量会让额度下降却不计入费用。同理，只要这段用量里有调用的模型没有价格，就不给数字，额度条下显示「计价不完整」；到「用量」页给这个模型定价后，已记录的调用会重新计价，估算随之恢复。

### 后台读取与「后台调度」

即使关闭所有页面，网关也会自行预热符合条件的额度：启动时（或新增实例后）读取一次，之后每 300 秒加 0–30 秒随机延迟读取一次，失败也按同一周期重试。只有使用 CLI 自带命令、默认参数和默认状态目录的实例会被预热，其余实例按需查询。可见的额度面板每 30 秒以及切回标签页时读取共享缓存，不会启动 CLI；手动刷新仍会立即查询，按需查询的实例还会在请求完成或额度窗口重置后重新读取。启动网关前设置 `LIFTGATE_QUOTA_WARMUP=0` 可关闭后台读取。

打开「后台调度」可查看每个任务的下次执行时间、最近结果和最近 128 条事件。额度预热、空闲会话清理和自动升级共用这一个时间轮。

- **任务。** 点开任务可查看计划和最近结果，并修改周期、随机延迟或启停，可只改此任务，也可改整组（单独设置按任务 ID 保留，重启后仍生效）。暂停会阻止之后的执行，已开始的任务会继续完成。时间轮右上角的齿轮可设置每格时长、首层槽数和最多同时执行的任务数。设置保存在 `scheduler.json`，额度结果和事件只在内存中。
- **自动升级。** 默认继承升级设置的周期（通常 30 分钟），再加最多 30 秒随机延迟。可单独设置 300–86400 秒的周期、随机延迟和启停；恢复继承后重新跟随升级设置，时间轮不会启用已关闭的升级目标。首次空闲检查等 45 秒，忙碌重试等 60 秒，二者也加随机延迟。活跃请求、会话、客户端和静默冷却都会推迟升级。倒计时区分首次检查、常规检查和忙碌重试；事件记录暂缓原因和各目标结果。调度次数、忙碌暂缓次数和实际升级的目标数自网关启动起分别统计，因为一次检查可能升级多个目标，也可能一个都没有。
- **时间轮。** 3D 视图把每一层画成一排槽位，最细的 L1 在最前面，更深的层依次靠后；槽号从 0 开始，强调色的格子是各层的当前槽。任务以柱体立在所在的槽上，每个任务一块。选中任务后会显示它入轮以来从后排逐层下移到前排经过的槽。「最近活动」默认只列执行结果，切到「全部」可看到时间轮自身的移动，点击一条即可在时间轮上回放。下移只是换到更细的槽，不会执行任务，回放也不会。

## 优化模式

Liftgate 在转发前会改写 Harness 的流量。优化策略包含五个开关：

| 开关 | optimized 下 | 作用 |
| --- | --- | --- |
| 提示词蒸馏 | 开 | 把 15–45 KB 的 Harness 内置提示词替换为紧凑契约，保留项目规则、环境与运行时信号 |
| 工具虚拟化 | 开 | 工具目录超出 Provider 预算时折叠为命名空间入口，并由网关本地（0-RTT）完成搜索 |
| Code Mode 增强 | 开 | 修复 Code Mode 脚本（模板字符串、V4A 补丁）并引导批量编排 |
| 清理计费噪声 | 开 | 去掉计费头与终端控制字符 |
| 大输出落盘 | 按 Provider | 超长工具输出写入 `~/.liftgate/spills/`，上下文保留首尾；仅对有单轮上限的 Provider（`agy`）自动启用 |

`passthrough` 关闭所有改写，原样转发 Harness 上下文但照常记录遥测，方便对比 Harness 原始行为与
优化后的效果。其它组合显示为 `custom`。

全局策略可通过 `lg provider opt …`、监控面板或 `lg top` 的 `O` 键设置；每个 Provider 可以有自己的
默认值（`add --opt`）；单个会话还可以覆盖两者（`--opt`、`/p/<id>@<mode>` 或
`x-liftgate-optimization` 请求头）。修改从不影响已在运行的会话。

## 两类 Provider 的内部差异

| | 有状态会话（`agy`、`codex-app-server`、`grok-acp`、`grok-bot`） | HTTP API（`openai`、`anthropic`、`gemini`、自定义） |
| --- | --- | --- |
| 进程 / 传输 | 本地 CLI：每个会话一个受监管子进程（隔离空目录）；`grok-bot`：按实例复用 `api2.cursor.sh` Connect RPC 长连接（隐藏 Bridge Agent） | 无子进程；HTTP 走纯 Rust HTTP/1.1，HTTPS 由 `curl` 从标准输入读取配置（含密钥） |
| 复用 | 热会话池，只发送新一轮或工具结果 | 从 `~/.liftgate/continuations.json` 恢复 `previous_response_id` 历史 |
| 工具 | `agy`/`grok`：本地回环 MCP（`mcp_lg_*`）；`codex`：动态工具；`grok-bot`：内存 `desktop_mcp_op` 反向通道（禁用 `shell`） | 原生 API 工具，无前缀 |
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
