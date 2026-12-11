/** Strings of the Connect view's Agent / MCP section: how an agent drives Liftgate over MCP or REST. */

const zh = {
  tabs: { aria: "Agent / MCP", connect: "接入方式", operations: "操作", guide: "指南" },
  connect: {
    title: "接入 Agent",
    sub: "Agent 通过 MCP 或 REST 查看路由、用量和额度，并以草稿 → 提交的方式调整路由。",
    aria: "接入方式",
    terminal: "终端",
    tab: {
      launcher: "lg 启动器",
      codex: "Codex",
      claude: "Claude Code",
      opencode: "OpenCode",
      json: "其他 MCP 客户端",
      rest: "REST",
    },
    hint: {
      launcher: "只给这次会话加上 Liftgate 的 MCP 工具，并带上会话范围：Agent 用 self 指代自己的会话。",
      codex: "所有 Codex 会话都能用；不经过启动器时没有会话范围。",
      claude: "stdio 走本机的 lg mcp，或直接连 HTTP 端点。",
      opencode: "写在 mcp 字段下。",
      json: "大多数客户端接受 mcpServers 配置，stdio 与 HTTP 二选一。",
      rest: "先读指南，再调用操作。带上 X-Liftgate-Client: agent，提交记录会写明是 Agent 改的。",
    },
  },
  endpoints: {
    title: "端点",
    rest: "REST 接口",
    mcpHttp: "MCP（HTTP）",
    mcpStdio: "MCP（stdio）",
    docs: "文档",
    auth: "认证",
    keyed: "Authorization: Bearer $LIFTGATE_API_KEY",
    keyless: "不需要 Key，只在本机回环上应答",
    commits: "Agent 的提交",
    commitsDirect: "直接生效",
    commitsReview: "等你审核",
    commitsHint: "只有你能改，Agent 不能。",
    openRouting: "路由设置",
  },
  prompt: {
    title: "开场提示词",
    sub: "贴进对话或项目说明，Agent 会先读指南再动手。",
    text: (base: string, keyed: boolean) =>
      [
        `你可以通过 Liftgate 网关（${base}）的 API 查看并调整自己使用的路由、实例、用量和额度。`,
        "",
        `1. 先读 GET ${base}/api/guide（MCP 工具 liftgate_guide），需要细节再读 /api/guide/{topic}。`,
        "2. 每个请求带上 X-Liftgate-Client: agent；要指代当前会话时带上 X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID（启动器已设好这个环境变量）。",
        keyed ? "3. 网关需要 Key：请求头 Authorization: Bearer $LIFTGATE_API_KEY。不要索要或打印 Key 的值。" : "3. 不要读取或索要任何 API Key，所有接口都不会返回 Key。",
        "4. 路由规则只能通过 changeset 修改：打开草稿 → 编辑 → validate / simulate → 最后只 commit 一次，提交说明写清楚原因。",
        "5. 实例配置、设置、冷却、结束会话这类操作立即生效，执行前先问我。",
        "6. 用量和额度：GET /api/telemetry/usage、/api/telemetry/quota、/api/telemetry/quota/estimates（每个额度窗口折合多少美元）。",
      ].join("\n"),
  },
  conventions: { title: "规则", sub: "指南要求每个 Agent 遵守的约定。" },
  workflows: { title: "常见任务", sub: "每个任务的调用顺序；{id} 换成上一步返回的 id。", topic: "主题" },
  operations: {
    title: "全部操作",
    sub: (n: number, tools: number) => `${n} 个操作，其中 ${tools} 个也是 MCP 工具。`,
    search: "搜索路径、工具名或说明",
    tag: "分类",
    allTags: "全部分类",
    kind: { read: "只读", draft: "草稿", commit: "提交", immediate: "立即生效" },
    col: { method: "方法", path: "路径", tool: "MCP 工具", kind: "类型", summary: "说明" },
    none: "没有匹配的操作",
    needsCommit: "提交后才生效",
  },
  topics: { title: "指南主题", sub: "GET /api/guide/{topic} 返回的 Markdown。", loading: "读取中…" },
  unavailable: "这个网关还不提供 Agent 指南（/api/guide）。升级网关后再打开这一页。",
};

