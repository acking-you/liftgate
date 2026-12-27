import type * as React from "react";
import { useEffect, useRef, useState } from "react";
import { CircleAlert, GitFork, KeyRound, Link2, LogIn, Trash2 } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { HostTerminal } from "@/components/host/HostTerminal";
import { Button, Field, Note } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { ApiError, errorMessage } from "@/lib/api";
import type { InstallLine } from "@/lib/host";
import { useI18n } from "@/lib/i18n";
import { PROVIDER_ID_PATTERN, codexServer, driverLabel, signInCommand, usesVendorEndpoint, worksInBrowser } from "@/lib/provider";
import { cn } from "@/lib/utils";
import type {
  LoginMethodKind,
  LocalClient,
  PiAuthProviderEntry,
  ProviderDriverKind,
  ProviderTelemetrySummary,
  RemovedStateDir,
} from "@/types/telemetry";
import { BrowserConnect } from "./BrowserConnect";
import { CLI_INSTALL_DRIVERS, CliSetupCard } from "./CliSetupCard";
import { FALLBACK_PI_PROVIDERS, PiProviderPicker } from "./PiProviderPicker";
import { removalPlan } from "./model";
import { SignInProgress, isFinalLogin, reserveCodeBuddyTab, useLoginStatus } from "./SignInProgress";

export type SignInDialogTarget =
  | { kind: "new"; driver: ProviderDriverKind; local?: { client: LocalClient; label: string; names: readonly string[] } }
  | { kind: "existing"; provider: ProviderTelemetrySummary; initialUpstream?: string };

type Step =
  | { kind: "form"; returnedFromTerminal?: boolean }
  | { kind: "session"; session: string }
  | { kind: "host"; command: string }
  | { kind: "install"; command: InstallLine };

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
    case "codebuddy_acp":
      return "CODEBUDDY_API_KEY";
    default:
      return "";
  }
}

const isHttpDriver = (driver: ProviderDriverKind | null): boolean =>
  driver === "openai_responses" || driver === "anthropic_messages" || driver === "google_gemini";

type Choice = { key: string; label: string; active: boolean; pick: () => void };

/** The sign-in methods a driver offers, one of them chosen: a radio group the arrow keys move in. */
function MethodChoices({ label, choices }: { label: string; choices: readonly Choice[] }): React.JSX.Element {
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const selected = Math.max(
    0,
    choices.findIndex((c) => c.active),
  );
  const move = (from: number, by: number): void => {
    const next = (from + by + choices.length) % choices.length;
    choices[next]?.pick();
    buttons.current[next]?.focus();
  };
  return (
    <div className="min-w-0">
      <span className="lg-label">{label}</span>
      <div role="radiogroup" aria-label={label} className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
        {choices.map((choice, idx) => (
          <button
            key={choice.key}
            ref={(el) => {
              buttons.current[idx] = el;
            }}
            type="button"
            role="radio"
            aria-checked={choice.active}
            tabIndex={idx === selected ? 0 : -1}
            onClick={choice.pick}
            onKeyDown={(ev) => {
              if (ev.key === "ArrowRight" || ev.key === "ArrowDown") {
                ev.preventDefault();
                move(idx, 1);
              } else if (ev.key === "ArrowLeft" || ev.key === "ArrowUp") {
                ev.preventDefault();
                move(idx, -1);
              }
            }}
            className={cn(
              "rounded-lg border px-3 py-2 text-left text-[12.5px] font-medium transition-colors",
              choice.active
                ? "border-accent-solid bg-accent-soft text-accent"
                : "border-line bg-surface text-fg-2 hover:border-line-strong",
            )}
          >
            {choice.label}
          </button>
        ))}
      </div>
    </div>
  );
}

/**
 * Signs in an instance, or a new one of a driver, from the page: the gateway runs the sign-in
 * (the CLI's own, Pi's, a key or a variable) and this follows it, relaying its links, codes and
 * prompts. Closing the dialog, leaving the view or unloading the page cancels a sign-in still
 * running.
 */
