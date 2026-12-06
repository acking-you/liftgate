import type * as React from "react";
import { Fragment, useEffect, useMemo, useState } from "react";
import {
  Activity,
  ArrowDown,
  BookmarkPlus,
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Copy,
  CopyPlus,
  FlaskConical,
  GitBranch,
  Grid3x3,
  Plus,
  Replace,
  Scissors,
  Settings2,
  Trash2,
} from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Modal, Sheet } from "@/components/ui/dialog";
import { Dot, Note, Segmented, Select } from "@/components/ui";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import {
  addMembersOps,
  addStageNodeOps,
  addStageOps,
  autoCooldownSecs,
  draftGraph,
  ERROR_GROUPS,
  fragmentOf,
  gridOf,
  locate,
  type Member,
  membersOf,
  moveOps,
  neighbor,
  parseFragment,
  remaining,
  type RoutingApi,
  stagesOf,
  summarize,
} from "@/lib/routing";
import { cn } from "@/lib/utils";
import type {
  AllCooling,
  CooldownSpec,
  ErrorClass,
  FailureStats,
  GraphDiff,
  GraphSummary,
  InstanceView,
  Op,
  ReturnPolicy,
  RouteGraph,
  RouteNode,
  RouteTrace,
  SavedFragment,
  Select as SelectPolicy,
  Stick,
  When,
} from "@/types/routing";
import type { ProviderDriverKind } from "@/types/telemetry";
import { CommitDialog, DraftBar, Issues } from "./Changes";
import { Coverage, type CoverageColumn } from "./Coverage";
import type { Draft } from "./draft";
import { TraceSheet, TraceSteps } from "./Traces";

const csv = (raw: string): string[] =>
  raw
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

/** What a transition takes, in a few words. */
export function useWhenLabel(): (when: When | undefined) => string {
  const { m } = useI18n();
  const t = m.routing;
  return (when) => {
    if (!when) return t.graph.whenEmpty;
    const parts = when.errors
      .filter((e): e is Exclude<ErrorClass, "unknown"> => e !== "unknown")
      .map((e) => t.classes[e]);
    if (when.slow_start_ms) parts.push(`${t.whenEditor.slowStart} ${when.slow_start_ms} ${t.whenEditor.ms}`);
    if (when.cooldown === "none") parts.push(t.whenEditor.cooldownNone);
    else if (typeof when.cooldown === "number") parts.push(`${t.whenEditor.cooldown} ${when.cooldown}${t.whenEditor.seconds}`);
    return parts.length > 0 ? parts.join(" · ") : t.graph.whenEmpty;
  };
}

/** The condition editor: error classes by group, cooldown, its scope, a first-byte timeout. */
export function WhenModal({
  open,
  onOpenChange,
  title,
  initial,
  required,
  onApply,
  onRemove,
  stats,
  onViewTraces,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  initial: When | undefined;
  /** A stage below the first must take something. */
  required: boolean;
  onApply: (when: When) => void;
  onRemove?: () => void;
  /** Failed attempts of the graph in the last day: how often this condition would apply. */
  stats?: FailureStats | null;
  onViewTraces?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing;
  const w = t.whenEditor;
  const [errors, setErrors] = useState<ErrorClass[]>(initial?.errors ?? ["quota_exhausted"]);
  const [cooldown, setCooldown] = useState<"auto" | "fixed" | "none">(
    initial?.cooldown === "none" ? "none" : typeof initial?.cooldown === "number" ? "fixed" : "auto",
  );
  const [secs, setSecs] = useState<number>(typeof initial?.cooldown === "number" ? initial.cooldown : 300);
  const [scope, setScope] = useState<"instance" | "instance_model">(initial?.cooldown_scope ?? "instance");
  const [slow, setSlow] = useState<number | "">(initial?.slow_start_ms ?? "");
  const any = errors.includes("any");
  const toggle = (cls: ErrorClass): void =>
    setErrors((prev) => (prev.includes(cls) ? prev.filter((e) => e !== cls) : [...prev, cls]));
  const empty = errors.length === 0 && slow === "";
  const caught = stats
    ? Object.entries(stats.classes)
        .filter(([cls]) => any || errors.includes(cls as ErrorClass))
        .reduce((sum, [, n]) => sum + n, 0)
    : null;

  const apply = (): void => {
    const spec: CooldownSpec = cooldown === "auto" ? "auto" : cooldown === "none" ? "none" : Math.max(0, secs);
    const when: When = { errors: any ? ["any"] : errors };
    if (spec !== "auto") when.cooldown = spec;
    if (scope !== "instance") when.cooldown_scope = scope;
    if (slow !== "") when.slow_start_ms = slow;
    onApply(when);
    onOpenChange(false);
  };

  return (
    <Modal open={open} onOpenChange={onOpenChange} title={title} description={w.note}>
      <div className="mt-4 flex flex-col gap-4">
        {ERROR_GROUPS.map((group) => (
          <fieldset key={group.key} className="m-0 flex flex-col gap-1.5 border-0 p-0" disabled={any}>
            <legend className="lg-label mb-1">{t.groups[group.key]}</legend>
            <div className="flex flex-wrap gap-x-4 gap-y-1.5">
              {group.classes.map((cls) => {
                const label = t.classes[cls as Exclude<ErrorClass, "unknown">];
                const hint = t.classHint[cls as Exclude<ErrorClass, "unknown">];
                return (
                  <label key={cls} className={cn("inline-flex items-center gap-1.5 text-[13px]", any ? "text-fg-4" : "text-fg")} title={hint}>
                    <input type="checkbox" checked={any || errors.includes(cls)} onChange={() => toggle(cls)} />
                    {label}
                  </label>
                );
              })}
            </div>
          </fieldset>
        ))}
        <label className="inline-flex items-center gap-1.5 text-[13px] text-fg" title={t.classHint.any}>
          <input type="checkbox" checked={any} onChange={() => setErrors(any ? ["quota_exhausted"] : ["any"])} />
          {t.classes.any}
        </label>
        {any && <Note tone="warn">{w.anyNote}</Note>}
        <div className="flex flex-col gap-1.5">
          <span className="lg-label">{w.cooldown}</span>
          <div className="flex flex-wrap items-center gap-3 text-[13px]">
            {(["auto", "fixed", "none"] as const).map((c) => (
              <label key={c} className="inline-flex items-center gap-1.5">
                <input type="radio" name="cooldown" checked={cooldown === c} onChange={() => setCooldown(c)} />
                {c === "auto" ? w.cooldownAuto : c === "none" ? w.cooldownNone : w.cooldownFixed}
                {c === "fixed" && (
                  <>
                    <input
                      type="number"
                      min={0}
                      className="lg-input lg-num w-20"
                      value={secs}
                      disabled={cooldown !== "fixed"}
                      onChange={(e) => setSecs(Number(e.target.value))}
                    />
                    {w.seconds}
                  </>
                )}
              </label>
            ))}
          </div>
        </div>
        <div className="flex flex-col gap-1.5">
          <span className="lg-label">{w.scope}</span>
          <Segmented
            value={scope}
            onChange={setScope}
            ariaLabel={w.scope}
            options={[
              { value: "instance", label: w.scopeInstance },
              { value: "instance_model", label: w.scopeModel },
            ]}
          />
        </div>
        <label className="flex items-center gap-2 text-[13px]">
          <span className="lg-label">{w.slowStart}</span>
          <input
            type="number"
            min={1000}
            max={600000}
            step={1000}
            className="lg-input lg-num w-28"
            placeholder={w.off}
            value={slow}
            onChange={(e) => setSlow(e.target.value === "" ? "" : Number(e.target.value))}
          />
          {w.ms}
        </label>
        {required && empty && <Note tone="err">{w.required}</Note>}
        {caught !== null && (
          <p className="m-0 flex flex-wrap items-center gap-2 text-[12.5px] text-fg-3">
            {w.stats(caught)}
            {onViewTraces && (
              <button type="button" className="lg-link text-[12.5px]" onClick={onViewTraces}>
                {w.viewTraces}
              </button>
            )}
          </p>
        )}
        <div className="flex justify-between gap-2">
          {onRemove ? (
            <button type="button" className="lg-btn" data-variant="ghost" onClick={() => { onRemove(); onOpenChange(false); }}>
              {w.remove}
            </button>
          ) : <span />}
          <button type="button" className="lg-btn" data-variant="primary" disabled={required && empty} onClick={apply}>
            {w.apply}
          </button>
        </div>
      </div>
    </Modal>
  );
}

type Status = "ready" | "cooling" | "unavailable" | "missing";

function statusOf(instance: string | undefined, instances: readonly InstanceView[], now: number): { status: Status; until?: number } {
  const view = instances.find((i) => i.id === instance);
  if (!view) return { status: "missing" };
  const cooling = view.cooldowns.filter((c) => c.until_ms > now && !c.model);
  if (cooling.length > 0) return { status: "cooling", until: Math.max(...cooling.map((c) => c.until_ms)) };
  return { status: view.ready ? "ready" : "unavailable" };
}


type Diffs = { added: Set<string>; changed: Set<string>; moved: Set<string> };

const go = (hash: string): void => {
  window.location.hash = hash;
};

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
interface CardEnv {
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
    "flex min-w-40 max-w-56 flex-col items-start gap-1 rounded-xl border border-line bg-surface px-3 py-2.5 text-left",
    error && "border-err",
    selected && "border-accent ring-1 ring-accent",
    dragOver && "border-accent border-dashed",
  );
}

