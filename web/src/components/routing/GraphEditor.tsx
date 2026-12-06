import type * as React from "react";
import { Fragment, useMemo, useState } from "react";
import { ArrowDown, Copy, ClipboardPaste, FlaskConical, Plus, Settings2, Trash2 } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Modal, Sheet } from "@/components/ui/dialog";
import { Dot, Note, Segmented, Select } from "@/components/ui";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import {
  addMembersOps,
  addStageOps,
  autoCooldownSecs,
  draftGraph,
  ERROR_GROUPS,
  fragmentOf,
  locate,
  type Member,
  membersOf,
  parseFragment,
  remaining,
  type RoutingApi,
  stagesOf,
} from "@/lib/routing";
import { cn } from "@/lib/utils";
import type {
  AllCooling,
  CooldownSpec,
  ErrorClass,
  InstanceView,
  Op,
  ReturnPolicy,
  RouteGraph,
  RouteNode,
  RouteTrace,
  Select as SelectPolicy,
  Stick,
  When,
} from "@/types/routing";
import type { ProviderDriverKind } from "@/types/telemetry";
import { CommitDialog, DraftBar, Issues } from "./Changes";
import type { Draft } from "./draft";
import { TraceSteps } from "./Traces";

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
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  initial: When | undefined;
  /** A stage below the first must take something. */
  required: boolean;
  onApply: (when: When) => void;
  onRemove?: () => void;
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

function MemberCard({
  member,
  instances,
  selected,
  onSelect,
  now,
}: {
  member: Member;
  instances: readonly InstanceView[];
  selected: boolean;
  onSelect: () => void;
  now: number;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const node = member.node;
  if (node.kind !== "instance") {
    const children = [...(node.members ?? []), ...(node.stages ?? [])];
    return (
      <button
        type="button"
        onClick={onSelect}
        className={cn(
          "flex min-w-40 flex-col items-start gap-1 rounded-xl border border-dashed border-line bg-surface px-3 py-2.5 text-left",
          selected && "border-accent ring-1 ring-accent",
        )}
      >
        <span className="text-[12px] text-fg-3">{node.kind === "chain" ? t.chain : t.pool} · {node.id}</span>
        <span className="text-[13px] font-medium text-fg">{t.group(children.length)}</span>
        <span className="lg-num truncate text-[11.5px] text-fg-3">
          {children.map((c) => c.instance ?? c.id).filter(Boolean).join(", ")}
        </span>
      </button>
    );
  }
  const view = instances.find((i) => i.id === node.instance);
  const { status, until } = statusOf(node.instance, instances, now);
  const tone = status === "ready" ? "ok" : status === "cooling" ? "warn" : "err";
  const label =
    status === "ready" ? t.ready : status === "cooling" ? t.cooling(remaining(until ?? now, now)) : status === "missing" ? t.unknownInstance : t.unavailable;
  const weight = node.weight ?? 1;
  return (
    <button
      type="button"
      onClick={onSelect}
      className={cn(
        "flex min-w-40 max-w-56 flex-col items-start gap-1 rounded-xl border border-line bg-surface px-3 py-2.5 text-left",
        status === "missing" && "border-err",
        selected && "border-accent ring-1 ring-accent",
      )}
    >
      <span className="flex w-full items-center gap-2">
        {view ? (
          <ProviderLogo provider={{ id: view.id, driver: view.driver as ProviderDriverKind }} size={18} />
        ) : null}
        <span className="lg-num truncate text-[13px] font-medium text-fg">{node.instance}</span>
        {member.auto && <span className="ml-auto text-[11px] text-fg-4">{t.auto_}</span>}
      </span>
      <span className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
        <Dot tone={tone} />
        {label}
      </span>
      <span className="lg-num text-[11.5px] text-fg-3">
        {view ? t.models(view.models) : ""}
        {weight !== 1 ? ` · w${weight}` : ""}
        {node.models?.map?.["*"] ? ` · * → ${node.models.map["*"]}` : ""}
      </span>
    </button>
  );
}

/** The catalog of instances to add, unavailable ones included (they take part once signed in). */
function InstancePicker({
  open,
  onOpenChange,
  instances,
  present,
  onPick,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  instances: readonly InstanceView[];
  present: ReadonlySet<string>;
  onPick: (ids: string[]) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.picker;
  const [picked, setPicked] = useState<string[]>([]);
  return (
    <Modal
      open={open}
      onOpenChange={(next) => {
        if (!next) setPicked([]);
        onOpenChange(next);
      }}
      title={t.title}
      description={t.hint}
    >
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
                  type="checkbox"
                  disabled={already}
                  checked={on}
                  onChange={() => setPicked((p) => (p.includes(i.id) ? p.filter((x) => x !== i.id) : [...p, i.id]))}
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
            setPicked([]);
            onOpenChange(false);
          }}
        >
          {t.add(picked.length)}
        </button>
      </div>
    </Modal>
  );
}

