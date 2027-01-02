# 路由图：以实例为节点的编排

> 状态：已确认并实施（2026-12-07）。本设计取代 PR #59 的扁平路由（一组主成员加一组备用成员），并直接复用它重构后的类型化错误分类、尝试循环和冷却记录。

## 0. 概览

路由图是一张**以实例为节点的编排图**。实例就是 `providers.json` 里的一个 provider 实例：`agy`、`agy-2`、`openai`、`codex-app-server`……图里的一切都挂在实例上：可选的模型来自实例自己的模型目录，权重、兜底条件、冷却都是实例节点及其分组的属性。图里没有脱离实例的「模型节点」。

图有两个组合方向，可以任意嵌套：

- **横向（并列组）**：多个实例并排，扩大选择面。组的模型目录是成员目录的并集；同一个模型有多个实例能服务时按权重分配；会话默认固定在第一次选中的实例上。
- **纵向（兜底链）**：多层上下串联。上一层在首字节之前失败、且错误满足通往下一层的连线条件（例如额度用尽，或任何错误）时，请求落到下一层。每一层可以是一个并列组，并列组的成员又可以是一条兜底链。

```text
请求 ─▶ 路由图 coding
         ├─ 第 1 层 · 并列组（按权重 · 会话固定）
         │     [agy  w70]   [agy-2  w30]   [openai  w50]
         │
         │   ↓ 首字节前「额度用尽」或「限流」· 冷却：自动
         │
         └─ 第 2 层 · 并列组（按顺序）
               [anthropic  任何模型 → claude-sonnet-4-6]
```

围绕这张图的能力：

| 能力 | 要点 | 章节 |
|---|---|---|
| 横向与纵向编排 | 并列组扩大选择面、按权重分配、会话固定；兜底链按可组合的错误条件逐层兜底 | §2 |
| 复制粘贴 | 任意节点或子树可复制、粘贴，跨图、跨会话复用；常用组合存进片段库 | §6.3 |
| 图中引用图 | 一张图可以把另一张图当作成员或一层；提交到被引用的图，同时到达所有引用它的图 | §2.1 |
| Harness 绑定 | 每个 harness 可指定自己的图；全局默认图由所有可用实例横向组成 | §2.7、§6.4 |
| 会话 | 默认按亲和固定实例；每个会话可查看自己的路由、在后台改绑、单独特调；特调不落盘，除非另存为图 | §4、§6.5 |
| 先编辑后提交 | 规则只在变更集里编辑，提交才生效；进行中的请求永远不受影响 | §5 |
| 全量接口 | REST、指南 API、MCP，agent 可以自助调整 | §7 |

## 1. 术语

| 术语 | 含义 |
|---|---|
| 实例（instance） | `providers.json` 中的一个 provider 实例，图中唯一的叶子 |
| 路由图（graph） | 由实例节点、并列组、兜底链组成的树，带名称与修订号 |
| 并列组（pool） | 横向节点：成员是并列的备选 |
| 兜底链（chain） | 纵向节点：成员是依次兜底的层（stage） |
| 连线条件（when） | 进入某一层需要满足的错误条件 |
| 绑定（binding） | 会话在某个并列组上选中的实例，以及在某条兜底链上所处的层 |
| 冷却（cooldown） | 实例（或实例的某个模型）失败后被暂时排到后面的时间 |
| 会话（session） | 网关识别出的一段对话，ID 形如 `ses_7f2c…` |
| 会话特调（overlay） | 只对一个会话生效、不落盘的专属图 |
| 变更集（changeset） | 草稿：编辑的容器，提交后才生效 |
| 修订（revision） | 持久图每次提交后的版本号 |
| 轨迹（trace） | 一个请求完整的路由过程记录 |

## 2. 图模型

### 2.1 文档格式

```jsonc
// ~/.liftgate/routing/graphs/coding.json
{
  "id": "coding",
  "name": "写代码",
  "revision": 12,
  "root": {
    "id": "n1", "kind": "chain", "return": "stay",
    "stages": [
      {
        "id": "n2", "kind": "pool", "select": "weighted", "stick": "session",
        "members": [
          { "id": "n3", "kind": "instance", "instance": "agy",    "weight": 70 },
          { "id": "n4", "kind": "instance", "instance": "agy-2",  "weight": 30 },
          { "id": "n5", "kind": "instance", "instance": "openai", "weight": 50,
            "models": { "only": ["gpt-5.4", "gpt-5-mini"] } }
        ]
      },
      {
        "id": "n6", "kind": "pool", "select": "priority",
        "when": { "errors": ["quota_exhausted", "rate_limited"], "cooldown": "auto" },
        "members": [
          { "id": "n7", "kind": "instance", "instance": "anthropic",
            "models": { "map": { "*": "claude-sonnet-4-6" } } }
        ]
      }
    ]
  }
}
```

| 节点 | 方向 | 字段 |
|---|---|---|
| `instance` | 叶子 | `instance`（必填）、`models`（`only`、`except`、`map`）、`optimization` |
| `pool` | 横向 | `members`、`auto_members`、`select`、`stick`、`preferred`、`on_unknown_model`、`when_all_cooling` |
| `chain` | 纵向 | `stages`（第 2 层起每层带 `when`）、`return`、`max_attempts`、`max_failover_ms` |
| `route` | 引用 | `route`（必填）：把另一张图整体放在这里 |

- 节点相对父节点的属性写在节点自己身上：父节点是并列组时有 `weight`、`model_weights`；父节点是兜底链、且不是第一层时有 `when`。复制粘贴时这些属性跟着节点走（§6.3）。
- 节点 `id` 在图内唯一，编辑时保持不变，会话的绑定靠它延续；粘贴会生成新 id。
- `route` 节点在编译时展开：被引用图的根节点占据这个位置，沿用这个节点的 `id`、`weight` 和 `when`；里面的节点 id 前面加上 `<节点 id>:`（如 `fallback:n3`），轨迹和会话绑定都用这个名字。提交到被引用的图会同时到达所有引用它的图。引用最多嵌套 4 层，展开后一张图最多 512 个节点；循环引用是错误；被其它图引用的图不能删除。
- 无法识别的字段和取值原样保留（例如新版本写入的字段），旧版本读写不会丢掉它们；无法识别的选择策略按 `priority` 处理，无法识别的错误类别不匹配任何错误。

### 2.2 实例节点与模型

实例节点能否服务请求的模型 M，按顺序判断：

1. `map` 里有 M → 使用映射后的模型；
2. M 在实例的模型目录里（经过 `only` 或 `except` 过滤）→ 使用 M；
3. `map` 里有 `"*"` → 使用它；
4. 否则这个节点本次不参与，轨迹记为「不服务该模型」。

**固定模型**：`{"only": ["M"], "map": {"*": "M"}}` 表示请求到这里都用 M，即使实例也提供请求的那个模型。面板的「固定模型」和命令行的 `--member <实例>:<模型>` 写的就是它。请求没有指定模型时同样用 M。

**同一个实例可以出现多次**，在同一个并列组或不同的层里，各自带自己的模型。请求失败后可以转到同一实例的另一处，前提是那里用的是另一个模型，而且它不在冷却中。图里给同一实例配了别的模型时，`rate_limited`、`timeout` 和 `upstream_unavailable` 只冷却出错的模型。额度、登录和连接失败仍按整个实例（或额度组）冷却。

实例目录就是实例的实时模型目录（与 `/p/<instance>/v1/models` 相同）。`map` 里的具名别名（不含 `"*"`）也会进入图的目录。

### 2.3 并列组（横向）

**目录**：成员目录的并集，按模型 ID 去重，同名即视为同一个模型。需要指定实例时可以写限定名 `model@instance`（如 `gpt-5.4@openai`），只匹配该实例。harness 的模型菜单由图设置 `catalog.listing` 决定：`split`（默认）把多个实例并列分担的模型按实例分别列为 `model@instance`，其余模型保留原 ID，显示名都带上实例名；只在后面的层里兜底的实例不算分担（`model@instance` 会固定到该实例、不再走兜底），这样的模型保留原 ID；`merged` 每个模型只列一次（旧行为）；`all` 两者都列（旧的 `catalog.qualified: true` 按 `all` 读）。没列出的条目仍可被请求直接指定，Codex 目录里作为隐藏条目保留元数据。目录太大时，用实例节点的 `only` 收窄。

