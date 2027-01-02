import { lacksReading, TokenBreakdown, WriteDuration } from "@/components/TokenBreakdown";
import { TransportBadge } from "@/components/TransportBadge";
import * as React from "react";
import {
  ArrowRight,
  CircleAlert,
  LoaderCircle,
  MessagesSquare,
  Scissors,
  ScrollText,
  TrendingDown,
  Wrench,
} from "lucide-react";
import { ProseBlock } from "@/components/CodeBlock";
import { LiveOutput } from "@/components/LiveOutput";
import { SegmentedBar } from "@/components/charts";
import { ToolTrail } from "@/components/ToolTrail";
import { ClientToolWait } from "@/components/ClientToolWait";
import { ProviderActivity } from "@/components/ProviderActivity";
import { useGateway } from "@/hooks/gateway";
import { Sheet } from "@/components/ui/dialog";
import {
  Button,
  Figure,
  HarnessBadge,
  HitRate,
  KV,
  Latency,
  Note,
  Pill,
  Tag,
  type Tone,
  Usd,
} from "@/components/ui";
import {
  formatCredits,
  formatDurationMs,
  formatNumber,
  formatSmartTime,
  protocolPath,
  reportedHitBps,
  taskPromptTokens,
} from "@/lib/format";
import { type Messages, useI18n } from "@/lib/i18n";
import { taskToolCount, type ToolOutcomeCounts } from "@/lib/toolcalls";
import { firstArrivals, taskPhaseLabel } from "@/lib/taskOutput";
import type { TaskPhase, TaskSnapshot } from "@/types/telemetry";

const PHASE_TONE: Record<TaskPhase, { tone: Tone; live: boolean }> = {
  initializing_session: { tone: "accent", live: true },
  thinking: { tone: "accent", live: true },
  searching_web: { tone: "accent", live: true },
  fetching_web: { tone: "accent", live: true },
  streaming_text: { tone: "accent", live: true },
  calling_client_tool: { tone: "accent", live: true },
  completed: { tone: "ok", live: false },
  failed: { tone: "err", live: false },
  cancelled: { tone: "warn", live: false },
};

export function PhasePill({ task }: { task: TaskSnapshot }): React.JSX.Element {
  const phase = task.phase;
  const { m } = useI18n();
  const meta = PHASE_TONE[phase];
  return (
    <Pill tone={meta.tone} icon={meta.live ? <LoaderCircle className="lg-spin" /> : undefined}>
      {taskPhaseLabel(task, m)}
    </Pill>
  );
}

/** Row tone for a request: red when it failed, amber when it was cancelled or a tool failed. */
export function taskTone(task: TaskSnapshot, tools?: ToolOutcomeCounts): "err" | "warn" | undefined {
  if (task.phase === "failed") return "err";
  if (task.phase === "cancelled") return "warn";
  if (tools && tools.failed + tools.rejected + tools.incomplete > 0) return "warn";
  return undefined;
}

function activityItems(
  task: TaskSnapshot,
  m: Messages,
  observed = 0,
): Array<{ key: string; label: string; hint: string; count: number }> {
  const a = m.overview.activity;
  const items = [
    { key: "tools", ...a.tools, count: taskToolCount(task, observed) },
    { key: "searches", ...a.searches, count: task.native_web_searches },
    { key: "fetches", ...a.fetches, count: task.native_web_fetches },
    { key: "vision", ...a.vision, count: task.vision_offloaded_images ?? 0 },
    { key: "zeroRtt", ...a.zeroRtt, count: task.zero_rtt_mcp_ops ?? 0 },
    { key: "spills", ...a.spills, count: task.spilled_tool_results ?? 0 },
  ];
  return items.filter((item) => item.count > 0);
}

/** Side activity of a turn as quiet tags: only what actually happened shows up. */
export function TaskActivity({
  task,
  onOpenSpills,
}: {
  task: TaskSnapshot;
  onOpenSpills?: () => void;
}): React.JSX.Element | null {
  const { m } = useI18n();
  const { callsByTask } = useGateway();
  const calls = callsByTask.get(task.task_id);
  const shown = activityItems(task, m, calls?.length).filter((item) => {
    const name = item.key === "searches" ? "web_search" : item.key === "fetches" ? "web_fetch" : null;
    return !name || !calls?.some((record) => record.route === "provider_hosted" && record.wire_tool_name === name);
  });
  if (shown.length === 0) return null;
  return (
    <span className="inline-flex flex-wrap gap-1">
      {shown.map((item) =>
        item.key === "spills" && onOpenSpills ? (
          <button
            key={item.key}
            type="button"
            className="lg-pill-btn"
            title={m.overview.sheet.openSpillsHint}
            onClick={(ev) => {
              ev.stopPropagation();
              onOpenSpills();
            }}
            onKeyDown={(ev) => ev.stopPropagation()}
          >
            <Tag>
              {item.label} {item.count}
            </Tag>
          </button>
        ) : (
          <Tag key={item.key} title={item.hint}>
            {item.label} {item.count}
          </Tag>
        ),
      )}
    </span>
  );
}

