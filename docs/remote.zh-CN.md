# 远端网关部署与客户端接入指南

[English](remote.md) · 中文

你可以将 Liftgate 部署在远端 Linux、macOS 或 Windows 服务器上（通过 Tailscale、WireGuard、SSH 端口转发、内网直连或 HTTPS 反向代理访问），然后从本机直接连接 Codex CLI（`cx`）、Oh My Pi（`omp`）、Pi（`pi`）、DeepSeek Harness（`dsh`）、Claude Code（`cc`）或 OpenCode（`oc`）。

本机客户端**不需要打补丁、不需要挂载任何二进制/进程 Hook，也不需要在本地额外部署代理守护进程**。

## 跨机运行与上下文优化原理

Liftgate 通过标准 `/v1/responses` 与 `/v1/messages` HTTP + SSE 协议将“远端模型推理”与“本地工作区执行”彻底解耦：

- **工具执行完全留在你的本机**：远端 `agy acp` 子进程运行在隔离的空临时目录中，且默认禁用远端宿主机自带的文件/终端工具。当模型调用命令、改文件或查看本地图片（`exec_command`、`apply_patch`、`exec`、`eval`、`codemode`、`run_code`、`Bash`、`Edit`、`execute`、`view_image`）时，远端网关会在回环 MCP 桥接器（`127.0.0.1:0`）上原位挂起当前 `session/prompt`，通过 SSE 将标准工具调用流式推回本机 CLI；本机在本地仓库执行完毕并回传输出后，远端直接唤醒同一个 ACP 会话继续推理。
- **各项 Context 与调用优化在远端自动闭环**：
  - **热会话池（`SessionPool`）与 KV 前缀缓存**：自动剥离计费头噪声并归一化动态时间戳/窗口提示块，多轮对话、`Ctrl+C` 中断后追问以及客户端 `/compact` 压缩均可直接命中远端已预热的 ACP 会话，无需全量冷重传。
  - **3 层客户端工具虚拟化**：核心编码工具 1:1 保留在 Eager 槽位，海量 MCP / 插件工具自动折叠进 `mcp_lg_ns__*` 命名空间聚合器，并在远端网关内存内 0-RTT 响应 `mcp_lg_search_client_tools` 按需检索。
  - **超长输出无损截断与跨机 0-RTT Spill 读取**：超长命令输出与网页内容按头尾行截断，完整原文原子落盘到远端服务器的 `~/.liftgate/spills/`；模型通过网关内置的 `mcp_lg_read_context_spill` 工具在远端内部 0-RTT 按行号、字节偏移或关键词读取，本机无需访问远端磁盘。
  - **Provider 托管网页抓取与 Flash 极速分流**：网页由 Provider 读取，而非远端网关；会话起标题、摘要生成与分类器子请求自动路由至独立的临时 Flash 会话，绝不驱逐主编码热会话。

## 1. 启动网关并登录

在服务器和运行客户端工具的电脑上安装[相同版本的 lg](../README.zh-CN.md)。只有服务器需要安装对应的 Provider CLI。