**组合模型**：图上的 `model_groups` 把多个实例的模型合成一个模型名：`{"<名字>": {"label"?, "members": [{"instance", "model"?, "weight"?}]}}`。请求这个名字时只交给成员，每个成员用自己的 `model`（默认与组合同名），图照常路由：池里挑选、链按层兜底、会话粘性和冷却照常。成员的 `weight`（默认 1，0 不接新会话）顶替它所在节点的权重，所以只决定同一个按权重的池里并列成员之间的占比，不决定层与层之间的先后。组合与某个模型同名时接管这个名字，非成员实例不再接它的请求；`<名字>@<实例>` 指定单个成员，非成员实例上的 `model@instance` 仍是该实例自己的模型。组合在菜单里总是列出且排在最前。编辑走变更集：`set_model_group` / `remove_model_group`（REST 与 MCP 相同），每图最多 64 个组合、每个组合最多 32 个成员，同一实例只能出现一次，名字不能含 `@`。被 `route` 节点引用的图，其组合只在它自己生效。

**候选**：能服务请求的模型、实例可用、且不在冷却中的成员。

**选择策略 `select`**：

| 取值 | 行为 |
|---|---|
| `weighted`（默认） | 按权重随机；`model_weights` 可以单独设定某个模型下的权重；权重为 0 的成员不接新会话（用来排空） |
| `priority` | 按成员顺序取第一个候选 |
| `least_busy` | 取进行中请求最少的候选，相同时按权重 |
| `quota` | 取剩余计划额度最多的候选（读 QuotaCache 的最新结果：请求的模型所在额度组里最紧的那个额度，没有额度组提到这个模型时取整个实例最紧的；超过 15 分钟的结果视为未知；只对有计划额度的实例有效） |

**粘性 `stick`**：

| 取值 | 行为 |
|---|---|
| `session`（默认） | 会话第一次经过这个组时选定实例，之后一直使用，直到它失败触发兜底、被改绑，或不再服务会话请求的模型。实例因 `quota_exhausted` 或 `auth_failed` 在冷却、`failover` 接受该类别且有其他可用成员时，直接换过去，不再回去试一次。手动固定的会话不换 |
| `request` | 每个请求重新选择。对有状态实例（agy、Codex、Grok）意味着频繁更换上游会话，热会话和前缀缓存都会失效，编辑器会给出提示 |

**其它**：

- `failover`：组内换成员的条件（与 `when` 同样的写法）。成员在首字节之前失败、类别命中时，请求换到同组的另一个成员；没有设置就不在组内换，交给外层的兜底链。已经因额度用完或登录失败而冷却的成员不接手。
- `max_online`：组内最多几个账号的本地 CLI 同时运行，不填表示不限制。按实例计算，不按进程，HTTP API 不计入。达到上限时先让空闲账号下线（冷却中的优先，其次最久未用的）。全部在忙时，新会话选已在线的成员，绑定的账号不在线的会话等待 `queue_timeout_secs`，超时返回 `503 accounts_busy`。正在运行的账号在下线之前都占名额，等待时间包括让其他账号退出的时间。账号额度用完后，等回答和工具调用结束就下线，仍有会话在用其他额度组的模型时除外。`/p/<实例>` 不受限制。
- `when_all_cooling`：候选全部在冷却时，`soonest`（默认：用冷却最早结束的那个）或 `fail`（交给下一层，或返回错误）。
- 首选实例与未知模型是**图级**设置：`preferred`（不填时用全局默认实例）和 `on_unknown_model`：没有可用实例服务请求的模型时，`preferred`（默认：交给首选实例，由它自己决定，保持今天的行为）或 `reject`（返回 `404 model_not_found`）。只有不可用实例声明服务的模型，同样按未知模型处理。

**份额示例**：成员 agy 70、agy-2 30、openai 50。请求 `gemini-4-carbon-high`（只有两个 agy 能服务）→ 70% 与 30%；请求 `gpt-5.4`（只有 openai 能服务）→ 100%。编辑器的「模型覆盖」面板直接展示这张表（§6.1）。

### 2.4 兜底链（纵向）

求值：

- 请求从会话在这条链上所处的层开始，新会话从第 1 层开始；
- 在该层选出实例后发出请求；只有还能兜底的请求（某个外层的 `failover` 或下一层的 `when` 可能接手）才先拿住第一个事件，其余请求直接流式转发，首个事件只用来记录轨迹：
  - 第一个事件正常（文本、思考或工具调用）→ 开始向客户端输出，会话记住这一层和这个实例；
  - 第一个事件之前失败 → 从失败的实例向上找最近的、条件接受该类别的 `failover`（同组换成员）或后续层的 `when`（下一层），按条件冷却该实例，记入轨迹，转过去；
  - 都不接受 → 错误原样返回客户端；`quota_exhausted`、`rate_limited`、`auth_failed` 即使没有人接手也会冷却该实例，让新会话尽量去别处；
- 首字节之后的错误一律不切换：已经发给客户端的内容收不回来，换实例会让同一条回复前后不一致；
- 一个请求最多尝试 `max_attempts` 个实例（默认 8），兜底总耗时不超过 `max_failover_ms`（默认 60 秒）；嵌套的兜底链（或被引用图的根）自己设了这两个值时，它内部的兜底也受其限制；同一个请求不会用同一个模型两次尝试同一个实例。

`return`：

| 取值 | 行为 |
|---|---|
| `stay`（默认） | 会话切到下层后就留在下层，上下文和缓存保持连续 |
| `when_recovered` | 上层的冷却结束后，从下一个用户轮次起回到上层 |

连线条件 `when`：

```jsonc
"when": {
  "errors": ["quota_exhausted", "rate_limited"],  // 多选，或 ["any"]
  "slow_start_ms": 20000,                         // 可选：这么久没有首字节就放弃这一层
  "cooldown": "auto",                             // "auto"、秒数或 "none"
  "cooldown_scope": "instance"                    // "instance" 或 "instance_model"
}
```

错误类别。判断只看类型化错误，从不匹配错误文本：

| 类别 | 含义 | 来自（现有类型） | `auto` 冷却 |
|---|---|---|---|
| `quota_exhausted` | 额度或计划用尽 | `UpstreamQuotaExhausted`，HTTP `QuotaExhausted` | 到计划额度的重置时间（拒绝信息里写的，或 QuotaCache），最长一天，之后放一个请求再试；未知时 5 分钟。额度分组时（Antigravity 的 Gemini 组、Claude 和 GPT 组）只冷却同组的模型 |
| `rate_limited` | 限流 | `UpstreamRateLimited`，HTTP `RateLimited` | `Retry-After`，没有时 30 秒 |
| `auth_failed` | 未登录、密钥无效、缺少凭据 | HTTP `AuthenticationFailed`、`MissingCredentials` | 直到凭据变化或手动解除 |
| `model_unavailable` | 模型不存在或不可用 | HTTP `NotFound` | 10 分钟，只冷却该实例的这个模型 |
| `context_overflow` | 超出上下文窗口 | `ContextLengthExceeded` | 不冷却 |
| `upstream_unavailable` | 上游 5xx 或过载 | HTTP `UpstreamServer` | 30 秒 |
| `timeout` | 上游超时 | `TurnTimeout`（含 HTTP 超时） | 30 秒 |
| `connection` | 连接或进程中断 | `TransportClosed`、`SpawnProcess`、`UpstreamAgentTerminated`，HTTP `Transport` | 30 秒 |
| `protocol` | 流损坏、空响应 | `CorruptedToolCallStream`、`EmptyUpstreamResponse`，HTTP `Protocol` | 不冷却 |
| `invalid_request` | 上游拒绝了请求本身 | HTTP `InvalidRequest` | 不冷却 |
| `slow_start` | 超过 `slow_start_ms` 没有首字节 | 网关计时 | 不冷却 |
| `any` | 以上全部 | — | 各自的 `auto` |

