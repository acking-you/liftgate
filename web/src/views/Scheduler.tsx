import type * as React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CircleAlert, RefreshCw, Settings2 } from "lucide-react";
import { Engine } from "@/components/scheduler/Engine";
import { Activity } from "@/components/scheduler/Activity";
import { JobTable, useJobLabel } from "@/components/scheduler/JobTable";
import { type JobRow, jobState, type SchedulerEvent } from "@/components/scheduler/model";
import { Timeline } from "@/components/scheduler/Timeline";
import { WheelSettings } from "@/components/scheduler/WheelSettings";
import { Button, Card, Dot, Loading, Note, Segmented } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import type { ViewProps } from "@/views/types";
import type { Edit, SchedulerReport } from "@/types/scheduler";

/** A report, when it arrived (`performance.now()`), and the wall clock at scheduler time 0. */
type Sample = { report: SchedulerReport; received: number; base: number };

const POLL_MS = 2500;
/** Between polls the clock runs on locally, but never further than this past the last report. */
const MAX_EXTRAPOLATION_MS = 3500;
const DAY_MS = 86_400_000;

/** A wall-clock time `Date` can hold. */
const valid = (wall: number): boolean => Number.isFinite(wall) && Math.abs(wall) <= 8.64e15;

/** Local midnight of a wall-clock time, so day differences follow the browser's time zone. */
const midnight = (ms: number): number => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
};

/**
 * The background scheduler: each job with when it runs and how its last run went, the last 20
 * hours and the next 4 as a timeline, and the event log. The wheel's own settings sit behind the
 * settings button.
 */
