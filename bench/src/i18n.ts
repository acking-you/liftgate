import { activeLocale } from "../../web/src/lib/locale";

const shared = {
  开: "on",
  关: "off",
  Token: "Token",
  "Grok 复测": "Grok retest",
  新增功能: "New features",
  高档回归: "High-effort regression",
  低档留出: "Low-effort holdout",
  同题复验: "Repeat trials",
  首轮主测: "Initial suite",
  历史参考价: "Historical rate",
  网关估算: "Gateway estimate",
  导入实付: "Reported cost",
  新输入: "Fresh input",
  缓存读取: "Cache read",
  缓存写入: "Cache write",
  输出: "Output",
  超时: "Timed out",
  无合规改动: "Out of scope",
  未完成: "Incomplete",
  主行为失败: "Core check failed",
  "网关未收到主请求。请确认客户端已安装、模型 ID 和端口正确。":
    "The gateway saw no primary request. Check the client installation, model ID and port.",
  "主请求未命中指定模型或实例，或运行中发生了切换。":
    "The primary requests missed the selected model or instance, or switched routes during the trial.",
  "网关观察到的编排工具与请求的开关状态不符。":
    "The tools seen by the gateway do not match the selected mode.",
  题库: "Tasks",
  历史配对: "Historical pairs",
  已保存运行: "Saved runs",
  已取消: "Cancelled",
  部分完成: "Incomplete",
  已导入: "Imported",
  "输出 Token": "Output tokens",
  请求数: "Requests",
  扣除缓存: "Excl. cache",
  "平均费用 / USD": "Mean cost / USD",
  交付: "Delivered",
  构建失败: "Build failed",
  环境异常: "Environment error",
  模型对比: "Models",
  开关比较: "Compare modes",
  评测批次: "Batches",
  运行与存储: "Runs & storage",
  题目库: "Tasks",
  评测方法: "Methodology",
  新建评测: "New evaluation",
  本地目录: "Local directory",
  运行中: "Running",
  导入结果: "Import",
  工具: "Tool",
  返回字节: "Result bytes",
  直连: "Direct",
  模型: "Model",
  能力分: "Capability",
  完整通过: "Full pass",
  部分得分: "Partial credit",
  平均费用: "Mean cost",
  总费用: "Total cost",
  平均用时: "Mean time",
  "总 Token / 次": "Tokens / trial",
  "输出 / 次": "Output / trial",
  "请求 / 次": "Requests / trial",
  核心行为: "Core check",
  "第 ": "Check ",
  分: "pts",
  部分通过: "Partial pass",
  " · 并行": " · parallel",
  "导出 CSV": "Export CSV",
  加入同条件批次: "Add a matching batch",
  入口: "Client",
  全部入口: "All clients",
  分类: "Category",
  全部分类: "All categories",
  构建: "Build",
  共: "Total",
  题组: "Suite",
  复制命令: "Copy command",
  搜索评测: "Search Bench",
  题号: "Task ID",
  开关综合分: "Combined score",
  用时: "Time",
  扣除缓存读取: "Excl. cache reads",
  通过率: "Pass rate",
  任务需求: "Task prompt",
  复跑此题: "Rerun task",
  语言: "Language",
  全部语言: "All languages",
  重置: "Reset",
  运行次数: "Trials",
  费用: "Cost",
  同题配对: "Matched pairs",
  全部批次: "All batches",
  "计分 / 配对": "Scored / paired",
  能力分差: "Capability Δ",
  费用变化: "Cost Δ",
  综合分差: "Score Δ",
  用时变化: "Time Δ",
  "Token 变化": "Token Δ",
  模式: "Mode",
  总用时: "Total time",
  "总 Token": "Total tokens",
  分差: "Score Δ",
  存储设置: "Storage settings",
  模式说明: "About modes",
  已完成: "Completed",
  失败: "Failed",
  指标: "Metric",
  时限: "Timeout",
  能力均分: "Mean capability",
  已复制: "Copied",
};

export function tr(zh: keyof typeof shared): string;
export function tr(zh: string, en: string): string;
export function tr(zh: string, en?: string): string {
  return activeLocale() === "zh" ? zh : (en ?? shared[zh as keyof typeof shared]);
}

// Resolve display fields at read time. IDs, filters and React state survive language changes.
export function localized<T extends object>(zh: T, en: Partial<T>): T {
  const view = { ...zh };
  for (const key in en)
    Object.defineProperty(view, key, { get: () => (activeLocale() === "en" ? en[key] : zh[key]) });
  return view;
}

export function labels<K extends string>(zh: Record<K, keyof typeof shared>): Record<K, string> {
  const en = {} as Record<K, string>;
  for (const key in zh) en[key] = shared[zh[key]];
  return localized<Record<K, string>>(zh, en);
}

const units = {
  题: "task",
  个模型: "model",
  对: "pair",
  组: "group",
  次运行: "trial",
  对计分: "scored pair",
  个批次: "batch",
  次未配对: "unpaired trial",
  "个 Harness": "harness",
  个入口: "client",
  条调用: "call",
  个请求: "request",
};
export function quantity(n: number, key: keyof typeof units) {
  const word = units[key];
  return n + " " + tr(key, word + (n === 1 ? "" : /(s|ch)$/.test(word) ? "es" : "s"));
}
