import type * as React from "react";
import { Fragment, useState } from "react";
import { ArrowDown, ChevronDown, ChevronRight, GitBranch, Replace } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Dot } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { childrenOf, fixedModel, type Member, nodeLabel, partlyCooling, remaining, statusOf, summarize } from "@/lib/routing";
import { cn } from "@/lib/utils";
import type { GraphSummary, InstanceView, RouteNode } from "@/types/routing";
import type { ProviderDriverKind } from "@/types/telemetry";

/** The nodes a draft adds, changes and moves, by id. */
export type Diffs = { added: Set<string>; changed: Set<string>; moved: Set<string> };

/** A badge for a node the draft adds, changes or moves. */
function DiffBadge({ id, diffs }: { id: string | undefined; diffs: Diffs | null }): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.routing.graph;
  if (!id || !diffs) return null;
  const label = diffs.added.has(id) ? t.diffAdded : diffs.changed.has(id) ? t.diffChanged : diffs.moved.has(id) ? t.diffMoved : null;
  if (!label) return null;
  return <span className="ml-auto rounded-md bg-accent/15 px-1.5 text-[10.5px] text-accent">{label}</span>;
}

/** What every card needs from the editor. */
export interface CardEnv {
  instances: readonly InstanceView[];
  graphs: readonly GraphSummary[];
  now: number;
  live: boolean;
  diffs: Diffs | null;
  selected: ReadonlySet<string>;
  expanded: ReadonlySet<string>;
  dragging: string | null;
  onSelect: (id: string, extend: boolean) => void;
  onOpen: (id: string) => void;
  onToggle: (id: string) => void;
  onDragStart: (id: string) => void;
  onDragEnd: () => void;
  onDropOn: (target: RouteNode) => void;
  onReplace: (node: RouteNode) => void;
}

function cardClass(selected: boolean, error: boolean, dragOver: boolean): string {
  return cn(
    "relative flex w-[200px] flex-col items-start gap-1 rounded-xl border border-line bg-surface px-3 py-2.5 text-left transition-shadow hover:shadow-sm",
    error && "border-err",
    selected && "border-accent ring-1 ring-accent",
    dragOver && "border-accent border-dashed",
  );
}

/** A member's place in a stage that picks in order: ①, ②, … */
function OrderBadge({ order }: { order: number | undefined }): React.JSX.Element | null {
  const { m } = useI18n();
  if (order === undefined) return null;
  return (
    <span
      className="lg-num absolute -top-2 -left-2 flex size-5 items-center justify-center rounded-full border border-line bg-raised text-[10.5px] font-semibold text-fg-2"
      title={m.routing.workspace.order(order)}
    >
      {order}
    </span>
  );
}

/**
 * A member's part of its stage's base weights, as a bar and a percentage. It is the configured
 * split, not traffic: the requested model, per-model weights and cooldowns decide what it gets.
 */
function ShareBar({ share }: { share: number | undefined }): React.JSX.Element | null {
  const { m } = useI18n();
  if (share === undefined) return null;
  const pct = Math.round(share * 100);
  return (
    <span className="mt-1 flex w-full items-center gap-2" title={m.routing.workspace.share(pct)}>
      <span className="h-1 flex-1 overflow-hidden rounded-full bg-sunken">
        <span className="block h-full rounded-full bg-accent-solid" style={{ width: `${pct}%` }} />
      </span>
      <span className="lg-num shrink-0 text-right text-[11px] text-fg-3">{m.routing.workspace.weightSplit(pct)}</span>
    </span>
  );
}

/**
 * One member: an instance, another graph in place, or a group (collapsed or open). `share` is
 * its part of the stage's base weights (stages that split by weight); `order` its place in a
 * stage that picks in order.
 */
