import * as React from "react";
import { useEffect, useState } from "react";
import {
  Boxes,
  ChevronRight,
  CircleAlert,
  CircleCheck,
  Gauge,
  GitFork,
  Link2,
  LogIn,
  Pencil,
  Play,
  Star,
  Trash2,
} from "lucide-react";
import { HarnessLogo, ProviderLogo } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { InstanceModels } from "@/components/InstanceModels";
import { InstanceQuota } from "@/components/QuotaPanel";
import { Button, Dot, Pill, Switch } from "@/components/ui";
import { Sheet } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { formatNumber, formatUsd } from "@/lib/format";
import { useRunningProbes } from "@/lib/probes";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import {
  driverLabel,
  isBuiltinProvider,
  isLoopbackPage,
  isStatefulProvider,
  opensLoginTerminal,
  providerLoginCommand,
  providerReadiness,
  signInKind,
} from "@/lib/provider";
import type { ProviderProbeFailure, ProviderProbeReport, ProviderTelemetrySummary, ProviderUsage } from "@/types/telemetry";
import { CredentialLabel, READINESS_TONE, titleOf } from "./parts";
import { SignInProgress, isFinalLogin, useLoginStatus } from "./SignInProgress";

function Section({ title, children }: { title: string; children: React.ReactNode }): React.JSX.Element {
  return (
    <section className="min-w-0">
      <h3 className="lg-section-title">{title}</h3>
      {children}
    </section>
  );
}

/** Values to copy, one per row: a label, the value and a copy button. */
function CopyRows({ rows }: { rows: ReadonlyArray<readonly [string, string]> }): React.JSX.Element {
  return (
    <div className="divide-y divide-line rounded-lg border border-line">
      {rows.map(([label, value]) => (
        <div key={label} className="flex items-center gap-3 py-1 pr-1 pl-3">
          <span className="w-[4.5rem] shrink-0 whitespace-nowrap text-[12px] text-fg-3">{label}</span>
          <code className="lg-num min-w-0 flex-1 truncate text-[12px] text-fg">{value}</code>
          <CopyButton value={value} title={value} />
        </div>
      ))}
    </div>
  );
}

/**
 * How the instance signs in: its CLI's login, opened from here in a terminal on the gateway host
 * (a loopback page) and followed until its test passes or disables it, or the command to run.
 */
