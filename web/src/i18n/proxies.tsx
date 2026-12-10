import type * as React from "react";

const zh = {
  unsupported: "当前网关尚未支持多代理管理。升级网关后可在此添加多个代理并按实例绑定。",
  defaultCard: {
    title: "默认出站代理",
    sub: "未单独配置的 Provider 实例与全组件自动更新（codex、claude、agy、lg 等）默认走此代理；设为直连则默认不走代理。",
    selectLabel: "默认代理",
    direct: "直连（无默认代理）",
    runtimeOverride: (val: string) =>
      val === "direct"
        ? "当前进程通过启动参数或环境变量强制直连，优先于保存的默认代理。"
        : `当前进程通过启动参数或环境变量覆盖默认代理为 ${val}。`,
    importSystem: (url: string) => `导入系统代理 (${url})`,
    addProxy: "添加代理",
  },
  list: {
    title: "已保存的代理",
    emptyTitle: "尚未添加代理",
    emptySub: "添加 HTTP / HTTPS / SOCKS5 代理后，可设为全局默认或单独绑定到指定 Provider 实例。",
    probeTarget: "测试目标",
    targets: {
      gstatic: "Google (gstatic)",
      github: "GitHub",
      openai: "OpenAI API",
      anthropic: "Anthropic API",
      gemini: "Gemini API",
    },
    defaultBadge: "默认",
    authBadge: "含认证",
    boundLabel: "绑定实例",
    inheritedCount: (n: number) => `${n} 个实例跟随默认`,
    unused: "未绑定实例",
    setDefault: "设为默认",
    clearDefault: "取消默认",
    test: "测试",
    testing: "测试中…",
    testOk: (status: number | null, ms: number) =>
      status ? `HTTP ${status} · ${ms} ms` : `连通 · ${ms} ms`,
    testFail: (err: string) => `失败：${err}`,
    edit: "编辑",
    remove: "删除",
    confirmRemove: "确认删除",
  },
  instances: {
    title: "实例代理分配",
    sub: "未单独指定的实例自动跟随默认代理配置（有默认代理走默认代理，无则直连）。",
    colInstance: "Provider 实例",
    colAssignment: "代理策略",
    colEffective: "实际出站",
    followDefault: (url: string | null) =>
      url ? `跟随默认 (${url})` : "跟随默认 (直连)",
    direct: "直连（不走代理）",
    customOption: "自定义 URL…",
    customPlaceholder: "http://127.0.0.1:7890 或 7890",
    saveCustom: "应用",
    effectiveDirect: "直连",
  },
  modal: {
    titleAdd: "添加代理",
    titleEdit: (id: string) => `编辑代理 ${id}`,
    description: "代理地址保存在仅属主可读的 proxies.json 中；内嵌账号密码永不回显。",
    id: "代理 ID",
    idHint: "小写字母、数字、- 或 _（不能为纯数字或保留词）。",
    name: "显示名称",
    namePlaceholder: "例如 Clash 本地 / 香港节点",
    url: "代理地址",
    urlPlaceholder: "http://127.0.0.1:7890、socks5://127.0.0.1:1080 或 7890",
    urlKeepCredsHint: "当前代理包含认证凭据；保持脱敏地址不变将保留原密码。",
    note: "备注（可选）",
    setAsDefault: "设为默认出站代理",
    setAsDefaultHint: "未单独设置代理的实例与组件自动更新立即改走此代理。",
    testNow: "测试连通性",
    save: "保存",
    saving: "保存中…",
    cancel: "取消",
    invalidId: "代理 ID 需由小写字母、数字、-、_ 组成，不能为纯数字或保留关键字。",
    needUrl: "请填写代理地址或端口。",
  },
  inUseModal: {
    title: (id: string) => `代理 ${id} 正在被使用`,
    body: (providers: React.ReactNode): React.ReactNode => (
      <>以下实例当前绑定了该代理：{providers}。继续删除会将它们重置为「跟随默认」。</>
    ),
    confirm: "解绑并删除",
    deleting: "删除中…",
    cancel: "取消",
  },
  toast: {
    saved: (id: string) => `已保存代理 ${id}。`,
    defaultSet: (id: string | null) =>
      id ? `默认代理已切换为 ${id}。` : "已关闭默认代理（默认直连）。",
    deleted: (id: string) => `已删除代理 ${id}。`,
    assigned: (providerId: string) => `已更新 ${providerId} 的代理设置。`,
    failed: (err: string) => `操作失败：${err}`,
  },
};

