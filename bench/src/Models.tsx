import { useContext, useState } from "react";
import { ArrowUpRight, Check, ChevronRight, Download, Play } from "lucide-react";
import { compare, compatible, conditions, type Group, type ModelRow } from "./board";
import {
  byId,
  clientName,
  costSource,
  harnessName,
  modeName,
  modelName,
  rubric,
  statusText,
  type Cohort,
  type Side,
} from "./data";
import { ModelChart } from "./ModelChart";
import { ModeHelp } from "./Modes";
import { Connection } from "./service";
import { compact, fmt, usd } from "./stats";
import { Empty, Model, Segments, Select, exportCsv, repeatLink, runLink, uniq } from "./ui";

function exportModels(rows: ModelRow[], side: Side) {
  const headers = [
    "batch",
    "build",
    "limit",
    "harness",
    "effort",
    "client",
    "model",
    "mode",
    "category",
    "task",
    "status",
    "checks",
    "capability",
    ...rubric.points.map((_, i) => "points_" + (i + 1)),
    "seconds",
    "tokens",
    "input",
    "cachedInput",
    "cacheWrite",
    "output",
    "requests",
    "costUsd",
    "costSource",
    "meanCapability",
    "meanCostUsd",
  ];
  const values = rows.flatMap((r) =>
    r.samples.map(({ c, p, arm: a, grade }) => [
      c.id,
      c.build,
      c.limit,
      p.harness,
      p.effort,
      p.client,
      r.model,
      side === "off" ? "direct" : c.mode,
      byId.get(p.task)!.category,
      p.task,
      a.status,
      a.checks,
      grade.total,
      ...grade.points,
      a.seconds,
      a.tokens,
      a.usage?.input,
      a.usage?.cachedInput,
      a.usage?.cacheWrite,
      a.usage?.output,
      a.requests,
      a.cost?.usd,
      a.cost?.source,
      r.score,
      r.meanCostUsd,
    ]),
  );
  exportCsv("liftgate-models-" + side + ".csv", [headers, ...values]);
}

function Details({ rows }: { rows: ModelRow[] }) {
  const [tab, set] = useState<"results" | "points">("results");
  return (
    <section className="card">
      <div className="card-head">
        <h2>模型表现</h2>
        <Segments
          label="模型得分明细"
          value={tab}
          change={set}
          labels={{ results: "成绩与用量", points: "分项均分" }}
        />
      </div>
      <div className="scroll">
        <table className="model-table">
          <thead>
            <tr>
              <th>模型</th>
              <th>能力分</th>
              {tab === "results" ? (
                <>
                  <th>完整通过</th>
                  <th>部分得分</th>
                  <th>平均费用</th>
                  <th>总费用</th>
                  <th>平均用时</th>
                  <th>总 Token / 次</th>
                  <th>输出 / 次</th>
                  <th>请求 / 次</th>
                </>
              ) : (
                rubric.points.map((n, i) => (
                  <th key={i}>
                    {i === 0 ? "核心行为" : "第 " + (i + 1) + " 项"} / {n}
                  </th>
                ))
              )}
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.model}>
                <td>
                  <Model id={r.model} />
                  {tab === "results" && (
                    <small className="indent">
                      {r.costSource
                        ? costSource[r.costSource]
                        : r.priced === 0
                          ? "无费用记录"
                          : r.priced < r.samples.length
                            ? "费用不完整"
                            : "费用来源不一"}
                    </small>
                  )}
                </td>
                <td data-label="能力分">
                  <b>{fmt(r.score, 2)}</b>
                </td>
                {tab === "results" ? (
                  <>
                    <td data-label="完整通过">
                      {r.full} / {r.samples.length}
                      <small>{fmt((100 * r.full) / r.samples.length, 1)}%</small>
                    </td>
                    <td data-label="部分得分">{r.partial}</td>
                    <td
                      data-label="平均费用"
                      title={r.meanCostUsd != null ? "$" + r.meanCostUsd : "缺少完整同源费用"}
                    >
                      {usd(r.meanCostUsd)}
                    </td>
                    <td data-label="总费用">
                      {usd(r.costUsd)}
                      <small>
                        {r.priced} / {r.samples.length} 有价
                      </small>
                    </td>
                    <td data-label="平均用时">{fmt(r.meanSeconds, 1)} s</td>
                    <td data-label="总 Token / 次" title={fmt(r.meanTokens)}>
                      {compact(r.meanTokens)}
                    </td>
                    <td data-label="输出 / 次" title={fmt(r.meanOutput)}>
                      {compact(r.meanOutput)}
                    </td>
                    <td data-label="请求 / 次">{fmt(r.meanRequests, 1)}</td>
                  </>
                ) : (
                  r.meanPoints.map((v, i) => (
                    <td
                      key={i}
                      data-label={
                        (i === 0 ? "核心行为" : "第 " + (i + 1) + " 项") + " / " + rubric.points[i]
                      }
                    >
                      {fmt(v, 2)}
                    </td>
                  ))
                )}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="foot">
        {tab === "results"
          ? "平均费用含失败尝试。历史参考价按 Liftgate 价目表和已入账用量估算，实际订阅支出可能不同。"
          : "每题 6 项，第一项为核心行为。各题的具体要求见下方逐题明细。"}
        <a className="link" href="#/methods">
          评分与费用口径 <ArrowUpRight size={13} />
        </a>
      </div>
    </section>
  );
}

