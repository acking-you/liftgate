import { tr } from "./i18n";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { Check, ChevronDown, Copy, Download, Shield, X } from "lucide-react";
import { BRAND_SVG, ID_SUFFIX, type Brand } from "../../web/src/lib/brands";
import {
  base,
  byId,
  tierName,
  tiers,
  type Task,
  reportSource,
  modelName,
  rubric,
  schema,
  sides,
  type Arm,
  type Cohort,
  type Pair,
  type Side,
} from "./data";
import { capability, diff, fmt, percent, score, signed, type Values } from "./stats";

const brandNames: Record<string, Brand> = {
  claude: "claudecode",
  opencode: "opencode",
  codex: "codex",
  pi: "pi",
  omp: "omp",
  dsh: "liftgate",
};
export function Mark({ id, size = 18 }: { id: string; size?: number }) {
  const key = useId().replace(/[^a-z0-9]/gi, "");
  const brand: Brand = id.startsWith("grok")
    ? "grok"
    : id.startsWith("gemini")
      ? "gemini"
      : id.startsWith("claude-")
        ? "anthropic"
        : Object.hasOwn(brandNames, id)
          ? brandNames[id]!
          : "liftgate";
  return (
    <span
      className={"mark " + brand}
      aria-hidden
      style={{ width: size, height: size }}
      dangerouslySetInnerHTML={{ __html: BRAND_SVG[brand].replaceAll(ID_SUFFIX, key) }}
    />
  );
}
export function Model({ id }: { id: string }) {
  return (
    <span className="model" title={id}>
      <Mark id={id} />
      {modelName(id)}
    </span>
  );
}
export function TierBadge({ task }: { task: Task }) {
  return (
    <span className="tier" title={tr("题目难度", "Task difficulty") + " · " + task.score + "/100"}>
      <Shield size={13} aria-hidden="true" />
      {tierName(task.tier)} <b>{task.score}</b>
    </span>
  );
}

export function TierSelect({
  value,
  change,
  available = tiers,
}: {
  value: string;
  change: (id: string) => void;
  available?: typeof tiers;
}) {
  return (
    <Select
      label={tr("难度段位", "Difficulty tier")}
      value={value}
      change={change}
      options={[
        ["", tr("全部段位", "All tiers")],
        ...available.map((t): [string, string] => [t.id, tierName(t)]),
      ]}
    />
  );
}

