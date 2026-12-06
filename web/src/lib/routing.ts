import type {
  ChangesetSummary,
  ChangesetView,
  CommitOutcome,
  DraftDiff,
  ErrorClass,
  Fragment,
  GraphCatalog,
  InstanceView,
  Op,
  Overview,
  RouteGraph,
  RouteNode,
  RouteTrace,
  Scope,
  SessionView,
  SimulateInput,
  ValidationReport,
  When,
  Apply,
  CommitRecord,
} from "@/types/routing";

/** A refusal from the routing API, with its stable `code` and the rest of its envelope. */
export class RoutingError extends Error {
  readonly status: number;
  readonly code: string;
  readonly detail: Record<string, unknown>;

  constructor(status: number, code: string, message: string, detail: Record<string, unknown>) {
    super(message);
    this.name = "RoutingError";
    this.status = status;
    this.code = code;
    this.detail = detail;
  }
}

/** Sends one routing API call; resolves the JSON answer (`null` for an empty one). */
export type RoutingTransport = (path: string, init?: { method?: string; body?: unknown }) => Promise<unknown>;

const enc = encodeURIComponent;

function query(params: Record<string, string | number | boolean | undefined | null>): string {
  const parts = Object.entries(params)
    .filter(([, v]) => v !== undefined && v !== null && v !== "" && v !== false)
    .map(([k, v]) => `${k}=${enc(String(v))}`);
  return parts.length > 0 ? `?${parts.join("&")}` : "";
}

/** Liftgate's routing API: graphs, changesets, sessions, traces and instances. */
export class RoutingApi {
  private readonly send: RoutingTransport;

  constructor(send: RoutingTransport) {
    this.send = send;
  }

  private get<T>(path: string): Promise<T> {
    return this.send(path) as Promise<T>;
  }

  private post<T>(path: string, body: unknown = {}): Promise<T> {
    return this.send(path, { method: "POST", body }) as Promise<T>;
  }

  overview(): Promise<Overview> {
    return this.get("/api/routing");
  }

  history(): Promise<CommitRecord[]> {
    return this.get("/api/routing/history");
  }

  instances(): Promise<InstanceView[]> {
    return this.get("/api/instances");
  }

  graph(id: string): Promise<RouteGraph> {
    return this.get(`/api/routes/${enc(id)}`);
  }

  catalog(id: string): Promise<GraphCatalog> {
    return this.get(`/api/routes/${enc(id)}/catalog`);
  }

  revisions(id: string): Promise<{ revisions: number[] }> {
    return this.get(`/api/routes/${enc(id)}/revisions`);
  }

  revision(id: string, revision: number): Promise<RouteGraph> {
    return this.get(`/api/routes/${enc(id)}/revisions/${revision}`);
  }

  changesets(): Promise<ChangesetSummary[]> {
    return this.get("/api/changesets");
  }

  changeset(id: string): Promise<ChangesetView> {
    return this.get(`/api/changesets/${enc(id)}`);
  }

  open(scope: Scope): Promise<ChangesetView> {
    return this.post("/api/changesets", { scope });
  }

  apply(id: string, ops: Op[]): Promise<ChangesetView> {
    return this.post(`/api/changesets/${enc(id)}/ops`, { ops });
  }

  undo(id: string): Promise<ChangesetView> {
    return this.post(`/api/changesets/${enc(id)}/undo`);
  }

  redo(id: string): Promise<ChangesetView> {
    return this.post(`/api/changesets/${enc(id)}/redo`);
  }

  diff(id: string): Promise<DraftDiff> {
    return this.get(`/api/changesets/${enc(id)}/diff`);
  }

  validate(id: string): Promise<ValidationReport> {
    return this.post(`/api/changesets/${enc(id)}/validate`);
  }

  simulate(id: string, input: SimulateInput): Promise<RouteTrace> {
    return this.post(`/api/changesets/${enc(id)}/simulate`, input);
  }

  commit(id: string, opts: { message?: string; apply?: Apply; rebase?: boolean } = {}): Promise<CommitOutcome> {
    return this.post(`/api/changesets/${enc(id)}/commit`, opts);
  }

  discard(id: string): Promise<unknown> {
    return this.send(`/api/changesets/${enc(id)}`, { method: "DELETE" });
  }

