import { useState, type ReactNode } from "react";
import {
  ArrowLeft,
  ArrowUpRight,
  CheckCircle2,
  ChevronRight,
  Clock3,
  Coins,
  Download,
  Gauge,
  Play,
} from "lucide-react";
import {
  byId,
  costSource,
  rubric,
  usageLabels,
  efforts,
  harnesses,
  issues,
  clientName,
  harnessName,
  modeName,
  modelId,
  modelName,
  sides,
  statusText,
  type Arm,
  type Cohort,
  type Pair,
} from "./data";
import {
  capability,
  compact,
  fmt,
  percent,
  quality,
  reason,
  score,
  signed,
  summarize,
  usd,
  type Values,
} from "./stats";
import { ModeHelp } from "./Modes";
import {
  Change,
  Empty,
  Export,
  Mask,
  Model,
  Pill,
  Select,
  Sheet,
  Stat,
  exportReport,
  pairKey,
  repeatLink,
  runLink,
  uniq,
} from "./ui";
import { Traces } from "./Traces";
import { Instruction } from "./Tasks";

function verdict(a?: Arm) {
  if (!a) return "缺失";
  return a.status !== "valid" ? statusText[a.status] : quality(a) === 60 ? "完整通过" : "部分通过";
}
function SideStatus({ a }: { a?: Arm }) {
  return (
    <Pill tone={a?.status === "valid" ? (quality(a) === 60 ? "good" : "warn") : a ? "bad" : ""}>
      {verdict(a)}
    </Pill>
  );
}
function breakdown(p: Pair, fn: (a: Arm) => ReactNode) {
  return sides.map((s) => <td key={s}>{p[s] ? fn(p[s]) : "—"}</td>);
}
function PairSheet({ p, c, close }: { p: Pair; c: Cohort; close: () => void }) {
  const t = byId.get(p.task)!;
  const why = reason(p);
  const [expanded, expand] = useState(true);
  const checked = (a: Arm) => a.status !== "unverified" && a.status !== "scope";
  const supported =
    modelId.test(p.model) &&
    harnesses.some((h) => h.id === p.harness) &&
    (p.harness === "codex"
      ? ["cli", "app"].includes(p.client) && efforts.includes(p.effort) && c.mode !== "native"
      : p.client === "cli" && p.effort === "default" && c.mode === "native");
  const replay =
    repeatLink(t.id, p.harness) +
    "?" +
    new URLSearchParams({
      model: p.model,
      client: p.client,
      effort: p.effort,
      mode: c.mode,
      limit: String(c.limit),
    });
  return (
    <Sheet title={p.task.toUpperCase() + "　" + t.title} close={close}>
      <div className="row wrap">
        <Model id={p.model} />
        <Pill>{p.effort}</Pill>
        <span>
          {harnessName(p.harness)} · {clientName(p.client)}
        </span>
        <span className="muted">
          {p.first === "parallel" ? "同时起跑" : p.first === "on" ? "先开" : "先关"}
        </span>
      </div>
      <Instruction task={t} text={p.instruction} />
      {sides.map(
        (s) =>
          p[s]?.issue && (
            <div key={s} className="notice">
              {issues[p[s].issue]}
            </div>
          ),
      )}
      <section>
        <div className="between">
          <h3>逐项对照</h3>
          <ModeHelp active={c.mode} />
        </div>
        <table className="metrics">
          <thead>
            <tr>
              <th>指标</th>
              <th>直连</th>
              <th>CodeMode · {modeName[c.mode]}</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <td>能力分 / 100</td>
              {breakdown(p, (a) => (
                <b>{fmt(capability(p.task, a)?.total)}</b>
              ))}
            </tr>
            <tr>
              <td>费用 / USD</td>
              {breakdown(p, (a) =>
                a.cost ? (
                  <span title={"$" + a.cost.usd}>
                    {usd(a.cost.usd)}
                    <small>{costSource[a.cost.source]}</small>
                  </span>
                ) : (
                  "—"
                ),
              )}
            </tr>
            <tr>
              <td>交付</td>
              {breakdown(p, (a) => (
                <SideStatus a={a} />
              ))}
            </tr>
            <tr>
              <td>构建 / 类型检查</td>
              {breakdown(p, (a) => (a.build === undefined ? "—" : a.build ? "通过" : "失败"))}
            </tr>
            {(p.off?.observed || p.on?.observed) && (
              <tr>
                <td>注册的编排方式</td>
                {breakdown(p, (a) => a.observed ?? "—")}
              </tr>
            )}
            {(p.off?.provider || p.on?.provider) && (
              <tr>
                <td>提供方</td>
                {breakdown(p, (a) => a.provider ?? "—")}
              </tr>
            )}
            <tr>
              <td>
                <button className="link" aria-expanded={expanded} onClick={() => expand(!expanded)}>
                  六项计分{" "}
                  <ChevronRight size={13} style={{ transform: expanded ? "rotate(90deg)" : undefined }} />
                </button>
              </td>
              {breakdown(p, (a) => (checked(a) ? <Mask checks={a.checks} /> : "—"))}
            </tr>
            {expanded &&
              t.labels.map((name, i) => (
                <tr key={i}>
                  <td>
                    {i + 1}　{name}{" "}
                    <small>
                      {rubric.points[i]} 分{t.initial[i] === "1" ? " · 起始已通过" : ""}
                    </small>
                  </td>
                  {breakdown(p, (a) =>
                    !checked(a) ? (
                      "—"
                    ) : (
                      <span className={a.checks[i] === "1" ? "point-earned" : "muted"}>
                        {a.checks[i] === "1" ? "✓" : "×"}　{capability(p.task, a)?.points[i]} 分
                      </span>
                    ),
                  )}
                </tr>
              ))}
            <tr>
              <td>配对质量分 / 60</td>
              {breakdown(p, (a) => (a.status === "unverified" ? "—" : quality(a)))}
            </tr>
            <tr>
              <td>用时</td>
              {breakdown(p, (a) => fmt(a.seconds, 2) + " s")}
            </tr>
            <tr>
              <td>总 Token</td>
              {breakdown(p, (a) => fmt(a.tokens))}
            </tr>
            {(p.off?.usage || p.on?.usage) &&
              Object.entries(usageLabels).map(([key, name]) => (
                <tr key={key}>
                  <td>{name} Token</td>
                  {breakdown(p, (a) => fmt(a.usage?.[key as keyof typeof usageLabels]))}
                </tr>
              ))}
            <tr>
              <td>扣除缓存读取</td>
              {breakdown(p, (a) => fmt(a.net))}
            </tr>
            <tr>
              <td>网关请求</td>
              {breakdown(p, (a) => fmt(a.requests))}
            </tr>
            <tr>
              <td>模型轮次</td>
              {breakdown(p, (a) => fmt(a.rounds))}
            </tr>
            <tr>
              <td>工具调用</td>
              {breakdown(p, (a) => fmt(a.tools))}
            </tr>
            <tr>
              <td>其中 exec</td>
              {breakdown(p, (a) => fmt(a.execs))}
            </tr>
            <tr>
              <td>工具报错</td>
              {breakdown(p, (a) => fmt(a.errors))}
            </tr>
            <tr>
              <td>首个网关请求</td>
              {breakdown(p, (a) => (a.firstRequest == null ? "—" : fmt(a.firstRequest, 2) + " s"))}
            </tr>
            <tr>
              <td>开关综合分 / 100</td>
              {sides.map((s) => (
                <td key={s}>
                  <b>{fmt(score(p, s), 2)}</b>
                </td>
              ))}
            </tr>
          </tbody>
        </table>
        <p>
          {why ??
            (score(p, "on") == null
              ? "用量不全，保留能力分和用时，不计算本对综合分。"
              : "能力分按可交付的行为累计，开关综合分沿用历史规则。横线表示没有可用数据。")}
        </p>
        {(p.on?.resolved || p.off?.resolved) && (
          <small>
            实际模型　{p.off?.resolved ?? "—"} → {p.on?.resolved ?? "—"}
          </small>
        )}
      </section>
      <Traces key={pairKey(p)} c={c} p={p} />
      <div className="between">
        <a className="link" href={"#/tasks/" + t.id}>
          查看题目历史 <ArrowUpRight size={14} />
        </a>
        {supported && (
          <a href={replay} className="btn primary">
            <Play />
            复跑此题
          </a>
        )}
      </div>
      {!supported && (
        <div className="notice">
          当前运行器无法复现该客户端配置。请按 bench/README.md 使用 <code>prepare {t.id}</code>{" "}
          准备工作区，交给原客户端后用 <code>verify {t.id}</code> 验收。
        </div>
      )}
    </Sheet>
  );
}