export function MemberCard({
  member,
  env,
  share,
  order,
  limited = false,
}: {
  member: Member;
  env: CardEnv;
  share?: number;
  order?: number;
  /** Its pool limits how many accounts are online: say whether this one is. */
  limited?: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const node = member.node;
  const id = node.id ?? "";
  const [over, setOver] = useState(false);
  const selected = env.selected.has(id);
  const drag = {
    draggable: !member.auto && !!id,
    onDragStart: (e: React.DragEvent) => {
      e.dataTransfer.setData("text/plain", id);
      e.dataTransfer.effectAllowed = "move";
      env.onDragStart(id);
    },
    onDragEnd: () => env.onDragEnd(),
    onDragOver: (e: React.DragEvent) => {
      if (env.dragging && env.dragging !== id) {
        e.preventDefault();
        setOver(true);
      }
    },
    onDragLeave: () => setOver(false),
    onDrop: (e: React.DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setOver(false);
      env.onDropOn(node);
    },
  };
  const click = (e: React.MouseEvent): void => {
    // A card inside an open group is the one clicked, not the group around it.
    e.stopPropagation();
    if (e.shiftKey) env.onSelect(id, true);
    else env.onOpen(id);
  };

  if (node.kind === "route") {
    const summary = env.graphs.find((g) => g.id === node.route);
    return (
      <button type="button" {...drag} onClick={click} className={cardClass(selected, !summary, over)} aria-pressed={selected}>
        <OrderBadge order={order} />
        <span className="flex w-full items-center gap-2">
          <GitBranch className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
          <span className="truncate text-[13px] font-medium text-fg">{t.routeNode(summary?.name || node.route || "?")}</span>
          <DiffBadge id={id} diffs={env.diffs} />
        </span>
        <span className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
          <Dot tone={summary ? "ok" : "err"} />
          {summary ? t.routeSummary(summary.instances.length, summary.stages) : t.missingRoute}
        </span>
        <span className="lg-num text-[11.5px] text-fg-3">
          {"route:" + (node.route ?? "")}
          {(node.weight ?? 1) !== 1 ? " · w" + String(node.weight) : ""}
        </span>
        <ShareBar share={share} />
      </button>
    );
  }

  if (node.kind !== "instance") {
    const open = env.expanded.has(id);
    const children = childrenOf(node);
    const { instances, stages } = summarize(node);
    return (
      <div
        {...drag}
        onClick={click}
        className={cn(
          "relative flex w-[200px] flex-col gap-2 rounded-xl border border-dashed border-line bg-surface px-3 py-2.5",
          selected && "border-accent ring-1 ring-accent",
          over && "border-accent",
          open && "w-full",
        )}
        aria-pressed={selected}
        role="button"
        tabIndex={-1}
      >
        <OrderBadge order={order} />
        <span className="flex w-full items-center gap-2 text-[12px] text-fg-3">
          <button
            type="button"
            className="lg-btn"
            data-size="sm"
            data-variant="ghost"
            data-icon="true"
            title={open ? t.collapse : t.expand}
            onClick={(e) => {
              e.stopPropagation();
              env.onToggle(id);
            }}
          >
            {open ? <ChevronDown aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}
          </button>
          {(node.kind === "chain" ? t.chain : t.pool) + " · " + id}
          <DiffBadge id={id} diffs={env.diffs} />
        </span>
        {open ? (
          <div className={cn("flex flex-wrap gap-2", node.kind === "chain" && "flex-col")}>
            {children.map((child, i) => (
              <Fragment key={child.id ?? i}>
                {node.kind === "chain" && i > 0 && (
                  <span className="flex items-center gap-1 pl-2 text-[11.5px] text-fg-3">
                    <ArrowDown className="size-3" aria-hidden="true" />
                  </span>
                )}
                <MemberCard member={{ node: child, auto: false }} env={env} />
              </Fragment>
            ))}
          </div>
        ) : (
          <>
            <span className="text-[13px] font-medium text-fg">
              {stages > 1 ? t.routeSummary(instances, stages) : m.routing.overview.instances(instances)}
            </span>
            <span className="lg-num truncate text-[11.5px] text-fg-3">
              {children
                .map(nodeLabel)
                .filter(Boolean)
                .join(", ")}
            </span>
            <ShareBar share={share} />
          </>
        )}
      </div>
    );
  }

  const view = env.instances.find((i) => i.id === node.instance);
  const { status, until } = statusOf(node.instance, env.instances, env.now);
  const partly = status === "ready" ? partlyCooling(node, env.instances, env.now) : null;
  const tone = status === "ready" ? (partly ? "warn" : "ok") : status === "cooling" ? "warn" : "err";
  const label =
    status === "ready"
      ? t.ready
      : status === "cooling"
        ? t.cooling(remaining(until ?? env.now, env.now))
        : status === "missing"
          ? t.unknownInstance
          : t.unavailable;
  const weight = node.weight ?? 1;
  const flight = view?.in_flight ?? 0;
  const fixed = fixedModel(node.models);
  const presence = limited && view?.local_cli ? " · " + (view.presence === "offline" ? t.offline : t.online) : "";
  return (
    <div {...drag} className="relative" onClick={click} role="button" tabIndex={-1} aria-pressed={selected}>
      <div className={cardClass(selected, status === "missing", over)}>
        <OrderBadge order={order} />
        <span className="flex w-full items-center gap-2">
          {view ? <ProviderLogo provider={{ id: view.id, driver: view.driver as ProviderDriverKind }} size={18} /> : null}
          <span className="lg-num truncate text-[13px] font-medium text-fg">{node.instance}</span>
          {member.auto && <span className="ml-auto text-[11px] text-fg-4">{t.auto_}</span>}
          <DiffBadge id={id} diffs={env.diffs} />
        </span>
        <span className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
          <Dot tone={tone} live={env.live && flight > 0} />
          {label}
          {presence}
          {env.live && flight > 0 ? " · " + t.inFlight(flight) : ""}
        </span>
        <span className="lg-num text-[11.5px] text-fg-3">
          {fixed ? <span className="[overflow-wrap:anywhere]">{t.always(fixed)}</span> : view ? t.models(view.models) : ""}
          {weight !== 1 ? " · w" + String(weight) : ""}
          {!fixed && node.models?.map?.["*"] ? <span className="whitespace-nowrap">{" · * → " + node.models.map["*"]}</span> : ""}
        </span>
        {partly && <span className="text-[11.5px] text-warn">{t.partlyCooling(partly.what, remaining(partly.until, env.now))}</span>}
        {status === "missing" && !member.auto && (
          <button
            type="button"
            className="lg-link mt-0.5 inline-flex items-center gap-1 text-[11.5px]"
            onClick={(e) => {
              e.stopPropagation();
              env.onReplace(node);
            }}
          >
            <Replace className="size-3" aria-hidden="true" /> {t.replace}
          </button>
        )}
        <ShareBar share={share} />
      </div>
    </div>
  );
}
