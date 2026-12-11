import type { Details, SchedulerReport } from "@/types/scheduler";

export type Wheel = SchedulerReport["wheel"];
export type Job = Wheel["jobs"][string];
export type SchedulerEvent = Wheel["events"][number];
export type JobRow = readonly [id: string, job: Job];

/** Categorical data colour per job group, from the console palette. */
export function groupColor(group: string): string {
  switch (group) {
    case "quota":
      return "var(--lg-s1)";
    case "auto-update":
      return "var(--lg-s4)";
    case "session-cleanup":
      return "var(--lg-s6)";
    default:
      return "var(--lg-s-neutral)";
  }
}

export type JobState = "running" | "queued" | "paused" | "waiting";

export function jobState(job: Job): JobState {
  if (job.running !== null) return "running";
  if (job.queued) return "queued";
  return job.due === null ? "paused" : "waiting";
}

/** Why the pending deadline exists when it is not a regular period. */
export function deadlineKind(job: Job): "retry" | "initial" | null {
  return job.retry ? "retry" : job.initial ? "initial" : null;
}

/** Wheel bookkeeping, as opposed to what a job did. */
const LIFECYCLE = new Set(["added", "removed", "scheduled", "retry", "cascade", "queued", "skipped", "running", "paused", "configured"]);
const MECHANICS = new Set(["scheduled", "retry", "cascade", "queued", "running"]);
const ERRORS = new Set(["failed", "timeout", "missing", "signed_out", "ledger_failed", "handoff_failed"]);
const WARNINGS = new Set(["deferred_busy", "cancelled"]);
const SUCCESSES = new Set(["ok", "shared", "up_to_date", "updated"]);

export const isOutcome = (kind: string): boolean => !LIFECYCLE.has(kind);
export const isMechanic = (kind: string): boolean => MECHANICS.has(kind);

export function outcomeTone(status: string | null | undefined): "ok" | "warn" | "err" | "neutral" {
  if (!status) return "neutral";
  if (ERRORS.has(status)) return "err";
  if (WARNINGS.has(status)) return "warn";
  return SUCCESSES.has(status) ? "ok" : "neutral";
}

/** A result that needs attention: a failure, or a deferral. */
export function isProblem(status: string | null | undefined): boolean {
  const tone = outcomeTone(status);
  return tone === "err" || tone === "warn";
}

/** What went wrong, as the gateway wrote it: the run's own reason, then each failed target's. */
export function reasonsOf(details: Details | null | undefined): string[] {
  if (!details) return [];
  const targets = details.targets.flatMap((t) => (t.reason ? [`${t.target}: ${t.reason}`] : []));
  return details.reason ? [details.reason, ...targets] : targets;
}

/** Run time of each outcome event, from the `running` event of the same job before it. */
export function runDurations(events: readonly SchedulerEvent[]): Map<number, number> {
  const started = new Map<string, number>();
  const durations = new Map<number, number>();
  for (const e of events) {
    if (e.kind === "running") started.set(e.id, e.at);
    else if (isOutcome(e.kind)) {
      const at = started.get(e.id);
      if (at !== undefined) durations.set(e.seq, e.at - at);
      started.delete(e.id);
    }
  }
  return durations;
}

/** One finished run: its outcome event, or a job's last result when the event has rolled out. */
export interface Run {
  id: string;
  at: number;
  kind: string;
  details?: Details | null;
}

/**
 * Finished runs, oldest first: every outcome event still in the history, plus each job's last
 * result when its event has already rolled out of it.
 */
export function finishedRuns(wheel: Pick<Wheel, "events" | "jobs">): Run[] {
  const runs: Run[] = wheel.events
    .filter((e) => e.id !== "" && isOutcome(e.kind))
    .map((e) => ({ id: e.id, at: e.at, kind: e.kind, details: e.details }));
  for (const [id, job] of Object.entries(wheel.jobs)) {
    const at = job.last_at;
    if (job.last && at != null && !runs.some((r) => r.id === id && Math.abs(r.at - at) < 1000)) {
      runs.push({ id, at, kind: job.last, details: job.details });
    }
  }
  return runs.sort((a, b) => a.at - b.at);
}

/** When the history starts: its oldest event once older ones have rolled out, else the scheduler's start. */
export function historyStart(wheel: Pick<Wheel, "events">): { at: number; truncated: boolean } {
  const first = wheel.events[0];
  return first && first.seq > 1 ? { at: first.at, truncated: true } : { at: 0, truncated: false };
}

/** When a running job started, from its newest `running` event. */
export function runningSince(wheel: Pick<Wheel, "events">, id: string): number | null {
  for (let i = wheel.events.length - 1; i >= 0; i--) {
    const e = wheel.events[i];
    if (e && e.id === id && e.kind === "running") return e.at;
  }
  return null;
}

/**
 * Runs a job is expected to make until `end`: its pending deadline, then one per period. Later
 * ones are estimates, as each adds its own random delay. `null` when they would be too dense to
 * draw one by one.
 */
export function plannedRuns(job: Job, end: number, max = 48): number[] | null {
  if (job.due === null || !job.policy.enabled) return [];
  const step = Math.max(1, job.policy.period_secs) * 1000;
  if ((end - job.due) / step + 1 > max) return null;
  const out: number[] = [];
  for (let at = job.due; at <= end; at += step) out.push(at);
  return out;
}
