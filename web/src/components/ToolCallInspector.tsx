import { TransportBadge } from "@/components/TransportBadge";
import * as React from "react";
import { useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  CircleAlert,
  Filter,
  GitCompare,
  Library,
  LoaderCircle,
  Scissors,
  ShieldAlert,
  Sparkles,
  Wrench,
} from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { ToolResultComparison } from "@/components/ToolResultComparison";
import { RouteFlow, ToolGlyph, ToolInputView } from "@/components/ToolExchange";
import { Button, Figure, HarnessBadge, Latency, Note, Pill, Segmented } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { byteLength, formatBytes, formatDurationMs, formatNumber, formatSmartTime, shortId } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import {
  codexBatchInput,
  displayToolName,
  errorKindLabel,
  isFailure,
  recordKind,
} from "@/lib/toolcalls";
import type { ToolCallDetail, ToolCallRecord } from "@/types/telemetry";

export function StatusPill({ record }: { record: ToolCallRecord }): React.JSX.Element {
  const { m } = useI18n();
  const s = m.tools.status;
  switch (record.status) {
    case "ok":
      return <Pill tone="ok">{s.ok}</Pill>;
    case "error":
      return (
        <Pill tone="err" icon={<CircleAlert />}>
          {errorKindLabel(record.error_kind)}
        </Pill>
      );
    case "preflight_rejected":
      return (
        <Pill tone="warn" icon={<ShieldAlert />}>
          {s.preflight}
        </Pill>
      );
    case "pending":
      return (
        <Pill tone="accent" icon={<LoaderCircle className="lg-spin" />}>
          {s.pending}
        </Pill>
      );
    case "abandoned":
      return (
        <Pill tone="warn" title={record.route === "provider_hosted" ? m.tools.hosted.unfinished : s.abandonedHint}>
          {s.abandoned}
        </Pill>
      );
    case "unknown":
      return <Pill>{s.unknown}</Pill>;
  }
}

/** Title block shared by the docked pane and the mobile sheet. */
export function InspectorTitle({ record }: { record: ToolCallRecord }): React.JSX.Element {
  const { m } = useI18n();
  const kind = recordKind(record);
  return (
    <div className="flex min-w-0 items-center gap-2.5">
      <ToolGlyph kind={kind} failed={isFailure(record)} size="lg" />
      <div className="min-w-0">
        <div className="flex flex-wrap items-center gap-2">
          <span className="lg-num truncate text-[15px] font-semibold text-fg">
            {displayToolName(record)}
          </span>
          <StatusPill record={record} />
        </div>
        <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[12px] text-fg-3">
          <HarnessBadge id={record.harness_profile} />
          <TransportBadge transport={record.tool_transport} />
          <span className="lg-num" title={record.session_id ?? undefined}>
            {shortId(record.session_id)}
          </span>
          <span className="lg-num">{m.tools.inspector.turnStep(record.turn_index, record.step_index)}</span>
          <span className="lg-num">{formatSmartTime(record.started_at_unix_ms)}</span>
        </div>
      </div>
    </div>
  );
}

function previewDetail(record: ToolCallRecord): ToolCallDetail {
  return {
    ...record,
    wire_arguments: record.input_preview,
    client_arguments: null,
    output_blocks:
      record.output_preview.length > 0
        ? [{ type: "text", bytes: record.output_bytes, text: record.output_preview }]
        : [],
  };
}