export function WebSignInDialog({
  target,
  onClose,
  onCompleted,
  onSwitchToOmp,
}: {
  target: SignInDialogTarget | null;
  onClose: () => void;
  onCompleted: (id: string) => void;
  onSwitchToOmp?: () => void;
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
  const local = isNew ? target.local : undefined;
  const saved = useResource(isNew && !local && !isHttpDriver(driver) && driver !== "grok_bot" && driver !== "claude_code"
    ? client.accounts?.list ?? null : null, client);
  const reusable = saved.data?.accounts.filter((a) => a.available && a.driver === driver) ?? [];
  const [shared, setShared] = useState("");
  const linking = isNew && !local && Boolean(shared);
  const existingId = target?.kind === "existing" ? target.provider.id : null;
  const keyOnly = target?.kind === "existing" && codexServer(target.provider) !== "";
  const openKey = target ? (target.kind === "new" ? `new:${local?.client ?? target.driver}` : `ex:${target.provider.id}`) : null;

  const [id, setId] = useState("");
  const [suggested, setSuggested] = useState("");
  const touched = useRef(false);
  const { busy, error, setError, run } = useDialogRequest(openKey);
  const [step, setStep] = useState<Step>({ kind: "form" });
  const session = step.kind === "session" ? step.session : null;
  const status = useLoginStatus(session);
  const announced = useRef<string | null>(null);
  const pendingTab = useRef<((url?: string) => void) | null>(null);
  useEffect(() => {
    if (!status || !pendingTab.current) return;
    const done = isFinalLogin(status.state) || status.state === "testing";
    if (!done && !status.auth_url) return;
    pendingTab.current(done ? undefined : status.auth_url ?? undefined);
    pendingTab.current = null;
  }, [status]);
  useEffect(() => () => {
    pendingTab.current?.();
    pendingTab.current = null;
  }, [openKey]);

  const [method, setMethod] = useState<LoginMethodKind>("cli_oauth");
  const [upstreamProvider, setUpstreamProvider] = useState<string>("google-ai-ultra");
  const [apiKey, setApiKey] = useState("");
  const [envVar, setEnvVar] = useState("");

  const [piProviders, setPiProviders] = useState<readonly PiAuthProviderEntry[]>(FALLBACK_PI_PROVIDERS);
  const [piConnected, setPiConnected] = useState<readonly string[]>([]);
  const [catalogCheckSeq, setCatalogCheckSeq] = useState(0);
  useEffect(() => {
    if (!target || !driver) return;
    let cancelled = false;
    touched.current = false;
    setShared("");
    setStep({ kind: "form" });
    setApiKey("");
    // A vendor's variable is offered only where its key goes to that vendor: a CLI, or an API
    // instance on the vendor's own endpoint. Anywhere else the person names the variable.
    const vendor = target.kind === "new" || (!isHttpDriver(driver) && !keyOnly) || usesVendorEndpoint(target.provider);
    setEnvVar(vendor ? defaultEnvForDriver(driver) : "");

    if (isHttpDriver(driver)) {
      setMethod("api_key");
      setUpstreamProvider("");
    } else if (driver === "pi_rpc" || driver === "omp_rpc") {
      setMethod("cli_oauth");
      setUpstreamProvider(
        target.kind === "existing" && target.initialUpstream ? target.initialUpstream : "google-ai-ultra",
      );
    } else if (driver === "grok_acp") {
      const usesKey = target.kind === "existing" && target.provider.auth_source !== "cli/none";
      setMethod(usesKey ? "api_key" : "cli_oauth");
      setUpstreamProvider("grok");
    } else if (driver === "codebuddy_acp") {
      const usesKey = target.kind === "existing" && target.provider.auth_source !== "cli/none";
      setMethod(usesKey ? "api_key" : "cli_oauth");
      setUpstreamProvider("internal");
    } else if (driver === "codex_app_server") {
      const usesKey = keyOnly || (target.kind === "existing" && target.provider.auth_source !== "cli/none");
      setMethod(usesKey ? "api_key" : "cli_oauth");
      setUpstreamProvider("");
    } else {
      setMethod("cli_oauth");
      setUpstreamProvider("");
    }

    if (local) {
      setId("");
      setSuggested("");
    } else if (target.kind === "new") {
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

  // The providers Pi or Oh My Pi signs in to: read when the dialog opens and again after an
  // install, which must not reset what the person has typed. Whether the host can run the CLI is
  // the setup card's to check.
  useEffect(() => {
    if (!target || (driver !== "pi_rpc" && driver !== "omp_rpc")) return;
    let cancelled = false;
    // The other CLI's answer says nothing of this one.
    setPiConnected([]);
    const catalog =
      driver === "omp_rpc" ? client.ompCatalog(existingId ?? undefined) : client.piCatalog(existingId ?? undefined);
    catalog
      .then((res) => {
        if (cancelled) return;
        setPiProviders(res.providers.length > 0 ? res.providers : FALLBACK_PI_PROVIDERS);
        setPiConnected(res.connected_providers);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [openKey, driver, existingId, client, catalogCheckSeq]);

  // Once per session: a session's status is never another one's (`useLoginStatus`).
  useEffect(() => {
    if (!session || !status || announced.current === session) return;
    if (status.state === "ready" || status.state === "saved_unverified" || status.state === "disabled") {
      announced.current = session;
      onCompleted(local ? id.trim() : status.provider_id);
    }
  }, [session, status, onCompleted, local, id]);

  const running = session !== null && !(status && isFinalLogin(status.state));
  // Once it has saved its instance, a sign-in is being tested and can no longer be cancelled.
  const cancellable = running && status?.state !== "testing";

  // A sign-in the page leaves running (the view unmounts, the page unloads) is cancelled.
  const live = useRef<string | null>(null);
  useEffect(() => {
    live.current = cancellable ? session : null;
  }, [cancellable, session]);
  useEffect(() => {
    const abandon = (): void => {
      pendingTab.current?.();
      pendingTab.current = null;
      const left = live.current;
      live.current = null;
      if (left) void client.cancelLogin(left, { keepalive: true }).catch(() => {});
    };
    window.addEventListener("pagehide", abandon);
    return () => {
      window.removeEventListener("pagehide", abandon);
      abandon();
    };
  }, [client]);

  const close = (): void => {
    if (cancellable && session) void client.cancelLogin(session).catch(() => {});
    live.current = null;
    setStep({ kind: "form" });
    setApiKey("");
    onClose();
  };

  const submit = async (): Promise<void> => {
    if (!driver || !target || busy) return;
    const wanted = isNew ? id.trim() : target.provider.id;
    if (local) {
      if (!/^[\p{L}\p{N}][\p{L}\p{N}_-]{0,31}$/u.test(wanted)) {
        setError(m.accounts.invalidName);
        return;
      }
      if (local.names.includes(wanted)) {
        setError(m.accounts.duplicate);
        return;
      }
    } else if (isNew && (wanted || linking) && !PROVIDER_ID_PATTERN.test(wanted)) {
      setError(t.editor.invalidId);
      return;
    }
    if (driver === "claude_code") {
      if (!wanted || !PROVIDER_ID_PATTERN.test(wanted)) {
        setError(t.editor.invalidId);
        return;
      }
      setStep({ kind: "host", command: signInCommand({ id: wanted, driver, isNew, method: "cli_oauth" }) });
      return;
    }
    const accounts = client.accounts;
    if (linking) {
      if (!accounts || !reusable.some((a) => a.id === shared)) {
        setError(m.accounts.changed);
        return;
      }
      await run(() => accounts.link(shared, wanted), ({ provider_id }) => {
        onClose();
        onCompleted(provider_id);
      });
      return;
    }
    if (method === "env_var" && !envVar.trim()) {
      setError(t.addInstance.needEnv);
      return;
    }
    const upstream =
      driver === "pi_rpc" ||
      driver === "omp_rpc" ||
      ((driver === "grok_acp" || driver === "codebuddy_acp") && method === "cli_oauth")
        ? upstreamProvider || undefined
        : undefined;
    if (!client.demo && driver === "codebuddy_acp" && upstream === "external") {
      pendingTab.current = reserveCodeBuddyTab(
        t.addInstance.methods.codebuddy_intl, t.signIn.gettingLink, t.signIn.linkWait,
      );
    }
    await run(
      () =>
        client.startLogin({
          driver: isNew ? driver : undefined,
          provider_id: local ? undefined : wanted || undefined,
          local_account: local ? { client: local.client, name: wanted } : undefined,
          method,
          upstream_provider: upstream,
          api_key: method === "api_key" && apiKey.trim() ? apiKey.trim() : undefined,
          env_var: method === "env_var" ? envVar.trim() : undefined,
        }),
      (started) => {
        // The gateway has the key now; the page keeps no copy.
        setApiKey("");
        setStep({ kind: "session", session: started.session });
      },
      {
        stale: (started) => void client.cancelLogin(started.session).catch(() => {}),
        failed: (e) => {
          pendingTab.current?.();
          pendingTab.current = null;
          if (local || !(e instanceof ApiError && e.status === 422)) return false;
          setApiKey("");
          setStep({
            kind: "host",
            command: signInCommand({
              id: wanted || suggested || "<id>",
              driver,
              isNew,
              method,
              upstream,
              envVar: envVar.trim(),
            }),
          });
          return true;
        },
      },
    );
  };

  const isHttp = isHttpDriver(driver);
  const plain = (key: LoginMethodKind, label: string): Choice => ({
    key,
    label,
    active: method === key,
    pick: () => setMethod(key),
  });
  const account = (key: string, label: string): Choice => ({
    key,
    label,
    active: method === "cli_oauth" && upstreamProvider === key,
    pick: () => {
      setMethod("cli_oauth");
      setUpstreamProvider(key);
    },
  });
  // A key or a variable replaces an existing instance's sign-in; a new CLI instance signs in.
  const keyed = isNew ? [] : [plain("api_key", t.addInstance.methods.api_key), plain("env_var", t.addInstance.methods.env_var)];
  const methodChoices: readonly Choice[] = isHttp || keyOnly
    ? [plain("api_key", t.addInstance.methods.api_key), plain("env_var", t.addInstance.methods.env_var)]
    : driver === "codex_app_server"
      ? [plain("cli_oauth", t.addInstance.methods.cli_oauth), plain("cli_device_code", t.addInstance.methods.cli_device_code), ...keyed]
      : driver === "grok_acp"
        ? [account("grok", t.addInstance.methods.grok_account), account("cursor", t.addInstance.methods.cursor_account), ...keyed]
        : driver === "codebuddy_acp"
          ? [
              account("internal", t.addInstance.methods.codebuddy_cn),
              account("external", t.addInstance.methods.codebuddy_intl),
              account("iOA", t.addInstance.methods.codebuddy_ioa),
              ...keyed,
            ]
          : [];
  const title = !target || !driver
    ? ""
    : local ? m.accounts.loginTitle(local.label)
    : target.kind === "new"
      ? t.addInstance.title(driverLabel(driver))
      : t.addInstance.signInTitle(target.provider.id);
  const installing = step.kind === "install";
  const backToInstance = () => {
    // Remount the setup card to probe the CLI again. Keep the current account and form values.
    setStep({ kind: "form", returnedFromTerminal: true });
    setCatalogCheckSeq((n) => n + 1);
  };
  return (
    <Modal
      open={target !== null}
      onOpenChange={(open) => !open && (installing ? backToInstance() : close())}
      title={title}
      className={installing ? "max-w-[920px]" : driver === "pi_rpc" || driver === "omp_rpc" ? "max-w-[680px]" : "max-w-[540px]"}
      explicitClose={installing}
    >
      {installing && client.host && (
        <HostTerminal request={client.host} install={{ command: step.command, onBack: backToInstance }} />
      )}
      {driver && step.kind === "session" && (
        <div className="mt-4 flex flex-col gap-4">
          <SignInProgress status={status} session={step.session} localName={local ? id.trim() : undefined} />
          <div className="flex justify-end gap-2">
            {running ? (
              <Button variant="ghost" onClick={close}>
                {cancellable ? t.signIn.cancel : t.signIn.close}
              </Button>
            ) : (
              <Button variant="primary" onClick={close}>
                {t.addInstance.done}
              </Button>
            )}
          </div>
        </div>
      )}

      {driver && step.kind === "host" && (
        <div className="mt-4 flex flex-col gap-3">
          <p className="lg-hint m-0">{driver === "claude_code" ? t.editor.claudeSetup : t.addInstance.runOnHost}</p>
          <div className="flex min-w-0 items-center gap-2 rounded-lg border border-line py-1 pr-1 pl-3">
            <code className="lg-num min-w-0 flex-1 truncate text-[12px]">{step.command}</code>
            <CopyButton value={step.command} title={step.command} />
          </div>
          <div className="flex justify-end">
            <Button variant="primary" onClick={close}>
              {t.addInstance.done}
            </Button>
          </div>
        </div>
      )}

      {driver && step.kind === "form" && worksInBrowser(driver) && (
        <BrowserConnect busy={busy} error={error} onConnected={() => void submit()} onCancel={close} />
      )}

      {driver && step.kind === "form" && !worksInBrowser(driver) && (
        <form
          className="mt-4 flex flex-col gap-4"
          onSubmit={(ev) => {
            ev.preventDefault();
            void submit();
          }}
        >
          <div className="flex items-start gap-3 rounded-lg bg-sunken p-3">
            <ProviderLogo provider={{ id: existingId ?? driver, driver }} size={24} />
            <p className="m-0 text-[12.5px] text-fg-2">{driver === "claude_code" ? t.editor.claudeSetup : local ? m.accounts.loginHint : linking ? m.accounts.linkHint : t.addInstance.body}</p>
          </div>

          {isNew && !local && reusable.length > 0 && (
            <Field label={m.accounts.reuse} htmlFor="lg-instance-account">
              <select id="lg-instance-account" className="lg-input w-full" value={shared}
                onChange={(ev) => { setShared(ev.target.value); setError(null); }}>
                <option value="">{m.accounts.newLogin}</option>
                {reusable.map((a) => <option value={a.id} key={a.id}>{a.name}</option>)}
              </select>
            </Field>
          )}
          {!linking && CLI_INSTALL_DRIVERS.includes(driver) && (
            <CliSetupCard
              driver={driver}
              returnedFromTerminal={step.returnedFromTerminal}
              providerId={existingId ?? undefined}
              onInstalled={() => setCatalogCheckSeq((n) => n + 1)}
              onSwitchToOmp={driver === "pi_rpc" ? onSwitchToOmp : undefined}
              onTerminal={busy ? undefined : (command) => {
                setError(null);
                setStep({ kind: "install", command });
              }}
            />
          )}

          {isNew && (
            <Field label={local ? m.accounts.name : t.addInstance.id} htmlFor="lg-new-instance-id" hint={local ? undefined : t.editor.idHint}>
              <input
                id="lg-new-instance-id"
                className="lg-input lg-num w-full"
                value={id}
                autoComplete="off"
                placeholder={local ? m.accounts.placeholder : undefined}
                onChange={(ev) => {
                  touched.current = true;
                  setError(null);
                  setId(local ? ev.target.value : ev.target.value.toLowerCase());
                }}
              />
            </Field>
          )}

          {!linking && (driver === "pi_rpc" || driver === "omp_rpc") && (
            <PiProviderPicker
              providers={local ? piProviders.filter((p) => p.supports_oauth || p.supports_headless_code)
                .map((p) => ({ ...p, supports_api_key: false })) : piProviders}
              connectedProviders={local ? [] : piConnected}
              selectedId={upstreamProvider}
              method={method}
              onSelectProvider={(nextId, defaultMethod) => {
                setUpstreamProvider(nextId);
                setMethod(defaultMethod);
              }}
              onChangeMethod={setMethod}
            />
          )}

          {!linking && methodChoices.length > 0 && <MethodChoices label={t.addInstance.methodLabel} choices={methodChoices} />}

          {!linking && method === "api_key" && (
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

          {!linking && method === "env_var" && (
            <Field label={t.addInstance.envVarLabel} htmlFor="lg-signin-envvar">
              <input
                id="lg-signin-envvar"
                type="text"
                value={envVar}
                autoComplete="off"
                spellCheck={false}
                placeholder={defaultEnvForDriver(driver) || "API_KEY"}
                onChange={(ev) => setEnvVar(ev.target.value)}
                className="lg-input lg-num w-full"
              />
            </Field>
          )}

          {isNew && !local && !linking && driver !== "claude_code" && (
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
            <Button variant="ghost" onClick={close}>
              {t.editor.cancel}
            </Button>
            <Button type="submit" variant="primary" disabled={busy || (Boolean(local || linking) && !id.trim())}>
              <LogIn />
              {driver === "claude_code" ? t.claudeHostCommand : linking ? m.accounts.link : isNew && !local ? t.addInstance.create : t.addInstance.startSignIn}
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
              <span>{target.uses_local_account ? m.accounts.keepLogin : plan.cli ? t.own(plan.cli) : t.others}</span>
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
