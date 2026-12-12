import { useState } from "react";
import { ArrowRight, ChevronLeft, ChevronRight, Radio } from "lucide-react";
import { Button, Card, Dot } from "@/components/ui";
import { formatDurationMs } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import {
  groupColor,
  isProblem,
  jobState,
  outcomeTone,
  reasonsOf,
  runDurations,
  runningSince,
  type JobRow,
  type SchedulerEvent,
  type Wheel,
} from "./model";
import type { Address } from "@/types/scheduler";

const location = ([level, slot]: Address) => "L" + level + " · " + slot;
const angle = (slot: number, slots: number) => (360 * slot) / slots;

type EngineProps = {
  wheel: Wheel;
  rows: JobRow[];
  time: number;
  focus: string;
  setFocus: (id: string) => void;
  labelOf: (id: string) => string;
  timeOf: (ms: number) => string;
};

/** Addresses are physical buckets. Only L1 uses the configured slot count. */
function Rings({ wheel, rows, focus, labelOf, setFocus }: EngineProps) {
  const t = useI18n().m.scheduler;
  const levels = Math.max(1, Math.min(11, wheel.levels ?? 0), ...rows.map(([, j]) => Math.min(11, j.bucket?.[0] ?? 0)));
  const first = wheel.config.slots;
  const buckets = new Map<string, JobRow[]>();
  for (const row of rows) {
    if (!row[1].bucket) continue;
    const key = location(row[1].bucket);
    const group = buckets.get(key) ?? [];
    group.push(row);
    buckets.set(key, group);
  }
  return (
    <div className="mx-auto w-full max-w-[270px] self-center">
      <svg viewBox="-135 -135 270 270" className="block w-full" aria-label={t.wheel} role="group">
        {Array.from({ length: levels }, (_, i) => {
          const slots = i === 0 ? first : 64;
          const cursor = i === 0 ? wheel.cursor : Math.floor(wheel.cursor / (first * 64 ** (i - 1)));
          const radius = 113 - i * (65 / Math.max(2, levels - 1));
          const gap = Math.min(8, 48 / levels);
          return (
            <g key={i}>
              <circle
                r={radius}
                fill="none"
                stroke="var(--lg-line)"
                strokeWidth={gap}
                strokeDasharray={[(Math.PI * radius * 1.48) / slots, (Math.PI * radius * 0.52) / slots].join(" ")}
                transform={"rotate(" + (-90 - 135 / slots) + ")"}
              />
              <g transform={"rotate(" + angle(cursor % slots, slots) + ")"}>
                <path
                  d={"M0 " + (-radius - gap) + "v" + gap * 2}
                  stroke="var(--lg-accent)"
                  strokeWidth={3}
                  strokeLinecap="round"
                />
              </g>
              {[...buckets.entries()].map(([key, group]) => {
                const item = group[0];
                const address = item?.[1].bucket;
                if (!item || !address || address[0] !== i + 1) return null;
                const selected = group.findIndex(([id]) => id === focus);
                const next = group[(selected + 1) % group.length] ?? item;
                return (
                  <g
                    key={key}
                    className="cursor-pointer"
                    transform={"rotate(" + angle(address[1], slots) + ") translate(0 " + -radius + ")"}
                    role="button"
                    tabIndex={0}
                    aria-pressed={selected >= 0}
                    aria-label={key + " · " + group.map(([id]) => labelOf(id)).join(", ")}
                    onClick={() => setFocus(next[0])}
                    onKeyDown={(key) => {
                      if (key.key === "Enter" || key.key === " ") {
                        key.preventDefault();
                        setFocus(next[0]);
                      }
                    }}
                  >
                    <title>{key + " · " + group.map(([id]) => labelOf(id)).join(", ")}</title>
                    <circle r={10} fill="transparent" stroke={selected >= 0 ? "var(--lg-accent)" : "none"} />
                    <circle
                      r={group.length > 1 ? 7 : 5}
                      fill={groupColor(item[1].group)}
                      stroke="var(--lg-raised)"
                      strokeWidth={1.5}
                    />
                  </g>
                );
              })}
            </g>
          );
        })}
        <text textAnchor="middle" y="-5" fill="var(--lg-fg)" fontWeight="600" fontSize="20">
          #{wheel.cursor % first}
        </text>
        <text textAnchor="middle" y="14" fill="var(--lg-fg-3)" fontSize="11">
          L1 · {formatDurationMs(wheel.config.tick_ms)}
        </text>
      </svg>
      <div className="text-center text-[11.5px] text-fg-3">{t.ringHint}</div>
    </div>
  );
}

