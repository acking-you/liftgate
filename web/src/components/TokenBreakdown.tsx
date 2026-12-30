import { formatNumber } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { AcpUsage, TaskSnapshot, UsageTokens } from "@/types/telemetry";

type Counts = AcpUsage | UsageTokens;

/** Earlier versions stored an all-zero object on MCP suspension. */
export function lacksReading(task: TaskSnapshot): boolean {
  if (task.phase !== "completed" || task.shared_usage) return false;
  const u = task.usage;
  return !u || (task.provider_id === "claude-code" &&
    !u.inputTokens && !u.cachedReadTokens && !u.cachedWriteTokens && !u.outputTokens && !u.totalTokens);
}

export function TaskTokens({ task }: { task: TaskSnapshot }) {
  const t = useI18n().m.overview.sheet;
  if (lacksReading(task)) return <span className="text-[12px] text-fg-3" title={t.noReadingHint}>{t.noReading}</span>;
  const usage = task.usage ?? task.shared_usage;
  if (!usage) return <span className="text-fg-4">—</span>;
  return <TokenBreakdown usage={usage} shared={!!task.shared_usage} />;
}

export function WriteDuration({ usage }: { usage: AcpUsage | Pick<UsageTokens, "cache_write" | "cache_write_5m" | "cache_write_1h"> }) {
  const { m } = useI18n();
  const [total, short, long] = "cache_write" in usage
    ? [usage.cache_write, usage.cache_write_5m ?? 0, usage.cache_write_1h ?? 0]
    : [usage.cachedWriteTokens, usage.cacheCreation?.ephemeral_5m_input_tokens ?? 0,
       usage.cacheCreation?.ephemeral_1h_input_tokens ?? 0];
  if (!total) return null;
  const unknown = total - short - long;
  return (
    <span className="lg-num flex flex-wrap gap-x-2 text-[11px] text-fg-3">
      {short > 0 && <span>5m {formatNumber(short)}</span>}
      {long > 0 && <span>1h {formatNumber(long)}</span>}
      {unknown > 0 && <span>{m.overview.sheet.durationUnknown} {formatNumber(unknown)}</span>}
    </span>
  );
}

export function TokenBreakdown({ usage, horizontal = false, shared = false }: { usage: Counts; horizontal?: boolean; shared?: boolean }) {
  const { m } = useI18n();
  const t = m.overview.sheet;
  const [input, read, write, output] = "cache_write" in usage
    ? [usage.input, usage.cached_input, usage.cache_write, usage.output]
    : [usage.inputTokens, usage.cachedReadTokens, usage.cachedWriteTokens, usage.outputTokens];
  return (
    <div className={horizontal ? "mt-1 flex flex-wrap items-center gap-x-5 gap-y-1" : "text-left"}>
      {shared && <span className="mb-0.5 block text-[11px] text-fg-3" title={t.sharedHint}>{t.sharedUsage}</span>}
      <div className={horizontal ? "contents" : "grid grid-cols-[auto_auto] gap-x-3 gap-y-0.5"}>
        {([ [t.uncached, input], [t.output, output], [t.cacheRead, read], [t.cacheWrite, write] ] as const)
          .map(([label, count]) => (
            <span key={label} className="lg-num whitespace-nowrap text-[12px] text-fg">
              <span className="text-fg-3">{label} </span>{formatNumber(count)}
            </span>
          ))}
      </div>
      <WriteDuration usage={usage} />
    </div>
  );
}
