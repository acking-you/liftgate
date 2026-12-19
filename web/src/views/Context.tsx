import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import {
  ChevronDown,
  CircleAlert,
  CircleCheck,
  CircleX,
  GitCompare,
  Scissors,
  ScrollText,
  Settings2,
  Trash2,
  TrendingDown,
} from "lucide-react";
import { CodeBlock, ProseBlock } from "@/components/CodeBlock";
import { ContextRewritesView, ThreeStagePipelineBanner } from "@/components/ContextRewrites";
import { CopyButton } from "@/components/CopyButton";
import { FilterBar, type FilterChip } from "@/components/FilterBar";
import { MessageTimeline } from "@/components/MessageTimeline";
import { AcpRequestView } from "@/components/PayloadViews";
import { RequestStructureView, injectedRows } from "@/components/RequestStructure";
import { SystemPromptTrace } from "@/components/SystemPromptTrace";
import { InspectorTitle } from "@/components/ToolCallInspector";
import { ToolInputView } from "@/components/ToolExchange";
import { ToolResultComparison } from "@/components/ToolResultComparison";
import { Sheet } from "@/components/ui/dialog";
import {
  Button,
  Card,
  ConfirmButton,
  EmptyState,
  Field,
  Figure,
  HarnessBadge,
  HitRate,
  Loading,
  Meter,
  Note,
  Pager,
  Pill,
  ProviderBadge,
  Select,
  Switch,
  SwitchRow,
  Tabs,
  Unsupported,
} from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useMediaQuery } from "@/hooks/useMediaQuery";
import { useResource, useRevisionResource } from "@/hooks/useResource";
import { errorMessage } from "@/lib/api";
import { byteLength, formatBytes, formatDateTime, formatNumber, formatSmartTime, shortId } from "@/lib/format";
import { harnessMeta, sortHarnessIds } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { providerMeta, sortProviderIds } from "@/lib/provider";
import { prettyJson } from "@/lib/toolcalls";
import { UNKNOWN_HARNESS, countInOrder } from "@/lib/taskfilter";
import { cn } from "@/lib/utils";
import type { ContextCaptureRecord, ContextCaptureSummary, ToolCallDetail } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

const MB = 1024 * 1024;

interface Banner {
  tone: "ok" | "err";
  text: string;
}

type TabId = "timeline" | "prompts" | "structure" | "rewrites" | "request" | "toolcalls" | "output" | "raw";

/** Raw bodies above this size are shown as received instead of re-indented. */
const MAX_PRETTY_RAW_BYTES = 2 * 1024 * 1024;

interface CaptureFilter {
  /** Harness profile id, {@link UNKNOWN_HARNESS}, or `"all"`. */
  harness: string;
  provider: string;
  session: string;
  model: string;
  rewrittenOnly: boolean;
  spilledOnly: boolean;
  lowCacheOnly: boolean;
  failedOnly: boolean;
  /** Case-insensitive substring over ids, model, and prompt preview. */
  query: string;
}

const EMPTY_CAPTURE_FILTER: CaptureFilter = {
  harness: "all",
  provider: "all",
  session: "all",
  model: "all",
  rewrittenOnly: false,
  spilledOnly: false,
  lowCacheOnly: false,
  failedOnly: false,
  query: "",
};

function captureHarness(rec: ContextCaptureRecord): string {
  return rec.harness_profile || UNKNOWN_HARNESS;
}

function captureProvider(rec: ContextCaptureRecord): string {
  return (rec.provider_id ?? "agy").trim().toLowerCase() || "agy";
}

/** A turn that failed, or completed while carrying errored tool calls. */
function hasFailure(rec: ContextCaptureRecord): boolean {
  return Boolean(rec.error) || (rec.tool_error_count ?? 0) > 0;
}

function matchesCapture(rec: ContextCaptureRecord, filter: CaptureFilter, thresholdBps: number): boolean {
  if (filter.harness !== "all" && captureHarness(rec) !== filter.harness) return false;
  if (filter.provider !== "all" && captureProvider(rec) !== filter.provider) return false;
  if (filter.session !== "all" && rec.session_id !== filter.session) return false;
  if (filter.model !== "all" && rec.resolved_model !== filter.model) return false;
  if (filter.rewrittenOnly && (rec.rewrite_count ?? 0) === 0) return false;
  if (filter.spilledOnly && (rec.spill_count ?? 0) === 0) return false;
  if (filter.failedOnly && !hasFailure(rec)) return false;
  if (filter.lowCacheOnly && !(typeof rec.cache_hit_rate_bps === "number" && rec.cache_hit_rate_bps < thresholdBps)) {
    return false;
  }
  const query = filter.query.trim().toLowerCase();
  return (
    query === "" ||
    [rec.task_id, rec.session_id, rec.provider_id, rec.resolved_model, rec.prompt_preview, rec.error].some(
      (field) => typeof field === "string" && field.toLowerCase().includes(query),
    )
  );
}

