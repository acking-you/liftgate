import * as React from "react";
import { ArrowRight } from "lucide-react";
import { Card, Figure, Meter } from "@/components/ui";
import { formatBytes, formatNumber, formatPct } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { WIRE_BUDGET_BYTES, elasticStats } from "@/lib/stats";
import type { ElasticIoTelemetry, SessionSummary } from "@/types/telemetry";

export function ElasticCard({
  io,
  sessions,
  onOpenSpills,
}: {
  io: ElasticIoTelemetry;
  sessions: SessionSummary[];
  onOpenSpills?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.overview.elastic;
  const s = elasticStats(io);
  const { tool_result_spills_created: live, history_spills_created: history } = io;
  const peakWire = sessions.reduce((max, sess) => Math.max(max, sess.mcp?.wire_bytes ?? 0), 0);
  const wireRatio = peakWire / WIRE_BUDGET_BYTES;
  return (
    <Card title={t.title}>
      <div className="grid grid-cols-2 gap-x-8 gap-y-5 xl:grid-cols-4">
        <Figure
          label={t.orchestrated}
          value={formatPct(s.orchestrationRatio)}
          sub={t.callsOf(formatNumber(s.orchestrator), formatNumber(s.forwarded))}
        />
        <Figure
          label={t.inline}
          value={formatPct(s.inlineRatio)}
          sub={
            s.resultsSpilled > 0 && onOpenSpills ? (
              <button
                type="button"
                className="lg-link text-[12px]"
                title={t.openSpillsHint}
                onClick={onOpenSpills}
              >
                {t.spills(formatNumber(s.resultsSpilled))}
                <ArrowRight />
              </button>
            ) : (
              t.spills(formatNumber(s.resultsSpilled))
            )
          }
        />
        <Figure
          label={t.zeroRtt}
          value={formatNumber(s.zeroRttTotal)}
          sub={t.zeroRttParts(s.zeroRttSearches, s.zeroRttSpillReads, s.zeroRttPreflight)}
        />
        <div className="min-w-0">
          <div className="text-[12px] text-fg-3">{t.wirePeak}</div>
          <div className="mt-0.5 text-[15px] font-semibold text-fg">
            {formatBytes(peakWire)}
            <span className="ml-1 text-[12px] font-normal text-fg-4">/ {formatBytes(WIRE_BUDGET_BYTES)}</span>
          </div>
          <div className="mt-2">
            <Meter ratio={wireRatio} tone={wireRatio > 0.9 ? "warn" : undefined} label={t.wireRatio} />
          </div>
        </div>
      </div>
      {s.spillsCreated > 0 && (
        <div className="mt-4 flex flex-wrap justify-between gap-2 border-t border-line pt-3 text-[12px] text-fg-3">
          <span>{t.files(formatNumber(s.spillsCreated), formatBytes(s.spillsBytes))}</span>
          {live != null && history != null && (
            <span>{t.fileKinds(formatNumber(live), formatNumber(history), formatNumber(Math.max(0, s.spillsCreated - live - history)))}</span>
          )}
        </div>
      )}
    </Card>
  );
}
