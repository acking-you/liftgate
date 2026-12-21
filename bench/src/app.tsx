import { tr } from "./i18n";
import { activeLocale, setLocale, subscribeLocale } from "../../web/src/lib/locale";
import { useSyncExternalStore, useEffect, useRef, useState, type ChangeEvent } from "react";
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

function theme() {
  try {
    const t = localStorage.getItem("liftgate-bench-theme");
    if (t) return t === "dark";
  } catch {}
  return matchMedia("(prefers-color-scheme: dark)").matches;
}
function App() {
  const locale = useSyncExternalStore(subscribeLocale, activeLocale);
  const switchLabel = locale === "zh" ? "Switch to English" : "切换到中文";
  const nav = [
    ["overview", tr("评测总览", "Overview"), LayoutDashboard],
    ["models", tr("模型对比"), ChartNoAxesCombined],
    ["compare", tr("开关比较"), ArrowLeftRight],
    ["runs", tr("评测批次"), HistoryIcon],
    ["jobs", tr("运行与存储"), Database],
    ["tasks", tr("题目库"), Layers3],
    ["methods", tr("评测方法"), BookOpenText],
    ["new", tr("新建评测"), Plus],
  ] as const;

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
  }, [batch?.title, page, title]);
  useEffect(() => {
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
      if (file.size > 8_000_000)
        throw Error(
          tr("文件超过 8 MB，请按批次拆分。", "File exceeds 8 MB. Split it into separate batches."),
        );
      const raw = JSON.parse(await file.text());
      const added = readReport(raw);
      if (persist && connected) {
        const summary = await request<Summary>("/import", raw);
        showImport(false);
        service.launched(summary.id);
        return;
      }
      if (added.some((c) => service.byCohort.has(c.id) || history.some((h) => h.id === c.id)))
        throw Error(
          tr(
            "该编号与已保存或内置批次重复。持久导入会为副本分配新编号。",
            "This ID conflicts with a saved or built-in batch. Saving a copy assigns a new ID.",
          ),
        );
      setImports((old) => [...added, ...old.filter((o) => !added.some((c) => c.id === o.id))]);
      showImport(false);
      location.hash = "#/runs/" + added[0]!.id;
    } catch (e) {
      setError(
        e instanceof Error && !(e instanceof SyntaxError || e instanceof TypeError)
          ? e.message
          : tr("文件无法读取，请检查 JSON 结构。", "Cannot read the report. Check the JSON structure."),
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
        {drawer && (
          <button
            className="scrim"
            aria-label={tr("关闭导航", "Close navigation")}
            onClick={() => openDrawer(false)}
          />
        )}
        <aside>
          <a href="#/overview" className="brand" onClick={() => openDrawer(false)}>
            <Mark id="liftgate" size={28} />
            <span>
              Liftgate <b>Bench</b>
            </span>
          </a>
          <nav aria-label={tr("导航", "Navigation")}>
            {nav.map(([target, name, Icon], i) => (
              <div key={target}>
                {(i === 0 || target === "tasks") && (
                  <div className="nav-group">
                    {i === 0 ? tr("评测", "Evaluation") : tr("资源与工具", "Resources")}
                  </div>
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
              <a
                className="nav"
                href="#/jobs"
                title={tr("查看运行与存储设置", "View runs and storage settings")}
              >
                <Database />
                <span>{service.status.storage.backend === "local" ? tr("本地目录") : "ClickHouse"}</span>
                <small>
                  {service.status.active
                    ? tr("运行中")
                    : service.status.storage.capture_traces
                      ? tr("Trace 开", "Trace on")
                      : tr("Trace 关", "Trace off")}
                </small>
              </a>
            )}
            <a
              className="nav"
              href={"https://github.com/acking-you/liftgate/tree/" + base}
              target="_blank"
              rel="noreferrer"
              title={tr("查看固定的源码版本", "View the pinned source revision")}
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
              aria-label={tr("折叠或展开导航", "Toggle navigation")}
            >
              <PanelLeft />
            </button>
            <button
              className="icon mobile"
              onClick={() => openDrawer(true)}
              aria-label={tr("打开导航", "Open navigation")}
            >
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
                className="icon locale"
                lang={locale === "zh" ? "en" : "zh"}
                aria-label={switchLabel}
                title={switchLabel}
                onClick={() => setLocale(locale === "zh" ? "en" : "zh")}
              >
                {locale === "zh" ? "EN" : "中"}
              </button>
              <button
                className="icon"
                title={dark ? tr("浅色主题", "Light theme") : tr("深色主题", "Dark theme")}
                aria-label={tr("切换主题", "Switch theme")}
                onClick={() => toggleDark(!dark)}
              >
                {dark ? <Sun /> : <Moon />}
              </button>
              <button
                className="btn"
                aria-label={tr("导入结果")}
                onClick={() => {
                  setError("");
                  setPersist(false);
                  showImport(true);
                }}
              >
                <Upload />
                <span>{tr("导入结果")}</span>
              </button>
              <a href="#/new" className="btn primary" aria-label={tr("新建评测")}>
                <Plus />
                <span>{tr("新建评测")}</span>
              </a>
            </div>
          </header>
          <main className="stack">
            {service.error && (
              <div className="notice between wrap" role="alert">
                {tr("评测服务连接异常 ·", "Bench connection error ·")} {service.error}
                <button className="link" onClick={service.refresh}>
                  {tr("重试", "Retry")}
                </button>
              </div>
            )}
            {service.status?.active && page !== "jobs" && (
              <a className="notice between" href={"#/jobs/" + service.status.active}>
                {tr("正在运行评测", "Evaluation in progress")}{" "}
                <span>{tr("查看进度 →", "View progress →")}</span>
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
          <Sheet title={tr("导入结果")} close={() => showImport(false)}>
            <section>
              <h3 className="row">
                <FileJson />
                {tr("Liftgate Bench 报告", "Liftgate Bench report")}
              </h3>
              <p>
                {persist
                  ? tr(
                      "把报告保存为新记录，服务端会重新计算分数。请先确认不含私有内容。",
                      "Save a new record and recalculate scores on the server. Check for private data first.",
                    )
                  : tr(
                      "文件仅在本页读取，刷新后清空。相同编号会更新本页已导入的版本。",
                      "The file stays in this tab until you reload. A matching ID replaces the previous import.",
                    )}
              </p>
              {service.status?.storage_connected && (
                <label className="row save-choice">
                  <input
                    type="checkbox"
                    checked={persist}
                    onChange={(e) => setPersist(e.target.checked)}
                  />
                  {tr("持久保存到", "Save to")}
                  {service.status.storage.backend === "local" ? tr("本地目录") : " ClickHouse"}
                </label>
              )}
              <input type="file" accept=".json,application/json" hidden onChange={load} ref={input} />
              <button className="btn primary" onClick={() => input.current?.click()}>
                <Upload />
                {tr("选择 JSON 文件", "Select JSON file")}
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
                {tr("本地批次 ·", "Local batches ·")} {imports.length}
              </h3>
              {imports.map((c) => (
                <div className="record between" key={c.id}>
                  <a href={"#/runs/" + c.id}>{c.title}</a>
                  <button
                    className="icon"
                    aria-label={tr("移除 ", "Remove ") + c.id}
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
