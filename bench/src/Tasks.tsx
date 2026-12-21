import { quantity, tr } from "./i18n";
import { useState } from "react";
import { ArrowUpRight, ChevronRight, Play, Search, X } from "lucide-react";
import {
  base,
  byId,
  categories,
  dimensions,
  tiers,
  tierName,
  categoryName,
  displayPrompt,
  promptOf,
  type Pair,
  clientName,
  harnessName,
  rubric,
  suites,
  tasks,
  type Cohort,
  type Task,
} from "./data";
import { capability, fmt } from "./stats";
import {
  TierBadge,
  TierSelect,
  CopyButton,
  Empty,
  Mask,
  Model,
  Pill,
  Select,
  Sheet,
  pairKey,
  repeatLink,
  runLink,
} from "./ui";

export function Instruction({ task, pair }: { task: Task; pair?: Pair }) {
  const [showOriginal, show] = useState(false);
  const display = pair ? displayPrompt(pair) : task.instruction;
  const original = pair ? promptOf(pair) : display;
  const prompt = showOriginal ? original : display;
  return (
    <section className="instruction">
      <div className="between">
        <h3>{tr("任务需求")}</h3>
        <CopyButton text={prompt} label={tr("复制题面", "Copy prompt")} />
      </div>
      {original !== display && (
        <button className="link" onClick={() => show(!showOriginal)}>
          {showOriginal
            ? tr("正在显示原文 · 查看译文", "Original prompt · Show translation")
            : tr("正在显示译文 · 查看实际题面", "Translation · Show original prompt")}
        </button>
      )}
      <p>{prompt}</p>
      <div className="row wrap">
        <Pill>{task.scope === "web" ? "Web" : "Rust"}</Pill>
        <Pill>{categoryName(task.category)}</Pill>
        <TierBadge task={task} />
        <code>{task.scope === "web" ? "web/src/" : "crates/" + task.scope + "/src/"}</code>
      </div>
    </section>
  );
}
function TaskSheet({ task, data, close }: { task: Task; data: Cohort[]; close: () => void }) {
  const records = data.flatMap((c) =>
    c.pairs.flatMap((p, i) => (p.task === task.id ? [{ p, c, i }] : [])),
  );
  const grades = records
    .flatMap(({ p }) => [capability(p.task, p.off), capability(p.task, p.on)])
    .filter((g) => g !== null);
  return (
    <Sheet title={task.id.toUpperCase() + "　" + task.title} close={close}>
      <div className="between">
        <span className="muted">
          {suites[task.suite]} · {base.slice(0, 8)}
        </span>
        <a href={repeatLink(task.id)} className="btn primary">
          <Play />
          {tr("复跑此题")}
        </a>
      </div>
      <Instruction task={task} />
      <section className="well">
        <div className="between wrap">
          <h3>
            {tr("题目难度", "Task difficulty")} · {tierName(task.tier)} {task.score}/100
          </h3>
          <small>
            {grades.length
              ? tr("已载入的有效运行中满分", "Full passes in loaded trials") +
                " " +
                grades.filter((g) => g.total === 100).length +
                " / " +
                grades.length
              : tr("暂无有效运行", "No eligible trials")}
          </small>
        </div>
        <div className="difficulty">
          {dimensions.map((d, i) => (
            <div key={d.id} title={tr(d.guideZh, d.guideEn)}>
              {tr(d.zh, d.en)} <b>{task.difficulty[i]}/5</b>
            </div>
          ))}
        </div>
        <details>
          <summary className="link">{tr("如何分级", "How tiers work")}</summary>
          <p>
            {tr(
              "按题目要求预估，每项 0–5 级，总和乘 5。每 10 分一个段位。难度固定，不参与模型计分。",
              "Each requirement is rated from 0 to 5 on four dimensions. Multiply the sum by five. Each tier spans ten points. The rating is fixed and does not affect model scores.",
            )}
          </p>
          {dimensions.map((d) => (
            <p key={d.id}>
              <b>{tr(d.zh, d.en)}</b>　{tr(d.guideZh, d.guideEn)}
            </p>
          ))}
          <div className="row wrap">
            {tiers.map((t) => (
              <Pill key={t.id}>
                {tierName(t)} {t.max - 9}–{t.max}
              </Pill>
            ))}
          </div>
        </details>
      </section>
      <section>
        <div className="between">
          <h3>{tr("独立计分 · 满分 100 分", "Partial credit · 100 points")}</h3>
          <a className="link" href="#/methods">
            {tr("计分规则", "Scoring")}
          </a>
        </div>
        <p>{rubric.rule}</p>
        <div className="well between wrap">
          <div className="row">
            {tr("起始版本", "Baseline")} <Mask checks={task.initial} />
            {!task.build && <small>{tr("构建失败")}</small>}
          </div>
          <div className="row">
            {tr("参考实现", "Reference")} <Mask checks="111111" />
          </div>
        </div>
        <ol className="rubric-items">
          {task.labels.map((n, i) => (
            <li key={i}>
              <span>
                {n} {task.initial[i] === "1" && <small>{tr("起始已通过", "Passed at baseline")}</small>}
              </span>
              <b>
                {rubric.points[i]} {tr("分")}
              </b>
            </li>
          ))}
        </ol>
      </section>
      <section>
        <div className="between">
          <h3>
            {tr("历史记录 ·", "History ·")} {records.length}
          </h3>
          <small>{tr("能力分 · 直连 → CodeMode", "Capability · Direct → CodeMode")}</small>
        </div>
        {records.length ? (
          records.map(({ p, c, i }) => {
            return (
              <a className="record between" key={c.id + pairKey(p)} href={runLink(c) + "?pair=" + i}>
                <div>
                  <Model id={p.model} />
                  <small className="indent">
                    {c.title} · {harnessName(p.harness)} {clientName(p.client)} · {p.effort}
                  </small>
                </div>
                <span className="row">
                  {fmt(capability(p.task, p.off)?.total)} → {fmt(capability(p.task, p.on)?.total)}
                  <ArrowUpRight size={14} />
                </span>
              </a>
            );
          })
        ) : (
          <Empty>
            {tr(
              "这道题已经验证起点和参考实现，尚无模型运行记录。",
              "The baseline and reference have been verified. No model has run this task yet.",
            )}
          </Empty>
        )}
      </section>
    </Sheet>
  );
}

