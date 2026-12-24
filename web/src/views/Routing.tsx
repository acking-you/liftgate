import type * as React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, Bell, ChevronRight, GitBranch, MoreHorizontal, Plus, Trash2, X } from "lucide-react";
import { HarnessLogo } from "@/components/Brand";
import { CodeBlock } from "@/components/CodeBlock";
import { clientOf, isLive, type RouteSource, type Routed, traffic } from "@/components/providers/model";
import { ChangesSheet, ConfirmDialog, DraftBar, GraphDiffLines } from "@/components/routing/Changes";
import { useDraft } from "@/components/routing/draft";
import { GraphEditor } from "@/components/routing/GraphEditor";
import { authorLabel, classLabel } from "@/components/routing/labels";
import { ModelGroups } from "@/components/routing/ModelGroups";
import { parseArg, type RoutingTab, routingHash, TABS } from "@/components/routing/nav";
import { RouteMap } from "@/components/routing/RouteMap";
import { SessionsTab } from "@/components/routing/Sessions";
import { TracesTab } from "@/components/routing/Traces";
import { Modal, Sheet } from "@/components/ui/dialog";
import { Card, Dot, EmptyState, Note, Select, Tabs, Unsupported } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useHashRoute } from "@/hooks/useHashRoute";
import { useResource, useRevisionResource } from "@/hooks/useResource";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { sortProviders } from "@/lib/provider";
import { fragmentSummary, remaining, type RoutingApi } from "@/lib/routing";
import type {
  GraphCatalog,
  GraphDiff,
  HarnessInfo,
  InstanceView,
  ModelListing,
  Overview,
  RoutingEvent,
  RoutingSettings,
  SavedFragment,
} from "@/types/routing";

const go = (tab: RoutingTab, sub?: string | null): void => {
  window.location.hash = routingHash(tab, sub);
};

function useReason(): (task: Routed) => string {
  const { m } = useI18n();
  const r = m.providers.route.reason;
  return (task) => {
    const route: RouteSource | undefined = task.route;
    // An explicit target names an instance (`instance:<id>`, its one-instance graph) or a graph.
    const graph = task.route_graph && !task.route_graph.startsWith("instance:") ? task.route_graph : null;
    switch (route) {
      case "path":
        return graph ? r.pathGraph(graph) : r.path(task.provider_id);
      case "header":
        return graph ? r.headerGraph(graph) : r.header;
      case "session_pin":
        return r.session_pin(task.provider_id);
      case "overlay":
        return r.overlay;
      case "session":
        return r.session;
      case "harness":
        return r.harness;
      case "default":
        return r.default;
      default:
        return "";
    }
  };
}

function Stat({ value, label }: { value: number; label: string }): React.JSX.Element {
  return (
    <div className="flex min-w-12 flex-col-reverse gap-1">
      <dt className="text-[11.5px] text-fg-3">{label}</dt>
      <dd className="lg-num m-0 text-[22px] leading-none font-semibold text-fg">{value}</dd>
    </div>
  );
}

/** Where requests went, live: clients → gateway → instances. */
function LiveRouting(): React.JSX.Element | null {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const r = m.providers.route;
  const reason = useReason();
  const providers = useMemo(() => sortProviders(snapshot?.providers ?? []), [snapshot?.providers]);
  const routed = useMemo(() => traffic(snapshot?.active_tasks ?? [], snapshot?.recent_tasks ?? []), [snapshot?.active_tasks, snapshot?.recent_tasks]);
  const host = (() => {
    try {
      return new URL(client.origin).host;
    } catch {
      return client.origin;
    }
  })();
  const mode = m.providers.optModes[snapshot?.optimization_mode ?? "optimized"];
  const latest = routed[0];
  const now = snapshot?.generated_at_unix_ms ?? 0;
  const failed = routed.filter((task) => task.phase === "failed").length;
  return (
    <section className="lg-card">
      <div className="lg-card-body flex flex-col gap-5">
        <p className="m-0 inline-flex items-center gap-2 text-[12.5px] text-fg-3">
          <Dot tone="ok" live />
          {r.live}
        </p>
        <RouteMap providers={providers} tasks={routed} host={host} mode={mode} />
        <div className="flex flex-wrap items-end justify-between gap-x-8 gap-y-3 border-t border-line pt-4">
          <p className="m-0 max-w-[62ch] text-[13.5px] text-fg">
            {latest ? r.latest(harnessMeta(clientOf(latest)).label, latest.provider_id, reason(latest)) : r.noTraffic}
          </p>
          <dl className="m-0 flex gap-6">
            <Stat value={routed.length} label={r.stats.requests} />
            <Stat value={routed.filter(isLive).length} label={r.stats.live} />
            <Stat value={failed} label={r.stats.failed} />
          </dl>
        </div>
        {routed.length > 0 && (
          <div className="border-t border-line pt-4">
            <h3 className="lg-section-title">{r.recent}</h3>
            <ol className="m-0 flex list-none flex-col gap-2 p-0">
              {routed.slice(0, 6).map((task) => {
                const why = reason(task);
                const traceId = task.route_trace;
                return (
                  <li key={task.task_id} className="flex min-w-0 items-center gap-2 text-[12.5px] text-fg-2">
                    <Dot tone={isLive(task) ? "accent" : task.phase === "failed" ? "err" : "ok"} live={isLive(task)} />
                    <HarnessLogo id={clientOf(task)} size={15} />
                    <span className="shrink-0 font-medium text-fg">{harnessMeta(clientOf(task)).label}</span>
                    <ArrowRight className="size-3 shrink-0 text-fg-4" aria-hidden="true" />
                    <span className="lg-num shrink-0">{task.provider_id}</span>
                    {why && <span className="min-w-0 truncate text-fg-3">· {why}</span>}
                    {traceId && (
                      <button type="button" className="lg-link shrink-0 text-[11.5px]" onClick={() => go("traces", traceId)}>
                        {m.routing.tabs.traces}
                      </button>
                    )}
                    <span className="lg-num ml-auto shrink-0 text-[11.5px] text-fg-4">
                      {now > 0 ? r.ago(Math.max(0, now - task.started_at_unix_ms)) : ""}
                    </span>
                  </li>
                );
              })}
            </ol>
          </div>
        )}
      </div>
    </section>
  );
}