function values(p: Pair, key: "seconds" | "tokens" | "net"): Values | null {
  const a = p.off?.[key],
    b = p.on?.[key];
  return !reason(p) && a != null && b != null ? [a, b] : null;
}
function Scatter({ pairs, show }: { pairs: Pair[]; show: (p: Pair) => void }) {
  const [focus, hover] = useState<Pair | null>(null);
  const dots = pairs.flatMap((p) => {
    const x = percent(values(p, "seconds")),
      y = percent(values(p, "tokens"));
    return x === null || y === null ? [] : [{ x, y, p }];
  });
  const limit = (xs: number[]) => Math.ceil((Math.max(10, ...xs.map(Math.abs)) * 1.06) / 10) * 10;
  const lx = limit(dots.map((d) => d.x)),
    ly = limit(dots.map((d) => d.y));
  const current = dots.find((d) => d.p === focus);
  return (
    <section className="card scatter">
      <div className="card-head">
        <h2>用时与 Token 变化</h2>
        <small>相对直连 · {dots.length} 对</small>
      </div>
      {!dots.length ? (
        <Empty>没有两侧用量完整的样本</Empty>
      ) : (
        <>
          <div className="plot">
            <span className="top-y">+{ly}%</span>
            <span className="bottom-y">−{ly}%</span>
            <span className="left-x">−{lx}%</span>
            <span className="right-x">+{lx}%</span>
            <span className="x-axis">用时 →</span>
            <span className="y-axis">Token →</span>
            <span className="quadrant">更快且更省</span>
            {dots.map(({ p, x, y }) => (
              <button
                className={
                  "dot " +
                  (quality(p.on!) < 60 || quality(p.off!) < 60 ? "partial" : x < 0 && y < 0 ? "win" : "")
                }
                style={{ left: 50 + (50 * x) / lx + "%", bottom: 50 + (50 * y) / ly + "%" }}
                key={pairKey(p)}
                aria-label={
                  modelName(p.model) +
                  " " +
                  p.task +
                  " 用时 " +
                  signed(x, "%") +
                  " Token " +
                  signed(y, "%")
                }
                onMouseEnter={() => hover(p)}
                onMouseLeave={() => hover(null)}
                onFocus={() => hover(p)}
                onBlur={() => hover(null)}
                onClick={() => show(p)}
              />
            ))}
          </div>
          <div className="plot-note">
            {current ? (
              <b>
                {current.p.task.toUpperCase()} · {modelName(current.p.model)}　用时{" "}
                {signed(current.x, "%")}　Token {signed(current.y, "%")}
              </b>
            ) : (
              <>
                <span className="key win">双侧通过且更快更省</span>
                <span className="key enabled">其余双侧通过</span>
                <span className="key partial">有未通过</span>
              </>
            )}
          </div>
        </>
      )}
    </section>
  );
}

