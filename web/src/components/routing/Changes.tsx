import type * as React from "react";
import { useEffect, useState } from "react";
import { GitCommitHorizontal, Undo2, Redo2 } from "lucide-react";
import { Modal, Sheet } from "@/components/ui/dialog";
import { Dot, EmptyState, Note, Select } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { errorMessage } from "@/lib/api";
import { type RoutingApi, sessionsReached } from "@/lib/routing";
import type { Apply, ChangesetSummary, ConfigDiff, DraftDiff, GraphDiff, Issue, Overview, ValidationReport } from "@/types/routing";
import type { Draft } from "./draft";
import { authorLabel } from "./labels";

export function GraphDiffLines({ diff }: { diff: GraphDiff }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.changes;
  const parts: string[] = [];
  if (diff.added?.length) parts.push(t.nodesAdded(diff.added.join(", ")));
  if (diff.removed?.length) parts.push(t.nodesRemoved(diff.removed.join(", ")));
  if (diff.moved?.length) parts.push(t.nodesMoved(diff.moved.join(", ")));
  if (diff.fields?.length) parts.push(t.settings(diff.fields.join(", ")));
  for (const c of diff.changed ?? []) parts.push(`${c.node}: ${c.fields.join(", ")}`);
  const head = diff.change === "added" ? t.graphAdded : diff.change === "removed" ? t.graphRemoved : t.graphChanged;
  return (
    <li className="text-[12.5px] text-fg-2">
      <span className="lg-num font-medium text-fg">route:{diff.route}</span> · {head}
      {parts.length > 0 && <span className="block text-fg-3">{parts.join(" · ")}</span>}
    </li>
  );
}

function ConfigDiffLines({ diff }: { diff: ConfigDiff }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.changes;
  const empty = !diff.default && !(diff.harness?.length ?? 0) && !(diff.graphs?.length ?? 0);
  if (empty) return <p className="m-0 text-[12.5px] text-fg-3">{t.noDiff}</p>;
  return (
    <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
      {diff.default && <li className="text-[12.5px] text-fg-2">{t.defaultChange(diff.default[0], diff.default[1])}</li>}
      {(diff.harness ?? []).map((h) => (
        <li key={h.harness} className="text-[12.5px] text-fg-2">
          {t.harnessChange(h.harness, h.from ?? t.followDefault, h.to ?? t.followDefault)}
        </li>
      ))}
      {(diff.graphs ?? []).map((g) => (
        <GraphDiffLines key={g.route} diff={g} />
      ))}
    </ul>
  );
}

function DraftDiffView({ diff }: { diff: DraftDiff }): React.JSX.Element {
  const { m } = useI18n();
  return (
    <div className="flex flex-col gap-2">
      {diff.config && <ConfigDiffLines diff={diff.config} />}
      {diff.graph && (
        <ul className="m-0 list-none p-0">
          <GraphDiffLines diff={diff.graph} />
        </ul>
      )}
      {diff.conflict && <Note tone="warn">{m.routing.changes.conflict}</Note>}
    </div>
  );
}

export function Issues({
  report,
  onPick,
  pickable,
}: {
  report: ValidationReport;
  /** Opens what an issue is about. */
  onPick?: (issue: Issue) => void;
  /** Which issues `onPick` can open; the rest are plain text. */
  pickable?: (issue: Issue) => boolean;
}): React.JSX.Element | null {
  const { m } = useI18n();
  if (report.errors.length === 0 && report.warnings.length === 0) return null;
  const line = (i: ValidationReport["errors"][number]) =>
    [m.routing.issues[i.code] ?? i.code.replaceAll("_", " "), i.detail, i.route && `route:${i.route}`, i.node].filter(Boolean).join(" · ");
  // An issue can open what it is about, when the editor can show it.
  const item = (i: Issue, key: string, tone: "err" | "warn") => {
    const text = (
      <>
        <Dot tone={tone} /> {line(i)}
      </>
    );
    const color = tone === "err" ? "text-err" : "text-fg-3";
    return (
      <li key={key} className={`flex items-center gap-2 text-[12.5px] ${color}`}>
        {onPick && (pickable?.(i) ?? true) ? (
          <button type="button" className="flex items-start gap-2 rounded-md text-left hover:underline" onClick={() => onPick(i)}>
            {text}
          </button>
        ) : (
          text
        )}
      </li>
    );
  };
  return (
    <ul className="m-0 flex list-none flex-col gap-1 p-0">
      {report.errors.map((i, n) => item(i, `e${n}`, "err"))}
      {report.warnings.map((i, n) => item(i, `w${n}`, "warn"))}
    </ul>
  );
}

