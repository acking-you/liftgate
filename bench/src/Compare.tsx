import { useState } from "react";
import { ArrowLeftRight, ArrowUpRight } from "lucide-react";
import { byId, clientName, harnessName, modelName, modeName, type Cohort, type Pair } from "./data";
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
    g.c.title + (g.group.parallel ? " · 并行" : ""),
  ].join(" · ");
}
function Result({ group: g, pairs }: { group: Group; pairs: Pair[] }) {
  const s = summarize(pairs);
  const rows = [
    ["能力均分", s.capability, (v: number) => fmt(v, 2), true],
    ["开关综合分", s.score, (v: number) => fmt(v, 2), true],
    ["质量均分", s.quality, (v: number) => fmt(v, 2), true],
    ["全部通过", s.passed, (v: number) => fmt(v), true],
    ["平均费用", s.cost, usd, false],
    ["总用时", s.seconds, (v: number) => fmt(v, 1) + " s", false],
    ["总 Token", s.tokens, compact, false],
    ["扣缓存读取", s.net, compact, false],
  ] as const;
  return (
    <section className="card">
      <div className="card-head">
        <Model id={g.p.model} />
        <a className="link" href={runLink(g.c)}>
          打开批次 <ArrowUpRight size={14} />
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
              <th>指标</th>
              <th>直连</th>
              <th>CodeMode</th>
              <th>变化</th>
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
    const matches = second.filter(
      (y) =>
        y.task === x.task &&
        (y.instruction ?? byId.get(y.task)!.instruction) ===
          (x.instruction ?? byId.get(x.task)!.instruction),
    );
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
    left.c.build !== right.c.build && "构建",
    left.c.mode !== right.c.mode && "模式",
    left.c.limit !== right.c.limit && "时限",
    left.p.effort !== right.p.effort && "档位",
    left.p.harness !== right.p.harness && "Harness",
    left.group.parallel !== right.group.parallel && "并行方式",
    common.some((m) => m.x.client !== m.y.client) && "入口",
  ].filter(Boolean);
  return (
    <>
      <div className="page-title">
        <div>
          <h1>开关比较</h1>
          <p>按题号和题面取交集，再分别计算每组开启 CodeMode 前后的变化。</p>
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
            label="左侧批次"
            options={choices}
            value={left.key}
            change={(k) => {
              setA(k);
              setEntryA("");
            }}
          />
          <Select
            label="左侧入口"
            value={entryA}
            change={setEntryA}
            options={[["", "全部入口"], ...choicesFor(left)]}
          />
        </div>
        <button
          className="icon"
          aria-label="交换两组"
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
            label="右侧批次"
            options={choices}
            value={right.key}
            change={(k) => {
              setB(k);
              setEntryB("");
            }}
          />
          <Select
            label="右侧入口"
            value={entryB}
            change={setEntryB}
            options={[["", "全部入口"], ...choicesFor(right)]}
          />
        </div>
      </div>
      {!same && (
        <span className="muted">
          共同配对 {common.length} 组 · 四次运行用量齐全 {measured.length} 组
        </span>
      )}
      {same ? (
        <Empty>请选择两个不同的模型、Harness、入口或批次。</Empty>
      ) : !measured.length ? (
        <Empty>所选两组没有题面相同且四侧用量齐全的配对。</Empty>
      ) : (
        <>
          {diffs.length > 0 && (
            <div className="notice">两组的{diffs.join("、")}不同，请结合每组自己的直连结果解读分差。</div>
          )}
          <div className="twins">
            <Result group={left} pairs={lp} />
            <Result group={right} pairs={rp} />
          </div>
          <section className="card">
            <div className="card-head">
              <h2>共同任务 · {measured.length}</h2>
              <small>每列均为直连 → CodeMode</small>
            </div>
            <div className="scroll">
              <table>
                <thead>
                  <tr>
                    <th>题目</th>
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
