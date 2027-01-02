import type * as React from "react";
import { useEffect, useState } from "react";
import { HarnessLogo } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { SystemPromptTrace } from "@/components/SystemPromptTrace";
import { Sheet } from "@/components/ui/dialog";
import { Dot, EmptyState, Loading, Note, Segmented, Tabs } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource, useRevisionResource } from "@/hooks/useResource";
import { useI18n } from "@/lib/i18n";
import type { RoutingApi } from "@/lib/routing";
import type { InstanceView, RouteGraph, RouteTrace, TraceStatus, TraceStep } from "@/types/routing";
import { GraphView, traceMarks } from "./GraphView";
import { classLabel } from "./labels";

/** One line per routing step, then the result. */
export function TraceSteps({ trace }: { trace: RouteTrace }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.traces;
  const line = (step: TraceStep): { text: string; tone: "ok" | "warn" | "err" | "neutral" } => {
    switch (step.step) {
      case "unknown_model":
        return step.rejected
          ? { text: t.rejectedModel(step.model), tone: "err" }
          : { text: t.unknownModel(step.model, step.preferred ?? "?"), tone: "neutral" };
      case "stage": {
        const skipped = (step.skipped ?? []).map((n) => n + 1).join(", ");
        return { text: t.stageStep(step.node, step.stage + 1) + (skipped ? ` · ${t.skipped(skipped)}` : ""), tone: "neutral" };
      }
      case "pool": {
        const why = t.decisions[step.decision] ?? step.decision;
        const others = (step.candidates ?? [])
          .filter((c) => c.node !== step.chosen)
          .map((c) => `${c.instance ?? c.node} ${t.candidate[c.status] ?? c.status}`)
          .join(", ");
        return { text: `${step.node}: ${why} → ${step.instance ?? step.chosen}${others ? ` (${others})` : ""}`, tone: "neutral" };
      }
      case "attempt":
        return step.outcome === "ok"
          ? { text: t.attemptOk(step.instance + (step.model ? ` (${step.model})` : ""), step.first_byte_ms ?? step.elapsed_ms), tone: "ok" }
          : { text: t.attemptFailed(step.instance, classLabel(m, step.error), step.elapsed_ms), tone: "err" };
      case "failover":
        return { text: t.failover(step.node, classLabel(m, step.error), step.to, t.via[step.via] ?? ""), tone: "warn" };
      case "spill":
        return { text: t.spill(step.instance, step.event, step.occurrences), tone: step.event.storage === "failed" ? "err" : "warn" };
      case "cooldown":
        return { text: t.cooldownStep(step.instance, classLabel(m, step.error)), tone: "warn" };
      case "online":
        return { text: t.onlineStep(step.instance, (step.offline ?? []).join(", "), step.waited_ms), tone: step.waited_ms > 0 ? "warn" : "neutral" };
      default:
        return { text: "…", tone: "neutral" };
    }
  };
  const status = t.status[trace.result.status] ?? trace.result.status;
  return (
    <div className="flex flex-col gap-2">
      <p className="m-0 text-[12.5px] text-fg-3">
        route:{trace.graph.id} · r{trace.graph.revision} · {t.source[trace.graph.source] ?? trace.graph.source}
        {trace.model ? ` · ${trace.model}` : ""}
      </p>
      <ol className="m-0 flex list-none flex-col gap-1.5 p-0">
        {trace.steps.map((step, i) => {
          const l = line(step);
          return (
            <li key={i} className="flex items-start gap-2 text-[12.5px] text-fg-2">
              <span className="mt-1.5">
                <Dot tone={l.tone} />
              </span>
              <span className="lg-num">{l.text}</span>
            </li>
          );
        })}
      </ol>
      <p className="m-0 text-[13px] font-medium text-fg">
        {t.resultLine(status, trace.result.instance ?? "—", trace.result.duration_ms)}
        {trace.result.error ? ` · ${classLabel(m, trace.result.error)}` : ""}
      </p>
    </div>
  );
}

const statusTone = (s: TraceStatus): "ok" | "err" | "accent" | "neutral" =>
  s === "ok" ? "ok" : s === "running" ? "accent" : s === "failed" || s === "rejected" ? "err" : "neutral";

/** The attempts of a trace, in order: `agy ✗ → anthropic`. */
function attemptsOf(trace: RouteTrace): string {
  return trace.steps
    .filter((s): s is Extract<TraceStep, { step: "attempt" }> => s.step === "attempt")
    .map((s) => (s.outcome === "ok" ? s.instance : `${s.instance} ✗`))
    .join(" → ");
}

