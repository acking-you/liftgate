import { expect, test } from "bun:test";
import {
  addMembersOps,
  addStageNodeOps,
  childrenOf,
  coverageRows,
  dropOnStageOps,
  dropOps,
  excludeAutoOp,
  fragmentOf,
  fragmentSummary,
  freshId,
  graphInstances,
  groupFromModel,
  groupProblem,
  modelsByInstance,
  normalizeGroup,
  sharedModels,
  gridOf,
  locate,
  memberOfLeaf,
  membersOf,
  moveOps,
  neighbor,
  type NodeTarget,
  parseFragment,
  remaining,
  removeOps,
  sessionsReached,
  stageMembers,
  stagesOf,
  statusOf,
  summarize,
  withoutIds,
} from "../src/lib/routing";
import type { GraphCatalog, InstanceView, Overview, RouteGraph, RouteNode } from "../src/types/routing";

const inst = (id: string, extra: Partial<InstanceView> = {}): InstanceView => ({
  id,
  display_name: id,
  driver: "agy_acp",
  ready: true,
  automatic: true,
  enabled: true,
  stateful: true,
  models: 3,
  in_flight: 0,
  cooldowns: [],
  ...extra,
});

const pooled: RouteGraph = {
  id: "default",
  root: { id: "root", kind: "pool", auto_members: { exclude: ["gemini"], weights: { codex: 3 } } },
};

const chained: RouteGraph = {
  id: "coding",
  root: {
    id: "root",
    kind: "chain",
    stages: [
      { id: "main", kind: "pool", members: [{ id: "main.agy", kind: "instance", instance: "agy" }] },
      { id: "backup", kind: "pool", when: { errors: ["quota_exhausted"] }, members: [{ id: "b1", kind: "instance", instance: "anthropic" }] },
    ],
  },
};

test("a chain's stages carry their conditions; any other root is one stage", () => {
  expect(stagesOf(chained).map((s) => [s.node.id, s.when?.errors ?? null])).toEqual([
    ["main", null],
    ["backup", ["quota_exhausted"]],
  ]);
  expect(stagesOf(pooled).map((s) => s.node.id)).toEqual(["root"]);
});

test("automatic members follow the automatic instances, minus exclusions, with their weights", () => {
  const members = membersOf(pooled.root, [inst("agy"), inst("codex"), inst("gemini"), inst("openai", { automatic: false })]);
  expect(members.map((m) => [m.node.instance, m.node.weight ?? 1, m.auto])).toEqual([
    ["agy", 1, true],
    ["codex", 3, true],
  ]);
  expect(members[0]?.node.id).toBe("root.agy");
});

test("adding members wraps a lone instance into a pool, and a fallback stage wraps the root", () => {
  const lone: RouteGraph = { id: "solo", root: { id: "root", kind: "instance", instance: "agy" } };
  expect(addMembersOps(lone, lone.root, ["codex"])).toEqual([
    { op: "wrap", route: "solo", nodes: ["root"], kind: "pool", id: "pool" },
    { op: "add", route: "solo", parent: "pool", node: { kind: "instance", instance: "codex" } },
  ]);
  const when = { errors: ["rate_limited" as const] };
  const stageOf = (instance: string): RouteNode => ({ kind: "pool", select: "priority", members: [{ kind: "instance", instance }] });
  const ops = addStageNodeOps(pooled, stageOf("anthropic"), when);
  expect(ops[0]).toEqual({ op: "wrap", route: "default", nodes: ["root"], kind: "chain", id: "chain" });
  expect(ops[1]).toMatchObject({ op: "add", parent: "chain", node: { kind: "pool", select: "priority", when } });
  expect(addStageNodeOps(chained, stageOf("grok"), when)[0]).toMatchObject({ op: "add", parent: "root" });
});

test("fresh ids skip the ones a graph uses", () => {
  expect(freshId(chained, "main")).toBe("main-2");
  expect(freshId(chained, "spare")).toBe("spare");
  expect(locate(chained, "b1")?.parent?.id).toBe("backup");
});

test("pasted text becomes a fragment whatever shape it has", () => {
  const node = { kind: "instance", instance: "agy" };
  const fragment = fragmentOf([node as never]);
  expect(parseFragment(JSON.stringify(fragment))?.nodes).toEqual([node]);
  expect(parseFragment(JSON.stringify(node))?.nodes).toEqual([node]);
  expect(parseFragment(JSON.stringify([node, node]))?.nodes.length).toBe(2);
  expect(parseFragment(JSON.stringify(chained))?.nodes[0]?.kind).toBe("chain");
  expect(parseFragment("not json")).toBeNull();
  expect(parseFragment(JSON.stringify({ hello: 1 }))).toBeNull();
});

