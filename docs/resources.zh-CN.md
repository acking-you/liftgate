# 资源限制

一般只需运行 `lg up`。打开「会话池 → 会话池设置 → 资源限制」可以看到当前的并发、排队和请求大小。点「调整」后只需填写要固定的字段，留空会恢复自动。命令行和面板使用同一份配置。

```sh
lg resources
lg resources --remote sg --json
lg resources set queue_timeout_secs=15 idle_session_secs=120
lg resources reset queue_timeout_secs
lg resources reset
```

- 第一条查看本机。第二条通过已配对的远端读取服务端实际设置。远端写入请使用已登录的面板或登录服务器后运行本机命令。
- 保存只影响下次启动，正在进行的请求会继续。空闲时用原来的方式重启网关。普通后台服务使用 `lg restart`，systemd 服务使用 `sudo systemctl restart liftgate`。改动 systemd 单元文件后先执行 `sudo systemctl daemon-reload`。
- 优先级从高到低依次为启动参数、环境变量、`~/.liftgate/resources.json` 的手动设置、自动值。非默认状态目录也会使用该目录内的 `resources.json`。环境变量包括 `LIFTGATE_LOW_MEMORY`、`LIFTGATE_QUOTA_WARMUP`（均为 1 或 0）、`TOKIO_WORKER_THREADS`、`GOMEMLIMIT`、`GOMAXPROCS`。
- 保存的配置文件上限为 64 KiB，超限时原文件保持不变。编辑或重置当前版本支持的设置时，会保留较新版本写入的其他字段。
- `lg resources --json` 中的 `active` 是运行中的服务，`next` 是在相同服务环境里重启后的预估结果。两者都包含机器规格、自动值、各层覆盖和最终结果。没有托管服务时按当前进程估算。重启时重新读取硬件和服务上限。

## 自动值

按物理内存和 Linux cgroup v2 各级 `memory.max` 中较小的值选档。N 为同时执行的 agy 对话数。CPU 使用操作系统报告给当前进程的可用并行度。

- 小内存不超过 768 MiB，N 为 1。
- 紧凑档超过 768 MiB 且不超过 2048 MiB，N 不超过可用 CPU 数。低于 1280 MiB 时最多 2，否则最多 4。
- 标准档超过 2048 MiB 或无法读取内存总量。N 取 CPU 数的两倍和每 384 MiB 一个名额中较小者，最少 1，最多 64。内存未知时只按 CPU 计算。