function SignIn({ p, origin }: { p: ProviderTelemetrySummary; origin: string }): React.JSX.Element | null {
  const { client, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const [session, setSession] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const status = useLoginStatus(session);
  const finished = status !== null && isFinalLogin(status.state);
  useEffect(() => {
    if (finished) void refresh();
  }, [finished, refresh]);
  const kind = signInKind(p);
  if (kind === null) return null;
  const shares = p.shares_sign_in_with ?? [];
  const command = providerLoginCommand(p);
  // Older gateways do not say; then the instance's kind decides and the gateway still checks.
  const terminal = (p.native_login ?? opensLoginTerminal(p)) && isLoopbackPage(origin);
  const running = session !== null && !finished;
  const start = async (): Promise<void> => {
    setError(null);
    try {
      setSession((await client.startLogin({ provider_id: p.id })).session);
    } catch (e) {
      setError(`${errorMessage(e)} · ${t.loginHelp}`);
    }
  };
  return (
    <Section title={t.sheet.login}>
      <div className="flex flex-col gap-2.5 rounded-lg border border-line p-3">
        <p className="lg-hint m-0">{kind === "key" ? t.panel.keyHint : t.sheet.loginHint}</p>
        {shares.length > 0 && (
          <p className="m-0 flex items-center gap-1.5 text-[12.5px] text-fg-2">
            <Link2 className="size-3.5 shrink-0 text-fg-3" aria-hidden="true" />
            {t.panel.sharesWith(shares.join(", "))}
          </p>
        )}
        <div className="flex min-w-0 items-center gap-2">
          {terminal && kind !== "key" && (
            <Button size="sm" disabled={running} onClick={() => void start()}>
              <LogIn />
              {t.login}
            </Button>
          )}
          <code className="lg-num min-w-0 flex-1 truncate text-[12px]">{command}</code>
          <CopyButton value={command} title={command} />
        </div>
        {session !== null && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <SignInProgress status={status} />
            {running && (
              <Button size="sm" variant="ghost" onClick={() => void client.cancelLogin(session).catch(() => {})}>
                {t.signIn.cancel}
              </Button>
            )}
          </div>
        )}
        {error && (
          <p className="lg-hint m-0" role="alert">
            {error}
          </p>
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
  usage,
  clients,
  onMakeDefault,
  onEdit,
  onFork,
  onDelete,
  onToggle,
  onOpenTask,
}: {
  p: ProviderTelemetrySummary;
  origin: string;
  busy: boolean;
  usage: ProviderUsage | undefined;
  clients: readonly { id: string; count: number }[];
  onMakeDefault: () => void;
  onEdit: () => void;
  onFork: () => void;
  /** Asks before deleting the instance; built-in instances are reset in the editor instead. */
  onDelete: () => void;
  onToggle: (enabled: boolean) => void;
  /** Opens a model test's gateway task in the Overview. */
  onOpenTask: (taskId: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers;
  const readiness = providerReadiness(p);
  const blocked = readiness === "missing_credentials" || readiness === "disabled" ? readiness : null;
  const [probe, setProbe] = useState<ProviderProbeReport | ProviderProbeFailure | "running">();
  // A test answers for the launch it ran with: an edit to that launch clears its result.
  const revision = p.launch_revision ?? "";
  const [tested, setTested] = useState(revision);
  if (tested !== revision) {
    setTested(revision);
    setProbe(undefined);
  }
  const [quota, setQuota] = useState(false);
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
    [t.credentials, <CredentialLabel source={p.auth_source} />],
  ];
  if (p.data_dir) facts.push([t.profileDir, p.data_dir, p.data_dir]);
  if (usage && usage.calls > 0) facts.push([t.usageLabel, t.usageLine(formatNumber(usage.calls), formatUsd(usage.cost_usd))]);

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
            <Pill tone={READINESS_TONE[readiness]}>{t.status[readiness]}</Pill>
          </div>
          <div className="mt-0.5 truncate text-[12px] text-fg-3">
            <code className="lg-num">{p.id}</code> · {driverLabel(p.driver)} · {isStatefulProvider(p) ? t.kind.stateful : t.kind.http}
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {!p.active && (
            <Button
              variant="primary"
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
          <Button size="sm" variant="ghost" disabled={busy} onClick={onFork}>
            <GitFork />
            {t.fork.action}
          </Button>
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
            <Switch checked={p.enabled} disabled={busy || (p.active && p.enabled)} label={t.enabledLabel} onChange={onToggle} />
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
                  <span className="text-ok">{t.testOk(Math.round(probe.latency_ms), probe.models_discovered ?? null)}</span>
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
            <p className="lg-hint m-0 [overflow-wrap:anywhere]">{t.enableHint(<code>lg provider enable {p.id}</code>)}</p>
          )}
          <SignIn p={p} origin={origin} />
          <Section title={t.sheet.connect}>
            <CopyRows
              rows={[
                [t.launchLabel, `lg cx -P ${p.id}`],
                [t.sdkLabel, `${origin}/p/${p.id}/v1`],
              ]}
            />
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
                  <li key={c.id} className="inline-flex items-center gap-1.5 rounded-full border border-line py-1 pr-2.5 pl-1.5 text-[12px] text-fg-2">
                    <HarnessLogo id={c.id} size={16} />
                    {t.sheet.clientCount(harnessMeta(c.id).label, c.count)}
                  </li>
                ))}
              </ul>
            </Section>
          )}

          {isStatefulProvider(p) && (
            <Section title={t.sheet.quota}>
              {quota ? (
                <InstanceQuota provider={p} />
              ) : (
                <Button size="sm" onClick={() => setQuota(true)}>
                  <Gauge />
                  {t.sheet.quotaLoad}
                </Button>
              )}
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
        {/* Edge to edge, like a table in a card. */}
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
