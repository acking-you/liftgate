import type * as React from "react";
import { useMemo, useState } from "react";
import { ArrowRight, GitBranch, Plus, Trash2 } from "lucide-react";
import { HarnessLogo } from "@/components/Brand";
import { CodeBlock } from "@/components/CodeBlock";
import { clientOf, isLive, type RouteSource, type Routed, routeCounts, traffic } from "@/components/providers/model";
import { ChangesSheet, DraftBar } from "@/components/routing/Changes";
import { useDraft } from "@/components/routing/draft";
import { GraphEditor } from "@/components/routing/GraphEditor";
import { RouteMap } from "@/components/routing/RouteMap";
import { SessionsTab } from "@/components/routing/Sessions";
import { TracesTab } from "@/components/routing/Traces";
import { Modal } from "@/components/ui/dialog";
import { Card, Dot, EmptyState, Note, Select, Tabs, Unsupported } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useHashRoute } from "@/hooks/useHashRoute";
import { useRevisionResource } from "@/hooks/useResource";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { sortProviders } from "@/lib/provider";
import { remaining, type RoutingApi } from "@/lib/routing";
import type { InstanceView, Overview } from "@/types/routing";

type Tab = "overview" | "graphs" | "harnesses" | "sessions" | "traces";
const TABS: readonly Tab[] = ["overview", "graphs", "harnesses", "sessions", "traces"];

/** `#/routing/<tab>/<arg>`. */
function parseArg(arg: string | null): { tab: Tab; sub: string | null } {
  if (!arg) return { tab: "overview", sub: null };
  const [head, ...rest] = arg.split("/");
  const tab = TABS.find((t) => t === head) ?? "overview";
  return { tab, sub: rest.length > 0 ? rest.join("/") : null };
}

const go = (tab: Tab, sub?: string | null): void => {
  window.location.hash = `#/routing${tab === "overview" && !sub ? "" : `/${tab}`}${sub ? `/${sub}` : ""}`;
};

