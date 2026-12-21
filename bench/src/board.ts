import { byId, promptOf, rubric, type Arm, type Cohort, type Pair, type Side } from "./data";
import { capability, summarize } from "./stats";

type Entry = { c: Cohort; pair: number; p: Pair };
export type Group = {
  c: Cohort;
  key: string;
  harness: string;
  effort: string;
  parallel: boolean;
  entries: Entry[];
  models: string[];
};

export function conditions(cohorts: Cohort[]) {
  const all = new Map<string, Group>();
  for (const c of cohorts) {
    c.pairs.forEach((p, pair) => {
      const parallel = p.first === "parallel";
      const key = JSON.stringify([c.id, p.harness, p.effort, parallel]);
      let group = all.get(key);
      if (!group) {
        group = { c, key, harness: p.harness, effort: p.effort, parallel, entries: [], models: [] };
        all.set(key, group);
      }
      group.entries.push({ c, pair, p });
      if (!group.models.includes(p.model)) group.models.push(p.model);
    });
  }
  return [...all.values()];
}

export function initialGroup(groups: Group[]) {
  return (
    groups.find(
      (g) =>
        g.models.length > 1 &&
        g.entries.length >= g.models.length * 2 &&
        g.entries.every((e) => e.p.on?.cost && e.p.off?.cost),
    ) ??
    groups.find((g) => g.models.length > 1) ??
    groups[0]!
  );
}

export function grouped(groups: Group[]) {
  return groups.flatMap((group) => {
    const parts = new Map<string, Pair[]>();
    for (const { p } of group.entries) {
      const pairs = parts.get(p.model);
      if (pairs) pairs.push(p);
      else parts.set(p.model, [p]);
    }
    return [...parts].map(([model, pairs]) => ({
      key: JSON.stringify([group.key, model]),
      group,
      c: group.c,
      pairs,
      p: pairs[0]!,
      stats: summarize(pairs),
    }));
  });
}

const keyOf = (p: Pair) => JSON.stringify([p.task, p.client, promptOf(p)]);
export function compatible(group: Group, all: Group[]) {
  const keys = new Set(group.entries.map((e) => keyOf(e.p)));
  return all.filter(
    (other) =>
      other.c.id !== group.c.id &&
      other.harness === group.harness &&
      other.effort === group.effort &&
      other.parallel === group.parallel &&
      other.c.mode === group.c.mode &&
      other.c.limit === group.c.limit &&
      other.c.build === group.c.build &&
      other.models.every((m) => !group.models.includes(m)) &&
      other.entries.some((e) => keys.has(keyOf(e.p))),
  );
}

type Sample = Entry & { arm: Arm; grade: NonNullable<ReturnType<typeof capability>> };
function summarizeModel(model: string, samples: Sample[]) {
  const n = samples.length;
  const sum = (get: (s: Sample) => number) => samples.reduce((acc, s) => acc + get(s), 0);
  const mean = (get: (a: Arm) => number | undefined) => {
    let total = 0;
    for (const s of samples) {
      const v = get(s.arm);
      if (v === undefined) return null;
      total += v;
    }
    return total / n;
  };
  const priced = samples.filter((s) => s.arm.cost).length;
  const source = samples[0]?.arm.cost?.source;
  const costSource = source && samples.every((s) => s.arm.cost?.source === source) ? source : null;
  const costUsd = costSource ? sum((s) => s.arm.cost!.usd) : null;
  return {
    model,
    samples,
    priced,
    costUsd,
    costSource,
    meanCostUsd: costUsd === null ? null : costUsd / n,
    score: sum((s) => s.grade.total) / n,
    full: samples.filter((s) => s.grade.total === 100).length,
    partial: samples.filter((s) => s.grade.total > 0 && s.grade.total < 100).length,
    meanPoints: rubric.points.map((_, i) => sum((s) => s.grade.points[i]!) / n),
    meanSeconds: sum((s) => s.arm.seconds) / n,
    meanTokens: mean((a) => a.tokens),
    meanOutput: mean((a) => a.usage?.output),
    meanRequests: mean((a) => a.requests),
  };
}
export type ModelRow = ReturnType<typeof summarizeModel>;

export function matchesTask(p: Pair, client: string, category: string, tier: string) {
  const task = byId.get(p.task)!;
  return (
    (!client || p.client === client) &&
    (!category || task.category === category) &&
    (!tier || task.tier.id === tier)
  );
}

// The offline HTML and lg-bench compare use the same intersection. Determine
// the model set before filtering unavailable arms to prevent silent dropouts.
export function compare(entries: Entry[], models: string[], side: Side, bothBatches = false) {
  const cells = new Map<string, Map<string, Sample>>();
  for (const e of entries) {
    const p = e.p;
    if (!models.includes(p.model)) continue;
    const key = keyOf(p);
    const cell = cells.get(key) ?? new Map<string, Sample>();
    cells.set(key, cell);
    if (
      p.on &&
      p.off &&
      p.on.status !== "unverified" &&
      p.off.status !== "unverified" &&
      (p.on.provider !== p.off.provider || p.on.resolved !== p.off.resolved)
    )
      continue;
    const arm = p[side];
    const grade = capability(p.task, arm);
    if (arm && grade) cell.set(p.model, { ...e, arm, grade });
  }
  const shared = [...cells.entries()]
    .filter(
      ([, cell]) =>
        cell.size === models.length &&
        (!bothBatches || new Set([...cell.values()].map((s) => s.c)).size === 2),
    )
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  const rows = shared.length
    ? models
        .map((m) =>
          summarizeModel(
            m,
            shared.map(([, cell]) => cell.get(m)!),
          ),
        )
        .sort((a, b) => b.score - a.score || (a.model < b.model ? -1 : 1))
    : [];
  return { candidates: cells.size, matched: shared.length, rows };
}