/** Freeze only the selected job's event list. The wheel above always shows the latest sample. */
function Replay({ events, label, timeOf }: { events: SchedulerEvent[]; label: string; timeOf: EngineProps["timeOf"] }) {
  const t = useI18n().m.scheduler;
  const [frozen, setFrozen] = useState<{ list: SchedulerEvent[]; index: number } | null>(null);
  const list = frozen?.list ?? events;
  const index = frozen?.index ?? list.length - 1;
  const e = list[index];
  const step = (i: number) => setFrozen({ list, index: i });
  if (!e)
    return (
      <p className="lg-hint">
        {label} · {t.activity.empty}
      </p>
    );
  const left = Math.max(0, Math.min(index - 2, list.length - 5));
  const duration = runDurations(list).get(e.seq);
  const reason = reasonsOf(e.details).map(t.reason).join(" · ");
  return (
    <div className="flex min-w-0 flex-col gap-2 border-t border-line px-4 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <strong className="text-[13px]">{t.playback}</strong>
        <span className="lg-clip text-[13px] text-fg-2">{label}</span>
        <span className="ml-auto flex items-center gap-1">
          <Button size="sm" variant="ghost" aria-label={t.prev} disabled={!index} onClick={() => step(index - 1)}>
            <ChevronLeft />
          </Button>
          <span className="lg-num text-xs">
            {index + 1} / {list.length}
          </span>
          <Button
            size="sm"
            variant="ghost"
            aria-label={t.nextEvent}
            disabled={index + 1 === list.length}
            onClick={() => step(index + 1)}
          >
            <ChevronRight />
          </Button>
          <Button size="sm" disabled={!frozen} onClick={() => setFrozen(null)}>
            <Radio />
            {t.latest}
          </Button>
        </span>
      </div>
      <div className="flex items-center gap-1 overflow-x-auto py-1 sm:gap-2">
        {list.slice(left, left + 5).map((event, i) => (
          <div
            key={event.seq}
            className={
              "flex min-w-0 flex-1 items-center gap-1 sm:gap-2 " +
              (Math.abs(left + i - index) > 1 ? "max-sm:hidden" : "")
            }
          >
            {i > 0 && <ArrowRight aria-hidden className="size-3 shrink-0 text-fg-4 max-sm:hidden" />}
            <button
              aria-pressed={event.seq === e.seq}
              onClick={() => step(left + i)}
              className="flex min-w-0 flex-1 cursor-pointer flex-col items-center gap-1 rounded-lg bg-canvas px-2 py-2 text-xs hover:bg-hover aria-pressed:bg-accent-soft aria-pressed:text-accent"
            >
              <span className="flex max-w-full items-center gap-1">
                <Dot tone={outcomeTone(event.kind)} />
                <span className="lg-clip">{t.term(event.kind)}</span>
              </span>
              <span className="lg-num text-[11px] text-fg-3">{timeOf(event.at)}</span>
            </button>
          </div>
        ))}
      </div>
      <input
        type="range"
        min={0}
        max={list.length - 1}
        value={index}
        aria-label={t.playback}
        className="w-full cursor-pointer rounded-full accent-accent"
        onChange={(ev) => step(Number(ev.target.value))}
      />
      <div className="flex flex-wrap items-baseline gap-2 text-xs text-fg-3">
        <span className="lg-num">
          {timeOf(e.at)} · #{e.seq}
        </span>
        {e.from && <code>{location(e.from)} →</code>}
        <strong className={isProblem(e.kind) ? "text-warn" : "text-fg"}>{t.term(e.kind)}</strong>
        {e.to && <code>→ {location(e.to)}</code>}
        {e.due != null && <span>{t.jobs.next(timeOf(e.due))}</span>}
        {duration !== undefined && (
          <span>
            {t.jobs.col.duration} {formatDurationMs(duration)}
          </span>
        )}
        {frozen && <span>{t.pausedReplay}</span>}
        {reason && <span className="text-warn [overflow-wrap:anywhere]">{reason}</span>}
      </div>
    </div>
  );
}

