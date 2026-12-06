import type * as React from "react";
import { Fragment, useEffect, useMemo, useState } from "react";
import {
  Activity,
  ArrowDown,
  BookmarkPlus,
  ClipboardPaste,
  Copy,
  CopyPlus,
  FlaskConical,
  Grid3x3,
  Plus,
  Scissors,
  Settings2,
  Trash2,
} from "lucide-react";
import { Sheet } from "@/components/ui/dialog";
import { Note } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import {
  addMembersOps,
  addStageNodeOps,
  draftGraph,
  type DropHow,
  dropOnStageOps,
  dropOps,
  fragmentOf,
  graphInstances,
  gridOf,
  locate,
  type Member,
  moveOps,
  neighbor,
  type NodeTarget,
  parseFragment,
  removeOps,
  type RoutingApi,
  stageMembers,
  stagesOf,
  withoutIds,
} from "@/lib/routing";
import { cn } from "@/lib/utils";
import type {
  FailureStats,
  Fragment as RouteFragment,
  GraphDiff,
  GraphSummary,
  InstanceView,
  Op,
  OpEffectView,
  RouteGraph,
  RouteNode,
  RouteTrace,
} from "@/types/routing";
import { DraftBar, Issues } from "./Changes";
import { Coverage, type CoverageColumn } from "./Coverage";
import type { Draft } from "./draft";
import { AddPicker } from "./editor/AddPicker";
import { type CardEnv, type Diffs, MemberCard } from "./editor/MemberCard";
import { DropMenu, SaveFragmentModal, SimulateModal } from "./editor/modals";
import { NodeSheet } from "./editor/NodeSheet";
import { useWhenLabel, WhenModal } from "./editor/WhenModal";
import { routingHash } from "./nav";
import { TraceSheet } from "./Traces";

export { useWhenLabel, WhenModal };

const go = (hash: string): void => {
  window.location.hash = hash;
};

/**
 * One route graph: its stages top to bottom (a chain falls back from one to the next), each a
 * row of members side by side. The graph in effect is never edited: the first edit opens a
 * draft, and nothing takes effect until the draft is committed. Cards can be selected with the
 * arrow keys (⇧-click adds to the selection), dragged onto one another to group them or into a
 * stage to move them, copied, cut and pasted; groups open in place.
 */
