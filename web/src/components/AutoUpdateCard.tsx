import type * as React from "react";
import { useEffect, useState } from "react";
import { ArrowRight, CircleAlert, CircleCheck, LoaderCircle, Play, RotateCcw } from "lucide-react";
import { HarnessLogo, LiftgateMark, ProviderLogo } from "@/components/Brand";
import { Button, Card, ConfirmButton, Dot, Loading, Note, Pill, Select, Switch, type Tone } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { errorMessage } from "@/lib/api";
import { TARGET_HARNESS, intervalChoices, updateTargets } from "@/lib/autoUpdate";
import { formatSmartTime } from "@/lib/format";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import type {
  AutoUpdateChange,
  AutoUpdateLastOutcome,
  AutoUpdateTarget,
  AutoUpdateTargetTelemetry,
} from "@/types/telemetry";

const OUTCOME_TONE: Record<AutoUpdateLastOutcome, Tone> = {
  never_checked: "neutral",
  up_to_date: "ok",
  update_available: "accent",
  updated: "ok",
  deferred_busy: "warn",
  not_installed: "neutral",
  skipped: "neutral",
  failed: "err",
  unknown: "neutral",
};

function TargetMark({ target }: { target: AutoUpdateTarget }): React.JSX.Element {
  if (target === "liftgate" || target === "sidebar") return <LiftgateMark size={20} />;
  if (target === "agy") return <ProviderLogo provider={{ id: "agy", driver: "agy_acp" }} size={20} />;
  return <HarnessLogo id={TARGET_HARNESS[target] ?? target} size={20} />;
}

function targetName(target: AutoUpdateTarget): string {
  if (target === "sidebar") return "Sidebar";
  if (target === "liftgate") return "Liftgate";
  if (target === "agy") return "Antigravity";
  return harnessMeta(TARGET_HARNESS[target] ?? target).label;
}

type Flash = { tone: "ok" | "warn" | "err"; text: string };

/**
 * The fleet's idle auto-update: a switch per managed CLI, the check interval and a run now,
 * saved where `lg auto-update` saves them. A sweep starts only while no session is active.
 */
