import { useState } from "react";
import { ArrowUpRight, Check, Database, FileJson, RefreshCw, Square, Terminal } from "lucide-react";
import { connected, request, type Service, type Summary } from "./service";
import { CopyButton, Empty, Pill, runLink } from "./ui";
import { StorageButton } from "./Storage";

const phase = {
  completed: "已完成",
  running: "运行中",
  cancelled: "已取消",
  failed: "失败",
  incomplete: "部分完成",
  imported: "已导入",
};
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
      show(e instanceof Error ? e.message : "取消失败");
      wait(false);
    }
  }
  return (
    <div className="row wrap">
      {error && <small className="bad">{error}</small>}
      {armed && !waiting && (
        <button className="link" onClick={() => arm(false)}>
          继续运行
        </button>
      )}
      <button className="btn" disabled={waiting} onClick={cancel}>
        <Square />
        {waiting ? "正在取消" : armed ? "确认取消" : "取消运行"}
      </button>
    </div>
  );
}
export function Jobs({ service, selected }: { service: Service; selected?: string }) {
  const { saved, status, refresh, more, older } = service;
  const info = status?.storage;
  const name = info?.backend === "clickhouse" ? "ClickHouse" : "本地目录";
  return (
    <>
      <div className="page-title">
        <div>
          <h1>运行与存储</h1>
          <p>跟踪每次执行的进度，查看保存的报告和可用的调用记录。</p>
        </div>
        {connected && (
          <div className="row wrap">
            <StorageButton service={service} />
            <button className="btn" onClick={refresh}>
              <RefreshCw />
              刷新
            </button>
          </div>
        )}
      </div>
      {!connected ? (
        <article className="card prose">
          <h2 className="row">
            <Terminal />
            从本地运行器打开
          </h2>
          <p>
            当前页面是离线文件。用 lg-bench 启动 Web 和 REST
            服务后，即可在浏览器中发起评测、查看进度和保存结果。
          </p>
          <div className="command">
            <div className="between">
              <h3>指定只供评测使用的网关端口</h3>
              <CopyButton label="复制命令" text="lg-bench serve --lg-port 28721" />
            </div>
            <pre>lg-bench serve --lg-port 28721</pre>
          </div>
          <p>
            默认使用本地目录，关闭 trace。连接 ClickHouse 后也需显式开启。详细配置见 bench/README.md。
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
                    <Pill tone="good">已连接</Pill>
                  ) : (
                    <Pill tone="bad">连接异常</Pill>
                  )}
                </h2>
                <a className="link" href="/openapi.json" target="_blank" rel="noreferrer">
                  REST 接口 <ArrowUpRight size={14} />
                </a>
              </div>
              <div className="job-info">
                <div>
                  运行器<b>lg-bench {status.version}</b>
                </div>
                <div>
                  模型网关<b>{status.lg_port ? "127.0.0.1:" + status.lg_port : "未指定端口"}</b>
                </div>
                <div>
                  Trace 采集<b>{info?.capture_traces ? "已开启" : "已关闭"}</b>
                </div>
              </div>
              <p>
                {info?.capture_traces
                  ? "按次保存路由步骤、工具名、耗时与字节数。调用参数和正文均不入库。"
                  : "仅保存评测数据。需要查看网关路由时，可以使用 lg trace。"}
              </p>
              {!status.storage_connected ? (
                <div className="notice">无法连接已保存的存储。请打开“存储设置”重新连接或切换后端。</div>
              ) : (
                info?.recommend_traces && (
                  <div className="notice">
                    已连接 ClickHouse。建议在“存储设置”启用 Trace，便于分析工具调用和路由。目前仍为关闭。
                  </div>
                )
              )}
              {!status.lg_port && (
                <p>
                  如需从网页发起模型任务，启动服务时增加 <code>--lg-port</code> 并指定独立的本地网关。
                </p>
              )}
            </div>
            <div className="between wrap">
              <h2>运行记录 · {saved.length}</h2>
              <a className="link" href="#/new">
                新建评测 <ArrowUpRight size={15} />
              </a>
            </div>
            {status.storage_connected && !saved.length && (
              <Empty>尚无运行记录。可新建评测，或用顶部的“导入结果”保存已有报告。</Empty>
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
                    <small>{new Date(s.created_ms).toLocaleString("zh-CN", { hour12: false })}</small>
                  )}
                </div>
                <div className="row wrap job-key">
                  <code>{s.id}</code>
                  <CopyButton label="复制编号" text={s.id} />
                </div>
                <div className="between wrap">
                  <span className="muted">
                    已完成 {s.finished} / {s.planned} 次 · 计分 {s.scored} 对 ·{" "}
                    {s.capture_traces ? "含 trace" : "未采集 trace"}
                  </span>
                  {s.finished > 0 && (
                    <a
                      className="link"
                      href={"/api/v1/runs/" + s.id + "/report"}
                      download={s.id + ".json"}
                    >
                      <FileJson size={14} /> 导出报告
                    </a>
                  )}
                </div>
                <progress value={s.finished} max={s.planned || 1} aria-label="运行进度" />
                {s.error && <div className="notice">{s.error}</div>}
                {s.state === "incomplete" && (
                  <div className="notice">部分配置未能形成有效对照。点开下方批次查看原因。</div>
                )}
                {s.state === "running" && s.id !== status.active && (
                  <small>由其他进程启动，或原进程已中断。显示最后一次保存的进度。</small>
                )}
                {cohorts.map((c) => (
                  <a className="record between" key={c.id} href={runLink(c) + "?run=" + s.id}>
                    <span className="row">
                      <Check />
                      {c.title}
                    </span>
                    <span className="row">
                      {c.pairs.length} 组 <ArrowUpRight size={15} />
                    </span>
                  </a>
                ))}
              </article>
            ))}
            {more && (
              <button className="btn" onClick={older}>
                加载更早记录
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
