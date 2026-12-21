import { labels, localized, tr } from "./i18n";
import catalog from "../tasks/catalog.json";
import snapshot from "../data/history.json";
import clients from "../data/harnesses.json";
import descriptions from "../data/modes.json";
import en from "../data/en.json";
import difficulty from "../data/difficulty.json";

export const { tiers, dimensions } = difficulty;
export const tierName = (tier: (typeof tiers)[number]) => tr(tier.zh, tier.en);

export const { base, quick } = catalog;
export const rubric = localized(catalog.rubric, { rule: en.rule });
export const modes = localized(descriptions, en.modes);
export const harnesses = clients.map((h) =>
  localized(h, en.harnesses[h.id as keyof typeof en.harnesses]),
);
export const categoryName = (id: string) => tr(id, en.categories[id as keyof typeof en.categories] ?? id);

export const tasks = catalog.tasks.map((t) => {
  const text = en.tasks[t.id as keyof typeof en.tasks];
  const score = t.difficulty.reduce((a, b) => a + b) * difficulty.pointsPerLevel;
  const tier = tiers.find((rank) => score <= rank.max)!;
  const search = [
    t.id,
    tier.zh,
    tier.en,
    t.scope,
    t.category,
    en.categories[t.category as keyof typeof en.categories],
    t.title,
    t.instruction,
    ...t.labels,
    text.title,
    text.instruction,
    ...text.labels,
  ]
    .join(" ")
    .toLowerCase();
  return localized(
    { ...t, score, tier, original: t.instruction, english: text.instruction, search },
    text,
  );
});
export const categories = [...new Set(tasks.map((t) => t.category))];
export type Task = (typeof tasks)[number];
export const byId = new Map(tasks.map((t) => [t.id, t]));
export const suites: Record<string, string> = labels({
  pilot: "Grok 复测",
  feature: "新增功能",
  regression: "高档回归",
  reserve: "低档留出",
  followup: "同题复验",
  original: "首轮主测",
});
const models: Record<string, string> = {
  "claude-sonnet-5-5@agy": "Claude Sonnet 5.5",
  "gemini-4-carbon@agy": "Gemini 4 Carbon",
  "gemini-helium@agy": "Gemini Helium",
  "grok-4.6": "Grok 4.6",
  "grok-4.7": "Grok 4.7",
};
export const modelName = (id: string) => (Object.hasOwn(models, id) ? models[id]! : id);
export const harnessName = (id: string) => harnesses.find((h) => h.id === id)?.name ?? id;
export const clientName = (id: string) => (id === "app" ? "App Server" : id === "cli" ? "CLI" : id);
export const modeName = {
  get hybrid() {
    return modes.hybrid.name;
  },
  get strict() {
    return modes.strict.name;
  },
  get native() {
    return modes.native.name;
  },
};
export const costSource = labels({ reference: "历史参考价", gateway: "网关估算", reported: "导入实付" });
export const usageLabels = labels({
  input: "新输入",
  cachedInput: "缓存读取",
  cacheWrite: "缓存写入",
  output: "输出",
});
export const modelId = /^[a-zA-Z0-9][a-zA-Z0-9_./@:+-]{0,149}$/;
export const efforts = ["low", "medium", "high", "xhigh"];
export const statusText = labels({
  valid: "交付",
  timeout: "超时",
  scope: "无合规改动",
  failed: "未完成",
  build: "构建失败",
  primary: "主行为失败",
  unverified: "环境异常",
});
export const issues = labels({
  "no-request": "网关未收到主请求。请确认客户端已安装、模型 ID 和端口正确。",
  routing: "主请求未命中指定模型或实例，或运行中发生了切换。",
  mode: "网关观察到的编排工具与请求的开关状态不符。",
});
export const sides = ["off", "on"] as const;
export type Side = (typeof sides)[number];
export type Arm = {
  usage?: Record<keyof typeof usageLabels, number>;
  cost?: { usd: number; source: keyof typeof costSource };
  status: keyof typeof statusText;
  seconds: number;
  checks: string;
  build?: boolean;
  tokens?: number;
  net?: number;
  requests?: number;
  tools?: number;
  execs?: number;
  rounds?: number;
  errors?: number;
  patchBytes?: number;
  firstRequest?: number;
  resolved?: string;
  provider?: string;
  observed?: string;
  issue?: keyof typeof issues;
  traceOrdinal?: number;
};
export type Pair = {
  model: string;
  task: string;
  effort: string;
  harness: string;
  client: string;
  first: Side | "parallel";
  instruction?: string;
  off?: Arm;
  on?: Arm;
};
export type Cohort = {
  id: string;
  title: string;
  date: string;
  build: string;
  mode: keyof typeof modeName;
  note: string;
  limit: number;
  pairs: Pair[];
};