export function Tasks({ data, active }: { data: Cohort[]; active?: string }) {
  const [q, setQ] = useState(""),
    [category, setCategory] = useState(""),
    [tier, setTier] = useState(""),
    [order, setOrder] = useState(""),
    [language, setLanguage] = useState(""),
    [suite, setSuite] = useState(""),
    [state, setState] = useState("");
  const [selection, select] = useState<string[]>([]);
  const counts = new Map<string, number>();
  for (const c of data)
    for (const p of c.pairs)
      counts.set(p.task, (counts.get(p.task) ?? 0) + Number(!!p.off) + Number(!!p.on));
  const words = q.trim().toLowerCase().split(/\s+/);
  const suiteOrder = Object.keys(suites);
  const filtered = tasks
    .filter(
      (t) =>
        (!language || t.id.startsWith(language)) &&
        (!tier || t.tier.id === tier) &&
        (!suite || t.suite === suite) &&
        (!state || counts.has(t.id) === (state === "yes")) &&
        words.every((w) => t.search.includes(w)),
    )
    .sort((a, b) =>
      order
        ? (a.score - b.score) * (order === "asc" ? 1 : -1)
        : suiteOrder.indexOf(a.suite) - suiteOrder.indexOf(b.suite),
    );
  const shown = filtered.filter((t) => !category || t.category === category);
  const task = byId.get(active ?? "");
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("题目库")}</h1>
          <p>
            {categories.length}{" "}
            {tr(
              "个分类，每题 6 个计分点。勾选多道题可创建一组评测。",
              "categories, six checks per task. Select several tasks to run together.",
            )}
          </p>
        </div>
        {selection.length === 0 && category && shown.length > 0 && (
          <a className="btn" href={repeatLink(shown.map((t) => t.id).join(","))}>
            <Play />
            {tr("评测筛选出的", "Evaluate all")} {quantity(shown.length, "题")}
          </a>
        )}
        {selection.length > 0 && (
          <div className="row">
            <button className="icon" aria-label={tr("清空选择", "Clear")} onClick={() => select([])}>
              <X />
            </button>
            <a className="btn primary" href={repeatLink(selection.join(","))}>
              <Play />
              {tr("复跑已选", "Run")} {quantity(selection.length, "题")}
            </a>
          </div>
        )}
      </div>
      <div className="filters">
        <label className="search">
          <Search />
          <input
            type="search"
            placeholder={tr("搜索题号、需求、模块或计分点", "Search tasks, prompts, modules or checks")}
            aria-label={tr("搜索题目", "Search tasks")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </label>
        <TierSelect value={tier} change={setTier} />
        <Select
          label={tr("题组")}
          value={suite}
          change={setSuite}
          options={[["", tr("全部题组", "All suites")], ...Object.entries(suites)]}
        />
        <Select
          label={tr("语言")}
          value={language}
          change={setLanguage}
          options={[
            ["", tr("全部语言")],
            ["r", "Rust"],
            ["w", "Web"],
          ]}
        />
        <Select
          label={tr("运行状态", "Run status")}
          value={state}
          change={setState}
          options={[
            ["", tr("全部状态", "All statuses")],
            ["yes", tr("有运行记录", "With trials")],
            ["no", tr("尚未实测", "Untested")],
          ]}
        />
        {(suite || tier || order || language || state || category || q) && (
          <button
            className="link"
            onClick={() => {
              setQ("");
              setCategory("");
              setLanguage("");
              setState("");
              setSuite("");
              setTier("");
              setOrder("");
            }}
          >
            {tr("重置")}
          </button>
        )}
      </div>
      <div className="category-list" role="group" aria-label={tr("题目分类", "Task categories")}>
        {["", ...categories].map((c) => (
          <button key={c} aria-pressed={c === category} onClick={() => setCategory(c)}>
            {c ? categoryName(c) : tr("全部分类")}{" "}
            <span>{c ? filtered.filter((t) => t.category === c).length : filtered.length}</span>
          </button>
        ))}
      </div>
      <div className="card">
        <div className="card-head">
          <h2>
            {tr("题目 ·", "Tasks ·")} {shown.length} / {tasks.length}
          </h2>
          <Select
            value={order}
            label={tr("难度排序", "Difficulty order")}
            change={setOrder}
            options={[
              ["", tr("题组顺序", "Suite order")],
              ["asc", tr("从易到难", "Easiest first")],
              ["desc", tr("从难到易", "Hardest first")],
            ]}
          />
        </div>
        {shown.length > 0 ? (
          <div className="scroll">
            <table className="library">
              <thead>
                <tr data-label={tr("选择筛选结果", "Select all matches")}>
                  <th>
                    <input
                      aria-label={tr("选择筛选结果", "Select all matches")}
                      type="checkbox"
                      checked={shown.every((t) => selection.includes(t.id))}
                      onChange={(e) =>
                        select(
                          e.target.checked
                            ? [...new Set([...selection, ...shown.map((t) => t.id)])]
                            : selection.filter((id) => !shown.some((t) => t.id === id)),
                        )
                      }
                    />
                  </th>
                  <th>{tr("题号")}</th>
                  <th>{tr("任务需求")}</th>
                  <th>{tr("分类")}</th>
                  <th>{tr("语言")}</th>
                  <th>{tr("难度 / 题组", "Tier / suite")}</th>
                  <th>{tr("运行次数")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {shown.map((t) => (
                  <tr
                    key={t.id}
                    className="action"
                    onClick={() => {
                      location.hash = "#/tasks/" + t.id;
                    }}
                  >
                    <td onClick={(e) => e.stopPropagation()}>
                      <input
                        aria-label={tr("选择 ", "Select ") + t.id}
                        type="checkbox"
                        checked={selection.includes(t.id)}
                        onChange={(e) =>
                          select(
                            e.target.checked
                              ? [...selection, t.id]
                              : selection.filter((id) => id !== t.id),
                          )
                        }
                      />
                    </td>
                    <td>
                      <code>{t.id.toUpperCase()}</code>
                    </td>
                    <td className="task-preview">
                      <a href={"#/tasks/" + t.id}>
                        <b>{t.title}</b>
                      </a>
                      <small>{t.instruction}</small>
                    </td>
                    <td>
                      <button
                        className="category-link"
                        onClick={(e) => {
                          e.stopPropagation();
                          setCategory(t.category);
                        }}
                      >
                        {categoryName(t.category)}
                      </button>
                    </td>
                    <td>
                      <span className={"lang " + t.id[0]}>{t.scope === "web" ? "Web" : "Rust"}</span>
                    </td>
                    <td>
                      <TierBadge task={t} />
                      <small>{suites[t.suite]}</small>
                    </td>
                    <td data-label={tr("次运行", counts.get(t.id) === 1 ? "trial" : "trials")}>
                      {counts.get(t.id) ?? <span className="muted">{tr("待测", "Untested")}</span>}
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
          <Empty>{tr("没有匹配的题目", "No matching tasks")}</Empty>
        )}
      </div>
      {task && (
        <TaskSheet
          task={task}
          data={data}
          close={() => {
            location.hash = "#/tasks";
          }}
        />
      )}
    </>
  );
}