test("countdowns read in the largest units", () => {
  expect(remaining(65_000, 0)).toBe("1 m 5 s");
  expect(remaining(3_700_000, 0)).toBe("1 h 1 m");
  expect(remaining(0, 10)).toBe("0 s");
  expect(remaining(Number.MAX_SAFE_INTEGER, 0)).toBe("∞");
});

test("arrow keys walk the grid: left and right in a stage, up and down across stages", () => {
  const grid = gridOf(chained, []);
  expect(grid).toEqual([["main.agy"], ["b1"]]);
  expect(neighbor(grid, null, "right")).toBe("main.agy");
  expect(neighbor(grid, "main.agy", "down")).toBe("b1");
  expect(neighbor(grid, "b1", "up")).toBe("main.agy");
  expect(neighbor(grid, "b1", "down")).toBe("b1");
  expect(neighbor([["a", "b", "c"], ["d"]], "c", "down")).toBe("d");
  expect(neighbor([["a", "b", "c"]], "a", "left")).toBe("a");
});

test("coverage counts each serve under the member it lies in", () => {
  const catalog: GraphCatalog = {
    route: "coding",
    revision: 1,
    models: [
      {
        id: "gpt-5.4",
        served_by: [
          { instance: "openai", node: "n3", share: 0.7, ready: true },
          { instance: "openai-2", node: "g1:n2", share: 0.3, ready: true },
        ],
      },
      { id: "gemini", served_by: [{ instance: "agy", node: "root.agy", share: 1, ready: true }] },
    ],
  };
  const members = [
    { id: "n3", kind: "instance" as const, instance: "openai" },
    { id: "g1", kind: "route" as const, route: "backup" },
    { id: "root", kind: "pool" as const, auto_members: {} },
  ];
  const rows = coverageRows(catalog, (s) => memberOfLeaf(members, s.node));
  expect(rows).toEqual([
    { model: "gemini", shares: { root: 100 }, fallback: {}, single: true, group: false },
    { model: "gpt-5.4", shares: { n3: 70, g1: 30 }, fallback: {}, single: false, group: false },
  ]);
  // A later stage only takes the model over after a failure.
  const staged = coverageRows(catalog, (s) => s.instance, (s) => (s.node === "g1:n2" ? 1 : 0));
  expect(staged.find((r) => r.model === "gpt-5.4")).toEqual({
    model: "gpt-5.4",
    shares: { openai: 70 },
    fallback: { "openai-2": true },
    single: false,
    group: false,
  });
});

test("model groups start from a shared model and keep only what the API stores", () => {
  const catalog: GraphCatalog = {
    route: "default",
    revision: 1,
    models: [
      {
        id: "claude-opus-5-5",
        served_by: [
          { instance: "anthropic", node: "root.anthropic", share: 0.5, ready: true },
          { instance: "kiro", node: "root.kiro", share: 0.5, ready: true },
        ],
        listed: false,
      },
      { id: "claude-opus-5-5@kiro", served_by: [{ instance: "kiro", node: "root.kiro", share: 1, ready: true }], qualified: true },
      { id: "fast", served_by: [{ instance: "kiro", node: "root.kiro", served_as: "claude-haiku-5-5", share: 1, ready: true }], group: true },
      { id: "gpt-6", served_by: [{ instance: "openai", node: "root.openai", share: 1, ready: true }] },
    ],
  };
  expect(sharedModels(catalog)).toEqual(["claude-opus-5-5"]);
  expect(modelsByInstance(catalog)).toEqual({ anthropic: ["claude-opus-5-5"], kiro: ["claude-opus-5-5"], openai: ["gpt-6"] });
  const group = groupFromModel(catalog, "claude-opus-5-5");
  expect(group).toEqual({ members: [{ instance: "anthropic", weight: 1 }, { instance: "kiro", weight: 1 }] });
  // What is sent: blank rows dropped, text trimmed, whole weights, unknown keys kept.
  const sent = normalizeGroup({
    label: "  ",
    members: [
      { instance: "kiro", model: " opus ", weight: 3.7 },
      { instance: "anthropic", weight: 1, note: "kept" } as never,
      { instance: " ", weight: 2 },
    ],
  });
  expect(sent).toEqual({ members: [{ instance: "kiro", model: "opus", weight: 3 }, { instance: "anthropic", note: "kept" }] } as never);
  expect(groupProblem("opus", sent, false)).toBeNull();
  expect(groupProblem("opus@kiro", sent, false)).toBe("name");
  expect(groupProblem(" opus", sent, false)).toBe("name");
  expect(groupProblem("opus", sent, true)).toBe("taken");
  expect(groupProblem("opus", { members: [] }, false)).toBe("members");
  expect(groupProblem("opus", { members: [{ instance: "a" }, { instance: "a", weight: 2 }] }, false)).toBe("duplicate");
  expect(groupProblem("opus", { members: [{ instance: "a", weight: 0 }, { instance: "b", weight: 0 }] }, false)).toBe("weights");
});

