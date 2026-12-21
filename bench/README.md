# Liftgate Bench

[中文指南](#中文指南) · [English quick start](#english-quick-start)

## English quick start

`lg-bench` compares direct tools and CodeMode in separate workspaces with the same model, harness, prompt, revision and time limit. The dashboard includes 114 coding tasks and 320 historical trials. The UI follows the browser language. Use the language button to switch without changing an evaluation.

Download the `lg-bench-<target>` archive from a [release](https://github.com/acking-you/liftgate/releases) that includes Bench, verify it against `SHA256SUMS` and put the executable on your PATH. To build from source, follow the [build instructions](#第一次使用) in a checkout with submodules. After installation, these commands work without a gateway.

```sh
lg-bench --lang en task w72
lg-bench difficulty
lg-bench --lang en tasks --tasks platinum
lg-bench compare --cohort grok-v7 --tier platinum
lg-bench plan --lang en --tasks quick --model example --client both
lg-bench serve
```

Open [Tasks](http://127.0.0.1:5176/#/tasks) to filter by category and tier. Difficulty is an editorial estimate of scope, logic, data and state, and compatibility. Each dimension has a 0–5 rating. Multiply their sum by five for the 100-point scale. The ten tiers run from Iron through Challenger. Six independent checks determine model credit. If the candidate times out during acceptance, it receives zero points and the run continues. Time, tokens, cost and task difficulty do not change that credit.

Bench verifies the requested model and any pinned `@instance` against the gateway’s routing decision. Unverified fallbacks receive no score. Use a matching gateway release for model group aliases.

Use [Runs & storage](http://127.0.0.1:5176/#/jobs) to test or switch from the default local directory to ClickHouse. Trace capture is opt-in for both. Bench checks for verified updates after 45 seconds, then every 30 minutes. Installation waits for idle time and restarts on the same port. Use `serve --no-auto-update` to opt out or `upgrade --check` for a manual check.

The [REST API](openapi.json) accepts `GET /api/v1/tasks/w72?lang=en` and `POST /api/v1/plan` with `{"tasks":"quick","models":["example"],"lang":"en"}`. Chinese prompts are the default. Matching uses the exact submitted text, so an English rerun and a Chinese historical run stay separate.

To run an evaluation, use a full Liftgate checkout on macOS or Linux with Git, tar, cp, Bun, the pinned Rust toolchain, a sandbox, `lg` and the selected clients. [Configure a dedicated local gateway](../docs/usage.md). Start `lg-bench serve --lg-port 28721` with its actual port, select a configured model, choose the prompt language and preview the plan. Starting a run consumes provider quota. Keep the service on trusted loopback. The portable HTML viewer works offline.

## 中文指南

`lg-bench` 是独立的 Rust 程序，内嵌网页，提供 CLI 和本机 REST 服务。它通过已有的 `lg` 网关和客户端，在同一模型、Harness、题目、起始源码和预算下各跑一次直连工具与 CodeMode。结果分别展示交付质量、墙钟时间、总 Token 与扣除缓存读取的 Token。

内置 114 道编程题，每题 6 项独立验收。[历史数据](data/README.md)包含 20 个批次的 320 次运行，全部来自 Codex CLI 或桌面 App Server。其中 159 对有双侧记录，149 对用量完整。其他 Harness 的适配检查不计入历史成绩。

## 第一次使用

在 Liftgate 仓库根目录构建。使用仓库指定的 Rust 工具链和 Bun，初始化嵌套子模块。

```sh
git submodule update --init --recursive
LIFTGATE_REQUIRE_EMBEDDED_WEB=1 cargo build --release --locked -p liftgate-bench
export PATH="$PWD/target/release:$PATH"
lg-bench status
lg-bench serve
```

打开 [本机页面](http://127.0.0.1:5176/)。`serve --port 0` 会选择空闲端口并在第一行 JSON 中打印 URL。只监听本机，供同一台可信机器上的用户和 Agent 使用。不要通过反向代理对外开放。未指定独立网关时，可以浏览、比较、检索、导入和预览排程。运行模型还需要指定 `--lg-port`。

- **评测总览**按模型、档位、Harness、模式与并行方式分组。默认显示每组完整计量配对最多的批次，可切换全部批次、指标，导出 CSV。
- **[模型对比](http://127.0.0.1:5176/#/models)**按共同题目与入口比较能力、完整通过率、部分得分题数、费用、秒数和用量。支持按模型、段位、分类、入口与开关侧筛选，查看分项均分、散点图和逐题得分。
- **开关比较**只使用两组共同的任务与相同题面，每组与自己的直连侧比较。允许观察时限不同的批次，并在页面标明差异。
- **评测批次**可展开六项验收、观察交付与计量差异、重跑指定题目、下载不含 trace 明细的报告。
- **运行与存储**显示进度、存储方式与 trace 策略。可取消本服务发起的运行，已保存的结果保留。顶部“导入结果”默认只在页面内存中展示，勾选持久保存后写入当前后端。
- **题目库**按 9 个功能分类、难度段位、题组、编程语言和运行状态筛选，可搜索计分点、批量选题。每题列出六项行为、分值和起始状态。
- **评测方法**收录编程对照、固定回放、浏览器与电脑操作、媒体任务的复验经验。内置自动运行器覆盖编程题。

网页复用 Liftgate 的[主题](../web/src/theme.css)和[品牌图标](../web/src/lib/brands.ts)。单独开发时在 `bench/` 下运行 `bun install --frozen-lockfile` 和 `bun run dev`。`bun run build` 生成离线单文件 `dist/index.html`，可直接打开和导入报告。离线文件不请求后端，不启动模型。调试版 Rust 构建缺少前端依赖时可仅编译 CLI 和 REST，以 `status` 的 `embedded_web` 为准。

## 安装与更新

从 [Releases](https://github.com/acking-you/liftgate/releases) 选择对应平台的 `lg-bench-<target>` 压缩包，用同版本的 `SHA256SUMS` 验证后解压。Bench 和网关分开安装，升级 Bench 只替换当前 `lg-bench`。

```sh
lg-bench upgrade --check
lg-bench upgrade
lg-bench serve --no-auto-update
curl -fsS -H 'Content-Type: application/json' -d '{"check":true}' http://127.0.0.1:5176/api/v1/upgrade
```

`serve` 默认开启自动更新，启动 45 秒后首次检查，之后每 30 分钟检查。在 [config.toml](config.example.toml) 设置 `auto_update` 和 `auto_update_interval_mins`（5 到 1440 分钟），或用 `--auto-update` / `--no-auto-update` 临时覆盖。与 `lg` 共用发布源、下载校验和原子替换流程。检查和安装前均确认状态目录没有评测。忙时推迟，手动安装遇忙返回冲突。

在“运行与存储”可查看自动更新状态、检查更新并确认安装。向运行中的服务提交 `{"check":false}` 会安装新版并在处理完请求后沿用原端口重启，包含使用 `--port 0` 分配的端口。CLI 直接升级在下次启动时生效，可用 `--version <tag>` 指定版本或 `--force` 重装。离线查看 HTML、题库查询和单次运行均不会触发自动更新。

## 语言与题目难度

网页跟随浏览器语言，顶栏可切换中英文。新建评测时单独选择题面语言，默认中文。CLI 用 `--lang en` 切换题目、评分点、模式说明及执行题面。REST 查询使用 `?lang=en`，`/plan` 和 `/runs` 在 JSON 中传 `"lang":"en"`。英文运行保留实际发送的题面，查看译文不会改变历史报告。模型对比始终按实际题面匹配。

[分级表](data/difficulty.json)记录题目预估难度。逐题评估改动范围、规则复杂度、数据与状态、兼容边界，各项从 0 到 5 级，合计乘 5，满分 100。每 10 分对应一个段位，名称参考[英雄联盟排位](https://support-leagueoflegends.riotgames.com/hc/en-us/articles/4406004330643-Ranked-Tiers-Divisions-and-Queues)。例如 W72 四项为 1、2、3、3，难度 45，铂金。题目详情另列已载入有效运行的满分次数。模型得分仍由验收结果决定，段位不随样本量或通过率变化。

```sh
lg-bench difficulty
lg-bench tasks --tasks 铂金
lg-bench plan --tasks challenger --lang en --model example
lg-bench compare --cohort grok-v7 --tier platinum
api=http://127.0.0.1:5176/api/v1
curl -fsS "$api/difficulty"
curl -fsS "$api/tasks?tasks=platinum&lang=en"
curl -fsS "$api/history/compare?cohort=grok-v7&tier=platinum"
```

`--tasks` 和排程的 `tasks` 字段接受段位 ID 或中文名，也可继续使用题号、分类和题组。`pack` 在 `task.toml` 写入难度与四项原始等级。给被测模型的输入仍只有题面。

## 比较模型与费用

在“新建评测”的模型框输入多个模型 ID，用英文逗号分隔。每个模型会收到相同的任务与入口组合。在同一组内查看直连或开启侧。不同 Harness、模式、档位、构建、时限和并行方式分开统计。若已有两个相容的批次，可从下拉菜单加入另一批次。实际题面或入口不同的样本不参与共同均分。

例如，打开[迭代 7](http://127.0.0.1:5176/#/models/grok-v7)，查看两个模型在相同三道题上的均分与费用。切到[迭代 5](http://127.0.0.1:5176/#/models/grok-v5)可以看到部分得分和构建失败的影响。题目曾被用于调优，这些对照无法推断未见任务上的总体排名。

| 工具模式 | 适用范围 | 运行方式 |
| --- | --- | --- |
| 直连 | 全部 | 关闭侧用 `--no-code-mode` 直接调用客户端工具 |
| 混合 | Codex | 开启侧用 `--code-mode`，可直接调用工具或使用 JavaScript 的 exec 和 wait |
| 严格 | Codex | 开启侧用 `--code-mode-only`，工作区调用通过 exec，宿主工具依客户端而定 |
| 原生 | 其他客户端 | 开启侧使用客户端自身的编排方式，详情见 `lg-bench harnesses` |

以上开关由运行器传给 `lg`。在 `lg-bench` 中用 `--strict` 选择严格模式。App Server 与 CLI 是入口，high 等是推理档位。点击页面中的“模式说明”即可就地查看区别。

能力分按[六项行为](data/README.md#评分与解释)给分，满分 100。候选程序在验收时超出 180 秒，该侧记 0 分，后续评测继续。开关综合分沿用旧的成对计分规则。新运行读取网关逐请求的模型价格，覆盖主请求与辅助请求。未配置价格的模型可在 Liftgate 的[定价接口](../docs/api.md)配置后再测。已保存的费用保留运行时的值。每次评测的用量和价格来源可在详情与 CSV 中核对。

## 通过 lg 运行

先按 [Liftgate 指南](../docs/usage.zh-CN.md)在独立实例中配置官方 CLI 或 API 路由。下面假设已配置的本地网关监听 `127.0.0.1:28721`，本机 PATH 中有 `lg` 和所选客户端。使用不与其他会话共享的实例，避免流量混入计量。当前运行器只连接本机端口，需能直接读取该网关的遥测接口。不要将受保护的远端服务直接暴露给 Bench。

```sh
lg-bench harnesses
lg-bench models --lg-port 28721
lg-bench tasks --tasks quick
lg-bench task w72
lg-bench plan --tasks quick --harness codex,pi \
  --model gemini-helium@agy --client both --effort high --limit 540 --seed 141
```

`models` 读取网关缓存的模型目录，`default_model` 对应当前提供方的默认模型。网页允许手动填入模型 ID，未连接网关时也可预览排程。请替换成目标网关支持的模型 ID。`--model`、`--harness` 和具体题号均可用英文逗号分隔。按种子打乱任务、按语言和入口平衡先后，同一配对相邻执行。上面的计划是 3 道题 × 1 个模型 × 3 个入口 × 2 种模式，共 18 次。每批最多 32 个模型、5,000 对。`--limit` 是单侧客户端时限，单位为秒。

以下任选一种入口。`run` 和网页确认启动会消耗供应商额度。两者都使用同一套 Rust 调度、验收与持久化逻辑。

```sh
lg-bench serve --lg-port 28721

lg-bench run --tasks w72 --harness codex --model gemini-helium@agy \
  --client cli --effort high --limit 540 --seed 141 --lg-port 28721
```

| Harness ID | 实际入口 | 开启侧 |
| --- | --- | --- |
| `codex` | `lg cx` / `lg cxa` | 默认混合。用 `--strict` 选择严格模式 |
| `claude` | `lg cc` | Claude Code 的实验性 Code Mode，取决于客户端及模型支持 |
| `opencode` | `lg oc` | OpenCode 的 execute。1.x 只覆盖 MCP，空工具集可能没有差异 |
| `pi` | `lg pi` | QuickJS codemode |
| `omp` | `lg omp` | eval |
| `dsh` | `lg dsh` | headless 模式的 run_code |

- 直连侧统一使用 `--no-code-mode`。客户端使用新会话、用户目录和独立工作区，保留正常审批策略。两侧统一设置 `LIFTGATE_IMAGES=off`，排除与编程无关的图片服务。客户端需在非交互模式下具备必要的工作区权限。
- Codex 的 `--client` 可取 `cli`、`app`、`both` 或 `split`。后两项分别表示每题跑两个入口和按语言在两个入口间分题。App 使用桌面版内置 CLI 的 App Server 标准输入输出，不操作 GUI。非默认安装位置用 `BENCH_APP_CLI` 指定。`--effort` 默认 high，仅作用于 Codex。
- 每侧执行前后读取 `/api/telemetry/snapshot` 核对网关、主请求、模式和计量差值。用量包含辅助请求。若逐请求的四类 Token 合计无法与网关账本核对，保留交付成绩，省略用量和费用。账本回退、存在并行请求或近期请求记录被覆盖时，拒绝按错误的快照计量。缺失用量的配对不计算综合分。
- 注册了编排工具而模型没有选用，仍计入有效对照。评测会核对模型、路由图映射和指定的 `@实例`。使用模型组或别名时建议同步升级网关。没有主请求、回退到意外的默认模型、模型或提供方不一致、实测编排方式不符时保留诊断，跳过该配置的剩余任务，其他配置继续。接入适配器不代表客户端的当前版本一定能启用对应模式。

## 结果与 Agent 接口

```sh
lg-bench runs --limit 10
lg-bench show "$ID"
lg-bench scores "$ID"
lg-bench report "$ID" > report.json
lg-bench import report.json
lg-bench history --scores
lg-bench modes
lg-bench rubric
lg-bench categories
lg-bench tasks --tasks 多模态与附件
lg-bench compare --cohort grok-v7 --side on
lg-bench compare --cohort grok-v5 --models grok-4.6,grok-4.7 --client app
lg-bench compare --cohort sonnet-main --with carbon
lg-bench compare --run-id "$ID" --harness codex --effort high
lg-bench api
```

CLI 的结果写入 stdout，诊断写入 stderr。默认每个结果一行 JSON，`--pretty` 缩进输出。`prepare` 只打印题面。`run` 启动后在 stderr 显示运行 ID，结束时返回摘要。退出码 0 表示操作完成，1 表示独立验收未全部通过或运行仅部分有效，2 表示调用、配置、环境或执行错误。已完成的实验仍可能含有未交付的模型答案。导入支持 `-` 读取 stdin，校验格式后分配新 ID、重新计分，保留原有结果。

[OpenAPI 3.1](openapi.json) 也可从 `GET /openapi.json` 或 `GET /api/v1` 获取。所有 POST 使用 `application/json`。服务只接受同源浏览器和本机非浏览器客户端的请求。执行端口和仓库由服务启动者指定。

```sh
api=http://127.0.0.1:5176/api/v1
curl -fsS "$api/status"
curl -fsS "$api/harnesses"
curl -fsS "$api/modes"
curl -fsS "$api/rubric"
curl -fsS "$api/categories"
curl -fsS "$api/history/compare?cohort=grok-v7&side=on"
curl -fsSG "$api/tasks" --data-urlencode 'tasks=多模态与附件'
curl -fsS "$api/tasks?tasks=quick"
body='{"models":["gemini-helium@agy"],"harnesses":["codex"],"tasks":"w72","client":"cli","effort":"high","limit":540,"seed":141}'
curl -fsS --json "$body" "$api/plan"
```

用已指定网关的服务和已确认的模型执行以下步骤。提交成功返回 HTTP 202 和摘要，取其中的 `id`。运行中可以重复读取详情。需要停止时调用取消接口。

```sh
curl -fsS "$api/models"
ID=$(curl -fsS --json "$body" "$api/runs" | jq -er .id)
curl -fsS "$api/runs/$ID"
curl -fsS "$api/runs/$ID/scores"
curl -fsS "$api/runs/$ID/compare?side=off"
curl -fsS "$api/runs/$ID/report"
# curl -fsS --json '{}' "$api/runs/$ID/cancel"
# lg-bench cancel "$ID" --port 5176
```

`GET /runs?limit=30&offset=0` 分页读取摘要，`POST /import` 接收报告，`GET /history` 读取内置数据，`GET /history/scores` 返回历史配对分数。状态为 `running`、`completed`、`incomplete`、`failed`、`cancelled` 或 `imported`。拒绝访问返回 403，运行器忙碌返回 409，排程无效返回 422。错误体含 `error.kind` 和 `error.message`。在重试启动前先检查当前运行，避免重复使用额度。

`compare` 和两个 `/compare` 路径接受 `cohort`、`with`、`models`、`side`、`category`、`client`、`harness` 和 `effort`。使用 `--with-run UUID` 或 `with_run=UUID` 可以从另一条已保存运行中读取 `with` 指定的批次。比较内置与导入结果时以内置为主批次。每组返回候选数、匹配数和模型行，行内的 `samples` 含逐题计量、批次和从 0 开始的配对序号。默认按批次分别统计开启侧。

## 配置、存储与隐私

默认状态根目录是 `~/.liftgate/bench`。可用 `LIFTGATE_BENCH_DIR` 或优先级更高的 `--state-dir` 更改。默认配置文件为根目录的 `config.toml`，可用 `--config` 指定其他文件。`--lg-port` 与 `--repo` 分别覆盖 `lg_port` 和 `repo`。未设置 `repo` 时从当前目录向上寻找 Git 工作区。参见[配置示例](config.example.toml)。

```toml
capture_traces = false
[storage]
backend = "local"
directory = "data"
```

本地路径相对于状态根目录，也可写绝对路径。每次执行后原子保存 `runs/<id>.json`，包含摘要、排程、报告和同版本分数。仅启用采集后才有 `traces/<id>/<ordinal>.json`。内置题库和历史数据随程序发布，不自动写入用户的存储。

### 网页、CLI 和 REST 切换存储

在[运行与存储](http://127.0.0.1:5176/#/jobs)打开“存储设置”。可切换本地目录或 ClickHouse、测试连接、保存并应用、单独启用 Trace、重新加载或恢复原配置。测试 ClickHouse 只查询 `SELECT 1`，保存时初始化表和视图并验证读取。保存失败保留当前连接。正在评测时服务拒绝切换。切换不复制也不删除原库的运行记录。数据库离线时仍可打开设置修复连接。

| 操作 | CLI | REST |
| --- | --- | --- |
| 读取不含口令的配置 | `lg-bench storage show` | `GET /storage` |
| 测试连接 | `lg-bench storage test` | `POST /storage/test`，发送目标配置或 `null` 测当前连接 |
| 保存并应用 | `lg-bench storage set` | `POST /storage` |
| 让运行中的服务重读本机选择 | `lg-bench storage --port 5176 reload` | `POST /storage/reload`，发送 `{}` |
| 恢复启动配置 | `lg-bench storage reset` | `POST /storage/reset`，发送 `{}` 或当前 revision |

CLI 加上 `--port 5176` 会直接操作已启动的 Bench 服务。省略端口时操作当前状态目录，下次 CLI 或服务启动生效。以下示例只测试连接。使用同一请求体，分别改用 `set` 或 `POST /storage` 即可保存。自动化写入建议携带查询所得的 `revision`，避免覆盖其他窗口的修改。

Agent 可读取 REST 响应或 CLI 标准错误中的 `error.kind`。`stale_settings` 表示选择已变化，应先重新加载并检查目标。`busy` 表示服务正在执行评测或存储操作，完成后可重试。`invalid_request` 表示需要先修正参数。

```sh
lg-bench storage --port 5176 show
printf '%s\n' '{"storage":{"backend":"clickhouse","url":"http://127.0.0.1:8123","database":"default","user":"default"},"capture_traces":false}' | lg-bench storage --port 5176 test
curl -fsS --json '{"storage":{"backend":"local","directory":"data"}}' "$api/storage/test"
```

需要口令时只通过标准输入或请求体顶层的 `password` 字段传入。不要将口令放在命令参数、URL 或 TOML 中。同一地址、数据库和用户名下省略口令会沿用原凭据，传空字符串可清除。网页与 REST 不允许指定环境变量名。原 TOML 内读取环境变量的方式仍可使用。

保存后的独立选择覆盖 TOML 的存储与采集设置。默认文件为状态目录下的 `storage.json`，自定义 `--config` 按配置路径分开保存。以密码字段保存的新口令会以明文保存在该用户私有文件中，Unix 权限为 `0600`。如需避免密码落盘，请在启动服务前按下节设置 `password_env`。恢复原配置会清除覆盖项和已保存的新口令。启动时显式指定的 Trace 开关对该进程具有最高优先级。

### ClickHouse

使用支持[原生文本倒排索引](https://clickhouse.com/docs/reference/engines/table-engines/mergetree-family/textindexes)的 ClickHouse 26.2 或更新版本。先准备数据库和具备建表、建视图、读写权限的专用用户，使用 [HTTP 接口](https://clickhouse.com/docs/interfaces/http)。将本地配置中的 `[storage]` 整段替换。远端必须使用 HTTPS，本机回环可用 HTTP。URL 不接受密码、查询串和额外路径。`password_env` 只填写环境变量名，无口令的隔离开发实例可省略。

```toml
capture_traces = false
[storage]
backend = "clickhouse"
url = "https://clickhouse.example.org:8443"
database = "liftgate_bench"
user = "bench"
password_env = "LIFTGATE_BENCH_CLICKHOUSE_PASSWORD"
```

运行 `lg-bench status` 检查连接。首次访问自动初始化所需的表与视图。连接失败时会报告错误，避免把结果写到其他位置。

| 实体 | 内容 |
| --- | --- |
| `bench_runs` | 每次保存对应一份带 revision 的快照。手工分析采用 `FINAL` 读取最新版本 |
| `bench_attempts` | 每侧一行，含题号、模型、Harness、入口、档位、状态、验收位、秒数与可空 Token |
| `bench_scores` | 每对一行，含直连分、CodeMode 分和排除原因。与运行报告读取同一版本 |
| `bench_capabilities` | 分类、两侧能力分、六项得分数组、美元费用和来源。旧版记录在 CLI 和 REST 读取时按原始数据重新计分，旧快照的新增 SQL 字段可能为空 |
| `bench_traces` | 显式启用时创建的独立表，按运行 ID 和序号定位 |

```sql
SELECT model, harness, client, side, count() AS attempts,
       count(tokens) AS metered, median(seconds) AS median_seconds
FROM bench_attempts
GROUP BY model, harness, client, side
ORDER BY model, harness, client, side
```

### Trace 开关

所有后端默认关闭。此时 Bench 不请求 `/api/telemetry/tool-calls` 或 `/api/traces/{id}`，不写入或查询 trace，也不把已有 trace 放进普通搜索。要看完整路由，可在对应的网关上使用 `lg trace`。连接 ClickHouse 后，网页、CLI 和 `storage.recommend_traces` 提示可选开启，仍由使用者决定。

在存储设置里打开 Trace，或在配置文件顶层写 `capture_traces = true`。也可仅对此次调用传 `--capture-traces`。`--no-traces` 覆盖配置并同时关闭读取与采集。网页切换即时生效，手动修改 TOML 后需重启。关闭不删除既有数据，开启也不会补录过去未采集的调用。

```sh
lg-bench serve --lg-port 28721 --capture-traces
lg-bench trace "$ID" 1 --capture-traces
lg-bench history --traces --capture-traces
```

`traceOrdinal` 是运行内从 1 开始的序号。`GET /runs/{id}/traces/{ordinal}` 返回该侧的请求、路由步骤、工具名、状态、耗时与字节数。工具错误数包含执行失败和网关预检拒绝。部分明细不可用时标记 `partial`，不计算工具错误数。历史脱敏索引由 `GET /history/traces` 单独提供。普通报告和搜索不会附带工具参数、输出正文或路由元数据原文。模型 ID、提供方、实例名、报告备注和自定义题面仍可能包含内部信息，对外分享前请确认内容。

## 检索

服务网页顶部的放大镜或 `⌘/Ctrl + K` 可直接打开题目、配对和已授权的调用记录。CLI 和 REST 使用同一查询逻辑。

```sh
lg-bench search '图片探针' --scope tasks
lg-bench search '图片 high' --scope history --model grok-4.6 --harness codex
lg-bench search --run-id "$ID" --task w72 --limit 20 --offset 0
lg-bench search 'exec' --scope traces --capture-traces
curl -fsSG "$api/search" --data-urlencode scope=history \
  --data-urlencode 'q=图片 high' --data-urlencode model=grok-4.6
```

| `scope` | 命中单位与主要字段 |
| --- | --- |
| `tasks` | 题号、标题、题面、模块、功能分类、题组与验收标签 |
| `history` | 内置历史配对。含批次说明、实际题面、模型、Harness、档位、入口、状态和路由方式 |
| `runs`（默认） | 已保存的配对。与历史配对相同，另可按完整运行 ID 筛选 |
| `traces` | 独立保存的单侧 trace。增加工具名、请求 ID、路由步骤及状态。需要明确开启 |

关键词按空白分隔，忽略大小写，最多 8 个、共 256 个字符。所有词必须出现在同一个检索单位。`task`、`model` 和 `harness` 按完整 ID 精确匹配。题库不支持后两项。已保存运行和 trace 支持用 `run_id`（CLI 为 `--run-id`）限定完整 UUID。随机分配的运行和批次编号不参与全文分词。结果默认 30 条，单页最多 100 条。配对序号 `pair` 从 0 开始。用 `run_id` 取报告，用 `cohort` 和 `pair` 定位。可结合完整批次查看缺失与排除原因。

本地后端在首次检索时为每次运行建立内存倒排索引，缓存随文件更新而失效。单次 CLI 进程会重新构建，频繁查询建议通过常驻 REST 服务。ClickHouse 随运行版本写入检索字段，`bench_terms` 与 `bench_trace_terms` 分表建立 `text(tokenizer=ngrams(2))` 索引。两端按相邻两个字符筛选候选，再逐条核对原文和精确字段，避免跨题误匹配。只有单字条件时会直接核对文本。

## 题集、复现与自定义 Harness

| 题组 | 题量 | 取样方式 |
| --- | ---: | --- |
| `quick` | 3 | R71 数字进位、R74 下载测速、W72 图片探针，属于下方 6 题的子集 |
| `pilot` | 6 | Grok 混合与严格模式复测用题 |
| `feature` | 24 | 原始代码上的新增功能 |
| `regression` | 24 | 高档独立回归 |
| `reserve` | 24 | 低档留出题 |
| `followup` | 12 | Sonnet 与 Helium 同题复验 |
| `original` | 24 | 早期编程主测 |
| `all` | 114 | Rust 和 Web 各 57 题。也可直接用 `--tasks r71,w72` |

题面、环境与独立验收的分离参考 [DeepSWE](https://github.com/datacurve-ai/deep-swe) 及其[运行指南](https://deepswe.datacurve.ai/run)。这里使用 Liftgate 的题目与[计分规则](data/README.md)，成绩只适用于本项目。题库公开后适合回归，衡量未见任务的泛化能力应另留新题。

执行和验收需使用 macOS 或 Linux 上有完整历史和嵌套子模块的 Liftgate 仓库，安装 Git、tar、cp、Bun、仓库指定的 Rust 工具链及验收沙箱。初次准备会按固定锁文件下载依赖。Rust 依赖缓存在状态目录下的 `cache/vendor`，可用 `BENCH_VENDOR` 指定已有目录。以下操作均不调用模型。

```sh
lg-bench pack --tasks all ./task-pack
lg-bench audit --tasks quick
lg-bench prepare w72 ./candidate-w72
# 只把打印的短需求和独立工作区交给目标客户端，完成后再验收。
lg-bench verify w72 ./candidate-w72 --out ./result-w72
```

- `audit` 校验起始代码的构建和六项结果，适合在消耗额度前检查环境。所有输出目录应当是新路径。
- `prepare` 用 Git 归档还原 [ff15fb33](https://github.com/acking-you/liftgate/tree/ff15fb337f3216c23130e6e8a8843b28eff85aa0)、嵌套子模块和必要的题目变更，再创建只有一个起始提交的仓库。不会复制当前工作区的未提交改动。
- `verify` 使用独立索引核对提交、暂存、未暂存和未跟踪文件。只带入范围内的生产源码。沿用历史规则，支持新增或修改至多 30 个常规文件、512,000 字节以内的文本补丁。Web 只收 `web/src` 下的 TS / TSX，Rust 只收指定 crate 的 `src` 下的 Rust 文件。禁止删除、符号链接和测试目录变更。
- `verify` 输出 JSON 和退出状态。可选的 `--out` 写出带有二值奖励、通过比例与逐项能力分的 `reward.json`，以及 [CTRF](https://ctrf.io/docs/specification/examples) 格式的 `ctrf.json`。一题对应一个计时测试，六项结果与 `liftgate.capability` 在 `extra` 中。该计时是外部验收耗时，不进入模型用时。
- 默认沙箱为本地 `codex sandbox`，仅用于运行构建与验收。可将 `BENCH_SANDBOX` 设置为独立沙箱程序的绝对路径。程序收到 `workspace-write -- <命令及参数>` 或 `read-only -- <命令及参数>`，应在当前目录执行，禁用网络，转发标准输出和退出码。工作目录和会话隔离无法替代安全边界。运行不受信任的客户端或补丁时请使用隔离机器或容器。

`pack` 每题导出 `task.toml`、`instruction.md`、`environment/setup.json`、`tests/checks.json`、含分值和起始状态的 `tests/rubric.json` 和 `tests/check.rs` 或 `tests/check.ts`。不包含完整仓库、运行镜像或参考补丁。自定义客户端每侧分别调用 `prepare`、`verify`，独立记录时间和计量，再按[报告格式](data/README.md)导入。

## 实现边界

- `liftgate-bench` 仅包含二进制入口、配置与网页打包。`liftgate-bench-api` 提供 HTTP 服务和任务生命周期管理。
- `liftgate-bench-core` 定义排程、报告和评分。`liftgate-bench-runner` 对接 `lg` 和遥测。`liftgate-bench-tasks` 负责工作区、题包和独立验收。
- `liftgate-bench-compare` 计算同条件模型对比。`liftgate-bench-settings` 管理本机存储选择、凭据隔离与版本冲突。
- `liftgate-bench-search` 定义检索范围、检索字段与本地倒排索引。`liftgate-bench-store` 的 `Store` 统一执行读写、分页、检索和 trace 授权。新增后端时扩展该包的 `Config` 和 `Engine` 枚举，实现相同的快照、排序、检索及独立 trace 读写语义。调度器和客户端不需要数据库驱动。