/** Properties of the selected node; edits go into the draft. */
function NodeSheet({
  open,
  onOpenChange,
  graph,
  target,
  onEdit,
  onEditFailover,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  graph: RouteGraph;
  target: { node: RouteNode; auto: { pool: RouteNode } | null; isRoot: boolean } | null;
  onEdit: (ops: Op[]) => Promise<boolean>;
  onEditFailover: (pool: RouteNode) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.node;
  const node = target?.node;
  const [weight, setWeight] = useState<string>("");
  const [mode, setMode] = useState<"all" | "only" | "except">("all");
  const [list, setList] = useState("");
  const [mapAny, setMapAny] = useState("");
  const [modelWeights, setModelWeights] = useState("");
  const [loadedFor, setLoadedFor] = useState<string | null>(null);
  const route = graph.id;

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
        .map(([k, v]) => `${k}=${v}`)
        .join(", "),
    );
  }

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
    const set: Record<string, unknown> = {};
    const clear: string[] = [];
    if (weight === "") clear.push("weight");
    else set.weight = Math.max(0, Number(weight));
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

  const title = node?.kind === "pool" ? t.poolTitle : node?.kind === "chain" ? t.chainTitle : t.instanceTitle;
  return (
    <Sheet open={open} onOpenChange={onOpenChange} title={<>{title} <span className="lg-num text-fg-3">{node?.instance ?? node?.id}</span></>}>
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
            )}
            <button type="button" className="lg-btn" data-variant="primary" onClick={() => void saveInstance()}>
              {t.save}
            </button>
          </div>
        </div>
      )}
      {node && node.kind === "pool" && (
        <div className="flex flex-col gap-4">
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
                    {id} · {t.restore}
                  </button>
                ))}
              </div>
            </div>
          )}
          {!target?.isRoot && (
            <div className="flex gap-2">
              <button type="button" className="lg-btn" data-variant="ghost" onClick={() => node.id && void onEdit([{ op: "unwrap", route, node: node.id }])}>
                {t.unwrap}
              </button>
              <button type="button" className="lg-btn" data-variant="danger" onClick={() => node.id && void onEdit([{ op: "remove", route, node: node.id }])}>
                <Trash2 aria-hidden="true" /> {t.remove}
              </button>
            </div>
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
 * draft, and nothing takes effect until the draft is committed.
 */
export function GraphEditor({
  api,
  graph: live,
  draft,
  instances,
  now,
}: {
  api: RoutingApi;
  graph: RouteGraph;
  draft: Draft;
  instances: readonly InstanceView[];
  now: number;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const whenLabel = useWhenLabel();
  const graph = draftGraph(draft.view, live.id) ?? live;
  const stages = useMemo(() => stagesOf(graph), [graph]);
  const [selected, setSelected] = useState<string | null>(null);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [picker, setPicker] = useState<{ stage: RouteNode | null } | null>(null);
  const [whenFor, setWhenFor] = useState<{ node: RouteNode; field: "when" | "failover"; stage: number } | null>(null);
  const [simulate, setSimulate] = useState(false);
  const [commitOpen, setCommitOpen] = useState(false);
  const [flash, setFlash] = useState<string | null>(null);
  const route = graph.id;
  const edit = (ops: Op[]): Promise<boolean> => draft.edit(ops);

  // Every member, explicit or automatic, by its id.
  const members = useMemo(() => {
    const out = new Map<string, { member: Member; pool: RouteNode | null }>();
    for (const s of stages) {
      if (s.node.kind === "pool") for (const mem of membersOf(s.node, instances)) out.set(mem.node.id ?? "", { member: mem, pool: s.node });
      else out.set(s.node.id ?? "", { member: { node: s.node, auto: false }, pool: null });
    }
    return out;
  }, [stages, instances]);

  const target = useMemo(() => {
    if (!selected) return null;
    const hit = members.get(selected);
    if (hit) return { node: hit.member.node, auto: hit.member.auto && hit.pool ? { pool: hit.pool } : null, isRoot: graph.root.id === selected };
    const found = locate(graph, selected);
    return found ? { node: found.node, auto: null, isRoot: found.parent === null } : null;
  }, [selected, members, graph]);

  const copy = async (): Promise<void> => {
    if (!target) return;
    const { id: _id, ...node } = target.node;
    await navigator.clipboard.writeText(JSON.stringify(fragmentOf([node as RouteNode]), null, 2));
    setFlash(t.copied);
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

  const remove = async (): Promise<void> => {
    if (!target?.node.id) return;
    if (target.auto) {
      const pool = target.auto.pool;
      const auto = { ...(pool.auto_members ?? {}) };
      auto.exclude = [...new Set([...(auto.exclude ?? []), target.node.instance ?? ""])];
      await edit([{ op: "update", route, node: pool.id ?? "root", set: { auto_members: auto } }]);
    } else if (!target.isRoot) {
      await edit([{ op: "remove", route, node: target.node.id }]);
    }
    setSelected(null);
  };

  const onKeyDown = (e: React.KeyboardEvent): void => {
    if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === "c") {
      e.preventDefault();
      void copy();
    } else if (mod && e.key.toLowerCase() === "v") {
      e.preventDefault();
      void paste(e.shiftKey ? "vertical" : "horizontal");
    } else if (mod && e.key.toLowerCase() === "z") {
      e.preventDefault();
      void (e.shiftKey ? draft.redo() : draft.undo());
    } else if (mod && e.key === "Enter") {
      e.preventDefault();
      if (draft.view) setCommitOpen(true);
    } else if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      void remove();
    } else if (e.key === "Enter" && selected) {
      setSheetOpen(true);
    } else if (e.key === "Escape") {
      setSelected(null);
    }
  };

  return (
    <div className="flex flex-col gap-3 outline-none" tabIndex={0} onKeyDown={onKeyDown}>
      <DraftBar draft={draft} api={api} />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="m-0 text-[11.5px] text-fg-4">{t.keys}</p>
        <div className="flex flex-wrap gap-1.5">
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={!target} onClick={() => void copy()}>
            <Copy aria-hidden="true" /> {t.copy}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => void paste("horizontal")}>
            <ClipboardPaste aria-hidden="true" /> {t.paste}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => void paste("vertical")}>
            {t.pasteBelow}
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
      {draft.error && <Note tone="err">{draft.error}</Note>}
      {draft.view && <Issues report={draft.view.report} />}

      <ol className="m-0 flex list-none flex-col gap-0 p-0">
        {stages.map((stage, i) => {
          const pool = stage.node;
          const list: Member[] = pool.kind === "pool" ? membersOf(pool, instances) : [{ node: pool, auto: false }];
          const present = new Set(list.map((mm) => mm.node.instance).filter((x): x is string => !!x));
          return (
            <Fragment key={stage.node.id ?? i}>
              {i > 0 && (
                <li className="flex flex-col items-start py-2 pl-6">
                  <button
                    type="button"
                    className="flex items-center gap-2 rounded-lg px-2 py-1 text-[12px] text-fg-3 hover:bg-surface-2"
                    onClick={() => setWhenFor({ node: stage.node, field: "when", stage: i })}
                    title={t.when}
                  >
                    <ArrowDown className="size-3.5" aria-hidden="true" />
                    <span className="border-b border-dashed border-line">{whenLabel(stage.when)}</span>
                  </button>
                </li>
              )}
              <li className="rounded-2xl border border-line bg-surface-2/40 p-3">
                <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                  <p className="m-0 text-[12.5px] text-fg-2">
                    <span className="font-medium text-fg">{t.stage(i + 1)}</span>
                    {pool.kind === "pool" && (
                      <>
                        {" · "}
                        {t.pool} · {m.routing.select[pool.select ?? "weighted"]} · {m.routing.stick[pool.stick ?? "session"]}
                        {pool.auto_members && ` · ${t.auto}`}
                      </>
                    )}
                    {pool.failover && <span className="text-fg-3"> · {t.failover(whenLabel(pool.failover))}</span>}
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
                        onClick={() => {
                          setSelected(pool.id ?? null);
                          setSheetOpen(true);
                        }}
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
                    <MemberCard
                      key={mem.node.id}
                      member={mem}
                      instances={instances}
                      now={now}
                      selected={selected === mem.node.id}
                      onSelect={() => {
                        setSelected(mem.node.id ?? null);
                        setSheetOpen(true);
                      }}
                    />
                  ))}
                  <button
                    type="button"
                    className="flex min-h-16 min-w-24 items-center justify-center gap-1 rounded-xl border border-dashed border-line px-3 text-[12.5px] text-fg-3 hover:text-fg"
                    onClick={() => setPicker({ stage: pool })}
                    title={t.addMember}
                    aria-label={t.addMember}
                  >
                    <Plus className="size-4" aria-hidden="true" />
                  </button>
                </div>
                <InstancePicker
                  open={picker?.stage === pool}
                  onOpenChange={(o) => !o && setPicker(null)}
                  instances={instances}
                  present={present}
                  onPick={(ids) => void edit(addMembersOps(graph, pool, ids))}
                />
              </li>
            </Fragment>
          );
        })}
      </ol>
      <button
        type="button"
        className="lg-btn self-start"
        onClick={() => setPicker({ stage: null })}
      >
        <Plus aria-hidden="true" /> {t.addStage}
      </button>
      <InstancePicker
        open={picker !== null && picker.stage === null}
        onOpenChange={(o) => !o && setPicker(null)}
        instances={instances}
        present={new Set()}
        onPick={(ids) => void edit(addStageOps(graph, ids, { errors: ["quota_exhausted"] }))}
      />
      {whenFor && (
        <WhenModal
          open
          onOpenChange={(o) => !o && setWhenFor(null)}
          title={whenFor.field === "when" ? m.routing.whenEditor.title(whenFor.stage + 1) : m.routing.whenEditor.failoverTitle}
          initial={whenFor.field === "when" ? whenFor.node.when : whenFor.node.failover}
          required={whenFor.field === "when"}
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
        graph={graph}
        target={target}
        onEdit={edit}
        onEditFailover={(pool) => {
          setSheetOpen(false);
          setWhenFor({ node: pool, field: "failover", stage: 0 });
        }}
      />
      <SimulateModal open={simulate} onOpenChange={setSimulate} api={api} draft={draft} graph={graph} instances={instances} />
      <CommitDialog open={commitOpen} onOpenChange={setCommitOpen} draft={draft} api={api} />
    </div>
  );
}

export { autoCooldownSecs };
