import { useEffect, useState } from "react";
import { ArrowUpRight, ChevronLeft, ChevronRight, Search as Lens } from "lucide-react";
import { clientName, harnessName, modelName } from "./data";
import { request } from "./service";
import { Empty, Segments, Sheet } from "./ui";
import { LiveTrace, type TaskTrace } from "./Traces";

type Hit = {
  task: string;
  title: string;
  run_id: string | null;
  cohort: string | null;
  pair: number | null;
  batch: string | null;
  model: string | null;
  harness: string | null;
  client: string | null;
  ordinal: number | null;
  side: "on" | "off" | null;
};
const scopes = { tasks: "题库", history: "历史配对", runs: "已保存运行" };
const size = 10;

function Find({ traces, close }: { traces: boolean; close: () => void }) {
  const [scope, select] = useState("tasks");
  const [q, setQ] = useState("");
  const [run, setRun] = useState("");
  const stored = scope === "runs" || scope === "traces";
  const [model, setModel] = useState(""),
    [harness, setHarness] = useState(""),
    [task, setTask] = useState("");
  const [offset, page] = useState(0);
  const [hits, show] = useState<Hit[]>([]);
  const [busy, wait] = useState(false),
    [error, fail] = useState("");
  const [detail, open] = useState<Hit>();
  const [trace, setTrace] = useState<TaskTrace>();
  const params = new URLSearchParams({ scope, limit: String(size + 1), offset: String(offset) });
  if (q.trim()) params.set("q", q.trim());
  if (stored && run.trim()) params.set("run_id", run.trim());
  if (task.trim()) params.set("task", task.trim().toLowerCase());
  if (scope !== "tasks") {
    if (model.trim()) params.set("model", model.trim());
    if (harness.trim()) params.set("harness", harness.trim());
  }
  const path = detail
    ? "/runs/" + detail.run_id + "/traces/" + detail.ordinal
    : params.size > 3
      ? "/search?" + params
      : "";
  useEffect(() => {
    fail("");
    setTrace(undefined);
    if (!path) {
      show([]);
      wait(false);
      return;
    }
    const ac = new AbortController();
    wait(true);
    const timer = window.setTimeout(
      async () => {
        try {
          if (detail) setTrace(await request<TaskTrace>(path, undefined, ac.signal));
          else show(await request<Hit[]>(path, undefined, ac.signal));
        } catch (e) {
          if (!ac.signal.aborted) fail(e instanceof Error ? e.message : "搜索失败");
        } finally {
          if (!ac.signal.aborted) wait(false);
        }
      },
      detail ? 0 : 175,
    );
    return () => {
      ac.abort();
      clearTimeout(timer);
    };
  }, [path, detail]);
  return (
    <Sheet title={detail ? "调用记录" : "搜索评测"} close={close}>
      {detail ? (
        <>
          <button className="link" onClick={() => open(undefined)}>
            <ChevronLeft size={14} />
            返回搜索结果
          </button>
          <h3>
            {detail.task.toUpperCase()} · {detail.title} · {detail.side === "on" ? "CodeMode" : "直连"}
          </h3>
          <small>
            {detail.run_id} · #{detail.ordinal}
          </small>
          {trace && <LiveTrace trace={trace} />}
        </>
      ) : (
        <>
          <Segments
            label="搜索范围"
            labels={traces ? { ...scopes, traces: "Trace" } : scopes}
            value={scope}
            change={(s) => {
              select(s);
              page(0);
            }}
          />
          <div className="search lookup">
            <Lens />
            <input
              type="search"
              aria-label="全文检索"
              placeholder={
                scope === "traces" ? "工具名、请求 ID、路由步骤" : "输入关键词，空格分隔多个条件"
              }
              autoFocus
              maxLength={256}
              value={q}
              onChange={(e) => {
                setQ(e.target.value);
                page(0);
              }}
            />
          </div>
          <div className="row wrap lookup-fields">
            <input
              value={task}
              placeholder="题号"
              aria-label="精确题号"
              onChange={(e) => {
                setTask(e.target.value);
                page(0);
              }}
            />
            {scope !== "tasks" && (
              <>
                <input
                  value={model}
                  placeholder="完整模型 ID"
                  aria-label="精确模型"
                  onChange={(e) => {
                    setModel(e.target.value);
                    page(0);
                  }}
                />
                <input
                  value={harness}
                  placeholder="Harness ID"
                  aria-label="精确 Harness"
                  onChange={(e) => {
                    setHarness(e.target.value);
                    page(0);
                  }}
                />
              </>
            )}
          </div>
          {stored && (
            <input
              aria-label="精确运行 ID"
              value={run}
              placeholder="限定运行 ID（完整 UUID，可选）"
              onChange={(e) => {
                setRun(e.target.value);
                page(0);
              }}
            />
          )}
          {!path && (
            <p className="muted">
              {scope === "tasks"
                ? "可检索题目、需求、模块和六项验收。试试“图片探针”。"
                : scope === "traces"
                  ? "只检索已保存的脱敏调用元数据，打开结果后读取对应记录。"
                  : "每条结果对应同一配对。可组合题面、模型、入口、状态和批次说明，例如“图片 high”。"}
            </p>
          )}
          {path &&
            !busy &&
            !error &&
            (hits.length ? (
              <>
                <div>
                  {hits.slice(0, size).map((hit, i) => {
                    const body = (
                      <>
                        <div>
                          <h3>
                            {hit.task.toUpperCase()} · {hit.title}
                          </h3>
                          {hit.model && (
                            <p>
                              {modelName(hit.model)} · {harnessName(hit.harness!)} ·{" "}
                              {clientName(hit.client!)}
                              {hit.side && (hit.side === "on" ? " · CodeMode" : " · 直连")}
                            </p>
                          )}
                          <small>
                            {hit.batch}
                            {hit.ordinal && " #" + hit.ordinal}{" "}
                            {hit.run_id && " · " + hit.run_id.slice(0, 8)}
                          </small>
                        </div>
                        <ArrowUpRight size={15} />
                      </>
                    );
                    return hit.ordinal ? (
                      <button key={i} className="record between lookup-hit" onClick={() => open(hit)}>
                        {body}
                      </button>
                    ) : (
                      <a
                        key={i}
                        className="record between lookup-hit"
                        onClick={close}
                        href={
                          hit.cohort
                            ? "#/runs/" +
                              hit.cohort +
                              "?pair=" +
                              hit.pair +
                              (hit.run_id ? "&run=" + hit.run_id : "")
                            : "#/tasks/" + hit.task
                        }
                      >
                        {body}
                      </a>
                    );
                  })}
                </div>
                <div className="between">
                  <button className="btn" disabled={!offset} onClick={() => page(offset - size)}>
                    <ChevronLeft /> 上一页
                  </button>
                  <span>
                    {offset + 1} – {offset + Math.min(hits.length, size)}
                  </span>
                  <button
                    className="btn"
                    disabled={hits.length <= size}
                    onClick={() => page(offset + size)}
                  >
                    下一页 <ChevronRight />
                  </button>
                </div>
              </>
            ) : (
              <Empty>没有找到匹配记录，请调整关键词或搜索范围。</Empty>
            ))}
        </>
      )}
      {busy && <small role="status">正在读取…</small>}
      {error && (
        <div className="notice" role="alert">
          {error}
        </div>
      )}
    </Sheet>
  );
}
export function Search({ traces }: { traces: boolean }) {
  const [open, toggle] = useState(false);
  useEffect(() => {
    const shortcut = (e: KeyboardEvent) => {
      if (
        (e.metaKey || e.ctrlKey) &&
        e.key.toLowerCase() === "k" &&
        !document.querySelector("dialog[open]")
      ) {
        e.preventDefault();
        toggle(true);
      }
    };
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, []);
  return (
    <>
      <button
        className="icon"
        aria-label="搜索评测"
        title="搜索评测 (⌘ / Ctrl + K)"
        onClick={() => toggle(true)}
      >
        <Lens />
      </button>
      {open && <Find traces={traces} close={() => toggle(false)} />}
    </>
  );
}
