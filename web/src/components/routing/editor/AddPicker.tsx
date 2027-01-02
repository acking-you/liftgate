import type * as React from "react";
import { useEffect, useState } from "react";
import { BookmarkPlus, GitBranch } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Modal } from "@/components/ui/dialog";
import { Note, Segmented } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { accountsOf, fragmentSummary, type NewMember, type RoutingApi } from "@/lib/routing";
import { cn } from "@/lib/utils";
import type { GraphSummary, InstanceView, SavedFragment } from "@/types/routing";
import type { ProviderDriverKind } from "@/types/telemetry";
import { useInstanceModels } from "../catalog";
import { ModelChoice } from "./ModelChoice";

type PickTab = "instances" | "graphs" | "fragments";

/**
 * What to add to a stage: instances (unavailable ones too: they take part once signed in),
 * another graph in place, or a saved fragment. An instance can be added again, with another model.
 * In replace mode, one instance; for a starting point (`instancesOnly`), instances alone, and with
 * `single` one of them. With `accounts`, local CLIs of at least two accounts, in the order they
 * are ticked, and how many of them may be online.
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
  accounts = false,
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
  /** Pick accounts that take turns. */
  accounts?: boolean;
  onPick: (members: NewMember[], maxOnline?: number) => void;
  onGraph: (id: string) => void;
  onFragment: (name: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.picker;
  const [tab, setTab] = useState<PickTab>("instances");
  const [picked, setPicked] = useState<Array<{ instance: string; model: string | null }>>([]);
  const [online, setOnline] = useState("3");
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
    setOnline("3");
    setTab("instances");
    setFragments(null);
    onOpenChange(false);
  };
  const others = graphs.filter((g) => g.id !== current);
  const models = useInstanceModels(api, open && !replace);
  const one = replace || single;
  // Accounts that can serve now come first.
  const offered = accounts ? instances.filter((i) => i.local_cli).sort((a, b) => Number(b.ready) - Number(a.ready)) : instances;
  const toggle = (id: string): void =>
    setPicked((p) => {
      if (one) return [{ instance: id, model: null }];
      if (p.some((x) => x.instance === id)) return p.filter((x) => x.instance !== id);
      // The same instance with the same model again would only be skipped.
      return [...p, { instance: id, model: present.has(id) ? "" : null }];
    });
  const setModel = (id: string, model: string | null): void => setPicked((p) => p.map((x) => (x.instance === id ? { ...x, model } : x)));
  const enough = !accounts || accountsOf(picked.map((x) => x.instance), instances).length >= 2;
  const complete = picked.length > 0 && enough && picked.every((x) => x.model === null || x.model.trim() !== "");
  return (
    <Modal
      open={open}
      onOpenChange={(next) => (next ? onOpenChange(true) : close())}
      title={accounts ? t.accountsTitle : replace ? t.replaceTitle : shown === "graphs" ? t.titleGraph : shown === "fragments" ? t.titleFragment : t.title}
      description={accounts ? t.accountsHint : shown === "instances" ? t.hint : shown === "graphs" ? t.graphsHint : t.fragmentsHint}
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
          <ul className="mt-4 grid max-h-[50vh] list-none grid-cols-1 items-start gap-2 overflow-auto p-0 sm:grid-cols-2">
            {offered.map((i) => {
              const choice = picked.find((x) => x.instance === i.id);
              const order = picked.findIndex((x) => x.instance === i.id) + 1;
              const twin = accounts ? picked.find((x) => i.same_account?.includes(x.instance)) : undefined;
              return (
                <li key={i.id} className={cn("rounded-xl border border-line bg-surface", choice && "border-accent ring-1 ring-accent")}>
                  <label className="flex cursor-pointer items-center gap-2 px-3 py-2">
                    <input type={one ? "radio" : "checkbox"} name="pick" checked={choice !== undefined} onChange={() => toggle(i.id)} />
                    <ProviderLogo provider={{ id: i.id, driver: i.driver as ProviderDriverKind }} size={18} />
                    <span className="min-w-0 flex-1">
                      <span className="lg-num block truncate text-[13px] text-fg">{i.id}</span>
                      <span className="block text-[11.5px] text-fg-3">
                        {twin ? t.sameAccount(twin.instance) : present.has(i.id) ? t.inGraph : i.ready ? i.display_name : t.notReady}
                      </span>
                    </span>
                    {accounts && order > 0 && (
                      <span className="lg-num flex size-5 shrink-0 items-center justify-center rounded-full bg-accent-soft text-[11px] font-semibold text-accent">
                        {order}
                      </span>
                    )}
                  </label>
                  {choice && !replace && (
                    <div className="border-t border-line px-3 py-2">
                      <ModelChoice value={choice.model} models={models[i.id] ?? []} onChange={(model) => setModel(i.id, model)} />
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
          {accounts && (
            <div className="mt-4 flex flex-col gap-3">
              <label className="flex flex-wrap items-center justify-between gap-2">
                <span className="lg-label m-0">{m.routing.node.maxOnline}</span>
                <input
                  className="lg-input lg-num w-20"
                  type="number"
                  min={1}
                  max={255}
                  value={online}
                  placeholder={m.routing.node.noLimit}
                  onChange={(e) => setOnline(e.target.value)}
                />
              </label>
              {!enough && (
                <p className="lg-hint m-0">
                  {t.accountsNeeded}{" "}
                  <a className="lg-link" href="#/providers">
                    {m.routing.node.addAccount}
                  </a>
                </p>
              )}
              <Note>{t.accountsRisk}</Note>
            </div>
          )}
          <div className="mt-4 flex justify-end">
            <button
              type="button"
              className="lg-btn"
              data-variant="primary"
              disabled={!complete}
              onClick={() => {
                const limit = Math.min(255, Math.floor(Number(online)));
                onPick(
                  picked.map(({ instance, model }) => (model === null ? { instance } : { instance, model })),
                  accounts && limit >= 1 ? limit : undefined,
                );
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