/** Asks before something goes, saying what goes and what stays. */
export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  body,
  action,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  body: string;
  action: string;
  onConfirm: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={title}>
      <p className="m-0 mt-3 text-[13px] text-fg-2">{body}</p>
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" className="lg-btn" data-variant="ghost" onClick={() => onOpenChange(false)}>
          {m.common.cancel}
        </button>
        <button
          type="button"
          className="lg-btn"
          data-variant="danger"
          onClick={() => {
            onConfirm();
            onOpenChange(false);
          }}
        >
          {action}
        </button>
      </div>
    </Modal>
  );
}

/** The commit dialog: what changes, a message, when running sessions switch. */
export function CommitDialog({
  open,
  onOpenChange,
  draft,
  api,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  draft: Draft;
  api: RoutingApi;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.changes;
  const [message, setMessage] = useState("");
  const [apply, setApply] = useState<Apply>("next_user_turn");
  const [diff, setDiff] = useState<DraftDiff | null>(null);
  const [overview, setOverview] = useState<Overview | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const id = draft.view?.id;
  const conflict = draft.refusal?.code === "conflict";

  // Opening the dialog reads the draft's diff afresh, and who it would reach.
  useEffect(() => {
    if (!open || !id) return;
    setDone(null);
    api.diff(id).then(setDiff, () => setDiff(null));
    api.overview().then(setOverview, () => setOverview(null));
  }, [open, id, api]);
  const reach = diff && overview ? sessionsReached(diff, overview) : null;

  const submit = async (rebase: boolean): Promise<void> => {
    const outcome = await draft.commit({ message: message.trim() || undefined, apply, rebase });
    if (outcome) {
      setDone(outcome.committed ? t.committed(outcome.revision, outcome.sessions_switching) : t.nothing);
      setMessage("");
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={t.commit}
      description={t.hint}
    >
      <div className="mt-4 flex flex-col gap-3">
        {done ? (
          <Note tone="ok">{done}</Note>
        ) : (
          <>
            {diff && <DraftDiffView diff={diff} />}
            {reach !== null && reach > 0 && (
              <p className="m-0 text-[12.5px] text-fg-3">{apply === "next_request" ? t.impactNow(reach) : t.impact(reach)}</p>
            )}
            {draft.view && !draft.view.report.errors.length ? null : draft.view && (
              <>
                <p className="m-0 text-[12.5px] text-err">{t.invalid}</p>
                <Issues report={draft.view.report} />
              </>
            )}
            <label className="flex flex-col gap-1">
              <span className="lg-label">{t.message}</span>
              <input className="lg-input w-full" value={message} onChange={(e) => setMessage(e.target.value)} maxLength={200} />
            </label>
            <label className="flex flex-col gap-1">
              <span className="lg-label">{t.applyLabel}</span>
              <Select
                value={apply}
                onChange={(v) => setApply(v as Apply)}
                ariaLabel={t.applyLabel}
                options={[
                  { value: "next_user_turn", label: t.apply.next_user_turn },
                  { value: "next_request", label: t.apply.next_request },
                ]}
              />
            </label>
            {draft.error && <Note tone="err">{conflict ? t.conflict : draft.error}</Note>}
            <div className="flex justify-end gap-2">
              {conflict ? (
                <button type="button" className="lg-btn" data-variant="primary" disabled={draft.busy} onClick={() => void submit(true)}>
                  {t.rebase}
                </button>
              ) : (
                <button
                  type="button"
                  className="lg-btn"
                  data-variant="primary"
                  disabled={draft.busy || !draft.view || draft.view.report.errors.length > 0}
                  onClick={() => void submit(false)}
                >
                  <GitCommitHorizontal aria-hidden="true" /> {t.commit}
                </button>
              )}
            </div>
          </>
        )}
      </div>
    </Modal>
  );
}

/**
 * The draft's status line with its actions, shown above whatever it edits. `commitOpen` opens its
 * commit dialog from outside (a shortcut); the dialog outlives the draft to say how the commit went.
 */
export function DraftBar({
  draft,
  api,
  label,
  commitOpen,
  onCommitOpenChange,
}: {
  draft: Draft;
  api: RoutingApi;
  label?: string;
  commitOpen?: boolean;
  onCommitOpenChange?: (open: boolean) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing;
  const [ownCommitOpen, setOwnCommitOpen] = useState(false);
  const [discardOpen, setDiscardOpen] = useState(false);
  const committing = commitOpen ?? ownCommitOpen;
  const setCommitting = onCommitOpenChange ?? setOwnCommitOpen;
  const view = draft.view;
  const hint = label ?? t.graph.editHint;
  // The commit dialog checks the draft again; the bar only says how many errors it had.
  const errors = view?.report.errors.length ?? 0;
  return (
    <>
      {view ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-surface px-3 py-2">
          <p className="m-0 flex items-center gap-2 text-[12.5px] text-fg-2">
            <Dot tone="accent" />
            <span className="font-medium text-fg">{t.graph.draft(view.ops)}</span>
            <span className="text-fg-3">· {t.graph.base(view.base_revision)}</span>
            {view.stale && <span className="text-warn">· {t.changes.stale}</span>}
            {errors > 0 && <span className="text-err">· {t.workspace.errors(errors)}</span>}
          </p>
          <div className="flex flex-wrap items-center gap-1.5">
            <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={!view.can_undo || draft.busy} onClick={() => void draft.undo()} title={t.graph.undo}>
              <Undo2 aria-hidden="true" /> {t.graph.undo}
            </button>
            <button type="button" className="lg-btn" data-size="sm" data-variant="ghost" disabled={!view.can_redo || draft.busy} onClick={() => void draft.redo()} title={t.graph.redo}>
              <Redo2 aria-hidden="true" /> {t.graph.redo}
            </button>
            <button
              type="button"
              className="lg-btn"
              data-size="sm"
              data-variant="ghost"
              disabled={draft.busy}
              onClick={() => setDiscardOpen(true)}
            >
              {t.changes.discard}
            </button>
            <button type="button" className="lg-btn" data-size="sm" data-variant="primary" disabled={draft.busy} onClick={() => setCommitting(true)}>
              <GitCommitHorizontal aria-hidden="true" /> {t.changes.commit}
            </button>
          </div>
          <ConfirmDialog
            open={discardOpen}
            onOpenChange={setDiscardOpen}
            title={t.changes.discard}
            body={t.changes.discardConfirm}
            action={t.changes.discard}
            onConfirm={() => void draft.discard()}
          />
        </div>
      ) : hint ? (
        <p className="m-0 text-[12.5px] text-fg-3">{hint}</p>
      ) : null}
      <CommitDialog open={committing} onOpenChange={setCommitting} draft={draft} api={api} />
    </>
  );
}

/** Every open changeset — the dashboard's, the CLI's and agents' — to review, commit or drop. */
export function ChangesSheet({
  open,
  onOpenChange,
  api,
  changesets,
  onChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  changesets: readonly ChangesetSummary[];
  onChange: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.changes;
  const [diffs, setDiffs] = useState<Record<string, DraftDiff | string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [notes, setNotes] = useState<Record<string, string>>({});
  const [discarding, setDiscarding] = useState<string | null>(null);

  const act = async (id: string, work: () => Promise<unknown>, note?: (r: unknown) => string): Promise<void> => {
    setBusy(id);
    try {
      const result = await work();
      if (note) setNotes((n) => ({ ...n, [id]: note(result) }));
      onChange();
    } catch (err) {
      setNotes((n) => ({ ...n, [id]: errorMessage(err) }));
    } finally {
      setBusy(null);
    }
  };

  return (
    <Sheet open={open} onOpenChange={onOpenChange} title={t.title} description={t.hint}>
      {changesets.length === 0 ? (
        <EmptyState title={t.empty} />
      ) : (
        <ul className="m-0 flex list-none flex-col gap-3 p-0">
          {changesets.map((cs) => {
            const diff = diffs[cs.id];
            return (
              <li key={cs.id} className="rounded-xl border border-line bg-surface p-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <p className="m-0 text-[13px] font-medium text-fg">
                      {cs.scope === "config" ? t.config : t.session(cs.scope.session)}
                    </p>
                    <p className="m-0 text-[12px] text-fg-3">
                      {authorLabel(m, cs.author.kind)} · {t.edits(cs.ops)}
                      {cs.stale ? " · " + t.stale : ""} · <span className="lg-num">{cs.id}</span>
                    </p>
                    {cs.submitted && (
                      <p className="m-0 mt-1 flex flex-wrap items-center gap-1.5 text-[12px] text-accent">
                        <Dot tone="accent" live /> {t.submittedBy(authorLabel(m, cs.submitted.author.kind))}
                        {cs.submitted.message ? " · " + cs.submitted.message : ""}
                      </p>
                    )}
                  </div>
                  <div className="flex gap-1.5">
                    <button
                      type="button"
                      className="lg-btn"
                      data-size="sm"
                      data-variant="ghost"
                      onClick={() =>
                        api.diff(cs.id).then(
                          (d) => setDiffs((x) => ({ ...x, [cs.id]: d })),
                          (err: unknown) => setDiffs((x) => ({ ...x, [cs.id]: errorMessage(err) })),
                        )
                      }
                    >
                      {t.diff}
                    </button>
                    <button
                      type="button"
                      className="lg-btn"
                      data-size="sm"
                      data-variant="ghost"
                      disabled={busy === cs.id}
                      onClick={() => setDiscarding(cs.id)}
                    >
                      {cs.submitted ? t.reject : t.discard}
                    </button>
                    <button
                      type="button"
                      className="lg-btn"
                      data-size="sm"
                      data-variant="primary"
                      disabled={busy === cs.id}
                      onClick={() =>
                        void act(
                          cs.id,
                          () => api.commit(cs.id, { rebase: cs.stale }),
                          (r) => {
                            const o = r as { committed: boolean; revision: number; sessions_switching: number; awaiting_review?: boolean };
                            if (o.awaiting_review) return t.awaiting;
                            return o.committed ? t.committed(o.revision, o.sessions_switching) : t.nothing;
                          },
                        )
                      }
                    >
                      {cs.submitted ? t.approve : t.commit}
                    </button>
                  </div>
                </div>
                {diff && <div className="mt-2">{typeof diff === "string" ? <Note tone="err">{diff}</Note> : <DraftDiffView diff={diff} />}</div>}
                {notes[cs.id] && <p className="m-0 mt-2 text-[12.5px] text-fg-2">{notes[cs.id]}</p>}
              </li>
            );
          })}
        </ul>
      )}
      <ConfirmDialog
        open={discarding !== null}
        onOpenChange={(o) => !o && setDiscarding(null)}
        title={t.discard}
        body={t.discardConfirm}
        action={t.discard}
        onConfirm={() => {
          const id = discarding;
          if (id) void act(id, () => api.discard(id));
        }}
      />
    </Sheet>
  );
}