export function TraceList({
  traces,
  onOpen,
  now,
}: {
  traces: readonly RouteTrace[];
  onOpen: (trace: RouteTrace) => void;
  now: number;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.traces;
  if (traces.length === 0) return <EmptyState title={t.empty} />;
  return (
    <div className="lg-table-wrap">
      <table className="lg-table">
        <thead>
          <tr>
            <th>{t.when}</th>
            <th>{t.session}</th>
            <th>{t.model}</th>
            <th>{t.graph}</th>
            <th>{t.path}</th>
            <th>{t.result}</th>
          </tr>
        </thead>
        <tbody>
          {traces.map((trace) => (
            <tr key={trace.id} className="cursor-pointer" onClick={() => onOpen(trace)}>
              <td className="lg-num whitespace-nowrap text-fg-3">{Math.max(0, Math.round((now - trace.started_ms) / 1000))}s</td>
              <td>
                <span className="inline-flex items-center gap-1.5">
                  <HarnessLogo id={trace.harness ?? null} size={14} />
                  <span className="lg-num">{trace.session ?? "—"}</span>
                </span>
              </td>
              <td className="lg-num">{trace.model ?? "—"}</td>
              <td className="lg-num">{trace.graph.id}</td>
              <td className="lg-num">{attemptsOf(trace)}</td>
              <td>
                <span className="inline-flex items-center gap-1.5">
                  <Dot tone={statusTone(trace.result.status)} />
                  {t.status[trace.result.status] ?? trace.result.status}
                </span>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Fetch the separate, optional capture only when the reader opens this tab. */
function TracePrompts({ task }: { task: string }): React.JSX.Element {
  const { client, baseUrl } = useGateway();
  const { m } = useI18n();
  const detail = useResource(() => client.contextCaptureDetail(task), `${baseUrl}|${client.demo}|trace-prompts|${task}`);
  if (detail.status === "loading") return <Loading label={m.context.sheet.loading} />;
  if (detail.status === "error") return <Note tone="err">{m.context.sheet.readFailed(detail.error ?? "")}</Note>;
  if (!detail.data) return <Note>{m.context.promptTrace.missing}</Note>;
  return <SystemPromptTrace detail={detail.data} />;
}

export function TraceSheet({
  trace,
  onClose,
  api,
  instances = [],
}: {
  trace: RouteTrace | null;
  onClose: () => void;
  /** With the API, the graph the request went through is drawn with its path. */
  api?: RoutingApi | null;
  instances?: readonly InstanceView[];
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.traces;
  const [graph, setGraph] = useState<RouteGraph | null>(null);
  const [promptTraceId, setPromptTraceId] = useState<string | null>(null);
  const showPrompts = Boolean(trace?.task && trace.id === promptTraceId);
  useEffect(() => setPromptTraceId(null), [trace?.id]);
  const graphId = trace?.graph.id;
  const revision = trace?.graph.revision;
  const named = !!graphId && !graphId.startsWith("instance:") && !trace?.graph.overlay;
  useEffect(() => {
    setGraph(null);
    if (!api || !named || !graphId || revision === undefined) return;
    let cancelled = false;
    api
      .revision(graphId, revision)
      .catch(() => api.graph(graphId))
      .then(
        (g) => !cancelled && setGraph(g),
        () => undefined,
      );
    return () => {
      cancelled = true;
    };
  }, [api, named, graphId, revision]);
  return (
    <Sheet open={trace !== null} onOpenChange={(o) => !o && onClose()} size={graph || showPrompts ? "wide" : undefined} title={<span className="lg-num">{trace?.id}</span>}>
      {trace && (
        <div className="flex flex-col gap-3">
          {trace.task && (
            <Tabs
              ariaLabel={t.title}
              value={showPrompts ? "prompts" : "route"}
              onChange={(tab) => setPromptTraceId(tab === "prompts" ? trace.id : null)}
              tabs={[
                { value: "route", label: m.context.promptTrace.route },
                { value: "prompts", label: m.context.promptTrace.title },
              ]}
            />
          )}
          {showPrompts && trace.task ? <TracePrompts key={trace.task} task={trace.task} /> : <TraceSteps trace={trace} />}
          {!showPrompts && graph && (
            <div className="flex flex-col gap-2">
              <h3 className="lg-section-title m-0">{t.graphView}</h3>
              <GraphView
                graph={graph}
                instances={instances}
                marks={traceMarks(trace, { candidate: t.candidate, skipped: t.skippedWhy, classLabel: (cls) => classLabel(m, cls) })}
              />
            </div>
          )}
          {!showPrompts && <div>
            <CopyButton value={() => JSON.stringify(trace, null, 2)} label={m.routing.traces.copyJson} />
          </div>}
        </div>
      )}
    </Sheet>
  );
}

export function TracesTab({ api, tick, now, selected, onSelect }: { api: RoutingApi; tick: number; now: number; selected: string | null; onSelect: (id: string | null) => void }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.traces;
  const [status, setStatus] = useState<"all" | "ok" | "failed" | "rejected">("all");
  const traces = useRevisionResource(() => api.traces({ status: status === "all" ? undefined : status, limit: 100 }), `traces:${status}`, tick);
  const open = selected ? (traces.data ?? []).find((x) => x.id === selected) ?? null : null;
  return (
    <section className="lg-card">
      <div className="lg-card-body flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="lg-section-title m-0">{t.title}</h2>
          <Segmented
            value={status}
            onChange={setStatus}
            ariaLabel={t.result}
            options={[
              { value: "all", label: t.filterAll },
              { value: "ok", label: t.status.ok },
              { value: "failed", label: t.status.failed },
              { value: "rejected", label: t.status.rejected },
            ]}
          />
        </div>
        <TraceList traces={traces.data ?? []} onOpen={(x) => onSelect(x.id)} now={now} />
      </div>
      <TraceSheet trace={open} onClose={() => onSelect(null)} api={api} />
    </section>
  );
}
