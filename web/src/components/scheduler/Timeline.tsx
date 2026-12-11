import type * as React from "react";
import { useMemo, useState } from "react";
import { Card, Segmented } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  finishedRuns,
  historyStart,
  isProblem,
  type JobRow,
  outcomeTone,
  plannedRuns,
  reasonsOf,
  type Run,
  runningSince,
  type Wheel,
} from "./model";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
type Range = "day" | "hour";
/**
 * The windows drawn, mostly what happened and then what is planned next: a day, or the last hour
 * for the history the gateway keeps (its latest events), which frequent jobs fill in minutes.
 */
const WINDOWS: Record<Range, { past: number; future: number; labelMinutes: number }> = {
  day: { past: 20 * HOUR, future: 4 * HOUR, labelMinutes: 240 },
  hour: { past: 50 * MINUTE, future: 10 * MINUTE, labelMinutes: 10 },
};
/** Planned runs drawn one by one; more frequent ones are drawn as a band. */
const MAX_PLANNED = 16;
/** Failed runs listed under the lanes. */
const MAX_FAILURES = 6;

const TICK_TONE = {
  ok: "bg-accent-solid",
  neutral: "bg-fg-4",
  warn: "bg-warn-solid",
  err: "bg-err-solid",
} as const;

/**
 * The last 20 hours and the next 4, one lane per job: a mark for each finished run (coloured by
 * its outcome), the running one, and the runs planned next. Failed runs are listed below with
 * their reason.
 */