export function Engine(props: EngineProps) {
  const t = useI18n().m.scheduler;
  const { wheel, rows, labelOf, setFocus, time, timeOf } = props;
  const waiting = rows
    .filter(([, job]) => jobState(job) === "waiting")
    .sort((a, b) => (a[1].due ?? 0) - (b[1].due ?? 0));
  // Older gateways have job flags only. Never infer queue positions from the clock.
  const queued = wheel.queue
    ? wheel.queue.flatMap((id): JobRow[] => {
        const job = wheel.jobs[id];
        return job?.queued ? [[id, job]] : [];
      })
    : rows.filter(([, job]) => jobState(job) === "queued");
  const queuedAt = new Map(wheel.events.filter((e) => e.kind === "queued").map((e) => [e.id, e.at]));
  const running = rows.filter(([, job]) => jobState(job) === "running");
  const problems = rows.filter(([, job]) => isProblem(job.last));
  const focus = wheel.jobs[props.focus] ? props.focus : ((running[0] ?? queued[0] ?? waiting[0] ?? rows[0])?.[0] ?? "");
  const capacity = wheel.config.concurrency;
  const occupied = wheel.occupied ?? running.length;
  const draining = Math.max(0, occupied - running.length);

  const lane = (title: string, jobs: JobRow[], empty: string, workers = false) => (
    <div className="min-w-0">
      <div className="mb-2 flex items-center justify-between gap-2 text-[12.5px] font-medium">
        {title}
        <span className="lg-num text-fg-3">{workers ? occupied + " / " + capacity : jobs.length}</span>
      </div>
      {workers && (
        <div
          className="mb-3 flex gap-1"
          role="meter"
          aria-label={title}
          aria-valuenow={occupied}
          aria-valuemin={0}
          aria-valuemax={Math.max(capacity, occupied)}
        >
          {Array.from({ length: Math.min(64, capacity) }, (_, i) => (
            <span key={i} className={"h-1.5 flex-1 rounded-sm " + (i < occupied ? "bg-accent" : "bg-line")} />
          ))}
        </div>
      )}
      <div className="flex max-h-60 flex-col gap-1 overflow-y-auto">
        {workers && draining > 0 && <span className="text-xs text-warn">{t.draining(draining)}</span>}
        {!jobs.length && !(workers && occupied) && <span className="py-2 text-xs text-fg-4">{empty}</span>}
        {jobs.map(([id, job], position) => {
          const since = job.queued ? queuedAt.get(id) : undefined;
          const start = job.running != null ? runningSince(wheel, id) : null;
          const why = reasonsOf(job.details).map(t.reason).join(" · ");
          const delta = (job.due ?? 0) - time;
          return (
            <button
              key={id}
              onClick={() => setFocus(id)}
              aria-pressed={focus === id}
              className="flex w-full shrink-0 flex-col gap-1 rounded-lg border border-transparent px-2 py-2 text-left hover:bg-hover aria-pressed:border-accent aria-pressed:bg-hover"
            >
              <span className="flex w-full items-center gap-1.5">
                <span className="size-2 shrink-0 rounded-full" style={{ background: groupColor(job.group) }} />
                {job.queued && wheel.queue && title === t.queue && <small>#{position + 1}</small>}
                <span className="truncate text-[12.5px]">{labelOf(id)}</span>
                {job.bucket && <code className="ml-auto shrink-0 text-[11px] text-fg-3">{location(job.bucket)}</code>}
              </span>
              <span className="lg-num flex flex-wrap items-center gap-1.5 pl-3.5 text-[11.5px] text-fg-3">
                {job.running !== null ? (
                  <>
                    <Dot tone="accent" live />
                    {start === null ? t.jobs.state.running : formatDurationMs(Math.max(0, time - start))}
                  </>
                ) : since !== undefined ? (
                  t.queuedSince + " " + formatDurationMs(Math.max(0, time - since))
                ) : job.queued ? (
                  t.jobs.state.queued
                ) : job.due != null ? (
                  delta > 0 ? (
                    t.jobs.in(t.span(delta))
                  ) : (
                    t.due
                  )
                ) : (
                  t.jobs.state.paused
                )}
                {job.retry && <span className="text-warn">{t.jobs.kind.retry}</span>}
                {job.last && <span className={isProblem(job.last) ? "text-warn" : ""}>· {t.term(job.last)}</span>}
              </span>
              {why && focus === id && <span className="pl-3.5 text-xs text-warn [overflow-wrap:anywhere]">{why}</span>}
            </button>
          );
        })}
      </div>
    </div>
  );
  return (
    <Card title={t.wheel} sub={t.sample} flush>
      <div className="grid min-w-0 gap-5 p-4 sm:grid-cols-2 xl:grid-cols-[1fr_1fr_0.8fr_1fr]">
        <Rings {...props} focus={focus} />
        {lane(t.deadlines, waiting, t.status.idle)}
        {lane(t.queue, queued, t.emptyQueue)}
        <div className="flex min-w-0 flex-col gap-4">
          {lane(t.workers, running, t.idle, true)}
          {lane(t.attention, problems, t.activity.noFailures)}
        </div>
      </div>
      {focus && (
        <Replay
          key={focus}
          label={labelOf(focus)}
          events={wheel.events.filter((e) => e.id === focus)}
          timeOf={timeOf}
        />
      )}
    </Card>
  );
}