function useReason(): (task: Routed) => string {
  const { m } = useI18n();
  const r = m.providers.route.reason;
  return (task) => {
    const route: RouteSource | undefined = task.route;
    switch (route) {
      case "path":
        return r.path(task.provider_id);
      case "header":
        return r.header;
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
  void routeCounts;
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
                  {g.harnesses.length > 0 && ` · ${t.usedBy(g.harnesses.map((h) => harnessMeta(h).label).join(", "))}`}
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
          <li key={`${c.instance}:${c.model ?? ""}`} className="flex items-center gap-3 border-t border-line px-5 py-2.5 first:border-t-0 text-[12.5px]">
            <Dot tone="warn" />
            <span className="lg-num font-medium text-fg">{c.instance}{c.model ? `:${c.model}` : ""}</span>
            <span className="text-fg-3">{m.routing.classes[c.error as keyof typeof m.routing.classes] ?? c.error}</span>
            <span className="lg-num ml-auto text-fg-3">{remaining(c.until_ms, now)}</span>
            <button
              type="button"
              className="lg-btn"
              data-size="sm"
              data-variant="ghost"
              onClick={() => void api.clearCooldowns(c.instance, c.model).then(onChange)}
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

function GraphsTab({
  api,
  overview,
  instances,
  draft,
  selected,
  now,
}: {
  api: RoutingApi;
  overview: Overview;
  instances: readonly InstanceView[];
  draft: ReturnType<typeof useDraft>;
  selected: string | null;
  now: number;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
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

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        {ids.map((g) => (
          <button
            key={g}
            type="button"
            className="lg-chip"
            data-active={g === id ? "true" : undefined}
            aria-pressed={g === id}
            onClick={() => go("graphs", g)}
          >
            {overview.graphs.find((x) => x.id === g)?.name || g}
            {g === overview.default ? ` · ${m.routing.overview.defaultBadge}` : ""}
          </button>
        ))}
      </div>
      {!graph ? (
        <Card>
          <EmptyState title={id} hint={liveGraph.error ?? undefined} />
        </Card>
      ) : (
        <section className="lg-card">
          <div className="lg-card-body flex flex-col gap-4">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div>
                <h2 className="m-0 flex items-center gap-2 text-[16px] font-semibold text-fg">
                  {graph.name || graph.id}
                  <span className="lg-num text-[12.5px] font-normal text-fg-4">route:{graph.id}</span>
                  {overview.default === id && <span className="lg-chip">{t.isDefault}</span>}
                </h2>
                {summary && summary.harnesses.length > 0 && (
                  <p className="m-0 mt-1 text-[12.5px] text-fg-3">
                    {m.routing.overview.usedBy(summary.harnesses.map((h) => harnessMeta(h).label).join(", "))}
                  </p>
                )}
              </div>
              <div className="flex flex-wrap gap-1.5">
                {overview.default !== id && (
                  <button type="button" className="lg-btn" data-size="sm" onClick={() => void draft.edit([{ op: "set_default", route: id }])}>
                    {t.makeDefault}
                  </button>
                )}
                {overview.default !== id && (
                  <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" onClick={() => setConfirmDelete(true)}>
                    <Trash2 aria-hidden="true" /> {t.deleteGraph}
                  </button>
                )}
              </div>
            </div>
            <div className="grid gap-3 sm:grid-cols-3">
              <label className="flex flex-col gap-1">
                <span className="lg-label" title={t.preferredHint}>{t.preferred}</span>
                <Select
                  value={graph.preferred ?? ""}
                  onChange={(v) =>
                    void draft.edit([v ? { op: "set_route", route: id, set: { preferred: v } } : { op: "set_route", route: id, set: {}, clear: ["preferred"] }])
                  }
                  ariaLabel={t.preferred}
                  options={[{ value: "", label: "—" }, ...instances.map((i) => ({ value: i.id, label: i.id }))]}
                />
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
              <label className="mt-5 inline-flex items-center gap-2 text-[13px]">
                <input
                  type="checkbox"
                  checked={graph.catalog?.qualified ?? false}
                  onChange={(e) => void draft.edit([{ op: "set_route", route: id, set: { qualified: e.target.checked } }])}
                />
                {t.qualified}
              </label>
            </div>
            <GraphEditor api={api} graph={graph} draft={draft} instances={instances} now={now} />
          </div>
        </section>
      )}
      <Modal open={confirmDelete} onOpenChange={setConfirmDelete} title={t.deleteGraph}>
        <p className="m-0 mt-3 text-[13px] text-fg-2">{t.deleteConfirm(id)}</p>
        <div className="mt-4 flex justify-end gap-2">
          <button type="button" className="lg-btn" data-variant="ghost" onClick={() => setConfirmDelete(false)}>
            {m.common.cancel}
          </button>
          <button
            type="button"
            className="lg-btn"
            data-variant="danger"
            onClick={() => {
              void draft.edit([{ op: "delete_route", id }]).then((ok) => ok && go("graphs", overview.default));
              setConfirmDelete(false);
            }}
          >
            {t.deleteGraph}
          </button>
        </div>
      </Modal>
    </div>
  );
}

function HarnessesTab({ api, overview, draft }: { api: RoutingApi; overview: Overview; draft: ReturnType<typeof useDraft> }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.harness;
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
                    <td className="lg-num">{h.sessions}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
    </section>
  );
}

/** The routing hub: live routing, route graphs, harness bindings, sessions and traces. */
export function RoutingView(): React.JSX.Element {
  const { client, snapshot } = useGateway();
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
              <Card title={m.providers.sdkTitle} sub={m.providers.sdkSub}>
                <CodeBlock
                  code={`# Route one launch with a graph, or name an instance
lg cx -P route:${data.default}
lg cc -P anthropic@passthrough

# SDKs: the graph a harness is bound to applies automatically
export OPENAI_BASE_URL="${client.origin}/v1"
export ANTHROPIC_BASE_URL="${client.origin}"

# Agents: the guide, then MCP
curl ${client.origin}/api/guide
lg cx --mcp`}
                  language="sh"
                  maxHeight={null}
                />
              </Card>
            </>
          )}
          {tab === "graphs" && <GraphsTab api={api} overview={data} instances={instances.data ?? []} draft={draft} selected={sub} now={now} />}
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
