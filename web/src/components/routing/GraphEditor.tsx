import type * as React from "react";
import { Fragment, useEffect, useMemo, useState } from "react";
import {
  ArrowDown,
  BookmarkPlus,
  ClipboardPaste,
  Copy,
  CopyPlus,
  CornerDownLeft,
  Grid3x3,
  Keyboard,
  ListOrdered,
  LogIn,
  Plus,
  Scissors,
  Settings2,
  Split,
  Users,
  Trash2,
  X,
} from "lucide-react";
import { Sheet } from "@/components/ui/dialog";
import { Note, Segmented } from "@/components/ui";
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
  memberNode,
  moveOps,
  neighbor,
  type NewMember,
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
  Issue,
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

type InspectorTab = "node" | "settings" | "groups" | "issues";

/** A starting point an empty graph offers. */
type Template = "single" | "weighted" | "fallback" | "accounts";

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
  inspector: layout = "sheet",
  title,
  actions,
  settings,
  groups,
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
  /** Where a node's settings show: a side panel always beside the canvas, or a sheet on demand. */
  inspector?: "panel" | "sheet";
  /** The canvas header's left side: the graph's name and what uses it. */
  title?: React.ReactNode;
  /** More buttons at the end of the canvas header. */
  actions?: React.ReactNode;
  /** The graph's own settings, as a tab of the side panel. */
  settings?: React.ReactNode;
  /** The graph's model groups, as a tab of the side panel. */
  groups?: React.ReactNode;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const w = m.routing.workspace;
  const panel = layout === "panel";
  const whenLabel = useWhenLabel();
  const graph = draftGraph(draft.view, live.id) ?? live;
  const stages = useMemo(() => stagesOf(graph), [graph]);
  const [selected, setSelected] = useState<string[]>([]);
  const [sheetOpen, setSheetOpen] = useState(false);
  // What the add dialog adds to: a stage, a new stage below (neither), or the card it replaces.
  const [picker, setPicker] = useState<{ stage: RouteNode | null; replace: RouteNode | null; template?: Template } | null>(null);
  const [whenFor, setWhenFor] = useState<{ node: RouteNode; field: "when" | "failover"; stage: number } | null>(null);
  const [stats, setStats] = useState<FailureStats | null>(null);
  const [simulate, setSimulate] = useState(false);
  const [commitOpen, setCommitOpen] = useState(false);
  const [flash, setFlash] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [dragging, setDragging] = useState<string | null>(null);
  const [dropOn, setDropOn] = useState<RouteNode | null>(null);
  const [mode, setMode] = useState<"edit" | "live">("edit");
  const liveOn = mode === "live";
  const [inspector, setInspector] = useState<InspectorTab>("node");
  const [keysOpen, setKeysOpen] = useState(false);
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

  // A retained trace can also arrive live. Count each failover only once.
  useEffect(() => {
    if (!liveOn) return;
    return api.traceStream(route, (traces) => {
      const matches = traces.filter((tr) => tr.graph.id === route && tr.steps.some((s) => s.step === "failover"));
      if (!matches.length) return;
      setFailovers((previous) => {
        const byId = new Map(previous.filter((tr) => tr.graph.id === route).map((tr) => [tr.id, tr]));
        for (const trace of matches) byId.set(trace.id, trace);
        return [...byId.values()].sort((a, b) => b.started_ms - a.started_ms).slice(0, 50);
      });
    });
  }, [api, liveOn, route]);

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
    if (panel) setInspector("node");
    else setSheetOpen(true);
  };
  // An issue that names a node in this graph selects it; one in another graph (the draft can
  // change several) opens that graph, where node ids may repeat ours.
  const issueHere = (issue: Issue): boolean => !issue.route || issue.route === graph.id;
  const pickable = (issue: Issue): boolean => (issueHere(issue) ? !!issue.node && targetOf(issue.node) !== null : panel && !!issue.route);
  const pickIssue = (issue: Issue): void => {
    if (!issueHere(issue)) {
      if (panel && issue.route) go(routingHash("graphs", issue.route));
    } else if (issue.node && targetOf(issue.node)) openNode(issue.node);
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
    // Keys pressed in a dialog (commit, discard, a sheet) reach here through React, not through the page.
    if (!(e.target instanceof Node) || !e.currentTarget.contains(e.target)) return;
    // The header's buttons and menus keep their own keys (Delete there never removes cards); the
    // editor's other shortcuts still work from them.
    const inHeader = e.target instanceof Element && e.target.closest("[data-editor-header]") !== null;
    if (inHeader && ["Backspace", "Delete", "Enter", "Escape", " ", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) return;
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
      if (panel) setInspector("node");
      else setSheetOpen(true);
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
      ? failovers.filter((tr) =>
          tr.graph.id === route && now - tr.started_ms < 60_000 &&
          tr.steps.some((s) => s.step === "failover" && s.to === stageId && s.via === "chain"),
        )
      : [];

  // The add dialog: into a stage, as a new stage below, or in place of a card.
  const pickStage = picker?.stage ?? null;
  const pickReplace = picker?.replace ?? null;
  const pickPresent = new Set(
    pickStage ? stageMembers(pickStage, instances).flatMap((mm) => (mm.node.instance ? [mm.node.instance] : [])) : [],
  );
  // What an empty graph's starting point sets on the stage, applied with the instances added to it
  // (a starting point offers instances only; graphs and fragments come from the "other" entry).
  const setupOps = (stage: RouteNode, maxOnline?: number): Op[] => {
    const template = picker?.template;
    const set: Record<string, unknown> = {};
    const select = template === "weighted" ? "weighted" : template === "fallback" || template === "accounts" ? "priority" : null;
    if (select && (stage.select ?? "weighted") !== select) set.select = select;
    if (template === "fallback" && !stage.failover) set.failover = { errors: ["quota_exhausted", "rate_limited"] };
    if (template === "accounts") {
      if (!stage.failover) set.failover = { errors: ["quota_exhausted"] };
      if (maxOnline) set.max_online = maxOnline;
    }
    return stage.id && Object.keys(set).length > 0 ? [{ op: "update", route, node: stage.id, set }] : [];
  };
  const pickInstances = (picked: NewMember[], maxOnline?: number): void => {
    if (pickReplace) {
      const next = picked[0];
      if (pickReplace.id && next) void edit([{ op: "update", route, node: pickReplace.id, set: { instance: next.instance } }]);
    } else if (pickStage) {
      void edit([...setupOps(pickStage, maxOnline), ...addMembersOps(graph, pickStage, picked)]);
    } else {
      const stage: RouteNode = { kind: "pool", select: "priority", members: picked.map(memberNode) };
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

  // How each member of a stage shares it: a part of the base weights (by weight) or a place in line (in order).
  const shareOf = (pool: RouteNode, list: readonly Member[]): { share: Map<string, number>; order: Map<string, number> } => {
    const share = new Map<string, number>();
    const order = new Map<string, number>();
    if (pool.kind !== "pool" || list.length < 2) return { share, order };
    const policy = pool.select ?? "weighted";
    if (policy === "weighted") {
      const total = list.reduce((sum, mem) => sum + Math.max(0, mem.node.weight ?? 1), 0);
      if (total > 0) for (const mem of list) share.set(mem.node.id ?? "", Math.max(0, mem.node.weight ?? 1) / total);
    } else if (policy === "priority") {
      list.forEach((mem, n) => order.set(mem.node.id ?? "", n + 1));
    }
    return { share, order };
  };

  const errors = draft.view?.report.errors.length ?? 0;
  // The root cannot go, nor can an automatic member: Delete waits for something it can remove.
  const removable = removeOps(graph, selected.map(targetOf).filter((x): x is NodeTarget => x !== null)).length > 0;
  const issueCount = errors + (draft.view?.report.warnings.length ?? 0);
  const first = stages[0]?.node;
  // A pool that adds every available instance is never empty, even before any is available.
  const empty = stages.length === 1 && first?.kind === "pool" && !first.auto_members && stageMembers(first, instances).length === 0;
  // A starting point for an empty graph opens the add dialog on the first stage; how the stage
  // picks is set together with what is added, so closing the dialog changes nothing. Primary
  // and fallback also moves a request on to the next member when quota runs out or it is rate
  // limited: picking in order alone only chooses before the request is sent.
  const startWith = (template: Template): void => {
    if (first) setPicker({ stage: first, replace: null, template });
  };

  const canvas = (
    <section className="lg-card min-w-0 outline-none focus-visible:ring-1 focus-visible:ring-accent" tabIndex={0} onKeyDown={onKeyDown} aria-label={graph.name || graph.id}>
      <div className="flex flex-wrap items-start justify-between gap-3 border-b border-line px-4 py-3" data-editor-header>
        <div className="min-w-0 flex-1">{title}</div>
        <div className="flex flex-wrap items-center gap-1.5">
          <Segmented
            value={mode}
            onChange={(v) => (v === "simulate" ? setSimulate(true) : setMode(v))}
            ariaLabel={w.modes}
            options={[
              { value: "edit", label: w.edit },
              { value: "live", label: w.live },
              { value: "simulate", label: w.simulate },
            ]}
          />
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => setCoverageOpen(true)}>
            <Grid3x3 aria-hidden="true" /> {t.coverage}
          </button>
          {actions}
        </div>
      </div>

      <div className="flex flex-col gap-3 px-4 py-4">
        {liveOn && <p className="m-0 text-[12px] text-fg-3">{w.liveHint}</p>}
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
        {!panel && draft.view && <Issues report={draft.view.report} onPick={pickIssue} pickable={pickable} />}

        {empty ? (
          <div className="flex flex-col items-center gap-4 rounded-2xl border border-dashed border-line px-4 py-10 text-center">
            <div>
              <p className="m-0 text-[14px] font-semibold text-fg">{w.emptyTitle}</p>
              <p className="m-0 mt-1 text-[12.5px] text-fg-3">{w.emptyHint}</p>
            </div>
            <div className="grid w-full max-w-2xl gap-2 sm:grid-cols-2">
              {(
                [
                  [w.tplSingle, w.tplSingleHint, () => startWith("single"), Plus],
                  [w.tplWeighted, w.tplWeightedHint, () => startWith("weighted"), Split],
                  [w.tplFallback, w.tplFallbackHint, () => startWith("fallback"), ListOrdered],
                  [w.tplAccounts, w.tplAccountsHint, () => startWith("accounts"), Users],
                  [w.tplOther, w.tplOtherHint, () => setPicker({ stage: first ?? null, replace: null }), BookmarkPlus],
                ] as const
              ).map(([label, hint, onClick, Icon]) => (
                <button
                  key={label}
                  type="button"
                  className="flex items-start gap-3 rounded-xl border border-line bg-surface px-3 py-3 text-left hover:border-accent"
                  onClick={onClick}
                >
                  <Icon className="mt-0.5 size-4 shrink-0 text-accent" aria-hidden="true" />
                  <span>
                    <span className="block text-[13px] font-medium text-fg">{label}</span>
                    <span className="block text-[12px] text-fg-3">{hint}</span>
                  </span>
                </button>
              ))}
            </div>
          </div>
        ) : (
          <ol className="m-0 flex list-none flex-col p-0">
            <li className="flex items-center gap-2 text-[12.5px] text-fg-3">
              <span className="flex size-6 items-center justify-center rounded-full bg-accent-soft text-accent">
                <LogIn className="size-3.5" aria-hidden="true" />
              </span>
              <span className="font-medium text-fg-2">{w.entry}</span>
              <span>· {w.entryHint}</span>
            </li>
            {stages.map((stage, i) => {
              const pool = stage.node;
              const list = stageMembers(pool, instances);
              const recent = recentFor(pool.id);
              const { share, order } = shareOf(pool, list);
              // No condition, or one that names no error and no slow start: nothing moves a request here.
              const missing =
                i > 0 && (!stage.when || (stage.when.errors.filter((c) => c !== "unknown").length === 0 && !stage.when.slow_start_ms));
              return (
                <Fragment key={stage.node.id ?? i}>
                  <li className="flex flex-col items-start py-1 pl-[11px]" aria-hidden={i === 0 ? "true" : undefined}>
                    <span className="h-3 w-px bg-line-strong" />
                    {i > 0 && (
                      <span className="flex flex-wrap items-center gap-2 py-1 -ml-[11px]">
                        <button
                          type="button"
                          className={cn(
                            "inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-[12px]",
                            missing ? "border-err bg-err-soft text-err" : "border-line bg-raised text-fg-2 hover:border-accent",
                          )}
                          onClick={() => setWhenFor({ node: stage.node, field: "when", stage: i })}
                          title={t.when}
                        >
                          <ArrowDown className="size-3.5" aria-hidden="true" />
                          {missing ? w.whenMissing : whenLabel(stage.when)}
                        </button>
                        {liveOn && recent.length > 0 && (
                          <button type="button" className="lg-link animate-pulse text-[12px] text-warn" onClick={() => setOpenTrace(recent[0] ?? null)}>
                            {t.failoverFlash(recent.length)}
                          </button>
                        )}
                      </span>
                    )}
                    {i > 0 && <span className="h-3 w-px bg-line-strong" />}
                  </li>
                  <li
                    className={cn(
                      "rounded-2xl border border-line bg-sunken/60 p-3",
                      dragging && "border-dashed border-accent",
                      pool.id && selected.includes(pool.id) && "border-accent ring-1 ring-accent",
                    )}
                    onDragOver={(e) => {
                      if (dragging) e.preventDefault();
                    }}
                    onDrop={(e) => {
                      e.preventDefault();
                      void dropOnStage(pool);
                    }}
                  >
                    <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                        <span className="lg-num flex size-6 items-center justify-center rounded-full bg-fg text-[11.5px] font-semibold text-canvas">{i + 1}</span>
                        <span className="mr-1 text-[13px] font-semibold text-fg">{t.stage(i + 1)}</span>
                        {pool.kind === "pool" ? (
                          <>
                            <button type="button" className="lg-chip" title={m.routing.node.poolTitle} onClick={() => openNode(pool.id ?? "")}>
                              {t.pool} · {m.routing.select[pool.select ?? "weighted"]}
                            </button>
                            <button type="button" className="lg-chip" title={m.routing.node.poolTitle} onClick={() => openNode(pool.id ?? "")}>
                              {m.routing.stick[pool.stick ?? "session"]}
                            </button>
                            {pool.max_online !== undefined && (
                              <button type="button" className="lg-chip" title={m.routing.node.maxOnline} onClick={() => openNode(pool.id ?? "")}>
                                {t.maxOnline(pool.max_online)}
                              </button>
                            )}
                            {pool.auto_members && (
                              <button type="button" className="lg-chip" title={m.routing.node.poolTitle} onClick={() => openNode(pool.id ?? "")}>
                                {t.auto}
                              </button>
                            )}
                            <button
                              type="button"
                              className="lg-chip"
                              onClick={() => setWhenFor({ node: pool, field: "failover", stage: i })}
                            >
                              {pool.failover ? t.failover(whenLabel(pool.failover)) : "+ " + w.failoverAdd}
                            </button>
                          </>
                        ) : (
                          <span className="text-[12px] text-fg-3">{stage.node.kind === "chain" ? t.chain : w.single}</span>
                        )}
                      </div>
                      <div className="flex gap-1">
                        {pool.kind !== "instance" && (
                          <button
                            type="button"
                            className="lg-btn"
                            data-size="sm"
                            data-variant="ghost"
                            data-icon="true"
                            title={m.routing.node.poolTitle}
                            aria-label={m.routing.node.poolTitle}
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
                            aria-label={t.removeStage}
                            onClick={() => pool.id && void edit([{ op: "remove", route, node: pool.id }])}
                          >
                            <Trash2 aria-hidden="true" />
                          </button>
                        )}
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-3">
                      {list.length === 0 && <p className="m-0 self-center py-2 text-[12.5px] text-fg-3">{t.empty}</p>}
                      {list.map((mem) => (
                        <MemberCard
                          key={mem.node.id}
                          member={mem}
                          env={env}
                          share={share.get(mem.node.id ?? "")}
                          order={order.get(mem.node.id ?? "")}
                          limited={pool.max_online !== undefined}
                        />
                      ))}
                      <button
                        type="button"
                        className="flex min-h-[76px] w-24 items-center justify-center gap-1 rounded-xl border border-dashed border-line text-[12.5px] text-fg-3 hover:border-accent hover:text-fg"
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
            <li className="flex flex-col items-start py-1 pl-[11px]">
              <span className="h-3 w-px bg-line-strong" />
            </li>
            <li>
              <button
                type="button"
                className={cn(
                  "flex w-full items-center justify-center gap-1.5 rounded-2xl border border-dashed border-line px-3 py-3 text-[12.5px] text-fg-3 hover:border-accent hover:text-fg",
                  dragging && "border-accent text-fg",
                )}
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
                <Plus className="size-4" aria-hidden="true" /> {dragging ? t.newStage : t.addStage}
              </button>
            </li>
            <li className="mt-3 flex items-center gap-2 text-[12.5px] text-fg-3">
              <span className="flex size-6 items-center justify-center rounded-full bg-sunken text-fg-3">
                <CornerDownLeft className="size-3.5" aria-hidden="true" />
              </span>
              {w.terminal}
            </li>
          </ol>
        )}
      </div>

      {selected.length > 0 && (
        <div className="sticky bottom-3 z-10 flex justify-center px-4 pb-3">
          <div className="flex flex-wrap items-center gap-1 rounded-xl bg-fg px-2 py-1.5 text-canvas shadow-lg" role="toolbar" aria-label={t.selected(selected.length)}>
            <span className="px-2 text-[12px] opacity-80">{t.selected(selected.length)}</span>
            {(
              [
                [t.copy, Copy, () => void copy(), chosen.length === 0],
                [t.cut, Scissors, () => void copy().then(removeSelected), chosen.length === 0],
                [t.duplicate, CopyPlus, () => void duplicate(), chosen.length === 0],
                [t.saveFragment, BookmarkPlus, () => setSaveFrag(chosen.map((x) => x.node)), chosen.length === 0],
                [w.remove, Trash2, () => void removeSelected(), !removable],
              ] as const
            ).map(([label, Icon, onClick, disabled]) => (
              <button
                key={label}
                type="button"
                className="inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-[12px] hover:bg-canvas/15 disabled:opacity-40"
                disabled={disabled}
                onClick={onClick}
              >
                <Icon className="size-3.5" aria-hidden="true" /> {label}
              </button>
            ))}
            <button
              type="button"
              className="inline-flex items-center rounded-lg p-1 hover:bg-canvas/15"
              title={w.clear}
              aria-label={w.clear}
              onClick={() => setSelected([])}
            >
              <X className="size-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>
      )}

      <div className="flex flex-col gap-2 border-t border-line px-4 py-3">
        <div className="flex flex-wrap items-center gap-1.5">
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => void paste("horizontal")}>
            <ClipboardPaste aria-hidden="true" /> {t.paste}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => void paste("vertical")}>
            {t.pasteBelow}
          </button>
          <button
            type="button"
            className="lg-btn ml-auto"
            data-size="sm"
            data-variant="ghost"
            aria-expanded={keysOpen}
            onClick={() => setKeysOpen((v) => !v)}
          >
            <Keyboard aria-hidden="true" /> {w.shortcuts}
          </button>
        </div>
        {keysOpen && <p className="m-0 text-[11.5px] text-fg-3">{t.keys}</p>}
        <DraftBar draft={draft} api={api} commitOpen={commitOpen} onCommitOpenChange={setCommitOpen} />
      </div>
    </section>
  );

  const nodeSheet = (
    <NodeSheet
      open={panel ? target !== null : sheetOpen && target !== null}
      onOpenChange={(o) => {
        if (panel) {
          if (!o) setSelected([]);
        } else setSheetOpen(o);
      }}
      inline={panel}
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
  );

  const tabs: { id: InspectorTab; label: string; count?: number }[] = [
    { id: "node", label: w.tabNode },
    ...(settings ? [{ id: "settings" as const, label: w.tabSettings }] : []),
    ...(groups ? [{ id: "groups" as const, label: w.tabGroups }] : []),
    { id: "issues", label: w.tabIssues, count: issueCount },
  ];

  return (
    <div className="@container">
      <div className={cn("grid gap-4", panel && "@[50rem]:grid-cols-[minmax(0,1fr)_300px]")}>
        {canvas}
        {panel && (
          <aside className="lg-card min-w-0 self-start @[50rem]:sticky @[50rem]:top-4 @[50rem]:max-h-[calc(100vh-2rem)] @[50rem]:overflow-y-auto">
            <div className="flex flex-wrap gap-1 border-b border-line px-3 pt-3" role="tablist" aria-label={graph.name || graph.id}>
              {tabs.map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={inspector === tab.id}
                  className={cn(
                    "-mb-px inline-flex items-center gap-1.5 border-b-2 px-2 pb-2 text-[12.5px]",
                    inspector === tab.id ? "border-accent font-medium text-fg" : "border-transparent text-fg-3 hover:text-fg",
                  )}
                  onClick={() => setInspector(tab.id)}
                >
                  {tab.label}
                  {tab.count ? (
                    <span className={cn("lg-num rounded-full px-1.5 text-[10.5px]", errors > 0 ? "bg-err-soft text-err" : "bg-sunken text-fg-3")}>{tab.count}</span>
                  ) : null}
                </button>
              ))}
            </div>
            {/* Every tab stays mounted, so what was typed and not saved survives a look at another. */}
            <div className="flex flex-col gap-4 p-4" role="tabpanel" hidden={inspector !== "node"}>
              {target ? nodeSheet : <p className="m-0 text-[12.5px] text-fg-3">{w.pickHint}</p>}
            </div>
            {settings && (
              <div className="flex flex-col gap-4 p-4" role="tabpanel" hidden={inspector !== "settings"}>
                {settings}
              </div>
            )}
            {groups && (
              <div className="flex flex-col gap-4 p-4" role="tabpanel" hidden={inspector !== "groups"}>
                {groups}
              </div>
            )}
            <div className="flex flex-col gap-4 p-4" role="tabpanel" hidden={inspector !== "issues"}>
              {draft.view && issueCount > 0 ? (
                <>
                  <p className="m-0 text-[12px] text-fg-3">{w.issuesHint}</p>
                  <Issues report={draft.view.report} onPick={pickIssue} pickable={pickable} />
                </>
              ) : (
                <p className="m-0 text-[12.5px] text-fg-3">{w.noIssues}</p>
              )}
            </div>
          </aside>
        )}
      </div>
      <AddPicker
        open={picker !== null}
        onOpenChange={(o) => !o && setPicker(null)}
        api={api}
        instances={instances}
        graphs={graphs}
        current={graph.id}
        present={pickPresent}
        replace={pickReplace !== null}
        single={picker?.template === "single"}
        instancesOnly={picker?.template !== undefined}
        accounts={picker?.template === "accounts"}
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
      {!panel && nodeSheet}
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
