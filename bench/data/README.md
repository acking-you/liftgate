# 记录、样本与评分

## 历史数据

[history.json](history.json) 收录 20 个编程批次、320 次运行。159 对有开关两侧，其中 149 对两侧都记录了总 Token。另有两次单侧试跑。100 道题有模型运行记录，另外 14 道新增需求只验证了起始版本和参考实现。全部编程实测均来自 Codex，入口为 CLI 或桌面版 App Server。其他适配器的接入检查不会进入历史数据。

| 批次 ID | 旧资料中的原始记录 | 运行数 | 注意事项 |
| --- | --- | ---: | --- |
| `sonnet-main` | 主测逐题数据、results | 48 | 首轮 24 题 |
| `carbon` | 另一模型逐题数据、secondary | 2 | 仅 1 对，含一次超时 |
| `helium-early`、`helium-short` | Helium 逐题数据与简版、helium、helium_simple | 16 | 同四题，构建与题面有变化 |
| `sonnet-followup`、`helium-followup` | 新题复验、Helium 新题、followup、helium12 | 48 | 同 12 题、同构建，时限不同 |
| `helium-reserve`、`helium-regression` | Helium 留出与高档回归、further、regressions | 96 | 各自独立 24 题 |
| `helium-features` | Helium 高档新增、features | 20 | 配额检查点停止，完成 10 / 24 对 |
| `grok-hybrid`、`grok-strict` | Grok 逐题数据、studies、Grok 调用逐条索引 | 24 | 两种模式分别入组，包含 589 条脱敏的调用索引 |
| `grok-quick` | Grok 快速复测 | 12 | 开关同时起跑，只有一对用量完整 |
| `grok-v1` 至 `grok-v8` | Grok CodeMode 通用优化 | 54 | 不合并构建，保留单侧与选择性复测 |

CLI 与 App Server 当时分别为 0.179.0、0.179.0-alpha.5.1。Sonnet 与 Gemini 通过 Antigravity，Grok 使用官方 ACP。部分早期运行额外附有工作区约束。旧表里的账本数字、时间、质量及完整配对得分均按原始显示精度复核。历史构建以二进制 SHA-256 标识，`grok-quick` 使用对应的 Git 提交。

[历史调用索引](history-traces.json)与普通报告分开，保留批次、从 0 开始的配对序号、开关侧、工具名、返回字节及可得的并行命令数。离线网页不内嵌该索引。运行器默认关闭采集与检索，使用 `lg-bench history --traces --capture-traces` 才会输出索引。新任务的元数据、字段选择与两种存储的检索策略见[配置与隐私](../README.md#配置存储与隐私)。

[题目元数据](../tasks/catalog.json) 和[起始变更](../tasks/setup.json)分开存放。变更值为字符串时从该 Git 提交取同路径文件，为二元数组时只替换一次指定内容。起始变更可能包含原始实现。验收脚本、变更、参考实现和结果数据都不应进入客户端工作树。每个起始版本未通过主检查，独立参考实现通过构建与六项检查。发布的题库不包含参考补丁。

## 导入协议

使用 UTF-8 JSON。最小可导入示例是[内置报告](history.json)的一个批次，可从批次详情页下载。顶层包含 `schema = "liftgate.bench/1"`、与题库相同的完整 `base` Git 提交和 `cohorts` 数组。单文件最多 8 MB、128 个批次和 5,000 对。仅在页面临时导入时，相同编号会更新内存中的旧版。持久导入总是生成新的运行与批次编号，根据测量值重新计算得分。见 [OpenAPI](../openapi.json) 的 Report、Pair 与 Arm。

| 层级 | 字段 | 含义 |
| --- | --- | --- |
| 批次 | `id`, `title`, `date`, `build`, `note` | 小写字母、数字和连字符组成的 ID，展示名，UTC 日期 YYYY-MM-DD，构建标识，样本说明 |
| 批次 | `mode`, `limit`, `pairs` | 开启侧类型 hybrid / strict / native，统一时限秒数，配对数组 |
| 配对 | `task`, `model`, `harness`, `client`, `effort` | 已知小写题号、实际请求的模型、Harness ID、客户端入口和档位。同批次内该组合唯一 |
| 配对 | `first`, `off`, `on` | 先运行 off / on，或 parallel。至少提供一侧，缺失的一侧直接省略 |
| 配对 | `instruction` | 可选。与当前标准题面不同时保留当时的题面，用于判断能否进入同题比较 |
| 单次运行 | `status`, `checks`, `seconds` | 交付状态、按验收顺序的六位 0/1 字符串、正数墙钟秒数 |
| 单次运行 | `build`, `tokens`, `net` | 可选的构建是否通过、含缓存总量、扣除缓存读取后的总量。缺失字段直接省略，不能用 0 代替缺失总量 |
| 单次运行 | `resolved`, `provider`, `observed` | 实际模型、提供方与网关观察到的编排方式。有实际路由信息时两侧都要填 |
| 单次运行 | `requests`, `tools`, `execs`, `rounds`, `errors`, `firstRequest`, `patchBytes` | 可选的请求数、网关工具数、exec 数、模型轮次、工具报错数、首请求延迟秒数、补丁字节数 |
| 单次运行 | `traceOrdinal` | 仅开启采集后有值，在当前运行内从 1 开始。导入时清空引用，禁止内嵌 trace |

交付状态为 `valid`、`timeout`、`failed`、`scope`、`build`、`primary` 或 `unverified`。`valid` 要求按时正常完成、有范围内改动、构建成功和主项通过，允许次项失败。`unverified` 表示实验本身无效，可用 `issue` 指出 `mode`、`routing`、`no-request`。真实超时保留原始的截止结果。空缺的测量不可用从其他运行推测的数据填补。

## 评分与解释

1. 同一配对内先判断两边是否可比较。缺一侧、实验无效、实际模型或提供方不同的样本保留在明细中，排除在配对统计外。
2. 有效交付的质量分为 45 加其余五项各 3 分。无效交付该侧总分为 0。完整通过要求质量为 60。超时即便补丁可通过，也不算按时交付。
3. 有双侧用量的配对，逐侧计算 `质量 + 20 × min(两侧秒数) / 本侧秒数 + 20 × min(两侧总量) / 本侧总量`。按题等权平均。缺用量时不补分，也不把未计分当作平局。
4. 总耗时使用可比较的全部配对。总 Token 和扣除缓存读取后的 Token 分别只用该指标两侧都有记录的配对。每项先求和，再计算开启相对直连的百分比。双侧通过且两项均严格下降才算“更快更省”。
5. 胜负按未舍入的分差判断，剔除平局后做双侧精确符号检验。相同题目在不同入口重复时，观察值可能相关。旧主测的判断阈值和样本限制见页面“评测方法”。迭代和选择性复测只用于描述。
