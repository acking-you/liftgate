import { activeLocale } from "../../web/src/lib/locale";
import { labels, quantity, tr } from "./i18n";
import { useState } from "react";
import { ArrowUpRight, Check, Database, FileJson, RefreshCw, Square, Terminal } from "lucide-react";
import { connected, request, type Service, type Summary } from "./service";
import { CopyButton, Empty, Pill, runLink } from "./ui";
import { StorageButton } from "./Storage";

const phase = labels({
  completed: "已完成",
  running: "运行中",
  cancelled: "已取消",
  failed: "失败",
  incomplete: "部分完成",
  imported: "已导入",
});
function Updates({ enabled, active }: { enabled: boolean; active: boolean }) {
  const [checking, setChecking] = useState(false);
  const [error, fail] = useState("");
  const [result, setResult] = useState<{
    update_available: boolean;
    target_version: string;
    upgraded: boolean;
  }>();
  async function update(check: boolean) {
    setChecking(true);
    fail("");
    try {
      setResult(await request<NonNullable<typeof result>>("/upgrade", { check }));
    } catch (e) {
      fail(e instanceof Error ? e.message : tr("无法检查更新", "Update check failed"));
    } finally {
      setChecking(false);
    }
  }
  const available = result?.update_available;
  return (
    <div className="row wrap">
      <small>
        {tr("自动更新", "Auto-update")} · {enabled ? tr("开") : tr("关")}
      </small>
      {result?.upgraded ? (
        <button className="link" onClick={() => location.reload()}>
          {tr("已安装，重启后刷新", "Installed. Reload after restart")}
        </button>
      ) : (
        <>
          {result && (
            <small>{available ? "v" + result.target_version : tr("已是最新版本", "Up to date")}</small>
          )}
          <button
            className="link"
            disabled={checking || (available && active)}
            onClick={() => update(!available)}
          >
            {checking
              ? tr("请稍候…", "Please wait…")
              : available
                ? tr("安装最新版并重启 Bench", "Install latest and restart Bench")
                : tr("检查更新", "Check for updates")}
          </button>
        </>
      )}
      {error && (
        <small className="bad" role="alert">
          {error}
        </small>
      )}
    </div>
  );
}

