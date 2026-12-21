import { labels, quantity, tr } from "./i18n";
import { useState } from "react";
import {
  ArrowUpRight,
  Boxes,
  ChevronRight,
  CircleHelp,
  Database,
  GitCompareArrows,
  Layers3,
  ListChecks,
  Search,
} from "lucide-react";
import { conditions, grouped } from "./board";
import { clientName, harnessName, modeName, modelName, tasks, type Cohort } from "./data";
import { compact, display, fmt, metrics, summarize, type Metric, type Values } from "./stats";
import { ModeHelp } from "./Modes";
import { Change, Empty, Export, Mark, Model, Pill, Segments, Select, Stat, runLink, uniq } from "./ui";

type Group = ReturnType<typeof grouped>[number];
function selectMain(groups: Group[]) {
  const taken = new Set<string>();
  return groups
    .slice()
    .sort((a, b) => b.stats.metered - a.stats.metered || b.stats.paired - a.stats.paired)
    .filter(({ p, c, group }) => {
      const key = JSON.stringify([p.model, p.effort, p.harness, c.mode, group.parallel]);
      if (taken.has(key)) return false;
      taken.add(key);
      return true;
    });
}

function useFilter(data: Cohort[]) {
  const [model, setModel] = useState(""),
    [harness, setHarness] = useState(""),
    [client, setClient] = useState("");
  const [mode, setMode] = useState(""),
    [q, setQ] = useState("");
  const all = data.flatMap((c) => c.pairs);
  const filter = !!(model || harness || client || mode || q);
  const groups = data
    .filter(
      (c) =>
        (!mode || mode === c.mode) &&
        [c.title, c.id, c.build, c.date].join(" ").toLowerCase().includes(q.trim().toLowerCase()),
    )
    .map((c) => ({
      ...c,
      pairs: c.pairs.filter(
        (p) =>
          (!model || p.model === model) &&
          (!harness || p.harness === harness) &&
          (!client || p.client === client),
      ),
    }))
    .filter((c) => c.pairs.length);
  const fields = (
    <>
      <Select
        label={tr("模型")}
        value={model}
        change={setModel}
        options={[
          ["", tr("全部模型", "All models")],
          ...uniq(all.map((p) => p.model)).map((m): [string, string] => [m, modelName(m)]),
        ]}
      />
      <Select
        label="Harness"
        value={harness}
        change={setHarness}
        options={[
          ["", tr("全部 Harness", "All harnesses")],
          ...uniq(all.map((p) => p.harness)).map((h): [string, string] => [h, harnessName(h)]),
        ]}
      />
      <Select
        label={tr("客户端", "Client")}
        value={client}
        change={setClient}
        options={[
          ["", tr("全部入口")],
          ...uniq(all.map((p) => p.client)).map((h): [string, string] => [h, clientName(h)]),
        ]}
      />
      <Select
        label={tr("CodeMode 形态", "CodeMode variant")}
        value={mode}
        change={setMode}
        options={[["", tr("全部模式", "All modes")], ...Object.entries(modeName)]}
      />
      <ModeHelp active={Object.hasOwn(modeName, mode) ? (mode as Cohort["mode"]) : undefined} />
      {filter && (
        <button
          className="link"
          onClick={() => {
            setModel("");
            setHarness("");
            setClient("");
            setMode("");
            setQ("");
          }}
        >
          {tr("重置")}
        </button>
      )}
    </>
  );
  return { groups, fields, q, setQ };
}

function Bars({ values, metric, scale }: { values: Values | null; metric: Metric; scale: number }) {
  if (!values) return <span className="muted">{tr("无可比用量", "No comparable usage")}</span>;
  return (
    <div className="bars" title={fmt(values[0], 2) + " → " + fmt(values[1], 2)}>
      {values.map((value, i) => (
        <div className="bar" key={i}>
          <span style={{ width: (100 * value) / scale + "%" }} />
          <b>{display(metric, value)}</b>
        </div>
      ))}
    </div>
  );
}

