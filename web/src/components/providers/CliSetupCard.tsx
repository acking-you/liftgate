import type * as React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowRight,
  CheckCircle2,
  CircleAlert,
  Download,
  Globe,
  LoaderCircle,
  RefreshCw,
  Sparkles,
  SquareTerminal,
  Terminal,
  X,
} from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { Button, Note, Pill } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { ApiError, errorMessage, isUnsupported } from "@/lib/api";
import { installLine, type InstallLine } from "@/lib/host";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type {
  CliInstallJob,
  CliInstallPlan,
  CliInstallProxy,
  CliSetupResponse,
  CliTool,
  ProviderDriverKind,
} from "@/types/telemetry";

/** The drivers whose CLI the gateway can install. */
export const CLI_INSTALL_DRIVERS: readonly ProviderDriverKind[] = [
  "codex_app_server",
  "grok_acp",
  "codebuddy_acp",
  "pi_rpc",
  "omp_rpc",
];

const CLI_NAMES: Readonly<Record<CliTool, string>> = {
  codex: "Codex CLI",
  grok: "Grok Build",
  code_buddy: "CodeBuddy Code",
  pi: "Pi",
  omp: "Oh My Pi",
};

/** How often a running install is read again. */
const POLL_MS = 800;

type OpenTerminal = (command: InstallLine) => void;

function InstallCmdBox({ cmd, terminal, onTerminal, disabled, children }: {
  cmd: string;
  terminal?: CliSetupResponse["terminal"];
  onTerminal?: OpenTerminal;
  disabled: boolean;
  children?: React.ReactNode;
}): React.JSX.Element {
  const { m } = useI18n();
  const line = installLine(terminal, cmd);
  return (
    <div className="flex min-w-0 flex-wrap items-center justify-end gap-2">
      <div className="flex min-w-0 flex-[1_1_250px] items-center gap-2 rounded-lg border border-line bg-surface px-2.5 py-1.5">
        <Terminal className="size-3.5 shrink-0 text-fg-4" aria-hidden="true" />
        <code className="lg-num min-w-0 flex-1 text-[11.5px] text-fg [overflow-wrap:anywhere]">{cmd}</code>
        <CopyButton value={cmd} />
      </div>
      {onTerminal && line && (
        <Button type="button" size="sm" onClick={() => onTerminal(line)} disabled={disabled}>
          <SquareTerminal />{m.providers.addInstance.cliSetup.terminal}
        </Button>
      )}
      {children}
    </div>
  );
}

/**
 * Whether the CLI a driver runs is on the gateway host, and when it is not, how to install it:
 * the commands its publisher documents, an **Install** button for each the host can run (on the
 * gateway's own dashboard), and an optional handoff to a separately authorized host terminal.
 */