test("a card moved to a new stage keeps its id", () => {
  const ops = moveOps(chained, "main.agy", null);
  expect(ops.at(-1)).toEqual({ op: "move", route: "coding", node: "main.agy", parent: "stage" });
  expect(ops[0]).toMatchObject({ op: "add", parent: "root", node: { id: "stage", kind: "pool", when: { errors: ["quota_exhausted"] } } });
  expect(moveOps(chained, "b1", "main", 0)).toEqual([{ op: "move", route: "coding", node: "b1", parent: "main", index: 0 }]);
});

test("a collapsed group sums up its instances and stages", () => {
  expect(summarize(chained.root)).toEqual({ instances: 2, stages: 2 });
});

test("a commit reaches the sessions on what it changes", () => {
  const overview = {
    revision: 3,
    default: "default",
    graphs: [
      { id: "default", name: "", revision: 1, default: true, harnesses: [], instances: [], nodes: 1, stages: 1, automatic: true, sessions: 4 },
      { id: "coding", name: "", revision: 2, default: false, harnesses: ["codex"], instances: [], nodes: 3, stages: 2, automatic: false, sessions: 2, uses: ["backup"] },
      { id: "backup", name: "", revision: 1, default: false, harnesses: [], instances: [], nodes: 1, stages: 1, automatic: false, sessions: 1 },
    ],
    harnesses: [
      { id: "codex", label: "Codex", route: "coding", effective: "coding", sessions: 2, launchers: [] },
      { id: "pi", label: "Pi", effective: "default", sessions: 3, launchers: [] },
    ],
    cooldowns: [],
    changesets: [],
    history: [],
  } satisfies Overview;
  // Changing backup reaches coding too (it refers to backup).
  expect(sessionsReached({ config: { graphs: [{ route: "backup", change: "changed" }] } }, overview)).toBe(3);
  expect(sessionsReached({ config: { harness: [{ harness: "pi", to: "coding" }] } }, overview)).toBe(3);
  expect(sessionsReached({ graph: { route: "coding", change: "changed" } }, overview)).toBe(1);
});

test("a stage shows a pool's members, or itself; a node's children are its members, then its stages", () => {
  expect(stageMembers(pooled.root, [inst("agy")]).map((m) => [m.node.id, m.auto])).toEqual([["root.agy", true]]);
  const lone: RouteNode = { id: "solo", kind: "instance", instance: "agy" };
  expect(stageMembers(lone, [inst("codex")])).toEqual([{ node: lone, auto: false }]);
  const both: RouteNode = { kind: "pool", stages: [{ id: "s", kind: "pool" }], members: [{ id: "m", kind: "instance" }] };
  expect(childrenOf(both).map((n) => n.id)).toEqual(["m", "s"]);
  expect(childrenOf(lone)).toEqual([]);
});

test("an instance card is ready, cooling until its last cooldown, unavailable or missing", () => {
  const codex = inst("codex", {
    cooldowns: [
      { instance: "codex", error: "rate_limited", until_ms: 50 },
      { instance: "codex", error: "quota_exhausted", until_ms: 90 },
    ],
  });
  expect(statusOf("codex", [codex], 10)).toEqual({ status: "cooling", until: 90 });
  expect(statusOf("codex", [codex], 100)).toEqual({ status: "ready" });
  // A cooldown of one model leaves the instance ready.
  const agy = inst("agy", { cooldowns: [{ instance: "agy", model: "m", error: "model_unavailable", until_ms: 99 }] });
  expect(statusOf("agy", [agy], 10)).toEqual({ status: "ready" });
  expect(statusOf("agy", [inst("agy", { ready: false })], 0)).toEqual({ status: "unavailable" });
  expect(statusOf("gone", [agy], 0)).toEqual({ status: "missing" });
});

test("a graph's instances: the nodes that name them first, then those automatic membership adds", () => {
  const graph: RouteGraph = {
    id: "g",
    root: {
      id: "root",
      kind: "chain",
      stages: [
        { id: "s1", kind: "pool", members: [{ id: "n1", kind: "instance", instance: "openai" }], auto_members: { exclude: ["gemini"] } },
        { id: "s2", kind: "pool", members: [{ id: "n2", kind: "instance", instance: "anthropic" }] },
      ],
    },
  };
  const all = [inst("agy"), inst("gemini"), inst("openai"), inst("grok", { automatic: false })];
  expect(graphInstances(graph, all).map(({ id, node }) => [id, node?.id ?? null])).toEqual([
    ["openai", "n1"],
    ["agy", null],
    ["anthropic", "n2"],
  ]);
});

