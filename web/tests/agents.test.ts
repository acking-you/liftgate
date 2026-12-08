import { expect, test } from "bun:test";
import { connectSnippets, filterOperations, operationTags } from "../src/lib/agents";
import { findEstimate, groupPace, resetSinceSample, runsOutBeforeReset } from "../src/lib/quotaUsd";
import { cacheShare, totalTokens } from "../src/lib/stats";
import type { GuideOperation } from "../src/types/guide";
import type { QuotaEstimateReport, QuotaMeterEstimate } from "../src/types/telemetry";

const base = "http://127.0.0.1:8787";

test("connect snippets never carry a key and send it from the environment when the gateway needs one", () => {
  const open = connectSnippets(base, `${base}/mcp`, false);
  expect(open.launcher.split("\n")).toEqual(["lg cx --mcp", "lg cc --mcp", "lg oc --mcp", "lg omp --mcp", "lg pi --mcp", "lg dsh --mcp"]);
  expect(open.codex).toContain('command = "lg"');
  expect(open.rest).toContain(`curl -s ${base}/api/guide`);
  expect(open.rest).not.toContain("Authorization");
  expect(JSON.parse(open.opencode).mcp.liftgate.command).toEqual(["lg", "mcp"]);

  const keyed = connectSnippets(base, `${base}/mcp`, true);
  expect(keyed.rest).toContain('-H "Authorization: Bearer $LIFTGATE_API_KEY"');
  expect(keyed.claude).toContain("--transport http liftgate http://127.0.0.1:8787/mcp");
  expect(keyed.json).toContain("${LIFTGATE_API_KEY}");
});

test("operations filter by area and by every word of the query", () => {
  const op = (id: string, tag: string, summary: string): GuideOperation => ({
    id,
    method: "GET",
    path: `/api/${id}`,
    tag,
    kind: "read",
    summary,
    mcp_tool: `liftgate_${id}`,
  });
  const ops = [op("quota", "instances", "Plan quota"), op("quota_estimates", "instances", "Quota in USD"), op("traces", "traces", "Route traces")];
  expect(operationTags(ops)).toEqual(["instances", "traces"]);
  expect(filterOperations(ops, "", "").length).toBe(3);
  expect(filterOperations(ops, "quota usd", "").map((o) => o.id)).toEqual(["quota_estimates"]);
  expect(filterOperations(ops, "LIFTGATE_TRACES", "").map((o) => o.id)).toEqual(["traces"]);
  expect(filterOperations(ops, "quota", "traces")).toEqual([]);
});

function estimate(overrides: Partial<QuotaMeterEstimate>): QuotaMeterEstimate {
  return {
    group_id: "codex",
    group_label: "Codex",
    meter_id: "primary",
    window_mins: 300,
    remaining: 0.5,
    resets_at_unix_ms: 10 * 3_600_000,
    sampled_at_unix_ms: 0,
    window_usd: 100,
    remaining_usd: 50,
    used_usd: 50,
    observed_fraction: 0.5,
    observed_usd: 50,
    intervals: 10,
    windows: 1,
    confidence: "high",
    unpriced_calls: 0,
    last_hour_usd: 10,
    ...overrides,
  };
}

test("quota estimates are found per meter and project when the window runs out", () => {
  const report: QuotaEstimateReport = {
    generated_at_unix_ms: 0,
    lookback_ms: 0,
    instances: [{ provider_id: "codex-app-server", meters: [estimate({})] }],
  };
  expect(findEstimate(report, "codex-app-server", "codex", "primary")?.window_usd).toBe(100);
  expect(findEstimate(report, "codex-app-server", "codex", "secondary")).toBeUndefined();
  expect(groupPace(report, "codex-app-server", "codex")).toBe(10);
  expect(groupPace(report, "codex-app-server", "other")).toBe(0);

  // $50 left at $10 an hour: gone in 5 hours, before the reset 10 hours away.
  const now = 0;
  expect(runsOutBeforeReset(estimate({}), now)).toBe(5);
  // Enough left to last, nothing spent, no estimate yet, or no known reset: no warning.
  expect(runsOutBeforeReset(estimate({ last_hour_usd: 4 }), now)).toBeNull();
  expect(runsOutBeforeReset(estimate({ last_hour_usd: 0 }), now)).toBeNull();
  expect(runsOutBeforeReset(estimate({ remaining_usd: null }), now)).toBeNull();
  expect(runsOutBeforeReset(estimate({ resets_at_unix_ms: null }), now)).toBeNull();
  // A window that already reset: the sample describes the one before.
  expect(resetSinceSample(estimate({}), now)).toBe(false);
  expect(resetSinceSample(estimate({}), 11 * 3_600_000)).toBe(true);
  expect(runsOutBeforeReset(estimate({}), 11 * 3_600_000)).toBeNull();
});

test("cache share counts writes as prompt tokens", () => {
  const tokens = { input: 10, cached_input: 80, cache_write: 10, output: 5, thought: 0 };
  expect(cacheShare(tokens)).toBe(0.8);
  expect(totalTokens(tokens)).toBe(105);
  expect(cacheShare({ ...tokens, input: 0, cached_input: 0, cache_write: 0 })).toBeNull();
});
