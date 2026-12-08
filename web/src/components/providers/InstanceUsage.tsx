import type * as React from "react";
import { useMemo } from "react";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { startOfDay } from "@/lib/days";
import { formatNumber, formatPct, formatUsd } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { cacheShare } from "@/lib/stats";
import type { ProviderUsage } from "@/types/telemetry";

const HOUR = 3_600_000;

/**
 * What one instance cost over the last 5 hours, today and the last 7 days beside its all-time
 * usage `all`, and the models it served in those 7 days.
 */
export function InstanceUsage({ providerId, all }: { providerId: string; all: ProviderUsage | undefined }): React.JSX.Element {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.providers.sheet;
  const key = useMemo(() => ({ client, providerId }), [client, providerId]);
  const ranges = useRevisionResource(
    async () => {
      const now = Date.now();
      const of = async (from: number): Promise<ProviderUsage | undefined> =>
        (await client.usage({ from, to: now + 1 })).providers?.find((p) => p.provider_id === providerId);
      const [h5, today, d7] = await Promise.all([of(now - 5 * HOUR), of(startOfDay(now)), of(now - 7 * 24 * HOUR)]);
      return { h5, today, d7 };
    },
    key,
    snapshot?.usage?.revision ?? 0,
  );
  if (!all || all.calls === 0) return <p className="lg-hint m-0">{t.noUsage}</p>;
  const cells: Array<[string, ProviderUsage | undefined]> = [
    [t.periods.h5, ranges.data?.h5],
    [t.periods.today, ranges.data?.today],
    [t.periods.d7, ranges.data?.d7],
    [t.periods.all, all],
  ];
  const models = (ranges.data?.d7?.models ?? []).slice(0, 6);
  // A period without calls costs nothing; one not read (yet) shows no figure.
  const settled = ranges.status === "ready";
  return (
    <div className="@container flex flex-col gap-3">
      <dl className="m-0 grid grid-cols-2 gap-2 @min-[480px]:grid-cols-4">
        {cells.map(([label, usage]) => (
          <div key={label} className="min-w-0 rounded-lg border border-line px-3 py-2">
            <dt className="truncate text-[11.5px] text-fg-3">{label}</dt>
            <dd className="m-0">
              <div className="lg-num text-[15px] font-semibold text-fg">
                {usage || settled ? formatUsd(usage?.cost_usd ?? 0) : ranges.status === "loading" ? "…" : "—"}
              </div>
              <div className="lg-num truncate text-[11px] text-fg-4">{usage || settled ? t.calls(formatNumber(usage?.calls ?? 0)) : " "}</div>
            </dd>
          </div>
        ))}
      </dl>
      {models.length > 0 && (
        <table className="w-full border-collapse text-[12px]">
          <thead>
            <tr className="text-left text-[11.5px] text-fg-4 [&>th]:pb-1 [&>th]:font-normal">
              <th>{t.topModels}</th>
              <th className="w-14 text-right">{m.usage.col.calls}</th>
              <th className="hidden w-16 text-right @min-[400px]:table-cell">{m.usage.hitRate}</th>
              <th className="w-16 text-right">{m.usage.col.cost}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {models.map((model) => (
              <tr key={model.model_id} className="[&>td]:py-1.5">
                <td className="max-w-0">
                  <code className="block truncate text-fg-2" title={model.model_id}>
                    {model.model_id}
                  </code>
                </td>
                <td className="lg-num text-right text-fg-3">{formatNumber(model.calls)}</td>
                <td className="lg-num hidden text-right text-fg-3 @min-[400px]:table-cell">{formatPct(cacheShare(model.tokens), 0)}</td>
                <td className="lg-num text-right font-medium text-fg">{model.cost_usd == null ? "—" : formatUsd(model.cost_usd)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <p className="lg-hint m-0">
        {t.usageNote}{" "}
        <a className="text-accent hover:underline" href="#/usage">
          {t.openUsage}
        </a>
      </p>
    </div>
  );
}
