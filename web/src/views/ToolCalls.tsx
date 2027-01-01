import { TransportBadge } from "@/components/TransportBadge";
import * as React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ChevronDown,
  ChevronUp,
  BotMessageSquare,
  CircleAlert,
  FilterX,
  LoaderCircle,
  MousePointerClick,
  Radio,
  Scissors,
  Sparkles,
  Wrench,
} from "lucide-react";
import { RankedBars } from "@/components/charts";
import { ElasticCard } from "@/components/ElasticCard";
import { Skyline, type SkylineMetric } from "@/components/Skyline";
import { activityPreview } from "@/lib/webtools";
import { InspectorTitle, ToolCallInspector } from "@/components/ToolCallInspector";
import { ToolGlyph } from "@/components/ToolExchange";
import { Sheet } from "@/components/ui/dialog";
import {
  Button,
  Card,
  EmptyState,
  HarnessBadge,
  Latency,
  Loading,
  Note,
  Pager,
  ProviderBadge,
  SearchInput,
  Segmented,
  type SegOption,
  Select,
  Switch,
  Unsupported,
} from "@/components/ui";
import { evidence, previewEvidence, toolEvidence } from "@/lib/assistant/evidence";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { useMediaQuery } from "@/hooks/useMediaQuery";
import {
  formatBytes,
  formatDurationMs,
  formatNumber,
  formatPct,
  formatSmartTime,
  shortId,
} from "@/lib/format";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { TOOL_SCALE, latencyTone } from "@/lib/latency";
import {
  EMPTY_FILTER,
  type HarnessStats,
  type ToolCallFilter,
  type ToolKind,
  aggregateByHarness,
  classifyTool,
  countBy,
  displayToolName,
  errorKindLabel,
  filterToolCalls,
  isFailure,
  isFilterActive,
  recordKind,
  routeLabel,
  toolKindLabel,
} from "@/lib/toolcalls";
import type { ToolCallRecord, ToolCallTelemetrySummary } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

const PAGE_SIZE = 60;
const KIND_ORDER: readonly ToolKind[] = ["orchestrator", "patch", "shell", "file", "search", "web", "other"];

/* ---------- Harness strip ---------- */

function HarnessStrip({
  stats,
  active,
  wide,
  onToggle,
}: {
  stats: HarnessStats[];
  active: string;
  wide: boolean;
  onToggle: (harness: string) => void;
}): React.JSX.Element | null {
  const { m } = useI18n();
  const t = m.tools.board;
  if (stats.length === 0) return null;
  return (
    <Card bodyClassName="p-1.5">
      <div
        className="grid grid-cols-2 gap-1 sm:grid-cols-3"
        style={wide ? { gridTemplateColumns: `repeat(${stats.length}, minmax(0, 1fr))` } : undefined}
        role="group"
        aria-label={t.aria}
      >
        {stats.map((s) => (
          <button
            key={s.harness}
            type="button"
            className="flex min-w-0 cursor-pointer flex-col gap-0.5 rounded-md border border-transparent px-2.5 py-2 text-left transition-colors hover:bg-hover aria-pressed:border-accent-solid aria-pressed:bg-accent-soft"
            aria-pressed={active === s.harness}
            onClick={() => onToggle(s.harness)}
          >
            <span className="flex min-w-0 items-center gap-2">
              <HarnessBadge id={s.harness} className="min-w-0 text-[13px] font-semibold text-fg" />
              <span className="lg-num ml-auto flex-none text-[11.5px] text-fg-3">
                {t.calls(formatNumber(s.calls))}
              </span>
            </span>
            <span className="lg-num flex min-w-0 flex-wrap gap-x-2.5 text-[11px] text-fg-3">
              <span title={t.failureRate} className={s.failures > 0 ? "text-err" : undefined}>
                {t.failShort} {formatPct(s.failureRate, 1)}
              </span>
              <span>CodeMode {formatPct(s.orchestratorShare)}</span>
              <span title={t.avgOutput}>
                {t.avgOutShort} {formatBytes(s.avgOutputBytes)}
              </span>
              <span title={t.p50}>
                {t.p50Short} {formatDurationMs(s.p50DurationMs)}
              </span>
            </span>
          </button>
        ))}
      </div>
    </Card>
  );
}

/* ---------- Thin I/O skyline ---------- */

const SKYLINE_COLLAPSED_KEY = "lg.tools.skylineCollapsed";

