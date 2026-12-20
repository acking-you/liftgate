import type { AgentGuide } from "@/types/guide";
import type { QuotaEstimateReport, QuotaMeterEstimate, QuotaReport } from "@/types/telemetry";

// Read-only demo data: a guide shaped like `GET /api/guide`, and USD estimates of the demo quota.

const BASE = "http://127.0.0.1:8787";

export function demoGuide(): AgentGuide {
  const op = (
    id: string,
    method: string,
    path: string,
    tag: string,
    kind: string,
    summary: string,
    needs_commit = false,
  ) => ({ id, method, path, tag, kind, summary, mcp_tool: `liftgate_${id}`, ...(needs_commit ? { needs_commit } : {}) });
  // Only a person may run it: no MCP tool.
  const { mcp_tool: _, ...settingsSet } = op("routing_settings_set", "PUT", "/api/routing/settings", "routing", "immediate", "Change how routing changes are made (a person only)");
  return {
    name: "Liftgate",
    version: "demo",
    base_url: BASE,
    auth: { required: false, note: "This gateway has no key; it answers on loopback only." },
    conventions: {
      draft_then_commit:
        "Routing rules change only through a changeset: open one, apply edits, validate and simulate, then commit once.",
      apply: "A commit reaches running sessions at their next user turn (default) or next request.",
      immediate: "Instance configuration, settings, cooldowns and ending a session take effect at once.",
      errors: 'Refusals are {"error": {"type", "code", "message"}} with a stable code (topic: errors).',
      author:
        "Send X-Liftgate-Client: agent so commits name you as their author; X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID scopes /api/sessions/self to your own session.",
      secrets: "No operation returns a key.",
    },
    topics: ([
      ["overview", "Overview", "What Liftgate is, how requests are routed, and how to change routing safely."],
      ["routing", "Route graphs", "Instances, pools, chains, transitions, model groups and the default graph."],
      ["changesets", "Changesets", "Draft, validate, simulate, diff and commit; every edit operation."],
      ["self-tuning", "Tuning your own session", "Change how the session you run in is routed."],
      ["mcp", "MCP", "The same operations as MCP tools, over HTTP or stdio."],
    ] as const).map(([id, title, summary]) => ({ id, title, summary, url: `${BASE}/api/guide/${id}` })),
    operations: [
      op("guide", "GET", "/api/guide", "guide", "read", "The guide: conventions, topics, every operation and common workflows"),
      op("routing_overview", "GET", "/api/routing", "routing", "read", "Revision, default graph, graphs, bindings, cooldowns, open changesets"),
      settingsSet,
      op("route_catalog", "GET", "/api/routes/{route_id}/catalog", "routing", "read", "The models a graph serves and each instance's share"),
      op("changeset_open", "POST", "/api/changesets", "changesets", "draft", "Open a changeset (a draft)", true),
      op("changeset_edit", "POST", "/api/changesets/{changeset_id}/ops", "changesets", "draft", "Apply edit operations to a draft", true),
      op("changeset_simulate", "POST", "/api/changesets/{changeset_id}/simulate", "changesets", "read", "The trace the draft would produce"),
      op("changeset_commit", "POST", "/api/changesets/{changeset_id}/commit", "changesets", "commit", "Apply a changeset: routing rules change"),
      op("session_self", "GET", "/api/sessions/self", "sessions", "read", "The session you run in"),
      op("traces", "GET", "/api/traces", "traces", "read", "Recent route traces"),
      op("quota", "GET", "/api/telemetry/quota", "instances", "read", "Plan quota of stateful instances"),
      op("quota_estimates", "GET", "/api/telemetry/quota/estimates", "instances", "read", "What each plan-quota window is worth in USD"),
      op("usage", "GET", "/api/telemetry/usage", "telemetry", "read", "Token usage and cost by model"),
    ],
    workflows: [
      {
        id: "tune-own-session",
        summary: "Change how the session you run in is routed",
        steps: [
          "GET /api/sessions/self",
          'POST /api/changesets {"scope": {"session": "self"}}',
          'POST /api/changesets/{id}/ops {"ops": [...]}',
          'POST /api/changesets/{id}/simulate {"model": "...", "failures": [...]}',
          'POST /api/changesets/{id}/commit {"message": "..."}',
        ],
        topic: "self-tuning",
      },
      {
        id: "bind-harness",
        summary: "Route one harness through its own graph",
        steps: [
          'POST /api/changesets {"scope": "config"}',
          'POST /api/changesets/{id}/ops {"ops": [{"op": "create_route", "id": "coding", "from": "default"}, {"op": "bind_harness", "harness": "codex", "route": "coding"}]}',
          "POST /api/changesets/{id}/commit",
        ],
        topic: "changesets",
      },
    ],
    mcp: { endpoint: `${BASE}/mcp`, stdio: "lg mcp" },
    openapi: `${BASE}/api/openapi.json`,
  };
}

