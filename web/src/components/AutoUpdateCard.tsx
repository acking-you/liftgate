import type * as React from "react";
import { useState } from "react";
import { ArrowRight, CircleAlert, CircleCheck, LoaderCircle, Play, RotateCcw } from "lucide-react";
import { HarnessLogo, LiftgateMark, ProviderLogo } from "@/components/Brand";
import { Button, Card, ConfirmButton, Note, Pill, Select, Switch, type Tone } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { TARGET_HARNESS, intervalChoices } from "@/lib/autoUpdate";
import { formatSmartTime } from "@/lib/format";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import type {
  AutoUpdateChange,
  AutoUpdateLastOutcome,
  AutoUpdateTarget,
  AutoUpdateTargetTelemetry,
  AutoUpdateTelemetrySummary,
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
  if (target === "liftgate") return <LiftgateMark size={20} />;
  if (target === "agy") return <ProviderLogo provider={{ id: "agy", driver: "agy_acp" }} size={20} />;
  return <HarnessLogo id={TARGET_HARNESS[target] ?? target} size={20} />;
}

const targetName = (target: AutoUpdateTarget): string =>
  target === "liftgate" || target === "agy" ? (target === "liftgate" ? "lg" : "agy") : harnessMeta(TARGET_HARNESS[target] ?? target).label;

type Flash = { tone: "ok" | "warn" | "err"; text: string };

/**
 * The fleet's idle auto-update: a switch per managed CLI, the check interval and a run now,
 * saved where `lg auto-update` saves them. A sweep starts only while no session is active.
 */
export function AutoUpdateCard({
  summary,
  onOpenScheduler,
}: {
  summary: AutoUpdateTelemetrySummary;
  onOpenScheduler: () => void;
}): React.JSX.Element {
  const { client, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.infra.sessions.fleet;
  const [busy, setBusy] = useState<string | null>(null);
  const [flash, setFlash] = useState<Flash | null>(null);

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

  const sweeping = summary.sweep_in_progress === true;
  const state = sweeping
    ? t.sweeping(summary.active_target ? targetName(summary.active_target) : "")
    : summary.idle_ready
      ? t.idle
      : t.busy(summary.busy_reason ?? "");

  const details = (item: AutoUpdateTargetTelemetry): string => {
    // A version the gateway has not read yet (before its first sweep) is left out, not called missing.
    const parts: string[] = [];
    if (item.installed_version) parts.push(`v${item.installed_version}`);
    else if (item.last_status === "not_installed") parts.push(t.notInstalled);
    if (item.last_status === "updated" && item.last_updated_from && item.last_updated_to) {
      parts.push(t.updated(item.last_updated_from, item.last_updated_to));
    } else if (item.latest_seen_version && item.latest_seen_version !== item.installed_version) {
      parts.push(t.latest(item.latest_seen_version));
    }
    if (item.last_status === "failed" && item.note) parts.push(item.note);
    if (item.last_check_unix_ms) parts.push(t.checked(formatSmartTime(item.last_check_unix_ms)));
    return parts.join(" · ");
  };

  return (
    <Card
      flush
      title={m.infra.sessions.fleetAutoUpdate}
      sub={`${t.sub} ${state}`}
      actions={
        <>
          <Select
            className="w-auto"
            ariaLabel={t.interval}
            value={String(summary.interval_mins)}
            onChange={(value) => void save("interval", { interval_mins: Number(value) })}
            options={intervalChoices(summary.interval_mins).map((mins) => ({
              value: String(mins),
              label: t.every(mins),
            }))}
          />
          <Button size="sm" disabled={busy !== null || sweeping} title={t.runNowHint} onClick={() => void runNow()}>
            {busy === "run" || sweeping ? <LoaderCircle className="lg-spin" /> : <Play />}
            {t.runNow}
          </Button>
        </>
      }
    >
      {flash && (
        <div className="px-4 pb-3">
          <Note tone={flash.tone} icon={flash.tone === "ok" ? <CircleCheck /> : <CircleAlert />}>
            {flash.text}
          </Note>
        </div>
      )}
      <ul className="m-0 list-none divide-y divide-line border-t border-line p-0">
        {summary.targets.map((item) => {
          const checking = sweeping && summary.active_target === item.target;
          return (
            <li key={item.target} className="flex min-w-0 items-center gap-3 px-4 py-2.5">
              <TargetMark target={item.target} />
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[13px] font-medium text-fg">{targetName(item.target)}</span>
                  {checking ? (
                    <Pill tone="accent" icon={<LoaderCircle className="lg-spin" />}>
                      {t.checking}
                    </Pill>
                  ) : (
                    <Pill tone={OUTCOME_TONE[item.last_status]}>{t.status[item.last_status]}</Pill>
                  )}
                </div>
                <div className="lg-num truncate text-[12px] text-fg-3" title={item.note ?? item.binary_path ?? undefined}>
                  {details(item)}
                </div>
                {item.pinned && <div className="text-[11.5px] text-warn">{t.pinned}</div>}
              </div>
              <Switch
                checked={item.enabled}
                disabled={busy !== null || item.pinned === true}
                label={t.toggle(targetName(item.target))}
                onChange={(enabled) => void save(item.target, { targets: { [item.target]: enabled } })}
              />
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
            disabled={busy !== null}
            onConfirm={() => void save("reset", { reset: true })}
          />
        </span>
        <button type="button" className="lg-link" onClick={onOpenScheduler}>
          {t.openScheduler}
          <ArrowRight />
        </button>
      </div>
    </Card>
  );
}
