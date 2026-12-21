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
import { clientName, harnessName, modeName, modelName, tasks, type Cohort, type Pair } from "./data";
import { compact, display, fmt, metrics, summarize, type Metric, type Values } from "./stats";
import { ModeHelp } from "./Modes";
import { Change, Empty, Export, Mark, Model, Pill, Segments, Select, Stat, runLink, uniq } from "./ui";

export function grouped(cohorts: Cohort[]) {
  return cohorts.flatMap((c) => {
    const parts = new Map<string, Pair[]>();
    for (const p of c.pairs) {
      const key = JSON.stringify([p.model, p.harness, p.effort]);
      if (!parts.has(key)) parts.set(key, []);
      parts.get(key)!.push(p);
    }
    return [...parts.entries()].map(([key, pairs]) => ({
      key: c.id + key,
      c,
      pairs,
      p: pairs[0]!,
      stats: summarize(pairs),
    }));
  });
}
type Group = ReturnType<typeof grouped>[number];
function selectMain(groups: Group[]) {
  const taken = new Set<string>();
  return groups
    .slice()
    .sort((a, b) => b.stats.metered - a.stats.metered || b.stats.paired - a.stats.paired)
    .filter(({ p, c }) => {
      const key = JSON.stringify([p.model, p.effort, p.harness, c.mode]);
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
        label="模型"
        value={model}
        change={setModel}
        options={[
          ["", "全部模型"],
          ...uniq(all.map((p) => p.model)).map((m): [string, string] => [m, modelName(m)]),
        ]}
      />
      <Select
        label="Harness"
        value={harness}
        change={setHarness}
        options={[
          ["", "全部 Harness"],
          ...uniq(all.map((p) => p.harness)).map((h): [string, string] => [h, harnessName(h)]),
        ]}
      />
      <Select
        label="客户端"
        value={client}
        change={setClient}
        options={[
          ["", "全部入口"],
          ...uniq(all.map((p) => p.client)).map((h): [string, string] => [h, clientName(h)]),
        ]}
      />
      <Select
        label="CodeMode 形态"
        value={mode}
        change={setMode}
        options={[["", "全部模式"], ...Object.entries(modeName)]}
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
          重置
        </button>
      )}
    </>
  );
  return { groups, fields, q, setQ };
}