export function Pill({ children, tone = "" }: { children: ReactNode; tone?: string }) {
  return <span className={"pill " + tone}>{children}</span>;
}
export function Change({ v, points = false }: { v: Values | null; points?: boolean }) {
  const n = points ? diff(v) : percent(v);
  const good = (n ?? 0) * (points ? 1 : -1);
  return (
    <span
      className={Math.abs(good) < 0.005 ? "muted" : good > 0 ? "better" : "worse"}
      title={v ? fmt(v[0], 2) + " → " + fmt(v[1], 2) : tr("缺少可比数据", "No comparable data")}
    >
      {signed(n, points ? "" : "%", points ? 2 : 1)}
    </span>
  );
}
export type Options = [string, string][];
export function Select({
  label,
  value,
  options,
  change,
}: {
  label: string;
  value: string;
  options: Options;
  change: (v: string) => void;
}) {
  return (
    <label className="select">
      <select aria-label={label} value={value} onChange={(e) => change(e.target.value)}>
        {options.map(([key, name]) => (
          <option key={key} value={key}>
            {name}
          </option>
        ))}
      </select>
      <ChevronDown size={14} />
    </label>
  );
}
export function Segments<T extends string>({
  value,
  labels,
  change,
  label,
}: {
  value: T;
  labels: Record<T, string>;
  change: (v: T) => void;
  label: string;
}) {
  return (
    <div className="segments" role="group" aria-label={label}>
      {(Object.keys(labels) as T[]).map((k) => (
        <button key={k} aria-pressed={value === k} onClick={() => change(k)}>
          {labels[k]}
        </button>
      ))}
    </div>
  );
}
export function CopyButton({ text, label = tr("复制", "Copy") }: { text: string; label?: string }) {
  const [state, set] = useState("");
  useEffect(() => {
    if (state) {
      const t = setTimeout(() => set(""), 1600);
      return () => clearTimeout(t);
    }
  }, [state]);
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      set(tr("已复制"));
    } catch {
      set(tr("请手动复制", "Copy manually"));
    }
  }
  return (
    <button className="btn small" onClick={copy}>
      {state === tr("已复制") ? <Check /> : <Copy />}
      {state || label}
    </button>
  );
}
export function Sheet({
  title,
  close,
  children,
}: {
  title: ReactNode;
  close: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => {
    const el = ref.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return (
    <dialog
      ref={ref}
      aria-labelledby={titleId}
      onCancel={close}
      onClick={(e) => {
        if (e.target === ref.current) close();
      }}
    >
      <section className="sheet">
        <header>
          <h2 id={titleId}>{title}</h2>
          <button className="icon" aria-label={tr("关闭", "Close")} onClick={close}>
            <X />
          </button>
        </header>
        <div className="sheet-body stack">{children}</div>
      </section>
    </dialog>
  );
}
export function Mask({ checks }: { checks: string }) {
  return (
    <span
      className="mask"
      role="img"
      aria-label={checks}
      title={tr("首项为主行为 · ", "The first check covers core behavior · ") + checks}
    >
      {[...checks].map((b, i) => (
        <i key={i} data-pass={b === "1"} />
      ))}
    </span>
  );
}
export function Stat({
  label,
  children,
  foot,
}: {
  label: ReactNode;
  children: ReactNode;
  foot: ReactNode;
}) {
  return (
    <div className="card stat">
      <div className="row muted">{label}</div>
      <strong>{children}</strong>
      <div className="stat-foot">{foot}</div>
    </div>
  );
}
export function Empty({ children }: { children: ReactNode }) {
  return <div className="empty">{children}</div>;
}
export const uniq = (a: string[]) => Array.from(new Set(a));
export function download(filename: string, body: string, type: string) {
  const url = URL.createObjectURL(new Blob([body], { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1500);
}
export function exportReport(c: Cohort) {
  download(
    c.id + ".json",
    JSON.stringify({ schema, base, cohorts: [reportSource(c)] }, null, 2),
    "application/json",
  );
}
function csvCell(n: unknown) {
  let s = String(n ?? "");
  if (typeof n === "string" && /^\s*[=+@-]/.test(s)) s = "'" + s;
  return '"' + s.replaceAll('"', '""') + '"';
}
type Measurement = {
  c: Cohort;
  p: Pair;
  side: Side;
  means?: { score: number; meanCostUsd: number | null };
};
const columns = [
  "status",
  "checks",
  "seconds",
  "tokens",
  "net",
  "requests",
  "tools",
  "execs",
  "rounds",
  "errors",
  "firstRequest",
  "patchBytes",
  "resolved",
  "observed",
  "provider",
  "issue",
] as const satisfies readonly (keyof Arm)[];

// Use the same precision and provenance in paired and single-side exports.
export function exportCsv(filename: string, samples: Iterable<Measurement>) {
  const line = (cells: unknown[]) => cells.map(csvCell).join(",");
  const rows = [
    line([
      "batch",
      "build",
      "source",
      "limit",
      "model",
      "effort",
      "harness",
      "client",
      "task",
      "first",
      "mode",
      ...columns,
      "score",
      "category",
      "capability",
      ...rubric.points.map((_, i) => "points_" + (i + 1)),
      "input",
      "cachedInput",
      "cacheWrite",
      "output",
      "costUsd",
      "costSource",
      "meanCapability",
      "meanCostUsd",
      "difficultyTier",
      "difficultyScore",
    ]),
  ];
  for (const { c, p, side, means } of samples) {
    const a = p[side];
    if (!a) continue;
    const grade = capability(p.task, a);
    const task = byId.get(p.task)!;
    rows.push(
      line([
        c.id,
        c.build,
        base,
        c.limit,
        p.model,
        p.effort,
        p.harness,
        p.client,
        p.task,
        p.first,
        side === "off" ? "direct" : c.mode,
        ...columns.map((k) => a[k]),
        score(p, side)?.toFixed(4),
        task.category,
        grade?.total,
        ...rubric.points.map((_, i) => grade?.points[i]),
        a.usage?.input,
        a.usage?.cachedInput,
        a.usage?.cacheWrite,
        a.usage?.output,
        a.cost?.usd,
        a.cost?.source,
        means?.score,
        means?.meanCostUsd,
        task.tier.id,
        task.score,
      ]),
    );
  }
  download(filename, "\uFEFF" + rows.join("\r\n"), "text/csv");
}
export function Export({ groups }: { groups: { c: Cohort; pairs: Pair[] }[] }) {
  function* samples() {
    for (const { c, pairs } of groups)
      for (const p of pairs) for (const side of sides) yield { c, p, side };
  }
  return (
    <button
      className="btn"
      disabled={!groups.length}
      onClick={() => exportCsv("liftgate-bench.csv", samples())}
    >
      <Download />
      {tr("导出 CSV")}
    </button>
  );
}
export const pairKey = (p: Pair) => JSON.stringify([p.task, p.model, p.harness, p.client, p.effort]);
export const runLink = (c: Cohort) => "#/runs/" + c.id;
export const repeatLink = (task: string, harness = "codex") => "#/new/" + harness + "/" + task;