| 参数 | 小内存 | 紧凑 | 标准 | 作用 |
| --- | ---: | ---: | ---: | --- |
| `low_memory` | true | false | false | 强制选用小内存或标准设置。留空自动识别 |
| `runtime_threads` | ≤ 2 | ≤ 4 | ≤ 256 | 网关工作线程数。默认不超过可用 CPU 数，可手动设置为 1 到 256 |
| `max_workers` | 1 | N | 0 | agy 主进程数。Linux 同一用户的多个 lg 进程共享名额 |
| `max_active_turns` | 1 | N | N | 并行执行的 agy 对话数，直到流结束 |
| `max_queued_turns` | 1 | N | N | 排队的 agy 对话数。0 表示立即返回忙碌 |
| `queue_timeout_secs` | 8 | 8 | 8 | 最长排队秒数 |
| `max_inflight_requests` | 2 | 2N | 2N | 解析前的请求名额。自动值为执行数与排队数之和 |
| `idle_session_secs` | 90 | 300 | 2700 | 会话可回收的空闲秒数 |
| `claude_slots` | 0 | 0 | 0 | 0 沿用 Claude Code 每实例 2、网关共 4 个运行位。1–16 同时设置实例和网关上限，仍受并发与进程预算约束 |
| `claude_idle_secs` | 0 | 0 | 0 | 0 沿用原策略，空闲最多 2700 秒、等待工具最多 585 秒。1–2700 可缩短两者，自动回收已归池进程。运行中不计时 |
| `park_idle_worker` | true | true | false | 一个账号没有活跃、空闲或挂起会话时释放它的进程 |
| `process_per_session` | false | false | false | 向 agy 传递 `--process-per-session`。开启后每个会话单独占用一个 100 MiB 以上的进程，崩溃只影响这个会话。默认同一账号的会话共用进程，见[架构说明](architecture.md#agy-processes) |
| `lazy_workers` | true | true | false | 首次查询目录或对话时启动 agy |
| `quota_warmup` | false | false | true | 后台预热额度缓存 |
| `quota_guard` | true | true | false | 额度查询资源保护，串行运行 CLI 并共用进程和对话名额 |
| `allocator_eager_commit` | false | false | true | Rust 网关是否预先提交内存页 |
| `allocator_purge_ms` | 1 | 2 | 10 | 回收延迟，0 到 60000 毫秒。0 表示立即回收 |
| `allocator_collect_interval` | 1000 | 1000 | 10000 | 每 1 到 1000000 次 mimalloc 通用分配触发一次回收检查 |
| `allocator_park_ms` | 2000 | 2000 | 0 | Rust 工作线程进入等待时尝试额外回收。每个线程最短间隔 100 到 60000 毫秒，0 关闭，不定时唤醒线程。 |
| `agy_quota_acp` | true | true | false | 复用同一实例的 agy 进程，通过独立会话执行官方 `/usage` |
| `agy_usage` | false | true | true | 允许开销较大的 `agy usage` 和独立的 `agy models` |
| `version_probes` | false | false | true | 后台版本探测和外部 CLI 的无人值守升级 |
| `catalog_timeout_secs` | 30 | 30 | 30 | 首次目录探测超时秒数 |
| `catalog_backoff_secs` | 15 | 15 | 15 | 探测失败后的等待秒数 |
| `worker_stop_secs` | 2 | 2 | 2 | 等待 agy 退出的秒数，之后终止进程组 |
| `min_start_mib` | 165 | 300 | 0 | 启动 agy 所需的最小余量，单位 MiB |
| `critical_mib` | 32 | 64 | 0 | 低于此余量时立即释放 agy，单位 MiB |
| `pressure_mib` | 56 | 96 | 0 | 连续低于此余量时释放 agy，单位 MiB |
| `pressure_samples` | 2 | 2 | 2 | 触发回收的连续采样次数 |
| `memory_poll_ms` | 1000 | 1000 | 1000 | 内存采样间隔，单位毫秒 |
| `agy_heap_mib` | 96 | 160 | 0 | 每个 Go 进程的内存软目标，单位 MiB。进程达到它的两倍后，新会话改用新进程，设为 0 时按 512 MiB 计算 |
| `agy_cpus` | 1 | ≤ 2 | 0 | Go 运行时 CPU 并行度 |
| `host_sample_ms` | 2000 | 1000 | 1000 | 主机指标按需采样的最小间隔，1000 到 60000 毫秒 |
| `terminal_sessions` | 1 | 1 | 按 CPU 数取 2 到 4 | 交互终端并发数，0 到 8。设为 0 关闭终端，启用时仍需授权 |
| `terminal_scrollback_kib` | 64 | 64 | 256 | 单个终端保留的 UTF-8 输出，16 到 1024 KiB。写满后滚动丢弃最早的内容，命令继续执行 |
| `terminal_idle_secs` | 120 | 120 | 300 | 无客户端活动时保留 30 到 3600 秒，授权提前到期时立即失效 |
| `snapshot_interval_ms` | 500 | 250 | 0 | 会话恢复和缓存统计合并写入间隔，0 到 5000 毫秒，0 关闭合并 |
| `max_body_bytes` | 4 MiB | 16 MiB | 64 MiB | HTTP 正文上限，填写字节数 |
| `max_line_bytes` | 12 MiB | 32 MiB | 96 MiB | ACP 单行上限，填写大于正文上限的字节数 |
| `channel_capacity` | 32 | 64 | 256 | 每个流的消息缓冲数，也是单批 MCP 请求的消息数上限 |
| `max_idle_sessions` | 1 | N | 64 | 缓存的空闲会话数 |
| `max_stored_responses` | 16 | 64 | 256 | 内存中可用 `GET /v1/responses/{id}` 读取、可继续修改其图片的响应数 |
| `turn_timeout_secs` | 1800 | 1800 | 1800 | 单轮截止时间，单位秒 |

只有已完成会话的恢复信息和累计缓存统计使用此间隔。空闲后的第一次写入立即执行，连续请求共用每个文件的一次待写更新。正常停机时会写完，异常断电可能丢失间隔加上写入耗时内的缓存统计和恢复点。会话失效、手动清除、用量与额度账本不经过这个计时器。

客户端用 `previous_response_id` 续接的对话，加上用 `item_reference` 引用的输出项，最多占用 `max_body_bytes` 六倍的内存，不超过 192 MiB。默认分别是 24、96 和 192 MiB。只有单个对话本身更大时才会超出。

## 使用边界

- `max_workers`、`max_active_turns`、`max_inflight_requests` 的 0 表示取消该项限制。不限并发时队列也应为 0。Go 参数为 0 时沿用运行时设置。布尔值写 `true` 或 `false`，`low_memory=false` 强制标准档。空闲清理由现有的 `session-cleanup` 任务执行，达到阈值后在下一次清理时检查。挂起的工具交互仍保留原进程。
- 同时设置 `low_memory=true` 和 `max_active_turns=1` 时，Antigravity、Grok Build、CodeBuddy、Codex App Server、Pi 和 Oh My Pi 共用一个执行名额。父会话恢复时可以保留子代理进程以便追问。冷启动或内存紧张时会释放其他空闲进程。等待工具结果的会话仍会保留进程。使用同一个 Antigravity、Codex App Server 或 Grok Build 登录的会话共用一个进程。其他 CLI 即使父子会话使用同一提供商的不同模型，也可能需要同时容纳两个进程。
- 三个余量阈值仅在 Linux 生效，设为 0 关闭对应检查。实时余量取主机 `MemAvailable` 和受限 cgroup 余量估计的较小值，后者扣除匿名页、内核、共享内存和待写回的文件页。余量不足会拒绝新进程，持续内存压力可能中止正在进行的生成。下一次请求可重新启动 agy。已发送的请求不会因进程退出而自动重放。
- 网关过载时返回 `503`。请求正文超限时返回 `413`。先核对 `lg resources`，再检查[反向代理和 systemd](remote.zh-CN.md) 的独立限制。nginx 示例的 `client_max_body_size` 为 64 MiB，systemd 的 `MemoryMax` 限制整个服务及子进程。网关设置不能提高这些外部上限。
- [systemd 示例](../packaging/remote/liftgate.service) 设置了 `MIMALLOC_ARENA_EAGER_COMMIT=0` 和 `MIMALLOC_EAGER_COMMIT=0`，让读取配置前的首次分配按需提交内存页。初始化后新分配由 `allocator_eager_commit` 控制。mimalloc 预留的虚拟地址空间可能大于常驻内存。
- 两个入口都使用 [better_mimalloc_rs](https://github.com/acking-you/better_mimalloc_rs) 及其嵌套的 [mimalloc](https://github.com/acking-you/mimalloc) 子模块，在启动工作线程前设置 Rust 进程的内存分配策略。agy 仍由单独的 Go 运行时参数控制。源码对照构建可运行 `cargo build --locked --release -p liftgate --no-default-features`，此时使用系统分配器，分配器调优项不生效。
- `version_probes=false` 时，状态页不再启动各个 CLI 来查版本，自动更新任务也跳过外部 CLI。仍可主动执行 `lg auto-update run agy`。systemd 示例允许整个服务最多使用 64 MiB 已配置的 swap，不会为主机创建 swap。
- 打开「用量与费用 → 套餐额度」或运行 `lg quota`。`lg quota --remote sg -P agy --refresh` 主动刷新指定实例。`--cache-only` 只读缓存，`--json` 输出与面板相同的结构。并发查询只刷新一次，普通查询一分钟内复用成功结果。对话占满名额时，面板保留上次成功的读数和时间。
- 开启 `quota_guard` 后，各账号的 CLI 额度查询与后台 CLI 模型目录刷新依次执行。Grok Build、Codex 和 Oh My Pi 也共用工作进程名额，启动前检查 Linux 可用内存。等待时间计入额度查询的 30 秒期限。读取缓存和纯 HTTP 查询不占用进程名额。网关忙碌时保留该账号上次成功的额度。此开关与后台预热 `quota_warmup` 相互独立。
- Grok 已登录但查额度时提示达到任务上限，可执行 `systemctl show liftgate -p TasksMax -p TasksCurrent` 检查。系统会把线程计入任务数，实测单次刷新时服务达到 83 个任务。示例使用 128，已有服务可执行 `sudo systemctl set-property liftgate.service TasksMax=128` 即时生效并持久化。请按机器配置和实际并发量调整。
- 如果主机有交换空间，且查询期间服务的 `memory.swap.events` 中 `max` 计数增加，也要检查交换空间上限。在配有 1 GiB 交换空间的小内存主机上，执行 `sudo systemctl set-property liftgate.service MemorySwapMax=128M` 后，实测峰值约为 96 MiB，物理内存上限 `MemoryMax` 保持不变。
- 设置工作进程上限后，不同 Antigravity 实例首次读取模型与刷新套餐额度会依次进行。新账号优先使用空余名额。名额用满时，网关只释放一个空闲进程，先选没有缓存会话的实例，再选最久没用的实例。Linux 上，同一用户运行的其他网关也可能占用最后一个名额。当前网关只能释放自己的空闲进程，随后重试一次。仅内存不足时不会回收进程。正在处理请求或等待工具结果的会话会保留。同时访问同一个尚未启动的账号只预留一个名额。
- 小内存机器上的 `lg agy models` 会优先读取本机网关里的 Antigravity 账号模型。只有一个真实模型也能识别为已登录。菜单里的兜底模型不会计入账号模型。
- 登录已有实例后会重新读取模型和套餐。共用同一 CLI 登录目录的实例会一起刷新，旧账号的会话不再复用，用量记录保留。`lg agy login` 和 `lg provider login agy` 均支持 `AGY_BIN`。远程实例请在网关页面的「提供商」中登录。
- `agy_quota_acp=true` 时，网关通过本实例的独立空会话查询，不挂载客户端工具。只有会话声明支持 `usage` 才发送命令。旧 CLI 未声明支持时请升级。`agy_usage` 单独控制是否允许启动高开销命令。小内存档下 `lg agy usage` 查询本机 ACP，`--json` 使用面板结构。标准档保持官方命令输出。
- 小内存主机优先用 `lg models` 或 `lg agy models` 查询目录。直接运行独立的 `agy` 不受网关限制。大图片、长上下文和其他进程也会占用内存，请按实际工作负载留出余量。