export function demoGuideTopic(topic: string): string {
  return `# ${topic}\n\nThis is the demo gateway. Connect the dashboard to a running gateway to read the guide topic \`${topic}\`.\n\n- Read \`GET /api/guide\` first.\n- Work in a changeset, simulate, and commit once at the end.\n`;
}

/** What a demo window is worth: a 5-hour window, a week, a month. */
function demoWindowUsd(provider: string, windowMins: number): number {
  const base = provider === "agy" ? 38 : provider === "codex-app-server" ? 64 : 120;
  return windowMins <= 300 ? base : windowMins <= 10_080 ? base * 9 : base * 30;
}

export function demoQuotaEstimates(quota: QuotaReport, now: number): QuotaEstimateReport {
  return {
    generated_at_unix_ms: now,
    lookback_ms: 7 * 24 * 3_600_000,
    instances: quota.providers.flatMap((p) => {
      const snapshot = p.snapshot;
      if (!snapshot) return [];
      const meters: QuotaMeterEstimate[] = snapshot.groups.flatMap((g) =>
        g.meters
          .filter((m) => m.remaining != null)
          .map((m) => {
            const window = demoWindowUsd(p.provider_id, m.window_mins ?? 300);
            const remaining = m.remaining ?? 0;
            const observed = Math.min(0.9, 0.12 + (1 - remaining) * 0.8);
            const start = m.resets_at_unix_ms != null && m.window_mins ? m.resets_at_unix_ms - m.window_mins * 60_000 : null;
            const used = window * (1 - remaining);
            // Grok still has enough fully priced spans after skipping the unpriced calls.
            const unpriced = p.provider_id === "grok-acp" ? 3 : 0;
            return {
              group_id: g.id,
              group_label: g.label,
              meter_id: m.id,
              label: m.label ?? null,
              window_mins: m.window_mins ?? null,
              remaining,
              resets_at_unix_ms: m.resets_at_unix_ms ?? null,
              sampled_at_unix_ms: p.fetched_at_unix_ms,
              lookback_ms: 7 * 24 * 3_600_000,
              window_usd: window,
              remaining_usd: window * remaining,
              used_usd: used,
              observed_fraction: observed,
              observed_usd: window * observed,
              intervals: Math.round(observed * 120),
              windows: m.window_mins && m.window_mins <= 300 ? 6 : 1,
              mixed_intervals: 0,
              confidence: observed >= 0.3 ? "high" : observed >= 0.1 ? "medium" : "low",
              unpriced_calls: unpriced,
              window_start_unix_ms: start,
              window_spend_usd: start != null && start < now ? used * 0.94 : null,
              // One pace per instance, whatever the window, and never more than the window spent.
              last_hour_usd: Math.min(used, demoWindowUsd(p.provider_id, 300) / 40),
              last_hour_unpriced_calls: 0,
            };
          }),
      );
      return [{ provider_id: p.provider_id, meters }];
    }),
  };
}
