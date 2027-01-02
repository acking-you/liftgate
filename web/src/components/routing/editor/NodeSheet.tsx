import type * as React from "react";
import { useState } from "react";
import { BookmarkPlus, Trash2 } from "lucide-react";
import { Sheet } from "@/components/ui/dialog";
import { Note, Segmented, Select } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import {
  accountsOf,
  excludeAutoOp,
  fixedModel,
  fixedRule,
  type Member,
  membersOf,
  moveOps,
  nodeLabel,
  type NodeTarget,
  type RoutingApi,
  stagesOf,
} from "@/lib/routing";
import type {
  AllCooling,
  GraphSummary,
  InstanceView,
  ModelRule,
  Op,
  ReturnPolicy,
  RouteGraph,
  RouteNode,
  Select as SelectPolicy,
  Stick,
} from "@/types/routing";
import { Coverage, type CoverageColumn } from "../Coverage";
import { useInstanceModels } from "../catalog";
import type { Draft } from "../draft";
import { ModelChoice } from "./ModelChoice";

const csv = (raw: string): string[] =>
  raw
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

/** Properties of the selected node; edits go into the draft. */
export function NodeSheet({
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
  onOpenGraph,
  inline = false,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  draft: Draft;
  graph: RouteGraph;
  graphs: readonly GraphSummary[];
  instances: readonly InstanceView[];
  sessionScope: boolean;
  target: NodeTarget | null;
  onEdit: (ops: Op[]) => Promise<boolean>;
  onEditFailover: (pool: RouteNode) => void;
  onSaveFragment: (node: RouteNode) => void;
  /** Opens the graph a graph node stands for. */
  onOpenGraph: (route: string) => void;
  /** Shown in place, in the editor's side panel, instead of a sheet over the page. */
  inline?: boolean;
}): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.routing.node;
  const node = target?.node;
  const [weight, setWeight] = useState<string>("");
  // The model requests are sent with: the requested one (`null`) or a fixed one; `custom` shows the full rule.
  const [model, setModel] = useState<string | null>(null);
  const [custom, setCustom] = useState(false);
  const [mode, setMode] = useState<"all" | "only" | "except">("all");
  const [list, setList] = useState("");
  const [mapAny, setMapAny] = useState("");
  const [modelWeights, setModelWeights] = useState("");
  const [poolTab, setPoolTab] = useState<"settings" | "coverage">("settings");
  const [loadedFor, setLoadedFor] = useState<string | null>(null);
  const route = graph.id;
  const stages = stagesOf(graph);
  const models = useInstanceModels(api, open && node?.kind === "instance" && !target?.auto);

  // The form follows the node: another node, or new stored values for the fields it edits (an
  // undo, say), so a save never writes back values the draft has left. Other edits keep what was typed.
  const loadKey = `${node?.id ?? ""}@${JSON.stringify([node?.weight, node?.models, node?.model_weights])}`;
  if (node && loadedFor !== loadKey) {
    setLoadedFor(loadKey);
    setWeight(node.weight !== undefined ? String(node.weight) : "");
    const fixed = fixedModel(node.models);
    setModel(fixed);
    setCustom(fixed === null && Object.keys(node.models ?? {}).length > 0);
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
    let rule: ModelRule = {};
    if (custom) {
      if (mode === "only" && csv(list).length > 0) rule.only = csv(list);
      if (mode === "except" && csv(list).length > 0) rule.except = csv(list);
      const map = { ...(node.models?.map ?? {}) };
      if (mapAny.trim()) map["*"] = mapAny.trim();
      else delete map["*"];
      if (Object.keys(map).length > 0) rule.map = map;
    } else if (model !== null) {
      rule = fixedRule(model.trim());
    }
    if (Object.keys(rule).length > 0) set.models = rule;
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
    void onEdit(moveOps(graph, node.id, value === "__new" ? null : value));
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
    label: nodeLabel(mm.node),
    node: mm.auto || mm.node.kind !== "instance" ? null : mm.node,
  }));
  const accounts = accountsOf(
    members.flatMap((mm) => (mm.node.instance ? [mm.node.instance] : [])),
    instances,
  );
  const poolCoverage = (
    <Coverage
      api={api}
      draft={draft}
      graph={graph}
      columns={columns}
      by={{ members: members.map((mm) => mm.node) }}
      sessionScope={sessionScope}
      onEdit={onEdit}
    />
  );
  const heading = (
    <>
      {title} <span className="lg-num text-fg-3">{node?.instance ?? node?.route ?? node?.id}</span>
    </>
  );
  const body = (
    <>
      {node && node.kind === "instance" && (
        <div className="flex flex-col gap-4">
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.weight}</span>
            <input className="lg-input lg-num w-32" type="number" min={0} value={weight} placeholder="1" onChange={(e) => setWeight(e.target.value)} />
          </label>
          {!target?.auto && (
            <>
              <div className="flex flex-col gap-1.5">
                <span className="lg-label">{t.sendWith}</span>
                <ModelChoice
                  value={model}
                  models={models[node.instance ?? ""] ?? []}
                  onChange={setModel}
                  custom={custom}
                  onCustom={setCustom}
                />
                {!custom && model !== null && <p className="lg-hint m-0">{t.sendFixedHint}</p>}
              </div>
              {custom && (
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
              )}
              {custom && (
                <label className="flex flex-col gap-1">
                  <span className="lg-label">{t.map}</span>
                  <span className="flex items-center gap-2 text-[12.5px] text-fg-3">
                    {t.mapAny}
                    <input className="lg-input lg-num flex-1" value={mapAny} placeholder={t.mapPlaceholder} onChange={(e) => setMapAny(e.target.value)} />
                  </span>
                </label>
              )}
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
                  void onEdit([excludeAutoOp(graph, pool, [node.instance ?? ""])]);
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
            <button
              type="button"
              className="lg-btn"
              data-variant="primary"
              disabled={!custom && model !== null && model.trim() === ""}
              onClick={() => void saveInstance()}
            >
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
              <button type="button" className="lg-btn" data-variant="ghost" onClick={() => node.route && onOpenGraph(node.route)}>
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
          {inline && poolTab === "coverage" && (
            // The side panel is too narrow for the matrix: it opens wide, over the page.
            <Sheet open onOpenChange={(o) => !o && setPoolTab("settings")} size="wide" title={heading}>
              {poolCoverage}
            </Sheet>
          )}
          {poolTab === "coverage" && !inline ? (
            poolCoverage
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
              <div className="flex flex-col gap-1.5">
                <label className="flex items-center justify-between gap-2">
                  <span className="lg-label m-0">{t.maxOnline}</span>
                  <input
                    key={`${node.id ?? ""}:${node.max_online ?? ""}`}
                    className="lg-input lg-num w-20"
                    type="number"
                    min={1}
                    max={255}
                    disabled={accounts.length < 2 && node.max_online === undefined}
                    defaultValue={node.max_online ?? ""}
                    placeholder={t.noLimit}
                    onBlur={(e) => {
                      const limit = Math.min(255, Math.floor(Number(e.target.value)));
                      if (e.target.value === "" || limit < 1) {
                        if (node.id && node.max_online !== undefined) void onEdit([{ op: "update", route, node: node.id, clear: ["max_online"] }]);
                      } else if (limit !== node.max_online) setPool({ max_online: limit });
                    }}
                  />
                </label>
                {accounts.length < 2 ? (
                  <p className="lg-hint m-0">
                    {t.maxOnlineNeeds}{" "}
                    <a className="lg-link" href="#/providers">
                      {t.addAccount}
                    </a>
                  </p>
                ) : (
                  <p className="lg-hint m-0">{t.maxOnlineHint}</p>
                )}
                {node.max_online !== undefined && (node.select ?? "weighted") === "weighted" && <Note tone="warn">{t.maxOnlineWeighted}</Note>}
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
    </>
  );
  if (inline) {
    if (!open || !node) return null;
    return (
      <div className="flex flex-col gap-4">
        <h3 className="m-0 flex flex-wrap items-center gap-2 text-[14px] font-semibold text-fg">{heading}</h3>
        {body}
      </div>
    );
  }
  return (
    <Sheet open={open} onOpenChange={onOpenChange} size={poolTab === "coverage" && node?.kind === "pool" ? "wide" : undefined} title={heading}>
      {body}
    </Sheet>
  );
}