export function CliSetupCard({
  driver,
  providerId,
  onInstalled,
  onSwitchToOmp,
  onTerminal,
  returnedFromTerminal,
}: {
  driver: ProviderDriverKind;
  providerId?: string;
  /** Called once the CLI is found after an install or a Re-check. */
  onInstalled?: () => void;
  /** Pi on a Node.js too old for it: open the Oh My Pi sign-in instead. */
  onSwitchToOmp?: () => void;
  onTerminal?: OpenTerminal;
  returnedFromTerminal?: boolean;
}): React.JSX.Element | null {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers.addInstance.cliSetup;
  const pi = m.providers.addInstance.setupCard;
  const [setup, setSetup] = useState<CliSetupResponse | null>(null);
  const [job, setJob] = useState<CliInstallJob | null>(null);
  const [checkSeq, setCheckSeq] = useState(0);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  // The install a Cancel was sent for: another one that replaces it has its own button.
  const [cancellingId, setCancellingId] = useState<string | null>(null);
  const wasInstalled = useRef<boolean | null>(null);
  /** Bumped by every install started and every change of driver: an answer to an older request
   * must not undo what a newer one set. */
  const generation = useRef(0);
  /** The install this card saw running: a finished one is shown only then. */
  const [watched, setWatched] = useState<string | null>(null);
  const announce = useRef(onInstalled);
  announce.current = onInstalled;

  useEffect(() => {
    generation.current += 1;
    wasInstalled.current = null;
    setSetup(null);
    setJob(null);
    setWatched(null);
    setError(null);
    setLoadError(null);
  }, [driver, providerId]);

  useEffect(() => {
    let cancelled = false;
    const asked = generation.current;
    setChecking(true);
    client
      .cliSetup(driver, providerId)
      .then((res) => {
        if (cancelled) return;
        setSetup(res);
        setLoadError(null);
        // An install started since this was asked is newer than the job it names.
        if (asked === generation.current) setJob(res.job ?? null);
        // A CLI that appears while the dialog is open (an install, a Re-check) is news to it.
        if (res.installed && wasInstalled.current === false) announce.current?.();
        wasInstalled.current = res.installed;
      })
      .catch((e: unknown) => {
        // A gateway older than this page has no such check: the dialog goes on without it.
        if (!cancelled && !isUnsupported(e)) setLoadError(errorMessage(e));
      })
      .finally(() => {
        if (!cancelled) setChecking(false);
      });
    return () => {
      cancelled = true;
    };
  }, [client, driver, providerId, checkSeq]);

  const running = job?.state === "running";
  const jobId = job?.id;
  useEffect(() => {
    if (running && jobId !== undefined) {
      setWatched(jobId);
      // A note about an earlier attempt no longer holds.
      setError(null);
    }
  }, [running, jobId]);
  useEffect(() => {
    if (!running || jobId === undefined) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = (): void => {
      client
        .cliInstallStatus()
        .then(({ job: next }) => {
          if (cancelled) return;
          if (!next || next.id !== jobId) {
            // The gateway restarted, or another install replaced this one: ask afresh.
            if (!next) setJob(null);
            setCheckSeq((n) => n + 1);
            return;
          }
          setJob(next);
          if (next.state === "running") timer = setTimeout(poll, POLL_MS);
          else setCheckSeq((n) => n + 1);
        })
        .catch(() => {
          if (!cancelled) timer = setTimeout(poll, POLL_MS * 3);
        });
    };
    timer = setTimeout(poll, POLL_MS);
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [client, running, jobId]);

  const recheck = useCallback(() => {
    setError(null);
    setCheckSeq((n) => n + 1);
  }, []);

  const install = useCallback(
    (plan: CliInstallPlan) => {
      generation.current += 1;
      const mine = generation.current;
      setStarting(true);
      setError(null);
      client
        .startCliInstall(driver, plan.method, providerId)
        .then(({ job: started }) => {
          if (mine === generation.current) setJob(started);
        })
        .catch((e: unknown) => {
          if (mine !== generation.current) return;
          const known = e instanceof ApiError && e.code ? t.startErrors[e.code] : undefined;
          setError(known ?? errorMessage(e));
          if (e instanceof ApiError && e.code === "install_running") setCheckSeq((n) => n + 1);
        })
        .finally(() => setStarting(false));
    },
    [client, driver, providerId, t],
  );

  // The install takes a moment to stop after the gateway answers: Cancel stays pressed until then.
  const cancelling = running && cancellingId !== null && cancellingId === jobId;
  // Stops the install this card shows, never one that has since replaced it.
  const cancel = useCallback(() => {
    if (jobId === undefined) return;
    setCancellingId(jobId);
    client
      .cancelCliInstall(jobId)
      .then(({ cancelled }) => {
        // It had ended, or another install took its place: show what runs now.
        if (!cancelled) {
          setCancellingId((id) => (id === jobId ? null : id));
          setCheckSeq((n) => n + 1);
        }
      })
      .catch((e: unknown) => {
        setCancellingId((id) => (id === jobId ? null : id));
        setError(t.cancelFailed(errorMessage(e)));
      });
  }, [client, jobId, t]);

  if (!setup || setup.driver !== driver) {
    if (returnedFromTerminal && checking) return <div role="status" className="lg-hint">{t.stages.checking}…</div>;
    if (!loadError) return null;
    return (
      <Note tone="err" icon={<CircleAlert />}>
        <span className="inline-flex flex-wrap items-center gap-2">
          {t.loadFailed(loadError)}
          <Button type="button" size="sm" variant="ghost" disabled={checking} onClick={recheck}>
            <RefreshCw className={checking ? "lg-spin size-3.5" : "size-3.5"} />
            {pi.recheck}
          </Button>
        </span>
      </Note>
    );
  }
  // An install that ended before this card saw it run is not news here.
  const shown = job && (job.state === "running" || job.id === watched) ? job : null;
  if (setup.installed && !shown) {
    return returnedFromTerminal ? (
      <div role="status"><Note tone="ok" icon={<CheckCircle2 />}>{t.detected(CLI_NAMES[setup.tool])}</Note></div>
    ) : null;
  }

  const piSetup = setup.pi_setup;
  const title =
    setup.tool === "pi"
      ? piSetup?.pi_version
        ? pi.piOutdatedTitle(piSetup.pi_version, piSetup.min_pi_version)
        : pi.piMissingTitle
      : setup.tool === "omp"
        ? pi.ompMissingTitle
        : t.missingTitle(CLI_NAMES[setup.tool], setup.program);
  const firstRunnable = setup.plans.findIndex((plan) => !plan.blocked);
  // Pi on a Node.js too old for it: its own commands follow the advice below, and every plan
  // would only say the same thing again.
  const piNeedsNode = setup.tool === "pi" && !!piSetup && !piSetup.node_runs_pi;
  const terminal = client.host && onTerminal ? setup.terminal : null;
  const actions = { terminal, onTerminal, disabled: running || starting };
  const canPrefill = terminal && (piNeedsNode || setup.plans.some(({ command }) => installLine(terminal, command)));
  const managed = setup.can_install && !piNeedsNode && firstRunnable >= 0;
  // An install that just ended off `PATH` says so itself.
  const offPathShown = shown?.state === "succeeded" && !shown.on_path;
  // The host has it now, but this instance still runs a command that is missing: known only
  // once the setup was looked at again after the install ended (it may have made that command).
  const lookedAfter = !!shown && setup.job?.id === shown.id && setup.job.state !== "running";
  const hostOnly = lookedAfter && !setup.installed && !!setup.configured_command;
  const hostOnlyShown = hostOnly && shown?.state === "succeeded";

  return (
    <div
      className={cn(
        "flex flex-col gap-2.5 rounded-xl border p-3.5 text-[12px] text-fg-2",
        setup.installed ? "border-ok/40 bg-ok-soft/30" : "border-warn/40 bg-warn-soft/40",
      )}
    >
      {!setup.installed && (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="font-semibold text-fg">{title}</span>
            <Button type="button" size="sm" variant="ghost" disabled={checking} onClick={recheck}>
              <RefreshCw className={checking ? "lg-spin size-3.5" : "size-3.5"} />
              {pi.recheck}
            </Button>
          </div>
          <p className="m-0">
            {!canPrefill ? t.intro : !piNeedsNode && firstRunnable < 0 ? t.prerequisiteHint : t.terminalHint}
          </p>
          {setup.configured_command && <p className="m-0 text-warn">{t.configuredMissing(setup.configured_command)}</p>}
          {setup.configured_command && setup.host_path && !hostOnlyShown && (
            <p className="m-0 text-warn">{t.hostHasIt(setup.host_path)}</p>
          )}
          {setup.found_off_path && !offPathShown && <p className="m-0 text-warn">{t.offPath(setup.found_off_path)}</p>}

          {piNeedsNode && piSetup && (
            <>
              <p className="m-0 text-warn">{pi.piNodeTooOld(piSetup.node_version ?? null, piSetup.min_node_version)}</p>
              <div className="flex flex-col gap-2 rounded-lg border border-accent-solid/35 bg-accent-soft/35 p-2.5">
                <p className="m-0 font-medium text-fg">
                  {piSetup.omp_installed ? pi.recommendOmpInstalled : pi.recommendOmpInstall}
                </p>
                {!piSetup.omp_installed && <InstallCmdBox cmd={piSetup.omp_install_command} {...actions} />}
                {onSwitchToOmp && (
                  <div>
                    <Button type="button" size="sm" variant="primary" onClick={onSwitchToOmp}>
                      <Sparkles className="size-3.5" />
                      {pi.switchToOmp}
                      <ArrowRight className="size-3.5" />
                    </Button>
                  </div>
                )}
              </div>
              <div className="flex flex-col gap-1.5">
                <span className="text-[11.5px] text-fg-3">{pi.upgradeNodeAndInstallPi(piSetup.min_node_version)}</span>
                <InstallCmdBox cmd={`${piSetup.node_upgrade_command} && ${piSetup.pi_install_command}`} {...actions} />
              </div>
            </>
          )}

          {setup.plans.length > 0 && !piNeedsNode && (
            <div className="flex flex-col gap-2">
              {!setup.can_install && !canPrefill && <span>{t.runOnHostOnly}</span>}
              {setup.plans.map((plan, index) => (
                <PlanRow
                  key={plan.method}
                  plan={plan}
                  recommended={index === firstRunnable && setup.plans.length > 1}
                  onInstall={setup.can_install ? () => install(plan) : undefined}
                  {...actions}
                />
              ))}
            </div>
          )}

          {(managed || (!setup.can_install && !canPrefill)) && (
            <div className="flex flex-wrap items-center gap-1 text-[11.5px] text-fg-3">
              {managed ? <>{canPrefill && t.install}<ProxyLine proxy={setup.proxy} /></> : t.remoteHint}
            </div>
          )}
        </>
      )}

      {shown && <InstallProgress job={shown} hostOnly={hostOnly} onCancel={cancel} cancelling={cancelling} />}

      {error && (
        <Note tone="err" icon={<CircleAlert />}>
          {error}
        </Note>
      )}
    </div>
  );
}

function PlanRow({
  plan,
  recommended,
  onInstall,
  terminal,
  onTerminal,
  disabled,
}: {
  plan: CliInstallPlan;
  recommended: boolean;
  onInstall?: () => void;
  terminal?: CliSetupResponse["terminal"];
  onTerminal?: OpenTerminal;
  disabled: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.addInstance.cliSetup;
  const blocked = plan.blocked;
  const reason = !blocked
    ? null
    : blocked.kind === "missing"
      ? t.blockedMissing(blocked.program)
      : t.blockedNode(blocked.found ?? null, blocked.needed);
  return (
    <div className="flex flex-col gap-1.5" data-blocked={blocked ? "true" : undefined}>
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-medium text-fg">{t.methods[plan.method]}</span>
        {recommended && <Pill tone="accent">{t.recommended}</Pill>}
        {reason && <span className="text-[11.5px] text-fg-3">{reason}</span>}
      </div>
      <InstallCmdBox cmd={plan.command} terminal={terminal} onTerminal={onTerminal} disabled={disabled}>
        {onInstall && !blocked && (
          <Button type="button" size="sm" variant={recommended ? "primary" : undefined} disabled={disabled} onClick={onInstall}>
            <Download className="size-3.5" />
            {t.install}
          </Button>
        )}
      </InstallCmdBox>
    </div>
  );
}

function ProxyLine({ proxy }: { proxy: CliInstallProxy }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.addInstance.cliSetup.proxy;
  return (
    <span className="inline-flex items-center gap-1">
      <Globe className="size-3.5 shrink-0" aria-hidden="true" />
      {proxy.source === "unset"
        ? t.unset
        : proxy.source === "direct" || !proxy.host
          ? t.direct
          : proxy.source === "liftgate"
            ? t.liftgate(proxy.host)
            : t.environment(proxy.host)}
    </span>
  );
}

function InstallProgress({
  job,
  hostOnly,
  onCancel,
  cancelling,
}: {
  job: CliInstallJob;
  /** The instance's configured command is missing, so a success here is the host's only. */
  hostOnly: boolean;
  onCancel: () => void;
  cancelling: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.addInstance.cliSetup;
  const [now, setNow] = useState(() => Date.now());
  const running = job.state === "running";
  // The gateway's clock and this page's may differ: count on from when this snapshot came.
  const heardAt = useMemo(() => Date.now(), [job]);
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [running]);
  const elapsedMs = job.elapsed_ms + (running ? Math.max(0, now - heardAt) : 0);
  const seconds = Math.max(0, Math.round(elapsedMs / 1000));
  const logRef = useRef<HTMLPreElement>(null);
  useEffect(() => {
    const pre = logRef.current;
    // Keeps the newest lines in view, unless the reader scrolled up to older ones.
    if (pre && pre.scrollHeight - pre.scrollTop - pre.clientHeight < 48) pre.scrollTop = pre.scrollHeight;
  }, [job.log]);
  const percent = running && job.percent != null ? Math.min(100, Math.max(0, job.percent)) : null;
  const failure = job.failure;
  const outcome =
    job.state === "succeeded"
      ? !job.on_path
        ? t.succeededOffPath(job.installed_path ?? "")
        : hostOnly
          ? t.succeededHostOnly(job.installed_path ?? "")
          : t.succeeded(job.installed_path ?? "")
      : job.state === "cancelled"
        ? t.cancelled
        : !failure
          ? null
          : failure.kind === "exited"
            ? t.failedExited(failure.code ?? null)
            : failure.kind === "spawn"
              ? t.failedSpawn
              : failure.kind === "timed_out"
                ? t.failedTimedOut
                : failure.kind === "lost"
                  ? t.failedLost
                  : t.failedNotFound;
  const tone = job.state === "succeeded" ? (job.on_path && !hostOnly ? "text-ok" : "text-warn") : job.state === "cancelled" ? "text-fg-2" : "text-err";
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-line bg-surface p-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="inline-flex items-center gap-1.5 font-medium text-fg">
          {running ? (
            <LoaderCircle className="lg-spin size-3.5" aria-hidden="true" />
          ) : job.state === "succeeded" ? (
            <CheckCircle2 className="size-3.5 text-ok" aria-hidden="true" />
          ) : (
            <CircleAlert className="size-3.5 text-err" aria-hidden="true" />
          )}
          {running
            ? `${t.installing(t.methods[job.method])} · ${t.stages[job.stage]}${percent != null ? ` ${Math.round(percent)}%` : ""}`
            : t.methods[job.method]}
          <span className="lg-num text-[11.5px] font-normal text-fg-3">{t.elapsed(seconds)}</span>
        </span>
        {running && (
          <Button type="button" size="sm" variant="ghost" disabled={cancelling} onClick={onCancel}>
            <X className="size-3.5" />
            {t.cancel}
          </Button>
        )}
      </div>
      {running && (
        <div
          className="lg-meter"
          data-indeterminate={percent == null ? "true" : undefined}
          role="progressbar"
          aria-label={t.stages[job.stage]}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? undefined}
        >
          <span style={percent != null ? { width: `${percent}%` } : undefined} />
        </div>
      )}
      {/* Read out when the install ends, which may be minutes after it started. */}
      <p className={cn("m-0", outcome ? tone : "sr-only")} role="status" aria-live="polite">
        {outcome ?? ""}
      </p>
      <ProxyLine proxy={job.proxy} />
      <details className="text-[11.5px]" open={!running && job.state === "failed"}>
        <summary className="cursor-pointer text-fg-3">{t.output}</summary>
        <pre ref={logRef} className="lg-num mt-1.5 max-h-[180px] overflow-auto whitespace-pre-wrap rounded-md bg-sunken p-2 text-[11px] text-fg-2">
          {job.log.length > 0 ? job.log.join("\n") : t.noOutput}
        </pre>
      </details>
    </div>
  );
}
