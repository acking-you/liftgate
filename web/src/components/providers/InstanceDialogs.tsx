import type * as React from "react";
import { useEffect, useRef, useState } from "react";
import { CircleAlert, GitFork, Link2, LogIn, Trash2 } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { Button, Field, Note } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { ApiError, errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { PROVIDER_ID_PATTERN, driverLabel } from "@/lib/provider";
import type { ProviderDriverKind, ProviderTelemetrySummary, RemovedStateDir } from "@/types/telemetry";
import { removalPlan } from "./model";
import { SignInProgress, isFinalLogin, useLoginStatus } from "./SignInProgress";

type Step = { kind: "form" } | { kind: "session"; session: string } | { kind: "host"; command: string };

/**
 * One request at a time from a dialog: `busy` while it runs, and its `error`. Each opening and
 * closing (`openKey`) starts a new round; a request from an earlier one reports nothing and hands
 * its result to `stale` instead. `failed` may take an error on itself.
 */
function useDialogRequest(openKey: unknown) {
  const round = useRef(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    round.current += 1;
    setBusy(false);
    setError(null);
  }, [openKey]);
  const run = async <T,>(
    request: () => Promise<T>,
    done: (value: T) => void,
    { stale, failed }: { stale?: (value: T) => void; failed?: (e: unknown) => boolean } = {},
  ): Promise<void> => {
    const mine = round.current;
    setBusy(true);
    setError(null);
    try {
      const value = await request();
      if (round.current === mine) done(value);
      else stale?.(value);
    } catch (e) {
      if (round.current === mine && !failed?.(e)) setError(errorMessage(e));
    } finally {
      if (round.current === mine) setBusy(false);
    }
  };
  return { busy, error, setError, run };
}

/**
 * Signs in a new instance of a CLI driver: the gateway opens `lg provider login` in a terminal,
 * which creates the instance only once its own sign-in succeeds, then tests it and disables it
 * when the test fails. The dialog follows that run; without a terminal it shows the command to
 * run on the gateway host.
 */