- 客户端取消不是错误，永远不触发兜底。
- `context_overflow` 命中兜底（例如下一层是窗口更大的模型）时先走兜底；没有命中才进入现有的 Codex 中途压缩逻辑（`codex_rollover`）。
- 有状态 CLI 的失败同样按类型分类：Codex `codexErrorInfo` 的标签映射到对应类别（`usageLimitExceeded` → `quota_exhausted`，`unauthorized` → `auth_failed`，`contextWindowExceeded` → `context_overflow`，`badRequest` → `invalid_request`，`internalServerError`、`serverOverloaded` → `upstream_unavailable`，连接类 → `connection`）；grok 在 `session/new` 上、agy 在 ACP 方法上返回的 `-32000`（需要登录）记为 `auth_failed`；找不到 agy 可执行文件记为 `connection`。Codex 给出 `http_status_code` 时按状态码判断（429 仍是限流）；没有类型的 Codex 错误沿用原有的消息识别。启动实例（agy 实例自己的后端）是这次尝试的一部分，启动失败同样按条件兜底。
- agy 不认识请求的模型时没有独立的错误码。图在选实例时已经按实例的模型目录过滤，只有目录过期时才会遇到，此时按它返回的类型处理。

### 2.5 实例健康与冷却

- 健康属于实例，所有图共享：一个实例额度用尽，在所有图里都算冷却中。
- 冷却记录 `{instance, model?, class, until, trace}`，只在内存，重启后清空。
- 可用 = 已启用、凭据或登录就绪，与现在的就绪状态一致。冷却中的实例仍然可用，只是排在不在冷却中的候选之后。
- 同一个登录的实例共用额度：`quota_exhausted`、`rate_limited` 和 `auth_failed` 同时冷却它们。
- 手动解除冷却是运行时操作，立即生效（§5.1）。

### 2.6 求值过程

```text
route(请求):
  图   ← 生效的图（§3）
  游标 ← 会话在各兜底链上所处的层、在各并列组上的绑定
  循环:
    实例 ← 游标.下一个实例(模型)          // 每一步的决定都写进轨迹
    没有 → 返回 503 no_eligible_instance
    发出请求，拿住第一个事件
    正常 → 更新会话的绑定与所处的层，开始流式输出
    失败 → 类别 ← 错误类别
           下一层的 when 接受该类别，且次数与时间都没超 →
               冷却该实例，游标进入下一层，继续
           否则 → 原样返回错误
```

求值读取一份编译好的只读快照，模型到候选成员的索引已经建好，每个请求只做内存查找，不做 I/O。

### 2.7 全局默认图

- 内置图 `default`，根节点是一个并列组，`auto_members`：新增的实例自动加入，删除的自动移除。自动加入只收「你选择要用的」实例：首选实例、你自己添加的实例、存了密钥的实例，以及通过过一次登录或连通测试的内置实例（记为 `verified_ms`）。只是在环境变量里碰巧有密钥的内置实例、没人登录过的 CLI 不会自动加入（图里点名仍然可以用），避免悄悄用上付费 key。不可用的实例在运行时跳过，它的模型也不进入目录。
- 默认 `select: weighted`、`stick: session`、所有权重为 1，没有兜底层，所以默认不会发生任何跨实例切换。
- `preferred` 就是现在的默认 provider（`active_provider`）：没有实例服务的模型交给它，启动器的默认模型也取自它。`lg provider use <id>` 变成设置首选实例。
- 它可以像普通的图一样编辑：调权重、排除实例（`auto_members.exclude`）、加兜底层；也可以把另一张图设为全局默认。
- 与今天的差异：未显式指定实例的请求不再一律去默认 provider，而是按模型去能服务它的实例；`/v1/models` 返回请求所用的图里、有可用实例服务的模型的并集。Claude Desktop 的模型菜单取图的首选实例的模型。

### 2.8 校验

提交前必须通过：

- 结构：节点 id 唯一；嵌套不超过 4 层；节点不超过 64 个；每条链不超过 8 层；并列组至少一个成员；`weighted` 组至少一个权重大于 0；第 2 层起必须有 `when`。
- 引用：实例存在（不要求当前可用）。
- 条件：类别合法；`slow_start_ms` 在 1 到 600 秒之间。

只警告、不阻止提交：

- 实例当前不可用；
- `stick: request` 的组里有有状态实例；
- 固定的模型不在实例的目录里，或同一实例带着相同的模型重复出现；
- 因额度换成员的组里有两个成员是同一个账号，或设置了 `max_online` 但不同账号的本地 CLI 不足两个；
- `any` 包含 `invalid_request`：本身有问题的请求会把每一层都试一遍（受最大尝试次数限制）。

## 3. 哪张图生效

按顺序，先命中者生效：

1. 请求显式指定：`/p/<instance>`（只有一个实例的图，与今天相同）、`/p/route:<graph>`，或请求头 `x-liftgate-provider`（同样接受这两种写法）；
2. 会话特调：这个会话已提交的专属图（§4.4）；
3. 会话改用的图：会话变更集里的 `use_route` 提交后，这个会话改用指定的图；
4. Harness 绑定：识别出的 harness 绑定的图（§6.4）；
5. 全局默认图。

轨迹和任务遥测用 `source` 记录命中的规则：`path`、`header`、`overlay`、`session`、`harness`、`default`。

图内再由会话的绑定和选择策略决定实例。优化模式的优先级：请求头 `x-liftgate-optimization` 或路径里的 `@mode`，然后是最近的节点设置、实例配置、全局设置。

Harness 的识别：启动器显式声明最可靠（§4.1）；其次是请求特征（Codex 的 `originator`、`detect_harness_by_tools` 的工具集检测、`/claude-desktop` 接口）；都没有就归入「其它客户端」，跟随全局默认图。

## 4. 会话

### 4.1 识别、别名与启动范围

- 网关为每段对话分配稳定的 `ses_…`。今天的亲和键（`x-liftgate-session-id` 等会话头、Codex thread id、Claude Code `metadata.user_id`、`resp:…`、首轮指纹 `conv:…`）成为它的别名：同一请求里同时出现的键归入同一个会话。
- 启动范围：启动器（`lg cx`、`lg cc`、`lg oc`、`lg omp`、`lg pi`、`lg dsh`）每次启动生成一个 `<harness>/<launch_id>`，在子进程的 base URL 前加 `/l/<harness>/<launch_id>`（例如 `http://127.0.0.1:8787/l/codex/l9f3c…/p/route:coding/v1`），网关去掉这一段后带上请求头 `x-liftgate-launch` 继续处理；子进程环境里设置 `LIFTGATE_URL`、`LIFTGATE_LAUNCH_ID`（网关有密钥时还有 `LIFTGATE_API_KEY`）。网关因此确切知道请求来自哪个 harness、哪次启动，不需要猜。桌面应用（`lg cd`、`lg cxa`）仍按 `/claude-desktop` 接口和请求特征识别。
- 「我自己的会话」：`GET /api/sessions/self` 加请求头 `x-liftgate-launch: $LIFTGATE_LAUNCH_ID`，返回这次启动中正在进行的会话。agent 调这个接口时，它所在的会话正等着这次工具调用的结果，所以一定处于进行中；有子 agent 时主会话排在第一。通过 MCP 调用时连接本身带着启动范围，不需要参数（§7.6）。

### 4.2 绑定

- 会话记录每个并列组选中的实例、每条兜底链所处的层，存进 `session-affinity.json`，与今天的亲和一样保存 7 天。
- 提交新规则后绑定继续有效（节点 id 不变）。节点被删、实例被删、或实例不再服务会话请求的模型时，下一个请求重新选择，轨迹里注明原因。
- 会话中途换模型（例如 Codex 的 `/model`），而绑定的实例不服务新模型时，在该组里重新选择。

### 4.3 改绑

- 在会话详情里选目标实例（只列出能服务会话当前模型、且可用的实例），或选「让图重新选择」。
- 改绑是规则改动：进入这个会话的变更集，提交后生效（§5）。进行中的请求不受影响，默认从下一个用户轮次起切换。
- 改绑写成该并列组上的「固定」，优先于选择策略，对 `stick: request` 的组同样有效，直到取消固定。
- 确认时说明跨实例的代价：上游热会话和前缀缓存失效；带签名的思考（Anthropic signed thinking、Gemini thought signatures）不能跨 provider，按现有规则剥离；`previous_response_id` 的续接靠网关保存的历史重放。

### 4.4 会话特调

