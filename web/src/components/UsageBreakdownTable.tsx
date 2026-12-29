import { WriteDuration } from "@/components/TokenBreakdown";
import * as React from "react";
import { useMemo, useState } from "react";
import { ArrowDown, ArrowUp } from "lucide-react";
import { Meter, ProviderBadge, Usd } from "@/components/ui";
import { formatCompact, formatNumber, formatPct, formatUsd } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { providerMeta } from "@/lib/provider";
import { cacheShare, totalTokens } from "@/lib/stats";
import type { ModelPricingEntry, ModelUsage, ProviderUsage, UsageTokens } from "@/types/telemetry";

/** How the rows are cut: one per instance and model, per instance, or per model. */
export type BreakdownGroup = "pair" | "provider" | "model";

type SortKey =
  | "provider"
  | "model"
  | "calls"
  | "input"
  | "cached"
  | "write"
  | "output"
  | "total"
  | "hit"
  | "savings"
  | "cost";

type SortDir = "asc" | "desc";

interface Row {
  key: string;
  provider: string | null;
  model: string | null;
  pricingKey: string | null;
  calls: number;
  auxiliary: number;
  tokens: UsageTokens;
  /** Cost of the row's priced calls; `null` when none of them has a price. */
  cost: number | null;
  /** Calls whose model has no price, left out of `cost`. */
  unpriced: number;
  savings: number | null;
}

const ZERO: UsageTokens = { input: 0, cached_input: 0, cache_write: 0, output: 0, thought: 0 };

function addTokens(a: UsageTokens, b: UsageTokens): UsageTokens {
  return {
    input: a.input + b.input,
    cached_input: a.cached_input + b.cached_input,
    cache_write: a.cache_write + b.cache_write,
    cache_write_5m: (a.cache_write_5m ?? 0) + (b.cache_write_5m ?? 0),
    cache_write_1h: (a.cache_write_1h ?? 0) + (b.cache_write_1h ?? 0),
    output: a.output + b.output,
    thought: a.thought + b.thought,
  };
}

function modelRow(model: ModelUsage, provider: string | null): Row {
  return {
    key: `${provider ?? ""}\u0000${model.model_id}`,
    provider,
    model: model.model_id,
    pricingKey: model.pricing_key,
    calls: model.calls,
    auxiliary: model.auxiliary_calls,
    tokens: model.tokens,
    cost: model.cost_usd,
    unpriced: model.cost_usd === null ? model.calls : 0,
    savings: null,
  };
}

function providerRow(p: ProviderUsage): Row {
  // An instance whose every call is unpriced has no cost at all, not a cost of $0.
  const allUnpriced = p.calls > 0 && p.unpriced_calls >= p.calls;
  return {
    key: p.provider_id,
    provider: p.provider_id,
    model: null,
    pricingKey: null,
    calls: p.calls,
    auxiliary: p.auxiliary_calls,
    tokens: p.tokens,
    cost: allUnpriced ? null : p.cost_usd,
    unpriced: p.unpriced_calls,
    savings: p.cache_savings_usd,
  };
}

/** The groupings the data allows: instance × model needs instances that list their models. */
export function breakdownGroups(models: readonly ModelUsage[], providers: readonly ProviderUsage[]): BreakdownGroup[] {
  const groups: BreakdownGroup[] = [];
  if (providers.some((p) => (p.models ?? []).length > 0)) groups.push("pair");
  if (providers.length > 0) groups.push("provider");
  if (models.length > 0 || groups.length === 0) groups.push("model");
  return groups;
}

function rowsOf(group: BreakdownGroup, models: readonly ModelUsage[], providers: readonly ProviderUsage[]): Row[] {
  switch (group) {
    case "pair":
      // An instance that does not list its models still gets its own row, so no call drops out.
      return providers.flatMap((p) =>
        (p.models ?? []).length > 0
          ? (p.models ?? []).map((model) => modelRow(model, p.provider_id))
          : [providerRow(p)],
      );
    case "provider":
      return providers.map(providerRow);
    case "model":
      return models.map((model) => modelRow(model, null));
  }
}

function numberOf(row: Row, key: SortKey): number | null {
  switch (key) {
    case "calls":
      return row.calls;
    case "input":
      return row.tokens.input;
    case "cached":
      return row.tokens.cached_input;
    case "write":
      return row.tokens.cache_write;
    case "output":
      return row.tokens.output;
    case "total":
      return totalTokens(row.tokens);
    case "hit":
      return cacheShare(row.tokens);
    case "savings":
      return row.savings;
    case "cost":
      return row.cost;
    case "provider":
    case "model":
      return null;
  }
}