function expect(condition: unknown, message: string): asserts condition {
  if (!condition) throw Error(message);
}
const label = (s: unknown, max = 100) =>
  typeof s === "string" && s.trim().length > 0 && [...s].length <= max && !/\p{Cc}/u.test(s);
const member = (obj: object, key: unknown) => typeof key === "string" && Object.hasOwn(obj, key);
const count = (n: unknown) => Number.isSafeInteger(n) && Number(n) >= 0;
const duration = (n: number) => Number.isFinite(n) && n > 0 && n < 1e7;

// Only the field names from the REST schema are embedded in the offline page.
declare const BENCH_ARM_FIELDS: string[];
const armFields = new Set(BENCH_ARM_FIELDS);

function validateArm(a: Arm, id: string) {
  const bad = tr("运行数据无效 · ", "Invalid trial data · ") + id;
  expect(
    member(statusText, a.status) &&
      duration(a.seconds) &&
      /^[01]{6}$/.test(a.checks) &&
      typeof a.checks === "string",
    bad,
  );
  expect(a.build === undefined || typeof a.build === "boolean", bad);
  if (a.status === "valid" || a.status === "primary") {
    expect(
      a.build !== false && a.patchBytes !== 0 && (a.checks[0] === "1") === (a.status === "valid"),
      bad,
    );
  }
  for (const n of [a.tokens, a.net, a.requests, a.tools, a.execs, a.rounds, a.errors, a.patchBytes]) {
    expect(n === undefined || count(n), bad);
  }
  expect(a.tokens !== 0 && (a.net === undefined || (a.tokens !== undefined && a.net <= a.tokens)), bad);
  if (a.usage !== undefined) {
    const u = a.usage;
    expect(
      u &&
        Object.keys(u).length === 4 &&
        Object.keys(usageLabels).every((k) => count(u[k as keyof typeof u])) &&
        u.input + u.cachedInput + u.cacheWrite + u.output === a.tokens &&
        (a.net === undefined || a.net + u.cachedInput === a.tokens),
      tr("分项用量与总量不符 · ", "Token breakdown differs from total · ") + id,
    );
  }
  if (a.cost !== undefined) {
    const c = a.cost;
    expect(
      c &&
        Object.keys(c).length === 2 &&
        member(costSource, c.source) &&
        Number.isFinite(c.usd) &&
        c.usd >= 0 &&
        c.usd < 1e12 &&
        (c.source === "reported" || a.usage),
      tr("缺少费用来源、金额或计量依据 · ", "Missing cost source, amount or usage · ") + id,
    );
  }
  for (const field of [a.resolved, a.provider, a.observed])
    expect(field === undefined || label(field, 200), bad);
  if (a.issue !== undefined) expect(member(issues, a.issue) && a.status === "unverified", bad);
  expect(a.firstRequest === undefined || (Number.isFinite(a.firstRequest) && a.firstRequest >= 0), bad);
  expect(
    Object.keys(a).every((k) => armFields.has(k)),
    tr(
      "运行含未知字段或调用明细，请导入标准报告。",
      "Unexpected fields or trace data found. Import a standard report.",
    ),
  );
  expect(
    a.traceOrdinal === undefined ||
      (count(a.traceOrdinal) && a.traceOrdinal > 0 && a.traceOrdinal <= 0xffffffff),
    bad,
  );
}