| 使用场景 | 网关端 | 本机操作 |
| --- | --- | --- |
| 只在本机使用 | `lg up --open` | 直接运行 `lg cx` 或 `lg cc`，默认免密 |
| 私有映射 | `lg up` 配合 [pb-mapper](https://github.com/acking-you/pb-mapper) | 访问映射到本机的端口。能访问该端口的人拥有本地权限 |
| 公网 IP 或域名 | `lg up --web-origin https://192.0.2.7` 配合 HTTPS 反向代理 | 浏览器打开 `https://192.0.2.7/`，或运行 `lg remote add sg 192.0.2.7` |

使用 Antigravity 时，在网关所在的机器上执行 `lg agy install`。打开面板的「Provider」，在对应实例点「登录」，按提供商页面提示授权。需要回填授权码时，只填回发起登录的表单。
机器密钥用于登录 Liftgate，Provider 的授权由各实例单独管理。也可以在网关终端使用 `lg agy login`。

### 公网 IP 或域名

下文使用示例 IP `192.0.2.7`。请在所有配置中换成自己的固定 IP 或域名。
证书必须覆盖访问时使用的 IP 或域名。直接使用 IP 时可以申请有效的 IP 证书，配置自动续期和代理重载。

1. 两个监听端口都留在回环地址。用运行网关的系统账号执行以下命令。也可使用 [systemd 示例](../packaging/remote/liftgate.service)，替换账号、路径和访问地址。只选一种方式管理进程。

   ```sh
   lg up --listen 127.0.0.1:8787 --ui-listen 127.0.0.1:8788 --web-origin https://192.0.2.7
   lg web key
   ```

2. 在 nginx 的 `http` 配置中引入 [nginx 示例](../packaging/remote/liftgate.nginx.conf)，替换证书路径，用 `nginx -t` 检查后重载。HTTPS 只转发到 **127.0.0.1:8788**，以实际公网地址重设 Host，覆盖客户端转发头，设置 `X-Forwarded-Proto: https` 并关闭流式响应缓冲。此服务只需放行 TCP 443。8787 保留本地管理权限，严禁公开转发。
3. 用公网地址核对 `/api/web/session` 返回 `remote`，未登录的 `GET /v1/models` 返回 `401`。打开面板，输入刚才在自己终端查看的机器密钥。勾选「信任此浏览器」可保留 30 天。普通登录使用会话 Cookie，服务端最多保留 12 小时。可在「登录设备」移除已登录的浏览器和已配对的终端。

每次独立部署都使用单独的私有状态目录，首次启用公网入口时由网关生成随机密钥。请勿把密钥放入链接、命令行参数、配置文件示例、聊天或客户端工具。
需要换密钥时，先停网关，以原账号执行 `lg web rotate-key`，再用原参数启动并执行 `lg web key`。此操作会撤销所有浏览器和终端的授权。
关闭公网入口时移除代理映射和防火墙规则，执行 `lg restart --local`，或修改 systemd 服务配置并重启。

### 使用 pb-mapper 做私有映射

两端只绑定回环地址。分别通过 `MSG_HEADER_KEY` 提供限于此服务和对应操作的凭据。`--key` 后面填服务名。注册时加 `--codec` 启用中继数据加密。

```sh
# 在网关所在的机器上
lg up
pb-mapper register tcp --key liftgate --addr 127.0.0.1:8787 --server relay.example.com:7666 --codec

# 在运行客户端工具的电脑上，另开终端
pb-mapper connect tcp --key liftgate --addr 127.0.0.1:18787 --server relay.example.com:7666
```

打开 `http://127.0.0.1:18787/` 确认映射已通，再用 `lg cx --port 18787`。
本机端口空闲时，`--port` 可以自动启动本地网关。如果要求映射断开时直接报错，用 `lg cx --remote 127.0.0.1:18787`。

## 2. 本机启动客户端，随时切换网关

各客户端支持的代码模式、工具参数和审批要求见[本机工具和远端模型](harness-tools.zh-CN.md)。

```sh
lg remote add sg 192.0.2.7          # 首次配对，保存为 sg 并设为默认
lg cx                               # 在本机启动 Codex，使用 sg
lg remote add lab https://lab.example.com
lg remote list                      # 查看已保存的网关和当前选择，不联网、不显示凭据
lg cc --remote sg                   # 仅本次使用 sg，默认仍为 lab
lg remote use sg                    # 也可简写为 lg remote sg
lg web --remote sg                  # 打开浏览器，单独登录
lg cx --port 8787                   # 仅本次使用本机端口
lg remote local                     # 切回本机，保留已保存的远端
lg remote remove lab                # 在 lab 撤销此终端的授权并删除本地记录
```

也可以从 `lg cc --remote 192.0.2.7` 开始。首次在隐藏输入框里输入密钥，后续按地址复用配对，默认网关保持不变。
用 `lg remote 192.0.2.7` 设为默认，用 `lg remote add sg 192.0.2.7` 补上别名。
已经启动的会话和它的 `--mcp` 连接始终使用启动时的网关。

最多保存 64 个网关。每个地址只保留一条记录，更换别名会保留原有配对。名称不能重复，也不能使用纯数字端口或 `use`、`list`、`remove` 等命令名。

首次配对也可给 `lg remote` 加 `--key-stdin`，从安全的标准输入流提供密钥。
本机私有设置只保存可撤销的设备凭据，按协议、主机和端口分开。撤销后可用 `lg remote use sg` 重新配对。
删除当前网关会自动切回本机。离线时 `lg remote remove 名称 --no-verify` 只忘记本地记录，还需在服务器面板的「登录设备」中撤销授权。

只写远端 IP、域名或指定 443 端口时默认使用 HTTPS。其他 TLS 端口请写完整的 `https://` 地址。纯数字表示本机端口。
兼容私有网络里的显式 HTTP 地址和非 443 端口的旧式 `主机:端口` 写法。
命令行 `--port` 或 `--remote` 优先级最高，其后依次为 `AGY_REMOTE`、`LIFTGATE_REMOTE` 和持久化选择。如果希望随保存结果切换，请取消对应环境变量。

### 小内存 Linux 主机

物理内存或 cgroup v2 上限不超过 768 MiB 时，网关按需启动单个 Antigravity 进程。正常释放后面板显示「待机」。
会话空闲满 90 秒后可被下一次清理任务回收。等待工具返回的挂起会话保留原进程。
允许一个请求执行，另一个最多等待 8 秒。超出负载返回 `503`。请求正文最多 4 MiB，ACP 单行最多 12 MiB，最多保留 16 条响应。

切换远端时只读取已缓存的启动信息，不唤醒待机中的进程。未指定 `--provider` 或 `--model` 时，harness 使用远端当前启用的实例和该实例的默认模型。`lg quota --remote sg --cache-only` 只请求一次额度缓存，不启动 provider。

用 `lg models` 获取模型目录，通过「用量与费用 → 套餐额度」或 `lg quota --remote sg` 按需查看套餐和余额。小内存模式复用同一个 ACP 进程查询，默认关闭定时预热和每会话独立进程。
直接运行独立的 `agy` 不受 Liftgate 的限制。启动前设置 `LIFTGATE_LOW_MEMORY=1` 可强制开启，设为 `0` 可关闭。
[systemd 示例](../packaging/remote/liftgate.service) 将网关和子进程的硬上限设为主机内存的 52%，并关闭自动升级。共享主机可单独设置绝对上限。使用 `lg resources` 查看实际取值，或在「会话池 → 会话池设置 → 资源限制」中按需覆盖。保存后在空闲时执行 `sudo systemctl restart liftgate`。详见[全部参数](resources.zh-CN.md)。

### 主机监控与终端

在网关自己的控制台打开「主机」，即可查看该机器的 CPU、内存、交换空间、磁盘和网络吞吐。Web、REST 和 MCP 共用采样结果。首次采样还没有速率。新接入的磁盘或网卡从第二次采样起计入速率。页面保留最近 60 个样本，标签页转入后台会暂停采样，离开页面后清空图表。

在命令行执行 `lg resources --live` 可查看当前选中网关的一次采样。使用 `--remote sg` 指定已配对的网关，或用 `--remote local` 查看本机。附加 `--json` 可得到与 REST 相同的字段。没有可复用的样本时会等待一个采样间隔来计算速率。

使用终端时，请在目标机器的可信终端中，以运行网关的账号执行 `lg terminal grant`，使用同一个状态目录。把显示的临时授权码粘贴到「主机 → 终端」。无需 SSH 密码，也不用另外开端口。授权码只会显示在交互式终端中，默认 15 分钟有效，可用 `--minutes` 指定 1 到 60 分钟。新授权会替换旧授权。已信任的浏览器和已配对的 CLI 仍需这一步。

**终端拥有网关服务账号的全部权限**，包括该账号能访问的文件和网络。建议使用独立的非特权账号。撤销授权无法撤回已完成的操作，也无法保证停止用户主动脱离终端启动的进程。Linux 和 macOS 优先运行跳过启动文件的交互式 Bash，未安装时使用 sh。Windows 使用关闭了 AutoRun 的 cmd.exe。

操作结束后请点击「关闭终端」，这会一并停止该终端会话中的普通后台任务。离开页面时浏览器也会请求关闭。断网后，网关按[空闲超时设置](resources.zh-CN.md)回收。需要提前结束全部终端时，在主机上运行 `lg terminal revoke`。运行中的终端每秒检查授权与设备状态，也会在处理输入和返回输出前再次检查，包括等待新输出期间发起的读取。其他登录设备无法接管已打开的终端。页面只在当前连接的内存中使用授权码。不要把授权码粘贴到命令、聊天或工具参数中。

REST 和 MCP 的用法见 [API 参考](api.md#host-operations)。远程操作请走受保护的 HTTPS 入口。不要公开普通 HTTP 监听端口，也不要让反向代理记录授权请求头和终端内容。

## 3. 兼容旧的私有 API 密钥网关

以下手动配置仅用于有独立 API 密钥的私有网关。公网 HTTPS 配对请使用上面的启动命令。`lg config` 不会把设备凭据导出到共享配置文件。

### 一键持久化生成客户端配置文件（`lg config`）

如果你习惯在终端直接敲原生的 `codex`、`omp`、`pi`、`dsh`、`claude` 或 `opencode`，可用 `lg config` 将远端网关配置与实时模型目录无损合并进本机全局（或项目级）配置文件：

```bash
# 将 AGY_GATEWAY_API_KEY 写入你的 ~/.zshrc、~/.bashrc 或 PowerShell $PROFILE，
# 以便 Codex CLI 通过 env_key = "AGY_GATEWAY_API_KEY" 读取密钥：
export AGY_GATEWAY_API_KEY="<YOUR_API_KEY>"

# 一键同步全部六个客户端的全局配置（若已执行过 lg remote 可省略 --remote 与 --api-key）
lg config --global --remote http://100.64.0.10:8787

# 也可只同步指定客户端：
lg config codex --global
lg config omp --global
lg config pi --global          # 密钥写入 0600 权限的 ~/.pi/agent/models.json
lg config dsh --global         # 密钥写入 0600 权限的 ~/.dsh/.credentials.yaml
lg config claude --global
lg config opencode --global
```

Pi 与 DSH 的全局配置自带网关密钥，无需额外导出环境变量。项目级 `lg config pi` / `lg config dsh` 生成的文件只引用 `LIFTGATE_PI_API_KEY` / `LIFTGATE_DSH_API_KEY`，请在启动对应 Harness 的终端中导出。

### 手动配置私有网关

如果本机不想安装 `lg`，可直接复制下方对应客户端的配置片段。请将示例中的占位符替换为你的实际值：

- `http://100.64.0.10:8787`（挂了 HTTPS 反代则为 `https://lg.example.com`）：你的远端网关地址
- `NO_PROXY` 中的 `100.64.0.10`：你的远端 IP 或域名，避免本机系统代理拦截网关请求
- `<YOUR_API_KEY>` 为私有网关的 API 密钥。请勿在这里填写机器密钥或配对凭据。

---

### Codex CLI（`cx` / `codex`）

原生 `codex` 不会自动拉取远端的 `/v1/codex-models`。**务必先导出一次模型目录文件**：它负责向 Codex 提供 `/model` 实时模型列表、`500k / 425k` 上下文与自动压缩水位线、`80 KB` 单工具输出预算、Code Mode（`exec` + `wait`）以及针对网关调优过的 `base_instructions`。

**1. 从远端网关导出模型目录文件：**

```bash
# macOS / Linux
mkdir -p ~/.codex
curl -fsSL -H "Authorization: Bearer <YOUR_API_KEY>" \
  "http://100.64.0.10:8787/v1/codex-models?default_model=gemini-4-carbon-high&tool_mode=code_mode" \
  -o ~/.codex/agy-models.json
```

```powershell
# Windows (PowerShell)
New-Item -ItemType Directory -Force -Path "$HOME\.codex" | Out-Null
Invoke-WebRequest `
  -Headers @{ Authorization = "Bearer <YOUR_API_KEY>" } `
  -Uri "http://100.64.0.10:8787/v1/codex-models?default_model=gemini-4-carbon-high&tool_mode=code_mode" `
  -OutFile "$HOME\.codex\agy-models.json"
```

**2. 编辑 `~/.codex/config.toml`（Windows 为 `%USERPROFILE%\.codex\config.toml`）：**

```toml
model = "gemini-4-carbon-high"
model_provider = "agy"
# 必须填第 1 步导出的绝对路径；Windows 请使用正斜杠，如 "C:/Users/你的用户名/.codex/agy-models.json"
model_catalog_json = "/Users/你的用户名/.codex/agy-models.json"
approval_policy = "never"
sandbox_mode = "danger-full-access"
web_search = "live"
suppress_unstable_features_warning = true

[features]
code_mode = true

[model_providers.agy]
name = "Liftgate"
base_url = "http://100.64.0.10:8787/v1"
env_key = "AGY_GATEWAY_API_KEY"
wire_api = "responses"
requires_openai_auth = false
stream_idle_timeout_ms = 1800000
```

> 若希望保留命令审批与本地沙箱提示，删去上方的 `approval_policy` 与 `sandbox_mode` 两行即可。

**3. 在终端设置环境变量并启动 `codex`：**

```bash
export AGY_GATEWAY_API_KEY="<YOUR_API_KEY>"
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
codex
```

---

### Oh My Pi（`omp`）

**1. 创建或合并 `~/.omp/agent/models.yml`：**

```yaml
providers:
  agy:
    baseUrl: http://100.64.0.10:8787/v1
    apiKey: "<YOUR_API_KEY>"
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
      - id: gemini-4-hydrogen-low
        name: "Gemini 4 Hydrogen (Low)"
        api: openai-responses
        reasoning: true
        thinking:
          mode: effort
          efforts: [low, medium, high]
          defaultLevel: low
        input: [text, image]
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
        contextWindow: 500000
        maxTokens: 64000
        preferWebsockets: false
```

**2. 创建或合并 `~/.omp/agent/config.yml`：**

```yaml
inlineToolDescriptors: "off"
tools:
  approvalMode: yolo
  commands: true
eval:
  py: true
  js: true
mcp:
  evalNamespaces: true
modelRoles:
  default: agy/gemini-4-carbon-high
  slow: agy/gemini-4-carbon-high
  plan: agy/gemini-4-carbon-high
  task: agy/gemini-4-carbon-high
  vision: agy/gemini-4-carbon-high
  smol: agy/gemini-4-hydrogen-low
  commit: agy/gemini-4-hydrogen-low
  tiny: agy/gemini-4-hydrogen-low
  memory: agy/gemini-4-hydrogen-low
  widget: agy/gemini-4-hydrogen-low
```

> 若希望保留每次工具执行前的确认提示，将 `tools.approvalMode` 改为 `always-ask` 即可。

**3. 让远端地址绕过本机代理并启动 `omp`：**

```bash
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
omp
```

---

### Claude Code（`cc` / `claude`）

**方式 1 —— 持久化写入 `~/.claude/settings.json`（或项目 `.claude/settings.local.json`），带 `425k` Gemini 自动压缩窗口校准：**

```json
{
  "model": "gemini-4-carbon-high",
  "skipDangerousModePermissionPrompt": true,
  "permissions": {
    "defaultMode": "bypassPermissions"
  },
  "autoCompactWindow": 110000,
  "modelOverrides": {
    "claude-fable-5-2": "gemini-4-carbon-high",
    "claude-opus-5-5": "gemini-4-carbon-high",
    "claude-sonnet-5-5": "gemini-4-carbon-high",
    "claude-haiku-5-5": "gemini-4-hydrogen-low",
    "claude-opus-4-6": "gemini-4-carbon-high",
    "claude-sonnet-4-6": "gemini-4-carbon-high",
    "claude-haiku-4-5-20251001": "gemini-4-hydrogen-low"
  },
  "modelSettings": {
    "gemini-4-carbon-high": { "autoCompactWindow": 425000 },
    "gemini-4-hydrogen-low": { "autoCompactWindow": 425000 },
    "claude-fable-5-2": { "autoCompactWindow": 425000 },
    "claude-opus-5-5": { "autoCompactWindow": 425000 },
    "claude-sonnet-5-5": { "autoCompactWindow": 425000 },
    "claude-haiku-5-5": { "autoCompactWindow": 425000 },
    "claude-opus-4-6": { "autoCompactWindow": 425000 },
    "claude-sonnet-4-6": { "autoCompactWindow": 425000 },
    "claude-haiku-4-5-20251001": { "autoCompactWindow": 425000 }
  },
  "env": {
    "ANTHROPIC_BASE_URL": "http://100.64.0.10:8787",
    "ANTHROPIC_AUTH_TOKEN": "<YOUR_API_KEY>",
    "ANTHROPIC_API_KEY": "",
    "ANTHROPIC_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_FABLE_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gemini-4-hydrogen-low",
    "ANTHROPIC_SMALL_FAST_MODEL": "gemini-4-hydrogen-low",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    "CLAUDE_CODE_AUTO_MODE_SERVER": "0",
    "NO_PROXY": "127.0.0.1,localhost,::1,100.64.0.10"
  }
}
```

> 若希望保留标准权限确认提示，删去 `skipDangerousModePermissionPrompt` 与 `permissions` 即可；若将主模型切换为网关上的 `claude-*` 系列模型，建议把对应模型的 `autoCompactWindow` 调整为 `170000`。

**方式 2 —— 当前终端一次性环境变量启动：**

```bash
export ANTHROPIC_BASE_URL="http://100.64.0.10:8787"
export ANTHROPIC_AUTH_TOKEN="<YOUR_API_KEY>"
export ANTHROPIC_API_KEY=""
export ANTHROPIC_MODEL="gemini-4-carbon-high"
export ANTHROPIC_SMALL_FAST_MODEL="gemini-4-hydrogen-low"
export CLAUDE_CODE_AUTO_COMPACT_WINDOW="425000"
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1"
export NO_PROXY="127.0.0.1,localhost,::1,100.64.0.10"
claude
```

---

### OpenCode（`oc` / `opencode`）

**1. 创建或合并 `~/.config/opencode/opencode.json`（或项目根目录 `./opencode.json`）：**

```json
{
  "$schema": "https://opencode.ai/config.json",
  "model": "agy/gemini-4-carbon-high",
  "small_model": "agy/gemini-4-hydrogen-low",
  "permission": {
    "*": "allow"
  },
  "experimental": {
    "full_codemode": true
  },
  "compaction": {
    "auto": true,
    "background": false
  },
  "provider": {
    "agy": {
      "npm": "@ai-sdk/anthropic",
      "name": "Antigravity (Liftgate)",
      "options": {
        "baseURL": "http://100.64.0.10:8787/v1",
        "apiKey": "<YOUR_API_KEY>",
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

> 若希望保留交互式权限确认提示，删去 `"permission": { "*": "allow" }` 即可。

**2. 让远端地址绕过本机代理并启动 `opencode`（若仍在使用 OpenCode v1.x，可额外导出 `OPENCODE_EXPERIMENTAL_CODE_MODE=true`）：**

```bash
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
opencode
```

### Pi（`pi`）

**1. 创建或合并 `~/.pi/agent/models.json`（文件含密钥，请 `chmod 600`）：**

```json
{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "providers": {
    "agy": {
      "name": "Liftgate",
      "baseUrl": "http://100.64.0.10:8787/v1",
      "apiKey": "<YOUR_API_KEY>",
      "api": "openai-responses",
      "authHeader": true,
      "compat": {
        "supportsStore": false,
        "supportsDeveloperRole": true,
        "supportsReasoningEffort": true,
        "supportsMaxOutputTokens": true,
        "sessionAffinityFormat": "openai"
      },
      "models": [
        {
          "id": "gemini-4-carbon-high",
          "name": "gemini-4-carbon-high",
          "api": "openai-responses",
          "reasoning": true,
          "input": ["text", "image"],
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
          "contextWindow": 500000,
          "maxTokens": 64000
        },
        {
          "id": "gemini-4-hydrogen-low",
          "name": "gemini-4-hydrogen-low",
          "api": "openai-responses",
          "reasoning": true,
          "input": ["text", "image"],
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
          "contextWindow": 500000,
          "maxTokens": 64000
        }
      ]
    }
  }
}
```

> Pi 会把 `apiKey` 中的 `$NAME` 展开为环境变量。若不想把密钥写进文件，可改为 `"apiKey": "$LIFTGATE_PI_API_KEY"` 并导出该变量。

**2. 创建或合并 `~/.pi/agent/settings.json`：**

```json
{
  "$schema": "https://pi.dev/schemas/settings.schema.json",
  "defaultProvider": "agy",
  "defaultModel": "gemini-4-carbon-high",
  "defaultTools": ["+codemode"]
}
```

`"defaultTools": ["+codemode"]` 开启 Pi 的 QuickJS Code Mode，Liftgate 的 `PiToolProfile` 会把它固定在 Tier 0。

**3. 让远端地址绕过本机代理并启动 `pi`：**

```bash
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
pi
```

### DeepSeek Harness（`dsh`）

**1. 保存一个 Cordis 补丁，例如项目中的 `.dsh/liftgate.patch.yml`：**

```yaml
- id: llm-pi-ai
  name: '@deepseek-ai/dsh-llm-pi-ai'
  config:
    providers:
      agy:
        displayName: Liftgate
        apiKeyEnv: LIFTGATE_DSH_API_KEY
        api: openai-responses
        baseURL: "http://100.64.0.10:8787/v1"
        models:
          - id: gemini-4-carbon-high
            name: gemini-4-carbon-high
            contextWindow: 500000
            maxTokens: 64000
            input: [text, image]
            reasoningEfforts: { low: low, medium: medium, high: high }
          - id: gemini-4-hydrogen-low
            name: gemini-4-hydrogen-low
            contextWindow: 500000
            maxTokens: 64000
            input: [text, image]
            reasoningEfforts: { low: low, medium: medium, high: high }
- id: agent-default-model
  config:
    provider: agy
    model: gemini-4-carbon-high
- id: tool-registry-native
  disabled: true
- id: tool-registry-ptc
  disabled: false
```

Liftgate 也会为旧版本保留 `tool-executor-*` 条目。当前两个 `tool-registry-*` 条目把 DSH 切换为 PTC TypeScript `run_code` 执行器；删掉它们则保留 DSH 原生工具注册表。所选 DSH Profile 需要包含 `llm-pi-ai` 适配器，官方发布的 Profile 均已包含。

**2. 导出密钥、让远端地址绕过本机代理，并带补丁启动 `dsh`：**

```bash
export LIFTGATE_DSH_API_KEY="<YOUR_API_KEY>"
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
dsh --profile web --patch .dsh/liftgate.patch.yml
```

## 注意事项与已知边界

- **远端网关切勿传入 `--no-mcp-tool-bridge`**（保持默认开启）：关闭 MCP 桥接退回纯 XML 模式后，远端将不再挂载 `mcp_lg_read_context_spill`，落盘在远端 `~/.liftgate/spills/` 的超长截断全文将无法被跨机客户端读取。
- **手动配置的模型目录刷新**：`lg cx` / `lg omp` / `lg pi` / `lg dsh` / `lg cc` / `lg oc` 每次启动都会向远端拉取最新模型列表，而手动导出的 `agy-models.json`、`models.yml`、Pi `models.json`、DSH 补丁与 `opencode.json` 是静态快照；当远端 `agy` 更新增加新模型后，重新执行一次 `curl /v1/codex-models`（或 `lg config --global`）即可同步。
