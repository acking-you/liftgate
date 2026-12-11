import type * as React from "react";
import { Segmented } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import type { ViewId } from "@/hooks/useHashRoute";
import { useI18n } from "@/lib/i18n";

type ProviderTab = "providers" | "models" | "proxies";

const TABS: readonly ProviderTab[] = ["providers", "models", "proxies"];

/** Instances, their models and the proxies they use are one page in three tabs. */
export function isProviderView(view: ViewId): view is ProviderTab {
  return (TABS as readonly string[]).includes(view);
}

/**
 * The tabs above the Providers, Models and Proxies views. Each keeps its own URL, so old links
 * still land; an instance picked in one is carried to the other where both name one.
 */
export function ProviderTabs({
  view,
  arg,
  navigate,
}: {
  view: ProviderTab;
  arg: string | null;
  navigate: (view: ViewId, arg?: string | null) => void;
}): React.JSX.Element {
  const { snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.shell.providerTabs;
  const instances = snapshot?.providers?.length;
  // The Providers and Models views both take an instance id; the Proxies view takes none.
  const instance = view === "proxies" ? null : arg;
  return (
    <div className="flex flex-wrap items-center gap-3">
      <Segmented<ProviderTab>
        ariaLabel={t.aria}
        value={view}
        onChange={(next) => next !== view && navigate(next, next === "proxies" ? null : instance)}
        options={[
          { value: "providers", label: t.instances, count: instances },
          { value: "models", label: t.models },
          { value: "proxies", label: t.proxies },
        ]}
      />
    </div>
  );
}
