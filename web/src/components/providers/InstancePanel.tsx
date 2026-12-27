import * as React from "react";
import { useEffect, useState } from "react";
import {
  Boxes,
  ChevronRight,
  CircleAlert,
  CircleCheck,
  GitFork,
  Globe,
  KeyRound,
  Link2,
  LogIn,
  MessageSquarePlus,
  Pencil,
  Play,
  Plus,
  Sparkles,
  Star,
  Trash2,
  Unplug,
} from "lucide-react";
import { HarnessLogo, ProviderLogo } from "@/components/Brand";
import { CopyButton, CopyRows } from "@/components/CopyButton";
import { InstanceModels } from "@/components/InstanceModels";
import { InstanceQuota } from "@/components/QuotaPanel";
import { InstanceUsage } from "./InstanceUsage";
import { Button, Dot, Pill, Switch } from "@/components/ui";
import { Sheet } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { useRunningProbes } from "@/lib/probes";
import { harnessMeta } from "@/lib/harness";
import { useWebAccess } from "@/hooks/webAccess";
import { useI18n } from "@/lib/i18n";
import {
  connectionKind,
  driverLabel,
  isBuiltinProvider,
  isLoopbackPage,
  isStatefulProvider,
  providerLoginCommand,
  providerReadiness,
  signInKind,
  supportsWebSignIn,
  worksInBrowser,
} from "@/lib/provider";
import type {
  PiAuthProviderEntry,
  ProviderProbeFailure,
  ProviderProbeReport,
  ProviderTelemetrySummary,
  ProviderUsage,
} from "@/types/telemetry";
import { CredentialLabel, READINESS_TONE, titleOf } from "./parts";

function Section({ title, children }: { title: string; children: React.ReactNode }): React.JSX.Element {
  return (
    <section className="min-w-0">
      <h3 className="lg-section-title">{title}</h3>
      {children}
    </section>
  );
}

/** A command to copy. */
function CommandRow({ command }: { command: string }): React.JSX.Element {
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-md border border-line bg-sunken/40 px-2 py-1">
      <code className="lg-num min-w-0 flex-1 truncate text-[11.5px]">{command}</code>
      <CopyButton value={command} title={command} />
    </div>
  );
}

/**
 * The providers a `pi_rpc` instance is signed in to (`google-ai-ultra`, `openai-codex`, …), whose
 * models it serves together: each can be signed out, and another signed in. Read again after
 * every sign-in (`signIns`), since Pi's own sign-ins change nothing else the page sees.
 */