- 「特调」把当前生效的图复制成这个会话专属的一份（保留节点 id，现有绑定直接沿用），在会话变更集里随意编辑：加实例、改权重、改兜底条件、加层。
- 提交后它成为这个会话的生效图，只影响这个会话。
- 不落盘：只存在于网关内存，会话结束或网关重启即消失。
- 「另存为路由图」：命名后成为普通的持久图（通过一个配置变更集提交），可以同时让这个会话改用新图（清除特调），或把新图绑定到某个 harness。
- 「重置」：删除特调，回到原来的图（同样提交后生效）。
- 基础图之后又有提交时，特调不会自动跟随：页面显示「基于 rev 12，基础图已到 rev 14」，提供对比和「在新版本上重做」（`rebase_overlay` 操作：在新版本上重放生成特调的编辑；某条编辑已经不适用时整批拒绝，什么都不变）。
- 会话时间线：每次提交到会话自己路由的改动记一条（作者、第几轮、做了什么、说明、经人确认时的提议者），只在内存，每个会话保留最近 16 条。

### 4.5 生命周期

- 会话在最后一次活动 7 天后过期（与亲和一致），也可以手动结束；结束时它的特调和会话变更集一并丢弃。
- 网关重启后，会话和绑定从 `session-affinity.json` 恢复；等待额度重置的冷却从 `quota-cooldowns.json` 恢复；Antigravity 实例上次列出的模型从 `agy-catalogs.json` 恢复，实例启动后以新列表为准；特调、会话变更集、其他冷却和轨迹不恢复。
- 内存中最多 2,048 个会话（最久未用的先淘汰），每个会话最多一份特调。

## 5. 变更集与提交

### 5.1 规则与运行时状态

| 规则：只能通过变更集修改，提交后生效 | 运行时状态：即时 |
|---|---|
| 路由图的增删改、全局默认图、harness 绑定、会话特调、会话改绑 | 解除冷却、结束会话、取消进行中的请求、刷新额度 |

实例配置（增删、启停、登录、密钥）沿用现有接口，仍然即时生效；是否也纳入变更集见 §14。

### 5.2 变更集

- 每个变更集有一个作用域：
  - `config`：持久对象（多张图、harness 绑定、全局默认图），一次提交原子生效。草稿保存在 `~/.liftgate/routing/changesets/`（权限 `0600`），网关重启不丢，7 天没有改动自动丢弃。
  - `session:<ses_id>`：只针对一个会话（特调、改绑），只在内存。
- 变更集记录每个被改对象的基础修订、操作日志（可撤销和重做）、作者（面板、CLI 或 agent 及其会话）和说明。
- 所有编辑接口只修改变更集，从不碰生效中的规则。
- 配置作用域的变更集同时最多 32 个，每个最多 500 个操作；会话作用域每个会话最多 1 个。

### 5.3 校验、模拟、对比

- `validate`：执行 §2.8 的检查，错误和警告都定位到节点。
- `simulate`：输入 harness、模型、会话（已有或新建）和假设的失败（例如「openai 额度用尽」），返回与真实轨迹结构相同的结果；可以指定随机种子，结果可复现。
- `diff`：按节点 id 的结构化差异（新增、删除、移动、属性变化），面板把它画成图上的高亮。

### 5.4 提交

- `commit` 先校验，再核对基础修订。基础已被别人修改时返回 `409` 并附上对方的改动；可以在新基础上重放自己的操作日志，无法重放的操作逐条列出。
- 原子性：写盘（原子写）→ 编译新快照 → 一次性替换内存中的快照 → 修订号加一 → 推送事件。
- 生效时机，用来保证请求稳定：
  - 进行中的请求一直使用它开始时的快照；
  - 新会话立即使用新规则；
  - 已有会话默认在下一个用户轮次开始时切换（请求的最后一条输入是用户消息，而不是工具结果），所以 agent 的一次多步工具循环不会中途换实例；提交时可以选 `"apply": "next_request"` 立即切换；
  - 内存中最多保留最近 8 个修订的快照，会话还停在更早的修订时，下一个请求强制切换；实例被删除时立即重新选择。
- 草稿有 `version`，每批编辑、撤销、重做都加一；带 `If-Match` 或 `expect_version` 而版本不符时返回 `412`，不会提交别人刚改过的草稿。
- 路由设置打开「agent 的提交需要我确认」（`agent_commits: review`）时，agent（以及没有标明客户端的调用方）的提交不生效：返回 `202`，变更集标为 `submitted`，等人在面板或 CLI 提交，提交记录写上提议者 `proposed_by`。再编辑这个草稿即撤回。这个开关只有面板和 CLI 能改。

### 5.5 修订、回滚与审计

- 每张持久图保留最近 50 个修订，可以查看任意两个修订之间的差异（`GET /api/routes/{id}/diff?from=&to=`、`lg route compare`）。
- 回滚就是用旧修订开一个变更集再提交（`POST /api/changesets` 带 `from`、`lg route rollback`），同样经过校验和提交。
- 每次提交记录作者、说明、时间和影响范围；会话时间线上也会显示「agent 在第 14 轮提交了特调」。

## 6. 交互设计（Web 面板）

沿用面板现有的风格：一个实体一张安静的列表卡片，添加东西用平铺目录，详情用侧边栏，用实时图解释网关的决定；中性底色、细线、一个强调色，颜色只表示状态；每个页面只有一个明显的主要操作。

### 6.0 信息架构

现有的「路由」页扩成带标签的区域：

| 标签 | 地址 | 内容 | 主要操作 |
|---|---|---|---|
| 总览 | `#/routing` | 实时地图：harness → 图 → 实例，请求沿线流动；冷却徽标；最近的兜底 | 编辑路由图 |
| 路由图 | `#/routing/graphs/<id>` | 图列表与编辑器 | 提交 |
| Harness | `#/routing/harnesses` | harness 与图的绑定 | 提交 |
| 会话 | `#/routing/sessions/<ses_id>` | 会话列表；单个会话的路由、改绑、特调 | 改绑 |
| 轨迹 | `#/routing/traces/<trace_id>` | 一个请求的路由过程 | — |

- 现有的会话池页（`#/sessions`，上游热会话）每一行链接到它所属会话的路由。
- 顶栏统一显示未提交的变更：「2 处未提交的变更」。点开是侧边栏，按作者（面板、CLI、agent）列出所有打开的变更集，每个都可以对比、提交或丢弃；agent 开的草稿也在这里，人可以替它提交或丢弃。
- 别人（CLI 或 agent）提交时，面板弹出一条通知，可以直接打开差异。

### 6.1 路由图编辑器

面板上的编辑器是三栏：左边是图列表（每张图的实例数、层数、会话数和绑定的 harness），中间是图，右边是常开的侧边面板，分「节点」「图设置」「组合模型」「问题」四个标签。图从「请求进入这张图」开始，一层层往下，最后一行写明最后一层也失败时错误返回给客户端；两层之间的条件是一个醒目的标签，没设置时显示为红色。下面的草图是早期的单栏版本，卡片和层的规则不变。

```text
┌ 路由图 ▾  coding · 写代码                 草稿 · 3 处改动 · 基于 rev 12
│                                      [模拟] [对比] [放弃] [ 提交 ]
│
│  第 1 层 · 并列 · 按权重 · 会话固定                                ⋯
│    ┌────────────┐  ┌────────────┐  ┌────────────┐
│    │ ● agy      │  │ ● agy-2    │  │ ◐ openai   │   ＋
│    │ 42 models  │  │ 42 models  │  │ 2 models   │
│    │ w70 · 12   │  │ w30 · 4    │  │ w50 · 7    │
│    └────────────┘  └────────────┘  └────────────┘
│           ┆ 额度用尽 · 限流 · 冷却 自动
│           ▼
│  第 2 层 · 并列 · 按顺序                                            ⋯
│    ┌───────────────────────┐
│    │ ● anthropic           │   ＋
│    │ * -> sonnet-4-6       │
│    └───────────────────────┘
│
│  ＋ 添加兜底层
```

