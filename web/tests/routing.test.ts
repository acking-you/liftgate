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
