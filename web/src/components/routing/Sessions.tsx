import type * as React from "react";
import { useMemo, useState } from "react";
import { HarnessLogo } from "@/components/Brand";
import { Modal, Sheet } from "@/components/ui/dialog";
import { Dot, EmptyState, Note, Select } from "@/components/ui";
import { useRevisionResource } from "@/hooks/useResource";
import { errorMessage } from "@/lib/api";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import type { RoutingApi } from "@/lib/routing";
import type { ChangesetSummary, InstanceView, Overview, RevisionDiff, RouteTrace, SessionView } from "@/types/routing";
import { ConfirmDialog, DraftBar, GraphDiffLines } from "./Changes";
import { useDraft } from "./draft";
import { ModelGroups } from "./ModelGroups";
import { GraphEditor } from "./GraphEditor";
import { GraphView, type Mark } from "./GraphView";
import { authorLabel } from "./labels";
import { TraceList, TraceSheet } from "./Traces";

function ago(ms: number, now: number): string {
  const secs = Math.max(0, Math.round((now - ms) / 1000));
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)}h`;
  return `${Math.floor(secs / 86_400)}d`;
}

const boundLabel = (s: SessionView): string =>
  s.bound
    .map((b) => b.instance)
    .filter(Boolean)
    .join(", ") || (s.last?.instance ?? "—");

/** One session: its routing, a rebind, its own tuned graph, saving it, ending it. */
function SessionDetail({
  api,
  session,
  overview,
  instances,
  changesets,
  now,
  tick,
  onClose,
  onChange,
}: {
  api: RoutingApi;
  session: SessionView;
  overview: Overview;
  instances: readonly InstanceView[];
  changesets: readonly ChangesetSummary[];
  now: number;
  tick: number;
  onClose: () => void;
  onChange: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.sessions;
  const draft = useDraft(api, { session: session.id }, changesets, onChange);
  const [tuning, setTuning] = useState(false);
  const [saveOpen, setSaveOpen] = useState(false);
  const [endOpen, setEndOpen] = useState(false);
  const [saveId, setSaveId] = useState("");
  const [saveName, setSaveName] = useState("");
  const [switchSession, setSwitchSession] = useState(true);
  const [bind, setBind] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [trace, setTrace] = useState<RouteTrace | null>(null);
  const [behindDiff, setBehindDiff] = useState<RevisionDiff | string | null>(null);
  const traces = useRevisionResource(() => api.sessionTraces(session.id, 20), `ses-traces:${session.id}`, tick);
  const detail = useRevisionResource(() => api.session(session.id), `ses:${session.id}`, tick);
  const doc = detail.data?.document ?? null;
  const tunedGraph = draft.view?.session?.graph ?? doc;
  // While its graph is tuned, the editor shows the draft bar and the draft's errors.
  const editing = tuning && tunedGraph !== null;
  const view = detail.data ?? session;
  const behind =
    view.overlay_base && view.overlay_base_revision !== undefined && view.overlay_base_live !== undefined && view.overlay_base_live > view.overlay_base_revision
      ? { base: view.overlay_base, from: view.overlay_base_revision, to: view.overlay_base_live }
      : null;
  // The session's place: the members it is bound to, the stage it is on.
  const marks: Record<string, Mark> = {};
  for (const b of view.bound) {
    marks[b.member] = { tone: "accent", note: b.pinned ? m.routing.traces.decisions.pinned : m.routing.traces.decisions.sticky };
  }
  const stageMarks: Record<number, Mark> = {};
  const rootStage = doc?.root.id ? view.place.stages?.[doc.root.id] : undefined;
  if (rootStage !== undefined) stageMarks[rootStage] = { tone: "accent", note: t.route };
  const graphInstances = new Set(overview.graphs.find((g) => g.id === view.graph.id)?.instances ?? instances.map((i) => i.id));

  const rebind = (value: string): void => {
    void draft.edit([{ op: "rebind", instance: value === "" ? null : value }]).then((ok) => ok && setNote(t.staged));
  };
  const useGraph = (value: string): void => {
    void draft.edit([{ op: "use_route", route: value === "" ? null : value }]).then((ok) => ok && setNote(t.staged));
  };
  const save = async (): Promise<void> => {
    try {
      const view = draft.view ?? (await api.open({ session: session.id }));
      const outcome = await api.saveAs(view.id, {
        id: saveId.trim(),
        name: saveName.trim() || undefined,
        switch_session: switchSession,
        bind_harness: bind && session.harness ? session.harness : undefined,
      });
      setNote(m.routing.changes.committed(outcome.revision, outcome.sessions_switching));
      setSaveOpen(false);
      onChange();
    } catch (err) {
      setNote(errorMessage(err));
    }
  };

  return (
    <Sheet
      open
      size="wide"
      onOpenChange={(o) => !o && onClose()}
      title={
        <>
          <HarnessLogo id={session.harness ?? null} size={18} />
          <span className="lg-num">{session.id}</span>
          {session.graph.overlay && <span className="lg-chip">{t.tuned}</span>}
        </>
      }
      description={`${harnessMeta(session.harness ?? null).label} · route:${session.graph.id} · ${m.routing.traces.source[session.graph.source] ?? ""}`}
    >
      <div className="flex flex-col gap-4">
        {!editing && <DraftBar draft={draft} api={api} label={t.tuneNote} />}
        {note && <Note tone="neutral">{note}</Note>}
        {!editing && draft.error && <Note tone="err">{draft.error}</Note>}
        {session.pending && <Note tone="accent">{t.pending}</Note>}
        {behind && (
          <Note tone="warn">
            <span className="flex flex-wrap items-center gap-2">
              {t.overlayBehind(behind.base, behind.from, behind.to)}
              <button
                type="button"
                className="lg-link"
                onClick={() =>
                  api.revisionDiff(behind.base, behind.from, behind.to).then(setBehindDiff, (err: unknown) => setBehindDiff(errorMessage(err)))
                }
              >
                {t.compare}
              </button>
              <button
                type="button"
                className="lg-link"
                onClick={() => void draft.edit([{ op: "rebase_overlay" }]).then((ok) => ok && (setNote(t.rebased), setTuning(true)))}
              >
                {t.rebase}
              </button>
            </span>
          </Note>
        )}
        {behindDiff &&
          (typeof behindDiff === "string" ? (
            <Note tone="err">{behindDiff}</Note>
          ) : behindDiff.diff ? (
            <ul className="m-0 list-none p-0">
              <GraphDiffLines diff={behindDiff.diff} />
            </ul>
          ) : null)}
        {doc && !tuning && (
          <div className="flex flex-col gap-2">
            <h3 className="lg-section-title m-0">{t.route}</h3>
            <GraphView graph={doc} instances={instances} marks={marks} stageMarks={stageMarks} />
          </div>
        )}
        <div className="grid gap-3 sm:grid-cols-2">
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.rebindTo}</span>
            <Select
              value={session.place.pins ? Object.values(session.place.pins)[0] ?? "" : ""}
              onChange={rebind}
              ariaLabel={t.rebindTo}
              options={[
                { value: "", label: t.rebindAuto },
                ...instances.filter((i) => i.ready && graphInstances.has(i.id)).map((i) => ({ value: i.id, label: i.id })),
              ]}
            />
            <span className="lg-hint">{t.rebindNote}</span>
            <span className="lg-hint">{t.rebindCost}</span>
          </label>
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.useGraph}</span>
            <Select
              value={session.chosen_graph ?? ""}
              onChange={useGraph}
              ariaLabel={t.useGraph}
              options={[{ value: "", label: t.useBinding }, ...overview.graphs.map((g) => ({ value: g.id, label: `${g.name || g.id} (${g.id})` }))]}
            />
          </label>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className="lg-btn" onClick={() => setTuning((v) => !v)}>
            {t.tune}
          </button>
          {session.graph.overlay && (
            <button type="button" className="lg-btn" data-variant="ghost" onClick={() => void draft.edit([{ op: "reset_overlay" }])}>
              {t.reset}
            </button>
          )}
          <button type="button" className="lg-btn" data-variant="ghost" onClick={() => setSaveOpen(true)}>
            {t.saveAs}
          </button>
          <button type="button" className="lg-btn" data-variant="danger" onClick={() => setEndOpen(true)}>
            {t.end}
          </button>
        </div>
        {editing && (
          <>
            <ModelGroups key={tunedGraph.id} api={api} graph={tunedGraph} draft={draft} instances={instances} sessionScope />
            <GraphEditor api={api} graph={tunedGraph} draft={draft} instances={instances} now={now} graphs={overview.graphs} sessionScope />
          </>
        )}
        {(view.notes ?? []).length > 0 && (
          <div className="flex flex-col gap-2">
            <h3 className="lg-section-title m-0">{t.timeline}</h3>
            <ol className="m-0 flex list-none flex-col gap-1.5 p-0">
              {[...(view.notes ?? [])].reverse().map((n, i) => (
                <li key={i} className="flex items-start gap-2 text-[12.5px] text-fg-2">
                  <span className="mt-1.5">
                    <Dot tone="accent" />
                  </span>
                  <span>
                    {t.note(authorLabel(m, n.author.kind), n.turn, n.changes.map((c) => t.noteKinds[c] ?? c).join("、"))}
                    {n.proposed_by ? t.approvedFor(authorLabel(m, n.proposed_by.kind)) : ""}
                    {n.message ? " · " + n.message : ""}
                    <span className="lg-num ml-2 text-fg-4">{ago(n.at_ms, now)}</span>
                  </span>
                </li>
              ))}
            </ol>
          </div>
        )}
        <div className="flex flex-col gap-2">
          <h3 className="lg-section-title m-0">{t.traces}</h3>
          <TraceList traces={traces.data ?? []} onOpen={setTrace} now={now} />
        </div>
      </div>
      <TraceSheet trace={trace} onClose={() => setTrace(null)} api={api} instances={instances} />
      <Modal open={saveOpen} onOpenChange={setSaveOpen} title={t.saveAs} description={t.tuneNote}>
        <div className="mt-4 flex flex-col gap-3">
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.saveId}</span>
            <input className="lg-input lg-num w-full" value={saveId} onChange={(e) => setSaveId(e.target.value.toLowerCase())} />
          </label>
          <label className="flex flex-col gap-1">
            <span className="lg-label">{t.saveName}</span>
            <input className="lg-input w-full" value={saveName} onChange={(e) => setSaveName(e.target.value)} />
          </label>
          <label className="inline-flex items-center gap-2 text-[13px]">
            <input type="checkbox" checked={switchSession} onChange={(e) => setSwitchSession(e.target.checked)} />
            {t.switchSession}
          </label>
          {session.harness && (
            <label className="inline-flex items-center gap-2 text-[13px]">
              <input type="checkbox" checked={bind} onChange={(e) => setBind(e.target.checked)} />
              {t.bindHarness(harnessMeta(session.harness).label)}
            </label>
          )}
          <div className="flex justify-end">
            <button type="button" className="lg-btn" data-variant="primary" disabled={!/^[a-z0-9][a-z0-9_-]*$/.test(saveId.trim())} onClick={() => void save()}>
              {t.saveAs}
            </button>
          </div>
        </div>
      </Modal>
      <ConfirmDialog
        open={endOpen}
        onOpenChange={setEndOpen}
        title={t.end}
        body={t.endConfirm}
        action={t.end}
        onConfirm={() => {
          void api.endSession(session.id).then(() => {
            onChange();
            onClose();
          });
        }}
      />
    </Sheet>
  );
}

export function SessionsTab({
  api,
  overview,
  instances,
  now,
  tick,
  selected,
  onSelect,
  onChange,
}: {
  api: RoutingApi;
  overview: Overview;
  instances: readonly InstanceView[];
  now: number;
  tick: number;
  selected: string | null;
  onSelect: (id: string | null) => void;
  onChange: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.sessions;
  const [harness, setHarness] = useState("");
  const sessions = useRevisionResource(() => api.sessions({ harness: harness || undefined, limit: 200 }), `sessions:${harness}`, tick);
  const list = sessions.data ?? [];
  const open = useMemo(() => list.find((s) => s.id === selected) ?? null, [list, selected]);
  return (
    <section className="lg-card">
      <div className="lg-card-body flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="lg-section-title m-0">{t.title}</h2>
          <Select
            value={harness}
            onChange={setHarness}
            ariaLabel={t.harness}
            options={[{ value: "", label: t.filterAll }, ...overview.harnesses.map((h) => ({ value: h.id, label: h.label }))]}
          />
        </div>
        {list.length === 0 ? (
          <EmptyState title={t.empty} />
        ) : (
          <div className="lg-table-wrap">
            <table className="lg-table">
              <thead>
                <tr>
                  <th>{t.harness}</th>
                  <th>{t.on}</th>
                  <th>{t.graph}</th>
                  <th>{t.turns}</th>
                  <th>{t.lastActive}</th>
                </tr>
              </thead>
              <tbody>
                {list.map((s) => (
                  <tr key={s.id} className="cursor-pointer" onClick={() => onSelect(s.id)}>
                    <td>
                      <span className="inline-flex items-center gap-1.5">
                        <HarnessLogo id={s.harness ?? null} size={15} />
                        <span>{harnessMeta(s.harness ?? null).label}</span>
                        <span className="lg-num text-fg-4">{s.id}</span>
                      </span>
                    </td>
                    <td className="lg-num">{boundLabel(s)}</td>
                    <td className="lg-num">
                      {s.graph.id}
                      {s.graph.overlay && <span className="lg-chip ml-1.5">{t.tuned}</span>}
                    </td>
                    <td className="lg-num">{s.turns}</td>
                    <td>
                      <span className="inline-flex items-center gap-1.5">
                        <Dot tone={s.active ? "ok" : "neutral"} live={s.active} />
                        {s.active ? t.active : ago(s.last_active_ms, now)}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
      {open && (
        <SessionDetail
          api={api}
          session={open}
          overview={overview}
          instances={instances}
          changesets={overview.changesets}
          now={now}
          tick={tick}
          onClose={() => onSelect(null)}
          onChange={onChange}
        />
      )}
    </section>
  );
}
