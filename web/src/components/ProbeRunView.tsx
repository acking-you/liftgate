import type * as React from "react";
import { Activity, CircleAlert, LoaderCircle, RotateCcw, Square, X } from "lucide-react";
import { LiveOutput } from "@/components/LiveOutput";
import { Button, Latency, Note, Pill, type Tone } from "@/components/ui";
import { useTicker } from "@/hooks/useTicker";
import { formatNumber } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { probePath } from "@/lib/probe-sse";
import { type ProbeRun, stopProbe } from "@/lib/probes";

/** A probe's progress and answer as it streams, with what can be done with it. */
export function ProbeRunView({
  run,
  onOpenTask,
  onRetry,
  onDismiss,
}: {
  run: ProbeRun;
  /** Opens this turn's gateway task in the Overview, where it keeps updating. */
  onOpenTask?: (taskId: string) => void;
  onRetry?: () => void;
  onDismiss?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.shell.probeRun;
  const running = run.status === "running";
  const now = useTicker(running);
  const elapsed = (run.finishedAt ?? now) - run.startedAt;
  const ttft = run.firstTokenAt === null ? null : run.firstTokenAt - run.startedAt;
  const [tone, label]: [Tone, string] = !running
    ? run.status === "done"
      ? run.incomplete ? ["warn", t[run.incomplete]] : ["ok", t.done]
      : run.status === "failed"
        ? ["err", t.failed]
        : ["warn", t.cancelled]
    : run.text
      ? ["accent", t.streaming]
      : run.thinkingChars > 0
        ? ["accent", t.thinking(formatNumber(run.thinkingChars))]
        : ["accent", t.waiting];
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <code className="lg-num text-[11.5px] break-all text-fg-3">
        {probePath(run.spec)} · {run.spec.model}
        {run.imageCount > 0 && ` · ${t.images(run.imageCount)}`}
      </code>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[12px] text-fg-3">
          <Pill tone={tone} icon={running ? <LoaderCircle className="lg-spin" /> : undefined}>
            {label}
          </Pill>
          <span className="inline-flex items-center gap-1">
            {t.ttft} {ttft === null ? <span className="text-fg-4">—</span> : <Latency ms={ttft} kind="ttft" />}
          </span>
          <span className="inline-flex items-center gap-1">
            {t.elapsed} <Latency ms={elapsed} kind="elapsed" pending={running} />
          </span>
          {run.chars > 0 && <span className="lg-num">{t.chars(formatNumber(run.chars))}</span>}
        </span>
        <span className="flex flex-wrap items-center gap-1.5">
          {running ? (
            <Button size="sm" onClick={() => stopProbe(run.id)}>
              <Square />
              {t.stop}
            </Button>
          ) : (
            onRetry && (
              <Button size="sm" onClick={onRetry} title={run.imageCount ? t.textOnlyHint : undefined}>
                <RotateCcw />
                {run.imageCount ? t.textOnly : t.retry}
              </Button>
            )
          )}
          {onOpenTask && (
            <Button
              size="sm"
              variant="ghost"
              disabled={!run.taskId}
              title={run.taskId ? t.openTaskHint : t.noTask}
              onClick={() => run.taskId && onOpenTask(run.taskId)}
            >
              <Activity />
              {t.openTask}
            </Button>
          )}
          {onDismiss && !running && (
            <Button size="sm" variant="ghost" icon aria-label={t.dismiss} title={t.dismiss} onClick={onDismiss}>
              <X />
            </Button>
          )}
        </span>
      </div>
      {run.error && (
        <Note tone="err" icon={<CircleAlert />}>
          {run.error}
        </Note>
      )}
      {(run.text || running) && (
        <LiveOutput
          title={t.answer}
          text={run.text}
          live={running}
          clipped={run.clipped}
          placeholder={run.thinkingChars > 0 ? t.thinkingWait : t.empty}
        />
      )}
    </div>
  );
}