/** Sorts by `key`; rows without a value (no price, no prompt) stay last either way. */
function sortRows(rows: Row[], key: SortKey, dir: SortDir): Row[] {
  const sign = dir === "asc" ? 1 : -1;
  return [...rows].sort((a, b) => {
    let order = 0;
    if (key === "provider") {
      // The column shows each instance's display name, so that is what sorts.
      order = sign * providerMeta(a.provider).label.localeCompare(providerMeta(b.provider).label);
    } else if (key === "model") {
      order = sign * (a.model ?? "").localeCompare(b.model ?? "");
    } else {
      const x = numberOf(a, key);
      const y = numberOf(b, key);
      if (x === null || y === null) {
        if (x !== y) return x === null ? 1 : -1;
      } else {
        order = sign * (x - y);
      }
    }
    // Ties fall back to the costliest, then the busiest, then by name, so the order never jumps.
    return (
      order ||
      (b.cost ?? -1) - (a.cost ?? -1) ||
      b.calls - a.calls ||
      a.key.localeCompare(b.key)
    );
  });
}

function SortHeader({
  label,
  sortKey,
  sort,
  onSort,
  numeric = false,
  className,
}: {
  label: string;
  sortKey: SortKey;
  sort: { key: SortKey; dir: SortDir };
  onSort: (key: SortKey) => void;
  numeric?: boolean;
  className?: string;
}): React.JSX.Element {
  const active = sort.key === sortKey;
  const Arrow = sort.dir === "asc" ? ArrowUp : ArrowDown;
  return (
    <th
      scope="col"
      className={[numeric ? "num" : undefined, className].filter(Boolean).join(" ") || undefined}
      aria-sort={active ? (sort.dir === "asc" ? "ascending" : "descending") : undefined}
    >
      <button
        type="button"
        className={`inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 font-[inherit] text-[12px] hover:text-fg ${
          numeric ? "flex-row-reverse" : ""
        } ${active ? "font-medium text-fg" : "text-current"}`}
        onClick={() => onSort(sortKey)}
      >
        {label}
        <Arrow className={`h-3 w-3 flex-none ${active ? "" : "invisible"}`} aria-hidden="true" />
      </button>
    </th>
  );
}

/**
 * Usage and cost per instance and model (or per instance, or per model), sortable by any
 * column header. Rows whose model has no price say so, with a way to set one.
 */
