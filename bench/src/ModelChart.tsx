import { useState } from "react";
import { ChartNoAxesColumn, ChartScatter } from "lucide-react";
import { type ModelRow } from "./board";
import { modelName, rubric } from "./data";
import { compact, fmt, usd } from "./stats";
import { Model, Segments } from "./ui";

const axes = {
  meanCostUsd: "费用",
  meanSeconds: "用时",
  meanTokens: "总 Token",
  meanOutput: "输出 Token",
  meanRequests: "请求数",
};
type Axis = keyof typeof axes;
function value(axis: Axis, n: number | null) {
  if (n === null) return "—";
  if (axis === "meanCostUsd") return usd(n);
  if (axis === "meanSeconds") return fmt(n, 1) + " s";
  return axis === "meanRequests" ? fmt(n, 1) : compact(n);
}
function points(n: number) {
  return fmt(n, Number.isInteger(n) ? 0 : 1);
}
const color = (i: number) => "var(--lg-s" + ((i % 6) + 1) + ")";

function Plot({ rows, axis }: { rows: ModelRow[]; axis: Axis }) {
  const [focus, select] = useState("");
  const measured = rows.filter((r) => r[axis] !== null);
  if (!measured.length) return <p className="plot-empty">没有完整的{axes[axis]}数据，请切换指标。</p>;
  const xs = measured.map((r) => r[axis]!);
  const min = Math.min(...xs),
    max = Math.max(...xs);
  const pad = Math.max(max - min, max * 0.1, 0.0001) * 0.15;
  const left = Math.max(0, min - pad),
    right = max + pad;
  const bottom = Math.max(0, Math.floor((Math.min(...measured.map((r) => r.score)) - 15) / 20) * 20);
  const active = measured.find((r) => r.model === focus);
  const ticks = [0, 0.25, 0.5, 0.75, 1];
  return (
    <div className="model-plot">
      <div className="between wrap">
        <small>能力分 ↑</small>
        <small aria-live="polite">
          {active
            ? modelName(active.model) +
              " · " +
              points(active.score) +
              " 分 · " +
              value(axis, active[axis])
            : "左上方表示得分较高、消耗较低"}
        </small>
      </div>
      <div className="model-plane">
        {ticks.map((k) => (
          <div key={k} className="grid-y" style={{ bottom: k * 100 + "%" }}>
            <small>{fmt(bottom + (100 - bottom) * k)}</small>
          </div>
        ))}
        {ticks.map((k) => (
          <div key={k} className="grid-x" style={{ left: k * 100 + "%" }}>
            <small>{value(axis, left + (right - left) * k)}</small>
          </div>
        ))}
        {measured.map((r) => (
          <button
            key={r.model}
            aria-label={modelName(r.model) + " " + points(r.score) + " 分 " + value(axis, r[axis])}
            className="plane-dot"
            style={{
              left: ((r[axis]! - left) / (right - left)) * 100 + "%",
              bottom: ((r.score - bottom) / (100 - bottom)) * 100 + "%",
              background: color(rows.indexOf(r)),
              zIndex: r.model === focus ? 3 : 1,
            }}
            onFocus={() => select(r.model)}
            onMouseEnter={() => select(r.model)}
            onBlur={() => select("")}
            onMouseLeave={() => select("")}
            onClick={() => select(r.model)}
          />
        ))}
      </div>
      <small className="axis-name">平均{axes[axis]} →</small>
      <div className="row wrap plot-models">
        {measured.map((r) => (
          <button
            className="row"
            key={r.model}
            onFocus={() => select(r.model)}
            onBlur={() => select("")}
            onMouseEnter={() => select(r.model)}
            onMouseLeave={() => select("")}
            onClick={() => select(r.model)}
          >
            <i style={{ background: color(rows.indexOf(r)) }} />
            {modelName(r.model)}
            <small>
              {points(r.score)} 分 · {value(axis, r[axis])}
            </small>
          </button>
        ))}
      </div>
      {measured.length !== rows.length && (
        <p>已略去 {rows.length - measured.length} 个缺少该指标的模型。</p>
      )}
    </div>
  );
}

export function ModelChart({ rows }: { rows: ModelRow[] }) {
  const [metric, change] = useState<Axis>();
  const [plot, toggle] = useState(false);
  const axis = metric ?? (rows.some((r) => r.meanCostUsd !== null) ? "meanCostUsd" : "meanSeconds");
  const max = Math.max(0, ...rows.map((r) => r[axis] ?? 0));
  const sources = new Set(rows.map((r) => r.costSource).filter(Boolean));
  const complete = rows.every((r) => r[axis] !== null) && (axis !== "meanCostUsd" || sources.size === 1);
  const cheapest = rows.reduce((x, y) => ((x[axis] ?? Infinity) <= (y[axis] ?? Infinity) ? x : y));
  const best = rows[0]!;
  return (
    <section className="card model-chart">
      <div className="card-head">
        <h2>能力与{axes[axis]}</h2>
        <div className="row wrap">
          <Segments<Axis> label="比较指标" value={axis} labels={axes} change={change} />
          <button
            className="icon"
            aria-label={plot ? "切换到条形图" : "切换到散点图"}
            title={plot ? "条形图" : "散点图"}
            onClick={() => toggle(!plot)}
          >
            {plot ? <ChartNoAxesColumn /> : <ChartScatter />}
          </button>
        </div>
      </div>
      {plot ? (
        <Plot rows={rows} axis={axis} />
      ) : (
        <div className="compare-bars">
          <div className="bar-label muted">
            <span>模型</span>
            <span>能力均分 / 100　↑</span>
            <span>平均{axes[axis]}　↓</span>
          </div>
          {rows.map((r) => (
            <div className="model-bar" key={r.model}>
              <Model id={r.model} />
              <div className="bar-value">
                <small>能力均分</small>
                <div className="bar-track points-track">
                  {r.meanPoints.map((p, i) => (
                    <div
                      key={i}
                      style={{ width: rubric.points[i] + "%" }}
                      title={"第 " + (i + 1) + " 项得 " + points(p) + " / " + rubric.points[i] + " 分"}
                    >
                      <i style={{ width: (100 * p) / rubric.points[i]! + "%" }} />
                    </div>
                  ))}
                </div>
                <b>{points(r.score)}</b>
              </div>
              <div className="bar-value">
                <small>平均{axes[axis]}</small>
                <div className={"bar-track resource-track" + (r[axis] === null ? " missing" : "")}>
                  <i style={{ width: (max ? ((r[axis] ?? 0) * 100) / max : 0) + "%" }} />
                </div>
                <b>{value(axis, r[axis])}</b>
              </div>
            </div>
          ))}
        </div>
      )}
      <div className="foot">
        {!complete
          ? axis === "meanCostUsd"
            ? "费用不全或来源不同，仅列出可用数值。"
            : "存在缺失记录，横线表示无法计算均值。"
          : rows.length >= 2 && max && cheapest[axis] !== max && cheapest.score === best.score
            ? modelName(cheapest.model) +
              " 获得" +
              (rows.every((r) => r.score === best.score) ? "相同得分" : "最高分") +
              "，平均" +
              axes[axis] +
              "比本组最高值低 " +
              fmt((1 - cheapest[axis]! / max) * 100, 1) +
              "%。"
            : "能力分只按行为计分，资源指标按每次运行取平均。"}
      </div>
    </section>
  );
}
