# 使用指南

[English](usage.md) · 中文

启动 Liftgate，然后把 Codex CLI、Claude Code、OpenCode、Oh My Pi、Pi、DeepSeek Harness 或任意 OpenAI / Anthropic 客户端指向它。下文地址均以默认的 `http://127.0.0.1:8787` 为例；若要在远端服务器运行网关并从本机连接 `cx`、`omp`、`pi`、`dsh`、`cc` 或 `oc`（支持 `lg remote` 一键接入或纯手动复制配置），详见[远端网关部署与客户端接入指南](remote.zh-CN.md)。

## 常用命令速查

日常命令一览，每条在下文都有详细说明。

```bash
lg agy install                   # 首次：安装官方 Antigravity CLI（SHA-512 校验）
lg up --open                     # 在「Provider」中选择实例并登录
lg resources                     # 查看自动推荐、当前值和下次启动的值
lg proxy 7890                    # 可选：让 agy 走代理（默认直连，lg proxy off 恢复）

lg                               # 快捷控制中心
lg cx                            # 在当前目录启动 Codex CLI（lg cxa：Codex App）
lg cc                            # Claude Code（lg cd：Claude Desktop）
lg oc                            # OpenCode
lg omp                           # Oh My Pi
lg pi                            # Pi（QuickJS codemode）
lg dsh                           # DeepSeek Harness（默认 web Profile + PTC run_code）
lg wb                            # 让 WorkBuddy 桌面端走网关（lg wba：WorkBuddy AI）
lg config workbuddy              # 把网关模型写进 ~/.workbuddy（需先关闭 WorkBuddy；--uninstall 移除）
lg cx resume                     # 恢复会话（另有 lg cc -r、lg oc -c、lg omp -c、lg pi -c）

lg provider                      # Provider、就绪状态与默认项（★）
lg cc -P grok                    # 本次 Claude Code 会话使用你的 Grok 订阅（grok 即 grok-acp）
lg provider login openai         # 隐藏输入保存 API 密钥并测试
lg provider login codebuddy --cli   # 登录你的 WorkBuddy / CodeBuddy 订阅（CLI 自己的登录）
lg provider login pi --pi-provider anthropic   # 让 Pi 登录某个 Provider（`pi auth login`）；之后 lg cx -P pi
lg provider login omp                          # 让 Oh My Pi 登录（`omp login`，不需要 Node.js）；之后 lg cx -P omp
lg cx -P openai@passthrough      # Codex 走 OpenAI，上下文原样转发
lg provider use anthropic        # 新会话的默认 Provider；运行中的会话不变

lg route add coding --member agy=70 --member codex-app-server=30 --fallback anthropic --commit
lg route bind codex coding --commit   # Codex 会话使用该路由图，其它 Harness 仍用默认
lg route show coding             # 以树形查看路由图、它提供的模型与绑定
lg trace --follow                # 每个请求去了哪里、为什么
lg session list                  # 活跃会话及其路由图与实例
lg cx --mcp                      # 让 Codex 通过 MCP 读取并调整自己的路由

lg top                           # 终端监控面板：轮次、会话、模型、日志
lg ui                            # Web 监控面板
lg st                            # 网关健康、会话池、Token 统计
lg m -i                          # 选择默认的 Antigravity 模型
lg agy                           # agy 版本、登录、代理与空闲自动更新
lg resources --live              # 查看当前主机 CPU、内存、磁盘和网络用量
lg resources --live --remote sg --json
lg terminal grant --minutes 10   # 在网关机器上授权操作终端，有效期十分钟
lg terminal revoke               # 撤销授权并关闭相关终端
lg remote add sg 192.0.2.7       # 首次通过 HTTPS 配对并选中
lg cc --remote sg                # 仅本次启动选择 sg
lg remote local                  # 切回本机，保留设备配对
lg cfg -g                        # 写入持久的 Harness 配置（--uninstall 移除）
lg upgrade                       # 升级 lg 与 liftgate
lg down                          # 停止后台网关
```

启动器会在需要时拉起后台网关，会话结束后配置保持原样。

## 准备工作