export function SchedulerView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { client } = useGateway();
  const { m, locale } = useI18n();
  const t = m.scheduler;
  const labelOf = useJobLabel();
  const [sample, setSample] = useState<Sample | null>(null);
  const [error, setError] = useState("");
  const [clock, setClock] = useState(0);
  const [mode, setMode] = useState<"engine" | "jobs">(arg ? "jobs" : "engine");
  const [focus, setFocus] = useState(arg ?? "");
  const [settingsOpen, setSettingsOpen] = useState(false);
  /** Bumped by every save, so a poll that started earlier cannot overwrite its answer. */
  const serial = useRef(0);
  /** The gateway client the page is showing now, so a request that outlives a switch publishes nothing. */
  const live = useRef(client);

  const publish = useCallback((report: SchedulerReport) => {
    const received = performance.now();
    setSample({ report, received, base: Date.now() - report.now });
    setClock(received);
    setError("");
  }, []);

  useEffect(() => {
    live.current = client;
    setSample(null);
    setFocus(arg ?? "");
    let pending = false;
    const poll = async () => {
      if (document.hidden || pending) return;
      pending = true;
      const version = serial.current;
      try {
        const report = await client.scheduler();
        if (version === serial.current) publish(report);
      } catch (e) {
        if (version === serial.current) setError(errorMessage(e));
      } finally {
        pending = false;
      }
    };
    void poll();
    const timer = window.setInterval(poll, POLL_MS);
    const frame = window.setInterval(() => {
      if (!document.hidden) setClock(performance.now());
    }, 1000);
    document.addEventListener("visibilitychange", poll);
    return () => {
      serial.current++;
      window.clearInterval(timer);
      window.clearInterval(frame);
      document.removeEventListener("visibilitychange", poll);
    };
  }, [arg, client, publish]);

  const save = useCallback(
    async (edit: Edit) => {
      const version = ++serial.current;
      const report = await client.scheduler(edit);
      if (version === serial.current) publish(report);
    },
    [client, publish],
  );

  const runNow = useCallback(
    async (id: string) => {
      const { run } = await client.runSchedulerJob(id);
      // The page moved to another gateway while the run started: its rows are not this one's.
      if (live.current !== client) return run;
      // Show the queued run at once instead of at the next poll.
      const version = ++serial.current;
      try {
        const report = await client.scheduler();
        if (version === serial.current && live.current === client) publish(report);
      } catch {
        /* The next poll brings it. */
      }
      return run;
    },
    [client, publish],
  );

  const clockFormat = useMemo(
    () => new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" }),
    [locale],
  );
  const shortFormat = useMemo(
    () => new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" }),
    [locale],
  );
  const dateFormat = useMemo(
    () =>
      new Intl.DateTimeFormat(locale, {
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
        hourCycle: "h23",
      }),
    [locale],
  );
  const base = sample?.base ?? 0;
  /** Scheduler time as a local clock time with seconds, for the event log and job details. */
  const timeOf = useCallback(
    (ms: number) => (valid(base + ms) ? clockFormat.format(base + ms) : "—"),
    [clockFormat, base],
  );
  /** Scheduler time as a local `HH:MM`, named yesterday or tomorrow, or dated, when not today. */
  const whenOf = useCallback(
    (ms: number) => {
      const wall = base + ms;
      if (!valid(wall)) return "—";
      const days = Math.round((midnight(wall) - midnight(Date.now())) / DAY_MS);
      if (days === 0) return shortFormat.format(wall);
      if (days === -1) return t.day.yesterday(shortFormat.format(wall));
      if (days === 1) return t.day.tomorrow(shortFormat.format(wall));
      return dateFormat.format(wall);
    },
    [base, shortFormat, dateFormat, t],
  );

  if (!sample) {
    return (
      <Card>
        {error ? (
          <Note tone="err" icon={<CircleAlert />}>
            {error}
          </Note>
        ) : (
          <Loading label={t.connecting} />
        )}
      </Card>
    );
  }

  const { report } = sample;
  const { wheel, invalid, warmup, demo } = report;
  const { tick_ms, slots, concurrency } = wheel.config;
  // Why edits are off, if they are.
  const readOnly = invalid ? t.invalid : demo === true ? t.readOnly : null;
  const time = report.now + (error ? 0 : Math.min(Math.max(clock - sample.received, 0), MAX_EXTRAPOLATION_MS));
  // A fixed order, so a row never moves under its Run now button when a deadline passes.
  const rows: JobRow[] = Object.entries(wheel.jobs).sort(([a], [b]) => a.localeCompare(b));
  const running = wheel.occupied ?? rows.filter(([, j]) => jobState(j) === "running").length;
  const next = rows
    .filter(([, j]) => jobState(j) === "waiting" && j.due !== null)
    .reduce<JobRow | undefined>(
      (best, row) => (best === undefined || (row[1].due ?? Infinity) < (best[1].due ?? Infinity) ? row : best),
      undefined,
    );
  const nextDue = next?.[1].due ?? null;

  const select = (event: SchedulerEvent) => {
    if (event.id && wheel.jobs[event.id]) setFocus(event.id);
  };

  return (
    <>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <span className="inline-flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-[13px]">
          <Dot tone={error || invalid ? "warn" : running > 0 ? "accent" : "ok"} live={running > 0} />
          <span className="text-fg">
            {running > 0
              ? t.status.running(running)
              : next && nextDue !== null
                ? t.status.next(labelOf(next[0]), whenOf(nextDue), t.jobs.in(t.span(nextDue - time)))
                : t.status.idle}
          </span>
          {wheel.levels !== undefined && (
            <span className="text-[12px] text-fg-3 max-md:hidden">
              {t.geometry(wheel.levels, slots, t.span(tick_ms), concurrency)}
            </span>
          )}
        </span>
        <Button className="ml-auto" onClick={() => navigate("updates")}>
          <RefreshCw />{m.shell.views.updates}
        </Button>
        <Button
          aria-haspopup="dialog"
          title={readOnly ?? undefined}
          disabled={readOnly !== null}
          onClick={() => setSettingsOpen(true)}
        >
          <Settings2 />
          {t.settings.title}
        </Button>
      </div>

      {error && (
        <Note tone="warn" icon={<CircleAlert />}>
          {t.disconnected} {error}
        </Note>
      )}
      {invalid && (
        <Note tone="err" icon={<CircleAlert />}>
          {t.invalid}
        </Note>
      )}
      {!warmup && <Note>{t.warmupOff}</Note>}

      <div className="flex">
        <Segmented
          value={mode}
          onChange={setMode}
          ariaLabel={t.wheel}
          options={[
            { value: "engine", label: t.engine },
            { value: "jobs", label: t.manage },
          ]}
        />
      </div>

      <div hidden={mode !== "engine"}>
        <Engine
          wheel={wheel}
          rows={rows}
          time={time}
          focus={focus}
          setFocus={setFocus}
          labelOf={labelOf}
          timeOf={timeOf}
        />
      </div>
      <div hidden={mode !== "jobs"}>
        <JobTable
          report={report}
          rows={rows}
          time={time}
          focus={focus}
          setFocus={setFocus}
          timeOf={timeOf}
          whenOf={whenOf}
          readOnly={readOnly}
          onSave={save}
          onRun={runNow}
        />
      </div>

      {rows.length > 0 && (
        <Timeline
          wheel={wheel}
          rows={rows}
          time={time}
          base={base}
          focus={focus}
          onFocus={setFocus}
          labelOf={labelOf}
          whenOf={whenOf}
        />
      )}

      <Activity wheel={wheel} focus={focus} onSelect={select} labelOf={labelOf} timeOf={timeOf} />

      <WheelSettings
        open={settingsOpen}
        onOpenChange={setSettingsOpen}
        geometry={{ tick_ms, slots, concurrency }}
        onSave={save}
      />
    </>
  );
}