/** One member: an instance, another graph in place, or a group (collapsed or open). */
function MemberCard({ member, env }: { member: Member; env: CardEnv }): React.JSX.Element {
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
    if (e.shiftKey) env.onSelect(id, true);
    else env.onOpen(id);
  };

  if (node.kind === "route") {
    const summary = env.graphs.find((g) => g.id === node.route);
    return (
      <button type="button" {...drag} onClick={click} className={cardClass(selected, !summary, over)} aria-pressed={selected}>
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
      </button>
    );
  }

  if (node.kind !== "instance") {
    const open = env.expanded.has(id);
    const children = [...(node.members ?? []), ...(node.stages ?? [])];
    const { instances, stages } = summarize(node);
    return (
      <div
        {...drag}
        onClick={click}
        className={cn(
          "flex min-w-40 flex-col gap-2 rounded-xl border border-dashed border-line bg-surface px-3 py-2.5",
          selected && "border-accent ring-1 ring-accent",
          over && "border-accent",
          open && "w-full",
        )}
        aria-pressed={selected}
        role="button"
        tabIndex={-1}
      >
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
                .map((c) => c.instance ?? (c.route ? "route:" + c.route : c.id))
                .filter(Boolean)
                .join(", ")}
            </span>
          </>
        )}
      </div>
    );
  }

  const view = env.instances.find((i) => i.id === node.instance);
  const { status, until } = statusOf(node.instance, env.instances, env.now);
  const tone = status === "ready" ? "ok" : status === "cooling" ? "warn" : "err";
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
  return (
    <div {...drag} className="relative" onClick={click} role="button" tabIndex={-1} aria-pressed={selected}>
      <div className={cardClass(selected, status === "missing", over)}>
        <span className="flex w-full items-center gap-2">
          {view ? <ProviderLogo provider={{ id: view.id, driver: view.driver as ProviderDriverKind }} size={18} /> : null}
          <span className="lg-num truncate text-[13px] font-medium text-fg">{node.instance}</span>
          {member.auto && <span className="ml-auto text-[11px] text-fg-4">{t.auto_}</span>}
          <DiffBadge id={id} diffs={env.diffs} />
        </span>
        <span className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
          <Dot tone={tone} live={env.live && flight > 0} />
          {label}
          {env.live && flight > 0 ? " · " + t.inFlight(flight) : ""}
        </span>
        <span className="lg-num text-[11.5px] text-fg-3">
          {view ? t.models(view.models) : ""}
          {weight !== 1 ? " · w" + String(weight) : ""}
          {node.models?.map?.["*"] ? " · * → " + node.models.map["*"] : ""}
        </span>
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
      </div>
    </div>
  );
}

