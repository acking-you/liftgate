import { quantity, tr } from "./i18n";
import { useContext, useState } from "react";
import { ArrowUpRight, Check, ChevronRight, Download, Play } from "lucide-react";
import {
  matchesTask,
  compare,
  compatible,
  conditions,
  initialGroup,
  type Group,
  type ModelRow,
} from "./board";
import {
  byId,
  tiers,
  categoryName,
  promptLanguage,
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
import {
  TierSelect,
  TierBadge,
  Empty,
  Model,
  Segments,
  Select,
  exportCsv,
  repeatLink,
  runLink,
  uniq,
} from "./ui";

function* measurements(rows: ModelRow[], side: Side) {
  for (const means of rows) for (const { c, p } of means.samples) yield { c, p, side, means };
}

function Details({ rows }: { rows: ModelRow[] }) {
  const [tab, set] = useState<"results" | "points">("results");
  return (
    <section className="card">
      <div className="card-head">
        <h2>{tr("模型表现", "Model performance")}</h2>
        <Segments
          label={tr("模型得分明细", "Model score breakdown")}
          value={tab}
          change={set}
          labels={{
            results: tr("成绩与用量", "Scores & usage"),
            points: tr("分项均分", "Mean by check"),
          }}
        />
      </div>
      <div className="scroll">
        <table className="model-table">
          <thead>
            <tr>
              <th>{tr("模型")}</th>
              <th>{tr("能力分")}</th>
              {tab === "results" ? (
                <>
                  <th>{tr("完整通过")}</th>
                  <th>{tr("部分得分")}</th>
                  <th>{tr("平均费用")}</th>
                  <th>{tr("总费用")}</th>
                  <th>{tr("平均用时")}</th>
                  <th>{tr("总 Token / 次")}</th>
                  <th>{tr("输出 / 次")}</th>
                  <th>{tr("请求 / 次")}</th>
                </>
              ) : (
                rubric.points.map((n, i) => (
                  <th key={i}>
                    {i === 0 ? tr("核心行为") : tr("第 " + (i + 1) + " 项", "Check " + (i + 1))} / {n}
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
                          ? tr("无费用记录", "No costs")
                          : r.priced < r.samples.length
                            ? tr("费用不完整", "Missing costs")
                            : tr("费用来源不一", "Mixed sources")}
                    </small>
                  )}
                </td>
                <td data-label={tr("能力分")}>
                  <b>{fmt(r.score, 2)}</b>
                </td>
                {tab === "results" ? (
                  <>
                    <td data-label={tr("完整通过")}>
                      {r.full} / {r.samples.length}
                      <small>{fmt((100 * r.full) / r.samples.length, 1)}%</small>
                    </td>
                    <td data-label={tr("部分得分")}>{r.partial}</td>
                    <td
                      data-label={tr("平均费用")}
                      title={
                        r.meanCostUsd != null
                          ? "$" + r.meanCostUsd
                          : tr("缺少完整同源费用", "Incomplete or mixed costs")
                      }
                    >
                      {usd(r.meanCostUsd)}
                    </td>
                    <td data-label={tr("总费用")}>
                      {usd(r.costUsd)}
                      <small>
                        {r.priced} / {r.samples.length} {tr("有价", "priced")}
                      </small>
                    </td>
                    <td data-label={tr("平均用时")}>{fmt(r.meanSeconds, 1)} s</td>
                    <td data-label={tr("总 Token / 次")} title={fmt(r.meanTokens)}>
                      {compact(r.meanTokens)}
                    </td>
                    <td data-label={tr("输出 / 次")} title={fmt(r.meanOutput)}>
                      {compact(r.meanOutput)}
                    </td>
                    <td data-label={tr("请求 / 次")}>{fmt(r.meanRequests, 1)}</td>
                  </>
                ) : (
                  r.meanPoints.map((v, i) => (
                    <td
                      key={i}
                      data-label={
                        (i === 0 ? tr("核心行为") : tr("第 " + (i + 1) + " 项", "Check " + (i + 1))) +
                        " / " +
                        rubric.points[i]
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
          ? tr(
              "平均费用含失败尝试。历史参考价按 Liftgate 价目表和已入账用量估算，实际订阅支出可能不同。",
              "Mean cost includes failed attempts. Historical estimates use Liftgate rates and recorded usage. Your subscription bill may differ.",
            )
          : tr(
              "每题 6 项，第一项为核心行为。各题的具体要求见下方逐题明细。",
              "Each task has six checks. The first tests core behavior. See the task breakdown for details.",
            )}
        <a className="link" href="#/methods">
          {tr("评分与费用口径", "Scoring & costs")} <ArrowUpRight size={13} />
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
        <h2>
          {tr("逐题得分 ·", "Task breakdown ·")} {samples.length}
        </h2>
        <small>
          {tr("展开查看具体计分点与单次费用", "Expand to see individual checks and cost per trial")}
        </small>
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
                <b>{task.title}</b> <TierBadge task={task} />
                <small>{clientName(p.client)}</small>
              </span>
              <span className="row wrap">
                {rows.map((r) => (
                  <span className="mini-result" key={r.model}>
                    {modelName(r.model)}{" "}
                    <b>
                      {r.samples[i]!.grade.total} {tr("分")}
                    </b>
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
                          {categoryName(task.category)} {tr("· 查看标准题面", "· View task")}{" "}
                          <ArrowUpRight size={12} />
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
                          {j + 1}　{text}{" "}
                          <span className="muted">
                            / {rubric.points[j]} {tr("分")}
                          </span>
                        </td>
                        {rows.map((r) => {
                          const s = r.samples[i]!;
                          const n = s.grade.points[j]!;
                          return (
                            <td key={r.model} className={n ? "point-earned" : "muted"}>
                              {n > 0 ? "✓ " : ""}
                              {n} {tr("分")}
                            </td>
                          );
                        })}
                      </tr>
                    ))}
                    <tr>
                      <td>{tr("交付与费用", "Delivery & cost")}</td>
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
                                ? tr("完整通过")
                                : a.status === "valid"
                                  ? tr("部分通过")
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
    (g.parallel ? tr(" · 并行") : "")
  );
}
export function Models({ data, id, params }: { data: Cohort[]; id?: string; params: URLSearchParams }) {
  const { byCohort } = useContext(Connection);
  const groups = conditions(data);
  const group =
    groups.find((g) => g.c.id === id && g.key === params.get("group")) ??
    groups.find((g) => g.c.id === id) ??
    initialGroup(groups);
  if (id && group.c.id !== id)
    return (
      <Empty>
        {tr("尚未加载指定批次。请在", "This batch is not loaded. Check")}
        <a className="link" href="#/jobs">
          {tr("运行与存储")}
        </a>
        {tr("中确认记录。", "for its status.")}
      </Empty>
    );
  const c = group.c;
  const extra = compatible(group, groups);
  const other = extra.find((g) => g.key === params.get("with"));
  const entries = group.entries.concat(other?.entries ?? []);
  const side: Side = params.get("side") === "off" ? "off" : "on";
  const clients = uniq(entries.map((e) => e.p.client));
  const categories = uniq(entries.map((e) => byId.get(e.p.task)!.category));
  const client = params.get("client") ?? "",
    category = params.get("category") ?? "",
    tier = params.get("tier") ?? "";
  const eligible = entries.filter(({ p }) => matchesTask(p, client, category, tier));
  const available = new Set(eligible.map(({ p }) => p.model));
  const requested = params.getAll("model");
  const all = group.models
    .concat(other?.models ?? [])
    .filter((m) => available.has(m) || requested.includes(m))
    .sort();
  const selected = all.filter((m) => requested.includes(m));
  const models = selected.length ? selected : all;
  const { matched, candidates, rows } = compare(eligible, models, side, !!other && !selected.length);
  function change(key: string, value: string | string[]) {
    const q = new URLSearchParams(params);
    q.delete(key);
    if (key === "with") {
      q.delete("model");
      q.delete("category");
      q.delete("tier");
      q.delete("client");
    }
    for (const v of Array.isArray(value) ? value : [value]) if (v) q.append(key, v);
    location.hash = "#/models/" + c.id + (q.size ? "?" + q : "");
  }
  function choose(key: string) {
    const next = groups.find((g) => g.key === key)!;
    const search = new URLSearchParams({ side, group: next.key });
    const owner = byCohort.get(next.c.id);
    if (owner) search.set("run", owner.id);
    location.hash = "#/models/" + next.c.id + "?" + search;
  }
  const samples = rows[0]?.samples ?? eligible;
  const ids = uniq(samples.map(({ p }) => p.task));
  const next =
    repeatLink(ids.join(","), group.harness) +
    "?" +
    new URLSearchParams({
      model: models.join(","),
      lang: samples.every(({ p }) => promptLanguage(p) === "en") ? "en" : "zh",
      client: client || (clients.length === 1 ? clients[0]! : "both"),
      effort: group.effort,
      mode: c.mode,
      limit: String(c.limit),
    });
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("模型对比")}</h1>
          <p>
            {tr(
              "固定评测条件，只比较所选模型都做过的相同题目和入口。",
              "Compare models on the same tasks, prompts and clients under matching conditions.",
            )}
          </p>
        </div>
        <div className="row wrap">
          <button
            className="btn"
            disabled={!matched}
            onClick={() => exportCsv("liftgate-models-" + side + ".csv", measurements(rows, side))}
          >
            <Download />
            {tr("导出 CSV")}
          </button>
          {ids.length > 0 && (
            <a href={next} className="btn">
              <Play />
              {tr("用这些模型新建评测", "Evaluate these models")}
            </a>
          )}
        </div>
      </div>
      <section className="card match-picker">
        <div className="between wrap">
          <div className="row wrap">
            <Select
              label={tr("评测条件", "Conditions")}
              value={group.key}
              change={choose}
              options={groups.map((g) => [g.key, description(g)])}
            />
            {extra.length > 0 && (
              <Select
                label={tr("加入同条件批次")}
                value={other?.key ?? ""}
                change={(v) => change("with", v)}
                options={[
                  ["", tr("加入同条件批次")],
                  ...extra.map((g): [string, string] => [g.key, g.c.title]),
                ]}
              />
            )}
            <Select
              label={tr("入口")}
              value={client}
              change={(v) => change("client", v)}
              options={[
                ["", tr("全部入口")],
                ...clients.map((k): [string, string] => [k, clientName(k)]),
              ]}
            />
            <TierSelect
              value={tier}
              change={(v) => change("tier", v)}
              available={tiers.filter((t) => entries.some((e) => byId.get(e.p.task)!.tier === t))}
            />
            <Select
              label={tr("分类")}
              value={category}
              change={(v) => change("category", v)}
              options={[
                ["", tr("全部分类")],
                ...categories.map((k): [string, string] => [k, categoryName(k)]),
              ]}
            />
          </div>
          <div className="row wrap">
            <Segments<Side>
              label={tr("工具模式", "Tool mode")}
              value={side}
              change={(v) => change("side", v)}
              labels={{ off: tr("直连"), on: "CodeMode · " + modeName[c.mode] }}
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
            <span title={c.build}>
              {tr("构建")} {c.build.slice(0, 8)}
            </span>
            · {group.parallel ? tr("开关并行", "Parallel") : tr("顺序运行", "Sequential")}{" "}
            {tr("· 匹配", "· Matched")} {matched} / {quantity(candidates, "组")}
          </span>
        </div>
        <p>
          <a className="link" href={runLink(c)}>
            {tr("批次说明", "Batch notes")} <ArrowUpRight size={12} />
          </a>
          　{c.note}
          {other && " " + other.c.note}
          {models.length === 1 &&
            tr(
              " 当前展示单模型。可在同一评测中加入多个模型，或合并条件一致的批次。",
              " Only one model is shown. Add models to the same evaluation or combine matching batches.",
            )}
        </p>
      </section>
      {rows.length ? (
        <>
          <ModelChart rows={rows} />
          <Details rows={rows} />
          <TaskMatrix
            rows={rows}
            key={JSON.stringify([group.key, other?.key, models, side, category, client, tier])}
          />
        </>
      ) : (
        <section className="card">
          <Empty>
            {tr(
              "没有共同样本。请调整模型、入口、段位、分类或工具模式。题面、入口不同或环境异常的记录已排除。",
              "No common samples. Try changing the model, client, tier, category or tool mode. Mismatched prompts, clients and environment errors are excluded.",
            )}
          </Empty>
        </section>
      )}
    </>
  );
}