function PiAccountsCard({
  p,
  canWebSignIn,
  command,
  signIns,
  onConnect,
}: {
  p: ProviderTelemetrySummary;
  canWebSignIn: boolean;
  command: string;
  signIns: number;
  onConnect: (initialUpstream?: string) => void;
}): React.JSX.Element {
  const { client, refresh } = useGateway();
  const { m } = useI18n();
  const isOmp = p.driver === "omp_rpc";
  const t = isOmp ? m.providers.ompAccounts : m.providers.piAccounts;
  const [catalog, setCatalog] = useState<readonly PiAuthProviderEntry[]>([]);
  const [connected, setConnected] = useState<readonly string[]>([]);
  const [removing, setRemoving] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    const load = isOmp ? client.ompCatalog(p.id) : client.piCatalog(p.id);
    load
      .then((res) => {
        if (cancelled) return;
        setCatalog(res.providers);
        setConnected(res.connected_providers);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [p.id, p.launch_revision, p.status, isOmp, signIns, client]);

  const disconnect = async (upstream: string): Promise<void> => {
    if (removing) return;
    setRemoving(upstream);
    setErr(null);
    try {
      const res = isOmp ? await client.ompLogout(p.id, upstream) : await client.piLogout(p.id, upstream);
      setConnected(res.connected_providers);
      void refresh();
    } catch (e) {
      setErr(errorMessage(e));
    } finally {
      setRemoving(null);
    }
  };

  const nameOf = (id: string): string => catalog.find((c) => c.id === id)?.name ?? id;

  return (
    <Section title={t.title}>
      <div className="flex flex-col gap-2.5 rounded-lg border border-line p-3">
        <p className="lg-hint m-0">{t.sub}</p>
        {connected.length === 0 ? (
          <p className="m-0 text-[12px] text-fg-3">{t.empty}</p>
        ) : (
          <div className="flex flex-col gap-1.5">
            {connected.map((up) => (
              <div
                key={up}
                className="flex items-center justify-between gap-2 rounded-lg border border-line bg-sunken/40 px-2.5 py-1.5 text-[12.5px]"
              >
                <span className="flex min-w-0 items-center gap-2">
                  <Sparkles className="size-3.5 shrink-0 text-accent" />
                  <span className="truncate font-medium text-fg">{nameOf(up)}</span>
                  <code className="lg-num rounded bg-surface px-1.5 py-0.5 text-[11px] text-fg-3">{up}</code>
                </span>
                {canWebSignIn && (
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={removing !== null}
                    onClick={() => void disconnect(up)}
                  >
                    <Unplug className="size-3.5" />
                    {removing === up ? t.disconnecting : t.disconnect}
                  </Button>
                )}
              </div>
            ))}
          </div>
        )}
        {canWebSignIn ? (
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" variant="primary" onClick={() => onConnect("google-ai-ultra")}>
              <Plus />
              {t.connectMore}
            </Button>
          </div>
        ) : (
          <>
            <p className="lg-hint m-0">{m.providers.panel.hostOnlyHint}</p>
            <CommandRow command={command} />
          </>
        )}
        {err && (
          <p role="alert" className="m-0 text-[12px] text-err">
            {err}
          </p>
        )}
      </div>
    </Section>
  );
}

/**
 * How an instance signs in: on the page (the gateway runs the sign-in) when it is open on the
 * gateway's own host or through a verified HTTPS browser session.
 */
function SignIn({
  p,
  origin,
  signIns,
  onOpenSignIn,
  onDisconnect,
}: {
  p: ProviderTelemetrySummary;
  origin: string;
  signIns: number;
  onOpenSignIn: (initialUpstream?: string) => void;
  onDisconnect: () => void;
}): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.providers;
  const remote = useWebAccess() !== null;
  if (p.uses_local_account) {
    return (
      <Section title={t.sheet.login}>
        <p className="lg-hint m-0">{m.accounts.linked}</p>
      </Section>
    );
  }
  const kind = signInKind(p);
  if (kind === null) return null;
  const shares = p.shares_sign_in_with ?? [];
  const command = providerLoginCommand(p);
  const webCapable = supportsWebSignIn(p) && (isLoopbackPage(origin) || (remote && origin === location.origin));

  if (p.driver === "pi_rpc" || p.driver === "omp_rpc") {
    return (
      <PiAccountsCard p={p} canWebSignIn={webCapable} command={command} signIns={signIns} onConnect={onOpenSignIn} />
    );
  }

  const inBrowser = worksInBrowser(p.driver);
  const hint = inBrowser
    ? webCapable ? t.browser.panelHint : t.browser.unusable
    : !webCapable
    ? t.panel.hostOnlyHint
    : kind === "key"
      ? t.panel.keyHint
      : t.sheet.loginHint;
  return (
    <Section title={t.sheet.login}>
      <div className="flex flex-col gap-2.5 rounded-lg border border-line p-3">
        <p className="lg-hint m-0">{hint}</p>
        {shares.length > 0 && (
          <p className="m-0 flex items-center gap-1.5 text-[12.5px] text-fg-2">
            <Link2 className="size-3.5 shrink-0 text-fg-3" aria-hidden="true" />
            {t.panel.sharesWith(shares.join(", "))}
          </p>
        )}
        {webCapable ? (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button size="sm" variant="primary" onClick={() => onOpenSignIn()}>
              {inBrowser ? <Globe /> : kind === "key" ? <KeyRound /> : <LogIn />}
              {inBrowser ? t.browser.submit : kind === "key" ? t.panel.updateKey : t.login}
            </Button>
            {inBrowser && p.auth_source === "browser" && (
              <Button size="sm" variant="ghost" onClick={onDisconnect}>
                {t.browser.disconnect}
              </Button>
            )}
            {!inBrowser && <details className="min-w-0 text-[11.5px] text-fg-3">
              <summary className="cursor-pointer select-none hover:text-fg-2">{t.panel.cliFallbackLabel}</summary>
              <div className="mt-1.5">
                <CommandRow command={command} />
              </div>
            </details>}
          </div>
        ) : !inBrowser && (
          <CommandRow command={command} />
        )}
      </div>
    </Section>
  );
}

/**
 * The selected instance: what it is, how it signs in and how to reach it, with its actions.
 * Key it by instance so a test result or quota read never shows on another one.
 */