/** The inspector and captured turns expose the same two sets of arguments. */
export function ToolCallInput({
  call,
  label,
  maxHeight,
}: {
  call: ToolCallDetail;
  label?: string;
  maxHeight?: number;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.tools.inspector;
  const [choice, setChoice] = useState<"client" | "wire" | null>(null);
  const batch = React.useMemo(() => codexBatchInput(call), [call]);
  const unwrapped = typeof call.client_arguments === "string" && call.client_arguments !== call.wire_arguments;
  // A repaired patch can differ from the submitted one. Keep the actual
  // client input in view in that case.
  const view = choice ?? (batch && !call.v4a_auto_repaired ? "wire" : "client");
  const wire = unwrapped && view === "wire";
  return (
    <>
      <ToolInputView
        key={view}
        toolName={wire ? call.wire_tool_name : displayToolName(call)}
        raw={wire ? call.wire_arguments : (call.client_arguments ?? call.wire_arguments)}
        isOrchestrator={call.is_orchestrator}
        language={call.code_language}
        batch={wire ? batch : null}
        label={label}
        maxHeight={maxHeight}
        aside={
          unwrapped ? (
            <Segmented<"client" | "wire">
              ariaLabel={t.argView}
              value={view}
              onChange={setChoice}
              options={
                batch
                  ? [{ value: "wire", label: t.modelInput }, { value: "client", label: t.clientScript }]
                  : [{ value: "client", label: t.unwrapped }, { value: "wire", label: t.wire }]
              }
            />
          ) : undefined
        }
      />
      {call.input_truncated && <p className="lg-hint m-0">{t.inputTruncated}</p>}
    </>
  );
}

// Local timer for the selected pending record. Never poll the provider.
function WaitingClock({ start }: { start: number }) {
  const { snapshot } = useGateway();
  const [base] = useState(() => ({
    at: performance.now(),
    elapsed: Math.max(0, (snapshot?.generated_at_unix_ms ?? Date.now()) - start),
  }));
  const [elapsed, setElapsed] = useState(base.elapsed);
  React.useEffect(() => {
    const timer = window.setInterval(() => {
      setElapsed(base.elapsed + performance.now() - base.at);
    }, 1000);
    return () => window.clearInterval(timer);
  }, [base]);
  return <span className="lg-num">{formatDurationMs(elapsed)}</span>;
}

/**
 * Everything about one tool call: the route it took, what went in, what came
 * back. Renders without chrome so it can sit in a docked pane or a sheet.
 */
export function ToolCallInspector({
  record,
  position,
  onPrev,
  onNext,
  onOpenCatalog,
  onFilterSession,
  onOpenContextSpills,
}: {
  record: ToolCallRecord;
  /** "12 / 60" style position inside the visible list. */
  position?: string;
  onPrev?: () => void;
  onNext?: () => void;
  onOpenCatalog?: (sessionId: string) => void;
  onFilterSession?: (sessionId: string) => void;
  onOpenContextSpills?: (taskId: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.tools.inspector;
  // Refetch in place whenever status or revision advances (for example when a
  // pending call completes or post-completion spill shaping attaches forwarded_output).
  const detail = useRevisionResource(
    () => client.toolCallDetail(record.call_id),
    record.call_id,
    `${record.status}|${record.revision}`,
  );
  const full = detail.status === "ready" ? detail.data : null;
  const shown = full ?? previewDetail(record);
  const loading = full === null && (detail.status === "loading" || detail.status === "idle");
  const previewOnly = full === null && !loading;
  const wireBytes = full?.orchestrator_mode === "codex_exec" && full.is_orchestrator &&
    full.client_arguments && !full.input_truncated ? byteLength(full.wire_arguments) : null;
  const forwardedOutput = full?.forwarded_output ?? null;
  const forwardedBytes =
    full?.forwarded_output_bytes ??
    record.forwarded_output_bytes ??
    (forwardedOutput !== null ? byteLength(forwardedOutput) : null);
  const resultTask = record.result_task_id;
  const roundTrip = ["client_roundtrip", "namespace_hub", "generic_dispatcher"].includes(record.route);
  const pending = record.status === "pending";
  const missing = pending || (record.status === "abandoned" && !record.output_bytes);

  const inputSection = <ToolCallInput key={record.call_id} call={shown} />;
  const outputSection = <ToolResultComparison call={shown} />;

  return (
    <div className="flex min-w-0 flex-col gap-4">
      <RouteFlow record={record} />

      <div className="grid grid-cols-3 gap-3">
        <Figure
          label={roundTrip ? t.roundTrip : t.duration}
          value={pending ? <WaitingClock key={record.call_id} start={record.started_at_unix_ms} /> : <Latency ms={record.duration_ms} kind="tool" />}
        />
        {wireBytes === null ? (
          <Figure
            label={t.input}
            value={formatBytes(record.input_bytes)}
            sub={`≈ ${formatNumber(record.input_tokens_est)} tokens`}
          />
        ) : (
          <Figure
            label={t.modelInput}
            value={formatBytes(wireBytes)}
            sub={`${t.clientScript} · ${formatBytes(record.input_bytes)}`}
          />
        )}
        <Figure
          label={t.output}
          value={
            missing ? (pending && roundTrip ? t.awaiting : "—") : record.output_spilled && forwardedBytes !== null
              ? `${formatBytes(record.output_bytes)} → ${formatBytes(forwardedBytes)}`
              : formatBytes(record.output_bytes)
          }
          sub={missing ? undefined : `≈ ${formatNumber(record.output_tokens_est)} tokens`}
        />
      </div>
      {roundTrip && pending && <p className="lg-hint">{t.awaitingHint}</p>}
      {(record.v4a_auto_repaired || record.output_sanitized || record.output_spilled) && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
          {record.v4a_auto_repaired && (
            <Pill tone="accent" icon={<Sparkles />} title={t.v4aHint}>
              {t.v4a}
            </Pill>
          )}
          {record.output_sanitized && (
            <Pill icon={<Wrench />} title={t.sanitizedHint}>
              {t.sanitized}
            </Pill>
          )}
          {record.output_spilled && (
            <Pill tone="warn" icon={<Scissors />} title={t.spilledHint}>{t.spilled}</Pill>
          )}
          </div>
          {record.output_spilled && resultTask && onOpenContextSpills && (
            <Button
              size="sm"
              variant="ghost"
              title={t.openContextDiffHint}
              onClick={() => onOpenContextSpills(resultTask)}
            >
              <GitCompare />
              {t.openContextDiff}
            </Button>
          )}
        </div>
      )}

      {previewOnly && (
        <Note icon={<CircleAlert />}>
          {detail.status === "error"
            ? t.readFailed(detail.error ?? t.unknownError)
            : t.evicted}
        </Note>
      )}

      {loading ? (
        <div className="lg-skeleton" role="status" aria-label={t.loadingAria}>
          <span />
          <span />
          <span />
        </div>
      ) : record.output_spilled ? (
        <>
          {outputSection}
          {inputSection}
        </>
      ) : (
        <>
          {inputSection}
          {outputSection}
        </>
      )}

      <footer className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
        <div className="flex flex-wrap items-center gap-1.5">
          {record.session_id && onFilterSession && (
            <Button size="sm" onClick={() => onFilterSession(record.session_id ?? "")}>
              <Filter />
              {t.onlySession}
            </Button>
          )}
          {record.session_id && onOpenCatalog && (
            <Button size="sm" onClick={() => onOpenCatalog(record.session_id ?? "")}>
              <Library />
              {t.catalog}
            </Button>
          )}
          <CopyButton value={() => JSON.stringify(full ?? record, null, 2)} label={t.copyJson} />
        </div>
        {(onPrev || onNext) && (
          <div className="flex items-center gap-1.5">
            {position && <span className="lg-num text-[12px] text-fg-3">{position}</span>}
            <Button size="sm" icon aria-label={t.prev} title={t.prev} disabled={!onPrev} onClick={onPrev}>
              <ArrowUp />
            </Button>
            <Button size="sm" icon aria-label={t.next} title={t.next} disabled={!onNext} onClick={onNext}>
              <ArrowDown />
            </Button>
          </div>
        )}
      </footer>
    </div>
  );
}
