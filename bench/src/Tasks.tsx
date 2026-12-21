import { useState } from "react";
import { ArrowUpRight, ChevronRight, Play, Search, X } from "lucide-react";
import { base, byId, clientName, harnessName, suites, tasks, type Cohort, type Task } from "./data";
import { score } from "./stats";
import {
  Change,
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
        <h3>独立验收</h3>
        <p>关键行为排在首项。正常交付且构建成功后，首项通过得 45 分，其余五项各 3 分。</p>
        <div className="well between wrap">
          <div className="row">
            起始版本 <Mask checks={task.initial} />
            {!task.build && <small>构建失败</small>}
          </div>
          <div className="row">
            参考实现 <Mask checks="111111" />
          </div>
        </div>
        <ol className="checks">
          {task.labels.map((n) => (
            <li key={n}>{n}</li>
          ))}
        </ol>
      </section>
      <section>
        <h3>历史记录 · {records.length}</h3>
        {records.length ? (
          records.map(({ p, c, i }) => {
            const off = score(p, "off"),
              on = score(p, "on");
            return (
              <a className="record between" key={c.id + pairKey(p)} href={runLink(c) + "?pair=" + i}>
                <div>
                  <Model id={p.model} />
                  <small className="indent">
                    {c.title} · {harnessName(p.harness)} {clientName(p.client)} · {p.effort}
                  </small>
                </div>
                <span className="row">
                  <Change v={off == null || on == null ? null : [off, on]} points />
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
    [language, setLanguage] = useState(""),
    [suite, setSuite] = useState(""),
    [state, setState] = useState("");
  const [selection, select] = useState<string[]>([]);
  const counts = new Map<string, number>();
  for (const c of data)
    for (const p of c.pairs)
      counts.set(p.task, (counts.get(p.task) ?? 0) + Number(!!p.off) + Number(!!p.on));
  const shown = tasks
    .filter(
      (t) =>
        (!language || t.id.startsWith(language)) &&
        (!suite || t.suite === suite) &&
        (!state || counts.has(t.id) === (state === "yes")) &&
        [t.id, t.title, t.scope, t.instruction].join(" ").toLowerCase().includes(q.trim().toLowerCase()),
    )
    .sort((a, b) => Object.keys(suites).indexOf(a.suite) - Object.keys(suites).indexOf(b.suite));
  const task = byId.get(active ?? "");
  return (
    <>
      <div className="page-title">
        <div>
          <h1>题目库</h1>
          <p>在固定的 Liftgate 源码上，从短需求开始。选择多道题可生成一组复跑命令。</p>
        </div>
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
            placeholder="搜索题号、需求或模块"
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
        {(suite || language || state || q) && (
          <button
            className="link"
            onClick={() => {
              setQ("");
              setLanguage("");
              setState("");
              setSuite("");
            }}
          >
            重置
          </button>
        )}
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