export function Timeline({
  wheel,
  rows,
  time,
  base,
  focus,
  onFocus,
  labelOf,
  whenOf,
}: {
  wheel: Wheel;
  rows: readonly JobRow[];
  /** Scheduler time now. */
  time: number;
  /** Wall-clock milliseconds at scheduler time 0. */
  base: number;
  focus: string;
  onFocus: (id: string) => void;
  labelOf: (id: string) => string;
  whenOf: (ms: number) => string;
}): React.JSX.Element {
  const { m, locale } = useI18n();
  const t = m.scheduler;
  // Axis labels stay a bare HH:MM: with "Yesterday" in front they run into each other.
  const hourFormat = useMemo(
    () => new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" }),
    [locale],
  );
  const [range, setRange] = useState<Range>("day");
  const { past, future, labelMinutes } = WINDOWS[range];
  const start = time - past;
  const end = time + future;
  const span = end - start;
  const pos = (ms: number) => `${(((ms - start) / span) * 100).toFixed(3)}%`;
  const runs = useMemo(() => finishedRuns(wheel), [wheel]);
  const history = historyStart(wheel);
  const shown = runs.filter((r) => r.at >= start && r.at <= time);
  const failures = shown.filter((r) => outcomeTone(r.kind) === "err").slice(-MAX_FAILURES).reverse();

  // Whole local minutes on the label step, so labels read 04:00, 08:00… in the browser's time zone.
  const labels: number[] = [];
  const first = new Date(base + start);
  first.setSeconds(0, 0);
  for (let wall = first.getTime() + MINUTE; wall - base <= end; wall += MINUTE) {
    const d = new Date(wall);
    const at = wall - base;
    // Labels too close to an edge would be cut off, and too close to now would run into its label.
    const clear = at - start > span * 0.04 && end - at > span * 0.04 && Math.abs(at - time) > span * 0.05;
    if (clear && (d.getHours() * 60 + d.getMinutes()) % labelMinutes === 0) labels.push(at);
  }

  const tip = (run: Run): string => {
    const reasons = isProblem(run.kind) ? reasonsOf(run.details).map(t.reason) : [];
    return [`${whenOf(run.at)} · ${t.term(run.kind)}`, ...reasons].join("\n");
  };

  return (
    <Card
      title={t.timeline.title(t.span(past), t.span(future))}
      sub={t.timeline.sub}
      actions={
        <Segmented<Range>
          value={range}
          onChange={setRange}
          ariaLabel={t.timeline.range}
          options={[
            { value: "day", label: t.span(past + future) },
            { value: "hour", label: t.span(WINDOWS.hour.past + WINDOWS.hour.future) },
          ]}
        />
      }
    >
      <div className="flex flex-col gap-1">
        {rows.map(([id, job]) => {
          const mine = shown.filter((r) => r.id === id);
          const failed = mine.filter((r) => outcomeTone(r.kind) === "err").length;
          const planned = plannedRuns(job, end, MAX_PLANNED);
          const since = job.running !== null ? (runningSince(wheel, id) ?? time) : null;
          const label = labelOf(id);
          return (
            <div key={id} className="grid grid-cols-[minmax(0,8.5rem)_minmax(0,1fr)] items-center gap-3 sm:grid-cols-[minmax(0,11rem)_minmax(0,1fr)]">
              <button
                type="button"
                className={cn(
                  "truncate rounded-md px-1.5 py-0.5 text-left text-[12.5px] hover:bg-hover hover:text-fg",
                  id === focus ? "bg-hover font-medium text-fg" : "text-fg-2",
                )}
                title={t.timeline.select(label)}
                aria-label={t.timeline.select(label)}
                onClick={() => onFocus(id)}
              >
                {label}
              </button>
              <div
                role="img"
                aria-label={t.timeline.lane(label, mine.length, failed)}
                className="relative h-6 overflow-hidden rounded-[4px] bg-sunken"
              >
                {history.at > start && (
                  <span
                    className="absolute inset-y-0 left-0 bg-[repeating-linear-gradient(135deg,transparent_0_4px,var(--lg-line)_4px_5px)]"
                    style={{ width: pos(Math.min(history.at, time)) }}
                    title={history.truncated ? t.timeline.rolledOut(whenOf(history.at)) : t.timeline.started(whenOf(history.at))}
                  />
                )}
                {planned === null ? (
                  job.due !== null && (
                    <span
                      className="absolute inset-y-[7px] right-0 rounded-l-sm bg-accent-soft"
                      style={{ left: pos(Math.max(job.due, time)) }}
                      title={t.timeline.every(t.span(job.policy.period_secs * 1000))}
                    />
                  )
                ) : (
                  planned.map((at, i) => (
                    <span
                      key={`p${at}`}
                      className={cn(
                        "absolute inset-y-[5px] w-[3px] -translate-x-1/2 rounded-[1px]",
                        i === 0 ? "border border-accent-solid bg-accent-soft" : "bg-accent-soft",
                      )}
                      style={{ left: pos(Math.max(at, time)) }}
                      title={t.timeline.planned(whenOf(at))}
                    />
                  ))
                )}
                {mine.map((run) => {
                  const tone = outcomeTone(run.kind);
                  return (
                    <span
                      key={`r${run.at}${run.kind}`}
                      className={cn(
                        "absolute w-[3px] -translate-x-1/2 rounded-[1px]",
                        tone === "err" ? "inset-y-0.5" : "inset-y-[5px]",
                        TICK_TONE[tone],
                      )}
                      style={{ left: pos(run.at) }}
                      title={tip(run)}
                    />
                  );
                })}
                <span
                  className="absolute inset-y-0 w-0 border-l-2 border-dashed border-accent-solid"
                  style={{ left: pos(time) }}
                  aria-hidden="true"
                />
                {since !== null && (
                  <span
                    className="absolute inset-y-0.5 animate-[lg-pulse_1.6s_ease-in-out_infinite] w-[3px] -translate-x-1/2 rounded-[1px] bg-accent-solid"
                    style={{ left: pos(Math.max(since, start)) }}
                    title={t.timeline.runningSince(whenOf(since))}
                  />
                )}
              </div>
            </div>
          );
        })}

        {/* The axis: local hours, and where now is. */}
        <div className="grid grid-cols-[minmax(0,8.5rem)_minmax(0,1fr)] gap-3 sm:grid-cols-[minmax(0,11rem)_minmax(0,1fr)]">
          <span />
          <div className="relative h-5 text-[12px] text-fg-3" aria-hidden="true">
            {labels.map((at, i) => (
              <span
                key={at}
                className={cn("lg-num absolute top-0.5 -translate-x-1/2 whitespace-nowrap", i % 2 === 1 && "max-sm:hidden")}
                style={{ left: pos(at) }}
              >
                {hourFormat.format(base + at)}
              </span>
            ))}
            <span className="absolute top-0.5 -translate-x-1/2 font-medium whitespace-nowrap text-accent" style={{ left: pos(time) }}>
              {t.timeline.now}
            </span>
          </div>
        </div>
      </div>

      {history.at > start && (
        <p className="m-0 mt-1 text-[12px] text-fg-3">
          {history.truncated ? t.timeline.rolledOut(whenOf(history.at)) : t.timeline.started(whenOf(history.at))}
        </p>
      )}

      <div className="mt-4 border-t border-line pt-3">
        <h3 className="m-0 mb-2 text-[12px] font-medium text-fg-3">{t.timeline.failures}</h3>
        {failures.length === 0 ? (
          <p className="m-0 text-[13px] text-fg-3">{t.timeline.noFailures}</p>
        ) : (
          <ul className="m-0 flex list-none flex-col gap-2 p-0">
            {failures.map((run) => {
              const reasons = reasonsOf(run.details).map(t.reason);
              return (
                <li key={`${run.id}${run.at}`} className="rounded-lg bg-err-soft px-3 py-2 text-[13px]">
                  <span className="flex flex-wrap items-baseline gap-x-2">
                    <span className="lg-num text-[12px] text-fg-3">{whenOf(run.at)}</span>
                    <button
                      type="button"
                      className="font-medium text-fg hover:underline"
                      title={t.timeline.select(labelOf(run.id))}
                      onClick={() => onFocus(run.id)}
                    >
                      {labelOf(run.id)}
                    </button>
                    <span className="text-err">{t.term(run.kind)}</span>
                  </span>
                  {reasons.length > 0 && (
                    <span className="mt-0.5 block text-err [overflow-wrap:anywhere]">{reasons.join(" · ")}</span>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </Card>
  );
}
