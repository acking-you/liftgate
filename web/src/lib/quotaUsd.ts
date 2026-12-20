import type { QuotaEstimateReport, QuotaMeterEstimate } from "@/types/telemetry";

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

/** Every meter in a group shares the same last hour of usage. */
export function groupPace(
  report: QuotaEstimateReport | null | undefined,
  providerId: string,
  groupId: string,
): Pick<QuotaMeterEstimate, "last_hour_usd" | "last_hour_unpriced_calls"> | undefined {
  return report?.instances.find((i) => i.provider_id === providerId)?.meters.find((m) => m.group_id === groupId);
}

/** Some calls lack prices. A meter can still have an estimate from other spans. */
export function hasUnpricedCalls(estimate: QuotaMeterEstimate): boolean {
  return estimate.confidence === "unpriced" || estimate.unpriced_calls > 0;
}

/** The window has reset since the estimate's latest sample, so its share left is out of date. */
export function resetSinceSample(estimate: QuotaMeterEstimate, now: number): boolean {
  return estimate.resets_at_unix_ms != null && estimate.resets_at_unix_ms <= now;
}

/**
 * Hours until what is left of the window runs out at the last hour's pace, when that comes
 * before the window resets; `null` otherwise (nothing spent in that hour, no estimate yet, no
 * known reset, or enough left to last).
 */
export function runsOutBeforeReset(estimate: QuotaMeterEstimate, now: number): number | null {
  // The estimated window and the current pace can have gaps independently.
  if (estimate.mixed_intervals || estimate.last_hour_unpriced_calls) return null;
  const reset = estimate.resets_at_unix_ms;
  if (estimate.remaining_usd == null || estimate.last_hour_usd <= 0 || reset == null || reset <= now) return null;
  const hours = estimate.remaining_usd / estimate.last_hour_usd;
  return now + hours * 3_600_000 < reset ? hours : null;
}
