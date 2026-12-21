import { tr } from "./i18n";
import { useState } from "react";
import { ArrowLeftRight, ArrowUpRight } from "lucide-react";
import {
  byId,
  promptOf,
  clientName,
  harnessName,
  modelName,
  modeName,
  type Cohort,
  type Pair,
} from "./data";
import { compact, fmt, reason, score, summarize, usd } from "./stats";
import { Change, Empty, Export, Model, Select, pairKey, runLink, uniq } from "./ui";
import { conditions, grouped, initialGroup } from "./board";
import { ModeHelp } from "./Modes";

type Group = ReturnType<typeof grouped>[number];
function lines(g: Group) {
  return [
    modelName(g.p.model),
    g.p.effort,
    harnessName(g.p.harness),
    g.c.title + (g.group.parallel ? tr(" · 并行") : ""),
  ].join(" · ");
}
function Result({ group: g, pairs }: { group: Group; pairs: Pair[] }) {
  const s = summarize(pairs);
  const rows = [
    [tr("能力均分"), s.capability, (v: number) => fmt(v, 2), true],
    [tr("开关综合分"), s.score, (v: number) => fmt(v, 2), true],
    [tr("质量均分", "Mean quality"), s.quality, (v: number) => fmt(v, 2), true],
    [tr("全部通过", "Full pass"), s.passed, (v: number) => fmt(v), true],
    [tr("平均费用"), s.cost, usd, false],
    [tr("总用时"), s.seconds, (v: number) => fmt(v, 1) + " s", false],
    [tr("总 Token"), s.tokens, compact, false],
    [tr("扣缓存读取", "Excl. cache"), s.net, compact, false],
  ] as const;
  return (
    <section className="card">
      <div className="card-head">
        <Model id={g.p.model} />
        <a className="link" href={runLink(g.c)}>
          {tr("打开批次", "Open batch")} <ArrowUpRight size={14} />
        </a>
      </div>
      <div className="caption">
        {harnessName(g.p.harness)} · {g.p.effort} · {modeName[g.c.mode]} · {g.c.limit} s ·{" "}
        {g.c.build.slice(0, 8)}
      </div>
      <div className="scroll">
        <table className="metrics">
          <thead>
            <tr>
              <th>{tr("指标")}</th>
              <th>{tr("直连")}</th>
              <th>CodeMode</th>
              <th>{tr("变化", "Change")}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(([name, v, fn, points]) => (
              <tr key={name}>
                <td>{name}</td>
                <td>{v ? fn(v[0]) : "—"}</td>
                <td>{v ? fn(v[1]) : "—"}</td>
                <td>
                  <Change v={v} points={points} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}
function cell(p: Pair, g: Group) {
  return (
    <td>
      <a className="link" href={runLink(g.c) + "?pair=" + g.c.pairs.indexOf(p)}>
        {fmt(score(p, "off"), 2)} → {fmt(score(p, "on"), 2)}
      </a>
      <small>
        {clientName(p.client)} · {fmt(p.off!.seconds, 1)} → {fmt(p.on!.seconds, 1)} s
      </small>
    </td>
  );
}
export function Compare({ data }: { data: Cohort[] }) {
  const batches = conditions(data);
  const groups = grouped(batches);
  const initial = initialGroup(batches);
  const defaults = groups.filter((g) => g.group === initial);
  const [a, setA] = useState(""),
    [b, setB] = useState("");
  const [entryA, setEntryA] = useState(""),
    [entryB, setEntryB] = useState("");
  const left = groups.find((g) => g.key === a) ?? defaults[0]!;
  const right = groups.find((g) => g.key === b) ?? defaults[1] ?? groups.find((g) => g !== left) ?? left;
  const choices = groups.map((g): [string, string] => [g.key, lines(g)]);
  const candidates = (g: Group, client: string) =>
    g.pairs.filter((p) => !reason(p) && (!client || p.client === client));
  const first = candidates(left, entryA),
    second = candidates(right, entryB);
  const common = first.flatMap((x) => {
    const matches = second.filter((y) => y.task === x.task && promptOf(y) === promptOf(x));
    const y =
      matches.find((p) => p.client === x.client) ?? (matches.length === 1 ? matches[0] : undefined);
    if (!y || (x.client !== y.client && first.filter((p) => p.task === x.task).length > 1)) return [];
    return [{ x, y }];
  });
  const measured = common.filter(({ x, y }) => score(x, "on") != null && score(y, "on") != null);
  const lp = measured.map((m) => m.x),
    rp = measured.map((m) => m.y);
  const same = left.key === right.key && (!entryA || !entryB || entryA === entryB);
  const choicesFor = (g: Group) =>
    uniq(g.pairs.map((p) => p.client)).map((s): [string, string] => [s, clientName(s)]);
  const diffs = [
    left.c.build !== right.c.build && tr("构建"),
    left.c.mode !== right.c.mode && tr("模式"),
    left.c.limit !== right.c.limit && tr("时限"),
    left.p.effort !== right.p.effort && tr("档位", "Effort"),
    left.p.harness !== right.p.harness && "Harness",
    left.group.parallel !== right.group.parallel && tr("并行方式", "Concurrency"),
    common.some((m) => m.x.client !== m.y.client) && tr("入口"),
  ].filter(Boolean);
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("开关比较")}</h1>
          <p>
            {tr(
              "按题号和题面取交集，再分别计算每组开启 CodeMode 前后的变化。",
              "Match tasks by ID and exact prompt, then measure the change with CodeMode within each group.",
            )}
          </p>
        </div>
        <ModeHelp />
        {!same && measured.length > 0 && (
          <Export
            groups={[
              { c: left.c, pairs: lp },
              { c: right.c, pairs: rp },
            ]}
          />
        )}
      </div>
      <div className="choice-grid">
        <div className="row">
          <Select
            label={tr("左侧批次", "Left batch")}
            options={choices}
            value={left.key}
            change={(k) => {
              setA(k);
              setEntryA("");
            }}
          />
          <Select
            label={tr("左侧入口", "Left client")}
            value={entryA}
            change={setEntryA}
            options={[["", tr("全部入口")], ...choicesFor(left)]}
          />
        </div>
        <button
          className="icon"
          aria-label={tr("交换两组", "Swap groups")}
          onClick={() => {
            setA(right.key);
            setB(left.key);
            setEntryA(entryB);
            setEntryB(entryA);
          }}
        >
          <ArrowLeftRight />
        </button>
        <div className="row">
          <Select
            label={tr("右侧批次", "Right batch")}
            options={choices}
            value={right.key}
            change={(k) => {
              setB(k);
              setEntryB("");
            }}
          />
          <Select
            label={tr("右侧入口", "Right client")}
            value={entryB}
            change={setEntryB}
            options={[["", tr("全部入口")], ...choicesFor(right)]}
          />
        </div>
      </div>
      {!same && (
        <span className="muted">
          {tr("共同配对", "Common pairs")} {common.length} ·{" "}
          {tr("四次运行用量齐全", "All four trials metered")} {measured.length}
        </span>
      )}
      {same ? (
        <Empty>
          {tr(
            "请选择两个不同的模型、Harness、入口或批次。",
            "Choose two different models, harnesses, clients or batches.",
          )}
        </Empty>
      ) : !measured.length ? (
        <Empty>
          {tr(
            "所选两组没有题面相同且四侧用量齐全的配对。",
            "No matching prompts with complete usage for all four trials.",
          )}
        </Empty>
      ) : (
        <>
          {diffs.length > 0 && (
            <div className="notice">
              {tr("两组的", "The groups differ in ")}
              {diffs.join(tr("、", ", "))}
              {tr(
                "不同，请结合每组自己的直连结果解读分差。",
                ". Interpret each score against that group’s own direct baseline.",
              )}
            </div>
          )}
          <div className="twins">
            <Result group={left} pairs={lp} />
            <Result group={right} pairs={rp} />
          </div>
          <section className="card">
            <div className="card-head">
              <h2>
                {tr("共同任务 ·", "Common tasks ·")} {measured.length}
              </h2>
              <small>{tr("每列均为直连 → CodeMode", "Each column shows Direct → CodeMode")}</small>
            </div>
            <div className="scroll">
              <table>
                <thead>
                  <tr>
                    <th>{tr("题目", "Task")}</th>
                    <th>
                      {modelName(left.p.model)} / {harnessName(left.p.harness)}
                    </th>
                    <th>
                      {modelName(right.p.model)} / {harnessName(right.p.harness)}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {measured.map(({ x, y }) => (
                    <tr key={pairKey(x)}>
                      <td>
                        <a href={"#/tasks/" + x.task}>
                          {x.task.toUpperCase()}　{byId.get(x.task)!.title}
                        </a>
                      </td>
                      {cell(x, left)}
                      {cell(y, right)}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </section>
        </>
      )}
    </>
  );
}
