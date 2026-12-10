import type * as React from "react";
import { useEffect, useRef, useState } from "react";
import { CircleAlert, GitFork, KeyRound, Link2, LogIn, Trash2 } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { Button, Field, Note } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { ApiError, errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { PROVIDER_ID_PATTERN, driverLabel, loginCommand } from "@/lib/provider";
import { cn } from "@/lib/utils";
import type {
  LoginMethodKind,
  PiAuthProviderEntry,
  ProviderDriverKind,
  ProviderTelemetrySummary,
  RemovedStateDir,
} from "@/types/telemetry";
import { FALLBACK_PI_PROVIDERS, PiProviderPicker } from "./PiProviderPicker";
import { removalPlan } from "./model";
import { SignInProgress, isFinalLogin, useLoginStatus } from "./SignInProgress";

export type SignInDialogTarget =
  | { kind: "new"; driver: ProviderDriverKind }
  | { kind: "existing"; provider: ProviderTelemetrySummary; initialUpstream?: string };

type Step = { kind: "form" } | { kind: "session"; session: string } | { kind: "host"; command: string };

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

function defaultEnvForDriver(driver: ProviderDriverKind): string {
  switch (driver) {
    case "openai_responses":
    case "codex_app_server":
      return "OPENAI_API_KEY";
    case "anthropic_messages":
      return "ANTHROPIC_API_KEY";
    case "google_gemini":
      return "GEMINI_API_KEY";
    case "grok_acp":
      return "XAI_API_KEY";
    default:
      return "";
  }
}

/**
 * Zero-terminal Web UI sign-in modal for both creating a new instance and signing in / updating
 * credentials on an existing instance across every provider driver (including Pi's 44+ login methods).
 */
export function WebSignInDialog({
  target,
  onClose,
  onCompleted,
}: {
  target: SignInDialogTarget | null;
  onClose: () => void;
  onCompleted: (id: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const driver: ProviderDriverKind | null = target
    ? target.kind === "new"
      ? target.driver
      : target.provider.driver
    : null;
  const isNew = target?.kind === "new";
  const existingId = target?.kind === "existing" ? target.provider.id : null;
  const openKey = target ? (target.kind === "new" ? `new:${target.driver}` : `ex:${target.provider.id}`) : null;

  const [id, setId] = useState("");
  const [suggested, setSuggested] = useState("");
  const touched = useRef(false);
  const { busy, error, setError, run } = useDialogRequest(openKey);
  const [step, setStep] = useState<Step>({ kind: "form" });
  const status = useLoginStatus(step.kind === "session" ? step.session : null);
  const announced = useRef<string | null>(null);

  const [method, setMethod] = useState<LoginMethodKind>("cli_oauth");
  const [upstreamProvider, setUpstreamProvider] = useState<string>("google-ai-ultra");
  const [apiKey, setApiKey] = useState("");
  const [envVar, setEnvVar] = useState("");

  const [piProviders, setPiProviders] = useState<readonly PiAuthProviderEntry[]>(FALLBACK_PI_PROVIDERS);
  const [piConnected, setPiConnected] = useState<readonly string[]>([]);
  const [piInstalled, setPiInstalled] = useState(true);

  useEffect(() => {
    if (!target || !driver) return;
    let cancelled = false;
    touched.current = false;
    announced.current = null;
    setStep({ kind: "form" });
    setApiKey("");
    setEnvVar(defaultEnvForDriver(driver));

    const isHttp =
      driver === "openai_responses" || driver === "anthropic_messages" || driver === "google_gemini";
    if (isHttp) {
      setMethod("api_key");
      setUpstreamProvider("");
    } else if (driver === "pi_rpc") {
      setMethod("cli_oauth");
      setUpstreamProvider(
        target.kind === "existing" && target.initialUpstream ? target.initialUpstream : "google-ai-ultra",
      );
      client
        .piCatalog(existingId ?? undefined)
        .then((res) => {
          if (cancelled) return;
          if (res.providers.length > 0) setPiProviders(res.providers);
          setPiConnected(res.connected_providers);
          setPiInstalled(res.pi_installed);
        })
        .catch(() => {});
    } else if (driver === "grok_acp") {
      const usesKey = target.kind === "existing" && target.provider.auth_source !== "cli/none";
      setMethod(usesKey ? "api_key" : "cli_oauth");
      setUpstreamProvider("grok");
    } else if (driver === "codex_app_server") {
      const usesKey = target.kind === "existing" && target.provider.auth_source !== "cli/none";
      setMethod(usesKey ? "api_key" : "cli_oauth");
      setUpstreamProvider("");
    } else {
      setMethod("cli_oauth");
      setUpstreamProvider("");
    }

    if (target.kind === "new") {
      setId("");
      setSuggested("");
      client
        .providerTemplates()
        .then(({ templates }) => {
          const next = templates.find((x) => x.driver === driver)?.suggested_id ?? "";
          if (cancelled) return;
          setSuggested(next);
          if (!touched.current && next) setId(next);
        })
        .catch(() => {});
    } else {
      setId(target.provider.id);
      setSuggested(target.provider.id);
    }

    return () => {
      cancelled = true;
    };
  }, [openKey, driver, existingId, client]);

  useEffect(() => {
    if (!status || announced.current === status.provider_id) return;
    if (status.state === "ready" || status.state === "saved_unverified" || status.state === "disabled") {
      announced.current = status.provider_id;
      onCompleted(status.provider_id);
    }
  }, [status, onCompleted]);

  const submit = async (): Promise<void> => {
    if (!driver || !target || busy) return;
    const wanted = isNew ? id.trim() : target.provider.id;
    if (isNew && wanted && !PROVIDER_ID_PATTERN.test(wanted)) {
      setError(t.editor.invalidId);
      return;
    }
    if (method === "env_var" && !envVar.trim()) {
      setError(t.editor.needKey);
      return;
    }
    await run(
      () =>
        client.startLogin({
          driver: isNew ? driver : undefined,
          provider_id: wanted || undefined,
          method,
          upstream_provider:
            driver === "pi_rpc" || (driver === "grok_acp" && method === "cli_oauth")
              ? upstreamProvider || undefined
              : undefined,
          api_key: method === "api_key" && apiKey.trim() ? apiKey.trim() : undefined,
          env_var: method === "env_var" && envVar.trim() ? envVar.trim() : undefined,
        }),
      (started) => setStep({ kind: "session", session: started.session }),
      {
        stale: (started) => void client.cancelLogin(started.session).catch(() => {}),
        failed: (e) => {
          if (!(e instanceof ApiError && e.status === 422)) return false;
          const fallbackId = wanted || suggested || "<id>";
          const cmd = isNew
            ? `lg provider login ${fallbackId} --driver ${driver}${driver === "pi_rpc" ? ` --pi-provider ${upstreamProvider}` : ""}`
            : loginCommand(fallbackId, driver, method !== "api_key");
          setStep({ kind: "host", command: cmd });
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

  const isHttp =
    driver === "openai_responses" || driver === "anthropic_messages" || driver === "google_gemini";
  const title = !target || !driver
    ? ""
    : target.kind === "new"
      ? t.addInstance.title(driverLabel(driver))
      : t.addInstance.signInTitle(target.provider.id);

  return (
    <Modal
      open={target !== null}
      onOpenChange={(open) => !open && cancel()}
      title={title}
      className={driver === "pi_rpc" ? "max-w-[680px]" : "max-w-[540px]"}
    >
      {driver && step.kind === "session" && (
        <div className="mt-4 flex flex-col gap-4">
          <SignInProgress status={status} session={step.session} />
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
            <ProviderLogo provider={{ id: existingId ?? driver, driver }} size={24} />
            <p className="m-0 text-[12.5px] text-fg-2">{t.addInstance.body}</p>
          </div>

          {isNew && (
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
          )}

          {/* Pi 44+ Auth Provider & Subscription Picker */}
          {driver === "pi_rpc" && (
            <PiProviderPicker
              providers={piProviders}
              connectedProviders={piConnected}
              piInstalled={piInstalled}
              selectedId={upstreamProvider}
              method={method}
              onSelectProvider={(nextId, defaultMethod) => {
                setUpstreamProvider(nextId);
                setMethod(defaultMethod);
              }}
              onChangeMethod={setMethod}
            />
          )}

          {/* Codex Method Selector */}
          {driver === "codex_app_server" && (
            <Field label={t.addInstance.methodLabel} htmlFor="lg-method-codex">
              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                {(
                  [
                    ["cli_oauth", t.addInstance.methods.cli_oauth],
                    ["cli_device_code", t.addInstance.methods.cli_device_code],
                    ...(!isNew
                      ? ([
                          ["api_key", t.addInstance.methods.api_key],
                          ["env_var", t.addInstance.methods.env_var],
                        ] as const)
                      : []),
                  ] as const
                ).map(([mk, label]) => (
                  <button
                    key={mk}
                    type="button"
                    onClick={() => setMethod(mk)}
                    className={cn(
                      "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
                      method === mk
                        ? "border-accent-solid bg-accent-soft text-accent"
                        : "border-line bg-surface text-fg-2 hover:border-line-strong",
                    )}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </Field>
          )}

          {/* Grok Method Selector */}
          {driver === "grok_acp" && (
            <Field label={t.addInstance.methodLabel} htmlFor="lg-method-grok">
              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                <button
                  type="button"
                  onClick={() => {
                    setMethod("cli_oauth");
                    setUpstreamProvider("grok");
                  }}
                  className={cn(
                    "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
                    method === "cli_oauth" && upstreamProvider === "grok"
                      ? "border-accent-solid bg-accent-soft text-accent"
                      : "border-line bg-surface text-fg-2 hover:border-line-strong",
                  )}
                >
                  {t.addInstance.methods.grok_account}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setMethod("cli_oauth");
                    setUpstreamProvider("cursor");
                  }}
                  className={cn(
                    "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
                    method === "cli_oauth" && upstreamProvider === "cursor"
                      ? "border-accent-solid bg-accent-soft text-accent"
                      : "border-line bg-surface text-fg-2 hover:border-line-strong",
                  )}
                >
                  {t.addInstance.methods.cursor_account}
                </button>
                {!isNew && (
                  <>
                    <button
                      type="button"
                      onClick={() => setMethod("api_key")}
                      className={cn(
                        "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
                        method === "api_key"
                          ? "border-accent-solid bg-accent-soft text-accent"
                          : "border-line bg-surface text-fg-2 hover:border-line-strong",
                      )}
                    >
                      {t.addInstance.methods.api_key}
                    </button>
                    <button
                      type="button"
                      onClick={() => setMethod("env_var")}
                      className={cn(
                        "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
                        method === "env_var"
                          ? "border-accent-solid bg-accent-soft text-accent"
                          : "border-line bg-surface text-fg-2 hover:border-line-strong",
                      )}
                    >
                      {t.addInstance.methods.env_var}
                    </button>
                  </>
                )}
              </div>
            </Field>
          )}

          {/* HTTP API Method Selector */}
          {isHttp && (
            <Field label={t.addInstance.methodLabel} htmlFor="lg-method-http">
              <div className="grid grid-cols-2 gap-1.5">
                {(
                  [
                    ["api_key", t.addInstance.methods.api_key],
                    ["env_var", t.addInstance.methods.env_var],
                  ] as const
                ).map(([mk, label]) => (
                  <button
                    key={mk}
                    type="button"
                    onClick={() => setMethod(mk)}
                    className={cn(
                      "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
                      method === mk
                        ? "border-accent-solid bg-accent-soft text-accent"
                        : "border-line bg-surface text-fg-2 hover:border-line-strong",
                    )}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </Field>
          )}

          {method === "api_key" && (
            <Field label={t.addInstance.apiKeyLabel} htmlFor="lg-signin-apikey">
              <div className="relative">
                <KeyRound className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-fg-4" />
                <input
                  id="lg-signin-apikey"
                  type="password"
                  value={apiKey}
                  autoComplete="off"
                  placeholder={t.addInstance.apiKeyPlaceholder}
                  onChange={(ev) => setApiKey(ev.target.value)}
                  className="lg-input lg-num w-full pl-8"
                />
              </div>
            </Field>
          )}

          {method === "env_var" && (
            <Field label={t.addInstance.envVarLabel} htmlFor="lg-signin-envvar">
              <input
                id="lg-signin-envvar"
                type="text"
                value={envVar}
                autoComplete="off"
                placeholder="OPENAI_API_KEY"
                onChange={(ev) => setEnvVar(ev.target.value)}
                className="lg-input lg-num w-full"
              />
            </Field>
          )}

          {isNew && (
            <p className="lg-hint m-0 flex items-center gap-1.5">
              <GitFork className="size-3.5 shrink-0" aria-hidden="true" />
              {t.addInstance.forkTip}
            </p>
          )}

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
              {isNew ? t.addInstance.create : t.addInstance.startSignIn}
            </Button>
          </div>
        </form>
      )}
    </Modal>
  );
}

/** Backwards-compatible wrapper for creating a new CLI instance. */
export function NewInstanceDialog({
  driver,
  onClose,
  onCreated,
}: {
  driver: ProviderDriverKind | null;
  onClose: () => void;
  onCreated: (id: string) => void;
}): React.JSX.Element {
  return (
    <WebSignInDialog
      target={driver ? { kind: "new", driver } : null}
      onClose={onClose}
      onCompleted={onCreated}
    />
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
 * stored key) and what stays (instances on the same account, the local CLI's own sign-in).
 */
export function DeleteInstanceDialog({
  target,
  onClose,
  onDeleted,
}: {
  target: ProviderTelemetrySummary | null;
  onClose: () => void;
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
