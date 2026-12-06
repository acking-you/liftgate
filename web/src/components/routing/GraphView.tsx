import type * as React from "react";
import { Fragment } from "react";
import { ArrowDown, GitBranch } from "lucide-react";
import { Dot } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { membersOf, stagesOf } from "@/lib/routing";
import { cn } from "@/lib/utils";
import type { InstanceView, RouteGraph, RouteNode, RouteTrace } from "@/types/routing";

export type MarkTone = "ok" | "err" | "warn" | "accent" | "neutral";

/** How a node looks in a read-only view: its tone and a word on why. */
export interface Mark {
  tone: MarkTone;
  note?: string;
}

/** The node a compiled id belongs to: itself, or the graph node it expands (`<node>:…`). */
function markOf(marks: Readonly<Record<string, Mark>>, id: string | undefined): Mark | undefined {
  if (!id) return undefined;
  if (marks[id]) return marks[id];
  const prefixed = Object.entries(marks).find(([k]) => k.startsWith(id + ":") || k.startsWith(id + "."));
  return prefixed?.[1];
}

function Leaf({ node, marks }: { node: RouteNode; marks: Readonly<Record<string, Mark>> }): React.JSX.Element {
  const mark = markOf(marks, node.id);
  const label = node.kind === "instance" ? node.instance : node.kind === "route" ? "route:" + (node.route ?? "") : node.id;
  const children = node.kind === "pool" || node.kind === "chain" ? [...(node.members ?? []), ...(node.stages ?? [])] : [];
  return (
    <span
      className={cn(
        "inline-flex flex-col gap-0.5 rounded-lg border border-line bg-surface px-2 py-1 text-[12px]",
        mark?.tone === "ok" && "border-ok",
        mark?.tone === "err" && "border-err",
        mark?.tone === "warn" && "border-warn",
        mark?.tone === "accent" && "border-accent ring-1 ring-accent",
        !mark && "opacity-70",
      )}
      title={mark?.note}
    >
      <span className="inline-flex items-center gap-1.5">
        {node.kind === "route" ? <GitBranch className="size-3 text-fg-3" aria-hidden="true" /> : <Dot tone={mark?.tone ?? "neutral"} />}
        <span className="lg-num text-fg">{label}</span>
      </span>
      {mark?.note && <span className="text-[11px] text-fg-3">{mark.note}</span>}
      {children.length > 0 && (
        <span className="flex flex-wrap gap-1">
          {children.map((c, i) => (
            <Leaf key={c.id ?? i} node={c} marks={marks} />
          ))}
        </span>
      )}
    </span>
  );
}

/** A graph, read only: stages top to bottom, members side by side, each marked as `marks` says. */
export function GraphView({
  graph,
  instances,
  marks,
  stageMarks = {},
}: {
  graph: RouteGraph;
  instances: readonly InstanceView[];
  marks: Readonly<Record<string, Mark>>;
  /** Stage index → mark (the stage a session is on, say). */
  stageMarks?: Readonly<Record<number, Mark>>;
}): React.JSX.Element {
  const { m } = useI18n();
  return (
    <ol className="m-0 flex list-none flex-col gap-1 p-0">
      {stagesOf(graph).map((stage, i) => {
        const members = stage.node.kind === "pool" ? membersOf(stage.node, instances).map((x) => x.node) : [stage.node];
        const mark = stageMarks[i];
        return (
          <Fragment key={stage.node.id ?? i}>
            {i > 0 && (
              <li className="flex items-center gap-1 pl-3 text-[11.5px] text-fg-4">
                <ArrowDown className="size-3" aria-hidden="true" />
              </li>
            )}
            <li className={cn("rounded-xl border border-line px-2.5 py-2", mark?.tone === "accent" && "border-accent")}>
              <p className="m-0 mb-1 text-[11.5px] text-fg-3">
                {m.routing.graph.stage(i + 1)}
                {mark?.note ? " · " + mark.note : ""}
              </p>
              <div className="flex flex-wrap gap-1.5">
                {members.map((n, j) => (
                  <Leaf key={n.id ?? j} node={n} marks={marks} />
                ))}
              </div>
            </li>
          </Fragment>
        );
      })}
    </ol>
  );
}

/** Marks of a trace: attempts green or red, chosen members, and why others were skipped. */
export function traceMarks(
  trace: RouteTrace,
  words: { candidate: Record<string, string>; skipped: (why: string) => string; classes: Record<string, string> },
): Record<string, Mark> {
  const marks: Record<string, Mark> = {};
  for (const step of trace.steps) {
    if (step.step === "pool") {
      for (const c of step.candidates ?? []) {
        if (c.node === step.chosen || marks[c.node]) continue;
        if (c.status !== "eligible") marks[c.node] = { tone: "neutral", note: words.skipped(words.candidate[c.status] ?? c.status) };
      }
    } else if (step.step === "attempt") {
      marks[step.node] =
        step.outcome === "ok"
          ? { tone: "ok" }
          : { tone: "err", note: step.error ? (words.classes[step.error] ?? step.error) : undefined };
    }
  }
  return marks;
}