export type ProxiesMessages = typeof zh;

const en: ProxiesMessages = {
  unsupported: "This gateway version does not support multi-proxy management yet. Upgrade to manage named proxies and per-instance bindings.",
  defaultCard: {
    title: "Default outbound proxy",
    sub: "Unconfigured provider instances and component auto-updates (codex, claude, agy, lg) use this proxy automatically; set to Direct for no default proxy.",
    selectLabel: "Default proxy",
    direct: "Direct (no default proxy)",
    runtimeOverride: (val) =>
      val === "direct"
        ? "Process startup flag or environment currently forces direct connections over the saved default."
        : `Process startup flag or environment currently overrides the default proxy to ${val}.`,
    importSystem: (url) => `Import system proxy (${url})`,
    addProxy: "Add proxy",
  },
  list: {
    title: "Saved proxies",
    emptyTitle: "No saved proxies",
    emptySub: "Add an HTTP, HTTPS, or SOCKS5 proxy to use as the gateway default or bind to individual provider instances.",
    probeTarget: "Probe target",
    targets: {
      gstatic: "Google (gstatic)",
      github: "GitHub",
      openai: "OpenAI API",
      anthropic: "Anthropic API",
      gemini: "Gemini API",
    },
    defaultBadge: "Default",
    authBadge: "Auth",
    boundLabel: "Bound",
    inheritedCount: (n) => `${n} following default`,
    unused: "Unbound",
    setDefault: "Set default",
    clearDefault: "Unset default",
    test: "Test",
    testing: "Testing…",
    testOk: (status, ms) => (status ? `HTTP ${status} · ${ms} ms` : `OK · ${ms} ms`),
    testFail: (err) => `Failed: ${err}`,
    edit: "Edit",
    remove: "Delete",
    confirmRemove: "Confirm",
  },
  instances: {
    title: "Per-instance proxy",
    sub: "Instances left on Follow default use the active default proxy when one is set, or connect directly otherwise.",
    colInstance: "Provider instance",
    colAssignment: "Proxy policy",
    colEffective: "Effective outbound",
    followDefault: (url) => (url ? `Follow default (${url})` : "Follow default (Direct)"),
    direct: "Direct (no proxy)",
    customOption: "Custom URL…",
    customPlaceholder: "http://127.0.0.1:7890 or 7890",
    saveCustom: "Apply",
    effectiveDirect: "Direct",
  },
  modal: {
    titleAdd: "Add proxy",
    titleEdit: (id) => `Edit proxy ${id}`,
    description: "Stored in owner-only proxies.json; embedded credentials are never echoed back.",
    id: "Proxy ID",
    idHint: "Lowercase letters, digits, - or _ (not purely numeric or a reserved keyword).",
    name: "Display name",
    namePlaceholder: "e.g. Local Clash / HK SOCKS",
    url: "Proxy URL",
    urlPlaceholder: "http://127.0.0.1:7890, socks5://127.0.0.1:1080, or 7890",
    urlKeepCredsHint: "This proxy has stored credentials; keeping the masked URL preserves its password.",
    note: "Note (optional)",
    setAsDefault: "Set as default outbound proxy",
    setAsDefaultHint: "Unconfigured instances and component auto-updates switch to this proxy at once.",
    testNow: "Test connectivity",
    save: "Save",
    saving: "Saving…",
    cancel: "Cancel",
    invalidId: "Use lowercase letters, digits, - and _, not purely numeric or a reserved keyword.",
    needUrl: "Enter a proxy URL or port.",
  },
  inUseModal: {
    title: (id) => `Proxy ${id} is in use`,
    body: (providers) => (
      <>Bound to: {providers}. Deleting it resets those instances to follow the default proxy.</>
    ),
    confirm: "Unbind & delete",
    deleting: "Deleting…",
    cancel: "Cancel",
  },
  toast: {
    saved: (id) => `Saved proxy ${id}.`,
    defaultSet: (id) => (id ? `Default proxy set to ${id}.` : "Cleared default proxy (direct by default)."),
    deleted: (id) => `Deleted proxy ${id}.`,
    assigned: (providerId) => `Updated proxy for ${providerId}.`,
    failed: (err) => `Operation failed: ${err}`,
  },
};

export default { zh, en };
