import type { QuotaEstimateReport, QuotaMeterEstimate, UsageTokens } from "@/types/telemetry";

/** The estimate of one meter of one instance, when the gateway has one. */
export function findEstimate(
  report: QuotaEstimateReport | null | undefined,
  providerId: string,
  groupId: string,
  meterId: string,
): QuotaMeterEstimate | undefined {
  return report?.instances
    .find((i) => i.provider_id === providerId)
    ?.meters.find((m) => m.group_id === groupId && m.meter_id === meterId);
}

/** Every meter estimate, instance by instance, as rows for one table. */
export function estimateRows(
  report: QuotaEstimateReport | null | undefined,
): Array<{ providerId: string; estimate: QuotaMeterEstimate }> {
  return (report?.instances ?? []).flatMap((i) => i.meters.map((estimate) => ({ providerId: i.provider_id, estimate })));
}

/** The window has reset since the estimate's latest sample, so its share left is out of date. */
export function resetSinceSample(estimate: QuotaMeterEstimate, now: number): boolean {
  return estimate.resets_at_unix_ms != null && estimate.resets_at_unix_ms <= now;
}

/**
 * Hours until what is left of the window runs out at the last hour's pace; `null` when nothing
 * was spent in that hour or no estimate exists yet.
 */
export function hoursAtPace(estimate: QuotaMeterEstimate, now: number): number | null {
  if (estimate.remaining_usd == null || estimate.last_hour_usd <= 0 || resetSinceSample(estimate, now)) return null;
  return estimate.remaining_usd / estimate.last_hour_usd;
}

/** Whether the window would run out before it resets at the last hour's pace. */
export function runsOutBeforeReset(estimate: QuotaMeterEstimate, now: number): boolean {
  const hours = hoursAtPace(estimate, now);
  const reset = estimate.resets_at_unix_ms;
  return hours !== null && reset != null && now + hours * 3_600_000 < reset;
}

/** Share of the prompt read from the cache, or `null` without prompt tokens. */
export function cacheShare(tokens: UsageTokens): number | null {
  const prompt = tokens.input + tokens.cached_input + tokens.cache_write;
  return prompt > 0 ? tokens.cached_input / prompt : null;
}