export function Run({ c, params }: { c: Cohort; params: URLSearchParams }) {
  const groupKey = (p: Pair) => JSON.stringify([p.model, p.effort, p.harness]);
  const groups = Array.from(new Map(c.pairs.map((p) => [groupKey(p), p])).entries());
  const selected =
    groups.find(
      ([, p]) =>
        p.model === params.get("model") &&
        p.effort === params.get("effort") &&
        p.harness === params.get("harness"),
    )?.[0] ?? "";
  const [group, setGroup] = useState(selected),
    [client, setClient] = useState(params.get("client") ?? ""),
    [language, setLanguage] = useState("");
  const [sort, setSort] = useState("");
  const pairs = c.pairs.filter(
    (p) =>
      (!group || groupKey(p) === group) &&
      (!client || client === p.client) &&
      (!language || p.task[0] === language),
  );
  const s = summarize(pairs);
  const label = (v: Values | null, fn: (n: number) => string) => (v ? v.map(fn).join(" → ") : "—");
  const valuesForSort = (p: Pair) =>
    sort === "seconds"
      ? percent(values(p, "seconds"))
      : sort === "tokens"
        ? percent(values(p, "tokens"))
        : score(p, "off") == null
          ? null
          : score(p, "off")! - score(p, "on")!;
  if (sort) pairs.sort((a, b) => (valuesForSort(b) ?? -Infinity) - (valuesForSort(a) ?? -Infinity));
  const index = params.get("pair"),
    active = index === null ? undefined : c.pairs[Number(index)];
  function modal(p?: Pair) {
    const query = new URLSearchParams();
    const run = params.get("run");
    if (run) query.set("run", run);
    if (group) {
      const [model, effort, harness] = JSON.parse(group);
      query.set("model", model);
      query.set("effort", effort);
      query.set("harness", harness);
    }
    if (client) query.set("client", client);
    if (p) query.set("pair", String(c.pairs.indexOf(p)));
    location.hash = runLink(c) + (query.size ? "?" + query : "");
  }
  return (
    <>
      <div className="between wrap">
        <a className="link" href="#/runs">
          <ArrowLeft size={14} />
          全部批次
        </a>
        <div className="row">
          <button className="btn" onClick={() => exportReport(c)}>
            <Download />
            整批 JSON
          </button>
          <Export groups={pairs.length ? [{ c, pairs }] : []} />
        </div>
      </div>
      <div className="page-title">
        <div>
          <h1>{c.title}</h1>
          <p>{c.note}</p>
        </div>
      </div>
      <div className="row wrap muted">
        <Pill>{modeName[c.mode]}模式</Pill>
        <ModeHelp active={c.mode} />
        {c.date}
        <span title={c.build}>构建 {c.build.slice(0, 12)}</span>
        <span>时限 {c.limit} s</span>
        <span>{s.attempts} 次运行</span>
        <a
          href={
            "#/models/" +
            c.id +
            (params.has("run") ? "?run=" + encodeURIComponent(params.get("run")!) : "")
          }
          className="link"
        >
          比较模型与费用 <ArrowUpRight size={14} />
        </a>
      </div>
      <div className="filters">
        <Select
          label="模型和 Harness"
          value={group}
          change={setGroup}
          options={[
            ["", "全部模型与 Harness"],
            ...groups.map(([k, p]): [string, string] => [
              k,
              modelName(p.model) + " · " + p.effort + " · " + harnessName(p.harness),
            ]),
          ]}
        />
        <Select
          label="入口"
          value={client}
          change={setClient}
          options={[
            ["", "全部入口"],
            ...uniq(c.pairs.map((p) => p.client)).map((s): [string, string] => [s, clientName(s)]),
          ]}
        />
        <Select
          label="语言"
          value={language}
          change={setLanguage}
          options={[
            ["", "全部语言"],
            ["r", "Rust"],
            ["w", "Web"],
          ]}
        />
        {(group || language || client) && (
          <button
            className="link"
            onClick={() => {
              setGroup("");
              setClient("");
              setLanguage("");
            }}
          >
            重置
          </button>
        )}
      </div>
      {uniq(
        pairs.flatMap((p) => sides.flatMap((side) => (p[side]?.issue ? [issues[p[side].issue]] : []))),
      ).map((msg) => (
        <div className="notice" key={msg}>
          {msg} 受影响的配置已暂停，不计入对照。
        </div>
      ))}
      <div className="stats detail-stats">
        <Stat
          label={
            <>
              <Gauge />
              开关综合分
            </>
          }
          foot={
            <>
              分差 <Change v={s.score} points /> · {s.metered} 对计分
            </>
          }
        >
          {label(s.score, (n) => fmt(n, 2))}
        </Stat>
        <Stat
          label={
            <>
              <CheckCircle2 />
              完整通过
            </>
          }
          foot={
            <>
              共 {s.paired} 对 · 能力分 {label(s.capability, (n) => fmt(n, 1))}
            </>
          }
        >
          {label(s.passed, (n) => fmt(n))}
        </Stat>
        <Stat
          label={
            <>
              <Clock3 />
              总用时
            </>
          }
          foot={
            <>
              <Change v={s.seconds} /> · {s.paired} 对
            </>
          }
        >
          {label(s.seconds, (n) => fmt(n, 1))}
          <small> s</small>
        </Stat>
        <Stat
          label={
            <>
              <Coins />总 Token
            </>
          }
          foot={
            <>
              <Change v={s.tokens} /> · 扣除缓存 <Change v={s.net} />
            </>
          }
        >
          {label(s.tokens, compact)}
        </Stat>
      </div>
      <div className="analysis-grid">
        <Scatter pairs={pairs} show={modal} />
        <section className="card distribution">
          <div className="card-head">
            <h2>逐题得分</h2>
            <small>以 CodeMode 为准</small>
          </div>
          <div className="outcomes">
            {[s.wins, s.ties, s.losses].map((n, i) => (
              <div key={i}>
                <b>{n}</b>
                {["胜", "平", "负"][i]}
              </div>
            ))}
          </div>
          <div className="stacked">
            {[s.wins, s.ties, s.losses].map((n, i) => (
              <span key={i} style={{ flex: n }} />
            ))}
          </div>
          <dl>
            <dt>两侧通过且更快更省</dt>
            <dd>
              {s.both} / {s.metered}
            </dd>
            <dt>缺用量的配对</dt>
            <dd>{s.paired - s.metered}</dd>
            <dt>未配对或不可比较</dt>
            <dd>{pairs.length - s.paired}</dd>
            <dt>双侧符号检验 p</dt>
            <dd>
              {groups.length > 1 && !group
                ? "请先选择单组"
                : s.sign != null && s.sign < 0.0001
                  ? "< 0.0001"
                  : fmt(s.sign, 4)}
            </dd>
          </dl>
          <a href="#/methods" className="link">
            计分与样本限制 <ArrowUpRight size={14} />
          </a>
        </section>
      </div>
      <section className="card">
        <div className="card-head">
          <h2>逐题记录 · {pairs.length}</h2>
          <Select
            label="逐题排序"
            value={sort}
            change={setSort}
            options={[
              ["", "原始顺序"],
              ["score", "分差从低到高"],
              ["seconds", "最慢优先"],
              ["tokens", "用量增幅优先"],
            ]}
          />
        </div>
        {pairs.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>任务</th>
                  <th>模型 / 入口</th>
                  <th>直连</th>
                  <th>CodeMode</th>
                  <th>用时变化</th>
                  <th>Token 变化</th>
                  <th>综合分差</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {pairs.map((p) => (
                  <tr className="action" key={pairKey(p)} onClick={() => modal(p)}>
                    <td>
                      <button
                        className="text"
                        onClick={(e) => {
                          e.stopPropagation();
                          modal(p);
                        }}
                      >
                        <b>
                          {p.task.toUpperCase()}　{byId.get(p.task)!.title}
                        </b>
                      </button>
                      <small>
                        {reason(p) ??
                          (score(p, "on") == null
                            ? "用量不全"
                            : "综合分 " + label([score(p, "off")!, score(p, "on")!], (n) => fmt(n, 2)))}
                      </small>
                    </td>
                    <td>
                      <Model id={p.model} />
                      <small className="indent">
                        {harnessName(p.harness)} · {clientName(p.client)} · {p.effort}
                      </small>
                    </td>
                    {sides.map((side) => (
                      <td key={side}>
                        <SideStatus a={p[side]} />
                        {p[side] && (
                          <b className="cell-grade"> {fmt(capability(p.task, p[side])?.total)}</b>
                        )}
                        {p[side] && (
                          <small>
                            {fmt(p[side].seconds, 1)} s · {compact(p[side].tokens)}
                            {p[side].cost && " · " + usd(p[side].cost.usd)}
                          </small>
                        )}
                      </td>
                    ))}
                    <td>
                      <Change v={values(p, "seconds")} />
                    </td>
                    <td>
                      <Change v={values(p, "tokens")} />
                    </td>
                    <td>
                      <Change
                        points
                        v={score(p, "on") == null ? null : [score(p, "off")!, score(p, "on")!]}
                      />
                    </td>
                    <td>
                      <ChevronRight />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>当前筛选没有样本</Empty>
        )}
        <div className="foot">
          状态旁为能力分，满分 100。数值顺序为直连 → CodeMode。费用按来源标注在详情中。
        </div>
      </section>
      {active && <PairSheet close={() => modal()} p={active} c={c} />}
    </>
  );
}