/** Loud pills for tool calls that failed, were rejected, or are still out with the client. */
export function ToolOutcome({ counts }: { counts: ToolOutcomeCounts | undefined }): React.JSX.Element | null {
  const { m } = useI18n();
  if (!counts) return null;
  const o = m.overview.outcome;
  return (
    <>
      {counts.failed > 0 && (
        <Pill tone="err" title={o.failedHint}>
          {o.failed(counts.failed)}
        </Pill>
      )}
      {counts.incomplete > counts.released && (
        <Pill tone="warn" title={m.tools.status.abandonedHint}>
          {m.tools.status.abandoned} {counts.incomplete - counts.released}
        </Pill>
      )}
      {counts.released > 0 && <Pill tone="warn" title={m.tools.clientWait.missing}>
        {m.tools.clientWait.released} {counts.released}
      </Pill>}
      {counts.late > 0 && <Pill title={m.tools.clientWait.lateHint}>
        {m.tools.clientWait.late} {counts.late}
      </Pill>}
      {counts.rejected > 0 && (
        <Pill tone="warn" title={o.rejectedHint}>
          {o.rejected(counts.rejected)}
        </Pill>
      )}
      {counts.clientWaiting > 0 && <Pill tone="accent" title={m.tools.clientWait.hint}>
        {m.tools.clientWait.pending} {counts.clientWaiting}
      </Pill>}
      {counts.waiting > counts.clientWaiting && (
        <Pill tone="accent" title={o.waitingHint}>
          {o.waiting(counts.waiting - counts.clientWaiting)}
        </Pill>
      )}
    </>
  );
}

/** Credits are a provider charge, never converted into an estimated dollar amount. */
export function TaskCharge({ task }: { task: TaskSnapshot }): React.JSX.Element {
  const { m } = useI18n();
  const credits = task.credits_milli ?? 0;
  if (credits === 0 && (task.shared_usage || lacksReading(task))) {
    return <span className="text-fg-4" title={task.shared_usage ? m.overview.sheet.sharedHint : m.overview.sheet.noReadingHint}>—</span>;
  }
  return (
    <span className="inline-flex flex-wrap justify-end gap-x-1.5" title={m.overview.col.chargeHint}>
      {(credits === 0 || task.cost_usd != null) && (
        <Usd value={task.cost_usd} unpricedHint={task.usage != null} />
      )}
      {credits > 0 && <span className="lg-num">{m.overview.col.credits(formatCredits(credits))}</span>}
    </span>
  );
}

export function ModelRoute({ task }: { task: TaskSnapshot }): React.JSX.Element {
  if (task.requested_model === task.resolved_model) {
    return <span className="lg-num">{task.resolved_model}</span>;
  }
  return (
    <span className="lg-num inline-flex flex-wrap items-center gap-1">
      <span className="text-fg-3">{task.requested_model}</span>
      <ArrowRight className="h-3 w-3 text-fg-4" />
      <span>{task.resolved_model}</span>
    </span>
  );
}