function CapturedToolCallCard({
  call,
  defaultOpen,
}: {
  call: ToolCallDetail;
  defaultOpen: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.sheet;
  const ti = m.tools.inspector;

  return (
    <details className="rounded-md border border-line bg-surface" open={defaultOpen}>
      <summary className="flex cursor-pointer items-center gap-2 px-3 py-2">
        <span className="min-w-0 flex-1">
          <InspectorTitle record={call} />
        </span>
        {call.output_spilled && (
          <Pill tone="warn" icon={<Scissors />}>
            {ti.spilled}
          </Pill>
        )}
        <span className="lg-num text-[11.5px] text-fg-4">{shortId(call.call_id)}</span>
      </summary>
      <div className="flex flex-col gap-3 px-3 pb-3">
        <ToolResultComparison call={call} />
        <ToolInputView
          toolName={call.client_tool_name ?? call.wire_tool_name}
          raw={call.client_arguments ?? call.wire_arguments}
          isOrchestrator={call.is_orchestrator}
          language={call.code_language}
          label={t.toolCallArgs}
          maxHeight={320}
        />
      </div>
    </details>
  );
}

/** Tool calls saved with a failed turn, one collapsible card each. */
function CapturedToolCalls({ calls }: { calls: ToolCallDetail[] }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.sheet;
  return (
    <div className="flex flex-col gap-3">
      <p className="lg-hint m-0">{t.toolCallsHint}</p>
      {calls.map((call, idx) => (
        <CapturedToolCallCard
          key={call.call_id}
          call={call}
          defaultOpen={idx === calls.length - 1 || call.status === "error" || Boolean(call.output_spilled)}
        />
      ))}
    </div>
  );
}

/** Body of a request lg could not parse or normalize, re-indented when it is JSON. */
function RawRequestView({
  raw,
  bytes,
  truncated,
}: {
  raw: string;
  bytes: number;
  truncated: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.sheet;
  const pretty = useMemo(() => (raw.length <= MAX_PRETTY_RAW_BYTES ? prettyJson(raw) : null), [raw]);
  return (
    <div className="flex flex-col gap-3">
      <p className="lg-hint m-0">{t.rawHint}</p>
      <CodeBlock
        code={pretty ?? raw}
        language={pretty ? "json" : "text"}
        title={t.rawBody}
        meta={t.rawMeta(formatBytes(bytes), pretty !== null)}
        maxHeight={520}
        wrap
      />
      {truncated && <p className="lg-hint m-0">{t.rawCut}</p>}
    </div>
  );
}

function ContextSheet({
  record,
  thresholdBps,
  initialTab = "timeline",
  initialRewriteKind = "all",
  onClose,
}: {
  record: ContextCaptureRecord | null;
  thresholdBps: number;
  initialTab?: TabId;
  initialRewriteKind?: string;
  onClose: () => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.context.sheet;
  const [tab, setTab] = useState<TabId>(initialTab);
  // Cross-links between the timeline and the rewrite comparisons.
  const [focusMessage, setFocusMessage] = useState<number | null>(null);
  const [focusRewrite, setFocusRewrite] = useState<number | null>(null);
  const taskId = record?.task_id ?? null;
  const detail = useResource(
    taskId !== null ? () => client.contextCaptureDetail(taskId) : null,
    `context|${taskId ?? ""}`,
  );
  useEffect(() => {
    setTab(initialTab);
    setFocusMessage(null);
    setFocusRewrite(null);
  }, [taskId, initialTab]);
  const payload = detail.data?.payload ?? null;
  const rewrites = payload?.rewrites ?? [];
  const addedPromptCount = useMemo(
    () => (payload ? injectedRows(payload).filter((r) => !r.fromHarness).length : 0),
    [payload],
  );
  const tracksRewrites =
    payload?.rewrites !== undefined ||
    record?.rewrite_count !== undefined ||
    addedPromptCount > 0 ||
    Boolean(payload?.provider_host_prompt);
  const hasAcpRequest =
    (payload?.outbound_acp_prompt_blocks.length ?? 0) > 0 ||
    Boolean(payload?.tools_delta_xml) ||
    Boolean(payload?.provider_host_prompt);
  const toolCalls = payload?.tool_calls ?? [];
  const errorText = payload?.error ?? record?.error ?? null;
  // A request lg could not parse has no messages or tools, only the body it received.
  const rawOnly = payload?.raw_request != null || record?.raw_request_bytes != null;
  const shownTab: TabId = rawOnly ? (tab === "toolcalls" && toolCalls.length > 0 ? tab : "raw") : tab;
  const toolCallsTab =
    toolCalls.length > 0 ? [{ value: "toolcalls" as const, label: t.tabToolCalls, count: toolCalls.length }] : [];

  return (
    <Sheet
      size="wide"
      open={record !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={
        record && (
          <>
            <span className="lg-num">{record.task_id}</span>
            <HarnessBadge id={record.harness_profile} className="text-[12.5px] font-normal text-fg-2" />
            <ProviderBadge
              id={record.provider_id}
              mode={record.optimization_mode}
              compact
              className="text-[12.5px] font-normal text-fg-2"
            />
          </>
        )
      }
      description={
        record && (
          <span className="lg-num">
            {record.raw_request_bytes != null
              ? t.rawDescription(record.resolved_model, formatDateTime(record.recorded_at_unix_ms))
              : t.description(
                  record.resolved_model,
                  shortId(record.session_id),
                  record.session_turn_index,
                  formatDateTime(record.recorded_at_unix_ms),
                )}
          </span>
        )
      }
    >
      {record && (
        <>
          {!rawOnly && (
            <div className="grid grid-cols-2 gap-4 sm:grid-cols-4">
              <Figure
                label={t.hitRate}
                value={<HitRate bps={record.cache_hit_rate_bps} thresholdBps={thresholdBps} digits={2} />}
              />
              <Figure
                label={t.io}
                value={`${formatNumber(record.total_prompt_tokens)} / ${formatNumber(record.output_tokens)}`}
                sub="tokens"
              />
              <Figure
                label={t.messages}
                value={t.messageCount(record.message_count)}
                sub={t.deltaCount(record.delta_message_count)}
              />
              <Figure label={t.payload} value={formatBytes(record.payload_bytes)} />
            </div>
          )}

          {errorText && (
            <Note tone="err" icon={<CircleX />}>
              <strong>{t.failedTitle}</strong>
              <pre className="lg-num m-0 mt-1 max-h-[200px] overflow-auto whitespace-pre-wrap text-[12px]">{errorText}</pre>
            </Note>
          )}
          {!errorText && record.tool_error_count ? (
            <Note tone="warn" icon={<CircleX />}>
              <strong>{t.toolErrorTitle(record.tool_error_count)}</strong>
            </Note>
          ) : null}

          {payload?.upstream_wire && (
            <ThreeStagePipelineBanner
              wire={payload.upstream_wire}
              sessionReused={payload.provider_host_prompt?.session_reused}
            />
          )}

          <div className="flex items-end justify-between gap-3">
            <div className="min-w-0 flex-1">
              <Tabs<TabId>
                ariaLabel={t.tabsAria}
                value={shownTab}
                onChange={(next) => {
                  setTab(next);
                  setFocusMessage(null);
                  setFocusRewrite(null);
                }}
                tabs={
                  rawOnly
                    ? [{ value: "raw" as const, label: t.tabRaw }, ...toolCallsTab]
                    : [
                        {
                          value: "timeline" as const,
                          label: t.tabTimeline,
                          count: payload?.messages.length ?? record.message_count,
                        },
                        { value: "prompts" as const, label: m.context.promptTrace.title },
                        { value: "structure" as const, label: t.tabStructure },
                        ...(tracksRewrites
                          ? [
                              {
                                value: "rewrites" as const,
                                label: t.tabRewrites,
                                count: payload ? rewrites.length + addedPromptCount : record.rewrite_count,
                              },
                            ]
                          : []),
                        ...(hasAcpRequest ? [{ value: "request" as const, label: t.tabRequest }] : []),
                        ...toolCallsTab,
                        { value: "output" as const, label: t.tabOutput },
                      ]
                }
              />
            </div>
            {payload && <CopyButton value={() => JSON.stringify(detail.data, null, 2)} label={t.copyJson} />}
          </div>

          {detail.status === "loading" && <Loading label={t.loading} />}
          {detail.status === "error" && (
            <Note tone="err" icon={<CircleAlert />}>
              {t.readFailed(detail.error ?? "")}
            </Note>
          )}
          {detail.status === "unsupported" && <Note icon={<CircleAlert />}>{t.reclaimed}</Note>}

          {payload && shownTab === "raw" && (
            <RawRequestView
              raw={payload.raw_request ?? ""}
              bytes={record.raw_request_bytes ?? byteLength(payload.raw_request ?? "")}
              truncated={payload.payload_truncated}
            />
          )}
          {payload && shownTab === "timeline" && (
            <MessageTimeline
              key={record.task_id}
              messages={payload.messages}
              rewrites={rewrites}
              focus={focusMessage}
              onShowRewrite={(idx) => {
                setFocusRewrite(idx);
                setTab("rewrites");
              }}
            />
          )}
          {detail.data && shownTab === "prompts" && (
            <SystemPromptTrace key={record.task_id} detail={detail.data} />
          )}
          {payload && shownTab === "structure" && (
            <RequestStructureView key={record.task_id} payload={payload} onOpenTimeline={() => setTab("timeline")} />
          )}
          {payload && shownTab === "rewrites" && (
            <ContextRewritesView
              rewrites={rewrites}
              payload={payload}
              focus={focusRewrite}
              initialKind={initialRewriteKind}
              onLocate={(messageIndex) => {
                setFocusMessage(messageIndex);
                setTab("timeline");
              }}
            />
          )}
          {payload && shownTab === "request" && (
            <AcpRequestView
              systemAppend={payload.acp_system_append}
              hostPrompt={payload.provider_host_prompt}
              injectedSystem={payload.injected_system}
              toolsDelta={payload.tools_delta_xml}
              promptBlocks={payload.outbound_acp_prompt_blocks}
            />
          )}
          {payload && shownTab === "toolcalls" && <CapturedToolCalls calls={toolCalls} />}
          {payload && shownTab === "output" && (
            <div className="flex flex-col gap-3">
              {payload.assistant_reasoning && (
                <ProseBlock
                  text={payload.assistant_reasoning}
                  title={payload.assistant_reasoning_truncated ? t.reasoningCut : t.reasoning}
                  maxHeight={360}
                />
              )}
              <ProseBlock
                text={payload.assistant_output ?? payload.assistant_output_preview}
                title={
                  payload.assistant_output == null
                    ? t.outputPreview
                    : payload.assistant_output_truncated
                      ? t.outputCut
                      : t.output
                }
                maxHeight={520}
              />
            </div>
          )}
          {payload?.payload_truncated && !rawOnly && <p className="lg-hint m-0">{t.truncated}</p>}
        </>
      )}
    </Sheet>
  );
}

/** The capture switch and how full the store is, in one row; the other settings fold open under it. */
function CaptureControls({
  summary,
  onBanner,
  onChanged,
}: {
  summary: ContextCaptureSummary;
  onBanner: (banner: Banner) => void;
  onChanged: () => void;
}): React.JSX.Element {
  const { client, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.context.control;
  const [open, setOpen] = useState(false);
  const [maxRecords, setMaxRecords] = useState(String(summary.max_records));
  const [maxMb, setMaxMb] = useState(String(Math.round(summary.max_total_bytes / MB)));
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (dirty) return;
    setMaxRecords(String(summary.max_records));
    setMaxMb(String(Math.round(summary.max_total_bytes / MB)));
  }, [dirty, summary.max_records, summary.max_total_bytes]);

  const apply = async (action: () => Promise<unknown>, done: string): Promise<boolean> => {
    setBusy(true);
    try {
      await action();
      onBanner({ tone: "ok", text: done });
      await refresh();
      onChanged();
      return true;
    } catch (err) {
      onBanner({ tone: "err", text: t.failed(errorMessage(err)) });
      return false;
    } finally {
      setBusy(false);
    }
  };

  const saveQuota = (ev: React.FormEvent): void => {
    ev.preventDefault();
    const records = Number.parseInt(maxRecords.trim(), 10);
    const mb = Number.parseInt(maxMb.trim(), 10);
    if (!Number.isFinite(records) || records < 1 || records > 10_000) {
      onBanner({ tone: "err", text: t.recordsRange });
      return;
    }
    if (!Number.isFinite(mb) || mb < 16 || mb > 65_536) {
      onBanner({ tone: "err", text: t.diskRange });
      return;
    }
    void apply(
      () => client.updateContextCapture({ max_records: records, max_total_mib: mb }),
      t.quotaSaved(formatNumber(records), formatNumber(mb)),
    ).then((ok) => {
      if (ok) setDirty(false);
    });
  };

  const diskRatio = summary.max_total_bytes > 0 ? summary.stored_bytes / summary.max_total_bytes : 0;

  return (
    <Card bodyClassName="py-2.5">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <label className="inline-flex cursor-pointer items-center gap-2 text-[14px] font-medium text-fg" title={t.hint}>
          <Switch
            checked={summary.enabled}
            disabled={busy}
            label={t.toggle}
            onChange={(next) =>
              void apply(() => client.updateContextCapture({ enabled: next }), next ? t.enabled : t.disabled)
            }
          />
          {t.toggle}
        </label>
        {!summary.enabled && summary.capture_failures && (
          <span className="text-[12px] text-fg-3">{t.failuresStill}</span>
        )}
        <span className={cn("lg-num text-[12px]", diskRatio > 0.9 ? "text-warn" : "text-fg-3")}>
          {t.usage(formatNumber(summary.stored_records), formatNumber(summary.max_records))} ·{" "}
          {formatBytes(summary.stored_bytes)} / {formatBytes(summary.max_total_bytes)}
        </span>
        {(summary.skipped_records ?? 0) > 0 && (
          <span className="text-[12px] text-warn">
            {t.skipped(<span className="lg-num">{summary.skipped_records}</span>)}
          </span>
        )}
        <Button
          size="sm"
          className="ml-auto"
          aria-expanded={open}
          aria-controls={SETTINGS_ID}
          onClick={() => setOpen((o) => !o)}
        >
          <Settings2 />
          {t.settings}
          <ChevronDown className={cn("transition-transform duration-150", open && "rotate-180")} />
        </Button>
      </div>

      {open && (
        <div
          id={SETTINGS_ID}
          role="region"
          aria-label={t.settingsAria}
          className="mt-3 grid grid-cols-1 gap-x-10 gap-y-5 border-t border-line pt-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]"
        >
          <div className="flex flex-col gap-4">
            <p className="lg-hint m-0">{t.hint}</p>
            <SwitchRow
              title={t.failuresTitle}
              hint={t.failuresHint}
              checked={summary.capture_failures ?? false}
              disabled={busy || summary.capture_failures === undefined}
              onChange={(next) =>
                void apply(
                  () => client.updateContextCapture({ capture_failures: next }),
                  next ? t.failuresEnabled : t.failuresDisabled,
                )
              }
            />
            {summary.capture_dir && (
              <p className="lg-hint m-0">
                {t.location} <span className="lg-num text-fg-2">{summary.capture_dir}</span>
              </p>
            )}
          </div>

          <form className="flex flex-col gap-3" onSubmit={saveQuota}>
            <div className="grid grid-cols-2 gap-3">
              <div>
                <div className="mb-1.5 flex items-baseline justify-between text-[12px] text-fg-3">
                  <span>{t.records}</span>
                  <span className="lg-num">
                    {formatNumber(summary.stored_records)} / {formatNumber(summary.max_records)}
                  </span>
                </div>
                <Meter
                  ratio={summary.max_records > 0 ? summary.stored_records / summary.max_records : 0}
                  label={t.recordsQuota}
                />
              </div>
              <div>
                <div className="mb-1.5 flex items-baseline justify-between text-[12px] text-fg-3">
                  <span>{t.disk}</span>
                  <span className="lg-num">
                    {formatBytes(summary.stored_bytes)} / {formatBytes(summary.max_total_bytes)}
                  </span>
                </div>
                <Meter ratio={diskRatio} tone={diskRatio > 0.9 ? "warn" : undefined} label={t.diskQuota} />
              </div>
              <Field label={t.maxRecords} htmlFor="ctx-max-records">
                <input
                  id="ctx-max-records"
                  className="lg-input lg-num"
                  type="number"
                  min={1}
                  value={maxRecords}
                  onChange={(e) => {
                    setMaxRecords(e.target.value);
                    setDirty(true);
                  }}
                />
              </Field>
              <Field label={t.maxMb} htmlFor="ctx-max-mb">
                <input
                  id="ctx-max-mb"
                  className="lg-input lg-num"
                  type="number"
                  min={1}
                  value={maxMb}
                  onChange={(e) => {
                    setMaxMb(e.target.value);
                    setDirty(true);
                  }}
                />
              </Field>
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Button type="submit" variant="primary" disabled={busy || !dirty}>
                {t.saveQuota}
              </Button>
              <ConfirmButton
                label={t.clear}
                confirmLabel={t.clearConfirm(formatNumber(summary.stored_records))}
                icon={<Trash2 />}
                disabled={busy || summary.stored_records === 0}
                onConfirm={() => void apply(() => client.clearContextCaptures(), t.cleared)}
              />
            </div>
          </form>
        </div>
      )}
    </Card>
  );
}

/** The selected turn beside the list: its figures and the structure of the request it sent. */
function ContextDock({
  record,
  picked,
  thresholdBps,
  onOpen,
  onPick,
}: {
  record: ContextCaptureRecord;
  /** Whether someone picked this turn. The full payload loads only then, not for every new first row. */
  picked: boolean;
  thresholdBps: number;
  onOpen: (tab: TabId, rewriteKind?: string) => void;
  onPick: () => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.context.view;
  const ts = m.context.sheet;
  const rawOnly = record.raw_request_bytes != null;
  const taskId = rawOnly || !picked ? null : record.task_id;
  const detail = useResource(
    taskId !== null ? () => client.contextCaptureDetail(taskId) : null,
    `context|${taskId ?? ""}`,
  );
  const payload = detail.data?.payload ?? null;
  const rewrites = record.rewrite_count ?? 0;
  const spills = record.spill_count ?? 0;
  return (
    <aside className="lg-dock" aria-label={t.dockAria}>
      <div className="lg-dock-head flex flex-col gap-2">
        <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
          <HarnessBadge id={record.harness_profile} className="font-medium text-fg" />
          <ProviderBadge
            id={record.provider_id}
            mode={record.optimization_mode}
            compact
            className="text-[12.5px] text-fg-2"
          />
          <span className="lg-num ml-auto text-[12px] text-fg-3">{formatDateTime(record.recorded_at_unix_ms)}</span>
        </div>
        <div className="lg-num truncate text-[12px] text-fg-3" title={record.task_id}>
          {record.resolved_model}
          {record.session_id ? ` · ${t.turnOf(shortId(record.session_id), record.session_turn_index)}` : ""}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="primary" onClick={() => onOpen(rawOnly ? "raw" : "timeline")}>
            {rawOnly ? t.openRaw : t.openFull}
          </Button>
          {!rawOnly && (
            <Button size="sm" onClick={() => onOpen("prompts")}>
              {m.context.promptTrace.title}
            </Button>
          )}
          {!rawOnly && rewrites > 0 && (
            <Button size="sm" onClick={() => onOpen("rewrites")}>
              <GitCompare />
              {t.openRewrites(rewrites)}
            </Button>
          )}
          {!rawOnly && spills > 0 && (
            <Button size="sm" title={t.spilledPillHint} onClick={() => onOpen("rewrites", "tool_result_spilled")}>
              <Scissors />
              {t.spilledPill(spills)}
            </Button>
          )}
        </div>
      </div>
      <div className="lg-dock-body flex flex-col gap-4">
        {!rawOnly && (
          <div className="grid grid-cols-2 gap-4">
            <Figure
              label={ts.hitRate}
              value={<HitRate bps={record.cache_hit_rate_bps} thresholdBps={thresholdBps} />}
            />
            <Figure
              label={ts.io}
              value={`${formatNumber(record.total_prompt_tokens)} / ${formatNumber(record.output_tokens)}`}
              sub="tokens"
            />
            <Figure
              label={ts.messages}
              value={ts.messageCount(record.message_count)}
              sub={ts.deltaCount(record.delta_message_count)}
            />
            <Figure label={ts.payload} value={formatBytes(record.payload_bytes)} />
          </div>
        )}
        {record.error && (
          <Note tone="err" icon={<CircleX />}>
            <strong>{ts.failedTitle}</strong>
            <pre className="lg-num m-0 mt-1 max-h-[160px] overflow-auto whitespace-pre-wrap text-[12px]">
              {record.error}
            </pre>
          </Note>
        )}
        {!record.error && record.tool_error_count ? (
          <Note tone="warn" icon={<CircleX />}>
            <strong>{ts.toolErrorTitle(record.tool_error_count)}</strong>
          </Note>
        ) : null}
        {record.prompt_preview && (
          <p className="m-0 line-clamp-3 text-[12.5px] text-fg-3" title={record.prompt_preview}>
            {record.prompt_preview}
          </p>
        )}
        {rawOnly ? (
          <p className="lg-hint m-0">{t.rawOnly}</p>
        ) : (
          <section className="flex flex-col gap-3">
            <h3 className="lg-section-title m-0">{t.structureTitle(formatBytes(record.payload_bytes))}</h3>
            {!picked && (
              <div>
                <Button size="sm" onClick={onPick}>
                  {t.loadStructure}
                </Button>
              </div>
            )}
            {picked && detail.status === "loading" && <Loading label={t.loadingDetail} />}
            {detail.status === "error" && (
              <Note tone="err" icon={<CircleAlert />}>
                {ts.readFailed(detail.error ?? "")}
              </Note>
            )}
            {detail.status === "unsupported" && <Note icon={<CircleAlert />}>{ts.reclaimed}</Note>}
            {payload && (
              <RequestStructureView key={record.task_id} payload={payload} onOpenTimeline={() => onOpen("timeline")} />
            )}
          </section>
        )}
      </div>
    </aside>
  );
}

const PAGE_SIZE = 25;
const SETTINGS_ID = "context-capture-settings";
const FILTER_PANEL_ID = "context-capture-filters";

export function ContextView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { client, snapshot, baseUrl } = useGateway();
  const { m } = useI18n();
  const t = m.context.view;
  const wide = useMediaQuery("(min-width: 1180px)");
  const live = snapshot?.context_capture;
  const advertised = snapshot === null ? null : live !== undefined;
  // A saved turn is readable even while live updates are paused in a
  // background tab. Use the capture API's summary until the stream resumes.
  const captures = useRevisionResource(
    advertised === false ? null : () => client.contextCaptures(),
    `${baseUrl}|${client.demo}|context-captures`,
    live?.revision ?? -1,
  );
  const [selected, setSelected] = useState<ContextCaptureRecord | null>(null);
  const [sheetPreset, setSheetPreset] = useState<{ tab: TabId; rewriteKind: string }>({
    tab: "timeline",
    rewriteKind: "all",
  });
  const [dockId, setDockId] = useState<string | null>(null);
  const [page, setPage] = useState(1);
  const [banner, setBanner] = useState<Banner | null>(null);
  const thresholdBps = snapshot?.cache_telemetry?.low_cache_threshold_bps ?? 5000;
  const lowCachePct = Math.round(thresholdBps / 100);
  const summary = live ?? captures.data?.summary;
  const records = useMemo(() => captures.data?.records ?? [], [captures.data]);
  const argSpillsFocus = arg?.endsWith(":spills");
  const linkedTab = argSpillsFocus ? "rewrites" : arg?.endsWith(":prompts") ? "prompts" : null;
  // A task link can focus the prompt comparison or a spilled tool result.
  const linkedTaskId = arg === null || arg === "spilled" ? null : arg.replace(/:(spills|prompts)$/, "");
  const linked = linkedTaskId !== null ? (records.find((r) => r.task_id === linkedTaskId) ?? null) : null;
  const open = selected ?? linked;
  const linkMissing = linkedTaskId !== null && captures.status === "ready" && linked === null;
  const fo = m.overview.filters;
  const fv = t.filters;
  const [filter, setFilter] = useState<CaptureFilter>(EMPTY_CAPTURE_FILTER);
  const patchFilter = (patch: Partial<CaptureFilter>): void => {
    setFilter((prev) => ({ ...prev, ...patch }));
    setPage(1);
  };
  const filterActive =
    filter.harness !== "all" ||
    filter.provider !== "all" ||
    filter.session !== "all" ||
    filter.model !== "all" ||
    filter.rewrittenOnly ||
    filter.spilledOnly ||
    filter.lowCacheOnly ||
    filter.failedOnly ||
    filter.query.trim() !== "";
  useEffect(() => {
    if (arg === "spilled") {
      setFilter((prev) => ({ ...prev, spilledOnly: true }));
      setPage(1);
    }
  }, [arg]);
  const filtered = useMemo(
    () => records.filter((rec) => matchesCapture(rec, filter, thresholdBps)),
    [records, filter, thresholdBps],
  );
  // Facet counts ignore their own facet, so every option shows what picking it would yield.
  const facets = useMemo(() => {
    const without = (patch: Partial<CaptureFilter>): ContextCaptureRecord[] =>
      records.filter((rec) => matchesCapture(rec, { ...filter, ...patch }, thresholdBps));
    return {
      byHarness: countInOrder(without({ harness: "all" }), captureHarness),
      byProvider: countInOrder(without({ provider: "all" }), captureProvider),
      bySession: countInOrder(without({ session: "all" }), (rec) => rec.session_id || null),
      byModel: countInOrder(without({ model: "all" }), (rec) => rec.resolved_model || null),
      rewritten: without({ rewrittenOnly: false }).filter((rec) => (rec.rewrite_count ?? 0) > 0).length,
      spilled: without({ spilledOnly: false }).filter((rec) => (rec.spill_count ?? 0) > 0).length,
      failed: without({ failedOnly: false }).filter(hasFailure).length,
      lowCache: without({ lowCacheOnly: false }).filter(
        (rec) => typeof rec.cache_hit_rate_bps === "number" && rec.cache_hit_rate_bps < thresholdBps,
      ).length,
    };
  }, [records, filter, thresholdBps]);
  const harnessIds = useMemo(() => {
    const ids = new Set(records.map(captureHarness));
    if (filter.harness !== "all") ids.add(filter.harness);
    const known = sortHarnessIds([...ids].filter((id) => id !== UNKNOWN_HARNESS));
    return ids.has(UNKNOWN_HARNESS) ? [...known, UNKNOWN_HARNESS] : known;
  }, [records, filter.harness]);
  const sessionOptions = useMemo(() => {
    const harnessOf = new Map<string, string | null | undefined>();
    for (const rec of records) {
      if (rec.session_id && !harnessOf.has(rec.session_id)) harnessOf.set(rec.session_id, rec.harness_profile);
    }
    const counts = new Map(facets.bySession);
    if (filter.session !== "all" && !counts.has(filter.session)) counts.set(filter.session, 0);
    return [
      { value: "all", label: fo.allSessions },
      ...[...counts].map(([id, count]) => ({
        value: id,
        label: `${harnessMeta(harnessOf.get(id)).label} · ${shortId(id)} (${count})`,
      })),
    ];
  }, [records, facets.bySession, filter.session, fo.allSessions]);
  const modelOptions = useMemo(() => {
    const counts = new Map(facets.byModel);
    if (filter.model !== "all" && !counts.has(filter.model)) counts.set(filter.model, 0);
    return [
      { value: "all", label: fo.allModels },
      ...[...counts].map(([id, count]) => ({ value: id, label: `${id} (${count})` })),
    ];
  }, [facets.byModel, filter.model, fo.allModels]);
  const providerOptions = useMemo(() => {
    const counts = new Map(facets.byProvider);
    if (filter.provider !== "all" && !counts.has(filter.provider)) counts.set(filter.provider, 0);
    const ids = sortProviderIds([...counts.keys()]);
    return [
      { value: "all", label: fo.allProviders },
      ...ids.map((id) => ({ value: id, label: `${providerMeta(id).label} (${counts.get(id) ?? 0})` })),
    ];
  }, [facets.byProvider, filter.provider, fo.allProviders]);

  // Every condition set in the filter panel, as a removable chip. The search text stays in its box.
  const chips: FilterChip[] = [];
  if (filter.harness !== "all") {
    const meta = harnessMeta(filter.harness === UNKNOWN_HARNESS ? null : filter.harness);
    chips.push({
      key: "harness",
      name: meta.label,
      swatch: meta.color,
      onRemove: () => patchFilter({ harness: "all" }),
    });
  }
  if (filter.failedOnly) {
    chips.push({
      key: "failed",
      name: fv.failed,
      icon: <CircleX />,
      tone: "err",
      onRemove: () => patchFilter({ failedOnly: false }),
    });
  }
  if (filter.rewrittenOnly) {
    chips.push({
      key: "rewritten",
      name: fv.rewritten,
      icon: <GitCompare />,
      onRemove: () => patchFilter({ rewrittenOnly: false }),
    });
  }
  if (filter.spilledOnly) {
    chips.push({
      key: "spilled",
      name: fv.spilled,
      icon: <Scissors />,
      onRemove: () => patchFilter({ spilledOnly: false }),
    });
  }
  if (filter.lowCacheOnly) {
    chips.push({
      key: "lowCache",
      name: fo.lowCache(lowCachePct),
      icon: <TrendingDown />,
      onRemove: () => patchFilter({ lowCacheOnly: false }),
    });
  }
  if (filter.provider !== "all") {
    chips.push({
      key: "provider",
      name: `${fo.chip.provider} ${providerMeta(filter.provider).label}`,
      onRemove: () => patchFilter({ provider: "all" }),
    });
  }
  if (filter.session !== "all") {
    chips.push({
      key: "session",
      name: `${fo.chip.session} ${shortId(filter.session)}`,
      onRemove: () => patchFilter({ session: "all" }),
    });
  }
  if (filter.model !== "all") {
    chips.push({
      key: "model",
      name: `${fo.chip.model} ${filter.model}`,
      onRemove: () => patchFilter({ model: "all" }),
    });
  }

  const pages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
  const clampedPage = Math.min(page, pages);
  const shown = filtered.slice((clampedPage - 1) * PAGE_SIZE, clampedPage * PAGE_SIZE);
  // On a wide screen the side panel always shows a turn: the picked one, else the first on the page.
  const docked = wide ? (shown.find((rec) => rec.task_id === dockId) ?? shown[0] ?? null) : null;
  const dockOpen = docked !== null;

  const openSheet = (rec: ContextCaptureRecord, tab: TabId = "timeline", rewriteKind = "all"): void => {
    setSheetPreset({ tab, rewriteKind });
    setSelected(rec);
  };
  // A row click fills the side panel when there is one, and opens the full record otherwise.
  const pick = (rec: ContextCaptureRecord): void => {
    if (wide) setDockId(rec.task_id);
    else openSheet(rec);
  };

  if (advertised === null && captures.status === "loading") {
    return (
      <Card>
        <Loading label={t.waiting} />
      </Card>
    );
  }
  if (advertised === false || (captures.status === "unsupported" && !live)) {
    return (
      <Card>
        <Unsupported feature={t.unsupported} endpoint="GET /api/telemetry/context-captures">
          {t.unsupportedHint}
        </Unsupported>
      </Card>
    );
  }

  return (
    <>
      {summary ? (
        <CaptureControls summary={summary} onBanner={setBanner} onChanged={captures.reload} />
      ) : captures.status === "loading" ? (
        <Card>
          <Loading label={t.loadingState} />
        </Card>
      ) : null}

      {banner && (
        <Note tone={banner.tone} icon={banner.tone === "ok" ? <CircleCheck /> : <CircleAlert />}>
          {banner.text}
        </Note>
      )}

      {linkMissing && linkedTaskId !== null && (
        <Note icon={<CircleAlert />}>
          {t.linkMissing(linkedTaskId)}
        </Note>
      )}

      <div
        className="lg-split"
        data-wide={dockOpen}
        style={dockOpen ? { gridTemplateColumns: "minmax(0, 7fr) minmax(0, 5fr)" } : undefined}
      >
        <Card
          flush
          title={t.saved(records.length)}
          sub={
            filterActive
              ? fv.matched(formatNumber(filtered.length), formatNumber(records.length))
              : dockOpen
                ? t.savedSubWide
                : t.savedSub
          }
        >
          {records.length > 0 && (
            <FilterBar
              query={filter.query}
              onQuery={(query) => patchFilter({ query })}
              placeholder={fv.search}
              chips={chips}
              active={filterActive}
              onClear={() => patchFilter(EMPTY_CAPTURE_FILTER)}
              panelId={FILTER_PANEL_ID}
            >
              <div className="lg-toolbar lg-chiprow" role="group" aria-label={fo.harness}>
                {harnessIds.map((id) => {
                  const meta = harnessMeta(id === UNKNOWN_HARNESS ? null : id);
                  return (
                    <button
                      key={id}
                      type="button"
                      className="lg-chip lg-chip-plain"
                      aria-pressed={filter.harness === id}
                      title={fo.harnessHint(meta.label)}
                      onClick={() => patchFilter({ harness: filter.harness === id ? "all" : id })}
                    >
                      <span className="lg-swatch" style={{ background: meta.color }} aria-hidden="true" />
                      {meta.label}
                      <span className="lg-seg-count">{facets.byHarness.get(id) ?? 0}</span>
                    </button>
                  );
                })}
                {(facets.failed > 0 || filter.failedOnly) && (
                  <button
                    type="button"
                    className="lg-chip"
                    data-tone="err"
                    aria-pressed={filter.failedOnly}
                    title={fv.failedHint}
                    onClick={() => patchFilter({ failedOnly: !filter.failedOnly })}
                  >
                    <CircleX />
                    {fv.failed}
                    <span className="lg-seg-count">{facets.failed}</span>
                  </button>
                )}
                {(facets.rewritten > 0 || filter.rewrittenOnly) && (
                  <button
                    type="button"
                    className="lg-chip"
                    aria-pressed={filter.rewrittenOnly}
                    title={fv.rewrittenHint}
                    onClick={() => patchFilter({ rewrittenOnly: !filter.rewrittenOnly })}
                  >
                    <GitCompare />
                    {fv.rewritten}
                    <span className="lg-seg-count">{facets.rewritten}</span>
                  </button>
                )}
                {(facets.spilled > 0 || filter.spilledOnly) && (
                  <button
                    type="button"
                    className="lg-chip"
                    aria-pressed={filter.spilledOnly}
                    title={fv.spilledHint}
                    onClick={() => patchFilter({ spilledOnly: !filter.spilledOnly })}
                  >
                    <Scissors />
                    {fv.spilled}
                    <span className="lg-seg-count">{facets.spilled}</span>
                  </button>
                )}
                <button
                  type="button"
                  className="lg-chip"
                  aria-pressed={filter.lowCacheOnly}
                  title={fo.lowCacheHint}
                  onClick={() => patchFilter({ lowCacheOnly: !filter.lowCacheOnly })}
                >
                  <TrendingDown />
                  {fo.lowCache(lowCachePct)}
                  <span className="lg-seg-count">{facets.lowCache}</span>
                </button>
              </div>
              <div className="lg-toolbar">
                <Select
                  ariaLabel={fo.provider}
                  className="min-w-[165px] flex-1"
                  value={filter.provider}
                  onChange={(provider) => patchFilter({ provider })}
                  options={providerOptions}
                />
                <Select
                  ariaLabel={fo.session}
                  className="min-w-[180px] flex-1"
                  value={filter.session}
                  onChange={(session) => patchFilter({ session })}
                  options={sessionOptions}
                />
                <Select
                  ariaLabel={fo.model}
                  className="min-w-[180px] flex-1"
                  value={filter.model}
                  onChange={(model) => patchFilter({ model })}
                  options={modelOptions}
                />
              </div>
            </FilterBar>
          )}
          {captures.status === "loading" ? (
            <Loading />
          ) : captures.status === "error" && captures.data === null ? (
            <div className="px-4 pb-4">
              <Note tone="err" icon={<CircleAlert />}>
                {t.readFailed(captures.error ?? "")}
              </Note>
            </div>
          ) : records.length === 0 ? (
            <EmptyState
              icon={<ScrollText />}
              title={summary?.enabled ? t.noneYet : summary?.capture_failures ? t.failuresOnly : t.off}
              hint={summary?.enabled ? t.noneYetHint : summary?.capture_failures ? t.failuresOnlyHint : t.offHint}
            />
          ) : filtered.length === 0 ? (
            <EmptyState icon={<ScrollText />} title={fv.noMatch} />
          ) : (
            <>
              <div className="lg-table-wrap">
                <table className="lg-table">
                  <thead>
                    <tr>
                      <th>{t.col.time}</th>
                      <th>{t.col.harness}</th>
                      <th className="hide-sm">{t.col.provider}</th>
                      <th className="hide-sm">{t.col.model}</th>
                      <th className="num">{t.col.hitRate}</th>
                      <th className="num hide-sm">{t.col.io}</th>
                      <th className="num hide-sm">{t.col.rewrites}</th>
                      <th className="num">{t.col.payload}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {shown.map((rec) => (
                      <tr
                        key={rec.task_id}
                        data-clickable="true"
                        data-tone={rec.error ? "err" : rec.tool_error_count ? "warn" : undefined}
                        aria-selected={docked !== null ? docked.task_id === rec.task_id : undefined}
                        tabIndex={0}
                        onClick={() => pick(rec)}
                        onDoubleClick={() => openSheet(rec)}
                        onKeyDown={(ev) => {
                          if (ev.key === "Enter") {
                            // Enter on the turn the side panel already shows opens its full record.
                            if (docked?.task_id === rec.task_id) openSheet(rec);
                            else pick(rec);
                          }
                        }}
                      >
                        <td className="lg-num whitespace-nowrap text-[12px] text-fg-3">
                          {formatSmartTime(rec.recorded_at_unix_ms)}
                          {rec.error && (
                            <span className="ml-2" title={rec.error}>
                              <Pill tone="err">{t.failedPill}</Pill>
                            </span>
                          )}
                          {!rec.error && rec.tool_error_count ? (
                            <span className="ml-2">
                              <Pill tone="warn">{t.toolErrorPill(rec.tool_error_count)}</Pill>
                            </span>
                          ) : null}
                          {rec.raw_request_bytes != null && (
                            <span className="ml-1.5">
                              <Pill>{t.rawPill}</Pill>
                            </span>
                          )}
                        </td>
                        <td className="whitespace-nowrap">
                          <button
                            type="button"
                            className="lg-cellfilter"
                            aria-pressed={filter.harness === captureHarness(rec)}
                            title={fo.harnessHint(harnessMeta(rec.harness_profile).label)}
                            onClick={(ev) => {
                              ev.stopPropagation();
                              const id = captureHarness(rec);
                              patchFilter({ harness: filter.harness === id ? "all" : id });
                            }}
                            onKeyDown={(ev) => ev.stopPropagation()}
                          >
                            <HarnessBadge id={rec.harness_profile} className="text-fg" />
                          </button>
                          {rec.session_id && (
                            <button
                              type="button"
                              className="lg-cellfilter lg-num ml-3 text-[11.5px] text-fg-4 max-md:hidden"
                              aria-pressed={filter.session === rec.session_id}
                              title={fo.sessionHint}
                              onClick={(ev) => {
                                ev.stopPropagation();
                                const id = rec.session_id ?? "all";
                                patchFilter({ session: filter.session === id ? "all" : id });
                              }}
                              onKeyDown={(ev) => ev.stopPropagation()}
                            >
                              {shortId(rec.session_id)}
                            </button>
                          )}
                        </td>
                        <td className="hide-sm whitespace-nowrap">
                          <button
                            type="button"
                            className="lg-cellfilter"
                            aria-pressed={filter.provider === captureProvider(rec)}
                            title={fo.provider}
                            onClick={(ev) => {
                              ev.stopPropagation();
                              const id = captureProvider(rec);
                              patchFilter({ provider: filter.provider === id ? "all" : id });
                            }}
                            onKeyDown={(ev) => ev.stopPropagation()}
                          >
                            <ProviderBadge id={rec.provider_id} mode={rec.optimization_mode} compact className="text-fg" />
                          </button>
                        </td>
                        <td className="lg-num hide-sm max-w-[220px] truncate text-[12px]" title={rec.resolved_model}>
                          {rec.resolved_model}
                        </td>
                        <td className="num">
                          <HitRate bps={rec.cache_hit_rate_bps} thresholdBps={thresholdBps} />
                        </td>
                        <td className="num hide-sm whitespace-nowrap">
                          {formatNumber(rec.total_prompt_tokens)}
                          <span className="text-fg-4"> / </span>
                          {formatNumber(rec.output_tokens)}
                        </td>
                        <td className="num hide-sm">
                          {rec.rewrite_count || rec.spill_count ? (
                            <span className="inline-flex items-center justify-end gap-1">
                              {rec.spill_count ? (
                                <button
                                  type="button"
                                  className="lg-pill-btn"
                                  title={t.spilledPillHint}
                                  onClick={(ev) => {
                                    ev.stopPropagation();
                                    openSheet(rec, "rewrites", "tool_result_spilled");
                                  }}
                                  onKeyDown={(ev) => ev.stopPropagation()}
                                >
                                  <Pill tone="warn" icon={<Scissors />}>
                                    {t.spilledPill(rec.spill_count)}
                                  </Pill>
                                </button>
                              ) : null}
                              {rec.rewrite_count ? <Pill>{rec.rewrite_count}</Pill> : null}
                            </span>
                          ) : (
                            <span className="text-fg-4">—</span>
                          )}
                        </td>
                        <td className="num whitespace-nowrap">{formatBytes(rec.payload_bytes)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <Pager page={clampedPage} pages={pages} total={filtered.length} onPage={setPage} />
            </>
          )}
        </Card>

        {docked !== null && (
          <ContextDock
            record={docked}
            picked={docked.task_id === dockId}
            thresholdBps={thresholdBps}
            onOpen={(tab, rewriteKind) => openSheet(docked, tab, rewriteKind)}
            onPick={() => setDockId(docked.task_id)}
          />
        )}
      </div>

      <ContextSheet
        record={open}
        thresholdBps={thresholdBps}
        initialTab={selected === null && linkedTab ? linkedTab : sheetPreset.tab}
        initialRewriteKind={
          selected === null && argSpillsFocus ? "tool_result_spilled" : sheetPreset.rewriteKind
        }
        onClose={() => {
          setSelected(null);
          setSheetPreset({ tab: "timeline", rewriteKind: "all" });
          if (arg !== null) navigate("context");
        }}
      />
    </>
  );
}