  saveAs(
    id: string,
    save: { id: string; name?: string; switch_session?: boolean; bind_harness?: string; message?: string },
  ): Promise<CommitOutcome> {
    return this.post(`/api/changesets/${enc(id)}/save-as`, save);
  }

  sessions(filter: { harness?: string; route?: string; instance?: string; active?: boolean; limit?: number } = {}): Promise<SessionView[]> {
    return this.get(`/api/sessions${query(filter)}`);
  }

  session(id: string): Promise<SessionView> {
    return this.get(`/api/sessions/${enc(id)}`);
  }

  sessionTraces(id: string, limit = 20): Promise<RouteTrace[]> {
    return this.get(`/api/sessions/${enc(id)}/traces${query({ limit })}`);
  }

  endSession(id: string): Promise<{ ended: boolean }> {
    return this.post(`/api/sessions/${enc(id)}/end`);
  }

  traces(filter: { session?: string; route?: string; instance?: string; status?: string; limit?: number } = {}): Promise<RouteTrace[]> {
    return this.get(`/api/traces${query(filter)}`);
  }

  trace(id: string): Promise<RouteTrace> {
    return this.get(`/api/traces/${enc(id)}`);
  }

  clearCooldowns(instance: string, model?: string): Promise<{ cleared: boolean }> {
    return this.send(`/api/instances/${enc(instance)}/cooldowns${query({ model })}`, { method: "DELETE" }) as Promise<{
      cleared: boolean;
    }>;
  }
}

/** Error classes a transition can name, grouped as the condition editor shows them. */
export const ERROR_GROUPS: ReadonlyArray<{ key: "quota" | "auth" | "upstream" | "request"; classes: ErrorClass[] }> = [
  { key: "quota", classes: ["quota_exhausted", "rate_limited"] },
  { key: "auth", classes: ["auth_failed", "model_unavailable", "context_overflow"] },
  { key: "upstream", classes: ["upstream_unavailable", "timeout", "connection", "protocol"] },
  { key: "request", classes: ["invalid_request"] },
];

/** The automatic cooldown of a class, in seconds; `null` none, `Infinity` until cleared. */
export function autoCooldownSecs(cls: ErrorClass): number | null {
  switch (cls) {
    case "quota_exhausted":
      return 300;
    case "rate_limited":
      return 30;
    case "auth_failed":
      return Number.POSITIVE_INFINITY;
    case "model_unavailable":
      return 600;
    case "upstream_unavailable":
    case "timeout":
    case "connection":
      return 30;
    default:
      return null;
  }
}

/** One stage of a graph as the editor lays it out: a chain's stage, or the whole root. */
export interface Stage {
  index: number;
  node: RouteNode;
  /** What moves a request into it (every stage but the first). */
  when?: When;
}

/** The graph's stages, top to bottom. */
export function stagesOf(graph: RouteGraph): Stage[] {
  const root = graph.root;
  if (root.kind === "chain") {
    return (root.stages ?? []).map((node, index) => ({ index, node, when: index > 0 ? node.when : undefined }));
  }
  return [{ index: 0, node: root }];
}

/** A member a pool shows: one it lists, or an instance its automatic membership adds. */
export interface Member {
  node: RouteNode;
  /** Added by `auto_members`: not in the document. */
  auto: boolean;
}

/** A pool's members, explicit ones first, then the instances automatic membership adds. */
export function membersOf(pool: RouteNode, instances: readonly InstanceView[]): Member[] {
  const explicit = (pool.members ?? []).map((node) => ({ node, auto: false }));
  const auto = pool.auto_members;
  if (!auto) return explicit;
  const named = new Set((pool.members ?? []).map((m) => m.instance).filter((x): x is string => !!x));
  const excluded = new Set(auto.exclude ?? []);
  const added = instances
    .filter((i) => i.automatic && !excluded.has(i.id) && !named.has(i.id))
    .map((i) => ({
      node: {
        id: `${pool.id ?? "root"}.${i.id}`,
        kind: "instance" as const,
        instance: i.id,
        weight: auto.weights?.[i.id],
      },
      auto: true,
    }));
  return [...explicit, ...added];
}

/** Every node id in the graph. */
export function nodeIds(graph: RouteGraph): Set<string> {
  const ids = new Set<string>();
  const walk = (n: RouteNode): void => {
    if (n.id) ids.add(n.id);
    for (const c of [...(n.members ?? []), ...(n.stages ?? [])]) walk(c);
  };
  walk(graph.root);
  return ids;
}