export function NewInstanceDialog({
  driver,
  onClose,
  onCreated,
}: {
  driver: ProviderDriverKind | null;
  onClose: () => void;
  onCreated: (id: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const [id, setId] = useState("");
  const [suggested, setSuggested] = useState("");
  const touched = useRef(false);
  const { busy, error, setError, run } = useDialogRequest(driver);
  const [step, setStep] = useState<Step>({ kind: "form" });
  const status = useLoginStatus(step.kind === "session" ? step.session : null);
  const announced = useRef<string | null>(null);

  useEffect(() => {
    if (!driver) return;
    let cancelled = false;
    touched.current = false;
    announced.current = null;
    setId("");
    setSuggested("");
    setStep({ kind: "form" });
    client
      .providerTemplates()
      .then(({ templates }) => {
        const next = templates.find((x) => x.driver === driver)?.suggested_id ?? "";
        if (cancelled) return;
        setSuggested(next);
        if (!touched.current && next) setId(next);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [driver, client]);

  // The instance exists once its sign-in succeeds, whether or not its test then passes.
  useEffect(() => {
    if (!status || announced.current === status.provider_id) return;
    if (status.state === "ready" || status.state === "saved_unverified" || status.state === "verified_reload_unconfirmed" || status.state === "disabled") {
      announced.current = status.provider_id;
      onCreated(status.provider_id);
    }
  }, [status, onCreated]);

  const submit = async (): Promise<void> => {
    if (!driver || busy) return;
    const wanted = id.trim();
    if (wanted && !PROVIDER_ID_PATTERN.test(wanted)) {
      setError(t.editor.invalidId);
      return;
    }
    await run(
      () => client.startLogin({ driver, provider_id: wanted || undefined }),
      (started) => setStep({ kind: "session", session: started.session }),
      {
        // Closed meanwhile: nothing would follow this sign-in, so it does not go on.
        stale: (started) => void client.cancelLogin(started.session).catch(() => {}),
        // Without a terminal on the gateway host, the command to run there.
        failed: (e) => {
          if (!(e instanceof ApiError && e.status === 422)) return false;
          setStep({ kind: "host", command: `lg provider login ${wanted || suggested || "<id>"} --driver ${driver}` });
          return true;
        },
      },
    );
  };

  const running = step.kind === "session" && !(status && isFinalLogin(status.state));
  const cancel = (): void => {
    if (step.kind === "session" && running) void client.cancelLogin(step.session).catch(() => {});
    onClose();
  };
  return (
    <Modal
      open={driver !== null}
      onOpenChange={(open) => !open && cancel()}
      title={driver ? t.addInstance.title(driverLabel(driver)) : ""}
      className="max-w-[520px]"
    >
      {driver && step.kind === "session" && (
        <div className="mt-4 flex flex-col gap-4">
          <SignInProgress status={status} />
          <div className="flex justify-end gap-2">
            {running ? (
              <Button variant="ghost" onClick={cancel}>
                {t.signIn.cancel}
              </Button>
            ) : (
              <Button variant="primary" onClick={onClose}>
                {t.addInstance.done}
              </Button>
            )}
          </div>
        </div>
      )}
      {driver && step.kind === "host" && (
        <div className="mt-4 flex flex-col gap-3">
          <p className="lg-hint m-0">{t.addInstance.runOnHost}</p>
          <div className="flex min-w-0 items-center gap-2 rounded-lg border border-line py-1 pr-1 pl-3">
            <code className="lg-num min-w-0 flex-1 truncate text-[12px]">{step.command}</code>
            <CopyButton value={step.command} title={step.command} />
          </div>
          <div className="flex justify-end">
            <Button variant="primary" onClick={onClose}>
              {t.addInstance.done}
            </Button>
          </div>
        </div>
      )}
      {driver && step.kind === "form" && (
        <form
          className="mt-4 flex flex-col gap-4"
          onSubmit={(ev) => {
            ev.preventDefault();
            void submit();
          }}
        >
          <div className="flex items-start gap-3 rounded-lg bg-sunken p-3">
            <ProviderLogo provider={{ id: driver, driver }} size={24} />
            <p className="m-0 text-[12.5px] text-fg-2">{t.addInstance.body}</p>
          </div>
          <Field label={t.addInstance.id} htmlFor="lg-new-instance-id" hint={t.editor.idHint}>
            <input
              id="lg-new-instance-id"
              className="lg-input lg-num w-full"
              value={id}
              autoComplete="off"
              onChange={(ev) => {
                touched.current = true;
                setId(ev.target.value.toLowerCase());
              }}
            />
          </Field>
          <p className="lg-hint m-0 flex items-center gap-1.5">
            <GitFork className="size-3.5 shrink-0" aria-hidden="true" />
            {t.addInstance.forkTip}
          </p>
          {error && (
            <Note tone="err" icon={<CircleAlert />}>
              {error}
            </Note>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t.editor.cancel}
            </Button>
            <Button type="submit" variant="primary" disabled={busy}>
              <LogIn />
              {t.addInstance.create}
            </Button>
          </div>
        </form>
      )}
    </Modal>
  );
}

/** Copies an instance under a new ID that signs in to the same account. */
export function ForkDialog({
  source,
  onClose,
  onForked,
}: {
  source: ProviderTelemetrySummary | null;
  onClose: () => void;
  onForked: (source: string, id: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const sourceId = source?.id ?? null;
  const { busy, error, setError, run } = useDialogRequest(sourceId);

  useEffect(() => {
    setId("");
    setName("");
  }, [sourceId]);

  const submit = async (): Promise<void> => {
    if (!sourceId || busy) return;
    const wanted = id.trim();
    if (wanted && !PROVIDER_ID_PATTERN.test(wanted)) {
      setError(t.editor.invalidId);
      return;
    }
    // Without an ID the gateway picks the first free `<source>-fork`, `<source>-fork-2`, …
    const fork: { new_id?: string; display_name?: string } = {};
    if (wanted) fork.new_id = wanted;
    if (name.trim()) fork.display_name = name.trim();
    await run(
      () => client.forkProvider(sourceId, fork),
      ({ provider_id }) => {
        onForked(sourceId, provider_id);
        onClose();
      },
    );
  };

  return (
    <Modal
      open={source !== null}
      onOpenChange={(open) => !open && onClose()}
      title={sourceId ? t.fork.title(sourceId) : ""}
      className="max-w-[520px]"
    >
      {source && (
        <form
          className="mt-4 flex flex-col gap-4"
          onSubmit={(ev) => {
            ev.preventDefault();
            void submit();
          }}
        >
          <div className="flex items-start gap-3 rounded-lg bg-sunken p-3">
            <Link2 className="mt-0.5 size-4 shrink-0 text-fg-3" aria-hidden="true" />
            <p className="m-0 text-[12.5px] text-fg-2">{t.fork.body(source.id)}</p>
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <Field label={t.fork.id} htmlFor="lg-fork-id">
              <input
                id="lg-fork-id"
                className="lg-input lg-num w-full"
                value={id}
                placeholder={`${source.id}-fork`}
                autoComplete="off"
                onChange={(ev) => setId(ev.target.value.toLowerCase())}
              />
            </Field>
            <Field label={t.fork.name} htmlFor="lg-fork-name">
              <input
                id="lg-fork-name"
                className="lg-input w-full"
                value={name}
                autoComplete="off"
                onChange={(ev) => setName(ev.target.value)}
              />
            </Field>
          </div>
          {error && (
            <Note tone="err" icon={<CircleAlert />}>
              {error}
            </Note>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t.editor.cancel}
            </Button>
            <Button type="submit" variant="primary" disabled={busy}>
              <GitFork />
              {t.fork.submit}
            </Button>
          </div>
        </form>
      )}
    </Modal>
  );
}

/**
 * Asks before deleting an instance, listing what goes with it (its own sign-in directory, its
 * stored key) and what stays (instances on the same account, the local CLI's own sign-in). The
 * gateway deletes only the instance's own directory, once its backend has stopped.
 */
export function DeleteInstanceDialog({
  target,
  onClose,
  onDeleted,
}: {
  target: ProviderTelemetrySummary | null;
  onClose: () => void;
  /** `dir`: what the gateway did with the directory it signed in with. */
  onDeleted: (p: ProviderTelemetrySummary, dir: RemovedStateDir | null | undefined) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers.removeDialog;
  const id = target?.id ?? null;
  const { busy, error, run } = useDialogRequest(id);

  const confirm = async (): Promise<void> => {
    if (!target || busy) return;
    await run(
      () => client.removeProvider(target.id, true),
      (result) => {
        onDeleted(target, result.state_dir);
        onClose();
      },
    );
  };

  const plan = target ? removalPlan(target) : null;
  const path = (label: string, dir: string) => (
    <span className="flex min-w-0 flex-col">
      {label}
      <code className="lg-num truncate text-[12px] text-fg-3" title={dir}>
        {dir}
      </code>
    </span>
  );
  return (
    <Modal
      open={target !== null}
      onOpenChange={(open) => !open && !busy && onClose()}
      title={id ? t.title(id) : ""}
      className="max-w-[480px]"
    >
      {target && plan && (
        <div className="mt-4 flex flex-col gap-4">
          <dl className="m-0 grid grid-cols-[auto_minmax(0,1fr)] gap-x-5 gap-y-3 rounded-lg border border-line p-3 text-[12.5px]">
            <dt className="text-fg-3">{t.gone}</dt>
            <dd className="m-0 flex min-w-0 flex-col gap-1.5 text-fg">
              <span>{t.config}</span>
              {plan.ownDir && path(t.signIn, plan.ownDir)}
              {plan.storedKey && <span>{t.key}</span>}
            </dd>
            <dt className="text-fg-3">{t.kept}</dt>
            <dd className="m-0 flex min-w-0 flex-col gap-1.5 text-fg-2">
              {plan.shared.length > 0 && <span>{t.shared(plan.shared.join(", "))}</span>}
              {plan.customDir && path(t.customDir, plan.customDir)}
              <span>{plan.cli ? t.own(plan.cli) : t.others}</span>
            </dd>
          </dl>
          <p className="lg-hint m-0">{t.clients(target.id)}</p>
          {error && (
            <Note tone="err" icon={<CircleAlert />}>
              {error}
            </Note>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" disabled={busy} onClick={onClose}>
              {m.providers.editor.cancel}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void confirm()}>
              <Trash2 />
              {busy ? t.deleting : t.confirm}
            </Button>
          </div>
        </div>
      )}
    </Modal>
  );
}
