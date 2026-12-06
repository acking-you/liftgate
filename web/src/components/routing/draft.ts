import { useCallback, useEffect, useRef, useState } from "react";
import { errorMessage } from "@/lib/api";
import { RoutingError, type RoutingApi } from "@/lib/routing";
import type { Apply, ChangesetSummary, ChangesetView, CommitOutcome, Op, OpEffectView, Scope } from "@/types/routing";

const sameScope = (a: Scope, b: Scope): boolean =>
  a === b || (typeof a === "object" && typeof b === "object" && a.session === b.session);

export interface Draft {
  /** The open changeset, once an edit opened one. */
  view: ChangesetView | null;
  busy: boolean;
  error: string | null;
  /** A refusal's code (`conflict`, `invalid_draft`, …) and envelope. */
  refusal: RoutingError | null;
  /** What the last batch of edits did besides the obvious (settings it dropped, …). */
  lastEffects: OpEffectView[];
  /** Applies `ops`, opening the changeset first; whether they applied. */
  edit: (ops: Op[]) => Promise<boolean>;
  undo: () => Promise<void>;
  redo: () => Promise<void>;
  discard: () => Promise<void>;
  commit: (opts: { message?: string; apply?: Apply; rebase?: boolean }) => Promise<CommitOutcome | null>;
  /** Picks up an open changeset (after a reload or one the CLI or an agent opened). */
  adopt: (id: string) => Promise<void>;
  clearError: () => void;
}

/**
 * The dashboard's draft for `scope`: edits open a changeset on first use, nothing takes effect
 * until `commit`. `open` lists the changesets already open, so a reload picks the draft up again.
 */
export function useDraft(api: RoutingApi | null, scope: Scope | null, open: readonly ChangesetSummary[] | undefined, onChange?: () => void): Draft {
  const [view, setView] = useState<ChangesetView | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refusal, setRefusal] = useState<RoutingError | null>(null);
  const [lastEffects, setLastEffects] = useState<OpEffectView[]>([]);
  const scopeKey = scope === null ? "" : typeof scope === "string" ? scope : `session:${scope.session}`;
  const adopted = useRef<string | null>(null);

  // A reload, or a changeset of this scope opened by the dashboard before: pick it up.
  useEffect(() => {
    if (!api || !scope || view || !open) return;
    const mine = open
      .filter((c) => sameScope(c.scope, scope) && c.author.kind === "dashboard")
      .sort((a, b) => b.updated_ms - a.updated_ms)[0];
    if (!mine || adopted.current === mine.id) return;
    adopted.current = mine.id;
    api.changeset(mine.id).then(setView, () => undefined);
  }, [api, scopeKey, open, view]);

  // Another scope: start over.
  useEffect(() => {
    setView(null);
    adopted.current = null;
  }, [scopeKey]);

  const run = useCallback(
    async <T,>(work: () => Promise<T>): Promise<T | null> => {
      setBusy(true);
      setError(null);
      setRefusal(null);
      try {
        return await work();
      } catch (err) {
        if (err instanceof RoutingError) setRefusal(err);
        setError(errorMessage(err));
        return null;
      } finally {
        setBusy(false);
      }
    },
    [],
  );

  const edit = useCallback(
    async (ops: Op[]): Promise<boolean> => {
      if (!api || !scope || ops.length === 0) return false;
      let reloaded: ChangesetView | null = null;
      const next = await run(async () => {
        const current = view ?? (await api.open(scope));
        try {
          // Only on the version shown: an edit from elsewhere (an agent, the CLI) is not
          // overwritten unseen.
          return await api.apply(current.id, ops, view ? view.version : undefined);
        } catch (err) {
          if (err instanceof RoutingError && err.code === "precondition_failed") {
            reloaded = await api.changeset(current.id);
          }
          throw err;
        }
      });
      if (reloaded) setView(reloaded);
      if (next) {
        setView(next);
        setLastEffects(next.effects ?? []);
        onChange?.();
      }
      return next !== null;
    },
    [api, scopeKey, view, run, onChange],
  );

  const step = useCallback(
    async (which: "undo" | "redo") => {
      if (!api || !view) return;
      const next = await run(() => (which === "undo" ? api.undo(view.id) : api.redo(view.id)));
      if (next) setView(next);
    },
    [api, view, run],
  );

  const discard = useCallback(async () => {
    if (!api || !view) return;
    await run(() => api.discard(view.id));
    setView(null);
    onChange?.();
  }, [api, view, run, onChange]);

  const commit = useCallback(
    async (opts: { message?: string; apply?: Apply; rebase?: boolean }) => {
      if (!api || !view) return null;
      const outcome = await run(() => api.commit(view.id, opts));
      if (outcome) {
        setView(null);
        onChange?.();
      }
      return outcome;
    },
    [api, view, run, onChange],
  );

  const adopt = useCallback(
    async (id: string) => {
      if (!api) return;
      const next = await run(() => api.changeset(id));
      if (next) setView(next);
    },
    [api, run],
  );

  return {
    view,
    busy,
    error,
    refusal,
    lastEffects,
    edit,
    undo: () => step("undo"),
    redo: () => step("redo"),
    discard,
    commit,
    adopt,
    clearError: () => {
      setError(null);
      setRefusal(null);
    },
  };
}