export const schema = "liftgate.bench/1";
export function readReport(raw: unknown): Cohort[] {
  const report = raw as typeof snapshot;
  expect(
    report?.schema === schema && report.base === base,
    tr(
      "报告格式或源码版本不匹配，请导入 liftgate.bench/1 报告。",
      "Incorrect schema or source revision. Import a liftgate.bench/1 report.",
    ),
  );
  expect(
    Array.isArray(report.cohorts) && report.cohorts.length > 0 && report.cohorts.length <= 128,
    tr("报告需要 1 到 128 个批次。", "A report must contain 1–128 batches."),
  );
  let pairCount = 0;
  const ids = new Set<string>();
  const cohorts = report.cohorts as Cohort[];
  for (const c of cohorts) {
    expect(
      label(c.id) && /^[a-z0-9-]+$/.test(c.id) && !ids.has(c.id),
      tr("批次编号无效或重复。", "Invalid or duplicate batch ID."),
    );
    ids.add(c.id);
    expect(
      label(c.title) &&
        label(c.build, 200) &&
        typeof c.note === "string" &&
        [...c.note].length <= 2000 &&
        member(modeName, c.mode) &&
        Number.isInteger(c.limit) &&
        c.limit > 0 &&
        c.limit <= 86400 &&
        typeof c.date === "string" &&
        /^\d{4}-\d\d-\d\d$/.test(c.date) &&
        Number.isFinite(Date.parse(c.date)) &&
        new Date(c.date).toISOString().startsWith(c.date),
      tr("批次元数据不完整。", "Incomplete batch metadata."),
    );
    expect(
      Array.isArray(c.pairs) && c.pairs.length > 0,
      tr("批次缺少有效样本。", "The batch has no valid samples."),
    );
    pairCount += c.pairs.length;
    expect(
      pairCount <= 5000,
      tr("单个报告最多包含 5,000 对记录。", "A report may contain up to 5,000 pairs."),
    );
    const keys = new Set<string>();
    for (const p of c.pairs) {
      expect(
        byId.has(p.task) &&
          [p.model, p.harness, p.client, p.effort].every((s) => label(s, 200)) &&
          ["off", "on", "parallel"].includes(p.first) &&
          (p.off !== undefined || p.on !== undefined),
        tr(
          "样本缺少已知题号、模型、入口或结果。",
          "Each sample needs a known task ID, model, client and result.",
        ),
      );
      expect(
        p.instruction === undefined ||
          (typeof p.instruction === "string" &&
            p.instruction.length > 0 &&
            [...p.instruction].length <= 5000),
        tr("题面无效。", "Invalid task prompt."),
      );
      const key = JSON.stringify([p.task, p.model, p.harness, p.client, p.effort]);
      expect(
        !keys.has(key),
        tr("同批次重复配对，请拆为独立复测。", "Repeated pairs must go into separate batches."),
      );
      keys.add(key);
      for (const side of sides) if (p[side] !== undefined) validateArm(p[side], p.task);
    }
  }
  return cohorts;
}
// Match the actual prompt, independent of the language used to browse the catalog.
export const promptOf = (p: Pair) => p.instruction ?? byId.get(p.task)!.original;
export const promptLanguage = (p: Pair) => (p.instruction === byId.get(p.task)!.english ? "en" : "zh");
const originals = readReport(snapshot);
export const history = originals.map((c) => {
  const [title, note] = en.history[c.id as keyof typeof en.history];
  return localized(c, { title: title!, note: note! });
});
export const reportSource = (c: Cohort) => originals[history.indexOf(c)] ?? c;

export function displayPrompt(pair: Pair) {
  const task = byId.get(pair.task)!;
  if (!pair.instruction || pair.instruction === task.english || pair.instruction === task.original)
    return task.instruction;
  const short = en.short[pair.task as keyof typeof en.short];
  return short && originals.some((c) => c.id === "helium-short" && c.pairs.includes(pair))
    ? tr(pair.instruction, short)
    : pair.instruction;
}
