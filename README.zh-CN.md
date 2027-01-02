<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="packaging/icons/app_icon_dark.svg">
    <img src="packaging/icons/app_icon.svg" width="76" alt="Liftgate icon">
  </picture>
</p>

<h1 align="center">Liftgate</h1>

<p align="center">
  <strong>Lift</strong>&nbsp;+&nbsp;<strong>gate</strong>way · <em>把订阅变成安全的 API，让每个模型在每个 Harness 中以最佳状态运行，并借助全链路追踪持续进化。</em>
</p>

<p align="center">
  <a href="https://github.com/acking-you/liftgate/releases/latest"><img alt="CLI release" src="https://img.shields.io/github/v/release/acking-you/liftgate?color=355ACF&label=CLI"></a>
  <a href="https://github.com/acking-you/liftgate/actions/workflows/syntax-check.yml"><img alt="CI" src="https://github.com/acking-you/liftgate/actions/workflows/syntax-check.yml/badge.svg"></a>
  <a href="https://www.rust-lang.org"><img alt="rust 1.100.0" src="https://img.shields.io/badge/rust-1.100.0-355ACF.svg"></a>
  <a href="#许可证"><img alt="license" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-355ACF.svg"></a>
  <br><a href="README.md">English</a> · <strong>中文</strong>
</p>

> [!WARNING]
> 尚未发布 1.0：参数、接口和默认值都可能不经通知而变化。欢迎反馈缺陷和意见。

Liftgate 是运行在本机的网关，位于编码智能体（Harness）与其背后的模型之间。Harness 照常使用 OpenAI Responses 或 Anthropic Messages，Liftgate 把每一轮交给你选择的 Provider 执行。一个程序 `lg`（即 `liftgate`）集成了 CLI、终端监控面板和 Web 监控面板。

## Harness