type PickTab = "instances" | "graphs" | "fragments";

/**
 * What to add to a stage: instances (unavailable ones too: they take part once signed in),
 * another graph in place, or a saved fragment. In replace mode, one instance.
 */
function AddPicker({
  open,
  onOpenChange,
  api,
  instances,
  graphs,
  current,
  present,
  replace,
  onPick,
  onGraph,
  onFragment,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  instances: readonly InstanceView[];
  graphs: readonly GraphSummary[];
  current: string;
  present: ReadonlySet<string>;
  replace: boolean;
  onPick: (ids: string[]) => void;
  onGraph: (id: string) => void;
  onFragment: (name: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.picker;
  const [tab, setTab] = useState<PickTab>("instances");
  const [picked, setPicked] = useState<string[]>([]);
  const [fragments, setFragments] = useState<SavedFragment[] | null>(null);
  useEffect(() => {
    if (open && tab === "fragments" && fragments === null) {
      api.fragments().then(setFragments, () => setFragments([]));
    }
  }, [open, tab, fragments, api]);
  const close = (): void => {
    setPicked([]);
    setTab("instances");
    onOpenChange(false);
  };
  const others = graphs.filter((g) => g.id !== current);
  return (
    <Modal
      open={open}
      onOpenChange={(next) => (next ? onOpenChange(true) : close())}
      title={replace ? t.replaceTitle : tab === "graphs" ? t.titleGraph : tab === "fragments" ? t.titleFragment : t.title}
      description={tab === "instances" ? t.hint : tab === "graphs" ? t.graphsHint : t.fragmentsHint}
      className="max-w-2xl"
    >
      {!replace && (
        <div className="mt-3">
          <Segmented
            value={tab}
            onChange={(v) => setTab(v)}
            ariaLabel={t.title}
            options={(["instances", "graphs", "fragments"] as const).map((v) => ({ value: v, label: t.tabs[v] }))}
          />
        </div>
      )}
      {tab === "instances" && (
        <>
          <ul className="mt-4 grid max-h-[50vh] list-none grid-cols-1 gap-2 overflow-auto p-0 sm:grid-cols-2">
            {instances.map((i) => {
              const already = present.has(i.id);
              const on = picked.includes(i.id);
              return (
                <li key={i.id}>
                  <label
                    className={cn(
                      "flex cursor-pointer items-center gap-2 rounded-xl border border-line bg-surface px-3 py-2",
                      on && "border-accent ring-1 ring-accent",
                      already && "cursor-not-allowed opacity-60",
                    )}
                  >
                    <input
                      type={replace ? "radio" : "checkbox"}
                      name="pick"
                      disabled={already}
                      checked={on}
                      onChange={() =>
                        setPicked((p) => (replace ? [i.id] : p.includes(i.id) ? p.filter((x) => x !== i.id) : [...p, i.id]))
                      }
                    />
                    <ProviderLogo provider={{ id: i.id, driver: i.driver as ProviderDriverKind }} size={18} />
                    <span className="min-w-0 flex-1">
                      <span className="lg-num block truncate text-[13px] text-fg">{i.id}</span>
                      <span className="block truncate text-[11.5px] text-fg-3">
                        {already ? t.inGraph : i.ready ? i.display_name : t.notReady}
                      </span>
                    </span>
                  </label>
                </li>
              );
            })}
          </ul>
          <div className="mt-4 flex justify-end">
            <button
              type="button"
              className="lg-btn"
              data-variant="primary"
              disabled={picked.length === 0}
              onClick={() => {
                onPick(picked);
                close();
              }}
            >
              {t.add(picked.length)}
            </button>
          </div>
        </>
      )}
      {tab === "graphs" && (
        <ul className="mt-4 flex max-h-[50vh] list-none flex-col gap-2 overflow-auto p-0">
          {others.length === 0 && <li className="text-[12.5px] text-fg-3">{t.noGraphs}</li>}
          {others.map((g) => (
            <li key={g.id} className="flex items-center gap-3 rounded-xl border border-line bg-surface px-3 py-2">
              <GitBranch className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[13px] text-fg">{g.name || g.id}</span>
                <span className="lg-num block truncate text-[11.5px] text-fg-3">
                  {"route:" + g.id + " · " + m.routing.graph.routeSummary(g.instances.length, g.stages)}
                </span>
              </span>
              <button
                type="button"
                className="lg-btn"
                data-size="sm"
                onClick={() => {
                  onGraph(g.id);
                  close();
                }}
              >
                {t.useGraph}
              </button>
            </li>
          ))}
        </ul>
      )}
      {tab === "fragments" && (
        <ul className="mt-4 flex max-h-[50vh] list-none flex-col gap-2 overflow-auto p-0">
          {fragments !== null && fragments.length === 0 && <li className="text-[12.5px] text-fg-3">{t.noFragments}</li>}
          {(fragments ?? []).map((f) => (
            <li key={f.name} className="flex items-center gap-3 rounded-xl border border-line bg-surface px-3 py-2">
              <BookmarkPlus className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="lg-num block truncate text-[13px] text-fg">{f.name}</span>
                <span className="block truncate text-[11.5px] text-fg-3">
                  {f.description || f.fragment.nodes.map((n) => n.instance ?? n.route ?? n.kind).join(", ")}
                </span>
              </span>
              <button
                type="button"
                className="lg-btn"
                data-size="sm"
                data-variant="ghost"
                onClick={() =>
                  void api.deleteFragment(f.name).then(() => setFragments((all) => (all ?? []).filter((x) => x.name !== f.name)))
                }
              >
                {t.deleteFragment}
              </button>
              <button
                type="button"
                className="lg-btn"
                data-size="sm"
                onClick={() => {
                  onFragment(f.name);
                  close();
                }}
              >
                {t.paste}
              </button>
            </li>
          ))}
        </ul>
      )}
    </Modal>
  );
}

/** Saves the selected nodes in the fragment library. */
function SaveFragmentModal({
  open,
  onOpenChange,
  api,
  nodes,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  nodes: readonly RouteNode[];
  onSaved: (message: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.picker;
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);
  const valid = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$/.test(name);
  const save = async (): Promise<void> => {
    setError(null);
    try {
      const bare = nodes.map((n) => {
        const { id: _id, ...rest } = n;
        return rest as RouteNode;
      });
      await api.saveFragment(name, { description: description.trim() || undefined, fragment: fragmentOf(bare) });
      onSaved(t.fragmentSaved(name));
      setName("");
      setDescription("");
      onOpenChange(false);
    } catch (err) {
      setError(errorMessage(err));
    }
  };
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={m.routing.graph.saveFragment}>
      <div className="mt-4 flex flex-col gap-3">
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.fragmentName}</span>
          <input className="lg-input lg-num w-full" value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.fragmentDescription}</span>
          <input className="lg-input w-full" value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        {error && <Note tone="err">{error}</Note>}
        <div className="flex justify-end">
          <button type="button" className="lg-btn" data-variant="primary" disabled={!valid || nodes.length === 0} onClick={() => void save()}>
            {m.routing.graph.saveFragment}
          </button>
        </div>
      </div>
    </Modal>
  );
}