function Bars({ values, metric, scale }: { values: Values | null; metric: Metric; scale: number }) {
  if (!values) return <span className="muted">无可比用量</span>;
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

const tabs = {
  capability: "能力分",
  score: "开关综合分",
  cost: "费用",
  seconds: "用时",
  tokens: "Token",
  net: "扣除缓存",
  rate: "通过率",
};
export function Overview({ data }: { data: Cohort[] }) {
  const { groups, fields } = useFilter(data);
  const [metric, setMetric] = useState<Metric>("score");
  const [scope, setScope] = useState("main");
  const all = groups.flatMap((c) => c.pairs);
  const stats = summarize(all);
  const countModels = uniq(all.map((p) => p.model)).length;
  const countTasks = uniq(all.map((p) => p.task)).length;
  const split = grouped(groups);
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
          <h1>CodeMode 对照评测</h1>
          <p>固定模型、Harness 和题目，对比直连工具与开启 CodeMode 后的表现。</p>
        </div>
        <Export groups={samples} />
      </div>
      <div className="filters">{fields}</div>
      <div className="stats">
        <Stat
          label={
            <>
              <Boxes />
              模型
            </>
          }
          foot={
            uniq(all.map((p) => p.harness)).length +
            " 个 Harness · " +
            uniq(all.map((p) => p.client)).length +
            " 个入口"
          }
        >
          {countModels}
        </Stat>
        <Stat
          label={
            <>
              <ListChecks />
              已测题目
            </>
          }
          foot={
            <>
              题库共 <b>{tasks.length}</b> 道 · Rust / Web
            </>
          }
        >
          {countTasks}
        </Stat>
        <Stat
          label={
            <>
              <GitCompareArrows />
              同题配对
            </>
          }
          foot={
            <>
              <b>{stats.metered}</b> 对用量完整
            </>
          }
        >
          {fmt(stats.paired)}
        </Stat>
        <Stat
          label={
            <>
              <Layers3 />
              运行次数
            </>
          }
          foot={
            <>
              <b>{groups.length}</b> 个批次 · {stats.attempts - stats.paired * 2} 次未配对
            </>
          }
        >
          {fmt(stats.attempts)}
        </Stat>
      </div>
      <section className="card">
        <div className="card-head">
          <div className="row">
            <h2>模型与 Harness</h2>
            <a className="help" href="#/methods" aria-label="查看评分规则">
              <CircleHelp size={15} />
            </a>
          </div>
          <Segments<Metric> label="对照指标" value={metric} labels={tabs} change={setMetric} />
        </div>
        <div className="between legend">
          <div className="row">
            <span className="key">直连</span>
            <span className="key enabled">CodeMode</span>
            <span className="muted hint">
              {metric === "score" || metric === "rate" || metric === "capability"
                ? "越高越好"
                : "越低越好"}
            </span>
          </div>
          <Select
            label="显示批次"
            value={scope}
            change={setScope}
            options={[
              ["main", "每组最多有效配对"],
              ["all", "全部批次"],
            ]}
          />
        </div>
        {visible.length ? (
          <div className="scroll">
            <table className="compare-table">
              <thead>
                <tr>
                  <th>模型 / 档位</th>
                  <th>Harness / 批次</th>
                  <th>计分 / 配对</th>
                  <th className="chart-col">{metrics[metric]}</th>
                  <th>
                    {metric === "capability" ? "能力分差" : metric === "cost" ? "费用变化" : "综合分差"}
                  </th>
                  <th>用时变化</th>
                  <th>Token 变化</th>
                  <th aria-label="查看" />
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
                      <td title={names.join(" / ")}>
                        {s.metered} <span className="muted">/ {s.paired}</span>
                      </td>
                      <td>
                        <Bars values={s[metric]} metric={metric} scale={max} />
                      </td>
                      <td
                        data-title={
                          metric === "capability"
                            ? "能力分差"
                            : metric === "cost"
                              ? "费用变化"
                              : "综合分差"
                        }
                      >
                        {metric === "cost" ? (
                          <Change v={s.cost} />
                        ) : (
                          <Change v={metric === "capability" ? s.capability : s.score} points />
                        )}
                      </td>
                      <td>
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
          <Empty>当前筛选没有运行记录，请调整筛选条件。</Empty>
        )}
        <div className="foot">
          <span>
            {scope === "all"
              ? "逐个批次展示。"
              : "每个模型、档位、Harness 和模式展示计分对数最多的批次。同数取较新记录。"}{" "}
            变化均相对直连。
            {metric === "cost" && " 仅展示双侧费用完整且来源一致的批次。历史价格为估算。"}
          </span>
          <a className="link" href="#/runs">
            查看批次 <ArrowUpRight size={14} />
          </a>
        </div>
      </section>
      <div className="section-title">
        <h2>最近批次</h2>
        <a href="#/runs" className="link">
          全部记录 <ChevronRight size={14} />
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
                {c.date}　·　{s.attempts} 次运行　·　{s.metered} 对计分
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
          <h1>评测批次</h1>
          <p>按构建与试验计划分别保存。点击批次查看逐题结果。</p>
        </div>
        <Export groups={groups.map((c) => ({ c, pairs: c.pairs }))} />
      </div>
      <div className="filters">
        <label className="search">
          <Search />
          <input
            type="search"
            aria-label="搜索批次"
            placeholder="搜索批次、构建或日期"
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
            {groups.length} 个批次
          </h2>
          <span className="muted">从直连到 CodeMode</span>
        </div>
        {!groups.length ? (
          <Empty>没有符合条件的批次</Empty>
        ) : (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>批次 / 构建</th>
                  <th>模型</th>
                  <th>模式</th>
                  <th>运行</th>
                  <th>计分 / 配对</th>
                  <th>总用时</th>
                  <th>总 Token</th>
                  <th>分差</th>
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
                      <td>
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
