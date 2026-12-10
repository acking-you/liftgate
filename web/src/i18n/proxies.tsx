const zh = {
  defaultTitle: "默认代理",
  add: "添加",
  testAll: "全部测试",
  direct: "直连",
  makeDefault: (name: string) => `设 ${name} 为默认`,
  startup: (proxy: string) => `网关以启动参数 ${proxy} 运行，选一个默认代理即可替换。`,
  empty: "还没有代理",
  useSystem: (url: string) => `用系统代理 ${url}`,
  instances: "实例",
  followDefault: (name: string | null) => `默认 · ${name ?? "直连"}`,
  ownUrl: (url: string) => `自定义 · ${url}`,
  result: {
    timeout: "超时",
    unreachable: "连不上",
    upstream_error: "出口出错",
  },
  sheet: {
    newTitle: "新代理",
    name: "名称",
    address: "地址",
    keepsPassword: "掩码不动，原密码保留。",
    retypePassword: "地址变了，请重新输入密码。",
    test: "测试",
    usedBy: "使用中",
    save: "保存",
    cancel: "取消",
    delete: "删除",
  },
  remove: {
    title: (name: string) => `删除 ${name}？`,
    moves: (ids: string, to: string | null) => (to ? `${ids} 改走 ${to}。` : `${ids} 改为直连。`),
    unused: "没有实例在用它。",
    confirm: "删除",
  },
};

export type ProxiesMessages = typeof zh;

const en: ProxiesMessages = {
  defaultTitle: "Default proxy",
  add: "Add",
  testAll: "Test all",
  direct: "Direct",
  makeDefault: (name) => `Make ${name} the default`,
  startup: (proxy) => `The gateway was started with ${proxy}; choosing a default here replaces it.`,
  empty: "No proxies yet",
  useSystem: (url) => `Use system proxy ${url}`,
  instances: "Instances",
  followDefault: (name) => `Default · ${name ?? "Direct"}`,
  ownUrl: (url) => `Custom · ${url}`,
  result: {
    timeout: "Timed out",
    unreachable: "Unreachable",
    upstream_error: "Exit failed",
  },
  sheet: {
    newTitle: "New proxy",
    name: "Name",
    address: "Address",
    keepsPassword: "Leave the mask to keep the password.",
    retypePassword: "New address: type the password again.",
    test: "Test",
    usedBy: "In use by",
    save: "Save",
    cancel: "Cancel",
    delete: "Delete",
  },
  remove: {
    title: (name) => `Delete ${name}?`,
    moves: (ids, to) => (to ? `${ids} will use ${to}.` : `${ids} will connect directly.`),
    unused: "No instance uses it.",
    confirm: "Delete",
  },
};

export default { zh, en };
