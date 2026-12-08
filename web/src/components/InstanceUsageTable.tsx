import * as React from "react";
import { useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { Meter, ProviderBadge } from "@/components/ui";
import { formatCompact, formatNumber, formatPct, formatUsd } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { cacheShare, totalTokens } from "@/lib/stats";
import type { ModelUsage, ProviderUsage } from "@/types/telemetry";

function ModelRows({
  models,
  instanceCost,
  label,
}: {
  models: readonly ModelUsage[];
  instanceCost: number;
  label: string;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.usage;
  return (
    <table className="lg-table m-0 w-full" aria-label={label}>
      <thead>
        <tr>
          <th>{t.col.model}</th>
          <th className="num">{t.col.calls}</th>
          <th className="num">{t.col.total}</th>
          <th className="num hide-sm">{t.hitRate}</th>
          <th className="num">{t.col.cost}</th>
          <th className="hide-sm w-[140px]">{t.col.share}</th>
        </tr>
      </thead>
      <tbody>
        {models.map((model) => {
          const hit = cacheShare(model.tokens);
          const share = instanceCost > 0 && model.cost_usd != null ? model.cost_usd / instanceCost : 0;
          return (
            <tr key={model.model_id}>
              <td>
                <code className="text-[12px] [overflow-wrap:anywhere]">{model.model_id}</code>
              </td>
              <td className="num">{formatNumber(model.calls)}</td>
              <td className="num">{formatCompact(totalTokens(model.tokens))}</td>
              <td className="num hide-sm">{hit === null ? "—" : formatPct(hit, 1)}</td>
              <td className="num font-medium text-fg">{model.cost_usd == null ? "—" : formatUsd(model.cost_usd)}</td>
              <td className="hide-sm">
                <Meter ratio={share} label={`${model.model_id} share`} />
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

/** Usage per instance, each row opening onto the models that instance served. */
export function InstanceUsageTable({
  providers,
  totalCost,
}: {
  providers: readonly ProviderUsage[];
  totalCost: number;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.usage;
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set());
  const toggle = (id: string): void =>
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  return (
    <div className="lg-table-wrap">
      <table className="lg-table">
        <thead>
          <tr>
            <th>{t.col.instance}</th>
            <th className="num">{t.col.calls}</th>
            <th className="num hide-sm">{t.col.input}</th>
            <th className="num hide-sm">{t.col.cached}</th>
            <th className="num hide-sm">{t.col.output}</th>
            <th className="num">{t.col.total}</th>
            <th className="num hide-sm">{t.hitRate}</th>
            <th className="num hide-sm">{t.col.savings}</th>
            <th className="num">{t.col.cost}</th>
            <th className="hide-sm w-[140px]">{t.col.share}</th>
          </tr>
        </thead>
        <tbody>
          {providers.map((p) => {
            const share = totalCost > 0 ? p.cost_usd / totalCost : 0;
            const models = p.models ?? [];
            const expanded = open.has(p.provider_id);
            const hit = cacheShare(p.tokens);
            return (
              <React.Fragment key={p.provider_id}>
                <tr className={models.length > 0 ? "cursor-pointer" : undefined} onClick={models.length > 0 ? () => toggle(p.provider_id) : undefined}>
                  <td>
                    <span className="inline-flex min-w-0 items-center gap-1">
                      {models.length > 0 ? (
                        <button
                          type="button"
                          className="-ml-1 inline-flex h-6 w-6 flex-none items-center justify-center rounded text-fg-3 hover:text-fg"
                          aria-expanded={expanded}
                          aria-label={expanded ? t.collapse(p.provider_id) : t.expand(p.provider_id)}
                          title={expanded ? t.collapse(p.provider_id) : t.expand(p.provider_id)}
                          onClick={(e) => {
                            e.stopPropagation();
                            toggle(p.provider_id);
                          }}
                        >
                          {expanded ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                        </button>
                      ) : (
                        <span className="inline-block w-5 flex-none" aria-hidden="true" />
                      )}
                      <ProviderBadge id={p.provider_id} />
                    </span>
                  </td>
                  <td className="num">{formatNumber(p.calls)}</td>
                  <td className="num hide-sm">{formatCompact(p.tokens.input)}</td>
                  <td className="num hide-sm">{formatCompact(p.tokens.cached_input)}</td>
                  <td className="num hide-sm">{formatCompact(p.tokens.output)}</td>
                  <td className="num">{formatCompact(totalTokens(p.tokens))}</td>
                  <td className="num hide-sm">{hit === null ? "—" : formatPct(hit, 1)}</td>
                  <td className="num hide-sm text-ok-fg">{formatUsd(p.cache_savings_usd)}</td>
                  <td className="num font-medium text-fg">{formatUsd(p.cost_usd)}</td>
                  <td className="hide-sm">
                    <Meter ratio={share} label={`${p.provider_id} share`} />
                  </td>
                </tr>
                {expanded && (
                  <tr>
                    <td colSpan={10} className="bg-surface-2/40 !py-2">
                      <ModelRows models={models} instanceCost={p.cost_usd} label={t.instanceModels(p.provider_id)} />
                    </td>
                  </tr>
                )}
              </React.Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