test("automatic members leave their pool in one update, whatever else is removed", () => {
  const pool = pooled.root;
  // The update replaces the whole field: what was excluded stays excluded.
  expect(excludeAutoOp(pooled, pool, ["agy", "codex", "agy"])).toEqual({
    op: "update",
    route: "default",
    node: "root",
    set: { auto_members: { exclude: ["gemini", "agy", "codex"], weights: { codex: 3 } } },
  });
  const auto = (instance: string): NodeTarget => ({ node: { id: `root.${instance}`, kind: "instance", instance }, auto: { pool }, isRoot: false });
  // Two automatic members of one pool: one update excluding both, not one per member.
  expect(removeOps(pooled, [auto("agy"), auto("codex")])).toEqual([excludeAutoOp(pooled, pool, ["agy", "codex"])]);
  // Explicit nodes are removed after the exclusions; the root never is.
  const chain = chained.root;
  const backup = chain.stages?.[1];
  if (!backup) throw new Error("chained has a backup stage");
  const targets: NodeTarget[] = [
    { node: { id: "b1", kind: "instance", instance: "anthropic" }, auto: null, isRoot: false },
    { node: { id: "backup.agy", kind: "instance", instance: "agy" }, auto: { pool: backup }, isRoot: false },
    { node: chain, auto: null, isRoot: true },
  ];
  expect(removeOps(chained, targets)).toEqual([
    { op: "update", route: "coding", node: "backup", set: { auto_members: { exclude: ["agy"] } } },
    { op: "remove", route: "coding", node: "b1" },
  ]);
});

test("a card dropped on another goes into its group, before it, or wraps with it", () => {
  const graph: RouteGraph = {
    id: "g",
    root: {
      id: "root",
      kind: "pool",
      members: [
        { id: "a", kind: "instance", instance: "agy" },
        { id: "grp", kind: "pool", members: [{ id: "c", kind: "instance", instance: "codex" }] },
      ],
    },
  };
  expect(dropOps(graph, "a", "grp", "into")).toEqual([{ op: "move", route: "g", node: "a", parent: "grp" }]);
  expect(dropOps(graph, "c", "a", "before")).toEqual([{ op: "move", route: "g", node: "c", parent: "root", index: 0 }]);
  // From elsewhere it first moves in beside the card, then both are wrapped.
  expect(dropOps(graph, "c", "a", "chain")).toEqual([
    { op: "move", route: "g", node: "c", parent: "root", index: 1 },
    { op: "wrap", route: "g", nodes: ["a", "c"], kind: "chain" },
  ]);
  // Side by side already: wrapped where they are.
  expect(dropOps(graph, "grp", "a", "pool")).toEqual([{ op: "wrap", route: "g", nodes: ["a", "grp"], kind: "pool" }]);
  // Nothing on itself, nor on the root.
  expect(dropOps(graph, "a", "a", "pool")).toEqual([]);
  expect(dropOps(graph, "a", "root", "into")).toEqual([]);
});

test("a card dropped on a stage moves in; a one-node stage becomes a pool with a fresh id first", () => {
  const main = chained.root.stages?.[0];
  if (!main) throw new Error("chained has a main stage");
  expect(dropOnStageOps(chained, "b1", main)).toEqual([{ op: "move", route: "coding", node: "b1", parent: "main" }]);
  expect(dropOnStageOps(chained, "main.agy", main)).toEqual([]);
  expect(dropOnStageOps(chained, "main", main)).toEqual([]);
  const lone: RouteGraph = {
    id: "lone",
    root: {
      id: "root",
      kind: "chain",
      stages: [
        { id: "x", kind: "instance", instance: "agy" },
        { id: "pool", kind: "pool", members: [{ id: "y", kind: "instance", instance: "codex" }] },
      ],
    },
  };
  const x = lone.root.stages?.[0];
  if (!x) throw new Error("lone has a first stage");
  expect(dropOnStageOps(lone, "y", x)).toEqual([
    { op: "wrap", route: "lone", nodes: ["x"], kind: "pool", id: "pool-2" },
    { op: "move", route: "lone", node: "y", parent: "pool-2" },
  ]);
});

test("copied nodes lose their own ids; a saved fragment reads as its description or its contents", () => {
  const nodes: RouteNode[] = [{ id: "p", kind: "pool", members: [{ id: "m", kind: "instance", instance: "agy" }] }];
  expect(withoutIds(nodes)).toEqual([{ kind: "pool", members: [{ id: "m", kind: "instance", instance: "agy" }] }]);
  expect(nodes[0]?.id).toBe("p");
  const saved = (description?: string) => ({
    name: "spare",
    description,
    fragment: fragmentOf([{ kind: "instance", instance: "agy" }, { kind: "route", route: "backup" }, { kind: "pool" }]),
    saved_ms: 0,
    author: { kind: "dashboard" as const },
  });
  expect(fragmentSummary(saved())).toBe("agy, backup, pool");
  expect(fragmentSummary(saved("two keys"))).toBe("two keys");
});
