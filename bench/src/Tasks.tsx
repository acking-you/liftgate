import { useState } from "react";
import { ArrowUpRight, ChevronRight, Play, Search, X } from "lucide-react";
import {
  base,
  byId,
  categories,
  clientName,
  harnessName,
  rubric,
  suites,
  tasks,
  type Cohort,
  type Task,
} from "./data";
import { capability, fmt } from "./stats";
import { CopyButton, Empty, Mask, Model, Pill, Select, Sheet, pairKey, repeatLink, runLink } from "./ui";

export function Instruction({ task, text }: { task: Task; text?: string }) {
  const prompt = text ?? task.instruction;
  return (
    <section className="instruction">
      <div className="between">
        <h3>任务需求</h3>
        <CopyButton text={prompt} label="复制题面" />
      </div>
      <p>{prompt}</p>
      <div className="row wrap">
        <Pill>{task.scope === "web" ? "Web" : "Rust"}</Pill>
        <Pill>{task.category}</Pill>
        <code>{task.scope === "web" ? "web/src/" : "crates/" + task.scope + "/src/"}</code>
      </div>
    </section>
  );
}
function TaskSheet({ task, data, close }: { task: Task; data: Cohort[]; close: () => void }) {
  const records = data.flatMap((c) =>
    c.pairs.flatMap((p, i) => (p.task === task.id ? [{ p, c, i }] : [])),
  );
  return (
    <Sheet title={task.id.toUpperCase() + "　" + task.title} close={close}>
      <div className="between">
        <span className="muted">
          {suites[task.suite]} · {base.slice(0, 8)}
        </span>
        <a href={repeatLink(task.id)} className="btn primary">
          <Play />
          复跑此题
        </a>
      </div>
      <Instruction task={task} />
      <section>
        <div className="between">
          <h3>独立计分 · 满分 100 分</h3>
          <a className="link" href="#/methods">
            计分规则
          </a>
        </div>
        <p>{rubric.rule}</p>
        <div className="well between wrap">
          <div className="row">
            起始版本 <Mask checks={task.initial} />
            {!task.build && <small>构建失败</small>}
          </div>
          <div className="row">
            参考实现 <Mask checks="111111" />
          </div>
        </div>
        <ol className="rubric-items">
          {task.labels.map((n, i) => (
            <li key={i}>
              <span>
                {n} {task.initial[i] === "1" && <small>起始已通过</small>}
              </span>
              <b>{rubric.points[i]} 分</b>
            </li>
          ))}
        </ol>
      </section>
      <section>
        <div className="between">
          <h3>历史记录 · {records.length}</h3>
          <small>能力分 · 直连 → CodeMode</small>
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
          <Empty>这道题已经验证起点和参考实现，尚无模型运行记录。</Empty>
        )}
      </section>
    </Sheet>
  );
}

export function Tasks({ data, active }: { data: Cohort[]; active?: string }) {
  const [q, setQ] = useState(""),
    [category, setCategory] = useState(""),
    [language, setLanguage] = useState(""),
    [suite, setSuite] = useState(""),
    [state, setState] = useState("");
  const [selection, select] = useState<string[]>([]);
  const counts = new Map<string, number>();
  for (const c of data)
    for (const p of c.pairs)
      counts.set(p.task, (counts.get(p.task) ?? 0) + Number(!!p.off) + Number(!!p.on));
  const words = q.trim().toLowerCase().split(/\s+/);
  const filtered = tasks
    .filter(
      (t) =>
        (!language || t.id.startsWith(language)) &&
        (!suite || t.suite === suite) &&
        (!state || counts.has(t.id) === (state === "yes")) &&
        words.every((w) =>
          [t.id, t.title, t.scope, t.category, t.instruction, ...t.labels]
            .join(" ")
            .toLowerCase()
            .includes(w),
        ),
    )
    .sort((a, b) => Object.keys(suites).indexOf(a.suite) - Object.keys(suites).indexOf(b.suite));
  const shown = filtered.filter((t) => !category || t.category === category);
  const task = byId.get(active ?? "");
  return (
    <>
      <div className="page-title">
        <div>
          <h1>题目库</h1>
          <p>{categories.length} 个分类，每题 6 个计分点。勾选多道题可创建一组评测。</p>
        </div>
        {selection.length === 0 && category && shown.length > 0 && (
          <a className="btn" href={repeatLink(shown.map((t) => t.id).join(","))}>
            <Play />
            评测筛选出的 {shown.length} 题
          </a>
        )}
        {selection.length > 0 && (
          <div className="row">
            <button className="icon" aria-label="清空选择" onClick={() => select([])}>
              <X />
            </button>
            <a className="btn primary" href={repeatLink(selection.join(","))}>
              <Play />
              复跑已选 {selection.length} 题
            </a>
          </div>
        )}
      </div>
      <div className="filters">
        <label className="search">
          <Search />
          <input
            type="search"
            placeholder="搜索题号、需求、模块或计分点"
            aria-label="搜索题目"
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </label>
        <Select
          label="题组"
          value={suite}
          change={setSuite}
          options={[["", "全部题组"], ...Object.entries(suites)]}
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
        <Select
          label="运行状态"
          value={state}
          change={setState}
          options={[
            ["", "全部状态"],
            ["yes", "有运行记录"],
            ["no", "尚未实测"],
          ]}
        />
        {(suite || language || state || category || q) && (
          <button
            className="link"
            onClick={() => {
              setQ("");
              setCategory("");
              setLanguage("");
              setState("");
              setSuite("");
            }}
          >
            重置
          </button>
        )}
      </div>
      <div className="category-list" role="group" aria-label="题目分类">
        {["", ...categories].map((c) => (
          <button key={c} aria-pressed={c === category} onClick={() => setCategory(c)}>
            {c || "全部分类"}{" "}
            <span>{c ? filtered.filter((t) => t.category === c).length : filtered.length}</span>
          </button>
        ))}
      </div>
      <div className="card">
        <div className="card-head">
          <h2>
            题目 · {shown.length} / {tasks.length}
          </h2>
          <small>Liftgate　{base.slice(0, 8)}</small>
        </div>
        {shown.length > 0 ? (
          <div className="scroll">
            <table className="library">
              <thead>
                <tr>
                  <th>
                    <input
                      aria-label="选择筛选结果"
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
                  <th>题号</th>
                  <th>任务需求</th>
                  <th>分类</th>
                  <th>语言</th>
                  <th>题组</th>
                  <th>运行次数</th>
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
                        aria-label={"选择 " + t.id}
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
                        {t.category}
                      </button>
                    </td>
                    <td>
                      <span className={"lang " + t.id[0]}>{t.scope === "web" ? "Web" : "Rust"}</span>
                    </td>
                    <td>{suites[t.suite]}</td>
                    <td>{counts.get(t.id) ?? <span className="muted">待测</span>}</td>
                    <td>
                      <ChevronRight />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>没有匹配的题目</Empty>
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