const tabs = labels({
  capability: "能力分",
  score: "开关综合分",
  cost: "费用",
  seconds: "用时",
  tokens: "Token",
  net: "扣除缓存",
  rate: "通过率",
});
export function Overview({ data }: { data: Cohort[] }) {
  const { groups, fields } = useFilter(data);
  const [metric, setMetric] = useState<Metric>("score");
  const [scope, setScope] = useState("main");
  const all = groups.flatMap((c) => c.pairs);
  const stats = summarize(all);
  const countModels = uniq(all.map((p) => p.model)).length;
  const countTasks = uniq(all.map((p) => p.task)).length;
  const split = grouped(conditions(groups));
  const visible = scope === "all" ? split : selectMain(split);
  const max =
    metric === "score" || metric === "rate" || metric === "capability"
      ? 100
      : Math.max(1e-10, ...visible.flatMap((g) => g.stats[metric] ?? []));
  const samples = visible.map(({ c, pairs }) => ({ c, pairs }));
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("CodeMode 对照评测", "CodeMode benchmark")}</h1>
          <p>
            {tr(
              "固定模型、Harness 和题目，对比直连工具与开启 CodeMode 后的表现。",
              "Compare direct tools and CodeMode using the same model, harness and task.",
            )}
          </p>
        </div>
        <Export groups={samples} />
      </div>
      <div className="filters">{fields}</div>
      <div className="stats">
        <Stat
          label={
            <>
              <Boxes />
              {tr("模型", "Models")}
            </>
          }
          foot={
            quantity(uniq(all.map((p) => p.harness)).length, "个 Harness") +
            " · " +
            quantity(uniq(all.map((p) => p.client)).length, "个入口")
          }
        >
          {countModels}
        </Stat>
        <Stat
          label={
            <>
              <ListChecks />
              {tr("已测题目", "Tasks tried")}
            </>
          }
          foot={
            <>
              {tr("题库共", "Out of")} <b>{tasks.length}</b> {tr("道 · Rust / Web", "Rust and web tasks")}
            </>
          }
        >
          {countTasks}
        </Stat>
        <Stat
          label={
            <>
              <GitCompareArrows />
              {tr("同题配对")}
            </>
          }
          foot={
            <>
              <b>{stats.metered}</b> {tr("对用量完整", "with full usage")}
            </>
          }
        >
          {fmt(stats.paired)}
        </Stat>
        <Stat
          label={
            <>
              <Layers3 />
              {tr("运行次数")}
            </>
          }
          foot={
            <>
              {quantity(groups.length, "个批次")} ·{" "}
              {quantity(stats.attempts - stats.paired * 2, "次未配对")}
            </>
          }
        >
          {fmt(stats.attempts)}
        </Stat>
      </div>
      <section className="card">
        <div className="card-head">
          <div className="row">
            <h2>{tr("模型与 Harness", "Models & harnesses")}</h2>
            <a className="help" href="#/methods" aria-label={tr("查看评分规则", "View scoring rules")}>
              <CircleHelp size={15} />
            </a>
          </div>
          <Segments<Metric>
            label={tr("对照指标", "Metric")}
            value={metric}
            labels={tabs}
            change={setMetric}
          />
        </div>
        <div className="between legend">
          <div className="row">
            <span className="key">{tr("直连")}</span>
            <span className="key enabled">CodeMode</span>
            <span className="muted hint">
              {metric === "score" || metric === "rate" || metric === "capability"
                ? tr("越高越好", "Higher is better")
                : tr("越低越好", "Lower is better")}
            </span>
          </div>
          <Select
            label={tr("显示批次", "Show batches")}
            value={scope}
            change={setScope}
            options={[
              ["main", tr("每组最多有效配对", "Most scored pairs")],
              ["all", tr("全部批次")],
            ]}
          />
        </div>
        {visible.length ? (
          <div className="scroll">
            <table className="compare-table">
              <thead>
                <tr>
                  <th>{tr("模型 / 档位", "Model / effort")}</th>
                  <th>{tr("Harness / 批次", "Harness / batch")}</th>
                  <th>{tr("计分 / 配对")}</th>
                  <th className="chart-col">{metrics[metric]}</th>
                  <th>
                    {metric === "capability"
                      ? tr("能力分差")
                      : metric === "cost"
                        ? tr("费用变化")
                        : tr("综合分差")}
                  </th>
                  <th>{tr("用时变化")}</th>
                  <th>{tr("Token 变化")}</th>
                  <th aria-label={tr("查看", "View")} />
                </tr>
              </thead>
              <tbody>
                {visible.map(({ c, key, p, stats: s, pairs }) => {
                  const names = uniq(pairs.map((item) => clientName(item.client)));
                  const href =
                    runLink(c) +
                    "?" +
                    new URLSearchParams({
                      model: p.model,
                      effort: p.effort,
                      harness: p.harness,
                      ...(names.length === 1 ? { client: p.client } : {}),
                    });
                  return (
                    <tr
                      key={key}
                      className="action"
                      onClick={() => {
                        location.hash = href;
                      }}
                    >
                      <td>
                        <a href={href}>
                          <Model id={p.model} />
                        </a>
                        <small className="indent">
                          {p.effort} · {modeName[c.mode]}
                        </small>
                      </td>
                      <td>
                        <span className="row">
                          <Mark id={p.harness} size={15} />
                          {harnessName(p.harness)}
                        </span>
                        <small>{c.title}</small>
                      </td>
                      <td
                        title={names.join(" / ")}
                        data-label={tr("对", s.paired === 1 ? "pair" : "pairs")}
                      >
                        {s.metered} <span className="muted">/ {s.paired}</span>
                      </td>
                      <td>
                        <Bars values={s[metric]} metric={metric} scale={max} />
                      </td>
                      <td
                        data-title={
                          metric === "capability"
                            ? tr("能力分差")
                            : metric === "cost"
                              ? tr("费用变化")
                              : tr("综合分差")
                        }
                      >
                        {metric === "cost" ? (
                          <Change v={s.cost} />
                        ) : (
                          <Change v={metric === "capability" ? s.capability : s.score} points />
                        )}
                      </td>
                      <td data-title={tr("用时")}>
                        <Change v={s.seconds} />
                      </td>
                      <td>
                        <Change v={s.tokens} />
                      </td>
                      <td>
                        <ChevronRight />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>{tr("当前筛选没有运行记录，请调整筛选条件。", "No trials match these filters.")}</Empty>
        )}
        <div className="foot">
          <span>
            {scope === "all"
              ? tr("逐个批次展示。", "Showing each batch.")
              : tr(
                  "每个模型、档位、Harness 和模式展示计分对数最多的批次。同数取较新记录。",
                  "For each model, effort, harness and mode, the batch with the most scored pairs is shown. Ties favor the latest batch.",
                )}{" "}
            {tr("变化均相对直连。", "Changes are relative to direct tools.")}
            {metric === "cost" &&
              tr(
                " 仅展示双侧费用完整且来源一致的批次。历史价格为估算。",
                " Costs require complete data from the same source on both sides. Historical prices are estimates.",
              )}
          </span>
          <a className="link" href="#/runs">
            {tr("查看批次", "View batch")} <ArrowUpRight size={14} />
          </a>
        </div>
      </section>
      <div className="section-title">
        <h2>{tr("最近批次", "Recent batches")}</h2>
        <a href="#/runs" className="link">
          {tr("全部记录", "View all")} <ChevronRight size={14} />
        </a>
      </div>
      <div className="recent">
        {groups.slice(0, 3).map((c) => {
          const s = summarize(c.pairs);
          return (
            <a className="card recent-item" key={c.id} href={runLink(c)}>
              <div className="between">
                <span className="row">
                  <Mark id={c.pairs[0]!.model} />
                  <b>{c.title}</b>
                </span>
                <ChevronRight size={15} />
              </div>
              <p>{c.note}</p>
              <small>
                {c.date}　·　{quantity(s.attempts, "次运行")} · {quantity(s.metered, "对计分")}
              </small>
            </a>
          );
        })}
      </div>
    </>
  );
}

export function History({ data }: { data: Cohort[] }) {
  const { groups, fields, q, setQ } = useFilter(data);
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("评测批次")}</h1>
          <p>
            {tr(
              "按构建与试验计划分别保存。点击批次查看逐题结果。",
              "Each build and schedule has its own record. Select a batch to see individual tasks.",
            )}
          </p>
        </div>
        <Export groups={groups.map((c) => ({ c, pairs: c.pairs }))} />
      </div>
      <div className="filters">
        <label className="search">
          <Search />
          <input
            type="search"
            aria-label={tr("搜索批次", "Search batches")}
            placeholder={tr("搜索批次、构建或日期", "Search batch, build or date")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </label>
        {fields}
      </div>
      <section className="card">
        <div className="card-head">
          <h2 className="row">
            <Database />
            {quantity(groups.length, "个批次")}
          </h2>
          <span className="muted">{tr("从直连到 CodeMode", "Direct → CodeMode")}</span>
        </div>
        {!groups.length ? (
          <Empty>{tr("没有符合条件的批次", "No matching batches")}</Empty>
        ) : (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>{tr("批次 / 构建", "Batch / build")}</th>
                  <th>{tr("模型")}</th>
                  <th>{tr("模式")}</th>
                  <th>{tr("运行", "Trials")}</th>
                  <th>{tr("计分 / 配对")}</th>
                  <th>{tr("总用时")}</th>
                  <th>{tr("总 Token")}</th>
                  <th>{tr("分差")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {groups.map((c) => {
                  const s = summarize(c.pairs),
                    models = uniq(c.pairs.map((p) => p.model));
                  return (
                    <tr
                      key={c.id}
                      className="action"
                      onClick={() => {
                        location.hash = runLink(c);
                      }}
                    >
                      <td>
                        <a href={runLink(c)}>
                          <b>{c.title}</b>
                        </a>
                        <small>
                          {c.date} · {c.build.slice(0, 8)}
                        </small>
                      </td>
                      <td>
                        <Model id={models[0]!} />
                        {models.length > 1 && <Pill>+{models.length - 1}</Pill>}
                        <small className="indent">
                          {uniq(c.pairs.map((p) => harnessName(p.harness))).join(" / ")}
                        </small>
                      </td>
                      <td>
                        <Pill>{modeName[c.mode]}</Pill>
                      </td>
                      <td>{s.attempts}</td>
                      <td>
                        {s.metered} / {s.paired}
                      </td>
                      <td data-title={tr("用时")}>
                        <Change v={s.seconds} />
                        <small>{s.seconds?.map((n) => fmt(n) + " s").join(" → ")}</small>
                      </td>
                      <td>
                        <Change v={s.tokens} />
                        <small>{s.tokens?.map((n) => compact(n)).join(" → ")}</small>
                      </td>
                      <td>
                        <Change v={s.score} points />
                      </td>
                      <td>
                        <ChevronRight />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </>
  );
}
