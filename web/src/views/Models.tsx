import type * as React from "react";
import { useMemo } from "react";
import { ArrowRight, Settings2, Sparkles } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { InstanceModels } from "@/components/InstanceModels";
import { instancesByGroup } from "@/components/providers/model";
import { InstanceSelect, READINESS_TONE, titleOf } from "@/components/providers/parts";
import { Button, Card, Dot, EmptyState, Pill } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useI18n } from "@/lib/i18n";
import { useRunningByInstance } from "@/lib/probes";
import { driverLabel, providerReadiness, sortProviders } from "@/lib/provider";
import type { ProviderTelemetrySummary } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

/** The second-level menu: every instance, grouped like the Providers tabs. */
function InstanceMenu({
  providers,
  selectedId,
  running,
  onSelect,
}: {
  providers: readonly ProviderTelemetrySummary[];
  selectedId: string;
  /** Probes running per instance. */
  running: ReadonlyMap<string, number>;
  onSelect: (id: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const groups = useMemo(() => instancesByGroup(providers), [providers]);
  return (
    <nav aria-label={m.infra.models.menuLabel} className="lg-card min-w-0 p-2">
      {/* Phones pick from one list; wider screens keep the menu open beside the models. */}
      <InstanceSelect
        className="lg-input w-full lg:hidden"
        ariaLabel={m.infra.models.menuLabel}
        providers={providers}
        value={selectedId}
        onChange={onSelect}
      />
      <div className="hidden flex-col gap-3 lg:flex">
        {groups.map(({ group, instances }) => (
          <div key={group} className="flex flex-col gap-0.5">
            <span className="px-2 pt-1 pb-0.5 text-[11.5px] font-medium text-fg-4">{m.providers.flow.groups[group]}</span>
            {instances.map((p) => {
              const readiness = providerReadiness(p);
              const busy = (running.get(p.id) ?? 0) > 0;
              return (
                <button
                  key={p.id}
                  type="button"
                  aria-current={p.id === selectedId ? "page" : undefined}
                  title={titleOf(p)}
                  onClick={() => onSelect(p.id)}
                  className="flex w-full min-w-0 items-center gap-2.5 rounded-lg px-2 py-1.5 text-left text-[13px] text-fg-2 transition-colors hover:bg-hover hover:text-fg aria-[current=page]:bg-accent-soft aria-[current=page]:font-medium aria-[current=page]:text-accent"
                >
                  <ProviderLogo provider={p} size={18} className={p.enabled ? undefined : "opacity-50 grayscale"} />
                  <span className="min-w-0 flex-1 truncate">{p.id}</span>
                  {busy ? (
                    <Dot tone="accent" live />
                  ) : (
                    readiness !== "ready" && <Dot tone={readiness === "disabled" ? "neutral" : "warn"} />
                  )}
                </button>
              );
            })}
          </div>
        ))}
      </div>
    </nav>
  );
}

/**
 * Every instance's models as the gateway serves them, picked from a second-level menu grouped
 * like the Providers tabs; the instance's own page opens the same list from its panel.
 */
export function ModelsView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.infra.models;
  const providers = useMemo(() => sortProviders(snapshot?.providers ?? []), [snapshot?.providers]);
  const running = useRunningByInstance();
  const selected = providers.find((p) => p.id === arg) ?? providers.find((p) => p.active) ?? providers[0];

  if (!snapshot || !selected) {
    return (
      <Card>
        <EmptyState icon={<Sparkles />} title={t.none} hint={t.noneHint} />
      </Card>
    );
  }

  const readiness = providerReadiness(selected);
  return (
    <div className="grid items-start gap-4 lg:grid-cols-[220px_minmax(0,1fr)]">
      <InstanceMenu
        providers={providers}
        selectedId={selected.id}
        running={running}
        onSelect={(id) => navigate("models", id)}
      />
      <section className="lg-card min-w-0" aria-labelledby="lg-models-title">
        <header className="flex flex-wrap items-center gap-x-4 gap-y-3 border-b border-line px-5 py-4">
          <ProviderLogo provider={selected} size={30} className={selected.enabled ? undefined : "opacity-50 grayscale"} />
          <div className="min-w-0 flex-1 basis-60">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <h2 id="lg-models-title" className="m-0 truncate text-[15px] font-semibold text-fg">
                {titleOf(selected)}
              </h2>
              <Pill tone={READINESS_TONE[readiness]}>{m.providers.status[readiness]}</Pill>
            </div>
            <div className="mt-0.5 truncate text-[12px] text-fg-3">
              <code className="lg-num">{selected.id}</code> · {driverLabel(selected.driver)}
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {snapshot.usage !== undefined && (
              <button type="button" className="lg-link" onClick={() => navigate("usage")}>
                {t.editPrices}
                <ArrowRight />
              </button>
            )}
            <Button size="sm" variant="ghost" onClick={() => navigate("providers", selected.id)}>
              <Settings2 />
              {t.openInstance}
            </Button>
          </div>
        </header>
        <InstanceModels
          key={selected.id}
          provider={selected}
          onOpenTask={(taskId) => navigate("overview", taskId)}
        />
      </section>
    </div>
  );
}