export function InstancePanel({
  p,
  origin,
  busy,
  signIns,
  usage,
  clients,
  onMakeDefault,
  onSignIn,
  onDisconnect,
  onEdit,
  onFork,
  onDelete,
  onToggle,
  onOpenTask,
}: {
  p: ProviderTelemetrySummary;
  origin: string;
  busy: boolean;
  /** Finished sign-ins so far (see `PiAccountsCard`). */
  signIns: number;
  usage: ProviderUsage | undefined;
  clients: readonly { id: string; count: number }[];
  onMakeDefault: () => void;
  onSignIn: (initialUpstream?: string) => void;
  onDisconnect: () => void;
  onEdit: () => void;
  onFork: () => void;
  onDelete: () => void;
  onToggle: (enabled: boolean) => void;
  onOpenTask: (taskId: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const readiness = providerReadiness(p);
  const blocked = readiness === "missing_credentials" || readiness === "disabled" ? readiness : null;
  const [probe, setProbe] = useState<ProviderProbeReport | ProviderProbeFailure | "running">();
  const revision = p.launch_revision ?? "";
  const [tested, setTested] = useState(revision);
  if (tested !== revision) {
    setTested(revision);
    setProbe(undefined);
  }
  const [modelsOpen, setModelsOpen] = useState(false);
  const testing = useRunningProbes(p.id);

  const test = async (): Promise<void> => {
    setProbe("running");
    try {
      setProbe(await client.testProvider(p.id));
    } catch (e) {
      setProbe({ ok: false, provider_id: p.id, kind: "gateway_error", error: errorMessage(e) });
    }
  };

  const facts: Array<[string, React.ReactNode, string?]> = [
    [
      t.models,
      <>
        {p.default_model}
        {p.fast_model && <span className="text-fg-3"> / {p.fast_model}</span>}
      </>,
    ],
    [t.endpoint, p.endpoint ?? t.localCli, p.endpoint ?? undefined],
    [t.credentials, p.uses_local_account ? m.accounts.linkedLabel : worksInBrowser(p.driver) ? t.browser.credential : <CredentialLabel source={p.auth_source} />],
    [
      t.proxyFact,
      <a href="#/proxies" className="lg-link">
        <span className="lg-num">{p.effective_proxy ?? t.proxyDirect}</span>
        {(p.proxy_id ?? (!p.force_direct_proxy && !p.configured_proxy)) && (
          <span className="text-fg-3"> · {p.proxy_id ?? t.proxyDefault}</span>
        )}
      </a>,
    ],
  ];
  if (p.driver === "claude_code") {
    facts.push([t.claudeNative, p.code_mode ? t.claudeOn : t.claudeOff]);
    const actual = p.claude_session;
    if (actual) {
      const mode = actual.code_mode ? "Code Mode" : p.code_mode ? t.claudeFallback : t.claudePlain;
      facts.push([t.claudeLast, [actual.version, actual.model, mode].join(" · ")]);
    } else if (p.code_mode) {
      facts.push([t.claudeLast, t.claudeUnconfirmed]);
    }
  }
  if (p.data_dir) facts.push([t.profileDir, p.data_dir, p.data_dir]);

  return (
    <section className="lg-card" aria-labelledby="lg-instance-title">
      <header className="flex flex-wrap items-center gap-x-4 gap-y-3 border-b border-line px-5 py-4">
        <ProviderLogo provider={p} size={30} className={!p.enabled ? "opacity-50 grayscale" : undefined} />
        <div className="min-w-0 flex-1 basis-64">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <h2 id="lg-instance-title" className="m-0 truncate text-[15px] font-semibold text-fg">
              {titleOf(p)}
            </h2>
            {p.active && (
              <Pill tone="accent" icon={<Star className="size-3" />}>
                {t.isDefault}
              </Pill>
            )}
            <Pill tone={READINESS_TONE[readiness]}>{worksInBrowser(p.driver) && readiness === "missing_credentials" ? t.browser.missing : t.status[readiness]}</Pill>
          </div>
          <div className="mt-0.5 truncate text-[12px] text-fg-3">
            <code className="lg-num">{p.id}</code> · {driverLabel(p.driver)} ·{" "}
            {t.kind[connectionKind(p)]}
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <a className="lg-btn" data-variant="primary" data-size="sm"
            href={"#/chat/instance:" + encodeURIComponent(p.id)} title={m.chat.route.pinned(p.id)}>
            <MessageSquarePlus />{t.openChat}
          </a>
          {!p.active && (
            <Button
              size="sm"
              disabled={busy || blocked !== null}
              title={blocked ? t.setDefaultBlocked[blocked] : undefined}
              onClick={onMakeDefault}
            >
              <Star />
              {t.setDefault}
            </Button>
          )}
          <Button size="sm" disabled={probe === "running" || readiness === "disabled"} onClick={() => void test()}>
            <Play />
            {probe === "running" ? t.testing : t.test}
          </Button>
          {p.driver !== "claude_code" && <Button size="sm" variant="ghost" disabled={busy} onClick={onFork}>
            <GitFork />
            {t.fork.action}
          </Button>}
          <Button size="sm" variant="ghost" disabled={busy} onClick={onEdit}>
            <Pencil />
            {t.edit}
          </Button>
          {!isBuiltinProvider(p) && (
            <Button
              size="sm"
              variant="ghost"
              className="hover:text-err"
              disabled={busy || p.active}
              title={p.active ? t.deleteBlocked : undefined}
              onClick={onDelete}
            >
              <Trash2 />
              {t.remove}
            </Button>
          )}
          <span className="ml-1 inline-flex items-center gap-2 text-[12px] text-fg-2">
            {t.enabledLabel}
            <Switch
              checked={p.enabled}
              disabled={busy || (p.active && p.enabled)}
              label={t.enabledLabel}
              onChange={onToggle}
            />
          </span>
        </div>
      </header>

      <div className="grid gap-x-10 gap-y-5 px-5 py-4 lg:grid-cols-2">
        <div className="flex min-w-0 flex-col gap-5">
          {probe !== undefined && probe !== "running" && (
            <p className="lg-num m-0 flex items-start gap-1.5 text-[12px]" role={probe.ok ? "status" : "alert"}>
              {probe.ok ? (
                <>
                  <CircleCheck className="size-3.5 shrink-0 text-ok" />
                  <span className="text-ok">
                    {t.testOk(Math.round(probe.latency_ms), probe.models_discovered ?? null)}
                  </span>
                </>
              ) : (
                <>
                  <CircleAlert className="size-3.5 shrink-0 text-err" />
                  <span className="min-w-0 break-words text-err" title={probe.error}>
                    {t.testFail(probe.kind)} — {probe.error}
                  </span>
                </>
              )}
            </p>
          )}
          {readiness === "disabled" && (
            <p className="lg-hint m-0 [overflow-wrap:anywhere]">
              {t.enableHint(<code>lg provider enable {p.id}</code>)}
            </p>
          )}
          <SignIn p={p} origin={origin} signIns={signIns} onOpenSignIn={onSignIn} onDisconnect={onDisconnect} />
          <Section title={t.sheet.connect}>
            <CopyRows
              rows={[
                [t.launchLabel, `lg cx -P ${p.id}`],
                [t.sdkLabel, `${origin}/p/${p.id}/v1`],
              ]}
            />
          </Section>
          <Section title={t.sheet.usage}>
            <InstanceUsage providerId={p.id} all={usage} />
          </Section>
        </div>

        <div className="flex min-w-0 flex-col gap-5">
          <Section title={t.sheet.models}>
            <button
              type="button"
              onClick={() => setModelsOpen(true)}
              className="group flex w-full min-w-0 items-center gap-3 rounded-lg border border-line px-3 py-2.5 text-left transition-colors hover:border-line-strong hover:bg-hover"
            >
              <Boxes className="size-4 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <span className="block text-[13px] font-medium text-fg">{t.panel.models}</span>
                <span className="block truncate text-[12px] text-fg-3">
                  {testing > 0 ? t.panel.modelsTesting(testing) : t.panel.modelsSub}
                </span>
              </span>
              {testing > 0 && <Dot tone="accent" live />}
              <ChevronRight
                className="size-4 shrink-0 text-fg-4 transition-transform group-hover:translate-x-0.5"
                aria-hidden="true"
              />
            </button>
          </Section>
          <Section title={t.sheet.details}>
            <dl className="m-0 grid grid-cols-[auto_minmax(0,1fr)] gap-x-5 gap-y-1.5 text-[12.5px]">
              {facts.map(([label, value, title]) => (
                <React.Fragment key={label}>
                  <dt className="text-fg-3">{label}</dt>
                  <dd className="lg-num m-0 truncate text-fg-2" title={title}>
                    {value}
                  </dd>
                </React.Fragment>
              ))}
            </dl>
          </Section>

          {clients.length > 0 && (
            <Section title={t.sheet.clients}>
              <ul className="m-0 flex list-none flex-wrap gap-2 p-0">
                {clients.map((c) => (
                  <li
                    key={c.id}
                    className="inline-flex items-center gap-1.5 rounded-full border border-line py-1 pr-2.5 pl-1.5 text-[12px] text-fg-2"
                  >
                    <HarnessLogo id={c.id} size={16} />
                    {t.sheet.clientCount(harnessMeta(c.id).label, c.count)}
                  </li>
                ))}
              </ul>
            </Section>
          )}

          {isStatefulProvider(p) && p.driver !== "pi_rpc" && (
            <Section title={t.sheet.quota}>
              <InstanceQuota provider={p} />
            </Section>
          )}
        </div>
      </div>
      <Sheet
        open={modelsOpen}
        onOpenChange={setModelsOpen}
        size="wide"
        title={
          <>
            <ProviderLogo provider={p} size={20} />
            {t.panel.modelsTitle(p.id)}
          </>
        }
        description={`${titleOf(p)} · ${driverLabel(p.driver)}`}
      >
        <div className="-mx-5 -mt-4">
          <InstanceModels
            provider={p}
            onOpenTask={(taskId) => {
              setModelsOpen(false);
              onOpenTask(taskId);
            }}
          />
        </div>
      </Sheet>
    </section>
  );
}
