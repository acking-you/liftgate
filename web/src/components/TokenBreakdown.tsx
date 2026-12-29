import { formatNumber } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { AcpUsage, UsageTokens } from "@/types/telemetry";

type Counts = AcpUsage | UsageTokens;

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

export function TokenBreakdown({ usage, horizontal = false }: { usage: Counts; horizontal?: boolean }) {
  const { m } = useI18n();
  const t = m.overview.sheet;
  const [input, read, write, output] = "cache_write" in usage
    ? [usage.input, usage.cached_input, usage.cache_write, usage.output]
    : [usage.inputTokens, usage.cachedReadTokens, usage.cachedWriteTokens, usage.outputTokens];
  return (
    <div className={horizontal ? "mt-1 flex flex-wrap items-center gap-x-5 gap-y-1" : "text-left"}>
      <div className={horizontal ? "contents" : "grid grid-cols-[auto_auto] gap-x-3 gap-y-0.5"}>
        {([ [t.uncached, input], [t.output, output], [t.cacheRead, read], [t.cacheWrite, write] ] as const)
          .map(([label, count]) => (
            <span key={label} className="lg-num whitespace-normal text-[12px] text-fg">
              <span className="text-fg-3">{label} </span>{formatNumber(count)}
            </span>
          ))}
      </div>
      <WriteDuration usage={usage} />
    </div>
  );
}
