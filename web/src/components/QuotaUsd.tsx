import type * as React from "react";
import { Card, Pill, ProviderBadge } from "@/components/ui";
import { formatSpan, windowLabel } from "@/components/QuotaPanel";
import { formatPct, formatUsd } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { estimateRows, hoursAtPace, resetSinceSample, runsOutBeforeReset } from "@/lib/quotaUsd";
import type { EstimateConfidence, QuotaEstimateReport } from "@/types/telemetry";

const TONE: Partial<Record<EstimateConfidence, "ok" | "warn" | "neutral">> = {
  high: "ok",
  medium: "ok",
  low: "warn",
};

/**
 * Every quota window of every instance in USD: what a full window is worth, what is left, what
 * this window cost so far and in the last hour, and how much of a window the estimate rests on.
 */
export function QuotaUsdCard({ estimates }: { estimates: QuotaEstimateReport | null }): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.usage.quota;
  const u = t.usd;
  if (!estimates) return null;
  const now = Date.now();
  const rows = estimateRows(estimates);
  return (
    <Card flush title={u.title} sub={`${u.sub} ${u.caveat}`}>
      {rows.length === 0 ? (
        <p className="lg-hint m-0 px-5 py-4">{u.empty}</p>
      ) : (
        <div className="lg-table-wrap">
          <table className="lg-table">
            <thead>
              <tr>
                <th>{u.col.instance}</th>
                <th>{u.col.window}</th>
                <th className="num">{u.col.left}</th>
                <th className="num">{u.col.windowUsd}</th>
                <th className="num">{u.col.leftUsd}</th>
                <th className="num hide-sm">{u.col.spent}</th>
                <th className="num hide-sm">{u.col.lastHour}</th>
                <th>{u.col.confidence}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map(({ providerId, estimate: e }) => {
                const label = windowLabel({ id: e.meter_id, label: e.label, window_mins: e.window_mins }, t);
                const stale = resetSinceSample(e, now);
                const hours = hoursAtPace(e, now);
                const confidence = u.confidence[e.confidence as keyof typeof u.confidence] ?? u.confidence.unknown;
                return (
                  <tr key={`${providerId}/${e.group_id}/${e.meter_id}`}>
                    <td>
                      <div className="flex min-w-0 flex-col gap-0.5">
                        <ProviderBadge id={providerId} />
                        {e.group_label && e.group_label !== providerId && (
                          <span className="truncate text-[11px] text-fg-4">{e.group_label}</span>
                        )}
                      </div>
                    </td>
                    <td>{label}</td>
                    <td className="num">{stale || e.remaining == null ? "—" : formatPct(e.remaining)}</td>
                    <td className="num font-medium text-fg">{e.window_usd != null ? formatUsd(e.window_usd) : "—"}</td>
                    <td className="num" title={hours !== null ? u.runsOut(formatSpan(hours * 3_600_000, t)) : undefined}>
                      {e.remaining_usd != null && !stale ? (
                        <span className={runsOutBeforeReset(e, now) ? "text-warn" : undefined}>{formatUsd(e.remaining_usd)}</span>
                      ) : (
                        "—"
                      )}
                    </td>
                    <td className="num hide-sm">{e.window_spend_usd != null ? formatUsd(e.window_spend_usd) : "—"}</td>
                    <td className="num hide-sm">{e.last_hour_usd > 0 ? formatUsd(e.last_hour_usd) : "—"}</td>
                    <td title={u.basis(formatPct(e.observed_fraction), e.windows, e.intervals)}>
                      <Pill tone={TONE[e.confidence] ?? "neutral"}>{confidence}</Pill>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </Card>
  );
}