export function AutoUpdateCard({
  onOpenScheduler,
}: {
  onOpenScheduler: () => void;
}): React.JSX.Element {
  const { client, snapshot, refresh } = useGateway();
  const summary = snapshot?.auto_update;
  const { m } = useI18n();
  const t = m.infra.sessions.fleet;
  const [busy, setBusy] = useState<string | null>(null);
  const [flash, setFlash] = useState<Flash | null>(null);

  const sweeping = summary?.sweep_in_progress === true;
  const schedule = useRevisionResource(async () => {
    const report = await client.scheduler();
    const job = report.wheel.jobs["auto-update"];
    return {
      invalid: report.invalid,
      policy: report.wheel.config.overrides["auto-update"],
      next: job?.due != null ? Date.now() + job.due - report.now : null,
      paused: job?.policy.enabled === false,
      pending: job && (job.queued || job.running != null),
    };
  }, client, String(sweeping) + "/" + String(summary?.interval_mins));
  const { reload, refreshing } = schedule;
  useEffect(() => {
    if (refreshing) return;
    const timer = window.setInterval(() => { if (!document.hidden) reload(); }, 10_000);
    return () => window.clearInterval(timer);
  }, [refreshing, reload]);
  useEffect(() => {
    if (!flash || flash.tone === "err") return;
    const timer = window.setTimeout(() => setFlash(null), 6000);
    return () => window.clearTimeout(timer);
  }, [flash]);

  const save = async (key: string, change: AutoUpdateChange): Promise<void> => {
    setBusy(key);
    setFlash(null);
    try {
      await client.setAutoUpdate(change);
      await refresh();
    } catch (err) {
      setFlash({ tone: "err", text: errorMessage(err) });
    } finally {
      setBusy(null);
    }
  };

  const runNow = async (): Promise<void> => {
    setBusy("run");
    setFlash(null);
    try {
      const { run } = await client.runSchedulerJob("auto-update");
      reload();
      setFlash(
        run === "queued"
          ? { tone: "ok", text: t.queued }
          : run === "pending"
            ? { tone: "ok", text: t.pending }
            : { tone: "warn", text: t.paused },
      );
      await refresh();
    } catch (err) {
      setFlash({ tone: "err", text: errorMessage(err) });
    } finally {
      setBusy(null);
    }
  };

  const job = schedule.data;
  const schedulerLink = (
    <button type="button" className="lg-link" onClick={onOpenScheduler}>
      {t.openScheduler} <ArrowRight />
    </button>
  );
  if (!summary?.targets.length || job?.invalid) {
    if (!snapshot && schedule.status === "loading") return <Loading />;
    return (
      <Card title={m.infra.sessions.fleetAutoUpdate}>
        <Note tone="warn" icon={<CircleAlert />}>
          {job?.invalid ? m.scheduler.invalid : schedule.error || t.missing}
        </Note>
        <div className="mt-3 flex flex-wrap items-center justify-between gap-3">
          <Button size="sm" disabled={refreshing} onClick={() => { reload(); void refresh(); }}>
            <RotateCcw />{t.retry}
          </Button>
          {schedulerLink}
        </div>
      </Card>
    );
  }

  const targets = updateTargets(summary);
  const active = summary.checking_sidebar ? "sidebar" : summary.active_target;
  const enabled = targets.filter((item) => item.enabled).length;
  const state = sweeping
    ? t.sweeping(active ? targetName(active) : "")
    : job?.paused ? t.paused
    : !enabled ? t.noTargets
    : job?.pending ? t.pending
    : summary.idle_ready ? t.idle : t.busy(summary.busy_reason ?? "");
  const locked = busy !== null || sweeping;

  const noteFor = (item: AutoUpdateTargetTelemetry): string | undefined => {
    if (item.last_status === "updated" && item.last_updated_from && item.last_updated_to) {
      return t.updated(item.last_updated_from, item.last_updated_to);
    }
    if (["failed", "skipped", "deferred_busy"].includes(item.last_status)) return item.note ?? undefined;
    if (item.target === "sidebar" && item.last_status === "update_available") {
      return t.sidebarAvailable(item.latest_seen_version ?? "");
    }
    if (item.latest_seen_version && item.latest_seen_version !== item.installed_version) {
      return t.latest(item.latest_seen_version);
    }
    return undefined;
  };

  const columns = "grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1 px-4 @2xl:grid-cols-[1.2fr_1fr_1.6fr_1fr_5.5rem]";
  return (
    <Card
      flush
      bodyClassName="@container"
      title={m.infra.sessions.fleetAutoUpdate}
      sub={t.sub}
      actions={
        <>
          <Select
            className="w-auto"
            ariaLabel={t.interval}
            disabled={locked || !!job?.policy}
            value={String(summary.interval_mins)}
            onChange={(value) => void save("interval", { interval_mins: Number(value) })}
            options={intervalChoices(summary.interval_mins).map((mins) => ({
              value: String(mins),
              label: t.every(mins),
            }))}
          />
          <Button variant="primary" size="sm" disabled={locked || !enabled || job?.paused || job?.pending} title={t.runNowHint} onClick={() => void runNow()}>
            {busy === "run" || sweeping ? <LoaderCircle className="lg-spin" /> : <Play />}
            {t.runNow}
          </Button>
        </>
      }
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 pb-3 text-[12px] text-fg-2" role="status">
        <Pill tone={enabled ? "accent" : "neutral"}>{t.enabled(enabled, targets.length)}</Pill>
        <span className="inline-flex items-center gap-1.5">
          <Dot tone={sweeping ? "accent" : job?.paused || !enabled ? "neutral" : summary.idle_ready ? "ok" : "warn"} live={sweeping} />
          {state}
        </span>
        {enabled > 0 && job?.next != null && !sweeping && !job.paused && (
          <span className="lg-num text-fg-3">{t.next(formatSmartTime(job.next))}</span>
        )}
      </div>
      {schedule.error && <div className="px-4 pb-3"><Note tone="warn">{schedule.error}</Note></div>}
      {job?.policy && !job.paused && (
        <div className="px-4 pb-3"><Note>{t.override(m.scheduler.span(job.policy.period_secs * 1000))}</Note></div>
      )}
      {flash && (
        <div className="px-4 pb-3" role="status">
          <Note tone={flash.tone} icon={flash.tone === "ok" ? <CircleCheck /> : <CircleAlert />}>
            {flash.text}
          </Note>
        </div>
      )}
      <div className={columns + " border-t border-line py-2 text-[12px] text-fg-3 @max-2xl:hidden"}>
        <span>{t.target}</span>
        <span>{t.installed}</span>
        <span>{t.statusLabel}</span>
        <span>{t.lastCheck}</span>
        <span className="text-right">{t.toggleLabel}</span>
      </div>
      <ul className="m-0 list-none divide-y divide-line border-t border-line p-0">
        {targets.map((item) => {
          const checking = sweeping && active === item.target;
          const note = noteFor(item);
          return (
            <li key={item.target} className={columns + " py-3 text-[12px] text-fg-2"}>
              <span className="flex items-center gap-2.5 text-[13px] font-medium text-fg" title={item.binary_path ?? undefined}>
                <TargetMark target={item.target} />{targetName(item.target)}
              </span>
              <span className="lg-num min-w-0 break-all @max-2xl:col-start-1">
                {item.installed_version ?? (item.last_status === "not_installed" ? t.notInstalled : "—")}
              </span>
              <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 @max-2xl:col-start-1">
                {checking ? (
                  <Pill tone="accent" icon={<LoaderCircle className="lg-spin" />}>{t.checking}</Pill>
                ) : (
                  <Pill tone={OUTCOME_TONE[item.last_status]} title={item.note ?? undefined}>
                    {t.status[item.last_status] ?? t.status.unknown}
                  </Pill>
                )}
                {note && !checking && <span className="min-w-0 text-fg-3 [overflow-wrap:anywhere]">{note}</span>}
              </div>
              <span className="lg-num text-fg-3 @max-2xl:col-start-1">
                {item.last_check_unix_ms ? (
                  <><span className="@2xl:hidden">{t.lastCheck} </span>{formatSmartTime(item.last_check_unix_ms)}</>
                ) : <span className="@max-2xl:hidden">—</span>}
              </span>
              <div className="flex items-center justify-end gap-2 @max-2xl:col-start-2 @max-2xl:row-span-4 @max-2xl:row-start-1">
                {busy === item.target && <LoaderCircle className="lg-spin size-3.5" />}
                <Switch
                  checked={item.enabled}
                  disabled={locked || item.pinned === true}
                  label={item.target === "sidebar" ? t.sidebarCheck : t.toggle(targetName(item.target))}
                  onChange={(value) => void save(item.target, { targets: { [item.target]: value } })}
                />
              </div>
              {item.pinned && <div className="col-span-full text-[11.5px] text-warn">{t.pinned}</div>}
            </li>
          );
        })}
      </ul>
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line px-4 py-2.5">
        <span className="inline-flex items-center gap-2" title={t.resetHint}>
          <ConfirmButton
            label={t.reset}
            confirmLabel={t.confirmReset}
            icon={<RotateCcw />}
            disabled={locked}
            onConfirm={() => void save("reset", { reset: true })}
          />
        </span>
        {schedulerLink}
      </div>
    </Card>
  );
}
