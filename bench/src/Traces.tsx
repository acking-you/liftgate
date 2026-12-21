import { useContext, useState } from "react";
import { Activity } from "lucide-react";
import { Connection, request } from "./service";
import { type Cohort, type Pair, type Side, sides } from "./data";
import { fmt } from "./stats";

type Legacy = {
  cohort: string;
  pair: number;
  side: Side;
  tools: [string, number | null, number | null][];
};
export type TaskTrace = {
  partial: boolean;
  requests: {
    task_id: string;
    model: string;
    provider: string;
    phase: string;
    auxiliary: boolean;
    elapsed_ms: number;
    ttft_ms: number | null;
    route: {
      id: string;
      steps: { step: string; node?: string; chosen?: string; instance?: string; outcome?: string }[];
    } | null;
  }[];
  tools: {
    task_id: string;
    tool: string;
    status: string;
    duration_ms: number | null;
    input_bytes: number;
    output_bytes: number;
    forwarded_bytes: number | null;
  }[];
};

export function LiveTrace({ trace }: { trace: TaskTrace }) {
  return (
    <>
      {trace.partial && <div className="notice">网关未返回全部路由或调用记录，以下为可用部分。</div>}
      {trace.requests.map((t) => (
        <details className="well trace" key={t.task_id}>
          <summary>
            {t.auxiliary ? "辅助请求 · " : ""}
            {t.provider} / {t.model} · {t.phase} · {fmt(t.elapsed_ms)} ms
          </summary>
          <p>
            {t.task_id} · 首次输出 {fmt(t.ttft_ms)} ms
          </p>
          {t.route && (
            <p>
              {t.route.id} ·{" "}
              {t.route.steps
                .map((s) => [s.step, s.node, s.chosen ?? s.instance, s.outcome].filter(Boolean).join(" "))
                .join(" → ")}
            </p>
          )}
          <table className="metrics">
            <thead>
              <tr>
                <th>工具</th>
                <th>耗时 ms</th>
                <th>输入 B</th>
                <th>返回 B</th>
                <th>转发 B</th>
              </tr>
            </thead>
            <tbody>
              {trace.tools
                .filter((c) => c.task_id === t.task_id)
                .map((c, i) => (
                  <tr key={i}>
                    <td>
                      {c.tool}
                      <small>{c.status}</small>
                    </td>
                    <td>{fmt(c.duration_ms)}</td>
                    <td>{fmt(c.input_bytes)}</td>
                    <td>{fmt(c.output_bytes)}</td>
                    <td>{fmt(c.forwarded_bytes)}</td>
                  </tr>
                ))}
            </tbody>
          </table>
        </details>
      ))}
    </>
  );
}

function Inspect({
  path,
  label,
  legacy,
}: {
  path: string;
  label: string;
  legacy?: { cohort: string; pair: number; side: Side };
}) {
  const [live, setLive] = useState<TaskTrace>();
  const [old, setOld] = useState<Legacy>();
  const [error, setError] = useState("");
  const [waiting, wait] = useState(false);
  async function load() {
    wait(true);
    setError("");
    try {
      if (legacy) {
        const entry = (await request<Legacy[]>(path)).find(
          (row) => row.cohort === legacy.cohort && row.pair === legacy.pair && row.side === legacy.side,
        );
        if (!entry) throw Error("没有对应的脱敏调用索引。");
        setOld(entry);
      } else setLive(await request<TaskTrace>(path));
    } catch (e) {
      setError(e instanceof Error ? e.message : "读取失败");
    } finally {
      wait(false);
    }
  }
  if (!old && !live)
    return (
      <div className="row wrap">
        <button className="btn" disabled={waiting} onClick={load}>
          <Activity />
          {label} · {waiting ? "读取中" : "查看 trace"}
        </button>
        {error && <small>{error}</small>}
      </div>
    );
  return (
    <section className="stack">
      <div className="between wrap">
        <h3>
          {label} ·{" "}
          {live
            ? live.requests.length + " 个请求 · " + live.tools.length + " 条调用"
            : old?.tools.length + " 条调用"}
        </h3>
        {live && (
          <a className="link" href={"/api/v1" + path} download>
            导出 trace
          </a>
        )}
      </div>
      {live && <LiveTrace trace={live} />}
      {old && (
        <table className="metrics">
          <thead>
            <tr>
              <th>序号</th>
              <th>工具</th>
              <th>并行命令</th>
              <th>返回字节</th>
            </tr>
          </thead>
          <tbody>
            {old.tools.map(([tool, bytes, batch], i) => (
              <tr key={i}>
                <td>{i + 1}</td>
                <td>{tool}</td>
                <td>{fmt(batch)}</td>
                <td>{fmt(bytes)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

export function Traces({ c, p }: { c: Cohort; p: Pair }) {
  const { status, byCohort } = useContext(Connection);
  const owner = byCohort.get(c.id);
  const legacy = ["grok-hybrid", "grok-strict"].includes(c.id);
  if (!owner && !legacy) return null;
  if (!status?.storage.capture_traces)
    return (
      <small>
        {legacy
          ? "历史调用索引按需读取。可用 lg-bench serve --capture-traces 查看。"
          : "Trace 读取已关闭。如需了解请求路由，可在对应的 lg 实例查看。"}
      </small>
    );
  if (owner && !owner.capture_traces) return <small>本次运行未采集 trace。</small>;
  return (
    <>
      {sides.map((side) => {
        const n = p[side]?.traceOrdinal;
        const label = side === "off" ? "直连" : "CodeMode";
        if (legacy)
          return (
            <Inspect
              key={side + c.pairs.indexOf(p)}
              path="/history/traces"
              label={label}
              legacy={{ cohort: c.id, pair: c.pairs.indexOf(p), side }}
            />
          );
        return n && owner ? (
          <Inspect key={owner.id + ":" + n} path={"/runs/" + owner.id + "/traces/" + n} label={label} />
        ) : null;
      })}
    </>
  );
}
