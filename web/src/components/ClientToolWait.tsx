import { CheckCircle2, Clock3, TimerOff } from "lucide-react";
import { useGatewayClock } from "@/hooks/gateway";
import { formatDurationMs, formatSmartTime } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { ToolCallRecord } from "@/types/telemetry";

/** The gateway clock drives the countdown. Only a ledger update may close it. */
export function ClientToolWait({ record }: { record: ToolCallRecord }) {
  const now = useGatewayClock(record.status === "pending");
  const { m } = useI18n();
  const t = m.tools.clientWait;
  const wait = record.client_wait;
  if (!wait) return null;
  const pending = record.status === "pending";
  const missing = record.status === "abandoned";
  const released = wait.released_at_unix_ms;
  const late = released != null && record.result_task_id != null;
  const deadline = wait.deadline_unix_ms;
  const remaining = Math.max(0, deadline - now);
  const span = Math.max(1, deadline - wait.parked_at_unix_ms);
  const title = pending ? t.waiting : missing ? t.released : late ? t.late : t.returned;
  const hint = pending ? t.hint : missing ? t.missing : late ? t.lateHint : null;
  const Icon = pending ? Clock3 : missing ? TimerOff : CheckCircle2;
  return (
    <div className="rounded-lg border border-line bg-sunken px-3 py-2 text-xs text-fg-2" data-client-wait={late ? "late" : record.status}>
      <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
        <strong className={`inline-flex items-center gap-1.5 font-medium ${pending ? "text-accent" : missing ? "text-warn" : "text-fg"}`}>
          <Icon size={14} aria-hidden />{title}
        </strong>
        <span className="lg-num flex flex-wrap gap-x-2">
          <span>{t.sent(formatSmartTime(record.started_at_unix_ms))}</span>
          {pending && <span>{remaining ? t.remaining(Math.ceil(remaining / 1000), formatSmartTime(deadline)) : t.checking}</span>}
          {released != null && <span>{t.closed(formatSmartTime(released))}</span>}
          {record.duration_ms != null && <span>{t.elapsed(formatDurationMs(record.duration_ms))}</span>}
        </span>
      </div>
      {pending && <div aria-hidden className="mt-2 h-1 overflow-hidden rounded-full bg-line">
        <div className="h-full rounded-full bg-accent" style={{ width: Math.min(100, remaining * 100 / span) + "%" }} />
      </div>}
      {hint && <p className="mb-0 mt-1.5 leading-relaxed text-fg-3">{hint}</p>}
    </div>
  );
}