function GraphsCard({ overview, onNew }: { overview: Overview; onNew: () => void }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.overview;
  return (
    <Card
      title={t.graphs}
      sub={t.graphsHint}
      actions={
        <button type="button" className="lg-btn" data-size="sm" onClick={onNew}>
          <Plus aria-hidden="true" /> {t.newGraph}
        </button>
      }
      flush
    >
      <ul className="m-0 list-none p-0">
        {overview.graphs.map((g) => (
          <li key={g.id} className="border-t border-line first:border-t-0">
            <button type="button" className="flex w-full items-center gap-3 px-5 py-3 text-left hover:bg-surface-2" onClick={() => go("graphs", g.id)}>
              <GitBranch className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="flex items-center gap-2 text-[13px] font-medium text-fg">
                  {g.name || g.id}
                  <span className="lg-num font-normal text-fg-4">route:{g.id}</span>
                  {g.default && <span className="lg-chip">{t.defaultBadge}</span>}
                </span>
                <span className="block text-[12px] text-fg-3">
                  {g.automatic ? t.automatic : t.instances(g.instances.length)} · {t.stages(g.stages)} · {t.sessions(g.sessions)}
                  {g.harnesses.length > 0 && " · " + t.usedBy(g.harnesses.map((h) => harnessMeta(h).label).join(", "))}
                  {(g.uses ?? []).length > 0 && " · " + t.uses((g.uses ?? []).join(", "))}
                  {(g.used_by ?? []).length > 0 && " · " + t.usedByGraphs((g.used_by ?? []).join(", "))}
                </span>
              </span>
              <ArrowRight className="size-3.5 shrink-0 text-fg-4" aria-hidden="true" />
            </button>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function CooldownsCard({ api, overview, now, onChange }: { api: RoutingApi; overview: Overview; now: number; onChange: () => void }): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.routing.overview;
  const live = overview.cooldowns.filter((c) => c.until_ms > now);
  if (live.length === 0) return null;
  return (
    <Card title={t.cooldowns} flush>
      <ul className="m-0 list-none p-0">
        {live.map((c) => (
          <li key={`${c.instance}:${c.model ?? ""}:${c.quota_group?.label ?? ""}`} className="flex items-center gap-3 border-t border-line px-5 py-2.5 first:border-t-0 text-[12.5px]">
            <Dot tone="warn" />
            <span className="lg-num font-medium text-fg">{c.instance}{c.model ? `:${c.model}` : c.quota_group ? ` · ${c.quota_group.label}` : ""}</span>
            <span className="text-fg-3">{classLabel(m, c.error)}</span>
            <span className="lg-num ml-auto text-fg-3">{remaining(c.until_ms, now)}</span>
            <button
              type="button"
              className="lg-btn"
              data-size="sm"
              data-variant="ghost"
              onClick={() => void api.clearCooldowns(c.instance, c.model ?? c.quota_group?.label).then(onChange)}
            >
              {t.clear}
            </button>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function NewGraphModal({
  open,
  onOpenChange,
  overview,
  onCreate,
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  overview: Overview;
  onCreate: (id: string, name: string, from: string | null) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [from, setFrom] = useState(overview.default);
  const valid = /^[a-z0-9][a-z0-9_-]{0,63}$/.test(id) && !overview.graphs.some((g) => g.id === id);
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.newTitle}>
      <div className="mt-4 flex flex-col gap-3">
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.newId}</span>
          <input className="lg-input lg-num w-full" value={id} onChange={(e) => setId(e.target.value.toLowerCase())} />
        </label>
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.newName}</span>
          <input className="lg-input w-full" value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.newFrom}</span>
          <Select
            value={from}
            onChange={setFrom}
            ariaLabel={t.newFrom}
            options={[
              { value: "", label: t.fromEmpty },
              ...overview.graphs.map((g) => ({ value: g.id, label: g.id === overview.default ? `${t.fromDefault} (${g.id})` : `${g.name || g.id} (${g.id})` })),
            ]}
          />
        </label>
        <div className="flex justify-end">
          <button
            type="button"
            className="lg-btn"
            data-variant="primary"
            disabled={!valid}
            onClick={() => {
              onCreate(id, name.trim(), from || null);
              setId("");
              setName("");
              onOpenChange(false);
            }}
          >
            {t.create}
          </button>
        </div>
      </div>
    </Modal>
  );
}

/** A button that opens a short list of actions. */
function MoreMenu({ label, items }: { label: string; items: { label: string; danger?: boolean; onSelect: () => void }[] }): React.JSX.Element {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent): void => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent): void => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", key);
    };
  }, [open]);
  return (
    <div className="relative" ref={ref}>
      <button
        type="button"
        className="lg-btn"
        data-size="sm"
        data-variant="ghost"
        data-icon="true"
        title={label}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <MoreHorizontal aria-hidden="true" />
      </button>
      {open && (
        <div role="menu" className="absolute top-full right-0 z-20 mt-1 flex min-w-40 flex-col rounded-xl border border-line bg-raised p-1 shadow-lg">
          {items.map((item) => (
            <button
              key={item.label}
              type="button"
              role="menuitem"
              className={`rounded-lg px-3 py-1.5 text-left text-[12.5px] hover:bg-hover ${item.danger ? "text-err" : "text-fg"}`}
              onClick={() => {
                setOpen(false);
                item.onSelect();
              }}
            >
              {item.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function GraphsTab({
  api,
  overview,
  instances,
  draft,
  selected,
  now,
  onNew,
}: {
  api: RoutingApi;
  overview: Overview;
  instances: readonly InstanceView[];
  draft: ReturnType<typeof useDraft>;
  selected: string | null;
  now: number;
  onNew: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const w = m.routing.workspace;
  const id = selected ?? overview.default;
  const draftGraphs = draft.view?.config?.graphs;
  const ids = useMemo(() => {
    const all = new Set(overview.graphs.map((g) => g.id));
    for (const k of Object.keys(draftGraphs ?? {})) all.add(k);
    return [...all];
  }, [overview.graphs, draftGraphs]);
  const liveGraph = useRevisionResource(() => api.graph(id), `graph:${id}`, overview.revision);
  const inDraft = draftGraphs?.[id];
  const graph = inDraft ?? liveGraph.data;
  const summary = overview.graphs.find((g) => g.id === id);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const isDefault = overview.default === id;
  const nameOf = (g: string): string => overview.graphs.find((x) => x.id === g)?.name || draftGraphs?.[g]?.name || g;

  const list = (
    <nav className="lg-card self-start p-2" aria-label={m.routing.overview.graphs}>
      <div className="flex items-center justify-between gap-2 px-2 pt-1 pb-2">
        <h2 className="lg-label m-0">{m.routing.overview.graphs}</h2>
        <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={onNew}>
          <Plus aria-hidden="true" /> {w.newGraph}
        </button>
      </div>
      <ul className="m-0 flex list-none flex-col gap-0.5 p-0">
        {ids.map((g) => {
          const info = overview.graphs.find((x) => x.id === g);
          const active = g === id;
          return (
            <li key={g}>
              <button
                type="button"
                aria-current={active ? "page" : undefined}
                className={`flex w-full flex-col gap-1 rounded-xl px-3 py-2 text-left ${active ? "bg-accent-soft" : "hover:bg-hover"}`}
                onClick={() => go("graphs", g)}
              >
                <span className="flex w-full min-w-0 items-center gap-1.5">
                  <span className={`truncate text-[13px] font-medium ${active ? "text-accent" : "text-fg"}`}>{nameOf(g)}</span>
                  {g === overview.default && <span className="rounded-md bg-sunken px-1.5 text-[10.5px] text-fg-3">{m.routing.overview.defaultBadge}</span>}
                  {!info && <span className="rounded-md bg-accent/15 px-1.5 text-[10.5px] text-accent">{w.unsaved}</span>}
                </span>
                <span className="lg-num truncate text-[11px] text-fg-4">route:{g}</span>
                {info && (
                  <span className="text-[11px] text-fg-3">{[
                      info.automatic ? m.routing.overview.automatic : m.routing.overview.instances(info.instances.length),
                      m.routing.overview.stages(info.stages),
                      m.routing.overview.sessions(info.sessions),
                    ].join(" · ")}</span>
                )}
                {info && info.harnesses.length > 0 && (
                  <span className="flex flex-wrap items-center gap-1" title={m.routing.overview.usedBy(info.harnesses.map((h) => harnessMeta(h).label).join(", "))}>
                    {info.harnesses.map((h) => (
                      <HarnessLogo key={h} id={h} size={14} />
                    ))}
                  </span>
                )}
              </button>
            </li>
          );
        })}
      </ul>
    </nav>
  );

  const title = graph ? (
    <div className="flex min-w-0 flex-col gap-1.5">
      <h2 className="m-0 flex flex-wrap items-center gap-2 text-[16px] font-semibold text-fg">
        {graph.name || graph.id}
        <span className="lg-num text-[12px] font-normal text-fg-4">route:{graph.id}</span>
        {isDefault && <span className="lg-chip">{t.isDefault}</span>}
      </h2>
      {summary && (summary.harnesses.length > 0 || (summary.uses ?? []).length > 0 || (summary.used_by ?? []).length > 0) && (
        <div className="flex flex-wrap items-center gap-1.5 text-[12px] text-fg-3">
          {summary.harnesses.map((h) => (
            <span key={h} className="inline-flex items-center gap-1 rounded-full border border-line px-2 py-0.5">
              <HarnessLogo id={h} size={13} /> {harnessMeta(h).label}
            </span>
          ))}
          {(summary.uses ?? []).map((u) => (
            <button key={u} type="button" className="inline-flex items-center gap-1 rounded-full border border-line px-2 py-0.5 hover:border-accent hover:text-fg" onClick={() => go("graphs", u)}>
              {w.uses(nameOf(u))} <ChevronRight className="size-3" aria-hidden="true" />
            </button>
          ))}
          {(summary.used_by ?? []).length > 0 && <span>{m.routing.overview.usedByGraphs((summary.used_by ?? []).map(nameOf).join(", "))}</span>}
        </div>
      )}
    </div>
  ) : null;

  const settings = graph ? (
    <div className="flex flex-col gap-3">
      <label className="flex flex-col gap-1">
        <span className="lg-label">{t.preferred}</span>
        <Select
          value={graph.preferred ?? ""}
          onChange={(v) =>
            void draft.edit([v ? { op: "set_route", route: id, set: { preferred: v } } : { op: "set_route", route: id, set: {}, clear: ["preferred"] }])
          }
          ariaLabel={t.preferred}
          options={[{ value: "", label: "—" }, ...instances.map((i) => ({ value: i.id, label: i.id }))]}
        />
        <span className="text-[11.5px] text-fg-4">{t.preferredHint}</span>
      </label>
      <label className="flex flex-col gap-1">
        <span className="lg-label">{t.unknownModel}</span>
        <Select
          value={graph.on_unknown_model ?? "preferred"}
          onChange={(v) => void draft.edit([{ op: "set_route", route: id, set: { on_unknown_model: v } }])}
          ariaLabel={t.unknownModel}
          options={[
            { value: "preferred", label: t.unknownModels.preferred },
            { value: "reject", label: t.unknownModels.reject },
          ]}
        />
      </label>
      <label className="flex flex-col gap-1">
        <span className="lg-label">{t.listing}</span>
        <Select
          value={graph.catalog?.listing ?? (graph.catalog?.qualified ? "all" : "split")}
          onChange={(v) => void draft.edit([{ op: "set_route", route: id, set: { listing: v as ModelListing } }])}
          ariaLabel={t.listing}
          options={[
            { value: "split", label: t.listings.split },
            { value: "merged", label: t.listings.merged },
            { value: "all", label: t.listings.all },
          ]}
        />
        <span className="text-[11.5px] text-fg-4">{t.listingHint}</span>
      </label>
      {!isDefault && (
        <div className="flex flex-wrap gap-1.5 border-t border-line pt-3">
          <button type="button" className="lg-btn" data-size="sm" onClick={() => void draft.edit([{ op: "set_default", route: id }])}>
            {t.makeDefault}
          </button>
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => setConfirmDelete(true)}>
            <Trash2 aria-hidden="true" /> {t.deleteGraph}
          </button>
        </div>
      )}
    </div>
  ) : null;

  return (
    <div className="@container">
      <div className="grid gap-4 @[64rem]:grid-cols-[220px_minmax(0,1fr)]">
        {list}
        {!graph ? (
          <Card>
            <EmptyState title={id} hint={liveGraph.error ?? undefined} />
          </Card>
        ) : (
          <GraphEditor
            key={graph.id}
            api={api}
            graph={graph}
            draft={draft}
            instances={instances}
            now={now}
            graphs={overview.graphs}
            inspector="panel"
            title={title}
            actions={
              isDefault ? undefined : (
                <MoreMenu
                  label={m.routing.workspace.more}
                  items={[
                    { label: t.makeDefault, onSelect: () => void draft.edit([{ op: "set_default", route: id }]) },
                    { label: t.deleteGraph, danger: true, onSelect: () => setConfirmDelete(true) },
                  ]}
                />
              )
            }
            settings={settings}
            groups={<ModelGroups key={graph.id} api={api} graph={graph} draft={draft} instances={instances} />}
          />
        )}
      </div>
      <ConfirmDialog
        open={confirmDelete}
        onOpenChange={setConfirmDelete}
        title={t.deleteGraph}
        body={t.deleteConfirm(id)}
        action={t.deleteGraph}
        onConfirm={() => void draft.edit([{ op: "delete_route", id }]).then((ok) => ok && go("graphs", overview.default))}
      />
    </div>
  );
}

/** Routing events that change what the settings card shows, counted. */
interface SettingsRevisions {
  settings: number;
  fragments: number;
}

/** How routing changes are made, and the fragment library. */
function SettingsCard({ api, revisions }: { api: RoutingApi; revisions: SettingsRevisions }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.overview;
  // Settings and fragments are read again when a routing event says they changed; the default
  // model once, and after its own saves.
  const settings = useRevisionResource(() => api.settings(), api, revisions.settings);
  const fragments = useRevisionResource(() => api.fragments(), api, revisions.fragments);
  const [error, setError] = useState<string | null>(null);
  const review = settings.data?.agent_commits === "review";
  const model = useResource(() => api.defaultModel(), api);
  const [modelInput, setModelInput] = useState<string | null>(null);
  const [savedNote, setSavedNote] = useState<string | null>(null);
  const saveModel = (): void => {
    const next = (modelInput ?? model.data?.default_model ?? "").trim();
    if (!next) return;
    api.setDefaultModel(next).then(
      () => (setSavedNote(t.saved), setModelInput(null), model.reload()),
      (err: unknown) => setError(err instanceof Error ? err.message : String(err)),
    );
  };
  const toggle = (on: boolean): void => {
    const next: RoutingSettings = { agent_commits: on ? "review" : "direct" };
    api.setSettings(next).then(settings.reload, (err: unknown) => setError(String(err)));
  };
  return (
    <Card title={t.settings} flush>
      <div className="flex flex-col gap-3 px-5 py-4">
        <label className="inline-flex items-center gap-2 text-[13px] text-fg">
          <input type="checkbox" checked={review} disabled={!settings.data} onChange={(e) => toggle(e.target.checked)} />
          {t.reviewAgents}
        </label>
        <p className="m-0 text-[12px] text-fg-3">{t.reviewHint}</p>
        {error && <Note tone="err">{error}</Note>}
        <div className="border-t border-line pt-3">
          <label className="flex max-w-md flex-col gap-1">
            <span className="lg-label" title={t.defaultModelHint}>{t.defaultModel}</span>
            <span className="flex gap-2">
              <input
                className="lg-input lg-num min-w-0 flex-1"
                value={modelInput ?? model.data?.default_model ?? ""}
                onChange={(e) => setModelInput(e.target.value)}
              />
              <button type="button" className="lg-btn" data-size="sm" disabled={modelInput === null} onClick={saveModel}>
                {m.routing.node.save}
              </button>
            </span>
            <span className="lg-hint">{t.defaultModelHint}</span>
          </label>
        </div>
        {savedNote && <p className="m-0 text-[12.5px] text-ok" role="status">{savedNote}</p>}
        <div className="border-t border-line pt-3">
          <h3 className="lg-section-title m-0">{t.fragments}</h3>
          <p className="m-0 mt-1 text-[12px] text-fg-3">{t.fragmentsHint}</p>
          {(fragments.data ?? []).length === 0 ? (
            <p className="m-0 mt-2 text-[12.5px] text-fg-3">{t.noFragments}</p>
          ) : (
            <ul className="m-0 mt-2 flex list-none flex-col gap-1.5 p-0">
              {(fragments.data ?? []).map((f: SavedFragment) => (
                <li key={f.name} className="flex items-center gap-2 text-[12.5px]">
                  <span className="lg-num font-medium text-fg">{f.name}</span>
                  <span className="min-w-0 flex-1 truncate text-fg-3">
                    {fragmentSummary(f)}
                  </span>
                  <button
                    type="button"
                    className="lg-btn"
                    data-size="sm"
                    data-variant="ghost"
                    data-icon="true"
                    title={m.routing.picker.deleteFragment}
                    onClick={() => void api.deleteFragment(f.name).then(fragments.reload)}
                  >
                    <Trash2 aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </Card>
  );
}

/** A change someone else made, while the dashboard was open. */
interface Notice {
  key: string;
  text: string;
  /** Graphs to show the diff of (a commit), or none. */
  routes: string[];
  review: boolean;
}

/**
 * Notices of commits, session changes and drafts waiting for review that others made, from the
 * routing event stream; `onEvent` gets every event of it.
 */
function useNotices(api: RoutingApi, onEvent: (event?: RoutingEvent) => void): { notices: Notice[]; dismiss: (key: string) => void } {
  const { m } = useI18n();
  const [notices, setNotices] = useState<Notice[]>([]);
  useEffect(
    () =>
      api.events((event: RoutingEvent) => {
        onEvent(event);
        const push = (n: Notice): void => setNotices((all) => [n, ...all.filter((x) => x.key !== n.key)].slice(0, 5));
        if (event.type === "committed" && event.record.author.kind !== "dashboard") {
          push({
            key: "c" + event.record.revision,
            text: m.routing.overview.notice(authorLabel(m, event.record.author.kind), event.record.revision) + (event.record.message ? " · " + event.record.message : ""),
            routes: event.record.routes,
            review: false,
          });
        } else if (event.type === "session_committed" && event.note.author.kind !== "dashboard") {
          push({ key: "s" + event.changeset, text: m.routing.overview.noticeSession(authorLabel(m, event.note.author.kind), event.session), routes: [], review: false });
        } else if (event.type === "changeset" && event.change === "submitted") {
          push({ key: "r" + event.changeset, text: m.routing.overview.noticeSubmitted(authorLabel(m, event.author.kind)), routes: [], review: true });
        }
      }, () => onEvent()),
    [api, onEvent],
  );
  return { notices, dismiss: (key) => setNotices((all) => all.filter((x) => x.key !== key)) };
}

/** Notices of what others changed while the dashboard was open, each with its next step. */
function Notices({
  api,
  onEvent,
  onReview,
  onDiff,
}: {
  api: RoutingApi;
  onEvent: (event?: RoutingEvent) => void;
  onReview: () => void;
  onDiff: (routes: string[]) => void;
}): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.routing.overview;
  const { notices, dismiss } = useNotices(api, onEvent);
  if (notices.length === 0) return null;
  return (
    <ul className="m-0 flex list-none flex-col gap-1.5 p-0" aria-live="polite">
      {notices.map((n) => (
        <li key={n.key} className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-surface px-3 py-2 text-[12.5px] text-fg-2">
          <Bell className="size-3.5 text-accent" aria-hidden="true" />
          <span className="min-w-0 flex-1">{n.text}</span>
          {n.routes.length > 0 && (
            <button type="button" className="lg-link text-[12.5px]" onClick={() => onDiff(n.routes)}>
              {t.viewDiff}
            </button>
          )}
          {n.review && (
            <button type="button" className="lg-link text-[12.5px]" onClick={onReview}>
              {t.review}
            </button>
          )}
          <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" data-icon="true" title={t.dismiss} onClick={() => dismiss(n.key)}>
            <X aria-hidden="true" />
          </button>
        </li>
      ))}
    </ul>
  );
}

/** What changed in `routes`: each graph's newest revision against the one before. */
function CommitDiffModal({ api, routes, onClose }: { api: RoutingApi; routes: string[] | null; onClose: () => void }): React.JSX.Element {
  const { m } = useI18n();
  const [diffs, setDiffs] = useState<GraphDiff[]>([]);
  useEffect(() => {
    setDiffs([]);
    if (!routes) return;
    void Promise.all(
      routes.map((id) =>
        api
          .graph(id)
          .then((g) => api.revisionDiff(id, Math.max(0, (g.revision ?? 1) - 1), g.revision))
          .then((d) => d.diff ?? null)
          .catch(() => null),
      ),
    ).then((all) => setDiffs(all.filter((d): d is GraphDiff => d !== null)));
  }, [api, routes]);
  return (
    <Modal open={routes !== null} onOpenChange={(o) => !o && onClose()} title={m.routing.overview.viewDiff}>
      <ul className="m-0 mt-3 flex list-none flex-col gap-2 p-0">
        {diffs.length === 0 ? <li className="text-[12.5px] text-fg-3">{m.routing.changes.noDiff}</li> : diffs.map((d) => <GraphDiffLines key={d.route} diff={d} />)}
      </ul>
    </Modal>
  );
}

/** The models a harness sees: its graph's catalog. */
function HarnessModels({ api, harness, onClose }: { api: RoutingApi; harness: HarnessInfo | null; onClose: () => void }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.harness;
  const [catalog, setCatalog] = useState<GraphCatalog | null>(null);
  useEffect(() => {
    setCatalog(null);
    if (harness) api.catalog(harness.effective).then(setCatalog, () => setCatalog(null));
  }, [api, harness]);
  return (
    <Sheet open={harness !== null} onOpenChange={(o) => !o && onClose()} title={harness ? t.modelsTitle(harness.label) : ""} description={t.modelsHint}>
      <div className="lg-table-wrap">
        <table className="lg-table">
          <thead>
            <tr>
              <th>{m.routing.traces.model}</th>
              <th>{t.servedBy}</th>
            </tr>
          </thead>
          <tbody>
            {(catalog?.models ?? [])
              .filter((model) => model.listed !== false)
              .map((model) => (
              <tr key={model.id}>
                <td className="lg-num">
                  {model.id}
                  {model.group && <span className="lg-chip ml-2">{model.label || m.routing.modelGroups.badge}</span>}
                </td>
                <td className="lg-num text-fg-3">
                  {model.served_by.map((s) => s.instance + " " + Math.round(s.share * 100) + "%").join(", ")}
                </td>
              </tr>
              ))}
          </tbody>
        </table>
      </div>
    </Sheet>
  );
}

function HarnessesTab({ api, overview, draft }: { api: RoutingApi; overview: Overview; draft: ReturnType<typeof useDraft> }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.harness;
  const [modelsOf, setModelsOf] = useState<HarnessInfo | null>(null);
  const bindings = draft.view?.config?.bindings;
  const defaultId = bindings?.default ?? overview.default;
  const graphOptions = overview.graphs.map((g) => ({ value: g.id, label: `${g.name || g.id} (${g.id})` }));
  return (
    <section className="lg-card">
      <div className="lg-card-body flex flex-col gap-3">
        <h2 className="lg-section-title m-0">{t.title}</h2>
        <p className="m-0 text-[12.5px] text-fg-3">{t.hint}</p>
        <Note>{m.routing.precedence}</Note>
        <DraftBar draft={draft} api={api} label="" />
        <div className="lg-table-wrap">
          <table className="lg-table">
            <thead>
              <tr>
                <th>{t.harness}</th>
                <th>{t.launchers}</th>
                <th>{t.graph}</th>
                <th>{t.models}</th>
                <th>{t.sessions}</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <td className="font-medium">{t.global}</td>
                <td className="text-fg-4">—</td>
                <td>
                  <Select value={defaultId} onChange={(v) => void draft.edit([{ op: "set_default", route: v }])} ariaLabel={t.global} options={graphOptions} />
                </td>
                <td className="text-fg-4">—</td>
                <td className="text-fg-4">—</td>
              </tr>
              {overview.harnesses.map((h) => {
                const bound = bindings ? bindings.harness?.[h.id] ?? "" : h.route ?? "";
                return (
                  <tr key={h.id}>
                    <td>
                      <span className="inline-flex items-center gap-2">
                        <HarnessLogo id={h.id} size={16} />
                        {h.label}
                      </span>
                    </td>
                    <td className="lg-num text-fg-3">{h.launchers.join(", ") || "—"}</td>
                    <td>
                      <Select
                        value={bound}
                        onChange={(v) => void draft.edit([{ op: "bind_harness", harness: h.id, route: v === "" ? null : v }])}
                        ariaLabel={h.label}
                        options={[{ value: "", label: t.followDefault(defaultId) }, ...graphOptions]}
                      />
                    </td>
                    <td>
                      <button type="button" className="lg-link text-[12.5px]" onClick={() => setModelsOf(h)}>
                        {t.models}
                      </button>
                    </td>
                    <td className="lg-num">{h.sessions}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
      <HarnessModels api={api} harness={modelsOf} onClose={() => setModelsOf(null)} />
    </section>
  );
}

/** The routing hub: live routing, route graphs, harness bindings, sessions and traces. */
export function RoutingView(): React.JSX.Element {
  const { client, snapshot, connectionState } = useGateway();
  const { arg } = useHashRoute();
  const { m } = useI18n();
  const t = m.routing;
  const api = client.routing;
  const { tab, sub } = parseArg(arg);
  const now = snapshot?.generated_at_unix_ms ?? 0;
  const tick = Math.floor(now / 3000);
  const overview = useRevisionResource(api ? () => api.overview() : null, "routing:overview", tick);
  const instances = useRevisionResource(api ? () => api.instances() : null, "routing:instances", tick);
  const draft = useDraft(api, "config", overview.data?.changesets, overview.reload);
  const [changesOpen, setChangesOpen] = useState(false);
  const [newGraph, setNewGraph] = useState(false);
  const [diffRoutes, setDiffRoutes] = useState<string[] | null>(null);
  const [settingsRevisions, setSettingsRevisions] = useState<SettingsRevisions>({ settings: 0, fragments: 0 });
  // One event stream for the whole view: every event reloads the overview, and settings and
  // fragment events the settings card.
  const reloadOverview = overview.reload;
  const onRoutingEvent = useCallback(
    (event?: RoutingEvent) => {
      reloadOverview();
      // An event stream has no replay. Refresh both lists after a gap.
      if (!event) setSettingsRevisions((r) => ({ settings: r.settings + 1, fragments: r.fragments + 1 }));
      else if (event.type === "settings") setSettingsRevisions((r) => ({ ...r, settings: r.settings + 1 }));
      else if (event.type === "fragments") setSettingsRevisions((r) => ({ ...r, fragments: r.fragments + 1 }));
    },
    [reloadOverview],
  );

  if (!api) {
    return (
      <Card>
        <EmptyState title={m.shell.views.routing} hint={t.demo} />
      </Card>
    );
  }
  if (overview.status === "unsupported") return <Unsupported feature={t.feature} endpoint="/api/routing" />;
  const data = overview.data;
  const pending = data?.changesets.length ?? 0;

  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Tabs
          value={tab}
          onChange={(next) => go(next)}
          ariaLabel={m.shell.views.routing}
          tabs={TABS.map((id) => ({ value: id, label: t.tabs[id] }))}
        />
        {pending > 0 && (
          <button type="button" className="lg-btn" data-size="sm" onClick={() => setChangesOpen(true)}>
            <Dot tone="accent" /> {t.pending(pending)}
          </button>
        )}
      </div>
      {data?.load_error && <Note tone="err">{data.load_error}</Note>}
      <Notices api={api} onEvent={onRoutingEvent} onReview={() => setChangesOpen(true)} onDiff={setDiffRoutes} />
      <CommitDiffModal api={api} routes={diffRoutes} onClose={() => setDiffRoutes(null)} />
      {!data ? (
        <Card>
          <EmptyState title={m.common.loading} hint={overview.error ?? undefined} />
        </Card>
      ) : (
        <>
          {tab === "overview" && (
            <>
              <LiveRouting />
              <GraphsCard overview={data} onNew={() => setNewGraph(true)} />
              <CooldownsCard api={api} overview={data} now={now} onChange={overview.reload} />
              <SettingsCard
                api={api}
                revisions={connectionState === "polling" ? { settings: tick, fragments: tick } : settingsRevisions}
              />
              <Card title={m.providers.sdkTitle} sub={m.providers.sdkSub}>
                <CodeBlock
                  code={`# Route one launch with a graph, or name an instance
lg cx -P route:${data.default}
lg cc -P anthropic@passthrough

# SDKs: the graph a harness is bound to applies automatically
export OPENAI_BASE_URL="${client.origin}/v1"
export ANTHROPIC_BASE_URL="${client.origin}"`}
                  language="sh"
                  maxHeight={null}
                />
              </Card>
            </>
          )}
          {tab === "graphs" && <GraphsTab api={api} overview={data} instances={instances.data ?? []} draft={draft} selected={sub} now={now} onNew={() => setNewGraph(true)} />}
          {tab === "harnesses" && <HarnessesTab api={api} overview={data} draft={draft} />}
          {tab === "sessions" && (
            <SessionsTab
              api={api}
              overview={data}
              instances={instances.data ?? []}
              now={now}
              tick={tick}
              selected={sub}
              onSelect={(id) => go("sessions", id)}
              onChange={overview.reload}
            />
          )}
          {tab === "traces" && <TracesTab api={api} tick={tick} now={now} selected={sub} onSelect={(id) => go("traces", id)} />}
          <ChangesSheet open={changesOpen} onOpenChange={setChangesOpen} api={api} changesets={data.changesets} onChange={overview.reload} />
          <NewGraphModal
            open={newGraph}
            onOpenChange={setNewGraph}
            overview={data}
            onCreate={(id, name, from) =>
              void draft.edit([{ op: "create_route", id, name: name || undefined, from: from ?? undefined }]).then((ok) => ok && go("graphs", id))
            }
          />
        </>
      )}
    </>
  );
}