function Cancel({ id, refresh }: { id: string; refresh: () => void }) {
  const [armed, arm] = useState(false),
    [error, show] = useState("");
  const [waiting, wait] = useState(false);
  async function cancel() {
    if (!armed) {
      arm(true);
      return;
    }
    wait(true);
    try {
      await request("/runs/" + id + "/cancel", {});
      refresh();
    } catch (e) {
      show(e instanceof Error ? e.message : tr("取消失败", "Could not cancel"));
      wait(false);
    }
  }
  return (
    <div className="row wrap">
      {error && <small className="bad">{error}</small>}
      {armed && !waiting && (
        <button className="link" onClick={() => arm(false)}>
          {tr("继续运行", "Keep running")}
        </button>
      )}
      <button className="btn" disabled={waiting} onClick={cancel}>
        <Square />
        {waiting
          ? tr("正在取消", "Cancelling")
          : armed
            ? tr("确认取消", "Confirm cancellation")
            : tr("取消运行", "Cancel run")}
      </button>
    </div>
  );
}
export function Jobs({ service, selected }: { service: Service; selected?: string }) {
  const { saved, status, refresh, more, older } = service;
  const info = status?.storage;
  const name = info?.backend === "clickhouse" ? "ClickHouse" : tr("本地目录");
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("运行与存储")}</h1>
          <p>
            {tr(
              "跟踪每次执行的进度，查看保存的报告和可用的调用记录。",
              "Track progress, saved reports and available traces.",
            )}
          </p>
        </div>
        {connected && (
          <div className="row wrap">
            <StorageButton service={service} />
            <button className="btn" onClick={refresh}>
              <RefreshCw />
              {tr("刷新", "Refresh")}
            </button>
          </div>
        )}
      </div>
      {!connected ? (
        <article className="card prose">
          <h2 className="row">
            <Terminal />
            {tr("从本地运行器打开", "Open the local runner")}
          </h2>
          <p>
            {tr(
              "当前页面是离线文件。用 lg-bench 启动 Web 和 REST 服务后，即可在浏览器中发起评测、查看进度和保存结果。",
              "This is the offline page. Start the web and REST service with lg-bench to run evaluations, track progress and save results.",
            )}
          </p>
          <div className="command">
            <div className="between">
              <h3>{tr("指定只供评测使用的网关端口", "Use a gateway port reserved for evaluations")}</h3>
              <CopyButton label={tr("复制命令")} text="lg-bench serve --lg-port 28721" />
            </div>
            <pre>lg-bench serve --lg-port 28721</pre>
          </div>
          <p>
            {tr(
              "默认使用本地目录，关闭 trace。连接 ClickHouse 后也需显式开启。详细配置见 bench/README.md。",
              "Bench defaults to local storage with traces off. ClickHouse also requires explicit opt-in. See bench/README.md.",
            )}
          </p>
        </article>
      ) : (
        status && (
          <>
            <div className="card form-card">
              <div className="between wrap">
                <h2 className="row">
                  <Database />
                  {name}
                  {status.storage_connected && !service.error ? (
                    <Pill tone="good">{tr("已连接", "Connected")}</Pill>
                  ) : (
                    <Pill tone="bad">{tr("连接异常", "Connection error")}</Pill>
                  )}
                </h2>
                <a className="link" href="/openapi.json" target="_blank" rel="noreferrer">
                  {tr("REST 接口", "REST API")} <ArrowUpRight size={14} />
                </a>
              </div>
              <Updates key={status.version} enabled={status.auto_update} active={!!status.active} />
              <div className="job-info">
                <div>
                  {tr("运行器", "Runner")}
                  <b>lg-bench {status.version}</b>
                </div>
                <div>
                  {tr("模型网关", "Model gateway")}
                  <b>
                    {status.lg_port
                      ? "127.0.0.1:" + status.lg_port
                      : tr("未指定端口", "No port configured")}
                  </b>
                </div>
                <div>
                  {tr("Trace 采集", "Trace capture")}
                  <b>{info?.capture_traces ? tr("已开启", "Enabled") : tr("已关闭", "Disabled")}</b>
                </div>
              </div>
              <p>
                {info?.capture_traces
                  ? tr(
                      "按次保存路由步骤、工具名、耗时与字节数。调用参数和正文均不入库。",
                      "Stores routes, tool names, timing and byte counts per trial. Arguments and content are excluded.",
                    )
                  : tr(
                      "仅保存评测数据。需要查看网关路由时，可以使用 lg trace。",
                      "Only benchmark data is saved. Use lg trace to inspect gateway routing.",
                    )}
              </p>
              {!status.storage_connected ? (
                <div className="notice">
                  {tr(
                    "无法连接已保存的存储。请打开“存储设置”重新连接或切换后端。",
                    "Cannot connect to saved storage. Open Storage settings to reconnect or switch backends.",
                  )}
                </div>
              ) : (
                info?.recommend_traces && (
                  <div className="notice">
                    {tr(
                      "已连接 ClickHouse。建议在“存储设置”启用 Trace，便于分析工具调用和路由。目前仍为关闭。",
                      "ClickHouse is connected. Enable traces in Storage settings to analyze calls and routes. Capture is currently off.",
                    )}
                  </div>
                )
              )}
              {!status.lg_port && (
                <p>
                  {tr(
                    "如需从网页发起模型任务，启动服务时增加",
                    "To launch trials from the browser, start the service with",
                  )}{" "}
                  <code>--lg-port</code> {tr("并指定独立的本地网关。", "and a dedicated local gateway.")}
                </p>
              )}
            </div>
            <div className="between wrap">
              <h2>
                {tr("运行记录 ·", "Runs ·")} {saved.length}
              </h2>
              <a className="link" href="#/new">
                {tr("新建评测")} <ArrowUpRight size={15} />
              </a>
            </div>
            {status.storage_connected && !saved.length && (
              <Empty>
                {tr(
                  "尚无运行记录。可新建评测，或用顶部的“导入结果”保存已有报告。",
                  "No runs yet. Start an evaluation or use Import to save a report.",
                )}
              </Empty>
            )}
            {saved.map(({ summary: s, cohorts }) => (
              <article key={s.id} className="card job" data-selected={selected === s.id}>
                <div className="between wrap">
                  <h3 className="row wrap">
                    <Pill tone={tone(s)}>{phase[s.state]}</Pill>
                    {s.name}
                  </h3>
                  {s.state === "running" && s.id === status.active ? (
                    <Cancel id={s.id} refresh={refresh} />
                  ) : (
                    <small>
                      {new Date(s.created_ms).toLocaleString(activeLocale(), { hour12: false })}
                    </small>
                  )}
                </div>
                <div className="row wrap job-key">
                  <code>{s.id}</code>
                  <CopyButton label={tr("复制编号", "Copy ID")} text={s.id} />
                </div>
                <div className="between wrap">
                  <span className="muted">
                    {tr("已完成")} {s.finished} / {s.planned} {tr("次 · 计分", "trials · Scored")}{" "}
                    {quantity(s.scored, "对")} ·{" "}
                    {s.capture_traces ? tr("含 trace", "With traces") : tr("未采集 trace", "No traces")}
                  </span>
                  {s.finished > 0 && (
                    <a
                      className="link"
                      href={"/api/v1/runs/" + s.id + "/report"}
                      download={s.id + ".json"}
                    >
                      <FileJson size={14} /> {tr("导出报告", "Export report")}
                    </a>
                  )}
                </div>
                <progress
                  value={s.finished}
                  max={s.planned || 1}
                  aria-label={tr("运行进度", "Run progress")}
                />
                {s.error && <div className="notice">{s.error}</div>}
                {s.state === "incomplete" && (
                  <div className="notice">
                    {tr(
                      "部分配置未能形成有效对照。点开下方批次查看原因。",
                      "Some settings did not yield valid pairs. Open the batches below for details.",
                    )}
                  </div>
                )}
                {s.state === "running" && s.id !== status.active && (
                  <small>
                    {tr(
                      "由其他进程启动，或原进程已中断。显示最后一次保存的进度。",
                      "Another process started the run or stopped unexpectedly. Showing the last saved progress.",
                    )}
                  </small>
                )}
                {cohorts.map((c) => (
                  <a className="record between" key={c.id} href={runLink(c) + "?run=" + s.id}>
                    <span className="row">
                      <Check />
                      {c.title}
                    </span>
                    <span className="row">
                      {quantity(c.pairs.length, "组")} <ArrowUpRight size={15} />
                    </span>
                  </a>
                ))}
              </article>
            ))}
            {more && (
              <button className="btn" onClick={older}>
                {tr("加载更早记录", "Load earlier runs")}
              </button>
            )}
          </>
        )
      )}
    </>
  );
}
function tone(s: Summary) {
  return s.state === "failed"
    ? "bad"
    : s.state === "completed"
      ? "good"
      : s.state === "incomplete"
        ? "warn"
        : "";
}