export type AgentsMessages = typeof zh;

const en: AgentsMessages = {
  tabs: { aria: "Agent / MCP", connect: "Setup", operations: "Operations", guide: "Guide" },
  connect: {
    title: "Connect an agent",
    sub: "Agents read routing, usage and quota, and change routing through drafts they commit, over MCP or REST.",
    aria: "Ways to connect",
    terminal: "Terminal",
    tab: {
      launcher: "lg launchers",
      codex: "Codex",
      claude: "Claude Code",
      opencode: "OpenCode",
      json: "Other MCP clients",
      rest: "REST",
    },
    hint: {
      launcher: "Adds Liftgate's MCP tools to that session only, scoped to it: the agent's own session is self.",
      codex: "Every Codex session gets the tools; outside a launcher there is no session scope.",
      claude: "stdio through lg mcp on this machine, or the HTTP endpoint.",
      opencode: "Goes under the mcp field.",
      json: "Most clients take an mcpServers entry; pick stdio or HTTP.",
      rest: "Read the guide, then call operations. X-Liftgate-Client: agent makes commits name an agent as their author.",
    },
  },
  endpoints: {
    title: "Endpoints",
    rest: "REST API",
    mcpHttp: "MCP (HTTP)",
    mcpStdio: "MCP (stdio)",
    docs: "Docs",
    auth: "Authentication",
    keyed: "Authorization: Bearer $LIFTGATE_API_KEY",
    keyless: "No key; answers on loopback only",
    commits: "Agents' commits",
    commitsDirect: "Take effect directly",
    commitsReview: "Wait for your review",
    commitsHint: "Only you can change this, never an agent.",
    openRouting: "Routing settings",
  },
  prompt: {
    title: "Starter prompt",
    sub: "Paste it into the conversation or the project instructions; the agent reads the guide before it acts.",
    text: (base, keyed) =>
      [
        `You can read and change the routing, instances, usage and quota you run on through the Liftgate gateway's API (${base}).`,
        "",
        `1. First read GET ${base}/api/guide (MCP tool liftgate_guide); read /api/guide/{topic} for details.`,
        "2. Send X-Liftgate-Client: agent on every request; send X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID to mean your own session (launchers set that variable).",
        keyed
          ? "3. The gateway needs its key: Authorization: Bearer $LIFTGATE_API_KEY. Never ask for or print the key's value."
          : "3. Never read or ask for an API key; no operation returns one.",
        "4. Change routing only through a changeset: open a draft, edit it, validate and simulate, then commit once with a message that says why.",
        "5. Instance configuration, settings, cooldowns and ending sessions take effect at once: ask me before doing them.",
        "6. Usage and quota: GET /api/telemetry/usage, /api/telemetry/quota, /api/telemetry/quota/estimates (what each quota window is worth in USD).",
      ].join("\n"),
  },
  conventions: { title: "Rules", sub: "What the guide asks of every agent." },
  workflows: { title: "Common tasks", sub: "The calls behind each task, in order; {id} is the id the previous step returned.", topic: "Topic" },
  operations: {
    title: "Every operation",
    sub: (n, tools) => `${n} operations; ${tools} are also MCP tools.`,
    search: "Search paths, tool names or summaries",
    tag: "Area",
    allTags: "All areas",
    kind: { read: "Read", draft: "Draft", commit: "Commit", immediate: "Immediate" },
    col: { method: "Method", path: "Path", tool: "MCP tool", kind: "Kind", summary: "Summary" },
    none: "No operation matches",
    needsCommit: "Takes effect once committed",
  },
  topics: { title: "Guide topics", sub: "The Markdown GET /api/guide/{topic} returns.", loading: "Loading…" },
  unavailable: "This gateway does not offer the agent guide (/api/guide) yet. Upgrade it, then open this page again.",
};

export default { zh, en };
