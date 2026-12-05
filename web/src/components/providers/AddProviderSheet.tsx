import type * as React from "react";
import { Globe } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Sheet } from "@/components/ui/dialog";
import { useI18n } from "@/lib/i18n";
import type { ProviderDriverKind, ProviderTelemetrySummary } from "@/types/telemetry";
import { API_DRIVERS, CLI_DRIVERS, laneCount } from "./model";

function Tile({
  icon,
  name,
  sub,
  count,
  disabled,
  onPick,
}: {
  icon: React.ReactNode;
  name: string;
  sub: string;
  count: number;
  disabled: boolean;
  onPick: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onPick}
      className="flex min-w-0 items-center gap-3 rounded-xl border border-line bg-surface px-3.5 py-3 text-left transition-colors hover:border-line-strong hover:bg-hover disabled:opacity-50"
    >
      {icon}
      <span className="min-w-0 flex-1">
        <span className="block text-[13.5px] font-medium text-fg">{name}</span>
        <span className="block truncate text-[12px] text-fg-3">{sub}</span>
      </span>
      {count > 0 && <span className="shrink-0 text-[11.5px] text-fg-4">{m.providers.catalog.existing(count)}</span>}
    </button>
  );
}

/**
 * Every kind of provider as a tile, grouped by how a new instance signs in: an account in a local
 * CLI, a key for a vendor's own API, or a key for a URL of the person's choosing.
 */
export function AddProviderSheet({
  open,
  onOpenChange,
  providers,
  busy,
  onPick,
  onCustom,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  providers: readonly Pick<ProviderTelemetrySummary, "driver" | "family" | "endpoint">[];
  busy: boolean;
  onPick: (driver: ProviderDriverKind) => void;
  /** A URL of the person's choosing that speaks the OpenAI, Anthropic or Gemini API. */
  onCustom: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.catalog;
  const group = (title: string, tiles: React.ReactNode) => (
    <section>
      <h3 className="lg-section-title">{title}</h3>
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">{tiles}</div>
    </section>
  );
  const vendor = (driver: ProviderDriverKind) => (
    <Tile
      key={driver}
      icon={<ProviderLogo provider={{ id: driver, driver }} size={28} />}
      name={t.names[driver] ?? driver}
      sub={t.subs[driver] ?? ""}
      count={laneCount(providers, driver)}
      disabled={busy}
      onPick={() => onPick(driver)}
    />
  );
  return (
    <Sheet open={open} onOpenChange={onOpenChange} title={t.title} description={t.description} size="wide">
      <div className="flex flex-col gap-6">
        {group(t.groups.login, CLI_DRIVERS.map(vendor))}
        {group(t.groups.official, API_DRIVERS.map(vendor))}
        {group(
          t.groups.custom,
          <Tile
            icon={
              <span className="grid size-7 shrink-0 place-items-center rounded-lg bg-sunken text-fg-3">
                <Globe className="size-4" aria-hidden="true" />
              </span>
            }
            name={t.customName}
            sub={t.customSub}
            count={laneCount(providers, "custom")}
            disabled={busy}
            onPick={onCustom}
          />,
        )}
      </div>
    </Sheet>
  );
}