function TaskMatrix({ rows }: { rows: ModelRow[] }) {
  const { byCohort } = useContext(Connection);
  const samples = rows[0]!.samples;
  const [opened, open] = useState<string>();
  const first = samples.findIndex((_, i) => rows.some((r) => r.samples[i]!.grade.total < 100));
  return (
    <section className="card task-matrix">
      <div className="card-head">
        <h2>逐题得分 · {samples.length}</h2>
        <small>展开查看具体计分点与单次费用</small>
      </div>
      {samples.map(({ p }, i) => {
        const id = p.task + "-" + p.client;
        const task = byId.get(p.task)!;
        const expanded = opened === undefined ? i === Math.max(0, first) : opened === id;
        return (
          <div className="task-result" key={id}>
            <button
              className="between wrap task-toggle"
              aria-expanded={expanded}
              onClick={() => open(expanded ? "" : id)}
            >
              <span className="row">
                <ChevronRight size={14} />
                <code>{p.task.toUpperCase()}</code>
                <b>{task.title}</b>
                <small>{clientName(p.client)}</small>
              </span>
              <span className="row wrap">
                {rows.map((r) => (
                  <span className="mini-result" key={r.model}>
                    {modelName(r.model)} <b>{r.samples[i]!.grade.total} 分</b>
                  </span>
                ))}
              </span>
            </button>
            {expanded && (
              <div className="scroll">
                <table className="metrics">
                  <thead>
                    <tr>
                      <th>
                        <a className="link" href={"#/tasks/" + p.task}>
                          {task.category} · 查看标准题面 <ArrowUpRight size={12} />
                        </a>
                      </th>
                      {rows.map((r) => (
                        <th key={r.model}>
                          <Model id={r.model} />
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {task.labels.map((text, j) => (
                      <tr key={j}>
                        <td>
                          {j + 1}　{text} <span className="muted">/ {rubric.points[j]} 分</span>
                        </td>
                        {rows.map((r) => {
                          const s = r.samples[i]!;
                          const n = s.grade.points[j]!;
                          return (
                            <td key={r.model} className={n ? "point-earned" : "muted"}>
                              {n > 0 ? "✓ " : ""}
                              {n} 分
                            </td>
                          );
                        })}
                      </tr>
                    ))}
                    <tr>
                      <td>交付与费用</td>
                      {rows.map((r) => {
                        const s = r.samples[i]!,
                          a = s.arm,
                          owner = byCohort.get(s.c.id);
                        const q = new URLSearchParams({ pair: String(s.pair) });
                        if (owner) q.set("run", owner.id);
                        return (
                          <td key={r.model}>
                            <a className="link" href={runLink(s.c) + "?" + q}>
                              {s.grade.total === 100
                                ? "完整通过"
                                : a.status === "valid"
                                  ? "部分通过"
                                  : statusText[a.status]}{" "}
                              · {usd(a.cost?.usd)} <ArrowUpRight size={12} />
                            </a>
                          </td>
                        );
                      })}
                    </tr>
                  </tbody>
                </table>
              </div>
            )}
          </div>
        );
      })}
    </section>
  );
}
function description(g: Group) {
  return (
    g.c.title +
    " · " +
    harnessName(g.harness) +
    " " +
    g.effort +
    " · " +
    modeName[g.c.mode] +
    " · " +
    g.c.limit +
    " s" +
    (g.parallel ? " · 并行" : "")
  );
}
function initial(groups: Group[]) {
  return (
    groups.find(
      (g) =>
        g.models.length > 1 &&
        g.entries.length >= g.models.length * 2 &&
        g.entries.every((e) => e.p.on?.cost && e.p.off?.cost),
    ) ??
    groups.find((g) => g.models.length > 1) ??
    groups[0]!
  );
}
export function Models({ data, id, params }: { data: Cohort[]; id?: string; params: URLSearchParams }) {
  const groups = conditions(data);
  const group =
    groups.find((g) => g.c.id === id && g.key === params.get("group")) ??
    groups.find((g) => g.c.id === id) ??
    initial(groups);
  const c = group.c;
  const extra = compatible(group, groups);
  const other = extra.find((g) => g.key === params.get("with"));
  const entries = group.entries.concat(other?.entries ?? []);
  const all = group.models.concat(other?.models ?? []).sort();
  const selected = all.filter((k) => params.getAll("model").includes(k));
  const models = selected.length ? selected : all;
  const side: Side = params.get("side") === "off" ? "off" : "on";
  const clients = uniq(entries.map((e) => e.p.client));
  const categories = uniq(entries.map((e) => byId.get(e.p.task)!.category));
  const client = params.get("client") ?? "",
    category = params.get("category") ?? "";
  const { matched, candidates, rows } = compare(entries, models, side, client, category);
  function change(key: string, value: string | string[]) {
    const q = new URLSearchParams(params);
    q.delete(key);
    if (key === "with") {
      q.delete("model");
      q.delete("category");
      q.delete("client");
    }
    for (const v of Array.isArray(value) ? value : [value]) if (v) q.append(key, v);
    location.hash = "#/models/" + c.id + (q.size ? "?" + q : "");
  }
  function choose(key: string) {
    const next = groups.find((g) => g.key === key)!;
    const search = new URLSearchParams({ side, group: next.key });
    location.hash = "#/models/" + next.c.id + "?" + search;
  }
  const ids = uniq((rows[0]?.samples ?? entries).map(({ p }) => p.task));
  const next =
    repeatLink(ids.join(","), group.harness) +
    "?" +
    new URLSearchParams({
      model: models.join(","),
      client: client || (clients.length === 1 ? clients[0]! : "both"),
      effort: group.effort,
      mode: c.mode,
      limit: String(c.limit),
    });
  return (
    <>
      <div className="page-title">
        <div>
          <h1>模型对比</h1>
          <p>固定评测条件，只比较所选模型都做过的相同题目和入口。</p>
        </div>
        <div className="row wrap">
          <button className="btn" disabled={!matched} onClick={() => exportModels(rows, side)}>
            <Download />
            导出 CSV
          </button>
          <a href={next} className="btn">
            <Play />
            用这些模型新建评测
          </a>
        </div>
      </div>
      <section className="card match-picker">
        <div className="between wrap">
          <div className="row wrap">
            <Select
              label="评测条件"
              value={group.key}
              change={choose}
              options={groups.map((g) => [g.key, description(g)])}
            />
            {extra.length > 0 && (
              <Select
                label="加入同条件批次"
                value={other?.key ?? ""}
                change={(v) => change("with", v)}
                options={[
                  ["", "加入同条件批次"],
                  ...extra.map((g): [string, string] => [g.key, g.c.title]),
                ]}
              />
            )}
            <Select
              label="入口"
              value={client}
              change={(v) => change("client", v)}
              options={[["", "全部入口"], ...clients.map((k): [string, string] => [k, clientName(k)])]}
            />
            <Select
              label="分类"
              value={category}
              change={(v) => change("category", v)}
              options={[["", "全部分类"], ...categories.map((k): [string, string] => [k, k])]}
            />
          </div>
          <div className="row wrap">
            <Segments<Side>
              label="工具模式"
              value={side}
              change={(v) => change("side", v)}
              labels={{ off: "直连", on: "CodeMode · " + modeName[c.mode] }}
            />
            <ModeHelp active={c.mode} />
          </div>
        </div>
        <div className="between wrap">
          <div className="row wrap model-choice">
            {all.map((m) => (
              <button
                key={m}
                aria-pressed={models.includes(m)}
                disabled={models.length === 1 && models.includes(m)}
                onClick={() =>
                  change("model", models.includes(m) ? models.filter((k) => k !== m) : [...models, m])
                }
              >
                <Model id={m} />
                {models.includes(m) && <Check size={14} />}
              </button>
            ))}
          </div>
          <span className="row wrap muted">
            <span title={c.build}>构建 {c.build.slice(0, 8)}</span>·{" "}
            {group.parallel ? "开关并行" : "顺序运行"} · 匹配 {matched} / {candidates} 组
          </span>
        </div>
        <p>
          <a className="link" href={runLink(c)}>
            批次说明 <ArrowUpRight size={12} />
          </a>
          　{c.note}
          {other && " " + other.c.note}
          {models.length === 1 && " 当前展示单模型。可在同一评测中加入多个模型，或合并条件一致的批次。"}
        </p>
      </section>
      {rows.length ? (
        <>
          <ModelChart rows={rows} />
          <Details rows={rows} />
          <TaskMatrix
            rows={rows}
            key={JSON.stringify([group.key, other?.key, models, side, category, client])}
          />
        </>
      ) : (
        <section className="card">
          <Empty>
            没有共同样本。请调整模型、入口、分类或工具模式。题面、入口不同或环境异常的记录已排除。
          </Empty>
        </section>
      )}
    </>
  );
}