- 卡片：品牌 logo、实例名、模型数、权重（`w70`）、固定在它上面的会话数（`· 12`）、状态点（● 就绪；◐ 冷却中，悬停显示剩余时间；○ 不可用，显示原因）。实例详情页已有的信息不在卡片上重复；卡片一样宽，按权重分流的层在卡片底部显示它占这一层基础权重的比例（配置的比例，不是实际流量），按顺序的层在卡片角上标出顺位；点卡片在右侧面板显示它的属性。选中卡片时，图下方浮出复制、剪切、原地复制、存为片段和删除。
- 横向添加：层末尾的 ＋ 打开实例目录（按登录方式分组：账号登录、官方 API Key、自定义 URL；平铺卡片，可多选）。不可用的实例置灰并写明原因，仍然可以添加，先编排、后登录。
- 纵向添加：底部的「＋ 添加兜底层」，或从卡片底部的手柄向下拖出。新层的默认条件是 `quota_exhausted`，可以马上点连线修改。
- 嵌套：把一张卡片拖到另一张卡片上，菜单给出「组成并列组」和「组成兜底链」。分组显示为带细边框的区域，可以折叠成一张摘要卡片（`3 个实例 · 2 层`）。
- 排序：同一层左右拖动（`priority` 组的顺序就是优先级）；拖到别的层就是移动。删除一层时，下面的层接到上一层，各自的条件保留。
- 属性栏：
  - 实例节点：实例、参与的模型（全部、仅这些、排除这些）、模型映射（含「任何模型 →」一行）、优化模式、在组里的权重和按模型的权重；
  - 并列组：选择策略（分段按钮：按权重、按顺序）、粘性（会话固定、每个请求；选后者时说明缓存与热会话的代价）、全部冷却时、未知模型时、首选实例；
  - 兜底链：返回策略、最大尝试次数、最长兜底时间。
- 模型覆盖：并列组属性栏里的「模型」标签，也可以在顶部切换成全图视图。行是模型（可搜索，可只看「单点」），列是成员，格子里是该模型实际分到的份额（如 `70%`）。点格子可以让这个实例不参与该模型，或单独调这个模型的权重。
- 实时叠加：图右上角「编辑 / 实时 / 模拟」切到「实时」后，请求沿卡片流动（颜色按 harness 区分），冷却倒计时实时更新；刚发生的兜底在连线上闪一下，点开就是那次轨迹。
- 生效中的图是只读的：任何编辑动作都会自动开一个草稿，顶栏切换成「草稿」状态，不需要先点「编辑」。
- 草稿内可以无限撤销和重做。

键盘：

| 按键 | 作用 |
|---|---|
| ← → | 在同一层内移动选中 |
| ↑ ↓ | 跨层移动选中 |
| Enter | 打开属性栏 |
| ⌘C / ⌘X / ⌘V | 复制、剪切、粘贴（§6.3） |
| ⇧⌘V | 粘贴为新的兜底层 |
| ⌘D | 原地复制一份 |
| ⌫ | 删除（草稿内可撤销，不弹确认） |
| ⌘Z / ⇧⌘Z | 撤销、重做 |
| ⌘↩ | 提交 |

### 6.2 连线条件

点击两层之间的连线，打开条件面板：

```text
进入第 2 层的条件（只在首字节之前）
  额度与限流    [✓] 额度用尽    [✓] 限流
  认证与模型    [ ] 认证失败    [ ] 模型不可用    [ ] 超出上下文
  上游故障      [ ] 上游不可用  [ ] 超时    [ ] 连接中断    [ ] 协议错误
  请求本身      [ ] 请求被拒
  [ ] 任何错误                          勾选后其余选项变灰
  冷却          (•) 自动   ( ) 固定 [300] 秒   ( ) 不冷却
  冷却范围      (•) 整个实例   ( ) 仅该模型
  最近 24 小时会触发这一条件的失败：17 次   查看轨迹 ›
```

- 每个类别悬停显示含义和自动冷却的时长。
- 「最近 24 小时会触发……」根据已有轨迹统计，帮助判断条件选得是否合适。
- 选「任何错误」时提示它包括「请求被拒」。
- 第一层上方没有连线；第 2 层起，连线条件不能为空。

### 6.3 复制粘贴

- 选择：单击；⇧ 点击或框选可以多选（同一个父节点下）。
- 复制的是选中的节点连同子树，带着它们相对父节点的属性（权重、条件）。
- 粘贴位置：

| 操作 | 结果 |
|---|---|
| 选中卡片后 ⌘V | 作为它右侧的并列成员 |
| ⇧⌘V | 作为当前层下方的新兜底层 |
| 拖进分组 | 成为分组里的成员 |
| 未选中任何节点时 ⌘V | 追加到第 1 层末尾 |

- 粘贴生成新的节点 id。属性不适用于新位置时（例如把带 `when` 的一层粘成并列成员），丢弃该属性并在提示条里说明，可以一键撤销。
- 片段引用的实例在本机不存在时（例如从别人那里粘来的），卡片标红，提供「替换为……」。
- 剪贴板同时写入 `application/x-liftgate-route+json` 和纯文本 JSON：可以贴到聊天或文件里，再贴回来；粘贴纯文本 JSON 同样能识别。
- 跨图、跨会话：在一个标签页里复制，在另一张图或会话特调里粘贴。
- 整张图：列表里的「复制一份」即另存为新图（新 id、新名称）。
- 片段库：把常用组合存成片段（`~/.liftgate/routing/fragments.json`，最多 64 个），在「添加」对话框的「片段」页签里插入；CLI 用 `lg route fragment`，agent 用 `paste` 的 `library` 字段。粘贴的是片段当时的内容，之后修改或删除片段不影响已经粘贴的图。
- REST 和 MCP 的 `paste` 操作直接接受同一种片段 JSON（§7.3），agent 也能复制粘贴。

### 6.4 Harness 绑定

页面示意：

| Harness | 识别方式 | 使用的图 | 模型 | 会话 |
|---|---|---|---|---|
| 全局默认 | — | `default`（所有实例）▾ | 87 | — |
| Codex | 启动器 `lg cx`、`lg cxa`；自动识别 | 跟随默认 ▾ | 87 | 12 |
| Claude Code | 启动器 `lg cc`；自动识别 | `coding` ▾ | 44 | 3 |
| Claude Desktop | 启动器 `lg cd`（`/claude-desktop` 接口） | 跟随默认 ▾ | 87 | 0 |
| OpenCode | 启动器 `lg oc`；自动识别 | 跟随默认 ▾ | 87 | 0 |
| Oh My Pi | 启动器 `lg omp`；自动识别 | 跟随默认 ▾ | 87 | 1 |
| Pi | 启动器 `lg pi`；自动识别 | 跟随默认 ▾ | 87 | 0 |
| DeepSeek Harness | 启动器 `lg dsh`；自动识别 | 跟随默认 ▾ | 87 | 0 |
| 其它客户端 | 未识别的 SDK 与工具 | 跟随默认 ▾ | 87 | 1 |

- 每行一个 harness（logo、名称、识别方式），下拉选择图，默认「跟随默认」。
- 「模型」一列打开侧边栏，预览这个 harness 将看到的模型目录；启动器给 harness 生成模型菜单时用的就是这张图的目录。
- 修改即进入配置变更集，页面底部出现「1 处未提交的更改 · 对比 · 提交」。
- 页面顶部一行说明优先级：启动器 `-P` 显式指定 > harness 绑定 > 全局默认图。
- 提交前说明影响：「提交后，12 个进行中的 Codex 会话将在下一个用户轮次切换」。

### 6.5 会话

- 列表，一行一个会话：harness logo、会话标题、`实例 · 模型`、所用的图（特调的带「特调」标记）、状态点（进行中或空闲）、最后活动时间；可以按 harness、图、实例筛选。
- 详情：
  - 上半部分是生效图的只读渲染：这个会话走过的路径加粗、绑定的实例高亮、所处的层有标记；
  - 下半部分是轮次时间线，每轮一行（时间、模型、实例、首字节耗时、结果、兜底跳转），点开就是这一轮的轨迹（§6.6）；
  - 操作：改绑（主要操作）、特调、另存为路由图、重置特调、结束会话。
- 改绑：选目标实例（只列出能服务当前模型、且可用的）→ 确认框说明代价（§4.3）和生效时机（下一个用户轮次或立即）→ 提交。界面上是一个连续的流程，背后仍是「开变更集、提交」两步。
- 特调：上半部分切换成可编辑的图（与 §6.1 的编辑器相同，只作用于这个会话），顶栏显示「会话特调 · 草稿」；提交后会话带上「特调」标记。
- 另存为：对话框填写 id 和名称，可以勾选「此会话改用新图」和「绑定到 Codex」；背后生成一个配置变更集并提交。
- 结束会话、删除图等删除类操作先弹确认，列出会失去什么、保留什么。

