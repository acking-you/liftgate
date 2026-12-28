import type { AutoUpdateTarget, AutoUpdateTelemetrySummary } from "@/types/telemetry";

export function updateTargets(summary?: AutoUpdateTelemetrySummary | null) {
  if (!summary) return [];
  return summary.sidebar ? [...summary.targets, summary.sidebar] : summary.targets;
}

/** Check intervals offered, in minutes: the CLI's presets. */
export const INTERVAL_PRESETS: readonly number[] = [5, 15, 30, 60, 120, 360, 720, 1440];

/** The intervals to offer, keeping the current one when it is not a preset. */
export function intervalChoices(current: number): number[] {
  const all = new Set(INTERVAL_PRESETS);
  if (Number.isInteger(current) && current >= 5 && current <= 1440) all.add(current);
  return [...all].sort((a, b) => a - b);
}

/** The harness each managed CLI belongs to, for its mark and name. */
export const TARGET_HARNESS: Readonly<Partial<Record<AutoUpdateTarget, string>>> = {
  codex: "codex",
  claude: "claude-code",
  opencode: "opencode",
  omp: "omp",
  pi: "pi",
  dsh: "dsh",
};
