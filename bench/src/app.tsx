import { useEffect, useRef, useState, type ChangeEvent } from "react";
import { createRoot } from "react-dom/client";
import {
  ArrowLeftRight,
  BookOpenText,
  ChartNoAxesCombined,
  ChevronRight,
  Database,
  FileJson,
  GitBranch,
  History as HistoryIcon,
  Layers3,
  LayoutDashboard,
  Menu,
  Moon,
  PanelLeft,
  Plus,
  Sun,
  Upload,
  X,
} from "lucide-react";
import { base, history, readReport, tasks, type Cohort } from "./data";
import { Overview, History } from "./Overview";
import { Run } from "./Run";
import { Tasks } from "./Tasks";
import { Compare } from "./Compare";
import { Models } from "./Models";
import { NewRun } from "./NewRun";
import { Methods } from "./Methods";
import { Jobs } from "./Jobs";
import { Search } from "./Search";
import { Connection, connected, request, useService, type Summary } from "./service";
import { Mark, Sheet } from "./ui";

const nav = [
  ["overview", "评测总览", LayoutDashboard],
  ["models", "模型对比", ChartNoAxesCombined],
  ["compare", "开关比较", ArrowLeftRight],
  ["runs", "评测批次", HistoryIcon],
  ["jobs", "运行与存储", Database],
  ["tasks", "题目库", Layers3],
  ["methods", "评测方法", BookOpenText],
  ["new", "新建评测", Plus],
] as const;
function theme() {
  try {
    const t = localStorage.getItem("liftgate-bench-theme");
    if (t) return t === "dark";
  } catch {}
  return matchMedia("(prefers-color-scheme: dark)").matches;
}
function App() {
  const [hash, route] = useState(location.hash);
  const [dark, toggleDark] = useState(theme);
  const [collapsed, collapse] = useState(false),
    [drawer, openDrawer] = useState(false);
  const [imports, setImports] = useState<Cohort[]>([]);
  const [importing, showImport] = useState(false),
    [error, setError] = useState("");
  const [persist, setPersist] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const [path, query] = hash.slice(2).split("?");
  const [id, key, selection] = (path ?? "").split("/");
  const service = useService(id === "jobs" ? (key ?? null) : new URLSearchParams(query).get("run"));
  const [page, title] = nav.find(([v]) => v === id) ?? nav[0];
  const data = [
    ...imports.filter((c) => !service.byCohort.has(c.id)),
    ...service.saved.flatMap((item) => item.cohorts),
    ...history,
  ];
  const batch = data.find((c) => c.id === key);
  useEffect(() => {
    const change = () => {
      route(location.hash);
      openDrawer(false);
      showImport(false);
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key === "Escape") openDrawer(false);
    };
    window.addEventListener("hashchange", change);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("hashchange", change);
      window.removeEventListener("keydown", esc);
    };
  }, []);
  useEffect(() => {
    document.title = (page === "runs" && batch ? batch.title : title) + " · Liftgate Bench";
    window.scrollTo(0, 0);
  }, [page, page === "runs" ? key : ""]);
  useEffect(() => {
    const value = dark ? "dark" : "light";
    document.documentElement.dataset.theme = value;
    try {
      localStorage.setItem("liftgate-bench-theme", value);
    } catch {}
  }, [dark]);

  async function load(e: ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    try {
      if (file.size > 8_000_000) throw Error("文件超过 8 MB，请按批次拆分。");
      const raw = JSON.parse(await file.text());
      const added = readReport(raw);
      if (persist && connected) {
        const summary = await request<Summary>("/import", raw);
        showImport(false);
        service.launched(summary.id);
        return;
      }
      if (added.some((c) => service.byCohort.has(c.id) || history.some((h) => h.id === c.id)))
        throw Error("该编号与已保存或内置批次重复。持久导入会为副本分配新编号。");
      setImports((old) => [...added, ...old.filter((o) => !added.some((c) => c.id === o.id))]);
      showImport(false);
      location.hash = "#/runs/" + added[0]!.id;
    } catch (e) {
      setError(
        e instanceof Error && !(e instanceof SyntaxError || e instanceof TypeError)
          ? e.message
          : "文件无法读取，请检查 JSON 结构。",
      );
    }
  }
  const counts: Record<string, number> = {
    runs: data.length,
    tasks: tasks.length,
    ...(connected ? { jobs: service.saved.length } : {}),
  };
  return (
    <Connection.Provider value={{ status: service.status, byCohort: service.byCohort }}>
      <div className="shell" data-collapsed={collapsed} data-drawer={drawer}>
        {drawer && <button className="scrim" aria-label="关闭导航" onClick={() => openDrawer(false)} />}
        <aside>
          <a href="#/overview" className="brand" onClick={() => openDrawer(false)}>
            <Mark id="liftgate" size={28} />
            <span>
              Liftgate <b>Bench</b>
            </span>
          </a>
          <nav aria-label="导航">
            {nav.map(([target, name, Icon], i) => (
              <div key={target}>
                {(i === 0 || target === "tasks") && (
                  <div className="nav-group">{i === 0 ? "评测" : "资源与工具"}</div>
                )}
                <a
                  className="nav"
                  title={name}
                  href={"#/" + target}
                  onClick={() => openDrawer(false)}
                  aria-current={target === page ? "page" : undefined}
                >
                  <Icon />
                  <span>{name}</span>
                  {counts[target] != null && <small>{counts[target]}</small>}
                </a>
              </div>
            ))}
          </nav>
          <div className="side-foot">
            {service.status && (
              <a className="nav" href="#/jobs" title="查看运行与存储设置">
                <Database />
                <span>{service.status.storage.backend === "local" ? "本地目录" : "ClickHouse"}</span>
                <small>
                  {service.status.active
                    ? "运行中"
                    : service.status.storage.capture_traces
                      ? "Trace 开"
                      : "Trace 关"}
                </small>
              </a>
            )}
            <a
              className="nav"
              href={"https://github.com/acking-you/liftgate/tree/" + base}
              target="_blank"
              rel="noreferrer"
              title="查看固定的源码版本"
            >
              <GitBranch />
              <span>Liftgate</span>
              <code>{base.slice(0, 8)}</code>
            </a>
          </div>
        </aside>
        <div className="content">
          <header className="top">
            <button
              className="icon desktop"
              onClick={() => collapse(!collapsed)}
              aria-label="折叠或展开导航"
            >
              <PanelLeft />
            </button>
            <button className="icon mobile" onClick={() => openDrawer(true)} aria-label="打开导航">
              <Menu />
            </button>
            <span className="divider" />
            <div className="breadcrumb">
              <a href={"#/" + page}>{title}</a>
              {page === "runs" && batch && (
                <>
                  <ChevronRight size={14} />
                  <b>{batch.title}</b>
                </>
              )}
            </div>
            <div className="row actions">
              {connected && (
                <Search
                  key={service.status?.storage_revision}
                  traces={Boolean(service.status?.storage.capture_traces)}
                />
              )}
              <button
                className="icon"
                title={dark ? "浅色主题" : "深色主题"}
                aria-label="切换主题"
                onClick={() => toggleDark(!dark)}
              >
                {dark ? <Sun /> : <Moon />}
              </button>
              <button
                className="btn"
                aria-label="导入结果"
                onClick={() => {
                  setError("");
                  setPersist(false);
                  showImport(true);
                }}
              >
                <Upload />
                <span>导入结果</span>
              </button>
              <a href="#/new" className="btn primary" aria-label="新建评测">
                <Plus />
                <span>新建评测</span>
              </a>
            </div>
          </header>
          <main className="stack">
            {service.error && (
              <div className="notice between wrap" role="alert">
                评测服务连接异常 · {service.error}
                <button className="link" onClick={service.refresh}>
                  重试
                </button>
              </div>
            )}
            {service.status?.active && page !== "jobs" && (
              <a className="notice between" href={"#/jobs/" + service.status.active}>
                正在运行评测 <span>查看进度 →</span>
              </a>
            )}
            {page === "overview" ? (
              <Overview data={data} />
            ) : page === "runs" ? (
              batch ? (
                <Run key={batch.id} c={batch} params={new URLSearchParams(query)} />
              ) : (
                <History data={data} />
              )
            ) : page === "jobs" ? (
              <Jobs service={service} selected={key} />
            ) : page === "models" ? (
              <Models data={data} id={key} params={new URLSearchParams(query)} />
            ) : page === "compare" ? (
              <Compare data={data} />
            ) : page === "tasks" ? (
              <Tasks data={data} active={key} />
            ) : page === "methods" ? (
              <Methods />
            ) : (
              <NewRun
                key={hash}
                initial={key}
                selection={selection}
                params={new URLSearchParams(query)}
                service={service}
              />
            )}
          </main>
        </div>
        {importing && (
          <Sheet title="导入结果" close={() => showImport(false)}>
            <section>
              <h3 className="row">
                <FileJson />
                Liftgate Bench 报告
              </h3>
              <p>
                {persist
                  ? "把报告保存为新记录，服务端会重新计算分数。请先确认不含私有内容。"
                  : "文件仅在本页读取，刷新后清空。相同编号会更新本页已导入的版本。"}
              </p>
              {service.status?.storage_connected && (
                <label className="row save-choice">
                  <input
                    type="checkbox"
                    checked={persist}
                    onChange={(e) => setPersist(e.target.checked)}
                  />
                  持久保存到{service.status.storage.backend === "local" ? "本地目录" : " ClickHouse"}
                </label>
              )}
              <input type="file" accept=".json,application/json" hidden onChange={load} ref={input} />
              <button className="btn primary" onClick={() => input.current?.click()}>
                <Upload />
                选择 JSON 文件
              </button>
              {error && (
                <div role="alert" className="notice">
                  {error}
                </div>
              )}
            </section>
            <section>
              <h3 className="row">
                <Database />
                本地批次 · {imports.length}
              </h3>
              {imports.map((c) => (
                <div className="record between" key={c.id}>
                  <a href={"#/runs/" + c.id}>{c.title}</a>
                  <button
                    className="icon"
                    aria-label={"移除 " + c.id}
                    onClick={() => {
                      setImports((old) => old.filter((x) => x.id !== c.id));
                      if (page === "compare" || key === c.id) location.hash = "#/runs";
                    }}
                  >
                    <X />
                  </button>
                </div>
              ))}
            </section>
          </Sheet>
        )}
      </div>
    </Connection.Provider>
  );
}
createRoot(document.getElementById("root")!).render(<App />);