### 6.6 轨迹

- 每个请求一条轨迹，出现在会话时间线和「轨迹」标签里。
- 左侧是步骤列表：
  1. 解析：哪条规则选了哪张图、哪个修订；
  2. 每个并列组的决定：固定、按权重抽中（附各成员的权重和抽签值）、按顺序；
  3. 每次尝试：实例、模型、首字节耗时、结果、错误类别；
  4. 每条兜底连线：命中的条件、冷却到何时；
  5. 最终结果。
- 右侧是同一张图，走过的节点和连线按结果着色（成功、失败、跳过）；跳过的节点悬停显示原因（不服务该模型、冷却中、不可用）。
- 可以复制轨迹 JSON。轨迹里没有提示词内容和密钥，会话只显示 `ses_…` 和别名的前几位。

### 6.7 窄屏与无障碍

- 窄屏下各层纵向排列，成员变成列表行；拖动换成每行的「移动到……」菜单；属性栏变成底部弹层。
- 所有操作都有键盘路径；状态不只靠颜色区分（圆点加文字）。
- 交付前在浅色、深色、手机宽度和英文界面下截图检查。

## 7. 接口

### 7.1 约定

- 新接口放在 `/api/` 下：`/api/routes`、`/api/changesets`、`/api/sessions`、`/api/traces`、`/api/instances`、`/api/harnesses`、`/api/guide`。现有的 `/api/telemetry/*` 保持不变；PR #59 新增的 `/api/telemetry/routes*`（未发布）由这一套取代。
- 认证与现在相同：配置了 API key 就必须携带；没有 key 的网关只服务回环地址。写接口保留同源检查（`dashboard_origin_ok`）。任何接口都不返回密钥。
- 错误沿用现有的 OpenAI 风格信封和稳定的 `code`。
- 草稿带 `version`，图带 `revision`，响应头的 `ETag` 分别是 `"v<version>"` 和 `"r<revision>"`；`If-None-Match` 未变时返回 `304`；编辑和提交可以带 `If-Match`，版本不符返回 `412 precondition_failed`。
- 请求头 `X-Liftgate-Client` 取 `dashboard`、`cli` 或 `agent`，标明作者，写入审计。

### 7.2 路由图与变更集

| 接口 | 作用 |
|---|---|
| `GET /api/routes` | 所有图：id、名称、修订、摘要、绑定它的 harness |
| `GET /api/routes/{id}` | 生效中的图 |
| `GET /api/routes/{id}/catalog` | 图的模型目录：每个模型由哪些实例服务、各占多少份额 |
| `GET /api/routes/{id}/revisions`、`GET /api/routes/{id}/revisions/{rev}` | 修订历史与某个修订 |
| `GET /api/routes/{id}/diff?from=&to=` | 两个修订之间的结构化差异 |
| `GET /api/routing` | 当前的全局默认图、harness 绑定、修订号 |
| `GET`、`PUT /api/routing/settings` | 路由设置：`agent_commits`（`direct` 或 `review`）；只有面板和 CLI 能改 |
| `GET /api/routing/events` | 路由事件的实时推送（SSE）：提交，草稿的打开、编辑、提交审核、提交、丢弃，设置与片段的变化 |
| `POST /api/changesets` | 开一个变更集：`{"scope": "config"}` 或 `{"scope": {"session": "ses_…"}}`，可选 `"from": {"route": "coding", "revision": 9}` |
| `GET /api/changesets`、`GET /api/changesets/{cs}` | 打开的变更集、草稿内容与操作日志 |
| `POST /api/changesets/{cs}/ops` | 一批编辑操作（§7.3），返回更新后的草稿和校验摘要 |
| `POST /api/changesets/{cs}/undo`、`/redo` | 撤销、重做 |
| `GET /api/changesets/{cs}/diff` | 与基础修订的结构化差异 |
| `GET /api/changesets/{cs}/catalog` | 草稿图的模型目录：提交前看出编辑对模型覆盖的影响 |
| `POST /api/changesets/{cs}/validate` | 校验 |
| `POST /api/changesets/{cs}/simulate` | 模拟（§5.3） |
| `POST /api/changesets/{cs}/commit` | 提交：`{"message": "…", "apply": "next_user_turn"}`；基础修订已变时返回 `409`，版本不符返回 `412`，agent 的提交需要确认时返回 `202` |
| `DELETE /api/changesets/{cs}` | 丢弃 |
| `GET /api/fragments`、`GET`、`PUT`、`DELETE /api/fragments/{name}` | 片段库 |

### 7.3 编辑操作

| 操作 | 参数 | 作用 |
|---|---|---|
| `create_route` | `id`、`name`、可选 `from`（已有的图或片段） | 新建一张图 |
| `delete_route` | `id` | 删除一张图（仍被绑定时校验失败） |
| `add` | `parent`、`index`、`node` | 在并列组里加成员，或在兜底链里加层 |
| `remove` | `node` | 删除节点及其子树 |
| `move` | `node`、`parent`、`index` | 移动节点 |
| `update` | `node`、`set` | 修改属性：权重、策略、条件、模型过滤与映射、优化模式 |
| `wrap` | `nodes`、`kind` | 把同一父节点下的几个节点组成并列组或兜底链 |
| `unwrap` | `node` | 拆开分组 |
| `paste` | `fragment` 或 `library`（片段库里的名字）、`at`、`axis`（`horizontal`、`vertical` 或 `inside`） | 粘贴片段，生成新 id |
| `replace` | `route`、`document` | 用完整文档替换一张图 |
| `set_default` | `route` | 设置全局默认图 |
| `bind_harness` | `harness`、`route` 或 `null` | 绑定或解除 harness |
| `rebind` | `instance` 或 `null` | （会话作用域）把会话固定到实例（写在它所在的并列组上），或取消固定、让图重新选择 |
| `use_route` | `route` 或 `null` | （会话作用域）让会话改用另一张图，`null` 回到 harness 绑定 |
| `reset_overlay` | — | （会话作用域）删除特调 |
| `rebase_overlay` | — | （会话作用域）在基础图的当前版本上重放生成特调的编辑 |

「另存为路由图」不是编辑操作，而是会话变更集上的接口 `POST /api/changesets/{cs}/save-as`（`id`、`name`、`switch_session`、`bind_harness`）：它生成一个配置变更集并提交。

示例：

```http
POST /api/changesets/cs_8k2/ops
Content-Type: application/json

[
  { "op": "add", "parent": "n2", "index": 3,
    "node": { "kind": "instance", "instance": "codex-app-server", "weight": 20 } },
  { "op": "update", "node": "n6",
    "set": { "when": { "errors": ["any"], "cooldown": "auto" } } }
]
```

### 7.4 会话、轨迹与实例

| 接口 | 作用 | 类别 |
|---|---|---|
| `GET /api/sessions` | 会话列表，可按 harness、图、实例、是否进行中筛选 | 读 |
| `GET /api/sessions/self` | 调用者自己的会话（请求头 `x-liftgate-launch`，或 MCP 连接的启动范围） | 读 |
| `GET /api/sessions/{id}` | 会话详情：生效的图（是否特调）、绑定、所处的层、统计 | 读 |
| `GET /api/sessions/{id}/traces` | 这个会话最近的轨迹 | 读 |
| `POST /api/sessions/{id}/end` | 结束会话 | 运行时 |
| `GET /api/traces`、`GET /api/traces/{id}` | 轨迹列表（按会话、图、实例、结果筛选）与单条轨迹 | 读 |
| `GET /api/traces/stream` | 轨迹的实时推送（SSE） | 读 |
| `GET /api/instances` | 实例、就绪状态、模型数、健康与冷却 | 读 |
| `DELETE /api/instances/{id}/cooldowns` | 解除冷却，可以加 `?model=` | 运行时 |
| `GET /api/harnesses` | 已知的 harness、识别方式、当前绑定、会话数 | 读 |

### 7.5 指南 API