export function GraphEditor({
  api,
  graph: live,
  draft,
  instances,
  now,
  graphs = [],
  sessionScope = false,
}: {
  api: RoutingApi;
  graph: RouteGraph;
  draft: Draft;
  instances: readonly InstanceView[];
  now: number;
  /** Every graph, for graph members and the add dialog. */
  graphs?: readonly GraphSummary[];
  /** The graph is a session's own (its draft is a session changeset). */
  sessionScope?: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const whenLabel = useWhenLabel();
  const graph = draftGraph(draft.view, live.id) ?? live;
  const stages = useMemo(() => stagesOf(graph), [graph]);
  const [selected, setSelected] = useState<string[]>([]);
  const [sheetOpen, setSheetOpen] = useState(false);
  // What the add dialog adds to: a stage, a new stage below (neither), or the card it replaces.
  const [picker, setPicker] = useState<{ stage: RouteNode | null; replace: RouteNode | null } | null>(null);
  const [whenFor, setWhenFor] = useState<{ node: RouteNode; field: "when" | "failover"; stage: number } | null>(null);
  const [stats, setStats] = useState<FailureStats | null>(null);
  const [simulate, setSimulate] = useState(false);
  const [commitOpen, setCommitOpen] = useState(false);
  const [flash, setFlash] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [dragging, setDragging] = useState<string | null>(null);
  const [dropOn, setDropOn] = useState<RouteNode | null>(null);
  const [liveOn, setLiveOn] = useState(false);
  const [failovers, setFailovers] = useState<RouteTrace[]>([]);
  const [openTrace, setOpenTrace] = useState<RouteTrace | null>(null);
  const [coverageOpen, setCoverageOpen] = useState(false);
  const [saveFrag, setSaveFrag] = useState<RouteNode[] | null>(null);
  const [diffs, setDiffs] = useState<Diffs | null>(null);
  // The edit whose dropped settings were dismissed.
  const [dismissedEffects, setDismissedEffects] = useState<OpEffectView[] | null>(null);
  const route = graph.id;
  const edit = (ops: Op[]): Promise<boolean> => draft.edit(ops);
  const primary = selected[selected.length - 1] ?? null;

  // Every member, explicit or automatic, by its id, with the stage it shows in.
  const members = useMemo(() => {
    const out = new Map<string, { member: Member; stage: RouteNode }>();
    for (const s of stages) {
      for (const member of stageMembers(s.node, instances)) out.set(member.node.id ?? "", { member, stage: s.node });
    }
    return out;
  }, [stages, instances]);

  const targetOf = (id: string | null): NodeTarget | null => {
    if (!id) return null;
    const hit = members.get(id);
    if (hit) return { node: hit.member.node, auto: hit.member.auto ? { pool: hit.stage } : null, isRoot: graph.root.id === id };
    const found = locate(graph, id);
    return found ? { node: found.node, auto: null, isRoot: found.parent === null } : null;
  };
  const target = targetOf(primary);
  const chosen = selected.map(targetOf).filter((x): x is NodeTarget => x !== null && !x.auto);

  // What the draft changes in this graph, as badges on the cards.
  const draftId = draft.view?.id;
  const version = draft.view?.version;
  useEffect(() => {
    if (!draftId) {
      setDiffs(null);
      return;
    }
    let cancelled = false;
    api.diff(draftId).then(
      (d) => {
        if (cancelled) return;
        const g: GraphDiff | undefined = d.graph ?? d.config?.graphs?.find((x) => x.route === graph.id);
        setDiffs(
          g
            ? {
                added: new Set(g.added ?? []),
                changed: new Set((g.changed ?? []).map((c) => c.node)),
                moved: new Set(g.moved ?? []),
              }
            : null,
        );
      },
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, [api, draftId, version, graph.id]);

  // Settings the last edit dropped (a condition pasted beside, say): say so, with an undo, until dismissed.
  const droppedList = draft.lastEffects.flatMap((e) => e.dropped ?? []);
  const dropped = droppedList.length > 0 && dismissedEffects !== draft.lastEffects ? t.dropped(droppedList.join(", ")) : null;
  const dismissDropped = (): void => setDismissedEffects(draft.lastEffects);

  // Live overlay: failovers of this graph as they happen.
  useEffect(() => {
    if (!liveOn) return;
    return api.traceStream((trace) => {
      if (trace.graph.id !== graph.id || !trace.steps.some((s) => s.step === "failover")) return;
      setFailovers((all) => [trace, ...all.filter((x) => Date.now() - x.started_ms < 60_000)].slice(0, 50));
    });
  }, [api, liveOn, graph.id]);

  // The condition editor shows how often its classes failed lately.
  useEffect(() => {
    if (!whenFor || sessionScope) return;
    api.failureStats(graph.id).then(setStats, () => setStats(null));
  }, [api, whenFor, graph.id, sessionScope]);

  const select = (id: string, extend: boolean): void => {
    setSelected((all) => (extend ? (all.includes(id) ? all.filter((x) => x !== id) : [...all, id]) : [id]));
  };
  const openNode = (id: string): void => {
    setSelected([id]);
    setSheetOpen(true);
  };

  // The selected nodes as a fragment; a paste gives them new ids.
  const chosenFragment = (): RouteFragment => fragmentOf(withoutIds(chosen.map((x) => x.node)));

  const copy = async (): Promise<void> => {
    if (chosen.length === 0) return;
    await navigator.clipboard.writeText(JSON.stringify(chosenFragment(), null, 2));
    setFlash(t.copied);
  };

  const removeSelected = async (): Promise<void> => {
    const ops = removeOps(graph, selected.map(targetOf).filter((x): x is NodeTarget => x !== null));
    if (ops.length > 0) await edit(ops);
    setSelected([]);
  };

  const paste = async (axis: "horizontal" | "vertical"): Promise<void> => {
    const text = await navigator.clipboard.readText().catch(() => "");
    const fragment = parseFragment(text);
    if (!fragment) {
      setFlash(t.pasteFailed);
      return;
    }
    const explicit = target && !target.auto ? target.node.id : undefined;
    const at = explicit ?? stages[stages.length - 1]?.node.id;
    await edit([{ op: "paste", route, fragment, at, axis: explicit || axis === "vertical" ? axis : "inside" }]);
  };

  const duplicate = async (): Promise<void> => {
    if (chosen.length === 0 || !target?.node.id || target.auto) return;
    await edit([{ op: "paste", route, fragment: chosenFragment(), at: target.node.id, axis: "horizontal" }]);
  };

  // A dragged card dropped on another: group them, or move it there.
  const dropChoose = async (how: DropHow): Promise<void> => {
    const moving = dragging;
    const onto = dropOn?.id;
    setDropOn(null);
    setDragging(null);
    if (moving && onto) await edit(dropOps(graph, moving, onto, how));
  };

  // A card dropped on a stage moves into it (a stage that is one node becomes a pool first).
  const dropOnStage = async (stage: RouteNode): Promise<void> => {
    const moving = dragging;
    setDragging(null);
    if (moving) await edit(dropOnStageOps(graph, moving, stage));
  };

  const onKeyDown = (e: React.KeyboardEvent): void => {
    if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLSelectElement) return;
    const mod = e.metaKey || e.ctrlKey;
    const key = e.key.toLowerCase();
    const arrows: Record<string, "left" | "right" | "up" | "down"> = {
      arrowleft: "left",
      arrowright: "right",
      arrowup: "up",
      arrowdown: "down",
    };
    const dir = arrows[key];
    if (dir && !mod) {
      e.preventDefault();
      const next = neighbor(gridOf(graph, instances), primary, dir);
      if (next) setSelected([next]);
    } else if (mod && key === "c") {
      e.preventDefault();
      void copy();
    } else if (mod && key === "x") {
      e.preventDefault();
      void copy().then(removeSelected);
    } else if (mod && key === "v") {
      e.preventDefault();
      void paste(e.shiftKey ? "vertical" : "horizontal");
    } else if (mod && key === "d") {
      e.preventDefault();
      void duplicate();
    } else if (mod && key === "z") {
      e.preventDefault();
      void (e.shiftKey ? draft.redo() : draft.undo());
    } else if (mod && e.key === "Enter") {
      e.preventDefault();
      if (draft.view) setCommitOpen(true);
    } else if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      void removeSelected();
    } else if (e.key === "Enter" && primary) {
      setSheetOpen(true);
    } else if (e.key === "Escape") {
      setSelected([]);
    }
  };

  const env: CardEnv = {
    instances,
    graphs,
    now,
    live: liveOn,
    diffs,
    selected: new Set(selected),
    expanded,
    dragging,
    onSelect: select,
    onOpen: openNode,
    onToggle: (id) =>
      setExpanded((all) => {
        const next = new Set(all);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        return next;
      }),
    onDragStart: setDragging,
    onDragEnd: () => setDragging(null),
    onDropOn: (onto) => {
      if (dragging && onto.id && onto.id !== dragging) setDropOn(onto);
    },
    onReplace: (node) => setPicker({ stage: null, replace: node }),
  };

  // The whole graph's coverage, an instance per column.
  const graphColumns: CoverageColumn[] = useMemo(
    () => graphInstances(graph, instances).map(({ id, node }) => ({ id, label: id, node })),
    [graph, instances],
  );

  const recentFor = (stageId: string | undefined): RouteTrace[] =>
    stageId
      ? failovers.filter((tr) => tr.steps.some((s) => s.step === "failover" && s.to === stageId && s.via === "chain"))
      : [];

  // The add dialog: into a stage, as a new stage below, or in place of a card.
  const pickStage = picker?.stage ?? null;
  const pickReplace = picker?.replace ?? null;
  const pickPresent = new Set(
    pickStage ? stageMembers(pickStage, instances).flatMap((mm) => (mm.node.instance ? [mm.node.instance] : [])) : [],
  );
  const pickInstances = (ids: string[]): void => {
    if (pickReplace) {
      const next = ids[0];
      if (pickReplace.id && next) void edit([{ op: "update", route, node: pickReplace.id, set: { instance: next } }]);
    } else if (pickStage) {
      void edit(addMembersOps(graph, pickStage, ids));
    } else {
      const stage: RouteNode = { kind: "pool", select: "priority", members: ids.map((instance) => ({ kind: "instance", instance })) };
      void edit(addStageNodeOps(graph, stage, { errors: ["quota_exhausted"] }));
    }
  };
  const pickGraph = (id: string): void => {
    const node: RouteNode = { kind: "route", route: id };
    if (!pickStage) void edit(addStageNodeOps(graph, node, { errors: ["quota_exhausted"] }));
    else if (pickStage.kind === "pool" && pickStage.id) void edit([{ op: "add", route, parent: pickStage.id, node }]);
    else void edit([{ op: "paste", route, fragment: fragmentOf([node]), at: pickStage.id, axis: "horizontal" }]);
  };
  const pickFragment = (name: string): void => {
    const at = pickStage ? pickStage.id : stages[stages.length - 1]?.node.id;
    const axis = !pickStage ? "vertical" : pickStage.kind === "pool" ? "inside" : "horizontal";
    void edit([{ op: "paste", route, library: name, at, axis }]);
  };

  return (
    <div className="flex flex-col gap-3 outline-none" tabIndex={0} onKeyDown={onKeyDown}>
      <DraftBar draft={draft} api={api} commitOpen={commitOpen} onCommitOpenChange={setCommitOpen} />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="m-0 text-[11.5px] text-fg-4">{t.keys}</p>
        <div className="flex flex-wrap gap-1.5">
          {selected.length > 1 && <span className="self-center text-[12px] text-fg-3">{t.selected(selected.length)}</span>}
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={chosen.length === 0} onClick={() => void copy()}>
            <Copy aria-hidden="true" /> {t.copy}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={chosen.length === 0} onClick={() => void copy().then(removeSelected)}>
            <Scissors aria-hidden="true" /> {t.cut}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => void paste("horizontal")}>
            <ClipboardPaste aria-hidden="true" /> {t.paste}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => void paste("vertical")}>
            {t.pasteBelow}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={chosen.length === 0} onClick={() => void duplicate()}>
            <CopyPlus aria-hidden="true" /> {t.duplicate}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={chosen.length === 0} onClick={() => setSaveFrag(chosen.map((x) => x.node))}>
            <BookmarkPlus aria-hidden="true" /> {t.saveFragment}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => setCoverageOpen(true)}>
            <Grid3x3 aria-hidden="true" /> {t.coverage}
          </button>
          <button
            type="button"
            className="lg-btn"
            data-size="sm"
            data-variant={liveOn ? "primary" : "ghost"}
            aria-pressed={liveOn}
            onClick={() => setLiveOn((v) => !v)}
          >
            <Activity aria-hidden="true" /> {t.liveOverlay}
          </button>
          <button type="button" className="lg-btn" data-size="sm" onClick={() => setSimulate(true)}>
            <FlaskConical aria-hidden="true" /> {t.simulate}
          </button>
        </div>
      </div>
      {flash && (
        <p className="m-0 text-[12.5px] text-fg-2" role="status" onAnimationEnd={() => setFlash(null)}>
          {flash}
        </p>
      )}
      {dropped && (
        <div className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-surface px-3 py-2 text-[12.5px] text-fg-2" role="status">
          {dropped}
          <button
            type="button"
            className="lg-link text-[12.5px]"
            onClick={() => {
              dismissDropped();
              void draft.undo();
            }}
          >
            {t.undo}
          </button>
          <button type="button" className="lg-link ml-auto text-[12.5px] text-fg-3" onClick={dismissDropped}>
            {m.routing.overview.dismiss}
          </button>
        </div>
      )}
      {draft.error && <Note tone="err">{draft.error}</Note>}
      {draft.view && <Issues report={draft.view.report} />}

      <ol className="m-0 flex list-none flex-col gap-0 p-0">
        {stages.map((stage, i) => {
          const pool = stage.node;
          const list = stageMembers(pool, instances);
          const recent = recentFor(pool.id);
          return (
            <Fragment key={stage.node.id ?? i}>
              {i > 0 && (
                <li className="flex flex-wrap items-center gap-2 py-2 pl-6">
                  <button
                    type="button"
                    className="flex items-center gap-2 rounded-lg px-2 py-1 text-[12px] text-fg-3 hover:bg-surface-2"
                    onClick={() => setWhenFor({ node: stage.node, field: "when", stage: i })}
                    title={t.when}
                  >
                    <ArrowDown className="size-3.5" aria-hidden="true" />
                    <span className="border-b border-dashed border-line">{whenLabel(stage.when)}</span>
                  </button>
                  {liveOn && recent.length > 0 && (
                    <button type="button" className="lg-link animate-pulse text-[12px] text-warn" onClick={() => setOpenTrace(recent[0] ?? null)}>
                      {t.failoverFlash(recent.length)}
                    </button>
                  )}
                </li>
              )}
              <li
                className={cn("rounded-2xl border border-line bg-surface-2/40 p-3", dragging && "border-dashed")}
                onDragOver={(e) => {
                  if (dragging) e.preventDefault();
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  void dropOnStage(pool);
                }}
              >
                <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                  <p className="m-0 text-[12.5px] text-fg-2">
                    <span className="font-medium text-fg">{t.stage(i + 1)}</span>
                    {pool.kind === "pool" && (
                      <>
                        {" · "}
                        {t.pool} · {m.routing.select[pool.select ?? "weighted"]} · {m.routing.stick[pool.stick ?? "session"]}
                        {pool.auto_members && " · " + t.auto}
                      </>
                    )}
                    {pool.failover && <span className="text-fg-3">{" · " + t.failover(whenLabel(pool.failover))}</span>}
                  </p>
                  <div className="flex gap-1">
                    {pool.kind !== "instance" && (
                      <button
                        type="button"
                        className="lg-btn"
                        data-size="sm"
                        data-variant="ghost"
                        data-icon="true"
                        title={m.routing.node.poolTitle}
                        onClick={() => openNode(pool.id ?? "")}
                      >
                        <Settings2 aria-hidden="true" />
                      </button>
                    )}
                    {stages.length > 1 && (
                      <button
                        type="button"
                        className="lg-btn"
                        data-size="sm"
                        data-variant="ghost"
                        data-icon="true"
                        title={t.removeStage}
                        onClick={() => pool.id && void edit([{ op: "remove", route, node: pool.id }])}
                      >
                        <Trash2 aria-hidden="true" />
                      </button>
                    )}
                  </div>
                </div>
                <div className="flex flex-wrap gap-2">
                  {list.length === 0 && <p className="m-0 py-2 text-[12.5px] text-fg-3">{t.empty}</p>}
                  {list.map((mem) => (
                    <MemberCard key={mem.node.id} member={mem} env={env} />
                  ))}
                  <button
                    type="button"
                    className="flex min-h-16 min-w-24 items-center justify-center gap-1 rounded-xl border border-dashed border-line px-3 text-[12.5px] text-fg-3 hover:text-fg"
                    onClick={() => setPicker({ stage: pool, replace: null })}
                    title={t.addMember}
                    aria-label={t.addMember}
                  >
                    <Plus className="size-4" aria-hidden="true" />
                  </button>
                </div>
              </li>
            </Fragment>
          );
        })}
      </ol>
      <button
        type="button"
        className={cn("lg-btn self-start", dragging && "border-dashed")}
        onClick={() => setPicker({ stage: null, replace: null })}
        onDragOver={(e) => {
          if (dragging) e.preventDefault();
        }}
        onDrop={(e) => {
          e.preventDefault();
          const moving = dragging;
          setDragging(null);
          if (moving) void edit(moveOps(graph, moving, null));
        }}
      >
        <Plus aria-hidden="true" /> {dragging ? t.newStage : t.addStage}
      </button>
      <AddPicker
        open={picker !== null}
        onOpenChange={(o) => !o && setPicker(null)}
        api={api}
        instances={instances}
        graphs={graphs}
        current={graph.id}
        present={pickPresent}
        replace={pickReplace !== null}
        onPick={pickInstances}
        onGraph={pickGraph}
        onFragment={pickFragment}
      />
      {whenFor && (
        <WhenModal
          open
          onOpenChange={(o) => !o && setWhenFor(null)}
          title={whenFor.field === "when" ? m.routing.whenEditor.title(whenFor.stage + 1) : m.routing.whenEditor.failoverTitle}
          initial={whenFor.field === "when" ? whenFor.node.when : whenFor.node.failover}
          required={whenFor.field === "when"}
          stats={sessionScope ? null : stats}
          onViewTraces={() => go(routingHash("traces"))}
          onApply={(when) => {
            if (whenFor.node.id) void edit([{ op: "update", route, node: whenFor.node.id, set: { [whenFor.field]: when } }]);
          }}
          onRemove={
            whenFor.field === "failover" && whenFor.node.failover
              ? () => {
                  if (whenFor.node.id) void edit([{ op: "update", route, node: whenFor.node.id, clear: ["failover"] }]);
                }
              : undefined
          }
        />
      )}
      <NodeSheet
        open={sheetOpen && target !== null}
        onOpenChange={setSheetOpen}
        api={api}
        draft={draft}
        graph={graph}
        graphs={graphs}
        instances={instances}
        sessionScope={sessionScope}
        target={target}
        onEdit={edit}
        onEditFailover={(pool) => {
          setSheetOpen(false);
          setWhenFor({ node: pool, field: "failover", stage: 0 });
        }}
        onSaveFragment={(node) => {
          setSheetOpen(false);
          setSaveFrag([node]);
        }}
        onOpenGraph={(id) => go(routingHash("graphs", id))}
      />
      <DropMenu open={dropOn !== null} onOpenChange={(o) => !o && (setDropOn(null), setDragging(null))} target={dropOn} onChoose={(how) => void dropChoose(how)} />
      <SaveFragmentModal open={saveFrag !== null} onOpenChange={(o) => !o && setSaveFrag(null)} api={api} nodes={saveFrag ?? []} onSaved={setFlash} />
      <Sheet open={coverageOpen} onOpenChange={setCoverageOpen} size="wide" title={t.coverage}>
        <Coverage api={api} draft={draft} graph={graph} columns={graphColumns} by="instance" sessionScope={sessionScope} onEdit={edit} />
      </Sheet>
      <TraceSheet trace={openTrace} onClose={() => setOpenTrace(null)} api={api} instances={instances} />
      <SimulateModal open={simulate} onOpenChange={setSimulate} api={api} draftId={draft.view?.id} graph={graph} instances={instances} />
    </div>
  );
}