/** Dropping a card on another: group them, or move it there. */
function DropMenu({
  open,
  onOpenChange,
  target,
  onChoose,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  target: RouteNode | null;
  onChoose: (how: "pool" | "chain" | "into" | "before") => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const group = target?.kind === "pool" || target?.kind === "chain";
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.dropTitle}>
      <div className="mt-4 flex flex-wrap gap-2">
        <button type="button" className="lg-btn" onClick={() => onChoose("pool")}>
          {t.wrapPool}
        </button>
        <button type="button" className="lg-btn" onClick={() => onChoose("chain")}>
          {t.wrapChain}
        </button>
        {group && (
          <button type="button" className="lg-btn" onClick={() => onChoose("into")}>
            {t.dropInto}
          </button>
        )}
        <button type="button" className="lg-btn" data-variant="ghost" onClick={() => onChoose("before")}>
          {t.moveTo + " " + (target?.instance ?? target?.id ?? "")}
        </button>
      </div>
    </Modal>
  );
}

/** Properties of the selected node; edits go into the draft. */
function NodeSheet({
  open,
  onOpenChange,
  api,
  draft,
  graph,
  graphs,
  instances,
  sessionScope,
  target,
  onEdit,
  onEditFailover,
  onSaveFragment,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  draft: Draft;
  graph: RouteGraph;
  graphs: readonly GraphSummary[];
  instances: readonly InstanceView[];
  sessionScope: boolean;
  target: { node: RouteNode; auto: { pool: RouteNode } | null; isRoot: boolean } | null;
  onEdit: (ops: Op[]) => Promise<boolean>;
  onEditFailover: (pool: RouteNode) => void;
  onSaveFragment: (node: RouteNode) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.node;
  const node = target?.node;
  const [weight, setWeight] = useState<string>("");
  const [mode, setMode] = useState<"all" | "only" | "except">("all");
  const [list, setList] = useState("");
  const [mapAny, setMapAny] = useState("");
  const [modelWeights, setModelWeights] = useState("");
  const [poolTab, setPoolTab] = useState<"settings" | "coverage">("settings");
  const [loadedFor, setLoadedFor] = useState<string | null>(null);
  const route = sessionScope ? undefined : graph.id;
  const stages = stagesOf(graph);

  if (node && loadedFor !== (node.id ?? "")) {
    setLoadedFor(node.id ?? "");
    setWeight(node.weight !== undefined ? String(node.weight) : "");
    const only = node.models?.only ?? [];
    const except = node.models?.except ?? [];
    setMode(only.length > 0 ? "only" : except.length > 0 ? "except" : "all");
    setList((only.length > 0 ? only : except).join(", "));
    setMapAny(node.models?.map?.["*"] ?? "");
    setModelWeights(
      Object.entries(node.model_weights ?? {})
        .map(([k, v]) => k + "=" + String(v))
        .join(", "),
    );
  }

  const saveWeight = (): { set: Record<string, unknown>; clear: string[] } => {
    const set: Record<string, unknown> = {};
    const clear: string[] = [];
    if (weight === "") clear.push("weight");
    else set.weight = Math.max(0, Number(weight));
    return { set, clear };
  };

  const saveInstance = async (): Promise<void> => {
    if (!node?.id) return;
    if (target?.auto) {
      const pool = target.auto.pool;
      const auto = { ...(pool.auto_members ?? {}) };
      const weights = { ...(auto.weights ?? {}) };
      if (weight === "" || Number(weight) === 1) delete weights[node.instance ?? ""];
      else weights[node.instance ?? ""] = Math.max(0, Number(weight));
      auto.weights = weights;
      await onEdit([{ op: "update", route, node: pool.id ?? "root", set: { auto_members: auto } }]);
      return;
    }
    const { set, clear } = saveWeight();
    const models: Record<string, unknown> = {};
    if (mode === "only" && csv(list).length > 0) models.only = csv(list);
    if (mode === "except" && csv(list).length > 0) models.except = csv(list);
    const map = { ...(node.models?.map ?? {}) };
    if (mapAny.trim()) map["*"] = mapAny.trim();
    else delete map["*"];
    if (Object.keys(map).length > 0) models.map = map;
    if (Object.keys(models).length > 0) set.models = models;
    else clear.push("models");
    const mw: Record<string, number> = {};
    for (const pair of csv(modelWeights)) {
      const [k, v] = pair.split("=");
      if (k && v !== undefined && Number.isFinite(Number(v))) mw[k.trim()] = Math.max(0, Number(v));
    }
    if (Object.keys(mw).length > 0) set.model_weights = mw;
    else clear.push("model_weights");
    await onEdit([{ op: "update", route, node: node.id, set, clear }]);
  };

  const setPool = (patch: Record<string, unknown>): void => {
    if (node?.id) void onEdit([{ op: "update", route, node: node.id, set: patch }]);
  };

  // Where the node can move: another stage, or a new one below.
  const moveTo = (value: string): void => {
    if (!node?.id || !value) return;
    if (value === "__new") void onEdit(moveOps(graph, node.id, null).map((op) => ("route" in op && sessionScope ? { ...op, route: undefined } : op)) as Op[]);
    else void onEdit([{ op: "move", route, node: node.id, parent: value }]);
    onOpenChange(false);
  };
  const movable = !!node?.id && !target?.auto && !target?.isRoot;
  const moveSelect = movable ? (
    <label className="flex flex-col gap-1">
      <span className="lg-label">{t.moveTo}</span>
      <Select
        value=""
        onChange={moveTo}
        ariaLabel={t.moveTo}
        options={[
          { value: "", label: "—" },
          ...stages
            .filter((s) => s.node.kind === "pool" && s.node.id && !s.node.members?.some((x) => x.id === node?.id))
            .map((s) => ({ value: s.node.id ?? "", label: m.routing.graph.moveStage(s.index + 1) })),
          { value: "__new", label: m.routing.graph.newStage },
        ]}
      />
    </label>
  ) : null;

  const removeButton =
    node && !target?.auto && !target?.isRoot ? (
      <button
        type="button"
        className="lg-btn"
        data-variant="danger"
        onClick={() => {
          if (node.id) void onEdit([{ op: "remove", route, node: node.id }]);
          onOpenChange(false);
        }}
      >
        <Trash2 aria-hidden="true" /> {t.remove}
      </button>
    ) : null;

  const fragmentButton =
    node && !target?.auto ? (
      <button type="button" className="lg-btn" data-variant="ghost" onClick={() => onSaveFragment(node)}>
        <BookmarkPlus aria-hidden="true" /> {m.routing.graph.saveFragment}
      </button>
    ) : null;

  const title =
    node?.kind === "pool" ? t.poolTitle : node?.kind === "chain" ? t.chainTitle : node?.kind === "route" ? t.routeTitle : t.instanceTitle;
  const members: Member[] = node?.kind === "pool" ? membersOf(node, instances) : [];
  const columns: CoverageColumn[] = members.map((mm) => ({
    id: mm.node.id ?? "",
    label: mm.node.instance ?? (mm.node.route ? "route:" + mm.node.route : mm.node.id ?? ""),
    node: mm.auto || mm.node.kind !== "instance" ? null : mm.node,
  }));
  return (
    <Sheet
      open={open}
      onOpenChange={onOpenChange}
      size={poolTab === "coverage" && node?.kind === "pool" ? "wide" : undefined}
      title={
        <>
          {title} <span className="lg-num text-fg-3">{node?.instance ?? node?.route ?? node?.id}</span>
        </>
      }
    >
      {node && node.kind === "instance" && (
        <div className="flex flex-col gap-4">
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.weight}</span>
            <input className="lg-input lg-num w-32" type="number" min={0} value={weight} placeholder="1" onChange={(e) => setWeight(e.target.value)} />
          </label>
          {!target?.auto && (
            <>
              <div className="flex flex-col gap-1.5">
                <span className="lg-label">{t.models}</span>
                <Segmented
                  value={mode}
                  onChange={setMode}
                  ariaLabel={t.models}
                  options={[
                    { value: "all", label: t.modelsAll },
                    { value: "only", label: t.modelsOnly },
                    { value: "except", label: t.modelsExcept },
                  ]}
                />
                {mode !== "all" && (
                  <input className="lg-input lg-num w-full" value={list} placeholder={t.modelsPlaceholder} onChange={(e) => setList(e.target.value)} />
                )}
              </div>
              <label className="flex flex-col gap-1">
                <span className="lg-label">{t.map}</span>
                <span className="flex items-center gap-2 text-[12.5px] text-fg-3">
                  {t.mapAny}
                  <input className="lg-input lg-num flex-1" value={mapAny} placeholder={t.mapPlaceholder} onChange={(e) => setMapAny(e.target.value)} />
                </span>
              </label>
              <label className="flex flex-col gap-1">
                <span className="lg-label">{t.modelWeights}</span>
                <input className="lg-input lg-num w-full" value={modelWeights} placeholder={t.modelWeightsPlaceholder} onChange={(e) => setModelWeights(e.target.value)} />
              </label>
              {moveSelect}
            </>
          )}
          <div className="flex flex-wrap justify-between gap-2">
            {target?.auto ? (
              <button
                type="button"
                className="lg-btn"
                data-variant="ghost"
                onClick={() => {
                  const pool = target.auto?.pool;
                  if (!pool) return;
                  const auto = { ...(pool.auto_members ?? {}) };
                  auto.exclude = [...new Set([...(auto.exclude ?? []), node.instance ?? ""])];
                  void onEdit([{ op: "update", route, node: pool.id ?? "root", set: { auto_members: auto } }]);
                  onOpenChange(false);
                }}
              >
                {t.exclude}
              </button>
            ) : (
              <span className="flex gap-2">
                {removeButton}
                {fragmentButton}
              </span>
            )}
            <button type="button" className="lg-btn" data-variant="primary" onClick={() => void saveInstance()}>
              {t.save}
            </button>
          </div>
        </div>
      )}
      {node && node.kind === "route" && (
        <div className="flex flex-col gap-4">
          <p className="m-0 text-[12.5px] text-fg-3">{t.routeHint}</p>
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.routeGraph}</span>
            <Select
              value={node.route ?? ""}
              onChange={(v) => node.id && v && void onEdit([{ op: "update", route, node: node.id, set: { route: v } }])}
              ariaLabel={t.routeGraph}
              options={graphs.filter((g) => g.id !== graph.id).map((g) => ({ value: g.id, label: (g.name || g.id) + " (" + g.id + ")" }))}
            />
          </label>
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.weight}</span>
            <input className="lg-input lg-num w-32" type="number" min={0} value={weight} placeholder="1" onChange={(e) => setWeight(e.target.value)} />
          </label>
          {moveSelect}
          <div className="flex flex-wrap justify-between gap-2">
            <span className="flex gap-2">
              {removeButton}
              <button type="button" className="lg-btn" data-variant="ghost" onClick={() => node.route && go("#/routing/graphs/" + node.route)}>
                {t.openGraph}
              </button>
            </span>
            <button
              type="button"
              className="lg-btn"
              data-variant="primary"
              onClick={() => {
                const { set, clear } = saveWeight();
                if (node.id) void onEdit([{ op: "update", route, node: node.id, set, clear }]);
              }}
            >
              {t.save}
            </button>
          </div>
        </div>
      )}
      {node && node.kind === "pool" && (
        <div className="flex flex-col gap-4">
          <Segmented
            value={poolTab}
            onChange={setPoolTab}
            ariaLabel={t.poolTitle}
            options={[
              { value: "settings", label: t.poolTitle },
              { value: "coverage", label: m.routing.graph.coverage },
            ]}
          />
          {poolTab === "coverage" ? (
            <Coverage
              api={api}
              draft={draft}
              graph={graph}
              columns={columns}
              by={{ members: members.map((mm) => mm.node) }}
              sessionScope={sessionScope}
              onEdit={onEdit}
            />
          ) : (
            <>
              <div className="flex flex-col gap-1.5">
                <span className="lg-label">{t.select}</span>
                <Segmented
                  value={(node.select ?? "weighted") as SelectPolicy}
                  onChange={(v) => setPool({ select: v })}
                  ariaLabel={t.select}
                  options={(["weighted", "priority", "least_busy", "quota"] as const).map((v) => ({ value: v, label: m.routing.select[v] }))}
                />
              </div>
              <div className="flex flex-col gap-1.5">
                <span className="lg-label">{t.stick}</span>
                <Segmented
                  value={(node.stick ?? "session") as Stick}
                  onChange={(v) => setPool({ stick: v })}
                  ariaLabel={t.stick}
                  options={(["session", "request"] as const).map((v) => ({ value: v, label: m.routing.stick[v] }))}
                />
                {node.stick === "request" && <Note tone="warn">{t.stickRequestNote}</Note>}
              </div>
              <label className="flex flex-col gap-1">
                <span className="lg-label">{t.allCooling}</span>
                <Select
                  value={(node.when_all_cooling ?? "soonest") as AllCooling}
                  onChange={(v) => setPool({ when_all_cooling: v })}
                  ariaLabel={t.allCooling}
                  options={[
                    { value: "soonest", label: t.allCoolingOpts.soonest },
                    { value: "fail", label: t.allCoolingOpts.fail },
                  ]}
                />
              </label>
              <div className="flex items-center justify-between gap-2">
                <span className="lg-label">{t.failover}</span>
                <button type="button" className="lg-btn" data-size="sm" onClick={() => onEditFailover(node)}>
                  {t.failoverEdit}
                </button>
              </div>
              {node.auto_members?.exclude && node.auto_members.exclude.length > 0 && (
                <div className="flex flex-col gap-1.5">
                  <span className="lg-label">{t.excluded}</span>
                  <div className="flex flex-wrap gap-1.5">
                    {node.auto_members.exclude.map((id) => (
                      <button
                        key={id}
                        type="button"
                        className="lg-chip"
                        onClick={() => {
                          const auto = { ...(node.auto_members ?? {}) };
                          auto.exclude = (auto.exclude ?? []).filter((x) => x !== id);
                          setPool({ auto_members: auto });
                        }}
                      >
                        {id + " · " + t.restore}
                      </button>
                    ))}
                  </div>
                </div>
              )}
              {moveSelect}
              <div className="flex flex-wrap gap-2">
                {!target?.isRoot && (
                  <button type="button" className="lg-btn" data-variant="ghost" onClick={() => node.id && void onEdit([{ op: "unwrap", route, node: node.id }])}>
                    {t.unwrap}
                  </button>
                )}
                {removeButton}
                {fragmentButton}
              </div>
            </>
          )}
        </div>
      )}
      {node && node.kind === "chain" && (
        <div className="flex flex-col gap-4">
          <div className="flex flex-col gap-1.5">
            <span className="lg-label">{t.returnPolicy}</span>
            <Segmented
              value={(node.return ?? "stay") as ReturnPolicy}
              onChange={(v) => setPool({ return: v })}
              ariaLabel={t.returnPolicy}
              options={[
                { value: "stay", label: t.returnOpts.stay },
                { value: "when_recovered", label: t.returnOpts.when_recovered },
              ]}
            />
          </div>
          <label className="flex items-center justify-between gap-2">
            <span className="lg-label">{t.maxAttempts}</span>
            <input
              className="lg-input lg-num w-20"
              type="number"
              min={1}
              max={16}
              defaultValue={node.max_attempts ?? 8}
              onBlur={(e) => setPool({ max_attempts: Math.max(1, Number(e.target.value)) })}
            />
          </label>
          <label className="flex items-center justify-between gap-2">
            <span className="lg-label">{t.maxFailover}</span>
            <input
              className="lg-input lg-num w-28"
              type="number"
              min={0}
              step={1000}
              defaultValue={node.max_failover_ms ?? 60000}
              onBlur={(e) => setPool({ max_failover_ms: Math.max(0, Number(e.target.value)) })}
            />
          </label>
          {moveSelect}
          <div className="flex flex-wrap gap-2">
            {!target?.isRoot && (
              <button type="button" className="lg-btn" data-variant="ghost" onClick={() => node.id && void onEdit([{ op: "unwrap", route, node: node.id }])}>
                {t.unwrap}
              </button>
            )}
            {removeButton}
            {fragmentButton}
          </div>
        </div>
      )}
    </Sheet>
  );
}
/** Routes an imagined request with the draft. */
function SimulateModal({
  open,
  onOpenChange,
  api,
  draft,
  graph,
  instances,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  draft: Draft;
  graph: RouteGraph;
  instances: readonly InstanceView[];
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.simulate;
  const [model, setModel] = useState("");
  const [failures, setFailures] = useState<Array<{ instance: string; error: ErrorClass }>>([]);
  const [trace, setTrace] = useState<RouteTrace | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = async (): Promise<void> => {
    setError(null);
    try {
      let id = draft.view?.id;
      let opened = false;
      if (!id) {
        id = (await api.open("config")).id;
        opened = true;
      }
      const result = await api.simulate(id, { model: model.trim() || undefined, route: graph.id, failures });
      setTrace(result);
      if (opened) await api.discard(id);
    } catch (err) {
      setError(errorMessage(err));
    }
  };
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.title} description={t.hint} className="max-w-2xl">
      <div className="mt-4 flex flex-col gap-3">
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.model}</span>
          <input className="lg-input lg-num w-full" value={model} onChange={(e) => setModel(e.target.value)} placeholder="gpt-5.4" />
        </label>
        <div className="flex flex-col gap-1.5">
          <span className="lg-label">{t.failures}</span>
          {failures.map((f, i) => (
            <div key={i} className="flex gap-2">
              <Select
                value={f.instance}
                onChange={(v) => setFailures((all) => all.map((x, j) => (j === i ? { ...x, instance: v } : x)))}
                ariaLabel={t.failures}
                options={instances.map((x) => ({ value: x.id, label: x.id }))}
              />
              <Select
                value={f.error}
                onChange={(v) => setFailures((all) => all.map((x, j) => (j === i ? { ...x, error: v as ErrorClass } : x)))}
                ariaLabel={t.failures}
                options={ERROR_GROUPS.flatMap((g) => g.classes).map((c) => ({ value: c, label: m.routing.classes[c as Exclude<ErrorClass, "unknown">] }))}
              />
              <button type="button" className="lg-btn" data-variant="ghost" data-icon="true" onClick={() => setFailures((all) => all.filter((_, j) => j !== i))}>
                <Trash2 aria-hidden="true" />
              </button>
            </div>
          ))}
          <button
            type="button"
            className="lg-btn self-start"
            data-size="sm"
            onClick={() => setFailures((all) => [...all, { instance: instances[0]?.id ?? "", error: "quota_exhausted" }])}
          >
            <Plus aria-hidden="true" /> {t.addFailure}
          </button>
        </div>
        <div className="flex justify-end">
          <button type="button" className="lg-btn" data-variant="primary" onClick={() => void run()}>
            <FlaskConical aria-hidden="true" /> {t.run}
          </button>
        </div>
        {error && <Note tone="err">{error}</Note>}
        {trace && <TraceSteps trace={trace} />}
      </div>
    </Modal>
  );
}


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
  const [dropped, setDropped] = useState<string | null>(null);
  const route = sessionScope ? undefined : graph.id;
  const edit = (ops: Op[]): Promise<boolean> => draft.edit(ops);
  const primary = selected[selected.length - 1] ?? null;

  // Every member, explicit or automatic, by its id.
  const members = useMemo(() => {
    const out = new Map<string, { member: Member; pool: RouteNode | null }>();
    for (const s of stages) {
      if (s.node.kind === "pool") for (const mem of membersOf(s.node, instances)) out.set(mem.node.id ?? "", { member: mem, pool: s.node });
      else out.set(s.node.id ?? "", { member: { node: s.node, auto: false }, pool: null });
    }
    return out;
  }, [stages, instances]);

  const targetOf = (id: string | null): { node: RouteNode; auto: { pool: RouteNode } | null; isRoot: boolean } | null => {
    if (!id) return null;
    const hit = members.get(id);
    if (hit) return { node: hit.member.node, auto: hit.member.auto && hit.pool ? { pool: hit.pool } : null, isRoot: graph.root.id === id };
    const found = locate(graph, id);
    return found ? { node: found.node, auto: null, isRoot: found.parent === null } : null;
  };
  const target = targetOf(primary);
  const chosen = selected.map(targetOf).filter((x): x is NonNullable<typeof x> => x !== null && !x.auto);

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

  // Settings an edit dropped (a condition pasted beside, say): say so, with an undo.
  useEffect(() => {
    const list = draft.lastEffects.flatMap((e) => e.dropped ?? []);
    setDropped(list.length > 0 ? t.dropped(list.join(", ")) : null);
  }, [draft.lastEffects, t]);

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

  const bareNodes = (): RouteNode[] =>
    chosen.map((x) => {
      const { id: _id, ...node } = x.node;
      return node as RouteNode;
    });

  const copy = async (): Promise<void> => {
    if (chosen.length === 0) return;
    await navigator.clipboard.writeText(JSON.stringify(fragmentOf(bareNodes()), null, 2));
    setFlash(t.copied);
  };

  const removeSelected = async (): Promise<void> => {
    const ops: Op[] = [];
    for (const id of selected) {
      const x = targetOf(id);
      if (!x?.node.id) continue;
      if (x.auto) {
        const pool = x.auto.pool;
        const auto = { ...(pool.auto_members ?? {}) };
        auto.exclude = [...new Set([...(auto.exclude ?? []), x.node.instance ?? ""])];
        ops.push({ op: "update", route, node: pool.id ?? "root", set: { auto_members: auto } });
      } else if (!x.isRoot) {
        ops.push({ op: "remove", route, node: x.node.id });
      }
    }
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
    await edit([{ op: "paste", route, fragment: fragmentOf(bareNodes()), at: target.node.id, axis: "horizontal" }]);
  };

  // A dragged card dropped on another: group them, or move it there.
  const dropChoose = async (how: "pool" | "chain" | "into" | "before"): Promise<void> => {
    const moving = dragging;
    const onto = dropOn;
    setDropOn(null);
    setDragging(null);
    if (!moving || !onto?.id || moving === onto.id) return;
    const where = locate(graph, onto.id);
    if (!where?.parent?.id) return;
    const siblings = [...(where.parent.members ?? []), ...(where.parent.stages ?? [])];
    const index = siblings.findIndex((s) => s.id === onto.id);
    if (how === "into") {
      await edit([{ op: "move", route, node: moving, parent: onto.id }]);
    } else if (how === "before") {
      await edit([{ op: "move", route, node: moving, parent: where.parent.id, index }]);
    } else {
      const same = siblings.some((s) => s.id === moving);
      await edit([
        ...(same ? [] : [{ op: "move" as const, route, node: moving, parent: where.parent.id, index: index + 1 }]),
        { op: "wrap", route, nodes: [onto.id, moving], kind: how },
      ]);
    }
  };

  // A card dropped on a stage moves into it (a stage that is one node becomes a pool first).
  const dropOnStage = async (stage: RouteNode): Promise<void> => {
    const moving = dragging;
    setDragging(null);
    if (!moving || !stage.id || moving === stage.id) return;
    if (stage.kind === "pool") {
      if ((stage.members ?? []).some((x) => x.id === moving)) return;
      await edit([{ op: "move", route, node: moving, parent: stage.id }]);
      return;
    }
    const pool = "pool-" + Math.random().toString(36).slice(2, 7);
    await edit([
      { op: "wrap", route, nodes: [stage.id], kind: "pool", id: pool },
      { op: "move", route, node: moving, parent: pool },
    ]);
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
  const graphColumns: CoverageColumn[] = useMemo(() => {
    const seen = new Map<string, RouteNode | null>();
    const walk = (n: RouteNode): void => {
      if (n.kind === "instance" && n.instance && !seen.has(n.instance)) seen.set(n.instance, n);
      for (const c of [...(n.members ?? []), ...(n.stages ?? [])]) walk(c);
      if (n.auto_members) {
        for (const i of instances) if (i.automatic && !seen.has(i.id) && !(n.auto_members.exclude ?? []).includes(i.id)) seen.set(i.id, null);
      }
    };
    walk(graph.root);
    return [...seen.entries()].map(([id, node]) => ({ id, label: id, node }));
  }, [graph, instances]);

  const recentFor = (stageId: string | undefined): RouteTrace[] =>
    stageId
      ? failovers.filter((tr) => tr.steps.some((s) => s.step === "failover" && s.to === stageId && s.via === "chain"))
      : [];

  return (
    <div className="flex flex-col gap-3 outline-none" tabIndex={0} onKeyDown={onKeyDown}>
      <DraftBar draft={draft} api={api} />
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
              setDropped(null);
              void draft.undo();
            }}
          >
            {t.undo}
          </button>
          <button type="button" className="lg-link ml-auto text-[12.5px] text-fg-3" onClick={() => setDropped(null)}>
            {m.routing.overview.dismiss}
          </button>
        </div>
      )}
      {draft.error && <Note tone="err">{draft.error}</Note>}
      {draft.view && <Issues report={draft.view.report} />}

      <ol className="m-0 flex list-none flex-col gap-0 p-0">
        {stages.map((stage, i) => {
          const pool = stage.node;
          const list: Member[] = pool.kind === "pool" ? membersOf(pool, instances) : [{ node: pool, auto: false }];
          const present = new Set(list.map((mm) => mm.node.instance).filter((x): x is string => !!x));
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
                <AddPicker
                  open={picker?.stage === pool && picker.replace === null}
                  onOpenChange={(o) => !o && setPicker(null)}
                  api={api}
                  instances={instances}
                  graphs={graphs}
                  current={graph.id}
                  present={present}
                  replace={false}
                  onPick={(ids) => void edit(addMembersOps(graph, pool, ids))}
                  onGraph={(id) =>
                    void edit(
                      pool.kind === "pool" && pool.id
                        ? [{ op: "add", route, parent: pool.id, node: { kind: "route", route: id } }]
                        : [{ op: "paste", route, fragment: fragmentOf([{ kind: "route", route: id }]), at: pool.id, axis: "horizontal" }],
                    )
                  }
                  onFragment={(name) =>
                    void edit([{ op: "paste", route, library: name, at: pool.id, axis: pool.kind === "pool" ? "inside" : "horizontal" }])
                  }
                />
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
        open={picker !== null && picker.stage === null && picker.replace === null}
        onOpenChange={(o) => !o && setPicker(null)}
        api={api}
        instances={instances}
        graphs={graphs}
        current={graph.id}
        present={new Set()}
        replace={false}
        onPick={(ids) => void edit(addStageOps(graph, ids, { errors: ["quota_exhausted"] }))}
        onGraph={(id) => void edit(addStageNodeOps(graph, { kind: "route", route: id }, { errors: ["quota_exhausted"] }))}
        onFragment={(name) => void edit([{ op: "paste", route, library: name, at: stages[stages.length - 1]?.node.id, axis: "vertical" }])}
      />
      <AddPicker
        open={picker?.replace !== undefined && picker?.replace !== null}
        onOpenChange={(o) => !o && setPicker(null)}
        api={api}
        instances={instances}
        graphs={graphs}
        current={graph.id}
        present={new Set()}
        replace
        onPick={(ids) => {
          const node = picker?.replace;
          const next = ids[0];
          if (node?.id && next) void edit([{ op: "update", route, node: node.id, set: { instance: next } }]);
        }}
        onGraph={() => undefined}
        onFragment={() => undefined}
      />
      {whenFor && (
        <WhenModal
          open
          onOpenChange={(o) => !o && setWhenFor(null)}
          title={whenFor.field === "when" ? m.routing.whenEditor.title(whenFor.stage + 1) : m.routing.whenEditor.failoverTitle}
          initial={whenFor.field === "when" ? whenFor.node.when : whenFor.node.failover}
          required={whenFor.field === "when"}
          stats={sessionScope ? null : stats}
          onViewTraces={() => go("#/routing/traces")}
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
      />
      <DropMenu open={dropOn !== null} onOpenChange={(o) => !o && (setDropOn(null), setDragging(null))} target={dropOn} onChoose={(how) => void dropChoose(how)} />
      <SaveFragmentModal open={saveFrag !== null} onOpenChange={(o) => !o && setSaveFrag(null)} api={api} nodes={saveFrag ?? []} onSaved={setFlash} />
      <Sheet open={coverageOpen} onOpenChange={setCoverageOpen} size="wide" title={t.coverage}>
        <Coverage api={api} draft={draft} graph={graph} columns={graphColumns} by="instance" sessionScope={sessionScope} onEdit={edit} />
      </Sheet>
      <TraceSheet trace={openTrace} onClose={() => setOpenTrace(null)} api={api} instances={instances} />
      <SimulateModal open={simulate} onOpenChange={setSimulate} api={api} draft={draft} graph={graph} instances={instances} />
      <CommitDialog open={commitOpen} onOpenChange={setCommitOpen} draft={draft} api={api} />
    </div>
  );
}

export { autoCooldownSecs };
