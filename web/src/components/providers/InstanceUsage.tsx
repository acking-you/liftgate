import type * as React from "react";
import { useMemo } from "react";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { formatCompact, formatNumber, formatPct, formatUsd } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { cacheShare } from "@/lib/quotaUsd";
import type { ProviderUsage, UsageTokens } from "@/types/telemetry";

const HOUR = 3_600_000;

function totalTokens(tokens: UsageTokens): number {
  return tokens.input + tokens.cached_input + tokens.cache_write + tokens.output;
}

function startOfToday(now: number): number {
  const day = new Date(now);
  day.setHours(0, 0, 0, 0);
  return day.getTime();
}

/** What one instance used and cost over the last 5 hours, today, the last 7 days and all time. */
export function InstanceUsage({ providerId }: { providerId: string }): React.JSX.Element {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.providers.sheet;
  const key = useMemo(() => ({ client, providerId }), [client, providerId]);
  const ranges = useRevisionResource(
    async () => {
      const now = Date.now();
      const of = async (from: number): Promise<ProviderUsage | undefined> =>
        (await client.usage({ from, to: now + 1 })).providers?.find((p) => p.provider_id === providerId);
      const [h5, today, d7] = await Promise.all([of(now - 5 * HOUR), of(startOfToday(now)), of(now - 7 * 24 * HOUR)]);
      return { h5, today, d7 };
    },
    key,
    snapshot?.usage?.revision ?? 0,
  );
  const all = snapshot?.usage?.by_provider?.find((p) => p.provider_id === providerId);
  if (!all || all.calls === 0) return <p className="lg-hint m-0">{t.noUsage}</p>;
  const cells: Array<[string, ProviderUsage | undefined]> = [
    [t.periods.h5, ranges.data?.h5],
    [t.periods.today, ranges.data?.today],
    [t.periods.d7, ranges.data?.d7],
    [t.periods.all, all],
  ];
  const models = (ranges.data?.d7?.models ?? []).slice(0, 6);
  return (
    <div className="@container flex flex-col gap-3">
      <p className="lg-hint m-0">{t.usageSub}</p>
      <dl className="m-0 grid grid-cols-2 gap-2 @min-[480px]:grid-cols-4">
        {cells.map(([label, usage]) => {
          const hit = usage ? cacheShare(usage.tokens) : null;
          return (
            <div key={label} className="min-w-0 rounded-lg border border-line px-3 py-2">
              <dt className="truncate text-[11.5px] text-fg-3">{label}</dt>
              <dd className="m-0">
                <div className="lg-num text-[15px] font-semibold text-fg">
                  {usage ? formatUsd(usage.cost_usd) : ranges.status === "loading" ? "…" : formatUsd(0)}
                </div>
                {usage && (
                  <div className="truncate text-[11px] text-fg-4" title={hit === null ? undefined : t.hit(formatPct(hit, 1))}>
                    {t.usageDetail(formatNumber(usage.calls), formatCompact(totalTokens(usage.tokens)))}
                  </div>
                )}
              </dd>
            </div>
          );
        })}
      </dl>
      {models.length > 0 && (
        <div className="min-w-0">
          <div className="mb-1 text-[11.5px] font-medium text-fg-3">{t.topModels}</div>
          <ul className="m-0 list-none divide-y divide-line p-0">
            {models.map((model) => {
              const hit = cacheShare(model.tokens);
              return (
                <li key={model.model_id} className="flex min-w-0 items-center gap-3 py-1.5 text-[12px]">
                  <code className="min-w-0 flex-1 truncate text-fg-2" title={model.model_id}>
                    {model.model_id}
                  </code>
                  <span className="lg-num flex-none text-fg-4">{formatNumber(model.calls)}</span>
                  {hit !== null && <span className="lg-num hidden flex-none text-fg-4 sm:inline">{formatPct(hit, 0)}</span>}
                  <span className="lg-num w-16 flex-none text-right font-medium text-fg">
                    {model.cost_usd == null ? "—" : formatUsd(model.cost_usd)}
                  </span>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      <a className="text-[12px] text-accent hover:underline" href="#/usage">
        {t.openUsage}
      </a>
    </div>
  );
}