function readSkylineCollapsed(): boolean {
  try {
    return window.localStorage.getItem(SKYLINE_COLLAPSED_KEY) === "1";
  } catch {
    return false;
  }
}

/* ---------- Call stream ---------- */

function CallRow({
  rec,
  selected,
  hot,
  fresh,
  maxDuration,
  onSelect,
  onHover,
}: {
  rec: ToolCallRecord;
  selected: boolean;
  hot: boolean;
  fresh: boolean;
  maxDuration: number;
  onSelect: (rec: ToolCallRecord) => void;
  onHover: (id: string | null) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.tools.row;
  const failed = isFailure(rec);
  const pending = rec.status === "pending";
  const name = displayToolName(rec);
  const durTone = rec.duration_ms != null ? latencyTone(rec.duration_ms, TOOL_SCALE) : undefined;
  const unwrapped = rec.route === "namespace_hub" || rec.route === "generic_dispatcher";
  const raw = failed && rec.output_preview ? rec.output_preview : rec.input_preview;
  const preview = rec.route === "provider_hosted" ? activityPreview(raw) : raw;
  // Square-root keeps short calls visible beside a multi-second outlier.
  const durRatio =
    maxDuration > 0 && rec.duration_ms != null ? Math.sqrt(rec.duration_ms / maxDuration) : 0;
  return (
    <li
      id={`call-${rec.call_id}`}
      role="option"
      aria-selected={selected}
      className="lg-call"
      data-failed={failed}
      data-status={rec.status}
      data-hot={hot}
      data-fresh={fresh ? "true" : undefined}
      onClick={() => onSelect(rec)}
      onMouseEnter={() => onHover(rec.call_id)}
      onMouseLeave={() => onHover(null)}
    >
      <ToolGlyph kind={recordKind(rec)} failed={failed} />
      <div className="min-w-0">
        <div className="flex min-w-0 items-center gap-1.5">
          <span className="lg-call-name">{name}</span>
          {unwrapped && (
            <span className="lg-num lg-clip min-w-0 text-[11px] text-fg-4" title={t.unwrappedFrom(rec.wire_tool_name)}>
              ← {rec.wire_tool_name}
            </span>
          )}
          {rec.route !== "client_roundtrip" && !unwrapped && (
            <span className="lg-call-route">{routeLabel(rec.route)}</span>
          )}
          {rec.v4a_auto_repaired && (
            <span className="lg-call-flag" title={t.v4a}>
              <Sparkles />
            </span>
          )}
          {rec.output_spilled && (
            <span className="lg-call-flag" title={t.spilled}>
              <Scissors />
            </span>
          )}
          {rec.output_sanitized && (
            <span className="lg-call-flag" title={t.sanitized}>
              <Wrench />
            </span>
          )}
        </div>
        <div className="lg-call-preview" data-tone={failed ? "err" : undefined}>
          {preview || "—"}
        </div>
      </div>
      <div className="lg-call-io">
        {rec.output_spilled &&
        rec.forwarded_output_bytes != null &&
        rec.forwarded_output_bytes < rec.output_bytes ? (
          <span title={t.spilledTo(formatBytes(rec.forwarded_output_bytes))}>
            <span className="text-fg-3 line-through">{formatBytes(rec.output_bytes)}</span>
            <span className="text-fg-4"> → </span>
            <span className="font-medium text-warn-fg">{formatBytes(rec.forwarded_output_bytes)}</span>
          </span>
        ) : (
          <>
            <span>{formatBytes(rec.input_bytes)}</span>
            <span className="text-fg-4"> → </span>
            <span className={rec.output_bytes > 9600 ? "font-medium text-fg" : undefined}>
              {pending ? (rec.route === "client_roundtrip" || unwrapped ? m.tools.inspector.awaiting : "—") : rec.status === "abandoned" && !rec.output_bytes ? "—" : formatBytes(rec.output_bytes)}
            </span>
          </>
        )}
      </div>
      <div className="lg-call-dur" data-tone={failed ? "err" : durTone}>
        {pending ? (
          <span className="inline-flex items-center gap-1 text-accent">
            <LoaderCircle className="lg-spin h-3 w-3" />
            {rec.client_wait ? m.tools.clientWait.pending : t.running}
          </span>
        ) : rec.client_wait && rec.status === "abandoned" ? (
          <span className="text-warn" title={m.tools.clientWait.missing}>{m.tools.status.abandoned}</span>
        ) : (
          <Latency ms={rec.duration_ms} kind="tool" />
        )}
        <span className="lg-durbar" aria-hidden="true">
          <span style={{ width: `${durRatio * 100}%` }} />
        </span>
      </div>
    </li>
  );
}

interface CallGroup {
  taskId: string;
  head: ToolCallRecord;
  records: ToolCallRecord[];
}

function groupByTurn(records: ToolCallRecord[]): CallGroup[] {
  const groups: CallGroup[] = [];
  for (const rec of records) {
    const last = groups[groups.length - 1];
    if (last && last.taskId === rec.task_id) last.records.push(rec);
    else groups.push({ taskId: rec.task_id, head: rec, records: [rec] });
  }
  return groups;
}

/* ---------- Degraded view for gateways without per-call telemetry ---------- */

function LegacyToolNames(): React.JSX.Element | null {
  const { snapshot } = useGateway();
  const { m } = useI18n();
  const rows = useMemo(() => {
    const names: string[] = [];
    for (const task of snapshot?.recent_tasks ?? []) names.push(...task.client_tool_calls);
    return countBy(names, (n) => n).slice(0, 12);
  }, [snapshot?.recent_tasks]);
  if (rows.length === 0) return null;
  return (
    <Card
      title={m.tools.legacy.title}
      sub={m.tools.legacy.sub}
    >
      <RankedBars
        rows={rows.map(([name, count]) => ({
          key: name,
          label: (
            <span className="flex items-center gap-2">
              <ToolGlyph kind={classifyTool(name)} size="sm" />
              <span className="lg-num lg-clip">{name}</span>
            </span>
          ),
          value: count,
          display: m.tools.legacy.times(count),
          hint: name,
        }))}
        labelWidth={220}
        color="var(--lg-s-neutral)"
      />
    </Card>
  );
}

/** Turns whose saved low-cache payload already holds real tool round-trips. */
function ReplayableTurns({ onOpen }: { onOpen: (taskId: string) => void }): React.JSX.Element | null {
  const { lowCacheRecords } = useGateway();
  const { m } = useI18n();
  const t = m.tools.replay;
  const turns = useMemo(
    () =>
      lowCacheRecords
        .filter(
          (r) =>
            (r.request_metrics?.tool_call_part_count ?? 0) > 0 &&
            r.request_capture?.full_payload_saved === true,
        )
        .sort((a, b) => b.recorded_at_unix_ms - a.recorded_at_unix_ms)
        .slice(0, 8),
    [lowCacheRecords],
  );
  if (turns.length === 0) return null;
  return (
    <Card
      flush
      title={t.title}
      sub={t.sub}
    >
      <div className="lg-table-wrap">
        <table className="lg-table">
          <thead>
            <tr>
              <th>{t.time}</th>
              <th className="hide-sm">{t.modelSession}</th>
              <th className="num">{t.calls}</th>
              <th className="num hide-sm">{t.sizes}</th>
              <th>Prompt</th>
            </tr>
          </thead>
          <tbody>
            {turns.map((rec) => (
              <tr
                key={`${rec.task_id}-${rec.recorded_at_unix_ms}`}
                data-clickable="true"
                tabIndex={0}
                onClick={() => onOpen(rec.task_id)}
                onKeyDown={(ev) => {
                  if (ev.key === "Enter") onOpen(rec.task_id);
                }}
              >
                <td className="lg-num whitespace-nowrap text-[12px] text-fg-3">
                  {formatSmartTime(rec.recorded_at_unix_ms)}
                </td>
                <td className="hide-sm whitespace-nowrap">
                  <span className="lg-num text-[12px] text-fg">{rec.resolved_model}</span>
                  <span className="lg-num ml-2 text-[11.5px] text-fg-4">{shortId(rec.session_id)}</span>
                </td>
                <td className="num">{t.times(rec.request_metrics?.tool_call_part_count ?? 0)}</td>
                <td className="num hide-sm whitespace-nowrap">
                  {formatBytes(rec.request_metrics?.tool_call_bytes ?? 0)}
                  <span className="text-fg-4"> / </span>
                  {formatBytes(rec.request_metrics?.tool_result_bytes ?? 0)}
                </td>
                <td className="max-w-[360px]">
                  <span className="lg-clip text-[12px] text-fg-3" title={rec.prompt_preview}>
                    {rec.prompt_preview || "—"}
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Card>
  );
}

function BufferStatus({ summary }: { summary: ToolCallTelemetrySummary }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.tools.buffer;
  return (
    <span
      title={t.hint(
        formatBytes(summary.stored_bytes),
        formatBytes(summary.max_total_bytes),
        formatNumber(summary.total_evicted),
      )}
    >
      {t.cap(formatNumber(summary.max_records))}
    </span>
  );
}

/* ---------- View ---------- */

export function ToolCallsView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { snapshot, client, baseUrl, toolCalls, toolCallsStatus, toolCallsError, reloadToolCalls } = useGateway();
  const captureSummary = snapshot?.context_capture;
  const captures = useRevisionResource(
    captureSummary && captureSummary.stored_records > 0 ? () => client.contextCaptures() : null,
    `${baseUrl}|${client.demo}|context-captures`, captureSummary?.revision ?? -1,
  );
  const { m } = useI18n();
  const t = m.tools.view;
  const summary = snapshot?.tool_call_telemetry;
  const wide = useMediaQuery("(min-width: 1180px)");

  const [filter, setFilter] = useState<ToolCallFilter>(EMPTY_FILTER);
  const [page, setPage] = useState(1);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [hoverId, setHoverId] = useState<string | null>(null);
  const [metric, setMetric] = useState<SkylineMetric>("bytes");
  const [follow, setFollow] = useState(false);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [freshIds, setFreshIds] = useState<ReadonlySet<string>>(new Set());
  const [skylineCollapsed, setSkylineCollapsed] = useState<boolean>(readSkylineCollapsed);
  const splitRef = useRef<HTMLDivElement | null>(null);

  const toggleSkyline = (): void => {
    setSkylineCollapsed((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(SKYLINE_COLLAPSED_KEY, next ? "1" : "0");
      } catch {
        // The preference simply does not persist when storage is unavailable.
      }
      return next;
    });
  };

  const patchFilter = useCallback((patch: Partial<ToolCallFilter>): void => {
    setFilter((f) => ({ ...f, ...patch }));
    setPage(1);
  }, []);

  const records = useMemo(
    () =>
      [...toolCalls].sort((a, b) => b.started_at_unix_ms - a.started_at_unix_ms || b.seq - a.seq),
    [toolCalls],
  );
  const filtered = useMemo(() => filterToolCalls(records, filter), [records, filter]);
  const pages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
  const clampedPage = Math.min(page, pages);
  const pageRecords = useMemo(
    () => filtered.slice((clampedPage - 1) * PAGE_SIZE, clampedPage * PAGE_SIZE),
    [filtered, clampedPage],
  );
  const chronological = useMemo(() => [...pageRecords].reverse(), [pageRecords]);
  const groups = useMemo(() => groupByTurn(pageRecords), [pageRecords]);
  const maxDuration = useMemo(
    () => pageRecords.reduce((m, r) => Math.max(m, r.duration_ms ?? 0), 0),
    [pageRecords],
  );

  // The board stays a comparison even while one harness is picked.
  const harnessStats = useMemo(
    () => aggregateByHarness(filterToolCalls(records, { ...filter, harness: "all" })),
    [records, filter],
  );
  const kindCounts = useMemo(() => {
    const counts = new Map<ToolKind, number>();
    for (const rec of filterToolCalls(records, { ...filter, kind: "all" })) {
      const kind = recordKind(rec);
      counts.set(kind, (counts.get(kind) ?? 0) + 1);
    }
    return counts;
  }, [records, filter]);
  const kindTotal = useMemo(() => {
    let total = 0;
    for (const count of kindCounts.values()) total += count;
    return total;
  }, [kindCounts]);
  const hostedCount = useMemo(
    () => filterToolCalls(records, { ...filter, providerOnly: true }).length,
    [records, filter],
  );
  const failureCount = useMemo(
    () => filterToolCalls(records, { ...filter, errorsOnly: false }).filter(isFailure).length,
    [records, filter],
  );
  const spilledCount = useMemo(
    () => filterToolCalls(records, { ...filter, spilledOnly: false }).filter((r) => r.output_spilled).length,
    [records, filter],
  );
  const sessionOptions = useMemo(() => {
    const harnessOf = new Map<string, string>();
    for (const rec of records) {
      if (rec.session_id) harnessOf.set(rec.session_id, rec.harness_profile);
    }
    return [
      { value: "all", label: t.allSessions },
      ...countBy(records, (r) => r.session_id).map(([id, count]) => ({
        value: id,
        label: `${harnessMeta(harnessOf.get(id)).label} · ${shortId(id)} (${count})`,
      })),
    ];
  }, [records, t.allSessions]);
  // Spilled calls only, optionally of one result turn, with the first one open.
  const openSpilled = useCallback(
    (resultTask?: string): void => {
      const nextFilter: ToolCallFilter = { ...EMPTY_FILTER, spilledOnly: true, resultTask };
      const matches = filterToolCalls(records, nextFilter);
      setFilter(nextFilter);
      setPage(1);
      if (matches[0]) {
        setSelectedId(matches[0].call_id);
        setSheetOpen(true);
      }
    },
    [records],
  );

  // The URL argument is either a call to open or a search to run.
  const appliedArg = useRef<string | null>(null);
  useEffect(() => {
    if (arg === null) {
      appliedArg.current = null;
      return;
    }
    if (toolCallsStatus !== "ready" || appliedArg.current === arg) return;
    appliedArg.current = arg;
    if (arg === "spilled" || arg.startsWith("spilled:")) {
      openSpilled(arg.startsWith("spilled:") ? arg.slice("spilled:".length) : undefined);
      return;
    }
    if (arg.startsWith("hosted:")) {
      setFilter({ ...EMPTY_FILTER, providerOnly: true, query: arg.slice("hosted:".length) });
      setPage(1);
      return;
    }
    const index = records.findIndex((r) => r.call_id === arg);
    if (index >= 0) {
      setFilter(EMPTY_FILTER);
      setPage(Math.floor(index / PAGE_SIZE) + 1);
      setSelectedId(arg);
      setSheetOpen(true);
    } else {
      setFilter({ ...EMPTY_FILTER, query: arg });
      setPage(1);
    }
  }, [arg, toolCallsStatus, records, openSpilled]);

  // Selection is derived: on a wide screen the pane always shows something.
  const selected =
    filtered.find((r) => r.call_id === selectedId) ?? (wide ? (pageRecords[0] ?? null) : null);
  const selectedIndex = selected ? pageRecords.findIndex((r) => r.call_id === selected.call_id) : -1;
  const autoPicked = wide && selected !== null && selected.call_id !== selectedId ? selected.call_id : null;
  useEffect(() => {
    // Pin the first row unless the URL selected a specific call in the
    // same render. A later arrival should not steal either selection.
    if (autoPicked !== null) {
      setSelectedId((current) => current === selectedId ? autoPicked : current);
    }
  }, [autoPicked, selectedId]);

  const select = useCallback((rec: ToolCallRecord, reveal = false): void => {
    setSelectedId(rec.call_id);
    setSheetOpen(true);
    if (reveal) {
      window.requestAnimationFrame(() => {
        document.getElementById(`call-${rec.call_id}`)?.scrollIntoView({ block: "nearest" });
      });
    }
  }, []);

  const move = useCallback(
    (delta: number): void => {
      if (pageRecords.length === 0) return;
      const from = selectedIndex < 0 ? (delta > 0 ? -1 : 0) : selectedIndex;
      const next = pageRecords[Math.max(0, Math.min(pageRecords.length - 1, from + delta))];
      if (next) select(next, true);
    },
    [pageRecords, selectedIndex, select],
  );

  // J / K walk the stream from anywhere on the page, like a mail client.
  useEffect(() => {
    const onKey = (ev: KeyboardEvent): void => {
      if (ev.defaultPrevented || ev.metaKey || ev.ctrlKey || ev.altKey) return;
      // The target is the document itself when nothing is focused.
      const target = ev.target instanceof Element ? ev.target : null;
      if (target?.closest("input, textarea, select, [contenteditable='true']")) return;
      if (ev.key === "j") move(1);
      else if (ev.key === "k") move(-1);
      else return;
      ev.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [move]);

  // Calls that arrived after the first load flash once as they land.
  const seen = useRef<Set<string>>(new Set());
  const primed = useRef(false);
  const followRef = useRef(follow);
  followRef.current = follow;
  useEffect(() => {
    if (toolCallsStatus !== "ready") return;
    const arrived = new Set<string>();
    for (const rec of records) {
      if (seen.current.has(rec.call_id)) continue;
      seen.current.add(rec.call_id);
      if (primed.current) arrived.add(rec.call_id);
    }
    primed.current = true;
    if (arrived.size === 0) return;
    setFreshIds(arrived);
    if (followRef.current) {
      const newest = records[0];
      if (newest) {
        setPage(1);
        setSelectedId(newest.call_id);
      }
    }
    const timer = window.setTimeout(() => setFreshIds(new Set()), 2200);
    return () => window.clearTimeout(timer);
  }, [records, toolCallsStatus]);

  const elasticIo = snapshot?.elastic_io;
  const elasticSessions = snapshot?.session_pool?.sessions ?? [];

  if (toolCallsStatus === "unsupported") {
    return (
      <>
        <Card>
          <Unsupported feature={t.unsupported} endpoint="GET /api/telemetry/tool-calls" />
        </Card>
        <ReplayableTurns onOpen={(taskId) => navigate("cache", taskId)} />
        <LegacyToolNames />
        {elasticIo && <ElasticCard io={elasticIo} sessions={elasticSessions} />}
      </>
    );
  }
  if (toolCallsStatus === "loading") {
    return (
      <>
        <Card>
          <Loading label={t.loading} />
        </Card>
        {elasticIo && <ElasticCard io={elasticIo} sessions={elasticSessions} />}
      </>
    );
  }
  if (toolCallsStatus === "error" && records.length === 0) {
    return (
      <>
        <Note tone="err" icon={<CircleAlert />}>
          {t.loadFailed(toolCallsError ?? "")}
          <Button size="sm" className="ml-2" onClick={reloadToolCalls}>
            {t.retry}
          </Button>
        </Note>
        {elasticIo && <ElasticCard io={elasticIo} sessions={elasticSessions} />}
      </>
    );
  }
  if (records.length === 0) {
    return (
      <>
        <Card>
          <EmptyState
            icon={<Wrench />}
            title={t.empty}
            hint={t.emptyHint}
          />
        </Card>
        {elasticIo && <ElasticCard io={elasticIo} sessions={elasticSessions} />}
      </>
    );
  }

  const active = isFilterActive(filter);
  const position =
    selectedIndex >= 0 ? `${selectedIndex + 1} / ${pageRecords.length}` : undefined;
  const inspector = selected ? (
    <>
      <Button size="sm" variant="ghost" className="mb-2" onClick={async () => {
        const { call_id, task_id, error_kind, status, wire_tool_name } = selected;
        const item = await toolEvidence(client, selected).catch(() =>
          evidence(wire_tool_name, { call_id, task_id, error_kind, status }));
        if (previewEvidence(client, item)) setSheetOpen(false);
      }}>
        <BotMessageSquare />
        {m.chat.assistant}
      </Button>
      <ToolCallInspector
        key={selected.call_id}
        record={selected}
        position={position}
        onPrev={selectedIndex > 0 ? () => move(-1) : undefined}
        onNext={selectedIndex >= 0 && selectedIndex < pageRecords.length - 1 ? () => move(1) : undefined}
        onOpenCatalog={(sessionId) => navigate("catalog", sessionId)}
        onFilterSession={(sessionId) => patchFilter({ session: sessionId })}
        onOpenContextSpills={
          captures.data?.records.some((r) => r.task_id === selected.result_task_id && (r.spill_count ?? 0) > 0)
            ? (taskId) => navigate("context", `${taskId}:spills`)
            : undefined
        }
      />
    </>
  ) : null;

  // The stream sits above the cards that filter it; bring it back into view.
  const revealStream = (): void => {
    window.requestAnimationFrame(() => {
      splitRef.current?.scrollIntoView({ block: "start", behavior: "smooth" });
    });
  };
  const kindOptions: Array<SegOption<ToolKind | "all">> = [
    { value: "all", label: t.allKinds, count: kindTotal },
    ...KIND_ORDER.filter((kind) => (kindCounts.get(kind) ?? 0) > 0 || filter.kind === kind).map((kind) => ({
      value: kind,
      label: (
        <>
          <ToolGlyph kind={kind} size="sm" />
          {toolKindLabel(kind)}
        </>
      ),
      count: kindCounts.get(kind) ?? 0,
    })),
  ];

  return (
    <>
      <HarnessStrip
        stats={harnessStats}
        active={filter.harness}
        wide={wide}
        onToggle={(harness) => patchFilter({ harness: filter.harness === harness ? "all" : harness })}
      />

      <Card bodyClassName="py-2.5">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
          <span
            className="text-[12.5px] font-semibold text-fg"
            title={metric === "bytes" ? t.skylineBytes : t.skylineDuration}
          >
            {t.skyline}
          </span>
          {!skylineCollapsed && (
            <span className="hidden min-w-0 truncate text-[11.5px] text-fg-4 sm:block">
              {metric === "bytes" ? t.skylineBytes : t.skylineDuration}
            </span>
          )}
          <span className="ml-auto flex items-center gap-2">
            {!skylineCollapsed && (
              <Segmented<SkylineMetric>
                ariaLabel={t.skylineMetric}
                value={metric}
                onChange={setMetric}
                options={[
                  { value: "bytes", label: t.bytes },
                  { value: "duration", label: t.duration },
                ]}
              />
            )}
            <Button
              size="sm"
              variant="ghost"
              icon
              aria-expanded={!skylineCollapsed}
              aria-controls="lg-tools-skyline"
              aria-label={skylineCollapsed ? t.skylineExpand : t.skylineCollapse}
              title={skylineCollapsed ? t.skylineExpand : t.skylineCollapse}
              onClick={toggleSkyline}
            >
              {skylineCollapsed ? <ChevronDown /> : <ChevronUp />}
            </Button>
          </span>
        </div>
        <div id="lg-tools-skyline" className="mt-2" hidden={skylineCollapsed}>
          {skylineCollapsed ? null : chronological.length > 0 ? (
            <Skyline
              compact
              records={chronological}
              metric={metric}
              selectedId={selected?.call_id ?? null}
              hoverId={hoverId}
              onSelect={(rec) => select(rec, true)}
              onHover={setHoverId}
            />
          ) : (
            <p className="lg-hint m-0">{t.noMatch}</p>
          )}
        </div>
      </Card>

      <div ref={splitRef} className="lg-split" data-wide={wide}>
        <Card
          flush
          title={t.stream}
          sub={
            <>
              {active ? `${formatNumber(filtered.length)} / ` : ""}
              {t.count(formatNumber(records.length))}
              {summary && <BufferStatus summary={summary} />}
            </>
          }
          actions={
            <>
              <Button
                size="sm"
                aria-pressed={follow}
                title={t.followHint}
                onClick={() => setFollow((v) => !v)}
              >
                <Radio />
                {t.follow}
              </Button>
            </>
          }
        >
          <div className="lg-toolbar">
            <SearchInput
              value={filter.query}
              onChange={(query) => patchFilter({ query })}
              placeholder={t.search}
              className="min-w-[220px] flex-[2]"
            />
            <Select
              ariaLabel={t.sessionFilter}
              className="min-w-[150px] flex-1"
              value={filter.session}
              onChange={(session) => patchFilter({ session })}
              options={sessionOptions}
            />
            {active && (
              <Button size="sm" variant="ghost" onClick={() => patchFilter(EMPTY_FILTER)}>
                <FilterX />
                {t.clear}
              </Button>
            )}
          </div>
          <div className="lg-toolbar flex-wrap items-center gap-x-4 gap-y-2">
            <Segmented<ToolKind | "all">
              ariaLabel={t.kindFilter}
              value={filter.kind}
              onChange={(kind) => patchFilter({ kind })}
              options={kindOptions}
            />
            <label className="inline-flex cursor-pointer items-center gap-2 text-[12px] text-fg-2">
              <Switch
                checked={filter.providerOnly}
                onChange={(providerOnly) => patchFilter({ providerOnly })}
                label={m.tools.hosted.title}
              />
              {m.tools.hosted.title}
              <span className="lg-seg-count">{hostedCount}</span>
            </label>
            <label className="inline-flex cursor-pointer items-center gap-2 text-[12px] text-fg-2">
              <Switch
                checked={filter.errorsOnly}
                onChange={(errorsOnly) => patchFilter({ errorsOnly })}
                label={t.errorsOnly}
              />
              <CircleAlert className={`h-3.5 w-3.5 ${failureCount > 0 ? "text-err" : "text-fg-4"}`} aria-hidden="true" />
              {t.errorsOnly}
              <span className="lg-seg-count">{failureCount}</span>
            </label>
            {(spilledCount > 0 || filter.spilledOnly) && (
              <label className="inline-flex cursor-pointer items-center gap-2 text-[12px] text-fg-2">
                <Switch
                  checked={filter.spilledOnly}
                  onChange={(spilledOnly) => patchFilter({ spilledOnly })}
                  label={t.spilledOnly}
                />
                <Scissors className="h-3.5 w-3.5 text-fg-4" aria-hidden="true" />
                {t.spilledOnly}
                <span className="lg-seg-count">{spilledCount}</span>
              </label>
            )}
          </div>

          {pageRecords.length === 0 ? (
            <EmptyState
              icon={<FilterX />}
              title={t.noMatchTitle}
              action={
                <Button size="sm" onClick={() => patchFilter(EMPTY_FILTER)}>
                  {t.clear}
                </Button>
              }
            />
          ) : (
            <ul
              className="lg-stream"
              role="listbox"
              tabIndex={0}
              aria-label={t.streamAria}
              aria-activedescendant={selected ? `call-${selected.call_id}` : undefined}
              onKeyDown={(ev) => {
                if (ev.key === "ArrowDown") move(1);
                else if (ev.key === "ArrowUp") move(-1);
                else if (ev.key === "Home" && pageRecords[0]) select(pageRecords[0], true);
                else if (ev.key === "End") {
                  const last = pageRecords[pageRecords.length - 1];
                  if (last) select(last, true);
                } else return;
                ev.preventDefault();
              }}
            >
              {groups.map((group) => (
                <React.Fragment key={`${group.taskId}-${group.head.call_id}`}>
                  <li className="lg-callgroup" role="presentation">
                    <HarnessBadge id={group.head.harness_profile} className="font-medium text-fg-2" />
                    <TransportBadge transport={group.head.tool_transport} />
                    <ProviderBadge id={group.head.provider_id} compact className="max-w-full overflow-hidden text-fg-3" />
                    <span className="lg-num" title={group.head.session_id ?? undefined}>
                      {shortId(group.head.session_id)}
                    </span>
                    <span className="lg-num flex flex-1 items-center justify-between gap-2 whitespace-nowrap">
                      <span>{t.turn(group.head.turn_index)}</span>
                      <span>{formatSmartTime(group.head.started_at_unix_ms)}</span>
                    </span>
                  </li>
                  {group.records.map((rec) => (
                    <CallRow
                      key={rec.call_id}
                      rec={rec}
                      selected={selected?.call_id === rec.call_id}
                      hot={hoverId === rec.call_id}
                      fresh={freshIds.has(rec.call_id)}
                      maxDuration={maxDuration}
                      onSelect={select}
                      onHover={setHoverId}
                    />
                  ))}
                </React.Fragment>
              ))}
            </ul>
          )}
          <Pager page={clampedPage} pages={pages} total={filtered.length} onPage={setPage} />
        </Card>

        {wide && (
          <aside className="lg-dock" aria-label={t.dockAria}>
            {selected && inspector ? (
              <>
                <div className="lg-dock-head">
                  <InspectorTitle record={selected} />
                </div>
                <div className="lg-dock-body">{inspector}</div>
              </>
            ) : (
              <EmptyState
                icon={<MousePointerClick />}
                title={t.pick}
                hint={t.pickHint}
              />
            )}
          </aside>
        )}
      </div>

      {summary && (summary.top_failure_patterns?.length ?? 0) > 0 && (
        <Card
          title={t.failurePatternsTitle}
          sub={t.failurePatternsSub(formatNumber(summary.persisted_failures ?? 0))}
        >
          <RankedBars
            rows={(summary.top_failure_patterns ?? []).slice(0, 6).map((pat) => ({
              key: pat.fingerprint,
              label: (
                <span className="flex min-w-0 items-center gap-2">
                  <ToolGlyph kind={classifyTool(pat.tool_name)} size="sm" failed />
                  <span className="lg-num shrink-0 font-medium text-fg">{pat.tool_name}</span>
                  <span className="shrink-0 text-[11.5px] text-fg-3">
                    {errorKindLabel(pat.error_kind)}
                  </span>
                  <span className="lg-clip text-[12px] text-fg-2" title={pat.signature}>
                    {pat.signature}
                  </span>
                </span>
              ),
              value: pat.count,
              display: formatNumber(pat.count),
              hint: pat.signature,
              onClick: () => {
                patchFilter({ query: pat.tool_name, errorsOnly: true });
                revealStream();
              },
            }))}
            labelWidth={420}
            color="var(--lg-err)"
          />
        </Card>
      )}

      {elasticIo && (
        <ElasticCard
          io={elasticIo}
          sessions={elasticSessions}
          onOpenSpills={() => {
            openSpilled();
            revealStream();
          }}
        />
      )}

      {!wide && (
        <Sheet
          open={sheetOpen && selected !== null}
          onOpenChange={setSheetOpen}
          title={selected ? <InspectorTitle record={selected} /> : t.sheetTitle}
        >
          {inspector}
        </Sheet>
      )}
    </>
  );
}
