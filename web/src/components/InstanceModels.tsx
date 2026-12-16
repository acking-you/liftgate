import * as React from "react";
import { useMemo, useState } from "react";
import { CircleAlert, LoaderCircle, Play, Sparkles } from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { ProbeRunView } from "@/components/ProbeRunView";
import { Button, EmptyState, Loading, Note, Pill, SearchInput } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource, useRevisionResource } from "@/hooks/useResource";
import { formatCompact, formatPrice } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { SIMPLE_PROMPT, dismissProbe, latestByModel, startProbe, useProbeRuns } from "@/lib/probes";
import type { ModelPrice, ModelPricingEntry, ProviderTelemetrySummary } from "@/types/telemetry";

/** Price entry and effective price for every model id the pricing endpoint lists. */
function priceIndex(entries: ModelPricingEntry[]): Map<string, ModelPrice | null> {
  const out = new Map<string, ModelPrice | null>();
  for (const entry of entries) {
    const price = entry.custom_price ?? entry.default_price;
    for (const id of entry.model_ids) out.set(id, price);
  }
  return out;
}

/**
 * The models the gateway serves for one instance (`/p/<id>/v1/models`), each with **Test**: the
 * simplest prompt through the instance's own route, its answer streaming in under the row. The
 * instance's models sheet and the Models page both show it, edge to edge.
 */
export function InstanceModels({
  provider,
  onOpenTask,
}: {
  provider: ProviderTelemetrySummary;
  /** Opens a test's gateway task in the Overview, where it keeps updating. */
  onOpenTask: (taskId: string) => void;
}): React.JSX.Element {
  const { client, snapshot, baseUrl } = useGateway();
  const { m } = useI18n();
  const t = m.infra.models;
  const runs = useProbeRuns();
  const latest = useMemo(() => latestByModel(runs, provider.id), [runs, provider.id]);
  const models = useResource(
    provider.enabled ? () => client.providerModels(provider.id) : null,
    `${baseUrl}|${client.demo}|provider-models|${provider.id}|${provider.launch_revision ?? ""}`,
  );
  const pricingSupported = snapshot?.usage !== undefined;
  const pricing = useRevisionResource(
    pricingSupported ? () => client.pricing() : null,
    `${baseUrl}|${client.demo}|pricing`,
    snapshot?.usage?.revision ?? -1,
  );
  const prices = useMemo(() => priceIndex(pricing.data?.entries ?? []), [pricing.data]);
  const [query, setQuery] = useState("");
  const list = useMemo(() => models.data ?? [], [models.data]);
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return q === "" ? list : list.filter((card) => card.id.toLowerCase().includes(q) || card.name.toLowerCase().includes(q));
  }, [list, query]);
  const test = (model: string): void => {
    startProbe(client, { providerId: provider.id, model, protocol: "openai_responses", prompt: SIMPLE_PROMPT });
  };
  const columns = pricingSupported ? 4 : 3;

  let body: React.ReactNode;
  if (!provider.enabled) {
    body = (
      <div className="px-4 pb-4">
        <Note tone="warn" icon={<CircleAlert />}>
          {t.disabledHint}
        </Note>
      </div>
    );
  } else if (models.status === "error") {
    body = (
      <div className="flex flex-col items-start gap-2 px-4 pb-4">
        <Note tone="err" icon={<CircleAlert />}>
          {t.loadFailed} · {models.error}
        </Note>
        <Button size="sm" onClick={models.reload}>
          {t.retry}
        </Button>
      </div>
    );
  } else if (models.status !== "ready") {
    body = (
      <div className="px-4 pb-4">
        <Loading label={t.loading} />
      </div>
    );
  } else if (shown.length === 0) {
    body = (
      <EmptyState
        icon={<Sparkles />}
        title={list.length === 0 ? t.none : t.noMatch}
        hint={list.length === 0 ? t.noneHint : t.noMatchHint}
      />
    );
  } else {
    body = (
      <div className="lg-table-wrap">
        <table className="lg-table">
          <thead>
            <tr>
              <th>{t.id}</th>
              <th className="num hide-sm">{t.context}</th>
              {pricingSupported && <th className="num hide-sm">{t.price}</th>}
              <th />
            </tr>
          </thead>
          <tbody>
            {shown.map((card) => {
              const run = latest.get(card.id);
              const price = prices.get(card.id);
              const testing = run?.status === "running";
              return (
                <React.Fragment key={card.id}>
                  <tr>
                    <td>
                      <span className="inline-flex flex-wrap items-center gap-1.5">
                        <span className="lg-num text-[12.5px] font-medium text-fg">{card.id}</span>
                        <CopyButton value={card.id} title={t.copyId} />
                        {card.id === provider.default_model && <Pill tone="accent">{t.default}</Pill>}
                      </span>
                      {card.name && <div className="text-[12px] text-fg-3">{card.name}</div>}
                    </td>
                    <td className="num hide-sm">{card.contextWindow ? formatCompact(card.contextWindow) : "—"}</td>
                    {pricingSupported && (
                      <td className="num hide-sm whitespace-nowrap">
                        {price ? (
                          <span
                            className="text-fg-2"
                            title={t.priceHint(formatPrice(price.input), formatPrice(price.cached_input), formatPrice(price.output))}
                          >
                            {formatPrice(price.input)}
                            <span className="text-fg-4"> / </span>
                            {formatPrice(price.output)}
                          </span>
                        ) : pricing.data ? (
                          <span className="text-[11.5px] text-warn">{t.unpriced}</span>
                        ) : (
                          <span className="text-fg-4">—</span>
                        )}
                      </td>
                    )}
                    <td className="text-right">
                      {/* A running test is stopped from its panel below. */}
                      <Button size="sm" disabled={testing} title={t.testHint(SIMPLE_PROMPT)} onClick={() => test(card.id)}>
                        {testing ? <LoaderCircle className="lg-spin" /> : <Play />}
                        {testing ? t.testing : t.test}
                      </Button>
                    </td>
                  </tr>
                  {run && (
                    <tr data-detail="true">
                      <td colSpan={columns}>
                        <ProbeRunView
                          run={run}
                          onOpenTask={onOpenTask}
                          onRetry={() => startProbe(client, { ...run.spec, prompt: SIMPLE_PROMPT })}
                          onDismiss={() => dismissProbe(run.id)}
                        />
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

  return (
    <div className="flex min-w-0 flex-col">
      <p className="lg-hint m-0 px-4 pt-3 pb-2.5">{t.sub(SIMPLE_PROMPT)}</p>
      <div className="lg-toolbar">
        <SearchInput value={query} onChange={setQuery} placeholder={t.search} className="w-full sm:w-64" />
        {models.status === "ready" && <span className="ml-auto text-[12px] text-fg-3">{t.count(list.length)}</span>}
      </div>
      {body}
    </div>
  );
}
