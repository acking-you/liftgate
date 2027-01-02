import type {
  ChangesetView,
  CommitOutcome,
  DraftDiff,
  ErrorClass,
  FailureStats,
  Fragment,
  GraphCatalog,
  GroupMember,
  InstanceView,
  ModelGroup,
  ModelRule,
  Op,
  Overview,
  RevisionDiff,
  RouteGraph,
  RouteNode,
  RouteTrace,
  RoutingEvent,
  RoutingSettings,
  SavedFragment,
  Scope,
  SessionView,
  SimulateInput,
  When,
  Apply,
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
export type RoutingTransport = (
  path: string,
  init?: { method?: string; body?: unknown; headers?: Record<string, string>; signal?: AbortSignal },
) => Promise<unknown>;

/** Follow each event's JSON and resync current state after a gap in the stream. */
export type RoutingStream = (
  path: string,
  event: string,
  onData: (data: unknown) => void,
  hooks?: {
    onResume?: () => void;
    backfill?: (signal: AbortSignal) => Promise<void>;
  },
) => () => void;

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
  private readonly stream: RoutingStream | null;

  constructor(send: RoutingTransport, stream: RoutingStream | null = null) {
    this.send = send;
    this.stream = stream;
  }

  /** Routing changes as they happen (commits, drafts, settings, fragments). */
  events(onEvent: (event: RoutingEvent) => void, onResume?: () => void): () => void {
    return this.stream ? this.stream("/api/routing/events", "routing", (data) => onEvent(data as RoutingEvent), { onResume }) : () => undefined;
  }

  /** Merge retained traces with new events in the graph editor. */
  traceStream(route: string, onTraces: (traces: RouteTrace[]) => void): () => void {
    if (!this.stream) return () => undefined;
    return this.stream("/api/traces/stream", "trace", (data) => onTraces([data as RouteTrace]), {
      backfill: async (signal) => {
        const traces = await this.traces({ route, limit: 100 }, signal);
        if (!signal.aborted) onTraces(traces);
      },
    });
  }

  defaultModel(): Promise<{ default_model: string }> {
    return this.get("/api/settings/default-model");
  }

  setDefaultModel(model: string, force = false): Promise<{ default_model: string }> {
    return this.send("/api/settings/default-model", { method: "PUT", body: { model, force } }) as Promise<{ default_model: string }>;
  }

  settings(): Promise<RoutingSettings> {
    return this.get("/api/routing/settings");
  }

  setSettings(settings: RoutingSettings): Promise<RoutingSettings> {
    return this.send("/api/routing/settings", { method: "PUT", body: settings }) as Promise<RoutingSettings>;
  }

  fragments(): Promise<SavedFragment[]> {
    return this.get("/api/fragments");
  }

  saveFragment(
    name: string,
    body: { description?: string; fragment?: Fragment; from?: { route: string; nodes: string[] } },
  ): Promise<SavedFragment> {
    return this.send(`/api/fragments/${enc(name)}`, { method: "PUT", body }) as Promise<SavedFragment>;
  }

  deleteFragment(name: string): Promise<{ deleted: boolean }> {
    return this.send(`/api/fragments/${enc(name)}`, { method: "DELETE" }) as Promise<{ deleted: boolean }>;
  }

  failureStats(route?: string, windowMs?: number): Promise<FailureStats> {
    return this.get(`/api/traces/stats${query({ route, window_ms: windowMs })}`);
  }

  revisionDiff(id: string, from: number, to?: number): Promise<RevisionDiff> {
    return this.get(`/api/routes/${enc(id)}/diff${query({ from, to })}`);
  }

  /** The models a draft graph serves (graph `route` of a config draft). */
  draftCatalog(id: string, route?: string): Promise<GraphCatalog> {
    return this.get(`/api/changesets/${enc(id)}/catalog${query({ route })}`);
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

  instances(): Promise<InstanceView[]> {
    return this.get("/api/instances");
  }

  /** Each instance's model ids. */
  async instanceModels(): Promise<Record<string, string[]>> {
    const all = await this.get<InstanceView[]>("/api/instances?models=true");
    return Object.fromEntries(all.map((i) => [i.id, [...(i.model_ids ?? [])].sort()]));
  }

  graph(id: string): Promise<RouteGraph> {
    return this.get(`/api/routes/${enc(id)}`);
  }

  catalog(id: string): Promise<GraphCatalog> {
    return this.get(`/api/routes/${enc(id)}/catalog`);
  }

  revision(id: string, revision: number): Promise<RouteGraph> {
    return this.get(`/api/routes/${enc(id)}/revisions/${revision}`);
  }

  changeset(id: string): Promise<ChangesetView> {
    return this.get(`/api/changesets/${enc(id)}`);
  }

  open(scope: Scope): Promise<ChangesetView> {
    return this.post("/api/changesets", { scope });
  }

  /** Applies `ops`; with `version`, only to that version of the draft (412 otherwise). */
  apply(id: string, ops: Op[], version?: number): Promise<ChangesetView> {
    const headers = version !== undefined ? { "If-Match": `"v${version}"` } : undefined;
    return this.send(`/api/changesets/${enc(id)}/ops`, { method: "POST", body: { ops }, headers }) as Promise<ChangesetView>;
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

  traces(
    filter: { session?: string; route?: string; instance?: string; status?: string; limit?: number } = {},
    signal?: AbortSignal,
  ): Promise<RouteTrace[]> {
    return this.send(`/api/traces${query(filter)}`, { signal }) as Promise<RouteTrace[]>;
  }

  clearCooldowns(instance: string, model?: string): Promise<{ cleared: boolean }> {
    return this.send(`/api/instances/${enc(instance)}/cooldowns${query({ model })}`, { method: "DELETE" }) as Promise<{
      cleared: boolean;
    }>;
  }
}

/** Error classes a transition can name, grouped as the condition editor shows them. */
export const ERROR_GROUPS: ReadonlyArray<{ key: "quota" | "auth" | "upstream" | "request"; classes: Exclude<ErrorClass, "unknown">[] }> = [
  { key: "quota", classes: ["quota_exhausted", "rate_limited"] },
  { key: "auth", classes: ["auth_failed", "model_unavailable", "context_overflow"] },
  { key: "upstream", classes: ["upstream_unavailable", "timeout", "connection", "protocol"] },
  { key: "request", classes: ["invalid_request"] },
];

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

/** The cards a stage shows side by side: a pool's members, or the stage node itself. */
export function stageMembers(stage: RouteNode, instances: readonly InstanceView[]): Member[] {
  return stage.kind === "pool" ? membersOf(stage, instances) : [{ node: stage, auto: false }];
}

/** A card the editor acts on: a node of the graph, or a member automatic membership adds. */
export interface NodeTarget {
  node: RouteNode;
  /** The pool whose automatic membership adds it (it is not in the document). */
  auto: { pool: RouteNode } | null;
  /** The graph's root, which is neither moved nor removed. */
  isRoot: boolean;
}

/** How an instance card reads: ready, cooling down, unavailable, or no such instance. */
export type InstanceStatus = "ready" | "cooling" | "unavailable" | "missing";

/** The status of `instance`, and until when it cools; a cooldown of only some of its models does not count. */
export function statusOf(
  instance: string | undefined,
  instances: readonly InstanceView[],
  now: number,
): { status: InstanceStatus; until?: number } {
  const view = instances.find((i) => i.id === instance);
  if (!view) return { status: "missing" };
  const cooling = view.cooldowns.filter((c) => c.until_ms > now && !c.model && !c.quota_group);
  if (cooling.length > 0) return { status: "cooling", until: Math.max(...cooling.map((c) => c.until_ms)) };
  return { status: view.ready ? "ready" : "unavailable" };
}

/**
 * The cooldown of only some of `instance`'s models that ends last: of `model` when `node` always
 * sends one, of any without.
 */
export function partlyCooling(node: RouteNode, instances: readonly InstanceView[], now: number): { what: string; until: number } | null {
  const fixed = fixedModel(node.models)?.toLowerCase();
  const held = (instances.find((i) => i.id === node.instance)?.cooldowns ?? []).filter((c) => {
    if (c.until_ms <= now || (!c.model && !c.quota_group)) return false;
    if (!fixed) return true;
    return c.model ? c.model.toLowerCase() === fixed : (c.quota_group?.families ?? []).some((family) => fixed.includes(family.toLowerCase()));
  });
  const last = held.sort((a, b) => b.until_ms - a.until_ms)[0];
  return last ? { what: last.quota_group?.label ?? last.model ?? "", until: last.until_ms } : null;
}

/** A node's children: a pool's members, then a chain's stages. */
export function childrenOf(node: RouteNode): RouteNode[] {
  return [...(node.members ?? []), ...(node.stages ?? [])];
}

/** Every node id in the graph. */
function nodeIds(graph: RouteGraph): Set<string> {
  const ids = new Set<string>();
  const walk = (n: RouteNode): void => {
    if (n.id) ids.add(n.id);
    for (const c of childrenOf(n)) walk(c);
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
    for (const c of childrenOf(n)) {
      const hit = walk(c, n);
      if (hit) return hit;
    }
    return null;
  };
  return walk(graph.root, null);
}

/** An instance to add, and the model every request is sent there with (none: the requested one). */
export interface NewMember {
  instance: string;
  model?: string;
}

/** The rule that sends every request with `model`, whatever model it asks for. */
export function fixedRule(model: string): ModelRule {
  return { only: [model], map: { "*": model } };
}

/** The model `rule` sends every request with, when it is a {@link fixedRule}. */
export function fixedModel(rule: ModelRule | undefined): string | null {
  const model = rule?.map?.["*"];
  if (!model || Object.keys(rule?.map ?? {}).length !== 1 || (rule?.except ?? []).length > 0) return null;
  return rule?.only?.length === 1 && rule.only[0] === model ? model : null;
}

/** The node that adds `member`. */
export function memberNode({ instance, model }: NewMember): RouteNode {
  return { kind: "instance", instance, ...(model?.trim() ? { models: fixedRule(model.trim()) } : {}) };
}

/** A node's name on a column or in a list: its instance, with the model it always uses. */
export function nodeLabel(node: RouteNode): string {
  const model = fixedModel(node.models);
  if (node.instance) return model ? `${node.instance} · ${model}` : node.instance;
  return node.route ? `route:${node.route}` : (node.id ?? "");
}

/** One instance for each account with a CLI on the gateway's machine among `ids`. */
export function accountsOf(ids: readonly string[], instances: readonly InstanceView[]): string[] {
  const out: InstanceView[] = [];
  for (const id of new Set(ids)) {
    const view = instances.find((i) => i.id === id);
    if (view?.local_cli && !out.some((o) => o.same_account?.includes(id))) out.push(view);
  }
  return out.map((i) => i.id);
}

/** Ops that add `members` side by side in `stage` (wrapping a lone instance into a pool first). */
export function addMembersOps(graph: RouteGraph, stage: RouteNode, members: readonly NewMember[]): Op[] {
  const route = graph.id;
  const nodes = members.map(memberNode);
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

/**
 * The op that leaves `instances` out of `pool`'s automatic members. It replaces the whole
 * `auto_members` field, so every exclusion from one pool goes in one op.
 */
export function excludeAutoOp(graph: RouteGraph, pool: RouteNode, instances: readonly string[]): Op {
  const auto = { ...(pool.auto_members ?? {}) };
  auto.exclude = [...new Set([...(auto.exclude ?? []), ...instances])];
  return { op: "update", route: graph.id, node: pool.id ?? "root", set: { auto_members: auto } };
}

/**
 * Ops that remove `targets`: automatic members are excluded from their pool, one update per pool
 * ahead of the removals; other nodes are removed, never the root.
 */
export function removeOps(graph: RouteGraph, targets: readonly NodeTarget[]): Op[] {
  const excluded = new Map<string, { pool: RouteNode; instances: string[] }>();
  const removals: Op[] = [];
  for (const x of targets) {
    if (!x.node.id) continue;
    if (x.auto) {
      const key = x.auto.pool.id ?? "root";
      const entry = excluded.get(key) ?? { pool: x.auto.pool, instances: [] };
      entry.instances.push(x.node.instance ?? "");
      excluded.set(key, entry);
    } else if (!x.isRoot) {
      removals.push({ op: "remove", route: graph.id, node: x.node.id });
    }
  }
  return [...[...excluded.values()].map((e) => excludeAutoOp(graph, e.pool, e.instances)), ...removals];
}

/** The fragment a copy puts on the clipboard. */
export function fragmentOf(nodes: readonly RouteNode[]): Fragment {
  return { liftgate: "route-fragment", version: 1, nodes: nodes.map((n) => structuredClone(n)) };
}

/** `nodes` without their own ids, which a paste gives anew. */
export function withoutIds(nodes: readonly RouteNode[]): RouteNode[] {
  return nodes.map(({ id: _id, ...node }) => node);
}

/** A saved fragment in a few words: its description, else what it holds. */
export function fragmentSummary(saved: SavedFragment): string {
  return saved.description || saved.fragment.nodes.map((n) => n.instance ?? n.route ?? n.kind).join(", ");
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

/** "4 m 10 s" style countdown. */
export function remaining(untilMs: number, nowMs: number): string {
  const secs = Math.max(0, Math.round((untilMs - nowMs) / 1000));
  if (secs >= 86_400) return "∞";
  if (secs >= 3600) return `${Math.floor(secs / 3600)} h ${Math.floor((secs % 3600) / 60)} m`;
  if (secs >= 60) return `${Math.floor(secs / 60)} m ${secs % 60} s`;
  return `${secs} s`;
}

/** Where each card of the editor is: stages top to bottom, members left to right. */
export type Grid = string[][];

/** The editor's grid of node ids (a stage's members, or the stage node itself). */
export function gridOf(graph: RouteGraph, instances: readonly InstanceView[]): Grid {
  return stagesOf(graph).map((s) => stageMembers(s.node, instances).map((m) => m.node.id ?? ""));
}

/**
 * Every instance the graph routes to, in the order it names them: with the first instance node
 * that names it, or `null` for one only automatic membership adds.
 */
export function graphInstances(
  graph: RouteGraph,
  instances: readonly InstanceView[],
): Array<{ id: string; node: RouteNode | null }> {
  const seen = new Map<string, RouteNode | null>();
  const walk = (n: RouteNode): void => {
    if (n.kind === "instance" && n.instance && !seen.has(n.instance)) seen.set(n.instance, n);
    for (const c of childrenOf(n)) walk(c);
    const auto = n.auto_members;
    if (auto) {
      for (const i of instances) if (i.automatic && !seen.has(i.id) && !(auto.exclude ?? []).includes(i.id)) seen.set(i.id, null);
    }
  };
  walk(graph.root);
  return [...seen].map(([id, node]) => ({ id, node }));
}

/** The card next to `id` in direction `dir` (the first card when nothing is selected). */
export function neighbor(grid: Grid, id: string | null, dir: "left" | "right" | "up" | "down"): string | null {
  const first = grid.find((row) => row.length > 0)?.[0] ?? null;
  if (!id) return first;
  const r = grid.findIndex((row) => row.includes(id));
  if (r < 0) return first;
  const row = grid[r] ?? [];
  const c = row.indexOf(id);
  switch (dir) {
    case "left":
      return row[Math.max(0, c - 1)] ?? id;
    case "right":
      return row[Math.min(row.length - 1, c + 1)] ?? id;
    case "up":
    case "down": {
      const step = dir === "up" ? -1 : 1;
      for (let next = r + step; next >= 0 && next < grid.length; next += step) {
        const target = grid[next] ?? [];
        if (target.length > 0) return target[Math.min(c, target.length - 1)] ?? id;
      }
      return id;
    }
  }
}

/** One row of the model coverage: a model, the share each member gets of it. */
export interface CoverageRow {
  model: string;
  /** Member node id → share in percent (0–100), in the first stage that serves the model. */
  shares: Record<string, number>;
  /** Members that serve it only in a later (fallback) stage. */
  fallback: Record<string, boolean>;
  /** Served by one instance only. */
  single: boolean;
  /** A model group: its shares are the group's weights, edited with the group. */
  group: boolean;
}

/** The coverage of `catalog`: each serve counts in the column `columnOf` names (none: skipped). */
export function coverageRows(
  catalog: GraphCatalog,
  columnOf: (serve: GraphCatalog["models"][number]["served_by"][number]) => string | undefined,
  stageOf: (serve: GraphCatalog["models"][number]["served_by"][number]) => number = () => 0,
): CoverageRow[] {
  return catalog.models
    .filter((m) => !m.qualified)
    .map((m) => {
      const shares: Record<string, number> = {};
      const fallback: Record<string, boolean> = {};
      // Requests go to the first stage that serves the model; later ones take them over only
      // after a failure.
      const first = Math.min(...m.served_by.map(stageOf));
      for (const serve of m.served_by) {
        const key = columnOf(serve);
        if (key === undefined) continue;
        if (stageOf(serve) === first) shares[key] = Math.round(((shares[key] ?? 0) + serve.share * 100) * 10) / 10;
        else fallback[key] = true;
      }
      const instances = new Set(m.served_by.map((s) => s.instance));
      return { model: m.id, shares, fallback, single: instances.size <= 1, group: m.group === true };
    })
    .sort((a, b) => a.model.localeCompare(b.model));
}

/** Each instance's own models in `catalog` (not groups, not `model@instance` entries), sorted. */
export function modelsByInstance(catalog: GraphCatalog): Record<string, string[]> {
  const out: Record<string, Set<string>> = {};
  for (const model of catalog.models) {
    if (model.qualified || model.group) continue;
    for (const serve of model.served_by) {
      (out[serve.instance] ??= new Set()).add(serve.served_as ?? model.id);
    }
  }
  return Object.fromEntries(Object.entries(out).map(([id, models]) => [id, [...models].sort()]));
}

/** Models several instances share side by side and no group names yet: what a new group can start from. */
export function sharedModels(catalog: GraphCatalog): string[] {
  const sharing = (m: GraphCatalog["models"][number]): number =>
    new Set(m.served_by.filter((s) => !s.fallback).map((s) => s.instance)).size;
  return catalog.models
    .filter((m) => !m.qualified && !m.group && sharing(m) > 1)
    .map((m) => m.id)
    .sort();
}

/** A group of every instance that serves `model` in `catalog`, each once with weight 1. */
export function groupFromModel(catalog: GraphCatalog, model: string): ModelGroup {
  const entry = catalog.models.find((m) => m.id === model && !m.qualified);
  const members: GroupMember[] = [];
  for (const serve of entry?.served_by ?? []) {
    if (members.some((m) => m.instance === serve.instance)) continue;
    const served = serve.served_as ?? model;
    members.push(served === model ? { instance: serve.instance, weight: 1 } : { instance: serve.instance, model: served, weight: 1 });
  }
  return { members };
}

/**
 * The group as it is sent: rows without an instance dropped, text trimmed, weights whole
 * numbers. Keys this dashboard does not know stay as they are.
 */
export function normalizeGroup(group: ModelGroup): ModelGroup {
  const members = group.members
    .filter((m) => m.instance.trim() !== "")
    .map((m): GroupMember => {
      const { model, weight, ...rest } = m;
      const out: GroupMember = { ...rest, instance: m.instance.trim() };
      if (model?.trim()) out.model = model.trim();
      if (weight !== undefined && weight !== 1) out.weight = Math.max(0, Math.floor(weight));
      return out;
    });
  const { label, ...rest } = group;
  return label?.trim() ? { ...rest, label: label.trim(), members } : { ...rest, members };
}

/** Why a model group cannot be saved. */
export type GroupProblem = "name" | "taken" | "members" | "duplicate" | "weights";

/**
 * What keeps `group` (as [`normalizeGroup`] leaves it) from being saved as `name`: a name that
 * is empty, holds an `@` (it picks a member) or spaces at its ends, or that another group has
 * (`taken`); no member; an instance twice; no member with a weight above 0.
 */
export function groupProblem(name: string, group: ModelGroup, taken: boolean): GroupProblem | null {
  if (name.trim() === "" || name.trim() !== name || name.includes("@") || name.length > 256) return "name";
  if (taken) return "taken";
  const { members } = group;
  if (members.length === 0) return "members";
  if (new Set(members.map((m) => m.instance)).size < members.length) return "duplicate";
  if (members.every((m) => (m.weight ?? 1) <= 0)) return "weights";
  return null;
}

/**
 * Which member of a pool a compiled leaf lies under: the member itself, a leaf in a group the
 * member is, a member graph's expanded leaf (`<member>:…`) or an automatic member
 * (`<pool>.<instance>`).
 */
export function memberOfLeaf(members: readonly RouteNode[], leaf: string): string | undefined {
  for (const member of members) {
    const id = member.id ?? "";
    if (!id) continue;
    if (leaf === id || leaf.startsWith(`${id}:`) || leaf.startsWith(`${id}.`)) return id;
    const below = (n: RouteNode): boolean =>
      n.id === leaf ||
      (!!n.id && (leaf.startsWith(`${n.id}:`) || leaf.startsWith(`${n.id}.`))) ||
      childrenOf(n).some(below);
    if (below(member)) return id;
  }
  return undefined;
}

/**
 * Ops that move `node` into `parent` at `index`; into a new stage below the last when `parent`
 * is `null` (the node keeps its id, so sessions keep their bindings).
 */
export function moveOps(graph: RouteGraph, node: string, parent: string | null, index?: number): Op[] {
  const route = graph.id;
  if (parent) return [{ op: "move", route, node, parent, index }];
  const stage = freshId(graph, "stage");
  return [
    ...addStageNodeOps(graph, { id: stage, kind: "pool", select: "priority", members: [] }, { errors: ["quota_exhausted"] }),
    { op: "move", route, node, parent: stage },
  ];
}

/** How a card dropped on another goes: wrapped with it in a new pool or chain, into its group, or before it. */
export type DropHow = "pool" | "chain" | "into" | "before";

/** Ops that drop card `moving` on card `onto` as `how` says; none on itself or on the root. */
export function dropOps(graph: RouteGraph, moving: string, onto: string, how: DropHow): Op[] {
  if (moving === onto) return [];
  const parent = locate(graph, onto)?.parent;
  if (!parent?.id) return [];
  const route = graph.id;
  const siblings = childrenOf(parent);
  const index = siblings.findIndex((s) => s.id === onto);
  if (how === "into") return [{ op: "move", route, node: moving, parent: onto }];
  if (how === "before") return [{ op: "move", route, node: moving, parent: parent.id, index }];
  // Only side by side can they be wrapped: a card from elsewhere moves in after `onto` first.
  const beside = siblings.some((s) => s.id === moving);
  return [
    ...(beside ? [] : [{ op: "move" as const, route, node: moving, parent: parent.id, index: index + 1 }]),
    { op: "wrap", route, nodes: [onto, moving], kind: how },
  ];
}

/** Ops that drop card `moving` on a stage: it moves in (a stage that is one node becomes a pool first). */
export function dropOnStageOps(graph: RouteGraph, moving: string, stage: RouteNode): Op[] {
  const route = graph.id;
  if (!stage.id || moving === stage.id) return [];
  if (stage.kind === "pool") {
    return (stage.members ?? []).some((x) => x.id === moving) ? [] : [{ op: "move", route, node: moving, parent: stage.id }];
  }
  const pool = freshId(graph, "pool");
  return [
    { op: "wrap", route, nodes: [stage.id], kind: "pool", id: pool },
    { op: "move", route, node: moving, parent: pool },
  ];
}

/** Ops that add `node` as a new stage below the graph's last one, taking `when`. */
export function addStageNodeOps(graph: RouteGraph, node: RouteNode, when: When): Op[] {
  const route = graph.id;
  const stage: RouteNode = { ...node, when };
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

/** Instances and stages below a node, for a collapsed group's summary. */
export function summarize(node: RouteNode): { instances: number; stages: number } {
  let instances = 0;
  let stages = 0;
  const walk = (n: RouteNode): void => {
    if (n.kind === "instance") instances += 1;
    if (n.kind === "chain") stages += (n.stages ?? []).length;
    for (const c of childrenOf(n)) walk(c);
  };
  walk(node);
  return { instances, stages: Math.max(1, stages) };
}

/**
 * About how many running sessions a commit reaches: those on the graphs it changes (or that
 * refer to them), on harnesses it binds elsewhere, and on the default graph when that changes.
 * A session draft reaches its one session.
 */
export function sessionsReached(diff: DraftDiff, overview: Overview): number {
  if (diff.graph || diff.pins_changed || diff.reset_overlay || diff.use_route !== undefined) return 1;
  const config = diff.config;
  if (!config) return 0;
  const touched = new Set((config.graphs ?? []).map((g) => g.route));
  for (const g of overview.graphs) if ((g.uses ?? []).some((u) => touched.has(u))) touched.add(g.id);
  let n = 0;
  for (const g of overview.graphs) if (touched.has(g.id)) n += g.sessions;
  for (const h of config.harness ?? []) {
    const info = overview.harnesses.find((x) => x.id === h.harness);
    if (info && !touched.has(info.effective)) n += info.sessions;
  }
  if (config.default) {
    for (const h of overview.harnesses) if (!h.route && !touched.has(h.effective)) n += h.sessions;
  }
  return n;
}

