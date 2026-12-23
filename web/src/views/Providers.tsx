import type * as React from "react";
import { useEffect, useMemo, useRef, useState } from "react";
import { CircleAlert, CircleCheck } from "lucide-react";
import { type EditorTarget, ProviderEditor } from "@/components/ProviderEditor";
import { AddProviderSheet } from "@/components/providers/AddProviderSheet";
import {
  DeleteInstanceDialog,
  ForkDialog,
  type SignInDialogTarget,
  WebSignInDialog,
} from "@/components/providers/InstanceDialogs";
import { InstanceFlow } from "@/components/providers/InstanceFlow";
import { InstancePanel } from "@/components/providers/InstancePanel";
import { LoginMetricsSheet } from "@/components/providers/LoginMetricsPanel";
import {
  type Lane,
  clientsByProvider,
  laneOf,
  leadInstance,
  liveRequests,
  signsInWithCli,
  traffic,
} from "@/components/providers/model";
import { Button, Card, EmptyState, Note } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { isBuiltinProvider, providerLoginCommand, providerReadiness, sortProviders } from "@/lib/provider";
import type { ProviderTelemetrySummary, RemovedStateDir } from "@/types/telemetry";

type Flash = { tone: "ok" | "err"; text: string; undoTo?: string };

export function ProvidersView({
  selectedId,
  open,
  close,
  openTask,
}: {
  /** Instance named in the URL (`#/providers/<id>`); it is selected in the flow. */
  selectedId: string | null;
  open: (id: string) => void;
  close: () => void;
  /** Opens a gateway task in the Overview (a model test's turn). */
  openTask: (taskId: string) => void;
}): React.JSX.Element {
  const { client, snapshot, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const [flash, setFlash] = useState<Flash | null>(null);
  const [busy, setBusy] = useState(false);
  const [editor, setEditor] = useState<EditorTarget | null>(null);
  const [adding, setAdding] = useState(false);
  const [signInTarget, setSignInTarget] = useState<SignInDialogTarget | null>(null);
  /** Counts finished sign-ins, so that what an instance's own sign-ins decide is read again. */
  const [signIns, setSignIns] = useState(0);
  const [metricsOpen, setMetricsOpen] = useState(false);
  const [forking, setForking] = useState<ProviderTelemetrySummary | null>(null);
  const [deleting, setDeleting] = useState<ProviderTelemetrySummary | null>(null);
  // The tab picked last; an instance in the URL decides instead, so it only matters without one.
  const [picked, setPicked] = useState<Lane | null>(null);
  const flashTimer = useRef<number | null>(null);
  const mounted = useRef(true);

  const providers = useMemo(() => sortProviders(snapshot?.providers ?? []), [snapshot?.providers]);
  const routed = useMemo(
    () => traffic(snapshot?.active_tasks ?? [], snapshot?.recent_tasks ?? []),
    [snapshot?.active_tasks, snapshot?.recent_tasks],
  );
  const live = useMemo(() => liveRequests(routed), [routed]);
  const clients = useMemo(() => clientsByProvider(routed), [routed]);
  const active = providers.find((p) => p.active) ?? null;
  const selected = selectedId ? providers.find((p) => p.id === selectedId) : undefined;
  const fallback = active ?? providers[0];
  const lane: Lane | undefined = selected ? laneOf(selected) : (picked ?? (fallback ? laneOf(fallback) : undefined));
  // Without an instance in the URL, the lane's default (or first) instance is shown.
  const shown = selected ?? (selectedId || !lane ? undefined : leadInstance(providers, lane));

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (flashTimer.current !== null) window.clearTimeout(flashTimer.current);
    };
  }, []);

  const showFlash = (next: Flash): void => {
    setFlash(next);
    if (flashTimer.current !== null) window.clearTimeout(flashTimer.current);
    flashTimer.current = window.setTimeout(() => setFlash(null), next.undoTo ? 9000 : 5000);
  };

  /** Runs one change at a time, then refreshes and reports it. */
  const run = (action: () => Promise<string>, undoTo?: string): void => {
    if (busy) return;
    setBusy(true);
    action()
      .then((text) => {
        void refresh();
        showFlash({ tone: "ok", text, undoTo });
      })
      .catch((err: unknown) => showFlash({ tone: "err", text: t.failed(errorMessage(err)) }))
      .finally(() => setBusy(false));
  };

  /**
   * Selects `id` once the snapshot lists it, so a new instance is never reported missing, unless
   * the person has left this view meanwhile.
   */
  const reveal = (id: string): void => {
    void refresh().finally(() => {
      if (mounted.current) open(id);
    });
  };

  const makeDefault = (id: string, undoTo?: string) =>
    run(() => client.setActiveProvider(id).then(() => t.switched(id)), undoTo);
  // A CLI instance signs in to a new account; an API instance gets its own key, at the vendor's
  // endpoint or a URL of the person's choosing.
  const addInstance = (next: Lane): void => {
    if (next === "custom") setEditor({ kind: "new", initialDriver: "openai_responses", customEndpoint: true });
    else if (signsInWithCli(next)) setSignInTarget({ kind: "new", driver: next });
    else setEditor({ kind: "new", initialDriver: next });
  };
  /** What the gateway did with a deleted instance's sign-in directory, as a flash. */
  const deletedNotice = (id: string, dir: RemovedStateDir | null | undefined): Flash => {
    const w = t.removedWith;
    if (!dir) return { tone: "ok", text: t.removed(id) };
    switch (dir.outcome) {
      case "deleted":
        return { tone: "ok", text: w.deleted(id) };
      case "shared":
        return { tone: "ok", text: w.shared(id, dir.shared_with ?? "") };
      case "custom":
        return { tone: "ok", text: w.custom(id, dir.path ?? "") };
      case "kept":
        return { tone: "ok", text: w.kept(id, dir.path ?? "") };
      default:
        return { tone: "err", text: w.failed(id, dir.path ?? "") };
    }
  };

  if (!snapshot || providers.length === 0 || !lane) {
    return (
      <Card>
        <EmptyState title={m.shell.views.providers} hint={t.noProviders} />
      </Card>
    );
  }

  const usage = new Map((snapshot.usage?.by_provider ?? []).map((u) => [u.provider_id, u]));
  const editing = editor?.kind === "edit" ? providers.find((p) => p.id === editor.id) : undefined;
  // Built-in instances are reset to their defaults rather than deleted; never the default one.
  const reset =
    editing && !editing.active && isBuiltinProvider(editing)
      ? () => {
          const { id } = editing;
          setEditor(null);
          run(() => client.removeProvider(id).then(() => t.resetDone(id)));
        }
      : null;

  return (
    <>
      {flash && (
        <Note tone={flash.tone} icon={flash.tone === "ok" ? <CircleCheck /> : <CircleAlert />}>
          <span className="inline-flex flex-wrap items-center gap-2 [overflow-wrap:anywhere]">
            {flash.text}
            {flash.undoTo && (
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => flash.undoTo && makeDefault(flash.undoTo)}>
                {t.undo}
              </Button>
            )}
          </span>
        </Note>
      )}
      {active && providerReadiness(active) !== "ready" && (
        <Note tone="warn" icon={<CircleAlert />}>
          <span className="[overflow-wrap:anywhere]">
            {t.defaultNotReady(
              active.id,
              <code>
                {providerReadiness(active) === "disabled" ? `lg provider enable ${active.id}` : providerLoginCommand(active)}
              </code>,
            )}
          </span>
        </Note>
      )}
      {selectedId && !selected && (
        <Note tone="warn" icon={<CircleAlert />}>
          {t.instanceUnavailable(selectedId)} · {t.selectExisting}
        </Note>
      )}

      <InstanceFlow
        providers={providers}
        lane={lane}
        selectedId={shown?.id ?? null}
        live={live}
        busy={busy}
        onLane={(next) => {
          setPicked(next);
          const lead = leadInstance(providers, next);
          if (lead) open(lead.id);
          else close();
        }}
        onSelect={open}
        onAdd={addInstance}
        onAddProvider={() => setAdding(true)}
        onOpenLoginMetrics={() => setMetricsOpen(true)}
      />
      {shown && (
        <InstancePanel
          key={shown.id}
          p={shown}
          origin={client.origin}
          busy={busy}
          signIns={signIns}
          usage={usage.get(shown.id)}
          clients={clients.get(shown.id) ?? []}
          onMakeDefault={() => makeDefault(shown.id, active?.id)}
          onSignIn={(initialUpstream) =>
            setSignInTarget({ kind: "existing", provider: shown, initialUpstream })
          }
          onDisconnect={() => run(() => client.unpairBrowser().then(() => t.browser.disconnected))}
          onEdit={() => setEditor({ kind: "edit", id: shown.id })}
          onFork={() => setForking(shown)}
          onDelete={() => setDeleting(shown)}
          onOpenTask={openTask}
          onToggle={(enabled) => run(() => client.setProviderEnabled(shown.id, enabled).then(() => t.saved(shown.id)))}
        />
      )}

      <AddProviderSheet
        open={adding}
        onOpenChange={setAdding}
        providers={providers}
        busy={busy}
        onPick={(kind) => {
          setAdding(false);
          addInstance(kind);
        }}
        onCustom={() => {
          setAdding(false);
          addInstance("custom");
        }}
      />
      <WebSignInDialog
        target={signInTarget}
        onClose={() => setSignInTarget(null)}
        onCompleted={(id) => {
          setSignIns((n) => n + 1);
          reveal(id);
        }}
        onSwitchToOmp={() => {
          const builtInOmp = providers.find((p) => p.driver === "omp_rpc" && p.id === "omp");
          if (signInTarget?.kind === "existing" && builtInOmp) {
            setSignInTarget({ kind: "existing", provider: builtInOmp, initialUpstream: "google-ai-ultra" });
          } else {
            setSignInTarget({ kind: "new", driver: "omp_rpc" });
          }
        }}
      />
      <LoginMetricsSheet open={metricsOpen} onOpenChange={setMetricsOpen} />
      <ForkDialog
        source={forking}
        onClose={() => setForking(null)}
        onForked={(source, id) => {
          reveal(id);
          showFlash({ tone: "ok", text: t.fork.done(source, id) });
        }}
      />
      <DeleteInstanceDialog
        target={deleting}
        onClose={() => setDeleting(null)}
        onDeleted={(p, dir) => {
          // Stay on its tab, which then opens on another of its instances, if any.
          setPicked(laneOf(p));
          close();
          void refresh();
          showFlash(deletedNotice(p.id, dir));
        }}
      />
      <ProviderEditor
        target={editor}
        reset={reset}
        onClose={() => setEditor(null)}
        onSaved={(id, failed, disabled) => {
          reveal(id);
          const tested = disabled ? t.editor.testedDisabled : t.editor.testedEnabled;
          showFlash(failed ? { tone: "err", text: tested(id, failed) } : { tone: "ok", text: t.saved(id) });
        }}
      />
    </>
  );
}
