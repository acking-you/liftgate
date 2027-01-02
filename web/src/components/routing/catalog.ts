import { useEffect, useState } from "react";
import { errorMessage } from "@/lib/api";
import type { RoutingApi } from "@/lib/routing";
import type { GraphCatalog, RouteGraph } from "@/types/routing";
import type { Draft } from "./draft";

/**
 * The catalog of `graph`: the open draft's when there is one, the one in effect otherwise. A
 * session's tuned graph (`sessionScope`) has a catalog only as a draft.
 */
export function useGraphCatalog(
  api: RoutingApi,
  graph: RouteGraph,
  draft: Draft,
  sessionScope = false,
): { catalog: GraphCatalog | null; error: string | null } {
  const [state, setState] = useState<{ catalog: GraphCatalog | null; error: string | null }>({ catalog: null, error: null });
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
      (catalog) => !cancelled && setState({ catalog, error: null }),
      (err: unknown) => !cancelled && setState((prev) => ({ ...prev, error: errorMessage(err) })),
    );
    return () => {
      cancelled = true;
    };
  }, [api, draftId, version, graph.id, sessionScope]);

  return state;
}

/** Each instance's model ids, read once `wanted`. Reading them starts no CLI. */
export function useInstanceModels(api: RoutingApi, wanted: boolean): Record<string, string[]> {
  const [models, setModels] = useState<Record<string, string[]>>({});
  useEffect(() => {
    if (!wanted) return;
    let cancelled = false;
    api.instanceModels().then(
      (all) => !cancelled && setModels(all),
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, [api, wanted]);
  return models;
}
