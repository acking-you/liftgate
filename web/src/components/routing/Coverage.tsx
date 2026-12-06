import type * as React from "react";
import { useEffect, useMemo, useState } from "react";
import { Note } from "@/components/ui";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { coverageRows, memberOfLeaf, type RoutingApi, stagesOf } from "@/lib/routing";
import { cn } from "@/lib/utils";
import type { GraphCatalog, Op, RouteGraph, RouteNode } from "@/types/routing";
import type { Draft } from "./draft";

/** Column of the coverage matrix: a member of the pool, or an instance of the graph. */
export interface CoverageColumn {
  id: string;
  label: string;
  /** The explicit instance node a click edits; `null` for automatic members and groups. */
  node: RouteNode | null;
}

/** How a serve finds its column: by pool member, or by instance. */
export type CoverageBy = { members: readonly RouteNode[] } | "instance";

/**
 * The model coverage: rows are models, columns members, cells the share each member gets of
 * the model. Reads the draft's catalog when there is a draft, the live one otherwise. Clicking
 * a cell of an instance member leaves it out of that model (or takes it back), or gives it a
 * weight of its own for that model.
 */
export function Coverage({
  api,
  draft,
  graph,
  columns,
  by,
  sessionScope,
  onEdit,
}: {
  api: RoutingApi;
  draft: Draft;
  graph: RouteGraph;
  columns: readonly CoverageColumn[];
  by: CoverageBy;
  /** A session's tuned graph: only a draft has a catalog of its own. */
  sessionScope: boolean;
  onEdit: (ops: Op[]) => Promise<boolean>;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const [catalog, setCatalog] = useState<GraphCatalog | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [single, setSingle] = useState(false);
  const [cell, setCell] = useState<{ model: string; column: CoverageColumn } | null>(null);
  const [weight, setWeight] = useState("");
  const draftId = draft.view?.id;
  const version = draft.view?.version;

  useEffect(() => {
    let cancelled = false;
    const load = draftId
      ? api.draftCatalog(draftId, sessionScope ? undefined : graph.id)
      : sessionScope
        ? Promise.resolve(null)
        : api.catalog(graph.id);
    load.then(
      (c) => !cancelled && (setCatalog(c), setError(null)),
      (err: unknown) => !cancelled && setError(errorMessage(err)),
    );
    return () => {
      cancelled = true;
    };
  }, [api, draftId, version, graph.id, sessionScope]);

  const rows = useMemo(() => {
    if (!catalog) return [];
    const stages = stagesOf(graph).map((s) => s.node);
    const all = coverageRows(
      catalog,
      (serve) => (by === "instance" ? serve.instance : memberOfLeaf(by.members, serve.node)),
      (serve) => Math.max(0, stages.findIndex((s) => memberOfLeaf([s], serve.node) !== undefined)),
    );
    const q = search.trim().toLowerCase();
    return all.filter((r) => (!q || r.model.toLowerCase().includes(q)) && (!single || r.single));
  }, [catalog, by, graph, search, single]);

  const excluded = (node: RouteNode, model: string): boolean =>
    (node.models?.except ?? []).includes(model) || ((node.models?.only?.length ?? 0) > 0 && !(node.models?.only ?? []).includes(model));

  const toggleModel = async (node: RouteNode, model: string): Promise<void> => {
    if (!node.id) return;
    const models = { ...(node.models ?? {}) };
    const only = models.only ?? [];
    const except = models.except ?? [];
    if (excluded(node, model)) {
      if (only.length > 0) models.only = [...only, model];
      else models.except = except.filter((x) => x !== model);
    } else if (only.length > 0) {
      models.only = only.filter((x) => x !== model);
    } else {
      models.except = [...except, model];
    }
    await onEdit([{ op: "update", route: sessionScope ? undefined : graph.id, node: node.id, set: { models } }]);
    setCell(null);
  };

  const setModelWeight = async (node: RouteNode, model: string): Promise<void> => {
    if (!node.id) return;
    const weights = { ...(node.model_weights ?? {}) };
    if (weight.trim() === "") delete weights[model];
    else weights[model] = Math.max(0, Number(weight));
    const op: Op =
      Object.keys(weights).length > 0
        ? { op: "update", route: sessionScope ? undefined : graph.id, node: node.id, set: { model_weights: weights } }
        : { op: "update", route: sessionScope ? undefined : graph.id, node: node.id, clear: ["model_weights"] };
    await onEdit([op]);
    setCell(null);
  };

  return (
    <div className="flex flex-col gap-2">
      <p className="m-0 text-[12px] text-fg-3">{t.coverageHint}</p>
      <div className="flex flex-wrap items-center gap-3">
        <input className="lg-input w-56" value={search} placeholder={t.coverageSearch} onChange={(e) => setSearch(e.target.value)} />
        <label className="inline-flex items-center gap-1.5 text-[12.5px]">
          <input type="checkbox" checked={single} onChange={(e) => setSingle(e.target.checked)} />
          {t.onlySingle}
        </label>
      </div>
      {error && <Note tone="err">{error}</Note>}
      {rows.length === 0 ? (
        <p className="m-0 text-[12.5px] text-fg-3">{t.noCoverage}</p>
      ) : (
        <div className="lg-table-wrap max-h-[50vh] overflow-auto">
          <table className="lg-table">
            <thead>
              <tr>
                <th>{m.routing.traces.model}</th>
                {columns.map((c) => (
                  <th key={c.id} className="lg-num">
                    {c.label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={row.model}>
                  <td className="lg-num whitespace-nowrap">{row.model}</td>
                  {columns.map((c) => {
                    const share = row.shares[c.id];
                    const off = c.node ? excluded(c.node, row.model) : false;
                    return (
                      <td key={c.id} className="lg-num">
                        <button
                          type="button"
                          disabled={!c.node}
                          className={cn(
                            "min-w-12 rounded-md px-1.5 py-0.5 text-left",
                            c.node && "hover:bg-surface-2",
                            share === undefined && "text-fg-4",
                            off && "line-through",
                          )}
                          onClick={() => {
                            setCell({ model: row.model, column: c });
                            setWeight(c.node?.model_weights?.[row.model]?.toString() ?? "");
                          }}
                        >
                          {share !== undefined ? `${share}%` : row.fallback[c.id] ? t.fallbackCell : "—"}
                        </button>
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {cell?.column.node && (
        <div className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-surface px-3 py-2 text-[12.5px]">
          <span className="lg-num font-medium text-fg">
            {cell.column.label} · {cell.model}
          </span>
          <button type="button" className="lg-btn" data-size="sm" onClick={() => cell.column.node && void toggleModel(cell.column.node, cell.model)}>
            {excluded(cell.column.node, cell.model) ? t.includeModel : t.excludeModel}
          </button>
          <label className="inline-flex items-center gap-1.5">
            {t.modelWeight}
            <input className="lg-input lg-num w-20" type="number" min={0} value={weight} onChange={(e) => setWeight(e.target.value)} />
          </label>
          <button type="button" className="lg-btn" data-size="sm" data-variant="primary" onClick={() => cell.column.node && void setModelWeight(cell.column.node, cell.model)}>
            {m.routing.node.save}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => setCell(null)}>
            {m.common.cancel}
          </button>
        </div>
      )}
    </div>
  );
}
