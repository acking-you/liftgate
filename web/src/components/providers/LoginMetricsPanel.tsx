import type * as React from "react";
import { useEffect, useState } from "react";
import { Activity, CircleAlert, CircleCheck, Clock, RefreshCw } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Button, EmptyState, Pill, type Tone } from "@/components/ui";
import { Sheet } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { formatDurationMs } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { driverLabel } from "@/lib/provider";
import type { LoginAttemptRecord, LoginMetricsReport, LoginState } from "@/types/telemetry";

const OUTCOME_TONE: Readonly<Record<LoginState, Tone>> = {
  waiting: "neutral",
  signing_in: "accent",
  testing: "accent",
  ready: "ok",
  saved_unverified: "warn",
  disabled: "warn",
  failed: "err",
  cancelled: "neutral",
};

function PhaseSummary({ rec }: { rec: LoginAttemptRecord }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.loginMetrics;
  const p = rec.metrics.phases;
  const parts: string[] = [];
  if (p?.spawn_ms != null) parts.push(`${t.phase.spawn} ${formatDurationMs(p.spawn_ms)}`);
  if (p?.challenge_ready_ms != null) parts.push(`${t.phase.url} ${formatDurationMs(p.challenge_ready_ms)}`);
  if (p?.user_interaction_ms != null) parts.push(`${t.phase.auth} ${formatDurationMs(p.user_interaction_ms)}`);
  if (p?.token_exchange_ms != null) parts.push(`${t.phase.token} ${formatDurationMs(p.token_exchange_ms)}`);
  if (p?.verification_ms != null) parts.push(`${t.phase.verify} ${formatDurationMs(p.verification_ms)}`);
  return (
    <div className="flex flex-col gap-0.5 text-[11.5px]">
      <span className="lg-num font-medium text-fg">
        {rec.metrics.total_duration_ms != null ? formatDurationMs(rec.metrics.total_duration_ms) : "—"}
        {rec.metrics.models_discovered != null && (
          <span className="text-fg-3"> · {t.models(rec.metrics.models_discovered)}</span>
        )}
      </span>
      {parts.length > 0 && <span className="lg-num text-fg-3">{parts.join(" · ")}</span>}
    </div>
  );
}