export function TaskSheet({
  task,
  thresholdBps,
  toolOutcome,
  onClose,
  onOpenToolCalls,
  onOpenSpills,
  hasContext = false,
  onOpenContext,
  hasLowCache = false,
  onOpenLowCache,
  onOpenConversation,
}: {
  task: TaskSnapshot | null;
  thresholdBps: number;
  /** How this turn's recorded tool calls ended, when the gateway records them. */
  toolOutcome?: ToolOutcomeCounts;
  onClose: () => void;
  /** Jump to the tool-call stream filtered to this turn. */
  onOpenToolCalls?: (taskId: string) => void;
  /** Jump directly to the before/after diffs of tool outputs spilled in this turn. */
  onOpenSpills?: (taskId: string) => void;
  /** True when the full context capture store holds a record for this turn. */
  hasContext?: boolean;
  /** Jump to the captured full context for this turn. */
  onOpenContext?: (taskId: string) => void;
  /** True when this turn also appears in the low-cache diagnostic list. */
  hasLowCache?: boolean;
  /** Jump to the low-cache diagnostic report for this turn. */
  onOpenLowCache?: (taskId: string) => void;
  /** Read the turn's session as a chat on the Live conversations page. */
  onOpenConversation?: (taskId: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.overview.sheet;
  const usage = task && !lacksReading(task) ? task.usage : null;
  const reported = task?.shared_usage ?? usage;
  const output = m.overview.publicOutput;
  const arrivals = task ? firstArrivals(task, m) : [];
  const toolOnly = task?.stop_reason === "tool_use" && task.output_chars === 0 && task.client_tool_calls.length > 0;
  const { callsByTask } = useGateway();
  // Parallel MCP calls share a single wait and are returned as one batch.
  const clientBatch = task && callsByTask.get(task.task_id)?.find(call => call.client_wait);
  const live = task !== null && task.finished_at_unix_ms === null;
  const toolCallCount = task ? taskToolCount(task, toolOutcome?.total ?? callsByTask.get(task.task_id)?.length) : 0;
  const spilledCount = task?.spilled_tool_results ?? 0;
  const canJumpContext = hasContext && onOpenContext !== undefined;
  const canJumpTools = onOpenToolCalls !== undefined && toolCallCount > 0;
  const canJumpSpills = onOpenSpills !== undefined && spilledCount > 0;
  const canJumpLowCache = hasLowCache && onOpenLowCache !== undefined;
  const canJumpConversation = onOpenConversation !== undefined && task != null && !task.auxiliary_task;
  const hasJumps =
    canJumpConversation || canJumpContext || canJumpTools || canJumpSpills || canJumpLowCache;
  return (
    <Sheet
      open={task !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={
        task && (
          <>
            <span className="lg-num">{task.task_id}</span>
            <PhasePill task={task} />
          </>
        )
      }
      description={
        task && (
          <span className="lg-num">
            {protocolPath(task.protocol)} · {task.stream ? "SSE" : "JSON"} ·{" "}
            {formatSmartTime(task.started_at_unix_ms)}
          </span>
        )
      }
    >
      {task && (
        <>
          {task.error_message && (
            <Note tone="err" icon={<CircleAlert />}>
              {task.error_message}
            </Note>
          )}

          {hasJumps && (
            <section>
              <h3 className="lg-section-title">{t.jump}</h3>
              <div className="lg-jump">
                {canJumpConversation && (
                  <Button
                    size="sm"
                    title={t.openConversationHint}
                    onClick={() => {
                      onClose();
                      onOpenConversation(task.task_id);
                    }}
                  >
                    <MessagesSquare />
                    {t.openConversation}
                  </Button>
                )}
                {canJumpContext && (
                  <Button
                    size="sm"
                    variant="primary"
                    title={t.openContextHint}
                    onClick={() => {
                      onClose();
                      onOpenContext(task.task_id);
                    }}
                  >
                    <ScrollText />
                    {t.openContext}
                  </Button>
                )}
                {canJumpTools && (
                  <Button
                    size="sm"
                    title={t.openToolsHint}
                    onClick={() => {
                      onClose();
                      onOpenToolCalls(task.task_id);
                    }}
                  >
                    <Wrench />
                    {t.openTools(toolCallCount)}
                  </Button>
                )}
                {canJumpSpills && (
                  <Button
                    size="sm"
                    title={t.openSpillsHint}
                    onClick={() => {
                      onClose();
                      onOpenSpills(task.task_id);
                    }}
                  >
                    <Scissors />
                    {t.openSpills(spilledCount)}
                  </Button>
                )}
                {canJumpLowCache && (
                  <Button
                    size="sm"
                    title={t.openLowCacheHint}
                    onClick={() => {
                      onClose();
                      onOpenLowCache(task.task_id);
                    }}
                  >
                    <TrendingDown />
                    {t.openLowCache}
                  </Button>
                )}
              </div>
            </section>
          )}

          <div className="grid grid-cols-2 gap-4 sm:grid-cols-5">
            <Figure label={t.elapsed} value={<Latency ms={task.elapsed_ms} kind="elapsed" pending={live} />} />
            <Figure label={t.ttft} value={<Latency ms={task.ttft_ms} kind="ttft" />} />
            <Figure
              label={task.shared_usage ? t.groupHitRate : t.hitRate}
              value={<HitRate bps={reportedHitBps(task)} thresholdBps={thresholdBps} digits={2} />}
            />
            <Figure
              label={task.shared_usage ? t.groupOutput : t.output}
              value={reported ? formatNumber(reported.outputTokens) : toolOnly ? t.toolResponse(task.client_tool_calls.length) : "—"}
              sub={reported ? "tokens" : toolOnly ? t.noReading : undefined}
            />
            <Figure label={t.cost} value={<TaskCharge task={task} />} />
          </div>

          {arrivals.length > 0 ? (
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-fg-2" title={output.hint}>
              <span className="text-fg-3">{output.timing}</span>
              {arrivals.map(({label, ms}) =>
                <span key={label}>{label} <strong className="lg-num text-fg">{formatDurationMs(ms)}</strong></span>
              )}
              {!task.thought_chars && <span className="text-fg-3">{live ? output.pending : output.missing}</span>}
            </div>
          ) : live && task.phase === "thinking" && !task.thought_chars && !task.output_chars && !task.client_tool_calls.length ? (
            <p className="lg-hint">{output.waitingHint}</p>
          ) : null}

          {clientBatch ? <ClientToolWait record={clientBatch} /> :
            toolOnly && <p className="lg-hint"><strong className="text-fg">{t.toolResponse(task.client_tool_calls.length)}</strong> · {t.toolResponseHint}</p>}
          {task.shared_usage ? (
            <section>
              <h3 className="lg-section-title">{t.sharedUsage}</h3>
              <p className="lg-hint">{t.sharedHint}</p>
              <TokenBreakdown usage={task.shared_usage} horizontal />
            </section>
          ) : lacksReading(task) && <p className="lg-hint">{t.noReadingHint}</p>}
          {usage && taskPromptTokens(task) > 0 && (
            <section>
              <h3 className="lg-section-title">{t.inputMix(formatNumber(taskPromptTokens(task)))}</h3>
              <SegmentedBar
                ariaLabel={t.inputMixAria}
                format={formatNumber}
                parts={[
                  { key: "read", label: t.cacheRead, value: usage.cachedReadTokens, color: "var(--lg-s1)" },
                  {
                    key: "write",
                    label: t.cacheWrite,
                    value: usage.cachedWriteTokens,
                    color: "var(--lg-s4)",
                    ink: "dark",
                  },
                  { key: "input", label: t.uncached, value: usage.inputTokens, color: "var(--lg-s-neutral)" },
                ]}
              />
              <WriteDuration usage={usage} />
              {usage.thoughtTokens > 0 && (
                <p className="lg-hint m-0 mt-2">
                  {t.thinking(<span className="lg-num text-fg-2">{formatNumber(usage.thoughtTokens)}</span>)}
                </p>
              )}
            </section>
          )}

          <KV
            items={[
              [t.model, <ModelRoute key="m" task={task} />],
              [t.harness, <HarnessBadge key="h" id={task.harness_profile} />],
              [m.overview.transport.label, <TransportBadge key="channel" transport={task.tool_transport} counts={task.xml_fallback} detail />],
              [
                t.session,
                task.session_id ? (
                  <>
                    {task.session_id}{" "}
                    <span className="text-fg-3">· {task.session_reused ? t.warm : t.created}</span>
                  </>
                ) : (
                  "—"
                ),
              ],
              [t.stopReason, task.stop_reason ?? "—"],
              [t.thoughtOutput, t.chars(formatNumber(task.thought_chars), formatNumber(task.output_chars))],
              ...(task.auxiliary_task
                ? ([[t.auxiliary, task.auxiliary_task]] as Array<readonly [string, React.ReactNode]>)
                : []),
            ]}
          />

          {(activityItems(task, m).length > 0 || toolCallCount > 0) && (
            <section>
              <div className="mb-2 flex items-center justify-between gap-2">
                <h3 className="lg-section-title m-0">{t.activity}</h3>
                {onOpenToolCalls && toolCallCount > 0 && (
                  <button type="button" className="lg-link" onClick={() => onOpenToolCalls(task.task_id)}>
                    {t.openCalls}
                    <ArrowRight />
                  </button>
                )}
              </div>
              <div className="flex flex-col gap-2">
                <ToolTrail task={task} includeHosted={false} />
                <ProviderActivity key={task.task_id} taskId={task.task_id} />
                <span className="inline-flex flex-wrap items-center gap-1.5">
                  <ToolOutcome counts={toolOutcome} />
                  <TaskActivity
                    task={task}
                    onOpenSpills={
                      canJumpSpills
                        ? () => {
                            onClose();
                            onOpenSpills(task.task_id);
                          }
                        : undefined
                    }
                  />
                </span>
              </div>
            </section>
          )}

          {task.prompt_preview && <ProseBlock text={task.prompt_preview} title={t.prompt} maxHeight={220} />}
          {live ? (
            // A running turn shows its latest output as it streams (older gateways: the preview).
            <LiveOutput
              title={t.liveOutput}
              text={task.output_tail ?? task.output_preview}
              live
              clipped={task.output_tail != null && task.output_chars > [...task.output_tail].length}
              placeholder={t.waitingOutput}
              maxHeight={260}
            />
          ) : (
            task.output_preview && <ProseBlock text={task.output_preview} title={t.outputPreview} maxHeight={220} />
          )}
        </>
      )}
    </Sheet>
  );
}