export function UsageBreakdownTable({
  group,
  models,
  providers,
  pricing,
  onSetPrice,
}: {
  group: BreakdownGroup;
  models: readonly ModelUsage[];
  providers: readonly ProviderUsage[];
  pricing: ReadonlyMap<string, ModelPricingEntry>;
  onSetPrice: (entry: ModelPricingEntry) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.usage;
  const [sort, setSort] = useState<{ key: SortKey; dir: SortDir }>({ key: "cost", dir: "desc" });
  const base = useMemo(() => rowsOf(group, models, providers), [group, models, providers]);
  // A column the grouping does not show sorts by cost instead.
  const shownKey: SortKey =
    (sort.key === "provider" && group === "model") ||
    (sort.key === "model" && group === "provider") ||
    (sort.key === "savings" && group !== "provider")
      ? "cost"
      : sort.key;
  const effective = shownKey === sort.key ? sort : { key: shownKey, dir: "desc" as const };
  const rows = useMemo(() => sortRows(base, effective.key, effective.dir), [base, effective.key, effective.dir]);

  // Toggles against the order on screen, which may be the cost fallback rather than `sort`.
  const onSort = (key: SortKey): void =>
    setSort(
      effective.key === key
        ? { key, dir: effective.dir === "asc" ? "desc" : "asc" }
        : { key, dir: key === "provider" || key === "model" ? "asc" : "desc" },
    );

  const showProvider = group !== "model";
  const showModel = group !== "provider";
  const showSavings = group === "provider";
  const showWrite = rows.some((row) => row.tokens.cache_write > 0);
  const sum = rows.reduce<UsageTokens>((acc, row) => addTokens(acc, row.tokens), ZERO);
  const calls = rows.reduce((acc, row) => acc + row.calls, 0);
  const cost = rows.reduce((acc, row) => acc + (row.cost ?? 0), 0);
  const savings = rows.reduce((acc, row) => acc + (row.savings ?? 0), 0);
  const sumHit = cacheShare(sum);
  const head = { sort: effective, onSort };

  return (
    <div className="lg-table-wrap">
      <table className="lg-table">
        <thead>
          <tr>
            {showProvider && <SortHeader {...head} label={t.col.provider} sortKey="provider" />}
            {showModel && <SortHeader {...head} label={t.col.model} sortKey="model" />}
            <SortHeader {...head} label={t.col.calls} sortKey="calls" numeric />
            <SortHeader {...head} label={t.col.input} sortKey="input" numeric className="hide-sm" />
            <SortHeader {...head} label={t.col.cached} sortKey="cached" numeric className="hide-sm" />
            {showWrite && <SortHeader {...head} label={t.col.write} sortKey="write" numeric />}
            <SortHeader {...head} label={t.col.output} sortKey="output" numeric className="hide-sm" />
            <SortHeader {...head} label={t.col.total} sortKey="total" numeric />
            <SortHeader {...head} label={t.hitRate} sortKey="hit" numeric className="hide-sm" />
            {showSavings && <SortHeader {...head} label={t.col.savings} sortKey="savings" numeric className="hide-sm" />}
            <SortHeader {...head} label={t.col.cost} sortKey="cost" numeric />
            <th scope="col" className="hide-sm">
              {t.col.share}
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => {
            const entry = row.pricingKey !== null ? pricing.get(row.pricingKey) : undefined;
            const share = row.cost !== null && cost > 0 ? row.cost / cost : 0;
            const hit = cacheShare(row.tokens);
            const name = [row.provider, row.model].filter(Boolean).join(" · ");
            return (
              <tr key={row.key} data-tone={row.unpriced > 0 ? "warn" : undefined}>
                {showProvider && (
                  <td>{row.provider !== null && <ProviderBadge id={row.provider} className="text-[12px]" />}</td>
                )}
                {showModel && (
                  <td className="text-[12px]">
                    <div className="lg-num text-fg [overflow-wrap:anywhere]">{row.model}</div>
                    {entry?.label && <div className="text-[12px] text-fg-4">{entry.label}</div>}
                  </td>
                )}
                <td className="num">
                  {formatNumber(row.calls)}
                  {row.auxiliary > 0 && (
                    <span className="text-fg-4" title={t.auxiliaryCalls(formatNumber(row.auxiliary))}>
                      {" "}
                      · {formatNumber(row.auxiliary)}
                    </span>
                  )}
                </td>
                <td className="num hide-sm">{formatCompact(row.tokens.input)}</td>
                <td className="num hide-sm">{formatCompact(row.tokens.cached_input)}</td>
                {showWrite && <td className="num">{formatCompact(row.tokens.cache_write)}<WriteDuration usage={row.tokens} /></td>}
                <td className="num hide-sm">{formatCompact(row.tokens.output)}</td>
                <td className="num">{formatCompact(totalTokens(row.tokens))}</td>
                <td className="num hide-sm">{hit === null ? "—" : formatPct(hit, 1)}</td>
                {showSavings && <td className="num hide-sm text-ok">{formatUsd(row.savings ?? 0)}</td>}
                <td className="num whitespace-nowrap">
                  {row.cost === null && entry ? (
                    <button type="button" className="lg-link" onClick={() => onSetPrice(entry)}>
                      {t.setPrice}
                    </button>
                  ) : (
                    <Usd value={row.cost} unpricedHint />
                  )}
                  {row.cost !== null && row.unpriced > 0 && (
                    <div className="text-[12px] text-warn">{t.rowUnpriced(formatNumber(row.unpriced))}</div>
                  )}
                </td>
                <td className="hide-sm min-w-[120px]">
                  <div className="flex items-center gap-2">
                    <div className="flex-1">
                      <Meter ratio={share} label={t.shareOf(name)} />
                    </div>
                    <span className="lg-num w-10 text-right text-[12px] text-fg-3">{formatPct(share)}</span>
                  </div>
                </td>
              </tr>
            );
          })}
        </tbody>
        <tfoot>
          <tr>
            <td className="font-medium text-fg" colSpan={showProvider && showModel ? 2 : 1}>
              {t.totalRow}
            </td>
            <td className="num font-medium">{formatNumber(calls)}</td>
            <td className="num hide-sm">{formatCompact(sum.input)}</td>
            <td className="num hide-sm">{formatCompact(sum.cached_input)}</td>
            {showWrite && <td className="num">{formatCompact(sum.cache_write)}<WriteDuration usage={sum} /></td>}
            <td className="num hide-sm">{formatCompact(sum.output)}</td>
            <td className="num font-medium">{formatCompact(totalTokens(sum))}</td>
            <td className="num hide-sm">{sumHit === null ? "—" : formatPct(sumHit, 1)}</td>
            {showSavings && <td className="num hide-sm text-ok">{formatUsd(savings)}</td>}
            <td className="num font-semibold text-fg">{formatUsd(cost)}</td>
            <td className="hide-sm" />
          </tr>
        </tfoot>
      </table>
    </div>
  );
}