- `GET /api/guide` 返回 JSON：网关版本、认证方式、约定（草稿与提交、生效时机、错误格式）、主题列表、全部操作（每个接口的 id、方法、路径、说明、是否写操作、是否需要提交、对应的 MCP 工具）和常用流程。
- `GET /api/guide/{topic}` 返回 Markdown。主题：`overview`、`routing`、`changesets`、`sessions`、`self-tuning`、`traces`、`instances`、`mcp`、`errors`。
- `GET /api/openapi.json`：机器可读的完整接口描述。
- `GET /llms.txt`：最短的入口，指向上面三个。
- 单一来源：所有接口在一张操作注册表里声明一次（方法、路径、输入输出 schema、说明、类别），HTTP 路由、OpenAPI、指南和 MCP 工具都由它生成；有测试保证每个挂载的路由都在注册表里，文档不会与实现脱节。
- 启动器在子进程环境里设置 `LIFTGATE_URL`，agent 只要知道 `$LIFTGATE_URL/api/guide` 就能找到其余一切。

### 7.6 MCP

- 传输：网关上的 `POST /mcp`（MCP Streamable HTTP，协议版本与现有的回环工具桥一致，`2025-11-25`），以及 `lg mcp` 标准输入输出桥（从本机状态读取网关地址和密钥，密钥不出现在命令行上）。
- 工具与 REST 操作一一对应，由注册表生成（`liftgate_<操作 id>`），例如 `liftgate_guide`、`liftgate_guide_topic`、`liftgate_routes_list`、`liftgate_route_get`、`liftgate_changeset_open`、`liftgate_changeset_edit`、`liftgate_changeset_validate`、`liftgate_changeset_simulate`、`liftgate_changeset_diff`、`liftgate_changeset_commit`、`liftgate_changeset_discard`、`liftgate_session_self`、`liftgate_traces_list`、`liftgate_instances_list`、`liftgate_instance_cooldowns_clear`。工具的参数是操作的路径、查询参数加上请求体的字段；工具调用在网关内部经过同一个路由器执行，作者记为 agent。
- 工具注解：读接口标 `readOnlyHint`；提交和删除类标 `destructiveHint`，harness 会按自己的规则请用户确认。
- 服务端的 `instructions` 写明：先在变更集里编辑，模拟确认，全部完成后只提交一次；编辑过程中不要提交。
- 资源：每个指南主题 `liftgate://guide/{topic}`（Markdown）；生效中的路由 `liftgate://routes`、`liftgate://routes/{id}`、`liftgate://sessions/self/route`、`liftgate://sessions/{id}/route`（JSON，读取时现取），`resources/templates/list` 列出其中的模板。
- 路由设置不是工具：agent 不能关掉对自己提交的确认。
- 启动器加 `--mcp` 时（Codex、Claude Code、OpenCode、Oh My Pi、Pi、DeepSeek Harness），为这次启动把 `lg mcp --launch <harness>/<launch>` 加进 harness 的会话级配置（Codex 的 `-c mcp_servers.liftgate…`、Claude Code 的 `--mcp-config`、OpenCode 的 `OPENCODE_CONFIG_CONTENT`、Oh My Pi 与 Pi 会话扩展里的 `pi.registerMcpServer`、DeepSeek Harness 会话级的 `--patch`），不改任何全局配置；连接带着启动范围，`liftgate_session_self` 和 `{"session": "self"}` 不需要会话 id。

### 7.7 agent 自助调整的流程

```text
1  GET  /api/guide/self-tuning                                     读指南
2  GET  /api/sessions/self                                         找到自己的会话 ses_7f2c 和它生效的图
3  POST /api/changesets          {"scope":{"session":"ses_7f2c"}}   → cs_91a
4  POST /api/changesets/cs_91a/ops      [ …加一个兜底层… ]           只改草稿
5  POST /api/changesets/cs_91a/simulate {"model":"gpt-5.4",
        "failures":[{"instance":"openai","error":"quota_exhausted"}]}
6  POST /api/changesets/cs_91a/commit   {"apply":"next_user_turn",
        "message":"openai 额度用尽时转 anthropic"}
```

第 1 到 5 步期间，这个会话的请求一直按原来的规则走；第 6 步之后，从下一个用户轮次起生效。

### 7.8 全量能力的接口覆盖

| 能力 | 现有接口 | 本设计新增或调整 | 类别 |
|---|---|---|---|
| 实例、模型目录 | `GET /api/telemetry/providers[/{id}]`、`/v1/models`、`/p/<id>/v1/models` | `GET /api/instances`（含健康与冷却）、`GET /api/routes/{id}/catalog` | 读 |
| 实例增删改、启停、fork、登录、测试 | `POST /api/telemetry/providers/*` | — | 配置，即时 |
| 计划额度 | `GET /api/telemetry/quota` | — | 读 |
| 路由图、全局默认图、harness 绑定 | — | `/api/routes`、`/api/changesets` | 规则，需提交 |
| 会话路由、改绑、特调 | — | `/api/sessions`，会话作用域的变更集 | 读；规则，需提交 |
| 轨迹 | — | `/api/traces` | 读 |
| 冷却 | — | `DELETE /api/instances/{id}/cooldowns` | 运行时 |
| 优化策略 | `POST /api/telemetry/optimization` | — | 配置，即时 |
| 视觉卸载、MCP 工具桥、缓存与上下文抓取设置 | `POST /api/telemetry/vision-offload`、`/mcp-tool-bridge`、`/cache-config`、`/context-capture` | — | 配置，即时 |
| 默认模型（`lg m`） | 无 | `GET`、`PUT /api/settings/default-model` | 配置，即时 |
| 出站代理（`lg proxy`） | 无 | `GET`、`PUT /api/settings/proxy` | 配置，即时 |
| 路由设置（agent 的提交是否要确认） | — | `GET`、`PUT /api/routing/settings`（只限面板和 CLI） | 配置，即时 |
| 片段库 | — | `/api/fragments` | 配置，即时 |
| 路由事件 | — | `GET /api/routing/events` | 读 |
| 调度器、自动更新 | `/api/telemetry/scheduler*`、`POST /api/telemetry/auto-update` | — | 配置，即时 |
| 上游热会话 | 快照、`POST /api/telemetry/sessions/{id}/close` | — | 运行时 |
| 用量、价格、工具调用、上下文抓取 | `/api/telemetry/usage*`、`/pricing`、`/tool-calls*`、`/context-captures*` | — | 读、配置 |
| 网关关闭 | `POST /api/admin/shutdown`（令牌） | — | 本机管理 |
| 自升级、写 harness 全局配置、安装 agy | 无，只有 CLI | 默认不开放；是否在回环地址加确认后开放见 §14 | 本机管理 |

已有接口也全部登记进操作注册表，所以它们同样出现在指南、OpenAPI 和 MCP 里。

## 8. CLI

- `lg route`：`ls`、`show [<id>] [--revision]`（树形，附模型目录与绑定）、`new <id> [--from|--file]`、`add`、`edit <id> [--file]`（把图的 JSON 打开到 `$EDITOR`，保存时校验）、`rm`、`default <id>`、`bind <harness> <id|default>`、`changesets`、`diff`、`commit [--rebase] [--now]`、`discard`、`history`、`revisions <id>`、`rollback <id> <rev>`、`compare <id> <from> [<to>]`、`fragment [ls | show | save | rm | paste]`、`settings [--agent-commits direct|review]`。`lg route add <id> --member … --fallback …` 是快捷写法，生成「主成员并列组 + 备用并列组」的两层图。网关在运行时走它的接口，离线时直接改本地的 `routing/`。
- `lg session`：`ls`、`show <id|self>`、`rebind <id> <instance|auto>`、`use <id> <route|default>`、`tune <id> [--file]`（会话特调，在 `$EDITOR` 里编辑）、`reset`、`rebase`（在基础图的新版本上重做特调）、`save <id> <route-id> [--bind <harness>]`、`traces`、`end`。
- `lg trace [<id>] [--follow]`、`lg cooldown [ls | clear <instance> [--model]]`、`lg mcp [--launch]`、`lg guide [topic] [--openapi]`。
- 与面板相同：写操作先进草稿，`commit` 才生效；人在终端里明确要求时可以加 `--commit` 一步完成。

## 9. 存储与上限