/** `base`, or `base-2`, `base-3`, … — the first id the graph does not use. */
export function freshId(graph: RouteGraph, base: string): string {
  const taken = nodeIds(graph);
  if (!taken.has(base)) return base;
  for (let n = 2; ; n += 1) {
    const id = `${base}-${n}`;
    if (!taken.has(id)) return id;
  }
}

/** Finds a node and its parent. */
export function locate(graph: RouteGraph, id: string): { node: RouteNode; parent: RouteNode | null } | null {
  const walk = (n: RouteNode, parent: RouteNode | null): { node: RouteNode; parent: RouteNode | null } | null => {
    if (n.id === id) return { node: n, parent };
    for (const c of [...(n.members ?? []), ...(n.stages ?? [])]) {
      const hit = walk(c, n);
      if (hit) return hit;
    }
    return null;
  };
  return walk(graph.root, null);
}

/** Ops that add `instances` side by side in `stage` (wrapping a lone instance into a pool first). */
export function addMembersOps(graph: RouteGraph, stage: RouteNode, instances: readonly string[]): Op[] {
  const route = graph.id;
  const nodes = instances.map((instance) => ({ kind: "instance" as const, instance }));
  if (stage.kind === "pool" && stage.id) {
    return nodes.map((node) => ({ op: "add", route, parent: stage.id as string, node }));
  }
  if (!stage.id) return [];
  const pool = freshId(graph, "pool");
  return [
    { op: "wrap", route, nodes: [stage.id], kind: "pool", id: pool },
    ...nodes.map((node): Op => ({ op: "add", route, parent: pool, node })),
  ];
}

/** Ops that add a fallback stage of `instances` below the graph's last stage, taking `when`. */
export function addStageOps(graph: RouteGraph, instances: readonly string[], when: When): Op[] {
  const route = graph.id;
  const stage: RouteNode = {
    kind: "pool",
    select: "priority",
    when,
    members: instances.map((instance) => ({ kind: "instance", instance })),
  };
  if (graph.root.kind === "chain" && graph.root.id) {
    return [{ op: "add", route, parent: graph.root.id, node: stage }];
  }
  if (!graph.root.id) return [];
  const chain = freshId(graph, "chain");
  return [
    { op: "wrap", route, nodes: [graph.root.id], kind: "chain", id: chain },
    { op: "add", route, parent: chain, node: stage },
  ];
}

/** The fragment a copy puts on the clipboard. */
export function fragmentOf(nodes: readonly RouteNode[]): Fragment {
  return { liftgate: "route-fragment", version: 1, nodes: nodes.map((n) => structuredClone(n)) };
}

/** A fragment from pasted text: a fragment, a node, a list of nodes, or a whole graph. */
export function parseFragment(text: string): Fragment | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  const isNode = (v: unknown): v is RouteNode =>
    typeof v === "object" && v !== null && typeof (v as { kind?: unknown }).kind === "string";
  if (typeof value !== "object" || value === null) return null;
  const obj = value as Record<string, unknown>;
  if (obj.liftgate === "route-fragment" && Array.isArray(obj.nodes) && obj.nodes.every(isNode)) {
    return fragmentOf(obj.nodes);
  }
  if (Array.isArray(value) && value.length > 0 && value.every(isNode)) return fragmentOf(value);
  if (isNode(value)) return fragmentOf([value]);
  if (isNode(obj.root)) return fragmentOf([obj.root]);
  return null;
}

/** The draft of graph `id` in a changeset, when it has one. */
export function draftGraph(view: ChangesetView | null | undefined, id: string): RouteGraph | null {
  if (!view) return null;
  if (view.session) return view.session.graph;
  return view.config?.graphs[id] ?? null;
}

/** Whether a scope is the configuration's. */
export const isConfigScope = (scope: Scope): scope is "config" => scope === "config";

/** "4 m 10 s" style countdown. */
export function remaining(untilMs: number, nowMs: number): string {
  const secs = Math.max(0, Math.round((untilMs - nowMs) / 1000));
  if (secs >= 86_400) return "∞";
  if (secs >= 3600) return `${Math.floor(secs / 3600)} h ${Math.floor((secs % 3600) / 60)} m`;
  if (secs >= 60) return `${Math.floor(secs / 60)} m ${secs % 60} s`;
  return `${secs} s`;
}