- **全局安装 `lg` / `liftgate`**：
  ```bash
  # macOS / Linux / FreeBSD
  curl -fsSL https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.sh | sh
  ```
  ```powershell
  # Windows (PowerShell)
  irm https://raw.githubusercontent.com/acking-you/liftgate/main/scripts/install.ps1 | iex
  ```
  也可运行 `cargo binstall liftgate`、从 [最新 CLI Release](https://github.com/acking-you/liftgate/releases/latest) 手动下载归档，或使用 **Rust 1.100.0** 从源码全局安装：
  ```bash
  git submodule update --init --recursive
  cargo install --path crates/liftgate --locked
  ```
  编译 Release 时若本机装有 **Bun**，`build.rs` 会自动构建 `web/` 并将完整 React 监控面板直接内嵌进 `liftgate` 单二进制中（运行时无需外部 `web/dist` 目录）；未安装 Bun 时所有 API 照常可用，且 `/` 仍提供内置的轻量级实时遥测页面。
- **Antigravity CLI（`agy`）**：若本机尚未安装 `agy`，直接执行 `lg agy install` 即可自动下载官方包并完成 SHA-512 校验安装，再执行 `lg up --open`，在「Provider」中登录实例。终端仍可用 `lg agy login`。Liftgate 会在 `PATH`、标准安装目录及 `~/.liftgate/settings.json` 中自动定位它，也可通过 `--agy-bin <路径>` 或 `AGY_BIN` 指定。

## 全局服务管理（`lg` / `liftgate` CLI）

发行包与 `cargo install` 默认同时安装完整命令 `liftgate` 与短别名 `lg`（也可通过 `liftgate alias --name <名称>` 安装自定义短别名）。可在任意目录下使用全屏 TUI、启停后台网关与查看状态（状态与日志默认保存在 `~/.liftgate`，可通过 `--state-dir` 或 `LIFTGATE_HOME` 指定）：

```bash
lg                              # 在交互式终端打开快捷控制中心
lg agy                          # 查看 agy 是否存在、版本、登录状态、强制代理与空闲自动更新设置
lg agy install                  # 跨平台下载官方 agy 并完成 SHA-512 校验与安装
lg agy login                    # 调用官方 `agy acp --login` 交互式登录 Google 账号
lg proxy 7890                   # 为 agy 强制设置代理（默认不设任何代理，`lg proxy off` 恢复直连）
lg remote list                  # 列出已保存的网关
lg remote use sg                # 切换默认网关
lg top                          # 打开全屏实时 TUI 监控仪表盘（别名：tui、dash、monitor）
lg up                           # 后台启动网关与内嵌 Web 监控面板（全称：start）
lg up --open                    # 后台启动并自动在浏览器打开监控面板
lg st                           # 查看健康状态、PID、会话池、Token 统计与进行中轮次（全称：status，支持 --json）
lg l -n 100 -f                  # 查看并实时跟随后台日志（全称：logs，加 --acp 查看 agy stderr）
lg web                          # 打开 Web 监控面板（全称：ui，加 --print 仅输出地址）
lg m -i                         # 交互式搜索并热切换默认模型（全称：models --pick）
lg doc                          # 自检 agy、claude、codex、opencode、omp、pi、dsh、代理、内嵌面板与登录模型就绪状态（全称：doctor）
lg r                            # 重启后台网关（全称：restart）
lg down                         # 优雅停止后台网关并清理 ACP 子进程树（全称：stop）
lg upgrade                      # 检查 GitHub Releases（-c / --check）并自动校验升级 lg 与 liftgate（别名：update、self-update）
lg alias --name lg              # 在 PATH 中安装或移除（--uninstall）短命令别名
lg completions powershell       # 生成 Shell 自动补全脚本（bash、zsh、fish、powershell、elvish）
liftgate serve                  # 前台运行网关
```

在 `lg tui` 中按 `3` 进入 Models，选中模型后按 `t` 保存为标题生成模型（默认 `gemini-4-hydrogen-low`）；按 `b` 或 `v` 可分别实时热切换「混合原生 MCP 工具挂起桥接」与「`>=300k` 视觉子会话卸载」。

## Antigravity CLI 管理（`lg agy`）与代理配置（`lg proxy`）

无需手动查找安装包、拼环境变量或单独维护更新，直接通过 `lg` 即可完成 `agy` 的全生命周期管理：

```bash
# 1. 查看 agy 是否已安装、当前版本、上游最新版本、Google 登录状态、代理与自动更新开关
lg agy                                  # 支持 `--json`、`lg agy status --offline`

# 2. 跨平台安装或手动立即更新 agy（支持 Windows、macOS、Linux glibc/musl、Android）
lg agy install                          # 从官方 Antigravity 清单下载并做 SHA-512 强校验
lg agy update                           # 立即更新到最新版（若后台网关正在运行会自动热重启）

# 3. 便捷设置强制注入给 agy 的网络代理（默认：不设置任何代理，直连）
lg proxy                                # 查看当前代理状态（短别名：`lg px`）
lg proxy 7890                           # 端口简写 -> 自动规范化为 http://127.0.0.1:7890
lg proxy socks5h://127.0.0.1:1080       # 支持 http://、https://、socks5://、socks5h:// 与 host:port
lg proxy system                         # 显式读取并导入一次当前系统/环境变量代理
lg proxy test                           # 测试通过当前代理策略访问官方 Antigravity 更新源
lg proxy off                            # 关闭代理，恢复默认的无代理直连模式

# 4. 配置网关运行期间的 agy 空闲自动更新（默认：开启）
lg agy auto-update                      # 查看当前自动更新开关与最近一次自动更新记录
lg agy auto-update off                  # 关闭后台空闲自动更新
lg agy auto-update on                   # 开启后台空闲自动更新（默认）

# 5. 通过 lg 直接执行官方 agy CLI 操作（自动套用已配置的强制代理）
lg agy login                            # 执行 `agy acp --login`（加 `--install` 可在缺失时先自动安装）
lg agy models                           # 执行 `agy models` 查看账号已解锁模型
lg agy mcp -- --help                    # 透传任意官方子命令（`mcp`、`plugin`、`changelog`、`run` 等）
```

- **默认零代理直连**：Liftgate 默认**不设置任何代理**，并在拉起 `agy` 时清理父进程残留的 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`（也不会自动注入系统注册表代理）。只有当你通过 `lg proxy`（持久化于 `~/.liftgate/settings.json`）或 `--agy-proxy` / `AGY_PROXY` 显式配置后，Liftgate 才会在每次启动 `agy` 时强制注入代理环境变量，并自动将 `127.0.0.1,localhost,::1` 写入 `NO_PROXY`。
- **空闲无感自动热更新**：网关运行时默认开启 `agy` 自动更新（`true`）。后台任务会定期检查官方 Antigravity 清单；发现新版本时**绝不打断进行中的请求**，而是等待网关完全空闲（0 活跃请求、0 活跃流且会话池静置），排空缓存空闲会话并优雅释放旧 `agy` 进程文件锁（含 Windows `.exe` 锁），完成 SHA-512 校验替换后立即拉起新进程——若新版本握手异常还会自动回滚旧二进制。

## 本机账号

想直接使用官方客户端的订阅，可以打开本机网关的**本机账号**（`#/accounts`）。
默认选项**本机默认**（`@local`）直接使用官方客户端原有的登录、项目和会话。
例如，运行 `lg cxa --native` 可打开原来的 Codex App，不传目录时由应用恢复工作区。
页面和 `lg account list` 用官方 CLI 检查本机登录。CodeBuddy 没有独立的状态查询命令，Pi 仅确认默认上游。检测不可用时显示“登录状态未知”，仍可直接启动。

需要独立登录时，点**添加账号**，给账号起名并完成官方登录。在对应客户端一行选择下次使用的账号，
点**打开**启动桌面应用，或复制命令在终端运行。也可以按 **⌘K**（Windows 和 Linux
用 **Ctrl+K**），输入 `codex cli work`，回车切号。

网关未启动时也能在终端操作。添加账号不会自动切换。旧版已保存的选择会保留，选择**本机默认**即可切回原有目录。
CLI 与 App 各自保存选择，可以共用登录，也可以分别使用不同账号。
如果独立账号的终端已将 `HOME` 指向隔离目录，请在普通终端启动 `@local`，以便访问原有配置。

每个 Liftgate 状态目录都有独立的账号和选择。如果网关使用自定义目录，
从这个网关的页面复制命令即可保留 `--state-dir`。手动输入时记得为每一步
指定相同的目录，例如 `lg --state-dir ~/work-lg account list`。

```sh
lg cxa --native-account @local          # 仅这次打开原来的 Codex App
lg account add codex work
lg account add codex-app personal
lg account use codex work
lg account use codex-app personal
lg cx --native                          # 工作号
lg cxa --native                         # 个人号
lg account use codex personal
lg cx --native                          # CLI 改用个人号
lg cx --native-account work             # 仅这次用工作号
lg account use codex work
lg cx --native                          # CLI 切回工作号
lg account use codex-app @local         # App 恢复使用原有目录
lg account list                         # 星号标记下次使用的账号
```

| 本机客户端 | `lg account` 使用的名称 | 启动命令 |
| --- | --- | --- |
| Codex CLI | `codex` | `lg cx --native` |
| Codex App | `codex-app` | `lg cxa --native [目录]` |
| Antigravity CLI | `agy` | `lg native agy` |
| Antigravity App | `agy-app` | `lg native agy-app` |
| Grok Build | `grok` | `lg native grok` |
| CodeBuddy Code | `codebuddy` | `lg native codebuddy` |
| Pi | `pi` | `lg native pi` |
| Oh My Pi | `omp` | `lg native omp` |

临时指定账号用 `lg native <客户端> --account <名称>`。客户端的命令行参数放在 `--` 后。
启动桌面应用时，加上 `--wait` 会等到所选账号的应用进程退出，即使它已经打开。
模型和提示词选项照常传递。会改用其他登录、会话目录或服务的参数会被拒绝。
例如，启动 Pi 时用 `lg native pi --account work` 选择账号，省去 `--agent-dir`。
Pi 和 Oh My Pi 可用 `--upstream` 选择上游，如 `lg account add pi work --upstream anthropic`。
CodeBuddy 可用同一选项指定登录站点。支持设备码或手动登录的客户端可以加 `--no-browser`。

[Antigravity 的不同客户端共享登录](https://antigravity.google/docs/learn/choosing-a-surface/)。
同时安装官方 CLI 和桌面应用后，先用 `lg account add agy work` 登录一次，再运行
`lg account use agy-app work` 和 `lg native agy-app` 就能在 App 使用同一份登录。
每个账号有自己的桌面数据目录。自定义安装路径可通过 `AGY_APP_BIN` 指定桌面可执行文件。
Grok Bot 的桌面账号仍在原应用中切换。

每个新增账号都有独立的客户端配置和历史记录。使用新增账号时，Codex CLI 需要支持 `--no-daemon` 的版本。
本机切号只影响下次原生启动，已打开的窗口、网关路由、常规 `lg cx` 和 `lg cxa` 的用法保持不变。
Liftgate 不会从现有应用导入凭据。`@local` 仅用于启动，不能移除或绑定为 API 实例。

### 复用登录创建 API 实例

在 **Provider** 中找到对应的驱动，添加实例时点**使用本机账号**。
终端也可运行 `lg account link codex work cx-work`。实例按原有路由规则参与调度，
始终绑定创建时选择的登录，本机切号不会改变它。客户端和关联实例共享登录和额度，
在官方客户端退出登录也会影响关联的实例。

`lg account forget codex work` 会从 Codex CLI 和 App 的列表移除这份登录。
本地文件和已关联的实例都会保留。同名重新添加会创建一份新登录。
如果需要退出账号，请在移除前到相应的官方客户端退出登录。

## 零副作用临时启动（`lg cx` / `lg cc` / `lg oc` / `lg omp` / `lg pi` / `lg dsh` / `lg cxa` / `lg cd` / `lg wb`）

跨 Windows、macOS、Linux 在**任意目录**下零污染启动 Codex CLI、Claude Code、**OpenCode**、**Oh My Pi（`omp`）**、**Pi（`pi`）**、**DeepSeek Harness（`dsh`）**、**Codex App** 或 **Claude Desktop**，退出后**完全 0 残留**（不改动当前项目、`~/.claude/settings.json`、`~/.codex/config.toml`、`~/.config/opencode/opencode.json`、`~/.omp/agent/`、`~/.pi/agent/`、`~/.dsh/`、官方桌面端配置或父终端环境）：

```bash
cd /path/to/your/project
liftgate codex                              # 在当前目录启动交互式 Codex CLI（默认开启 Code Mode：`exec` + `wait`）
liftgate codex --code-mode-only             # 工作区工具通过 Code Mode 执行
liftgate codex --no-code-mode               # 当前会话关闭 Code Mode，恢复直连工具模式（`direct`）
liftgate claude                             # 在当前目录启动交互式 Claude Code（默认注入 `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1`）
liftgate opencode                           # 在当前目录启动交互式 OpenCode TUI（短别名 `lg oc`；默认开启 `@opencode/codemode`）
liftgate opencode --full-code-mode          # 开启 OpenCode 全量 Code Mode（注入 `OPENCODE_FLAGS=full_codemode`）
liftgate opencode --no-code-mode            # 关闭 Code Mode，由 Liftgate `OpenCodeToolProfile` 虚拟化直连全部工具
liftgate omp                                # 在当前目录启动交互式 Oh My Pi TUI（别名 `lg oh-my-pi`；开启双栈 `eval` + `tools.commands`）
liftgate omp --full-code-mode               # 将 MCP Server 直接挂载为 `eval` 全局命名空间（`mcp.evalNamespaces: true`）
liftgate omp --no-code-mode                 # 关闭 `eval`（`PI_PY=0 PI_JS=0`），切换为直连工具调用
liftgate pi                                 # 在当前目录启动交互式 Pi TUI（别名 `lg pi-agent`；默认通过 `--tools +codemode` 开启 QuickJS `codemode`）
liftgate pi --no-code-mode                  # 关闭 Pi `codemode`，切换为直连工具调用
liftgate dsh                                # 启动 DeepSeek Harness 默认 `web` Profile 并开启 PTC TypeScript `run_code`
liftgate dsh headless -p "运行 cargo test"   # 非交互式运行 DeepSeek Harness `headless` Profile
liftgate dsh --no-code-mode                 # 保持 DeepSeek Harness 原生工具注册表而不切换为 PTC `run_code`
liftgate codex exec "运行 cargo test"        # 原生子命令与参数直接透传
liftgate claude --model gemini-4-hydrogen-low -p "总结最近一次提交"
liftgate opencode run "运行 cargo test"      # 非交互式执行单次 OpenCode 任务（支持 `lg oc run -c "..."`）
liftgate omp -p "运行 cargo test"            # 非交互式执行单次 Oh My Pi 打印模式任务

# 原生会话查看、恢复、分叉、Git Worktree 与后台任务管理
lg cx resume                                # 打开 Codex 交互式会话列表（加 `--all` 跨目录查看；兼容别名 `lg cx -r`）
lg cx resume --last -m gemini-3.8-pro-high  # 恢复最近一次会话并切换模型（Liftgate 参数写在前后任意位置均可识别）
lg cx fork --last                           # 基于最近一次 Codex 会话分叉新线程
lg cx agents                                # 打开 Codex Agent 控制中心（`archive`、`unarchive`、`delete`、`queue` 等均原生可用）
lg cx review --uncommitted                  # 通过 Liftgate 执行非交互式代码审查
lg cc -r                                    # 打开 Claude 交互式会话选择器（兼容 `lg cc resume`；按 `Ctrl+A` 查看全部项目）
lg cc -c                                    # 继续当前目录最近一次 Claude 会话（兼容 `lg cc continue`、`lg cc resume --last`）
lg cc fork --last                           # 分叉最近一次 Claude 会话（自动映射 `--continue --fork-session`）
lg cc -w feat-auth                          # 在独立 Git Worktree 中启动 Claude Code
lg cc --bg "重构解析器"                      # 启动后台会话（`lg cc agents`、`attach`、`logs`、`stop`、`rm` 等均原生可用）
lg oc -c                                    # 继续最近一次 OpenCode 会话（兼容 `lg oc continue`、`lg oc resume`）
lg oc -s ses_42                             # 继续或创建指定 ID 的 OpenCode 会话（兼容 `lg oc resume ses_42`）
lg oc models                                # 查看已配置的 Provider 与实时 Antigravity 模型列表
lg oc session list                          # 查看当前项目会话列表（支持 `delete`、`export`、`import`、`web`、`serve`、`acp`）
lg omp -c                                   # 继续最近一次 Oh My Pi 会话（兼容 `lg omp continue`、`lg omp resume --last`）
lg omp -r                                   # 打开 Oh My Pi 交互式会话选择器（兼容 `lg omp resume`、`lg omp resume <ID>`）
lg omp --fork <ID>                          # 基于已有会话分叉新分支
lg omp models agy                           # 查看实时 Antigravity 模型目录（`commit`、`session`、`acp` 等均原生可用）
lg pi -c                                    # 继续最近一次 Pi 会话（兼容 `lg pi continue`、`lg pi resume --last`）
lg pi resume <ID>                           # 打开指定 ID 的 Pi 会话（自动映射 `--session <ID>`；无参数 `lg pi resume` 打开选择器）
lg pi --list-models                         # 查看注册在 Liftgate 临时 `agy` Provider 上的模型列表

# 全平台桌面客户端（适配 Windows MSIX/Squirrel/独立安装、macOS .app、Linux .deb/Flatpak/AppImage）
lg codex-app                                # 短别名 `lg cxa` 或 `lg cx --app`（隔离 CODEX_HOME + --user-data-dir）
lg cxa --gateway-info -P agy                # 查看原生 Gateway 接入参数，刷新模型目录，不启动 App
lg cxa --no-bypass --restart-app            # 仅重启选中的 Liftgate 配置，保留原生沙箱设置
lg codex-app --ephemeral                    # 使用一次性 Codex 历史和 Electron 配置，关闭窗口即自动清除
lg claude-desktop                           # 短别名 `lg cd` 或 `lg cc --desktop`（3P 网关会话注入，退出自动无损还原）
lg claude-desktop --restart-app             # 若 Claude Desktop 已在运行，优雅重启并切入网关
lg claude-desktop --restore                 # 手动立即执行回滚日志恢复（断电/强杀亦会在下次启动自动恢复）
lg wb                                       # `lg workbuddy` 的短别名：以 Liftgate 持久配置目录启动 WorkBuddy（国内版）
lg wba                                      # `lg workbuddy-ai` / `lg wb --build ai` 的短别名：WorkBuddy AI（国际版）
lg wb -P openai --restart                   # 先退出正在运行的 WorkBuddy，再走指定 Provider 路由启动
```

- 若后台网关尚未启动，`liftgate codex`、`liftgate claude`、`liftgate opencode`、`liftgate omp`、`liftgate pi`、`liftgate dsh` 及桌面端命令会自动在后台拉起它。
- **OpenCode（`lg oc` / `lg opencode`）**：通过纯内存环境变量 `OPENCODE_CONFIG_CONTENT` 无损合并注入 `provider.agy` 与实时模型目录（不写入任何项目或全局文件），并在检测到 OpenCode v2（`>= 2.0.0`）时自动附加 `--standalone` 启动私有隔离服务，避免复用到未携带网关配置的后台守护进程。
- **Oh My Pi（`lg omp` / `lg oh-my-pi`）**：在 `~/.liftgate/ephemeral/` 生成一次性 TypeScript Provider 扩展（`pi.registerProvider("agy", ...)`）与 YAML Overlay 并通过 `PI_CONFIG_FILES` 注入（自动继承用户已配置的 `extensions` 列表），全程不触碰 `~/.omp/agent/` 与项目 `.omp/`，进程退出立即清理。
- **Pi（`lg pi` / `lg pi-agent`）**：在 `~/.liftgate/ephemeral/` 生成一次性 TypeScript Provider 扩展并通过 `-e` 加载，网关密钥只以 `LIFTGATE_PI_API_KEY` 注入子进程环境，全程不触碰 `~/.pi/agent/` 与项目 `.pi/`。
  使用 AGY ACP 时，托管扩展可识别其他扩展在请求末尾临时追加、但不保存的隐藏文本，每次最多四条，`context` 和 `context_with_system` 两种钩子都支持。下一次请求不再带这些文本时，网关会核对分支、其余历史和待返回的调用，匹配后继续使用原会话。会话因空闲被回收后也能恢复，网关重启后则不能。用户直接输入的 `[mem-cue]` 没有特殊含义。此功能需要扩展钩子（已在 Pi 1.10.0 和 1.11.0 上测试）和客户端会话标识，仅配置 `models.json` 时沿用常规前缀匹配。
- **DeepSeek Harness（`lg dsh` / `lg deepseek-harness`）**：在 `~/.liftgate/ephemeral/` 生成一次性 Cordis Overlay，以 `--patch <overlay.yml>` 置于 Profile 自身参数之前，网关密钥只放在 `LIFTGATE_DSH_API_KEY` 中，全程不触碰 `$DSH_HOME`（`~/.dsh/`）与项目 `.dsh/`。
- **Codex CLI（`lg cx`）**：在 `resume` 或 `codex agents` 中切换任务时保留历史 thread 的 provider ID；`openai` 和 `agy` 的模型请求都发往 Liftgate。Codex 在 `<state-dir>/codex-cli/` 下的私有目录中运行，每个 Codex 目录与网关地址各用一个。它以你的 `config.toml` 和 `-p` Profile（`[profiles.<name>]` 表或 `<name>.config.toml` 文件）为基础，去掉所有地址与登录相关设置，再写入网关凭据；你在其中信任的项目在多次启动之间保留。历史、skills、rules、agents、plugins、memories 与 `AGENTS.md` 通过链接复用原 Codex 目录，不复制 thread，也不使用原生 Codex 的登录凭据；用 `-c` 覆盖地址或登录设置会被拒绝。Windows 上文件夹以目录联接（junction）链接，无需额外权限；`history.jsonl`、`session_index.jsonl` 与说明文件只在允许创建符号链接时链接（例如启用开发人员模式）。
- 注入的环境变量仅对子进程生效；`~/.liftgate/ephemeral/` 中的临时配置在进程退出时清理。
- **Codex App（`lg cxa`）** 在 `<state-dir>/desktop/sessions/codex-app-default/codex-home` 保留会话与归档。也可以在原有窗口添加自定义网关，详见[两种接入方式](#codex-app)。
- Dashboard 的「接入」页列出各 harness 在网关主机上的数据目录。通过本机回环地址打开网关自带的 Dashboard，同源页面还会展示 Codex CLI 和 Codex App 索引中的最近会话标题。仍在磁盘上的旧目录可以用 `lg cxa --history-profile <ID>` 原地重开。旧版本退出时已经删除的历史无法通过 Liftgate 恢复。
- **Claude Desktop（`lg cd` 或 `lg ccd`）**：修改前先写入原子回滚日志（`~/.liftgate/desktop-journals/`），覆盖标准目录、Windows MSIX `LocalCache` 与 Linux Flatpak 沙箱目录注入临时第三方推理配置（`deploymentMode: "3p"`，指向本地 `/claude-desktop` 路由），后台守护进程监听窗口关闭后自动精准还原原始 `deploymentMode` 与 Profile 列表，同时保留应用在 3P 目录中写入的对话、偏好设置以及新增的 `mcpServers`。
- **WorkBuddy（`lg wb`，WorkBuddy AI 用 `lg wba`）**：以 `WORKBUDDY_CONFIG_DIR` 指向 `<state-dir>/workbuddy/` 下的持久配置目录启动桌面端（按版本、原生目录与网关地址各一份）。原生目录依次取 `WORKBUDDY_CONFIG_DIR`、`CODEBUDDY_CONFIG_DIR`、`~/.workbuddy`（WorkBuddy AI 为 `~/.workbuddy-ai`）；会话记录（`projects/`、`file-history/`）以链接方式共享，原生目录缺少时会建成空目录，让第一次对话就落在你自己的记录里；plans、blobs、agents、plugins、skills、commands 与 `CODEBUDDY.md` 存在后才链接（Windows 上目录使用 junction）；设置、MCP 服务器与审批记录归 Liftgate 目录所有。`models.json` 把网关模型写成指向 `/l/workbuddy/<launch>/v1/responses` 的 OpenAI Responses 条目，上下文长度、输出上限与推理强度取自网关目录；你自己添加的条目，以及你在 Liftgate 条目里改过的输出上限或默认推理强度，下次启动都会保留。Liftgate 只在 WorkBuddy 未运行时写入该文件：已在运行的 WorkBuddy 不会被打断，除非传入 `--restart`。每个 WorkBuddy 对话（`X-Conversation-ID`）是 `workbuddy` Harness 下的独立会话。除这两个空的会话记录目录外，`lg wb` 绝不写入 `~/.workbuddy` / `~/.workbuddy-ai`（只有下文的 `lg config workbuddy` 会写），Liftgate 也绝不读取 CodeBuddy 凭据（`workbuddy-desktop*.info`）。应用不在标准安装位置时，用 `--workbuddy-bin <PATH>`（或 `WORKBUDDY_BIN`，WorkBuddy AI 用 `WORKBUDDY_AI_BIN`）指定。
- Codex CLI 与 Claude Code 默认开启全自动免确认模式（Codex CLI 传 `--dangerously-bypass-approvals-and-sandbox`，Claude Code 传 `--dangerously-skip-permissions`）；加 `--no-bypass`（或显式传入权限/沙箱参数）即可保留常规权限确认。
- 原生子命令与选项无需额外写 `--`：本地管理/查询类子命令（如 `lg cx queue|archive|delete|mcp|plugin|features|-V`、`lg cx resume --help`、`lg cc logs|attach|stop|rm|mcp|plugin|purge|-v`、`lg cc agents --json`）会保持原生子命令位置并直接离线秒开（无需拉起网关）；Liftgate 自身参数（`-m`、`--no-bypass`、`--no-code-mode`、`--code-mode-only` 等）放在原生子命令前或后均可识别。如需完全禁用别名转换并原样透传参数（如查看完整原生帮助 `lg cx -- --help` / `lg cc -- --help`），显式加上 `--` 即可。

### 在对话中生图

用 `lg agy login` 登录后，任选一条命令开启新对话。

```bash
lg cx -P agy                         # Codex CLI
lg cxa -P agy                        # Codex App
lg cd -P agy                         # Claude Desktop 的 Cowork 模式
lg wba -P agy                        # WorkBuddy AI，国内版用 lg wb
lg cc -P grok --image-provider agy   # 用 Grok 对话，单独交给 agy 画图
```

试试说“画一个 512×512 的红色折纸鹤图标，背景透明，输出 PNG”。想继续修改时，可以说“把刚才的文件作为参考图，改成蓝色，保留构图”。工具会返回图片，并在运行客户端的机器上保存到 `<state-dir>/images/`。使用远端网关时，提示词和参考图像素会发送给所选网关及 provider。

生图默认沿用本次启动的路由，可用 `--image-provider` 或 `LIFTGATE_IMAGE_PROVIDER` 单独指定。每张图都会消耗额度，审批沿用客户端设置。已打开的 Codex App 如果看不到工具，先保存工作，再用 `lg cxa -P agy --restart-app` 重启。

首次使用 WorkBuddy 时，先在 **Connectors → Custom connectors** 中确认信任 `liftgate_images`，再新建任务。各客户端的图片展示方式、手动接入 MCP 和关闭方法见[生图工具](harness-tools.zh-CN.md#生图工具)。完整参数和默认值见[图片 API](api.md#images)。

### Codex App

**在原有窗口保留现有会话。** 运行 `lg cxa --gateway-info -P agy`（也可用 `lg cx --app --gateway-info`），按[官方接入说明](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway?gateway-auth=api-key)在 Settings → Model Providers & Gateways → Add → Gateway or custom provider 填入名称与 Base URL。地址包含 `/v1` 和所选路由，例如 `http://127.0.0.1:8787/p/agy/v1`。不要复制某次启动专用的 `/l/codex/…` 地址。切换默认提供商后新建对话验证，已存在的会话可能仍沿用原提供商。

- 免密回环入口选 None。需要 API Key 时选 Environment Variable，填变量名 `AGY_GATEWAY_API_KEY`，并确保启动 App 的进程能读取该变量。不要将密钥写进 URL、命令行或 TOML。通过 HTTPS 配对的远端请直接使用下方启动器，机器登录密钥不能用作模型 API Key。
- **本机网关**　运行 `lg cxa --local --gateway-info -P grok-acp`，把输出中的 `model_catalog_url` 行放进对应提供商已有的 `[model_providers.<id>]` 表。比如 `base_url` 是 `http://127.0.0.1:8787/p/grok-acp/v1`，目录可用 `model_catalog_url = "http://127.0.0.1:8787/p/grok-acp/v1/codex-models"`。命令输出的 URL 还会保留默认模型和工具模式。协议、主机、端口和提供商路径均应一致。只对选定的提供商生效。
- **使用推理 API Key 的 HTTPS 网关**　填写不带查询参数的 HTTPS Base URL 后，新版 Codex 能[自动发现模型](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/model-provider/src/models_endpoint.rs#L87-L108)。从 0.3.50 起，Liftgate 对带 `client_version` 的 `GET /v1/models` 同时返回常规模型列表和包含 Effort 的 Codex 目录。自动发现的响应若超过 [Codex 的 1 MiB 上限](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/model-provider/src/models_endpoint.rs#L285-L295)，可在对应提供商表里指定同一路由下以 `/codex-models` 结尾的 `model_catalog_url`。已配对的远端和 SSH 连接仍用 `lg cxa --remote`。
- **文件兼容方式**　旧版客户端可将 `model_catalog_json` 行放在第一个 TOML 表之前。该静态目录影响整个配置，[优先于目录 URL](https://learn.chatgpt.com/docs/enterprise/connect-to-a-gateway?gateway-auth=api-key#configure-your-model-catalog)。模型变化时重跑命令。切换到动态发现前请移除这个文件设置。网关刚启动时若只看到备用列表，等提供商就绪后再刷新。修改配置后重启 Codex。命令本身只在 Liftgate 状态目录下保存目录文件，不改写原生 Codex 配置。
- Codex [默认使用缓存搜索](https://developers.openai.com/codex/config-basic/#web-search)，普通文本请求也可能带上这个工具。Antigravity 等路由不支持缓存搜索时，可在 `config.toml` 顶层设置 `web_search = "disabled"`。只有需要实时联网搜索时才选 `"live"`。共享配置文件的其他配置也可能继承这个设置。内置浏览器和 Computer Use 是独立的桌面工具。
- `lg cxa` 和 `lg cx` 生成的独立配置会保留你明确设置的搜索模式。源配置未指定时，沿用 Liftgate 的实时搜索默认值。当网关无法满足缓存搜索限制时，会在推理前拒绝该请求并提示如何处理。

**和原来的登录窗口并行使用。** 在项目目录运行以下任一命令。

```sh
lg cxa                          # 首次启动，之后回到同一个 Liftgate 实例
lg cxa ../another-project       # 在这个实例里打开另一个项目
lg cxa --local                  # 切回本机网关
lg cxa --remote sg              # 已配对的远端名称，也可填地址
lg cxa --remote ssh://workbox   # 通过 OpenSSH 访问远端回环地址的 8787 端口
lg cxa --resume THREAD_UUID     # 按 ID 重新打开该配置中的历史会话
```

首次启动使用已配置的默认网关。窗口运行期间，直接执行 `lg cxa` 会保留当前网关。显式切换后，所有打开的会话从下一次请求开始走新网关，已经开始的流式响应仍在原网关完成。启动参数不会改写全局选择。HTTPS 配置见[远端配对](remote.zh-CN.md)。

SSH 连接使用非交互式认证并验证主机密钥。可以在私有文件 `~/.liftgate/desktop/ssh/workbox.conf` 中设置 `Host workbox`、`HostName`、`User` 和 `IdentityFile`，之后可简写为 `--remote workbox`。已配对的同名网关优先。启动器按请求通过 SSH 转发，无需开放公网端口。

启动器隔离 `CODEX_HOME`、SQLite 和 Electron 数据，支持 macOS 上名为 `ChatGPT.app` 的新版应用。同一份 Liftgate 配置在本机、远端及重启后共用项目、会话和归档。原账号登录和历史记录独立保留。App 拿到的是临时回环令牌，退出时由监控进程清理令牌、临时路由和生成的配置。更改程序路径或工具模式时可用 `--restart-app`，重启范围限于所选 Liftgate 实例。`--ephemeral` 用于一次性窗口。

在 macOS 上，目录变化时启动器会请求内置 App Server 刷新模型菜单。官方 CLI 仍由 App 直接启动，负责桌面工具和审批。Unix 上也可以在启动时用 `--codex-bin` 指定自定义 CLI。若菜单仍显示旧目录，等当前回复完成后运行 `lg cxa --restart-app`。Windows 上也可以用这条命令刷新。

**先选模型，再选 Effort。** Codex App 和 CLI 共用模型目录。比如 Hydrogen 提供全部四档时只显示一项，可选 Low 到 XHigh。Carbon 只有三档时最高显示 High。旧会话和 `-m` 仍能用带档位的旧 ID。共享目录会用 `@实例名` 区分不同来源，避免选错同名模型。其他 API 客户端仍可使用 `/v1/models` 返回的原始 ID。

使用 [Grok Build](https://github.com/xai-org/grok-build) 时，请在网关主机上通过官方 CLI 登录，运行 `lg provider test grok-acp` 获取账号目录。`lg cxa -P grok-acp` 只使用这个实例。需要同时选择多个来源时，使用包含这些实例的共享路由。可以用 `lg cxs models --refresh` 刷新正在运行的 App 菜单，保持网关不变。

开启优化后，新建 Grok ACP 会话的首条请求会标明哪些工具属于 Codex 工作区。工具名称和可用参数来自当前注册的 MCP 目录，帮助模型区分客户端和宿主工具。这条说明不提供进程隔离。在**总览**中可以查看实际到达 Codex 的工具调用。混合模式下，单条命令可以直连 `exec_command`。

- **Grok Build**　读取每个模型的上下文窗口、可选档位和默认档位。比如账号目录为 Grok 4.7 提供 Low 到 XHigh，为 Grok 4.5 提供 Low 到 High，两个模型就会分别显示对应的选项。固定档位的模型无需选择 Effort。
- **CodeBuddy**　按模型的 ACP `effortOptions` 选择。切换模型后读取更新的思考档位。没有指定默认值时，优先使用支持的 High。
- **Pi 和 Oh My Pi**　[Pi](https://github.com/earendil-works/pi/blob/v1.10.0/packages/ai/src/models.ts#L1316-L1329) 把 `off` 映射到 Codex 的 `none`，过滤禁用的档位。Oh My Pi 使用各模型的 `thinking` 列表或 RPC 提供的档位和默认值。CLI 明确提示未登录时，菜单会移除不可用模型。

已验证的 Codex App Server 订阅实例会在网关启动及执行 `lg provider test` 时，通过官方 CLI 的 `model/list` 获取可见模型、可选档位和默认值。查询失败时保留本次运行中最后一次成功的结果，冷启动时回退到内置预设。API Key 实例使用自己的配置。可用 `codex_efforts` 在支持的范围内指定偏好档位。

使用原生推理字段的模型会按具体模型和接入方式提供档位。同一模型在 [Responses API](https://developers.openai.com/api/docs/guides/reasoning) 与 Codex App Server 中可选的档位可能不同。兼容服务如有自己的限制，可以在网关主机的 `providers.json` 中为对应的 OpenAI Responses 或 Codex App Server 实例添加 `codex_efforts`。键名是上游模型原始 ID，首项是默认值，空数组会关闭该模型的档位选择。

```json
{
  "codex_efforts": {
    "my-model": ["medium", "low", "high"],
    "fixed-model": []
  }
}
```

只填写服务实际支持的档位。网关可识别 `none`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`、`ultra` 和 `persistent`。已标记 `supports_reasoning: false` 的模型仍会关闭选择。修改后重新指定网关可刷新目录。

使用[内置浏览器](https://learn.chatgpt.com/docs/browser)时，先在桌面窗口中打开目标聊天。要在 macOS 操作其他应用，请检查 Settings → Computer use → Any App 以及系统辅助功能、屏幕录制权限，详见 [Computer Use](https://learn.chatgpt.com/docs/computer-use)。持久配置会记住内置浏览器和电脑操作插件的启用开关，原配置中的显式设置优先。新授予的网站和应用权限不会写入这些开关。工具结果和截图会随请求发给网关及模型提供商，请使用可信端点。

**选择权限**　全新启动 `lg cxa` 时默认使用[完全访问](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/utils/approval-presets/src/lib.rs#L50-L61)。`approval_policy = "never"` 配合不受工作区限制的文件与网络访问，意味着 Codex 可以直接操作项目之外的文件。请只连接可信的提供商。原登录窗口保留自己的权限设置。

- `lg cxa --approve-for-me` 使用“帮我批准”，启用工作区可写沙箱、`approval_policy = "on-request"` 和 `approvals_reviewer = "auto_review"`。由 [Codex](https://learn.chatgpt.com/docs/config-file/config-reference) 判断哪些操作需要审核。Guardian 使用独立会话，保留选定的审核模型和推理强度，可以拒绝请求或交给用户判断。只对一次 CLI 会话启用可用 `lg cx --approve-for-me`。
- `lg cxa --full-access --restart-app` 把 Liftgate 实例切回完全访问。`lg cxa --no-bypass --restart-app` 继承配置里的沙箱和审批策略。请先保存进行中的工作。复用现有窗口、切换网关时保留当前模式。彻底退出后，若要再次启用“帮我批准”，启动时加 `--approve-for-me`。
- App 可以单独为线程选择权限。组织要求、浏览器、桌面应用和操作系统权限继续生效。会话工具使用 Codex 原生 MCP 审批规则。收到对侧消息后唤起已关闭的 Liftgate 窗口时，沿用配置中的权限策略。
- 在 Windows 上，以完全访问启动时会在 Liftgate 配置里写入 `windows.sandbox = "unelevated"`。沙箱就绪之前 App 会关闭完全访问，而这个模式下又装不上 elevated 沙箱。在该窗口里切到沙箱模式的线程会使用 unelevated 沙箱。`--approve-for-me` 和 `--no-bypass` 保留你配置里的沙箱，App 可能会要求先完成 Windows 设置。你自己的 Codex 配置不会改动。

### 两个 Codex 窗口互通

`lg cxs` 连接这台电脑上原登录的 Codex（`native`）和默认的 `lg cxa` 实例（`liftgate`）。先各启动一次。只在终端操作时可直接运行查询、续聊和发送命令。若希望两个窗口里的模型也能使用这些工具，用已安装的 `lg` 运行一次 `lg cxs link`。它会在原 Codex 配置里添加一个 MCP 服务。正在运行的 Liftgate 窗口可以直接更新这项配置。配对后在两边各开一个新聊天。

```sh
lg cxs link
lg cxa --remote sg --approve-for-me  # 换成自己的远端名，或使用 --local
lg cxs list --side native --search '发布'
lg cxs read THREAD_UUID --limit 3
lg cxs list --parent THREAD_UUID
lg cxs read AGENT_UUID
lg cxs continue THREAD_UUID
lg cxs open THREAD_UUID
printf '%s' '哪些检查已经通过？' | lg cxs send THREAD_UUID --wait 60
lg cxs status THREAD_UUID MESSAGE_UUID
```

新配对允许两边的模型发送消息和续接指定会话，无需为这两项操作再次点批准。消息可以在接收方启动新一轮对话。请只连接可信的账号和模型提供商。重复运行 `link` 会保留现有选择，0.3.44 的旧配对仍使用 Codex 审批。用 `lg cxs link --approvals direct` 开启直通，或用 `lg cxs link --approvals codex` 改回跟随 Codex 权限。检查返回的 `managedRefresh`。显示 `updated` 或 `current` 时用新聊天即可。显示 `nextLaunch` 时启动 Liftgate 窗口，或等待它完成启动后重试。显示 `deferred` 时检查同名配置冲突再重试。

- **原地打开或跨实例续聊**　`open` 回到原会话。`continue` 把已完成轮次的用户和助手文本带到另一边，在新线程中使用接收方的登录、模型和权限。重复执行会回到已有分支。两边后续的变化独立保存。加 `--fresh` 可以重新取最新历史，加 `--last 5` 会只取最近五轮新建分支。
- **确认送达**　`send` 从标准输入读取消息，排入目标原会话。加 `--queue-only` 可避免切换窗口。休眠中的会话可能要等下次打开才处理。保留 `messageId`，用 `status` 核对进度，再用 `read` 查看回复。`queued` 表示已排队，`delivered` 表示已进入会话，都不代表回复已经完成。
- **查看原生子代理**　从 0.3.48 起，`list --parent` 列出直接子代理、模型和 Effort。0.3.49 起，用 `read` 和返回的子代理 ID 即可读取可见对话。工具会核对父会话是否属于当前账号。尚未列出该子代理、很久没查询或使用 0.3.48 时，加 `--parent THREAD_UUID` 指定父会话。传入的父会话必须精确匹配。查询更深一层时用子代理的 ID 作父会话。配对后可直接说“查一下刚才那个 Liftgate 任务调用了哪些子代理，核对模型、档位和最终答复”。如需继续指挥，让原父会话向子代理发送消息或追问。
- **控制访问**　[跨实例工具及限制](harness-tools.zh-CN.md#跨实例会话)说明对侧模型可以看到什么。续接的历史和工具结果可能发送到接收方的模型提供商。`lg cxs unlink` 可撤销 MCP 连接。已有会话和发过的消息会保留。

### 在订阅窗口里指定 Liftgate 模型执行任务

在原窗口保留 ChatGPT 订阅。启动器和网关都需要 0.3.47 或更高版本。在项目目录中运行以下命令一次。使用远端时把 `sg` 换成已配对的主机名，本机则使用 `lg cxa --local .`。

```sh
lg cxa --remote sg .
lg cxs link --approvals delegate
lg cxs models --refresh --provider grok-acp
```

在原窗口新开聊天，试试“用 Liftgate 的 Grok Build，模型 grok-4.7，Effort 选 Low。让它独立审查当前改动，只报告问题。等它回复后总结。”原窗口的[原生子代理继承父会话的提供商](https://github.com/openai/codex/blob/rust-v0.179.0-alpha.5.1/codex-rs/core/src/tools/handlers/multi_agents_tests.rs#L989-L1040)。指定 Liftgate 时，配对工具在托管实例里开一个可继续、可收发消息的独立会话。托管窗口里的原生子代理可以在共享目录内选择模型和档位。

任务使用发送者的工作目录和**托管实例的权限**。完全访问允许在本机执行命令和修改文件。提供商可以收到任务内容、项目指令和代理读取的上下文。工具不会自动复制父会话历史。需要浏览器、桌面交互或人工授权时，打开托管窗口里的目标会话继续。

也可从终端直接指定模型，无需启用 MCP 委派。任务从标准输入读取。通过 `--cwd` 可指定其他项目目录。

```sh
lg cxs models --search carbon
printf '%s\n' '审查当前改动，只报告问题，不修改文件。' |
  lg cxs start --provider grok-acp --model grok-4.7 --effort low --wait 60
lg cxs wait THREAD_ID MESSAGE_ID --timeout 60
lg cxs open THREAD_ID
```

- 省略 `--effort` 时采用模型默认值。用 `--provider` 或菜单中的 `@实例名` 区分同名模型。后台任务只接受归属明确的可见模型。指定的实例离开路由时，网关会拒绝请求。
- `--wait` 控制终端等待时间。退出终端后任务可以继续，切换窗口所连的网关也不会改变该任务的目标。任务内的原生子代理共用指定的提供商。要混用不同提供商，可以分开委派，或在共享模型目录的 Liftgate 窗口中使用原生子代理。超时后凭 `threadId` 和 `messageId` 再查，避免重复创建任务。
- `lg cxs link --approvals direct` 关闭新的委派，保留消息和续聊功能。`lg cxs unlink` 解除配对。已提交的任务继续执行。

## Provider（`lg provider`、`-P`）

所有启动器默认使用默认 Provider；如需为单个会话指定，使用 `-P/--provider <id>[@optimized|passthrough]`
（可再配合 `--opt <mode>`）。小写 `-p` 始终原样传给 Harness。

```bash
lg provider                      # 查看 Provider、就绪状态与默认项（★）
lg provider login openai         # 隐藏输入保存密钥并测试连通
lg cx -P openai                  # 本次 Codex 会话走 OpenAI
lg cc -P anthropic@passthrough   # Claude Code 走 Anthropic，上下文原样透传
lg oc --opt passthrough          # 使用默认 Provider，网关不做改写
lg provider use anthropic        # 设为新会话的默认 Provider
```

SDK 通过 `/p/<id>` 形式的 base URL 固定 Provider（如 `http://127.0.0.1:8787/p/openai/v1`）。
内置 Provider、自定义端点、凭据、路由规则与优化模式详见 [Provider 指南](providers.zh-CN.md)。

## 上下文窗口与单轮预算

推荐通过 `lg cx` 或 `lg cc` 读取运行中网关的上下文策略。Liftgate 采用纯单轮 `session/prompt` 配合热 ACP 会话复用，由客户端提前触发压缩，不插入任何后台重放或合成预灌回合：

| 模型系列 | 声明窗口 | 自动压缩阈值 |
| --- | --- | --- |
| Gemini | 500,000 | 425,000 |
| Claude | 200,000 | 170,000 |
| GPT-OSS | 128,000 | 110,000 |

实测上游 `agy acp` 在 Gemini 会话达到 `524,288` token（`1,048,576` `usage_update` 窗口的 `50%`）时会立即在轮末触发内部自动摘要压缩；将客户端窗口设为 `500,000 / 425,000` 可在上游清栈前稳妥在热会话上完成客户端 `/compact`。Codex 按模型目录读取配置；Claude Code 使用逐模型 `modelSettings.autoCompactWindow`（需 v2.1.288 或更新版本）。多个 Claude 模型（或启动时选用的模型）映射到同一个 Claude canonical 名称时取较小阈值，因此可能早于表中数值压缩。其他厂商的模型始终使用自己的阈值，启动时选用或中途用 `/model` 切换都一样。参考[Claude 官方上下文配置](https://code.claude.com/docs/en/model-config#context-window-and-auto-compaction)。

每次 ACP `session/prompt` 有 `176,000` 字节的单轮文本预算（留有安全余量，低于上游单轮 `191,579` 字节的截断边界）。当任何工具调用输出、单轮输入、系统指令、工具 Schema、冷历史归档或 `web_fetch` 网页内容发生截断或省略时，Liftgate 都会先将 100% 原始无损内容原子落盘到 `~/.liftgate/spills/`，再按水位线分配算法仅对超长块做按行对齐的首尾保留中间截断（保留约 55% 开头与 45% 结尾），并在省略提示中精确附带本地文件路径与省略行号范围以便客户端工具按需读取，同时保持同轮其它小工具输出完整无损、不影响后续轮次的 `SessionPool` 热会话前缀命中。真正发生上下文窗口溢出时，网关会返回客户端标准可自动触发压缩的错误格式（Codex 为 `context_length_exceeded`，Claude Code 为 `prompt is too long: N tokens > M maximum`）。客户端 `/compact` 会优先复用匹配的热会话完成总结，再释放旧会话。

## 混合本地回环 MCP 工具挂起桥接

默认情况下（`--mcp-tool-bridge`、`AGY_MCP_TOOL_BRIDGE=true` 或 `~/.liftgate/settings.json` 中的 `mcp_tool_bridge: true`），Liftgate 会在本地仅绑定 `127.0.0.1` 的受鉴权回环 HTTP MCP 服务（每会话独立 256-bit 随机令牌），以严格契合 `agy acp` 50 工具 Eager 上限的安全预算（`<= 24` 个原生 MCP 槽位）挂载客户端工具，确保 `exec`、`exec_command`、`Bash` 等大体积核心编程工具 100% 保留在 Eager 原生声明中：

- **单次 `session/prompt` 挂起原生续接**：模型调用桥接工具时，网关挂起当前 `session/prompt` 回环调用并立即向客户端流式返回标准 OpenAI `function_call` / `custom_tool_call` 或 Anthropic `tool_use`；下一轮客户端携带工具结果返回时（无论使用有状态 `previous_response_id` 还是无状态全量 `input` / `messages` 数组），直接唤醒挂起通道继续推理，使多步工具链始终驻留在同一 `session/prompt` 内，稳定保持 ~93%+ 的上游 Prompt KV 缓存命中率并彻底消除跨轮副本分片掉缓存与 XML 幻觉。
- **自适应命名空间聚合 Hub 与 0-RTT 内存检索（`search_client_tools`）**：轻量会话（`<= 20` 个工具且总定义体积 `<= 22 KiB`）保持 1:1 全量直通；当挂载大规模连接器（如 128+ 个 GitHub / TUI / 多智能体工具）时，核心编程工具（`exec`、`wait`、`REPL`、`exec_command`、`write_stdin`、`Bash`、`Read`、`Edit` 等）保持 1:1 原生直通，其余同源工具族自动折叠为 `ns__<namespace>` 聚合入口 + `call_client_tool` 通用分发器，并配合网关内存级 `< 0.1ms` 零客户端往返检索 `search_client_tools` 与必填参数预检自愈（详见 [MCP 工具虚拟化设计](mcp-tool-virtualization.md)）。
- **客户端工具通道**。`agy` 默认通过 MCP 挂载函数工具和 `apply_patch` 等自定义工具。中途新增的连接器会更新到当前会话的路由表。关闭 MCP 桥接或本地监听不可用时，带客户端工具的请求才会回退到 XML。在等待工具结果时按 `Esc`、发送新消息、切换模型或触发 `/compact`，网关会通过 `session/cancel` 退出挂起状态。
- **切换桥接方式**。启动时可通过 `--no-mcp-tool-bridge` 或 `AGY_MCP_TOOL_BRIDGE=false` 关闭 `agy` 的 MCP 桥接。运行中可在 `lg top` 按 `b`、在 Web 监控面板的「会话池设置」中切换，或调用 `POST /api/telemetry/mcp-tool-bridge`。CodeBuddy 始终使用 MCP。Grok Bot 使用独立的桌面 MCP 插件，当前会话未挂载插件时会回退到 XML。Gemini App 始终使用 XML。

### 由客户端处理工作区操作

内置 `agy` 实例默认使用 `--agy-client-workspace auto`。新建会话时，Liftgate 会检查客户端声明的工具。如果客户端同时提供终端和文件编辑或补丁工具，网关会通过[自定义主智能体](https://antigravity.google/docs/subagents/)把工作区操作交给客户端，由客户端执行权限检查。直连工具和 Code Mode 中明确声明的工具都可以。工具不全或使用透传模式时，改用一个通用智能体。这两个智能体在网关主机上都没有自己的工具。agy 太旧、不支持这两个智能体时，Liftgate 不会使用它，并会报错提示运行 `lg agy update`。

不同客户端可以共用同一网关。续轮即使省略工具列表，也会沿用原会话的选择。其他 `agy` 实例保留各自的启动设置。Code Mode 可独立开关。

| `lg start`、`lg serve` 或 `lg restart` 参数 | 内置实例行为 |
| --- | --- |
| `--agy-client-workspace auto` | 按新会话的工具声明自动选择 |
| `--agy-client-workspace true` 或只写参数名 | 强制所有会话使用客户端工作区 |
| `--agy-client-workspace false` | 始终使用通用智能体 |

普通重启会保留原设置，包括旧版保存的布尔值。已有后台服务可运行 `lg restart --agy-client-workspace auto` 恢复自动选择。切换到不兼容的配置后会新建 ACP 会话。智能体只写在 Liftgate 自己的 `~/.liftgate/agy-sessions/` 里，不修改项目和全局配置。

## 快捷生成本地或全局配置文件（`liftgate config`）

如果你希望直接输入裸命令 `claude`、`codex`、`opencode`、`omp`、`pi` 或 `dsh` 使用网关，可用 `liftgate config`（别名 `liftgate setup`）一键生成或无损合并本地/全局配置文件：

```bash
liftgate config                     # 在当前项目无损同步 .claude、.codex、opencode.json、.omp、.pi 与 .dsh
liftgate config claude --global     # 无损合并到全局 ~/.claude/settings.json
liftgate config codex --global      # 无损合并 [model_providers.agy] 与模型目录到全局 ~/.codex/
liftgate config opencode --global   # 无损合并 provider.agy 到全局 ~/.config/opencode/opencode.json（短别名 `oc`）
liftgate config omp --global        # 无损合并 providers.agy 与 modelRoles 到全局 ~/.omp/agent/{models.yml,config.yml}
liftgate config pi --global         # 无损合并 providers.agy 与 defaultProvider 到全局 ~/.pi/agent/{models.json,settings.json}
liftgate config dsh --global        # 无损合并 llm-pi-ai-liftgate 到 ~/.dsh/cordis.patch.yml 与 0600 权限 ~/.dsh/.credentials.yaml
liftgate config --print             # 仅在终端预览将生成的配置内容，不写盘
liftgate config --uninstall         # 精准清理 Liftgate 写入的配置项（加 --global 清理全局）
```

合并时会完整保留用户原有的无关配置（如 `mcpServers`、`hooks`、`[mcp_servers.*]`、`[projects.*]`、自定义环境变量等），并在首次修改已有文件前自动备份为 `*.liftgate.bak`。

## Codex CLI

推荐使用 `lg cx` 自动配置。手动接入时，**1. 导出模型目录**，让 Codex 的 `/model` 获取正确的逐模型窗口与压缩策略：

```bash
mkdir -p ~/.codex
curl -fsS "http://127.0.0.1:8787/v1/codex-models?default_model=gemini-4-carbon-high" -o ~/.codex/agy-models.json
```

```powershell
New-Item -ItemType Directory -Force -Path "$HOME\.codex" | Out-Null
Invoke-WebRequest "http://127.0.0.1:8787/v1/codex-models?default_model=gemini-4-carbon-high" -OutFile "$HOME\.codex\agy-models.json"
```

**2. 添加 Provider**，编辑 `~/.codex/config.toml`（Windows 为 `%USERPROFILE%\.codex\config.toml`）：

```toml
model = "gemini-4-carbon-high"
model_provider = "agy"
# 第一步导出的绝对路径；Windows 请用正斜杠，如 "C:/Users/你的用户名/.codex/agy-models.json"
model_catalog_json = "/Users/你的用户名/.codex/agy-models.json"
web_search = "live"

[model_providers.agy]
name = "Liftgate"
base_url = "http://127.0.0.1:8787/v1"
wire_api = "responses"
# 若网关以 --api-key <密钥> 启动，取消下一行注释并设置环境变量 AGY_GATEWAY_API_KEY=<密钥>：
# env_key = "AGY_GATEWAY_API_KEY"
```

**3. 运行 `codex`。** 如果终端开启了 HTTP 代理，先让本地回环地址绕过代理：`export NO_PROXY="127.0.0.1,localhost,::1"`。

迁移已有配置时，删除旧的统一 `model_context_window` / `model_auto_compact_token_limit` 覆盖值，或重新执行 `lg config codex --global` 更新托管配置项。新版模型目录的 `max_context_window` 也会在当前 Codex 版本中限制旧全局覆盖；旧客户端可能不支持此上限，仍建议清理残留覆盖。导出的模型目录应与网关当前模式保持一致。

**CLI 和 App 的 Code Mode。** `lg cx` 和新建的 `lg cxa` 配置默认使用混合模式。可用 `--code-mode` 显式选择混合模式，用 `--code-mode-only` 让工作区工具通过 JavaScript 执行，或用 `--no-code-mode` 直连工具。严格模式下，Codex 仍可能单独提供协作等宿主工具。手动配置时，可将 `-c features.code_mode=true` 与 `/v1/codex-models?tool_mode=code_mode` 搭配使用。

开启 Code Mode 增强时，Liftgate 会核对 Codex 在 `exec` 中实际声明的方法。同一个单元可以并行读取多处内容、先搜索再按结果定位，或在检查时同步计划。单条命令、长时间构建、交互式终端和补丁也可以使用现有的直连工具。计划更新仍受当前模式和工具权限限制。同时提供 `image` 和 `tools.view_image` 时，渲染成功后可在同一个单元里通过绝对路径查看画面，核对实际效果。

通过本地回环 MCP 桥接时，模型可以用一次 `exec` 同时读取定义和调用方。提交补丁时可以只传 `patch`，也可以附带本地检查。Codex 确认修改成功后才会开始检查。如果检查返回了会话 ID，可以用 `write_stdin` 传入空字符串，继续等到拿到退出码。每批最多接收 12 条命令，同时最多发起 6 个调用。有先后依赖的步骤应写在同一条命令里，例如先格式化再编译，避免两个进程同时读写同一份源码。审批和沙箱仍由客户端负责。详见[批量命令](mcp-tool-virtualization.md#codex-command-batches)。

开启 Code Mode 增强后，网关可在转发前指出 MCP 函数参数有误的具体路径，例如 `arguments.plan[1].status`。长输出预览优先展示报错及其原始行号，也可以保留简短的结果字段。回读区间会包含在预览边界处被截断的行。整批搜索或带行号的读取成功后，预览可以把连续匹配的同一文件名放在这组结果上方。另存的结果保留原始路径和行号。

读取大文件时，先筛选所需内容，再用独立的 `text()` 输出每个片段。启用溢出存储后，网关会尽量完整保留短结果，将剩余空间分配给长结果。需要查看全文时，同一个单元只需一份 `read_context_spill` 引用。网关只能找回 Codex 实际发送的内容。详见[输出预算](mcp-tool-virtualization.md#codex-cell-output)。

**在 Codex App 和 CLI 中查看进度。** 默认情况下，模型自行决定是否发送开场消息以及如何完成任务。客户端指令和你要求的输出格式仍然有效。当前模式允许使用 `update_plan` 时，Codex 可以显示原生计划。

等待外部任务时，模型可以用 `clock.sleep` 暂停，并在应用提供 `update_up_next` 时显示下一次检查的安排。已有命令进程用 `write_stdin` 加原会话 ID 和 `chars=""` 查询。暂停的 JavaScript 单元用 `wait` 和原单元 ID 继续。

在 agy 交互会话中，如果距上次对话进展或提醒已满一分钟，网关可在工作区操作完成时附上一条提醒，请模型在有变化时告诉你。原生休眠、仍在运行的命令和等待续接的代码单元会跳过提醒。在对应请求的**系统提示词 → 长任务进度提醒**中可以查看原文。

## Claude Code

推荐使用 `lg cc` 获取逐模型设置。下列手工示例对所有模型采用保守的 110k 自动压缩窗口，仅作用于当前终端：

```bash
export ANTHROPIC_BASE_URL="http://127.0.0.1:8787"
export ANTHROPIC_AUTH_TOKEN="local-agy"
export ANTHROPIC_MODEL="gemini-4-carbon-high"
export ANTHROPIC_SMALL_FAST_MODEL="gemini-4-hydrogen-low"
export CLAUDE_CODE_AUTO_COMPACT_WINDOW="110000"
export NO_PROXY="127.0.0.1,localhost,::1"
claude
```

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:8787"
$env:ANTHROPIC_AUTH_TOKEN = "local-agy"
$env:ANTHROPIC_MODEL = "gemini-4-carbon-high"
$env:ANTHROPIC_SMALL_FAST_MODEL = "gemini-4-hydrogen-low"
$env:CLAUDE_CODE_AUTO_COMPACT_WINDOW = "110000"
$env:NO_PROXY = "127.0.0.1,localhost,::1"
claude
```

或者持久化到 `~/.claude/settings.json`（或项目级 `.claude/settings.local.json`）：

```json
{
  "model": "gemini-4-carbon-high",
  "env": {
    "ANTHROPIC_BASE_URL": "http://127.0.0.1:8787",
    "ANTHROPIC_AUTH_TOKEN": "local-agy",
    "ANTHROPIC_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_SMALL_FAST_MODEL": "gemini-4-hydrogen-low",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "110000",
    "NO_PROXY": "127.0.0.1,localhost,::1"
  }
}
```

网关未设置 `--api-key` 时，任意非空的 `ANTHROPIC_AUTH_TOKEN` 都能通过 Claude Code 的本地检查；设置了 `--api-key <密钥>` 时，请填对应密钥。

> **关于 Claude Code Mode（`REPL`）的说明**：Liftgate 的 `/v1/messages` 协议层已完整适配 `REPL` 沙箱工具定义保留与引号容错解析、`claude-fable-*` 模型族映射、`container` / `allowed_callers` / `caller` 字段以及 Auto Mode 代码审查分类器分流。但需要注意：Claude Code 官方客户端（`v2.1.323+`）目前在本地硬性限制了设置 `ANTHROPIC_BASE_URL` 或 `ANTHROPIC_AUTH_TOKEN` 时不启用客户端 Code Mode（详见[官方文档](https://code.claude.com/docs/en/code-mode)）；待上游放开自定义网关限制后即可直接无缝使用。

## OpenCode

推荐使用 `lg oc`（`liftgate opencode`）零副作用自动配置（同时兼容 OpenCode v1.x 与 OpenCode v2.x），或执行 `lg config opencode --global` 无损写入全局 `~/.config/opencode/opencode.json`（自动识别 `OPENCODE_CONFIG_DIR` 与 `XDG_CONFIG_HOME`）。

若需手工配置，编辑 `~/.config/opencode/opencode.json`（或项目根目录 `./opencode.json`）：

```json
{
  "$schema": "https://opencode.ai/config.json",
  "model": "agy/gemini-4-carbon-high",
  "small_model": "agy/gemini-4-hydrogen-low",
  "experimental": {
    "full_codemode": true
  },
  "provider": {
    "agy": {
      "npm": "@ai-sdk/anthropic",
      "name": "Antigravity (Liftgate)",
      "options": {
        "baseURL": "http://127.0.0.1:8787/v1",
        "apiKey": "local-agy",
        "timeout": 1800000
      },
      "models": {
        "gemini-4-carbon-high": {
          "name": "Gemini 4 Carbon (High)",
          "tool_call": true,
          "limit": { "context": 500000, "output": 64000 },
          "modalities": { "input": ["text", "image"], "output": ["text"] }
        },
        "gemini-4-hydrogen-low": {
          "name": "Gemini 4 Hydrogen (Low)",
          "tool_call": true,
          "limit": { "context": 500000, "output": 64000 },
          "modalities": { "input": ["text", "image"], "output": ["text"] }
        }
      }
    }
  }
}
```

- **Code Mode（`@opencode/codemode`）**：`lg oc` 与 `lg config opencode` 默认开启 OpenCode v2 全量 Code Mode（`experimental.full_codemode: true` / `OPENCODE_FLAGS=full_codemode`，OpenCode v1.x 则自动注入 `OPENCODE_EXPERIMENTAL_CODE_MODE=true`），将内置文件读写/编辑/终端命令、`Bun.file` / `Bun.write` / `Bun.Glob` 及外部 MCP 与命名空间工具统一纳入 `execute` 编排；加 `lg oc --mcp-code-mode` 可将内置文件/终端工具保留为直连调用（仅对 MCP 与命名空间工具使用 `execute`），加 `lg oc --no-code-mode` 则将全部工具切换为直连调用（由 Liftgate 零开销 `OpenCodeToolProfile` 自动折叠至 `<= 24` 个 Eager 槽位）。OpenCode 1.x 没有全量 Code Mode：`OPENCODE_EXPERIMENTAL_CODE_MODE=true` 只为 MCP 工具提供 `execute`（没有配置 MCP Server 时 OpenCode 不会挂出 `execute`），内置工具仍是直连调用，`--full-code-mode` 在 1.x 上不起作用。
- **上下文校准与补丁预检自愈**：`limit.context = 500000` 配合 OpenCode 默认 `15%` 余量恰好在 `425,000` token 稳妥触发自动压缩（避开上游 `524,288` 内部压缩线）；OpenCode 的 `patch`（`{ "patchText": "..." }`）享受网关侧 0-RTT Lark V4A 语法预检自愈与同文件自动合并，会话标题与摘要自动分流至轻量临时会话。

## Oh My Pi（`omp`）

推荐使用 `lg omp`（`liftgate omp`，别名 `lg oh-my-pi`）零副作用自动配置，或执行 `lg config omp --global` 无损写入全局 `~/.omp/agent/models.yml` 与 `~/.omp/agent/config.yml`（自动识别 `OMP_PROFILE` / `PI_PROFILE`、`PI_CONFIG_DIR`、`PI_CODING_AGENT_DIR` 与 `$XDG_DATA_HOME/omp`）。在项目目录执行 `lg config omp` 则生成 `.omp/liftgate-agy-provider.ts` 并无损合并 `.omp/config.yml`，完全不触碰全局配置。

若需手工配置全局文件，可在 `~/.omp/agent/models.yml` 添加 `providers.agy` 并在 `~/.omp/agent/config.yml` 配置 `modelRoles`：

```yaml
# ~/.omp/agent/models.yml
providers:
  agy:
    baseUrl: http://127.0.0.1:8787/v1
    apiKey: local-agy
    api: openai-responses
    authHeader: true
    compat:
      supportsStore: false
      statefulResponses: false
      supportsDeveloperRole: true
      supportsReasoningEffort: true
      supportsReasoningSummary: true
      supportsToolChoice: true
      streamIdleTimeoutMs: 1800000
    models:
      - id: gemini-4-carbon-high
        name: "Gemini 4 Carbon (High)"
        api: openai-responses
        reasoning: true
        thinking:
          mode: effort
          efforts: [low, medium, high]
          defaultLevel: high
        input: [text, image]
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
        contextWindow: 500000
        maxTokens: 64000
        preferWebsockets: false
```

- **代码模式和权限**。客户端独立声明的文件、终端工具与 `eval`、`wait` 可以同时使用。非交互模式下，`eval` 可能因无法请求审批而被拒绝，独立工具仍各自接受权限检查。`lg omp --full-code-mode` 允许在 `eval` 中访问 MCP 服务，`lg omp --no-code-mode` 可关闭 `eval`。向 OMP 传入 `--no-extensions` 时，Liftgate 显式传入本次使用的 provider，跳过扩展自动发现。详见[客户端工具](harness-tools.zh-CN.md)。
- **`hashline` 安全编辑与单下划线 MCP 虚拟化**：完整保留 `omp` 默认 `edit` 工具的 `hashline`（`[path#TAG]` + `PUT N.=M:`，含 JSON `{ input }` 与自定义 Lark 语法两种形态）原样透传而不被误判为 V4A 补丁；`apply_patch` 享受 0-RTT V4A 自愈校验，大规模 `mcp__<server>_<tool>`、`memory` 与 `session_state` 工具自动折叠至 `ns__*` 路由中心。

## Pi（`pi`）

推荐使用 `lg pi`（`liftgate pi`，别名 `lg pi-agent`）零副作用启动：Liftgate 通过 `-e <provider.ts>` 注册内存密钥临时扩展（`LIFTGATE_PI_API_KEY`），自动指定 `--provider agy --model <model>`，并在未显式禁用或覆盖工具列表时注入 `--tools +codemode` 启用内置 QuickJS Code Mode。

若需持久化配置，可执行 `lg config pi --global`（无损合并 `providers.agy` 到 `0600` 权限的 `~/.pi/agent/models.json` 并写入 `~/.pi/agent/settings.json`，自动识别 `PI_CODING_AGENT_DIR`），或在项目目录执行 `lg config pi`（生成 `.pi/settings.json` 与 `.pi/extensions/liftgate-agy-provider.ts`）。项目配置通过启动环境的 `LIFTGATE_PI_API_KEY` 读取网关密钥，无密钥网关使用 `local-agy`。在 Pi 中批准项目配置后即可使用。执行 `lg config pi --uninstall` 可还原原有配置，全局卸载时加 `--global`。

- **QuickJS `codemode` 与首行 `// @options:` 保护**：`PiToolProfile` 将 `codemode` 固定在 Tier 0，注入 `btoa`/`atob` 垫片时严格保持首行 `// @options:` 位于第 1 行；保留 Pi `edit`（`edits: [{ oldText, newText }]`）不被 V4A 规则拦截，并将 `mcp__<server>__<tool>` 工具折叠进 `ns__*` 路由中心。

## DeepSeek Harness（`dsh`）

推荐使用 `lg dsh`（`liftgate dsh`，别名 `lg deepseek-harness`）零副作用启动：Liftgate 按照 `@deepseek-ai/dsh` 的两阶段参数语法解析 `--profile`、`--from-default-profile` 与 `--patch`（未指定时默认使用 `web` Profile），并将临时 Cordis 补丁 `--patch <overlay.yml>`（内存凭据 `LIFTGATE_DSH_API_KEY`）严格置于子应用参数之前。

执行 `lg config dsh --global` 会将 Liftgate provider 加入 `$DSH_HOME/cordis.patch.yml`，并将对应凭据写入仅当前用户可读的 `$DSH_HOME/.credentials.yaml`。在项目目录执行 `lg config dsh` 会生成 `.dsh/liftgate.patch.yml`。运行 `dsh --profile web --patch .dsh/liftgate.patch.yml` 前，请在启动环境中将 `LIFTGATE_DSH_API_KEY` 设为网关密钥。无密钥网关使用 `local-agy`。用 `lg config dsh --uninstall` 卸载项目配置，全局卸载时加 `--global`。 所选 DSH profile 需要包含 `llm-pi-ai` 适配器。补丁生效期间 Cordis 使用 Liftgate 的路由表，移除补丁后恢复原有路由。

- **PTC TypeScript `run_code` 与 V4A `apply_patch` 自愈**：`DshToolProfile` 将 `run_code`（`{ code, description }`，`inspect(...values)`）固定在 Tier 0 且不改写 TypeScript 类型语法，对 `dsh` 的 `apply_patch`（`input` 字段）执行 0-RTT V4A 校验与尾行补全自愈，并将内置插件族（`terminal_*`、`schedule_*`、`team_task_*`、`stagehand_*`、`im_*`、`document_*`、`job_*`、`session_*`、`goals`）与 `mcp__*` 服务折叠进语义化 `ns__*` 中心。

## WorkBuddy（`wb`）

`lg wb`（`liftgate workbuddy`）让 WorkBuddy 桌面端走网关启动，`lg wba`（`lg workbuddy-ai`、`lg wb --build ai`）对应 WorkBuddy AI。每次启动使用一个持久的 Liftgate 配置目录，其 `models.json` 把网关模型写成 OpenAI Responses 条目；会话记录、skills 与 plugins 仍与你自己的 WorkBuddy 目录共享。`lg wb` 在那里只会在缺少时建立空的会话记录目录，Liftgate 也绝不读取 CodeBuddy 凭据。详见[零副作用临时启动](#零副作用临时启动lg-cx--lg-cc--lg-oc--lg-omp--lg-pi--lg-dsh--lg-cxa--lg-cd--lg-wb)。若要把 WorkBuddy 订阅作为 Provider 使用，见 [CodeBuddy](providers.zh-CN.md#codebuddyworkbuddy-套餐)。

若想让自行启动的 WorkBuddy 也走网关，请在 WorkBuddy 关闭时执行 `lg config workbuddy`（WorkBuddy AI 用 `lg config workbuddy-ai` 或 `lg config wba`）。它把同样的 OpenAI Responses 条目写进原生目录（依次取 `WORKBUDDY_CONFIG_DIR`、`CODEBUDDY_CONFIG_DIR`、`~/.workbuddy` 或 `~/.workbuddy-ai`）的 `models.json`，指向 `/l/workbuddy/config/v1/responses`，并保留你自己的条目和你对 Liftgate 条目的修改。`--print` 只预览不写入（所有密钥都会隐去；与 `--uninstall` 同用时预览移除后的结果），`--uninstall` 移除 Liftgate 写入的条目。该命令需要网关在运行（不支持 `--offline`）且 WorkBuddy 目录已存在；不带目标的 `lg config -g` 不会改动 WorkBuddy。

WorkBuddy 条目（或任何 Responses 客户端）发送的 `max_output_tokens` 会作为输出上限转发给 HTTP Provider；目录里登记了模型自身上限时取两者中较小的值。

## 其它客户端

OpenAI Responses 客户端指向 `http://127.0.0.1:8787/v1`，Anthropic Messages 客户端指向 `http://127.0.0.1:8787`（见 [API](api.md)）。

## 桌面侧边栏

在需要显示悬浮条的电脑上安装即可。连接远程网关时，服务器无需安装桌面组件。

```sh
lg install sidebar --launch                 # 首次安装，校验 SHA-256 后启动
lg sidebar                                  # 再次打开，同一状态目录和目标复用已有窗口
lg sidebar --install                        # 缺少组件时才安装
lg sidebar --remote work                    # 使用已保存的远程网关
lg sidebar --edge top --lang zh --expanded  # 本次从顶部展开，使用中文
lg sidebar snapshot --json                  # 无需桌面组件，适合脚本读取
```

| 系统 | 默认位置 | 全局快捷键 |
| --- | --- | --- |
| macOS | 工作区顶部居中 | `⌘ Shift L` |
| Windows、Linux | 工作区右下角 | `Ctrl Shift L` |

侧边栏随系统切换浅色和深色。单击悬浮条展开，在原位置再点一次即可收起。托盘图标也可切换展开状态，右键可刷新或退出。

拖动悬浮条主体或展开面板的标题栏可以移动窗口。松开后记住位置。在设置中选择「恢复停靠位置」可回到原来的屏幕边缘。

点悬浮条右侧的 **×** 可完全隐藏悬浮条。之后可从菜单栏或托盘图标、快捷键或 `lg sidebar` 打开面板。
要恢复悬浮条，在设置里打开「收起后显示悬浮条」。

点账号查看各个配额窗口。点今日用量可查看当前网关或所选账号的 Token 与费用趋势。
在详情页按 `Esc` 返回总览，再按一次收起。默认失焦收起，点图钉可以保持展开。
设置里可切换位置、语言、刷新间隔和未验证实例的显示方式。命令行传入的 `--lang`
和 `--edge` 只影响本次窗口。通过底部网关菜单可切换目标，或恢复跟随启动参数和 CLI 默认设置。

自动刷新只读取缓存。点击刷新、在窗口中按 `⌘ R` 或 `Ctrl R`、运行
`lg sidebar snapshot --refresh` 才会主动请求实时配额。费用是估算值，历史数据
缺失时显示 `—`。点击底部网关名称可打开当前网关的控制台，HTTPS 网关使用浏览器自己的登录状态。

```sh
lg sidebar status                           # 查看版本、路径与安装状态
lg auto-update disable sidebar             # 关闭空闲时的 Sidebar 检查
lg auto-update enable sidebar              # 恢复默认，仅检查已安装的 Sidebar，不自动安装或重启
lg auto-update run sidebar --check         # 即使关闭定时检查，也能手动查询
lg sidebar update --check                   # 仅检查更新
lg sidebar update                           # 先从托盘退出，再更新
lg uninstall sidebar                        # 保留侧边栏偏好
lg uninstall sidebar --purge                # 同时删除偏好，保留网关和账号设置
```

侧边栏有[独立的发布流程](../sidebar/README.md#release-process)，`lg upgrade` 更新 CLI。
安装器默认选择稳定版，`--prerelease` 允许预发布版，`--version sidebar-vX.Y.Z`
指定版本。若启动异常，用 `lg sidebar --foreground` 查看诊断信息。

### 连续翻译

在 macOS 和 Windows 上，按 **Ctrl + \`**（反引号）即可打开翻译并聚焦原文框。也可以在首页或托盘菜单选「翻译」。在「设置 → 翻译快捷键」录入新组合、停用或恢复默认。若提示快捷键被占用，可修改组合或退出占用它的程序后重试。新安装默认自动取词并向当前翻译模型提交。升级保留原设置，之前没有开启的选项仍需在「设置」中打开。没有选区时打开输入框。再次划词会覆盖上一次未编辑的选区，手写草稿需要确认。可分别关闭「划词翻译 · 快捷键自动取词」和「取词后自动发送给翻译模型」。直接从首页打开翻译不会读取选区。

先核对底部的网关、实例和模型，再输入或粘贴文字。支持带翻译接口的 Liftgate 网关、Antigravity ACP 和已配置的 OpenAI Responses 实例。如果没有模型，点击翻译页的刷新按钮可按需加载当前启用的 Antigravity 实例。旧网关需要升级。

- 按 Enter 或点击「翻译」提交，Shift+Enter 换行。自动模式在中英之间选择目标语言，也可手动改选。单段上限 8,000 个 Unicode 码点。
- 等待期间可以改写原文。收到第一批译文后立即显示，后续内容逐批追加。上滚阅读时停止自动跟随。系统开启减少动态效果时波形静止。
- 上一段未完成时可以确认一段待发文字。修改原文、语言或目标会撤回旧确认。「撤回」只撤掉待发段，「停止」同时终止当前翻译。中断或失败后不会自动重发。排队的下一段开始时，可在译文区向上滚动回看刚完成的一段。
- 左上角菜单可选翻译、润色、改写、摘要、解释和提问。用途之间不共享会话，切换用途会撤回待发段。结果从首段正文开始显示。选择「在 Web 中继续」后可手动粘贴到新对话。
- Antigravity 在同一网关、账号实例、用途和模型下默认复用专用会话。收起、换语言或重开 Sidebar 可以延续仍然有效的会话。「•••」菜单可选择仅本次独立翻译，或清空并重置会话。处理无关或敏感资料前可以选择独立翻译，避免上文影响译文。
- OpenAI 官方 Responses 端点可以复用缓存键，每次只发送当前文档。自定义兼容端点使用独立请求。两者均禁用工具并请求 `store: false`。
- 缓存百分比来自本轮上游用量。复用会话仍可能显示 0%，缺少用量时显示「—」。原文和译文不写入 Sidebar 偏好或普通对话记录。模型服务和官方 CLI 可能自行保留内容并计费。

### 文件与设备

1. Sidebar 在后台运行时，从访达或资源管理器拖动文件，支持的拖动会在指针所在的屏幕显示接收区，即使悬浮条已隐藏。跨屏移动时接收区会跟随，原停靠位置不变。拖到接收区松手，只会加入「待发送」。取消或在其他位置松手会恢复原状。可以在设置里关闭「拖动文件时显示接收区」，继续使用可见的悬浮条或「发送文件」页的选择器。可切换列表与缩略图。拖入纯文本会打开可编辑的原文。点击 UTF-8 文本文件可以单独提取最多 8,000 个字，超长文件请先分段。翻译结果只能另存为新文件。
2. 从首页「剪贴板同步」或托盘「设备与剪贴板」进入，在两台电脑上分别启用设备连接。通过附近设备或手填地址发起配对，核对两边的数字后再确认。Sidebar 使用自己的设备身份，独立版 Isthmus 需要先退出。设备连接默认关闭，网关离线也能传文件。
3. **收件方**在「设备」里选择接收位置并对发件设备开启「自动收取文件」。该权限跟随配对保存，解除配对或关闭设备连接会撤销授权。发件方选中在线设备并确认发送。收件目录有同名文件时会保留原件。接收完毕可在记录里定位文件，清除记录不会删除收件。
4. 准备清单时可取消。传输中断会在服务仍运行的情况下尝试恢复。失败后可将条目放回待发送区，重新确认再发送。解除配对会停止双方之间的任务。
5. 每台设备可以独立选择只发、只收或双向共享纯文本，默认关闭。只处理授权后新复制的文本，最多 4 MiB。收到内容会替换本机剪贴板。系统敏感标记、密码管理器和排除规则只能过滤部分敏感内容，复制密码等内容前请暂停同步。

**能看见设备，文件一直重试**。在线状态来自已建立的设备连接。发送文件还需要单独连接收件端。先检查接收授权，再在收件端「设备 → 地址与连接」查看当前局域网地址和 TCP 端口。若只有一个方向失败，请核对该方向收件端的网络和防火墙设置。Sidebar 不会自动添加放行规则。

**暂停后剪贴板仍在变化**。请分别检查其他跨端剪贴板、远程控制和系统同步工具。多条通道同时工作可能把较早的文字重新写回。建议同一对电脑只启用一种剪贴板同步。Sidebar 的暂停和应用排除设置仅作用于 Sidebar。

### 系统与权限

从首页「系统工具」打开「登录时启动」，下次登录系统会自动运行 Sidebar。每次启动恢复本机启用的设备连接、各设备的收件和剪贴板授权，以及已开启的唤醒和 Mac 键鼠设置。不会重发草稿、上次复制的文字或未完成的发送。两端首次使用需在 Sidebar 中重新配对，不导入独立版 Isthmus 的设置。排除应用填写 Mac 的 Bundle ID 或 Windows 的程序文件名，用逗号分隔。保存会暂停剪贴板同步。

- macOS 首页点「键鼠」可调指针速度（1–20）、滚轮方向与步长，分别选择鼠标和键盘的 Windows 或 macOS 习惯。展开设备可单独配置、识别布局或更改功能键。打开「启用键鼠映射」并确认后才接管设备。使用系统指针加速时由 macOS 控制速度。
- Mac 上请使用 lg 0.3.69 或更高版本启动，点击「辅助功能 · 键鼠与划词」，把跟随系统设置窗口的 Liftgate Sidebar 卡片拖到列表，按系统提示打开开关。无需给 lg 授权。截图识别若需要屏幕录制权限，可在「系统与权限」中单独打开对应列表，使用同样的拖放操作。若授权后仍提示缺少权限，请退出 Sidebar 后重新打开。优先直接读取选区。对于只能复制的控件，借用剪贴板并尝试还原，Sidebar 在此期间不转发临时副本。其他剪贴板管理器仍可能记录它。替换前重新比对原窗口、控件与选区。Windows 只允许替换完整选中的可编辑字段。无法确认时请复制结果。macOS 的「截图识别文字」使用系统区域选择器和本地文字识别，图片留在本机。
- macOS 可以在此单独配置键盘与鼠标。开启前确认设备和权限，遇到异常可暂停或还原。托盘提供暂停入口。锁屏时暂停剪贴板同步、键鼠接管和唤醒，回到本会话并解锁后恢复。手动暂停会跨重启保留，需在「系统工具」中恢复。文件传输可在后台继续，停止自动收件请关闭对应设备的收件授权。Linux 暂保留手动翻译和本机文件草稿。
- 检查更新调用 `lg sidebar update --check`。先结束任务、退出所有 Sidebar 窗口，再执行 `lg sidebar update --launch`。重置本机设备会清除本程序的配对和设备设置，保留已收文件、网关和独立版 Isthmus 的数据。

## 监控面板

- **总览**按请求显示 TTFT、总耗时、费用或积分和工具明细。灰色的 `CodeMode · exec ×0` 表示本轮已开启 CodeMode，网关未记录到编排器调用。大于零的数字表示记录到的调用次数，包括失败的尝试。脚本内另列可识别的调用位置，循环、分支和动态调用会影响实际运行次数。
- 在**总览 → 最近的请求 → 筛选**中，按**客户端工具通道**查看 MCP、XML 回退、原生工具、无客户端工具或未记录的请求。即使模型只回复文字，标识也会显示该请求挂载工具的方式。点开 XML 回退的请求，可以查看回退原因以及恢复、去重、丢弃残缺尾部和请求纠错的次数。
- **实时对话**可以搜索会话、定位某一轮、向上滚动暂停跟随，或回到最新一轮。点开 Provider 内置工具可查看查询词、结果和上游返回的来源。查看不会自动开启完整上下文捕获。
- 在**路由 → 轨迹**里点开请求，选择**系统提示词**。也可以从**完整上下文**或 `#/context/<task_id>:prompts` 直接查看。**等待说明**单独对比 Codex 的长任务规则，**完整差异**展示整段改动，**并排**可以分别查看和复制客户端原文与网关改写结果。若客户端已经带入内置模板且网关原样保留，可用**模板对比**查看上版与当前版的差异。
- 对比需要已保存的上下文。路由记录只保留任务关联，打开轨迹不会自动开启捕获。agy 复用会话时，字节数只统计本轮发送的内容，已有指令另标为**历史上下文**或**会话复用**。
- 在 **Provider** 实例详情中点“发起对话”，直接用该实例开始一次独立的网页对话。右下角的助手可拖动，也可用方向键移动。点开小窗再展开，即可管理本机客户端、模型、记忆和会话记录。详见[控制台与助手](assistant-console.zh-CN.md)。
- 打开侧栏的**自动更新**（`#/updates`）可单独管理各客户端的开关、设置检查间隔、查看最近结果和等待原因。可以直接跳到后台调度中的对应任务。手动运行也会检查是否空闲。

Liftgate 直接在 `http://127.0.0.1:8787/` 提供实时监控面板（Release 二进制已在编译期内置完整面板，也可直接执行 `liftgate ui` 打开）：展示进行中与最近完成的任务（含 Token 与缓存命中率）、每一次工具调用的完整输入输出（CodeMode 脚本高亮、补丁以 Diff 展示，网关本地 0-RTT 应答与预检拒绝也会记录）、各会话的工具目录（在顶部选择会话；客户端工具如何虚拟化挂载到 `lg`、客户端与 Wire 定义对照、上下文构成，并解释页面用到的术语）、可选的完整上下文捕获、会话池（可手动释放空闲或 MCP 挂起会话，并在「会话池设置」中在线热切换 MCP 原生工具桥接与 `>=300k` 视觉卸载）、Provider 管理（按驱动展示从网关连到各实例的流向与正在处理的请求、就绪状态、登录、共用账号的 Fork、连通性测试、额度、默认 Provider 与优化策略；实时模型目录和出站代理是同一页的两个标签）、最近请求的路由情况、后台调度（额度预热、空闲会话清理与自动升级在一张表里列出下次运行、上次结果和失败原因，可立即运行，下方时间线标出近期和计划中的每次运行）以及 `agy` 最近的 stderr 日志（有输出时显示在会话池页）。「用量与费用」页按模型 API 价格为每次调用计价（默认取各家官方标准价，可逐个模型修改），可按今天、昨天、近 7 天、近 30 天、任意一天或全部查看，每日柱状图按浏览器所在时区划分日期；单列未定价调用（模型没有价格，费用未计入），并用一张可点表头排序的表按 Provider 和模型（或只按其一）汇总 Token 与费用。「接入」页集中列出各 harness 的启动命令、配置片段和数据目录，并说明如何让 Agent 通过 MCP 或 REST 接入，列出它能调用的全部操作。在 `lg top` 中，`p` 键在就绪的 Provider 之间切换默认项，`O` 键在 `optimized` / `passthrough` 之间切换。面板跟随系统语言显示中文或英文，也可在右上角切换。启用了 `--api-key` 时，`liftgate ui` 会自动携带密钥完成连接；也可通过 `--ui-listen <地址>` 额外监听独立前端端口，或用 `--ui-dir <目录>` 覆盖静态资源目录。

## 参数与环境变量

| 参数 | 环境变量 | 默认值 |
| --- | --- | --- |
| `--state-dir` | `LIFTGATE_HOME` | `~/.liftgate` |
| `--listen` | `AGY_GATEWAY_LISTEN` | `127.0.0.1:8787` |
| `--ui-listen` | `AGY_UI_LISTEN` | 无（直接由 `--listen` 同端口提供） |
| `--agy-bin` | `AGY_BIN` | 从 `PATH` 或标准安装位置查找 |
| `--agy-proxy`（`<端口\|URL>` 或 `off`） | `AGY_PROXY` | 无（直连；或读取 `~/.liftgate/settings.json` 中的 `agy_proxy`） |
| `--agy-auto-update` / `--no-agy-auto-update` | `AGY_AUTO_UPDATE` | `true`（或读取 `~/.liftgate/settings.json` 中的 `agy_auto_update`） |
| `--mcp-tool-bridge` / `--no-mcp-tool-bridge` | `AGY_MCP_TOOL_BRIDGE` | `true`（或读取 `~/.liftgate/settings.json` 中的 `mcp_tool_bridge`，亦可通过 `POST /api/telemetry/mcp-tool-bridge`、Web 面板与 `lg top` 按 `b` 实时切换） |
| `--vision-offload` / `--no-vision-offload` | `AGY_VISION_OFFLOAD` | `false`（或读取 `~/.liftgate/settings.json` 中的 `vision_offload`，可选 `>=300k` 视觉子会话卸载，亦可在 Web 面板与 `lg top` 按 `v` 实时切换） |
| `--max-low-cache-records` | `AGY_MAX_LOW_CACHE_RECORDS` | `1000`（`0..=50000`；原子持久化至 `~/.liftgate/cache-telemetry.json`，可在 Web 面板实时调整） |
| `--low-cache-threshold-pct` | `AGY_LOW_CACHE_THRESHOLD_PCT` | `50`（`0..=100%`；低于该命中率阈值的请求自动持久化归档） |
| `--low-cache-capture-payload` / `--no-low-cache-capture-payload` | `AGY_LOW_CACHE_CAPTURE_PAYLOAD` | `true`（低命中时在 `~/.liftgate/low-cache-payloads/` 落盘完整请求内容与消息明细，可在 Web 面板实时开关） |
| `--capture-full-context` / `--no-capture-full-context` | `AGY_CAPTURE_FULL_CONTEXT` | `false`（或读取 `~/.liftgate/settings.json` 中的 `capture_full_context`；开启后每一轮的完整上下文——消息历史、思考、发往 ACP 的 Prompt 与输出——落盘到 `~/.liftgate/context-captures/`，可在 Web 面板实时开关） |
| `--max-context-captures` | `AGY_MAX_CONTEXT_CAPTURES` | `200`（`1..=10000`；超出后先删除最旧的捕获） |
| `--max-context-capture-mib` | `AGY_MAX_CONTEXT_CAPTURE_MIB` | `512`（`16..=65536` MiB，完整上下文捕获的磁盘上限） |
| `--default-model`（请求未知或通用模型名时使用） | `AGY_DEFAULT_MODEL` | `gemini-4-carbon-high`（或读取 `~/.liftgate/settings.json` 中的 `default_model`） |
| `--acp-mode`（`auto`、`accept-edits`、`default`、`plan`） | `AGY_ACP_MODE` | `default` |
| `--acp-cwd` | `AGY_ACP_CWD` | 系统临时目录下的独立空目录 |
| `--agy-client-workspace` | — | 默认 `auto` 按工具选择，`true` 强制使用客户端工具，`false` 使用通用智能体 |
| `--api-key`（以 `Authorization: Bearer` 或 `x-api-key` 校验） | `AGY_GATEWAY_API_KEY` | 默认回环免密，非回环监听须配置密钥 |
| `--web-origin` | `LIFTGATE_WEB_ORIGIN` | 默认关闭。配置 HTTPS 地址时需要[反向代理](remote.zh-CN.md) |
| `--ui-dir` | `AGY_UI_DIR` | 编译期内嵌的 `web/dist` |
| `--max-idle-sessions` | | [并发数 / 并发数 / 64](resources.zh-CN.md) |
| `--max-stored-responses` | | [16 / 64 / 256](resources.zh-CN.md) |
| `--turn-timeout-secs` | 网关单轮请求的总时限，单位为秒 | `1800` |
| `--max-body-bytes` | | [4 / 16 / 64 MiB](resources.zh-CN.md) |
| `--max-line-bytes`（单行 ACP JSON-RPC） | | [12 / 32 / 96 MiB](resources.zh-CN.md) |
| `--channel-capacity`（每个流） | | [32 / 64 / 256](resources.zh-CN.md) |

默认模型、视觉卸载、MCP 工具桥、低命中记录和上下文捕获这几项，启动时给过参数的，`lg restart` 和更新后照旧；没给过的以 `~/.liftgate/settings.json` 为准，手工改过文件也一样。在 Web 面板上的改动会写进这个文件，并取代启动时的参数。

日志级别由 `RUST_LOG` 控制（默认 `info`）。`liftgate --help` 输出同样的列表。

## 资源限制

在「会话池 → 会话池设置 → 资源限制」或 `lg resources` 查看当前值和下次启动的值。只填写需要固定的字段，其余字段按机器重新计算。运行 `lg resources set queue_timeout_secs=15` 调整最长等待时间，`lg resources reset queue_timeout_secs` 恢复自动。保存后在空闲时通过原服务管理器重启。详见[完整参数与计算方法](resources.zh-CN.md)。

## 常见问题

- **请求卡住或被转发到代理**：把 `127.0.0.1,localhost,::1` 加入 `NO_PROXY`；若 `agy` 访问 Google Antigravity 需要走代理，运行 `lg proxy 7890`（或 `lg proxy <URL>`）。
- **`could not locate agy executable`**：直接运行 `lg agy install` 自动安装，或传入 `--agy-bin <路径>` / 设置 `AGY_BIN`。
- **`401`**：客户端密钥与 `--api-key` 不一致。
- **额度耗尽（`Individual quota reached` / `insufficient_quota`）**：当前 Antigravity 账号或模型的配额已用完（`agy` 返回重置倒计时时会一并展示），可用 `/model` 切换模型或等待配额重置。
- **后台运行的日志**：执行 `liftgate logs -f` 查看 `~/.liftgate/gateway.log`。
