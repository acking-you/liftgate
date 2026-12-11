import type * as React from "react";
import { useEffect, useState } from "react";
import { BookmarkPlus, GitBranch } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Modal } from "@/components/ui/dialog";
import { Segmented } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { fragmentSummary, type RoutingApi } from "@/lib/routing";
import { cn } from "@/lib/utils";
import type { GraphSummary, InstanceView, SavedFragment } from "@/types/routing";
import type { ProviderDriverKind } from "@/types/telemetry";

type PickTab = "instances" | "graphs" | "fragments";

/**
 * What to add to a stage: instances (unavailable ones too: they take part once signed in),
 * another graph in place, or a saved fragment. In replace mode, one instance; for a starting
 * point (`instancesOnly`), instances alone, and with `single` one of them.
 */
export function AddPicker({
  open,
  onOpenChange,
  api,
  instances,
  graphs,
  current,
  present,
  replace,
  single = false,
  instancesOnly = false,
  onPick,
  onGraph,
  onFragment,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  instances: readonly InstanceView[];
  graphs: readonly GraphSummary[];
  current: string;
  present: ReadonlySet<string>;
  replace: boolean;
  /** Pick one instance at most. */
  single?: boolean;
  /** Offer instances only, without the graphs and fragments tabs. */
  instancesOnly?: boolean;
  onPick: (ids: string[]) => void;
  onGraph: (id: string) => void;
  onFragment: (name: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.picker;
  const [tab, setTab] = useState<PickTab>("instances");
  const [picked, setPicked] = useState<string[]>([]);
  // Read when the tab shows and dropped on close, so a fragment saved meanwhile is listed next time.
  const [fragments, setFragments] = useState<SavedFragment[] | null>(null);
  const shown: PickTab = replace || instancesOnly ? "instances" : tab;
  useEffect(() => {
    if (!open || shown !== "fragments" || fragments !== null) return;
    let cancelled = false;
    api.fragments().then(
      (all) => !cancelled && setFragments(all),
      () => !cancelled && setFragments([]),
    );
    return () => {
      cancelled = true;
    };
  }, [open, shown, fragments, api]);
  const close = (): void => {
    setPicked([]);
    setTab("instances");
    setFragments(null);
    onOpenChange(false);
  };
  const others = graphs.filter((g) => g.id !== current);
  return (
    <Modal
      open={open}
      onOpenChange={(next) => (next ? onOpenChange(true) : close())}
      title={replace ? t.replaceTitle : shown === "graphs" ? t.titleGraph : shown === "fragments" ? t.titleFragment : t.title}
      description={shown === "instances" ? t.hint : shown === "graphs" ? t.graphsHint : t.fragmentsHint}
      className="max-w-2xl"
    >
      {!replace && !instancesOnly && (
        <div className="mt-3">
          <Segmented
            value={tab}
            onChange={(v) => setTab(v)}
            ariaLabel={t.title}
            options={(["instances", "graphs", "fragments"] as const).map((v) => ({ value: v, label: t.tabs[v] }))}
          />
        </div>
      )}
      {shown === "instances" && (
        <>
          <ul className="mt-4 grid max-h-[50vh] list-none grid-cols-1 gap-2 overflow-auto p-0 sm:grid-cols-2">
            {instances.map((i) => {
              const already = present.has(i.id);
              const on = picked.includes(i.id);
              return (
                <li key={i.id}>
                  <label
                    className={cn(
                      "flex cursor-pointer items-center gap-2 rounded-xl border border-line bg-surface px-3 py-2",
                      on && "border-accent ring-1 ring-accent",
                      already && "cursor-not-allowed opacity-60",
                    )}
                  >
                    <input
                      type={replace || single ? "radio" : "checkbox"}
                      name="pick"
                      disabled={already}
                      checked={on}
                      onChange={() =>
                        setPicked((p) => (replace || single ? [i.id] : p.includes(i.id) ? p.filter((x) => x !== i.id) : [...p, i.id]))
                      }
                    />
                    <ProviderLogo provider={{ id: i.id, driver: i.driver as ProviderDriverKind }} size={18} />
                    <span className="min-w-0 flex-1">
                      <span className="lg-num block truncate text-[13px] text-fg">{i.id}</span>
                      <span className="block truncate text-[11.5px] text-fg-3">
                        {already ? t.inGraph : i.ready ? i.display_name : t.notReady}
                      </span>
                    </span>
                  </label>
                </li>
              );
            })}
          </ul>
          <div className="mt-4 flex justify-end">
            <button
              type="button"
              className="lg-btn"
              data-variant="primary"
              disabled={picked.length === 0}
              onClick={() => {
                onPick(picked);
                close();
              }}
            >
              {t.add(picked.length)}
            </button>
          </div>
        </>
      )}
      {shown === "graphs" && (
        <ul className="mt-4 flex max-h-[50vh] list-none flex-col gap-2 overflow-auto p-0">
          {others.length === 0 && <li className="text-[12.5px] text-fg-3">{t.noGraphs}</li>}
          {others.map((g) => (
            <li key={g.id} className="flex items-center gap-3 rounded-xl border border-line bg-surface px-3 py-2">
              <GitBranch className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[13px] text-fg">{g.name || g.id}</span>
                <span className="lg-num block truncate text-[11.5px] text-fg-3">
                  {"route:" + g.id + " · " + m.routing.graph.routeSummary(g.instances.length, g.stages)}
                </span>
              </span>
              <button
                type="button"
                className="lg-btn"
                data-size="sm"
                onClick={() => {
                  onGraph(g.id);
                  close();
                }}
              >
                {t.useGraph}
              </button>
            </li>
          ))}
        </ul>
      )}
      {shown === "fragments" && (
        <ul className="mt-4 flex max-h-[50vh] list-none flex-col gap-2 overflow-auto p-0">
          {fragments !== null && fragments.length === 0 && <li className="text-[12.5px] text-fg-3">{t.noFragments}</li>}
          {(fragments ?? []).map((f) => (
            <li key={f.name} className="flex items-center gap-3 rounded-xl border border-line bg-surface px-3 py-2">
              <BookmarkPlus className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="lg-num block truncate text-[13px] text-fg">{f.name}</span>
                <span className="block truncate text-[11.5px] text-fg-3">
                  {fragmentSummary(f)}
                </span>
              </span>
              <button
                type="button"
                className="lg-btn"
                data-size="sm"
                data-variant="ghost"
                onClick={() =>
                  void api.deleteFragment(f.name).then(() => setFragments((all) => (all ?? []).filter((x) => x.name !== f.name)))
                }
              >
                {t.deleteFragment}
              </button>
              <button
                type="button"
                className="lg-btn"
                data-size="sm"
                onClick={() => {
                  onFragment(f.name);
                  close();
                }}
              >
                {t.paste}
              </button>
            </li>
          ))}
        </ul>
      )}
    </Modal>
  );
}
