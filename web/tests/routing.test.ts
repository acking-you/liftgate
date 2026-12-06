import { expect, test } from "bun:test";
import {
  addMembersOps,
  addStageOps,
  freshId,
  membersOf,
  parseFragment,
  remaining,
  stagesOf,
  fragmentOf,
  locate,
} from "../src/lib/routing";
import type { InstanceView, RouteGraph } from "../src/types/routing";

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
  const ops = addStageOps(pooled, ["anthropic"], when);
  expect(ops[0]).toEqual({ op: "wrap", route: "default", nodes: ["root"], kind: "chain", id: "chain" });
  expect(ops[1]).toMatchObject({ op: "add", parent: "chain", node: { kind: "pool", when } });
  expect(addStageOps(chained, ["grok"], when)[0]).toMatchObject({ op: "add", parent: "root" });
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

import { coverageRows, gridOf, memberOfLeaf, moveOps, neighbor, sessionsReached, summarize } from "../src/lib/routing";
import type { GraphCatalog, Overview } from "../src/types/routing";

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
    { model: "gemini", shares: { root: 100 }, fallback: {}, single: true },
    { model: "gpt-5.4", shares: { n3: 70, g1: 30 }, fallback: {}, single: false },
  ]);
  // A later stage only takes the model over after a failure.
  const staged = coverageRows(catalog, (s) => s.instance, (s) => (s.node === "g1:n2" ? 1 : 0));
  expect(staged.find((r) => r.model === "gpt-5.4")).toEqual({
    model: "gpt-5.4",
    shares: { openai: 70 },
    fallback: { "openai-2": true },
    single: false,
  });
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