`lg <启动器>` 会在需要时拉起网关，只为本次会话接好 Harness，结束后配置保持原样。下表每个 Harness 都有精简后的系统提示词、折叠为可检索入口的工具目录，以及针对其 Code Mode 工具的引导与脚本、补丁修复（[优化模式](docs/providers.zh-CN.md#优化模式)）。

| | Harness | 启动 | 深度适配 |
| :-: | --- | --- | --- |
| <img src="assets/readme/codex.svg" width="18" alt=""> | [Codex CLI · App](docs/usage.zh-CN.md#codex-cli) | `lg cx` · `lg cxa` | Code Mode `exec`、V4A `apply_patch` |
| <img src="assets/readme/claude.svg" width="18" alt=""> | [Claude Code · Desktop](docs/usage.zh-CN.md#claude-code) | `lg cc` · `lg cd` | Bash 优先编排、`REPL` |
| <img src="assets/readme/opencode.svg" width="18" alt=""> | [OpenCode](docs/usage.zh-CN.md#opencode) | `lg oc` | Code Mode `execute` |
| <img src="assets/readme/omp.svg" width="18" alt=""> | [Oh My Pi](docs/usage.zh-CN.md#oh-my-piomp) | `lg omp` | Code Mode `eval` |
| <img src="assets/readme/pi.svg" width="18" alt=""> | [Pi](docs/usage.zh-CN.md#pipi) | `lg pi` | QuickJS `codemode` |
| <img src="assets/readme/dsh.svg" width="18" alt=""> | [DeepSeek Harness](docs/usage.zh-CN.md#deepseek-harnessdsh) | `lg dsh` | PTC `run_code`、V4A `apply_patch` |
| <img src="assets/readme/workbuddy.svg" width="18" alt=""> | [WorkBuddy · WorkBuddy AI](docs/usage.zh-CN.md#workbuddywb) | `lg wb` · `lg wba` | OpenAI Responses `models.json`、共享会话记录 |
| <img src="assets/readme/openai.svg" width="18" alt=""> <img src="assets/readme/anthropic.svg" width="18" alt=""> | [SDK 与其它客户端](docs/api.md) | `/v1/responses` · `/v1/chat/completions` · `/v1/messages` | 通用工具入口 |

## Provider

| | Provider | `-P` | 接入方式 |
| :-: | --- | --- | --- |
| <img src="assets/readme/antigravity.svg" width="18" alt=""> | **Antigravity**（默认） | `agy` | 你的订阅，经官方 `agy acp` |
| <img src="assets/readme/codex.svg" width="18" alt=""> | **Codex** | `codex` | 你的 ChatGPT 订阅，经官方 `codex app-server` |
| <img src="assets/readme/grok.svg" width="18" alt=""> | **Grok Build** | `grok` | 你的 Grok 订阅，经官方 `grok agent stdio` |
| <img src="assets/readme/grok.svg" width="18" alt=""> | **Grok Bot** | `grok-bot` | Grok Bot 桌面应用或 Cursor 的登录（[说明](docs/providers.zh-CN.md#内置-provider)） |
| <img src="assets/readme/gemini.svg" width="18" alt=""> | **Gemini App** | `gemini-app` | 在你的浏览器里使用 Gemini 官方页面（[说明与注意事项](docs/providers.zh-CN.md#内置-provider)） |
| <img src="assets/readme/codebuddy.svg" width="18" alt=""> | **CodeBuddy** | `codebuddy` | 你的 WorkBuddy / CodeBuddy 订阅，经官方 `codebuddy --acp`（[说明](docs/providers.zh-CN.md#codebuddyworkbuddy-套餐)） |
| <img src="assets/readme/pi.svg" width="18" alt=""> | **Pi** | `pi` | Pi 登录的任何账号（Google AI Ultra、ChatGPT、Claude、Copilot、Token Plan、API Key），经官方 `pi --mode rpc`（[说明](docs/providers.zh-CN.md#pipi---mode-rpc)） |
| <img src="assets/readme/omp.svg" width="18" alt=""> | **Oh My Pi** | `omp` | Oh My Pi 登录的任何账号（Google AI Ultra、ChatGPT、Claude、Copilot、Cursor、Token Plan、API Key），经官方 `omp --mode rpc`（[说明](docs/providers.zh-CN.md#oh-my-piomp---mode-rpc)） |
| <img src="assets/readme/openai.svg" width="18" alt=""> <img src="assets/readme/anthropic.svg" width="18" alt=""> <img src="assets/readme/gemini.svg" width="18" alt=""> | **OpenAI · Anthropic · Gemini** | `openai` · `anthropic` · `gemini` | 你的 API 密钥 |
| | **兼容端点**（vLLM、LM Studio、代理） | 自定义 id | `lg provider add <id> --driver openai --endpoint …` |

`-P <id>[@passthrough]` 只作用于当前会话（`codex`、`grok` 是 `codex-app-server`、`grok-acp` 的简写）；`lg provider use <id>` 设置默认 Provider。路由图可以把实例并列成池并相互兜底（[Provider 指南](docs/providers.zh-CN.md)）。

## 为什么用 Liftgate

- **订阅变成安全的 API。** Liftgate 像编辑器一样驱动 Antigravity、Codex、Grok Build、CodeBuddy、Pi 或 Oh My Pi 订阅的官方智能体 CLI：凭据留在 CLI 内部，CLI 运行在空目录里，工具调用在 Harness 中按其自身权限执行，全程不做逆向（[为什么是 ACP](docs/architecture.md#why-acp)）。
- **每个模型在每个 Harness 中都以最佳状态运行。** 精简提示词、工具入口、Code Mode 引导与修复，并处理各 Provider 的特殊要求（Anthropic 缓存断点、Gemini 思考签名、`previous_response_id`）。`@passthrough` 原样转发上下文，方便对比。
- **全链路追踪驱动持续进化。** 每次工具调用、每个失败轮次都会记录；按需还能保存每一轮的原始输入、改写结果和上游实际收到的内容。这些记录（尤其是失败记录）就是下一轮优化的依据（[监控面板](docs/usage.zh-CN.md#监控面板)）。
- **路由由你决定，也看得见。** 按权重、顺序、负载或剩余额度把多个订阅、密钥或账号并成池，在你指定的错误类别（如 `quota_exhausted`）上兜底，按 Harness 绑定路由图，改动提交后才生效，每个请求都可追踪。没有设置兜底时，`429` 原样返回。智能体也能通过 REST 或 MCP 调整自己的路由（[路由 API](docs/api.md#routing-api)）。

## 实际效果

<p align="center">
  <img src="assets/readme/demo/lg-menu.gif" width="100%" alt="运行 lg 打开快捷控制中心；lg m -i 筛选各实例提供的模型，lg session list 列出活跃会话及其 Harness、路由图和实例。">
</p>

<details>
<summary>更多片段：Harness 会话、<code>lg top</code>、路由与 Web 监控面板</summary>

Harness 会话与 `lg top` 为真实录制，路由到 Grok 4.7（`-P grok-acp`）；路由片段运行在本地模拟上游上，其余监控面板片段播放内置演示数据。[`scripts/readme-demo`](scripts/readme-demo) 可以重新录制全部片段。

<table>
  <tr>
    <td width="50%"><img src="assets/readme/demo/lg-cx.gif" width="100%" alt="lg cx -P grok-acp 启动 Codex CLI：Codex 制定计划，用 functools.lru_cache 修改 fib.py 并运行。"><br><sub><b>Codex CLI</b> · <code>lg cx -P grok-acp</code></sub></td>
    <td width="50%"><img src="assets/readme/demo/lg-cc.gif" width="100%" alt="lg cc -P grok-acp 启动 Claude Code：为 fib() 编写 unittest 测试并运行。"><br><sub><b>Claude Code</b> · <code>lg cc -P grok-acp</code></sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/lg-oc.gif" width="100%" alt="lg oc -P grok-acp 启动 OpenCode：为 fib.py 增加命令行参数，并以 15 运行。"><br><sub><b>OpenCode</b> · <code>lg oc -P grok-acp</code></sub></td>
    <td width="50%"><img src="assets/readme/demo/lg-omp.gif" width="100%" alt="lg omp -P grok-acp 启动 Oh My Pi：为 fib() 添加类型标注与文档字符串，并展示 git diff。"><br><sub><b>Oh My Pi</b> · <code>lg omp -P grok-acp</code></sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/lg-top.gif" width="100%" alt="lg top 列出来自 Codex、Claude Code、OpenCode 与 Oh My Pi 的轮次，显示命中率、Token 与延迟，打开单轮详情，并切换到模型页。"><br><sub><b><code>lg top</code></b> · 轮次、缓存命中率、单轮详情</sub></td>
    <td width="50%"><img src="assets/readme/demo/lg-route.gif" width="100%" alt="lg provider 列出各实例；lg route add 创建 coding 路由图，openai 与 openai-team 按 70/30 分配并以 openai-backup 兜底，lg route bind 把它绑定到 Codex，lg route show 以树形展示它及其提供的模型，lg trace 列出它的请求，并展示一个在额度错误后从 openai-team 转到 openai 的请求。"><br><sub><b><code>lg route</code> · <code>lg trace</code></b> · 成池、兜底、绑定、追踪</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-routing.zh-CN.gif" width="100%" alt="路由页：Codex、Claude Code 与 OpenCode 经网关连到各自的实例；coding 路由图加上 openai-backup 兜底层，模拟 openai 与 openai-team 额度用尽后落到 openai-backup，提交改动，轨迹显示一个请求在额度错误后从 openai-team 转到 openai。"><br><sub><b>路由</b> · 模拟、提交、追踪兜底</sub></td>
    <td width="50%"><img src="assets/readme/demo/web-overview.zh-CN.gif" width="100%" alt="总览页：四个 Harness 的执行中轮次、逐轮缓存命中率图与工具脉搏、Harness 筛选，以及单轮详情面板。"><br><sub><b>总览</b> · 实时轮次、缓存命中率、工具活动</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-context.zh-CN.gif" width="100%" alt="一条 Oh My Pi 轮次的完整上下文：三段式流转显示 Harness 的 23 个工具发往上游时变为 9 个；随后依次是时间线、含工具定义的请求结构、lg 改写（7 处改写，71.4 KB 转发为 15.5 KB）与模型输出。"><br><sub><b>完整上下文</b> · 原始输入 → 改写 → 上游</sub></td>
    <td width="50%"><img src="assets/readme/demo/web-tools.zh-CN.gif" width="100%" alt="工具调用页：各 Harness 的统计卡片、I/O 天际线、先后筛选补丁与 CodeMode 的调用流，以及详情面板：一个被网关预检拒绝的 apply_patch 及其差异，和一段批量执行 Shell 命令与补丁的 Codex exec 脚本。"><br><sub><b>工具调用</b> · 补丁差异、Code Mode 脚本</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-cache-usage.zh-CN.gif" width="100%" alt="缓存页按原因筛选低命中记录，并打开一条查看其路由与上下文构成；用量页展示每日费用、Token 与缓存命中、Token 构成，以及按 Provider 和模型的汇总。"><br><sub><b>缓存 · 用量</b> · 未命中原因，按天、模型、Provider 统计费用</sub></td>
    <td width="50%"><img src="assets/readme/demo/web-providers.zh-CN.gif" width="100%" alt="Provider 页：网关连出三个 Antigravity 实例，Codex 及其订阅额度，使用 API 密钥的 Anthropic，一个实例的模型列表与流式返回的测试回答，以及添加 Provider 对话框。"><br><sub><b>Provider</b> · 登录、Fork、额度、模型测试</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="assets/readme/demo/web-scheduler.zh-CN.gif" width="100%" alt="后台调度页：3D 时间轮上各任务立在所在的槽位上，展开额度任务与自动升级任务查看调度和结果，失败列表，以及时间轮设置。"><br><sub><b>后台调度</b> · 额度预热、会话清理、自动升级</sub></td>
    <td width="50%"></td>
  </tr>
</table>

</details>

## 安装

macOS / Linux / FreeBSD：

```bash
curl -fsSL https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.ps1 | iex
```

安装脚本会按 `SHA256SUMS` 校验二进制。`LIFTGATE_VERSION=v0.3.6` 指定版本，`LIFTGATE_BIN_DIR` 指定目录，`LIFTGATE_NO_MODIFY_PATH=1` 不修改 `PATH`，`lg upgrade` 原地升级。也可以用 `cargo binstall liftgate`、`cargo install --path crates/liftgate --locked`（Rust 1.100.0；装有 Bun 时内嵌 Web 面板），或在[最新 Release](https://github.com/acking-you/liftgate/releases/latest) 下载 17 个平台目标的压缩包。

从源码编译前请执行 `git submodule update --init --recursive`，拉取内存分配器及底层 C 源码。

## 快速开始

```bash
lg agy install                   # 首次安装官方 Antigravity CLI，自动校验 SHA-512
lg up --open                     # 在面板的「Provider」中选择实例并登录
lg                               # 快捷控制中心
lg cx                            # 在当前目录启动 Codex CLI；同理 cc、oc、omp、pi、dsh、cxa、cd
lg cc -P grok                    # 本次会话使用你的 Grok 订阅
lg provider login openai         # 隐藏输入保存 API 密钥并测试
lg web                           # 再次打开面板
lg quota                         # 查看套餐剩余额度和重置时间
lg install sidebar --launch      # 可选，安装并打开桌面用量与配额面板
lg sidebar                       # 再次打开，已有窗口会直接展开
lg resources                     # 查看网关的推荐值、手动设置与生效值
```

[桌面侧边栏](docs/usage.zh-CN.md#桌面侧边栏)默认在 macOS 屏幕顶部、Windows 和 Linux 工作区右下角显示。运行 `lg sidebar update` 可单独更新侧边栏。

本机默认免密。用 SSH 管理服务器时，也可以运行 `lg agy login`。使用[远端网关](docs/remote.zh-CN.md)时，运行 `lg remote add sg 192.0.2.7` 配对一次，之后直接用 `lg cx` 或 `lg cc`。用 `lg remote local` 切回本机。网关会按内存和 CPU [自动调整资源限制](docs/resources.zh-CN.md)。各客户端的工具调用和审批区别见[本机工具和远端模型](docs/harness-tools.zh-CN.md)。

`lg cx --native` 和 `lg cxa --native` 默认沿用官方客户端的登录和项目历史。要切换[本机账号](docs/usage.zh-CN.md#本机账号)，可用 `lg account add codex work` 登录，再运行 `lg account use codex work`。Codex 和 Antigravity 的 CLI 与 App 可以分别切号，网关未启动也能使用。

运行 `lg cx -P agy` 或 `lg cxa -P agy` 后可直接在对话中要求画图。想保留其他对话模型，可单独加 `--image-provider agy`。详见[对话生图](docs/usage.zh-CN.md#在对话中生图)和[图片 API 参数](docs/api.md#images)。

面板的[主机页](docs/remote.zh-CN.md#主机监控与终端)可以查看 CPU、内存、交换空间、磁盘和网络活动。交互终端以网关服务账号运行，需要先在目标机器上用 `lg terminal grant` 单独授权。

路由、会话、追踪、远端网关等更多命令见[常用命令速查](docs/usage.zh-CN.md#常用命令速查)和[使用指南](docs/usage.zh-CN.md)。

## 工作原理

每个请求按路由图选择实例（依次是显式指定、会话自己的路由图、其 Harness 绑定的路由图，以及汇集全部实例的默认路由图），上下文按选中的实例调整。CLI 类 Provider 复用热会话、只发送新一轮；HTTP API 回放其所需的状态。上游事件以 OpenAI 或 Anthropic 事件流式返回（[架构](docs/architecture.md)）。

<details>
<summary>示意图</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/how-it-works-dark.zh-CN.svg">
  <img src="assets/readme/how-it-works-light.zh-CN.svg" width="100%" alt="Codex CLI、Claude Code 与 SDK 以无状态 HTTP 请求访问 Liftgate；Liftgate 负责转换、复用预热会话并流式回传，经 stdio 上的 JSON-RPC 与每账号一个的 agy acp 进程通信，只有 agy 持有访问 Google Antigravity 的凭据。">
</picture>

</details>

## 文档

[Liftgate Bench](bench/README.md) 是独立的 `lg-bench` 程序，提供双语网页、CLI 和 REST 接口。114 道编程题支持中英文题面，可按 10 个难度段位筛选。通过 `lg` 按模型与 Harness 对照 CodeMode 开关前后的交付质量、耗时和用量。默认本地保存，支持 ClickHouse 和按需采集 trace。

[使用指南](docs/usage.zh-CN.md) · [Provider](docs/providers.zh-CN.md) · [远端部署](docs/remote.zh-CN.md) · [API](docs/api.md) · [架构](docs/architecture.md) · [全部文档](docs/README.md)（多为英文） · [更新日志](CHANGELOG.md)。参与贡献：构建、检查与测试命令以及 [Rust 规范](docs/2026-11-09-RUST.md)见 [AGENTS.md](AGENTS.md)；用户可见的改动请记入更新日志。

## 许可证

[Apache License 2.0](LICENSE-APACHE) 或 [MIT](LICENSE-MIT) 双协议，任选其一。`assets/readme/` 中的图标来自 Simple Icons（CC0）、lobe-icons（MIT）以及 OpenCode 和 Oh My Pi 项目（MIT），Pi 与 DeepSeek Harness 图标为 Liftgate 自绘；商标归各自所有者（[说明](assets/readme/NOTICE.txt)）。