export function LoginMetricsSheet({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers.loginMetrics;
  const [report, setReport] = useState<LoginMetricsReport | null>(null);
  const [loading, setLoading] = useState(false);

  const load = async (): Promise<void> => {
    setLoading(true);
    try {
      setReport(await client.loginMetrics());
    } catch {
      // Best-effort diagnostic fetch.
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (open) void load();
  }, [open]);

  const ratePct = report ? `${(report.success_rate_bps / 100).toFixed(1)}%` : "—";
  const failures = report ? report.failed_count + report.disabled_count : 0;

  return (
    <Sheet open={open} onOpenChange={onOpenChange} title={t.title} description={t.description} size="wide">
      <div className="flex flex-col gap-5">
        <div className="flex justify-end">
          <Button
            size="sm"
            variant="ghost"
            disabled={loading}
            aria-label={t.refresh}
            title={t.refresh}
            onClick={() => void load()}
          >
            <RefreshCw className={loading ? "animate-spin motion-reduce:animate-none" : undefined} />
          </Button>
        </div>

        {!report || report.total_attempts === 0 ? (
          <EmptyState title={t.title} hint={t.empty} />
        ) : (
          <>
            {/* KPI Summary Row */}
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              <div className="rounded-xl border border-line bg-surface p-3">
                <div className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
                  <Activity className="size-3.5" />
                  {t.kpis.total}
                </div>
                <div className="lg-num mt-1 text-[20px] font-semibold text-fg">{report.total_attempts}</div>
              </div>
              <div className="rounded-xl border border-line bg-surface p-3">
                <div className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
                  <CircleCheck className="size-3.5 text-ok" />
                  {t.kpis.successRate}
                </div>
                <div className="lg-num mt-1 text-[20px] font-semibold text-ok">{ratePct}</div>
              </div>
              <div className="rounded-xl border border-line bg-surface p-3">
                <div className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
                  <Clock className="size-3.5" />
                  {t.kpis.medianLatency}
                </div>
                <div className="lg-num mt-1 text-[16px] font-semibold text-fg">
                  {report.median_duration_ms != null ? formatDurationMs(report.median_duration_ms) : "—"}
                  {report.p95_duration_ms != null && (
                    <span className="text-[12px] font-normal text-fg-3">
                      {" "}
                      / {formatDurationMs(report.p95_duration_ms)}
                    </span>
                  )}
                </div>
              </div>
              <div className="rounded-xl border border-line bg-surface p-3">
                <div className="flex items-center gap-1.5 text-[11.5px] text-fg-3">
                  <CircleAlert className="size-3.5 text-err" />
                  {t.kpis.failures}
                </div>
                <div className="lg-num mt-1 text-[20px] font-semibold text-fg">
                  {failures}
                  {report.cancelled_count > 0 && (
                    <span className="text-[12px] font-normal text-fg-3"> · {t.cancelledCount(report.cancelled_count)}</span>
                  )}
                </div>
              </div>
            </div>

            {/* Failure Stage & Root Cause Breakdown */}
            {(report.by_failure_stage.length > 0 ||
              report.by_failure_kind.length > 0 ||
              report.by_upstream_provider.length > 0) && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                {report.by_failure_stage.length > 0 && (
                  <div className="rounded-xl border border-line bg-surface p-3">
                    <div className="mb-2 text-[12px] font-semibold text-fg-2">{t.byStage}</div>
                    <div className="flex flex-wrap gap-1.5">
                      {report.by_failure_stage.map((b) => (
                        <Pill key={b.key} tone="warn">
                          {t.stages[b.key] ?? b.key} · {b.count}
                        </Pill>
                      ))}
                    </div>
                  </div>
                )}
                {report.by_failure_kind.length > 0 && (
                  <div className="rounded-xl border border-line bg-surface p-3">
                    <div className="mb-2 text-[12px] font-semibold text-fg-2">{t.byKind}</div>
                    <div className="flex flex-wrap gap-1.5">
                      {report.by_failure_kind.map((b) => (
                        <Pill key={b.key} tone="err">
                          {t.kinds[b.key] ?? b.key} · {b.count}
                        </Pill>
                      ))}
                    </div>
                  </div>
                )}
                {report.by_upstream_provider.length > 0 && (
                  <div className="rounded-xl border border-line bg-surface p-3">
                    <div className="mb-2 text-[12px] font-semibold text-fg-2">{t.byUpstream}</div>
                    <div className="flex flex-wrap gap-1.5">
                      {report.by_upstream_provider.map((u) => (
                        <Pill key={u.upstream_provider} tone={u.failed > 0 && u.ready === 0 ? "err" : "accent"}>
                          {u.upstream_provider} · {u.ready}/{u.total}
                        </Pill>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            )}

            {/* Recent Attempts Table */}
            {report.recent.length > 0 && (
              <div className="overflow-x-auto rounded-xl border border-line bg-surface">
                <table className="w-full border-collapse text-left text-[12.5px]">
                  <thead>
                    <tr className="border-b border-line bg-sunken/50 text-[11.5px] font-medium text-fg-3">
                      <th className="px-3.5 py-2.5">{t.columns.target}</th>
                      <th className="px-3.5 py-2.5">{t.columns.outcome}</th>
                      <th className="px-3.5 py-2.5">{t.columns.phases}</th>
                      <th className="px-3.5 py-2.5">{t.columns.detail}</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-line">
                    {report.recent.map((rec) => (
                      <tr key={rec.session_id} className="align-top">
                        <td className="px-3.5 py-2.5">
                          <div className="flex items-center gap-2">
                            <ProviderLogo provider={{ id: rec.provider_id, driver: rec.driver }} size={20} />
                            <div>
                              <div className="font-medium text-fg">
                                <code className="lg-num">{rec.provider_id}</code>
                                {rec.upstream_provider && (
                                  <span className="ml-1.5 rounded bg-accent-soft px-1.5 py-0.5 text-[11px] font-medium text-accent">
                                    {rec.upstream_provider}
                                  </span>
                                )}
                              </div>
                              <div className="text-[11px] text-fg-3">
                                {driverLabel(rec.driver)}
                                {rec.metrics.proxy_used ? ` · ${t.proxy}` : ""}
                                {rec.metrics.isolated_state_dir ? ` · ${t.isolated}` : ""}
                              </div>
                            </div>
                          </div>
                        </td>
                        <td className="px-3.5 py-2.5 whitespace-nowrap">
                          <Pill tone={OUTCOME_TONE[rec.outcome] ?? "neutral"}>
                            {t.outcomes[rec.outcome] ?? rec.outcome}
                          </Pill>
                          {rec.metrics.cli_exit_code != null && (
                            <div className="lg-num mt-1 text-[11px] text-fg-3">
                              {t.exitCode(rec.metrics.cli_exit_code)}
                            </div>
                          )}
                        </td>
                        <td className="px-3.5 py-2.5">
                          <PhaseSummary rec={rec} />
                        </td>
                        <td className="max-w-[280px] px-3.5 py-2.5 text-[11.5px] text-fg-2">
                          {rec.metrics.failure_stage && (
                            <div className="mb-1 font-medium text-err">
                              {t.stages[rec.metrics.failure_stage] ?? rec.metrics.failure_stage}
                              {rec.metrics.failure_kind &&
                                ` · ${t.kinds[rec.metrics.failure_kind] ?? rec.metrics.failure_kind}`}
                            </div>
                          )}
                          <div className="[overflow-wrap:anywhere]">
                            {rec.metrics.diagnostic ?? rec.message ?? "—"}
                          </div>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </>
        )}
      </div>
    </Sheet>
  );
}