| 位置 | 内容 | 持久 | 上限 |
|---|---|---|---|
| `~/.liftgate/routing/graphs/<id>.json` | 路由图（含修订号） | 是，`0600`，原子写 | 64 张图，每张 64 个节点，展开引用后 512 个 |
| `~/.liftgate/routing/revisions/<id>/` | 历史修订 | 是 | 每张图 50 个 |
| `~/.liftgate/routing/bindings.json` | 全局默认图、harness 绑定 | 是 | — |
| `~/.liftgate/routing/changesets/` | 配置变更集草稿 | 是，7 天 | 32 个 |
| `~/.liftgate/routing/fragments.json` | 片段库 | 是，`0600`，原子写 | 64 个片段 |
| `~/.liftgate/routing/settings.json` | 路由设置（`agent_commits`） | 是，`0600`，原子写 | — |
| `~/.liftgate/session-affinity.json` | 会话、别名、绑定、所处的层 | 是，7 天 | 2,048 个会话 |
| 内存 | 会话特调、会话变更集、会话时间线 | 否 | 每个会话 1 份，时间线 16 条 |
| `~/.liftgate/quota-cooldowns.json` | 等待额度重置的冷却 | 是，到冷却结束，`0600`，原子写 | 1,024 条 |
| `~/.liftgate/agy-catalogs.json` | 每个 Antigravity 实例上次列出的模型 | 是，到换账号或改启动设置，`0600`，原子写 | 4 MiB |
| 内存 | 实例健康与其他冷却 | 否 | 每个实例每个模型或额度组 1 条 |
| 内存 | 轨迹 | 否 | 最近 2,048 条，每个会话最近 64 条 |
| 内存 | 编译后的快照 | 否 | 最近 8 个修订 |

## 10. 不变量（同步修改 AGENTS.md）

- 路由顺序：显式实例或图 → 会话特调 → 会话改用的图 → harness 绑定 → 全局默认图；图内由会话的固定、绑定和选择策略决定实例。
- 默认图的自动成员只收用户选择要用的实例（§2.7）。
- 跨实例切换只沿着用户或 agent 配置并提交过的兜底连线发生，只在首字节之前，只看类型化错误；全局默认图没有兜底层。
- 规则只通过提交改变；进行中的请求永不换实例；已有会话默认在下一个用户轮次切换。
- 会话特调不落盘。
- 图之间的引用在编译时展开，不允许循环，最多 4 层；被引用的图不能删除。
- 路由设置要求确认时，agent 的提交只是提交审核，由人提交才生效；这个开关只有面板和 CLI 能改。
- 轨迹、指南和 MCP 不包含提示词内容和密钥。
- 写接口保留同源检查，MCP 与 REST 的认证相同。
- 所有缓冲和集合都有上限（§9）。

## 11. 与现状和 PR #59 的关系

- PR #59 的扁平路由就是一条两层的兜底链：第 1 层是主成员的并列组（按权重或顺序），第 2 层是备用成员的并列组（按顺序），连线条件 `quota_exhausted`。它重构后的类型化错误分类、拿住首个事件的尝试循环、冷却与兜底记录、`write_off_workers` 等都直接复用。
- 建议 PR #59 先不合并，在它的基础上实现 P1。它从未发布，`routes.json` 不需要迁移。
- `active_provider` 成为全局默认图的首选实例，`lg provider use` 继续可用。
- `/p/<instance>`、`/p/@mode`、`x-liftgate-provider`、`x-liftgate-optimization` 的行为不变。
- `session-affinity.json` 的旧条目照常读取，视为在全局默认图根并列组上的绑定。

## 12. 模块划分

| crate | 内容 |
|---|---|
| `liftgate-route-graph`（新） | 图文档类型、校验、编辑操作（含粘贴、撤销）、结构化差异、编译成只读快照；无异步运行时、HTTP、I/O |
| `liftgate-route-orchestrator`（重写） | 求值游标（选择、粘性、逐层兜底）、实例健康与冷却、轨迹生成；无异步运行时、HTTP、I/O |
| `liftgate-online-accounts`（新） | 并列组的 `max_online`：各账号进行中的轮次，以及为另一个账号腾位置的步骤（启动、让空闲账号下线、等待）；不含进程管理 |
| `liftgate-routing-store`（新） | 图、绑定、修订、配置变更集、片段库和路由设置的持久化，原子写；无异步运行时、HTTP |
| `liftgate-session-registry`（新） | 会话、别名归并、启动范围、特调与待生效的改动，有上限的 LRU；无异步运行时、HTTP |
| `liftgate-routing`（新） | 协调者：选图、求值、会话、冷却、轨迹，变更集（打开、编辑、撤销、对比、校验、模拟、提交、审核、另存、回滚），片段库与路由设置，路由事件与会话时间线；无异步运行时、HTTP |
| `liftgate-state-file`（新） | JSON 状态文件的读取与 `0600` 原子写 |
| `liftgate-api-catalog`（新） | 操作注册表，生成 OpenAPI、指南和 MCP 工具定义 |
| `liftgate-mcp-gateway`（新） | MCP 服务（HTTP 与 stdio 桥），把工具调用转成操作 |
| `liftgate-server` | 接口处理；分发循环接入求值游标；轨迹与事件推送 |
| `liftgate-core`、`liftgate-cli-args`、`liftgate-tui` | `lg route`、`lg session`、`lg trace`、`lg mcp`、`lg guide`；启动器的启动范围与 `--mcp` |
| `web/` | 路由区域的五个标签页与未提交变更的侧边栏 |

`liftgate-provider-registry` 回到只管实例与凭据，不再持有路由。

## 13. 分期

| 阶段 | 内容 | 验收 |
|---|---|---|
| P1 后端核心 | 图模型与校验、编排器、存储、全局默认图（按模型路由、目录并集）、会话与启动范围、变更集与提交（含生效时机）、轨迹、REST、`lg route` 与 `lg session` 基础命令；补齐缺少的错误类型 | 默认图下除按模型路由外行为不变；PR #59 的所有场景用两层图表达并通过测试；编辑期间请求不变，提交后下一轮生效 |
| P2 面板 | 五个标签页：编辑器（横向、纵向、嵌套、条件、模型覆盖、复制粘贴、撤销）、harness 绑定、会话（改绑、特调、另存）、轨迹，以及未提交变更的侧边栏。全部实现：分层编辑、拖动排序与拖动分组、方向键选择、条件面板（附近一天各类失败的次数）、实例目录、属性栏、复制粘贴与快捷键、片段与图引用、撤销重做、模拟、模型覆盖矩阵、编辑器上的实时叠加、提交对话框（含差异与影响）、harness 绑定（含模型目录）、会话详情（时间线、特调落后提示与重做）、轨迹（含路径图）、未提交变更侧边栏（含待确认的 agent 提交）、他人提交时的通知 | 浅色、深色、手机宽度、英文界面截图检查（已完成） |
| P3 agent 接口 | 操作注册表、指南 API、OpenAPI、`/llms.txt`、MCP（HTTP 与 `lg mcp`）、启动器 `--mcp` 与环境变量、`self-tuning` 指南 | 端到端：agent 通过 MCP 编辑自己会话的路由，提交前后请求都符合预期 |
| P4 增强 | 全部实现：`least_busy`、`slow_start`；`quota` 策略接入额度缓存（额度用尽按重置时间冷却）；片段库；图之间的引用；`/api/settings/default-model` 与 `/api/settings/proxy`；agent 提交的确认开关；路由事件、草稿版本（`ETag`、`If-Match`）、修订对比与回滚；特调在新版本上重做 | 端到端测试覆盖引用、片段、确认、ETag、回滚与 MCP 实时资源 |

## 14. 已确认的决定

1. 全局默认图按模型路由；`lg provider use` 设置首选实例。
2. 同名模型视为同一个模型，需要区分时用 `model@instance`；模型菜单默认按实例分开列出同名模型，要按权重合成一个模型时用组合模型（`model_groups`）。
3. 会话特调在网关重启后消失（不落盘），需要保留时另存为路由图。
4. agent 提交默认不需要人确认；路由设置里有开关（`agent_commits: review`），打开后 agent 的提交等人在面板或 CLI 确认。所有提交都记录作者（经确认的还记录提议的 agent），面板列出所有打开的变更集。
5. agent 可以编辑全部路由规则；指南建议只改自己的会话，除非用户要求。
6. 实例配置（增删、启停、密钥）不纳入变更集，照旧即时生效。
7. `stick: request` 允许用于有状态实例，校验给出警告。
8. PR #59 不合并，在其上实现。
