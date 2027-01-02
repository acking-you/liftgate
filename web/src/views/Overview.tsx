import { firstOutputLabel } from "@/lib/taskOutput";
import { TaskTokens, TokenBreakdown } from "@/components/TokenBreakdown";
import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  ArrowRight,
  CircleAlert,
  CircleDollarSign,
  Gauge,
  Layers,
  MessagesSquare,
  Sparkles,
  ScrollText,
  TrendingDown,
  Wrench,
} from "lucide-react";
import { CacheTrendChart } from "@/components/charts";
import { FilterBar, type FilterChip } from "@/components/FilterBar";
import { useProbeTaskIds } from "@/lib/probes";
import {
  ModelRoute,
  PhasePill,
  TaskActivity,
  TaskCharge,
  TaskSheet,
  ToolOutcome,
  taskTone,
} from "@/components/TaskSheet";
import {
  Button,
  Card,
  EmptyState,
  HarnessBadge,
  HitRate,
  Latency,
  Meter,
  Note,
  Pager,
  ProviderBadge,
  Segmented,
  Select,
  Stat,
  StatGrid,
  Tag,
} from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { useToday } from "@/hooks/useToday";
import { addDays } from "@/lib/days";
import {
  formatBpsPct,
  formatClock,
  formatCompact,
  formatNumber,
  formatPct,
  formatUsd,
  protocolPath,
  shortId,
  reportedHitBps,
} from "@/lib/format";
import { harnessMeta, sortHarnessIds } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { cacheKpi, sessionReuseRatio } from "@/lib/stats";
import {
  EMPTY_TASK_FILTER,
  type TaskFilter,
  UNKNOWN_HARNESS,
  countInOrder,
  filterTasks,
  isTaskFilterActive,
  isTaskLowCache,
  isTaskProblem,
  loadTaskFilter,
  saveTaskFilter,
  summarizeTasks,
  taskHarness,
  taskProvider,
  transportKind,
} from "@/lib/taskfilter";
import { TransportBadge } from "@/components/TransportBadge";
import { ToolTrail } from "@/components/ToolTrail";
import { isFailure, toolOutcomesByTask } from "@/lib/toolcalls";
import { TOOL_TRANSPORTS, type TaskProtocol, type TaskSnapshot } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

const TASK_PAGE_SIZE = 15;
const FILTER_PANEL_ID = "overview-task-filters";

const PROTOCOL_LABEL: Record<TaskProtocol, string> = {
  openai_responses: "Responses",
  anthropic_messages: "Messages",
};

/** One active filter facet, shown as a chip that clears just that facet. */
interface ActiveChip extends Omit<FilterChip, "onRemove"> {
  clear: Partial<TaskFilter>;
}

/** The end of a running turn's latest output, for a two-line card. */
function latestOutput(task: TaskSnapshot): string {
  const text = task.output_tail ?? task.output_preview;
  return text.length > 160 ? `…${text.slice(-160)}` : text;
}

function InFlight({
  task,
  probe,
  onOpen,
  onOpenChat,
}: {
  task: TaskSnapshot;
  probe: boolean;
  onOpen: () => void;
  onOpenChat?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  return (
    <div
      className="lg-activity cursor-pointer transition-colors hover:border-line-strong"
      role="button"
      tabIndex={0}
      onClick={onOpen}
      onKeyDown={(ev) => {
        if (ev.key === "Enter") onOpen();
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex flex-wrap items-center gap-1.5">
          <PhasePill task={task} />
          {task.harness_profile && <HarnessBadge id={task.harness_profile} className="text-[12px] text-fg-2" />}
          {probe && <Tag>{m.overview.probeTag}</Tag>}
          <Tag>{protocolPath(task.protocol)}</Tag>
          <TransportBadge transport={task.tool_transport} />
          <span className="text-[12.5px] text-fg-2">
            <ModelRoute task={task} />
          </span>
        </span>
        <span className="flex items-center gap-2 text-[12px] text-fg-3">
          {onOpenChat && (
            <Button
              size="sm"
              variant="ghost"
              title={m.overview.openChatHint}
              onClick={(ev) => {
                ev.stopPropagation();
                onOpenChat();
              }}
              onKeyDown={(ev) => ev.stopPropagation()}
            >
              <MessagesSquare />
              {m.overview.openChat}
            </Button>
          )}
          <Latency ms={task.elapsed_ms} kind="elapsed" pending />
          {task.ttft_ms != null ? (
            <span className="flex items-center gap-1">
              TTFT <Latency ms={task.ttft_ms} kind="ttft" />
            </span>
          ) : (
            // Still waiting for the first token: judge the wait so far against the TTFT scale.
            <span className="flex items-center gap-1">
              TTFT <Latency ms={task.elapsed_ms} kind="ttft" />…
            </span>
          )}
        </span>
      </div>
      {task.prompt_preview && (
        <p className="m-0 line-clamp-2 text-[12.5px] text-fg-3">{task.prompt_preview}</p>
      )}
      {(task.output_tail ?? task.output_preview) && (
        <p className="m-0 line-clamp-2 border-l-2 border-accent-solid pl-2.5 text-[12.5px] text-fg">
          {latestOutput(task)}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11.5px] text-fg-3">
        <span className="lg-num">{task.task_id}</span>
        {task.session_id && (
          <span className="lg-num">
            {task.session_reused ? m.overview.reused : m.overview.created} {shortId(task.session_id)}
          </span>
        )}
        <span className="lg-num">
          {m.overview.inFlightChars(formatNumber(task.thought_chars), formatNumber(task.output_chars))}
        </span>
        <TaskActivity task={task} />
        <ToolTrail task={task} />
      </div>
    </div>
  );
}

export function OverviewView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { client, baseUrl, snapshot, lowCacheRecords, toolCalls, toolCallsStatus } = useGateway();
  const { m } = useI18n();
  const t = m.overview;
  const [filter, setFilter] = useState<TaskFilter>(loadTaskFilter);
  const [taskPage, setTaskPage] = useState(1);

  const metrics = snapshot?.metrics;
  const pool = snapshot?.session_pool;
  const cacheSummary = snapshot?.cache_telemetry;
  const toolSummary = snapshot?.tool_call_telemetry;
  const captureSummary = snapshot?.context_capture;
  const usage = snapshot?.usage;
  const today = useToday();
  const todayUsage = useRevisionResource(
    usage ? () => client.usage({ from: today, to: addDays(today, 1) }) : null,
    `${baseUrl}|${client.demo}|usage-today|${today}`,
    usage?.revision ?? -1,
  );
  const contextCaptures = useRevisionResource(
    captureSummary && captureSummary.stored_records > 0 ? () => client.contextCaptures() : null,
    `${baseUrl}|${client.demo}|context-captures`,
    captureSummary?.revision ?? -1,
  );
  const capturedTasks = useMemo(
    () => new Set((contextCaptures.data?.records ?? []).map((r) => r.task_id)),
    [contextCaptures.data],
  );
  const lowCacheTasks = useMemo(
    () => new Set(lowCacheRecords.map((r) => r.task_id)),
    [lowCacheRecords],
  );
  const todaySummary = todayUsage.data?.summary;
  const activeTasks = snapshot?.active_tasks ?? [];
  const recentTasks = useMemo(() => snapshot?.recent_tasks ?? [], [snapshot?.recent_tasks]);
  // The open turn is named in the URL (`#/overview/<task id>`) and read from every snapshot, so a
  // running one keeps updating; once it leaves the recent list, the last copy stays on screen.
  const found = arg
    ? (activeTasks.find((task) => task.task_id === arg) ?? recentTasks.find((task) => task.task_id === arg))
    : undefined;
  const [lastSeen, setLastSeen] = useState<TaskSnapshot | null>(null);
  // Kept while rendering, so a snapshot is not rendered twice.
  if (found && found !== lastSeen) setLastSeen(found);
  const selectedTask = arg ? (found ?? (lastSeen?.task_id === arg ? lastSeen : null)) : null;
  const openTask = (task: TaskSnapshot): void => navigate("overview", task.task_id);
  const probeTasks = useProbeTaskIds();
  const { stats, thresholdBps, storedLow, warmMisses } = useMemo(
    () => cacheKpi(cacheSummary, metrics, lowCacheRecords),
    [cacheSummary, metrics, lowCacheRecords],
  );
  const lowCachePct = Math.round(thresholdBps / 100);
  const reuse = sessionReuseRatio(pool);
  const parked = (pool?.idle_cached_sessions ?? 0) + (pool?.suspended_mcp_sessions ?? 0);
  const failed = metrics?.failed_requests ?? 0;
  const outcomes = useMemo(() => toolOutcomesByTask(toolCalls), [toolCalls]);
  const recentSummary = useMemo(() => summarizeTasks(recentTasks, outcomes), [recentTasks, outcomes]);
  // Today's tool calls among the records the gateway still keeps. The buffer drops calls below
  // `oldest_seq`, so this is not a daily total, and the card says so.
  const toolsToday = useMemo(() => {
    let calls = 0;
    let failures = 0;
    for (const rec of toolCalls) {
      if (rec.started_at_unix_ms < today) continue;
      calls += 1;
      if (isFailure(rec)) failures += 1;
    }
    return { calls, failures };
  }, [toolCalls, today]);
  // The captured context shows every spill of the turn; the tool-call list is the fallback
  // only while tool-call telemetry is on.
  const openTaskSpills = (taskId: string): void => {
    const captured = contextCaptures.data?.records.some(
      (r) => r.task_id === taskId && (r.spill_count ?? 0) > 0,
    );
    if (captured || !toolSummary) {
      navigate("context", `${taskId}:spills`);
    } else {
      navigate("tools", `spilled:${taskId}`);
    }
  };

  const filterCtx = useMemo(() => ({ thresholdBps, outcomes }), [thresholdBps, outcomes]);
  const patchFilter = (patch: Partial<TaskFilter>): void => {
    setFilter((f) => ({ ...f, ...patch }));
    setTaskPage(1);
  };
  const toggleHarness = (harness: string): void =>
    patchFilter({ harness: filter.harness === harness ? "all" : harness });
  const toggleProvider = (provider: string): void =>
    patchFilter({ provider: filter.provider === provider ? "all" : provider });
  const filterActive = isTaskFilterActive(filter);
  useEffect(() => saveTaskFilter(filter), [filter]);
  const filteredTasks = useMemo(
    () => filterTasks(recentTasks, filter, filterCtx),
    [recentTasks, filter, filterCtx],
  );
  // Facet counts ignore their own facet, so every option shows what picking it would yield.
  const facets = useMemo(() => {
    const without = (patch: Partial<TaskFilter>): TaskSnapshot[] =>
      filterTasks(recentTasks, { ...filter, ...patch }, filterCtx);
    const byHarness = countInOrder(without({ harness: "all" }), taskHarness);
    const byProvider = countInOrder(without({ provider: "all" }), taskProvider);
    const bySession = countInOrder(without({ session: "all" }), (task) => task.session_id);
    const byTransport = countInOrder(without({ transport: "all" }), (task) => transportKind(task.tool_transport?.kind));
    const byModel = countInOrder(without({ model: "all" }), (task) => task.resolved_model);
    const anyProtocol = without({ protocol: "all" });
    const byProtocol = countInOrder(anyProtocol, (task) => task.protocol);
    const problems = without({ problemsOnly: false }).filter((task) =>
      isTaskProblem(task, outcomes.get(task.task_id)),
    ).length;
    const lowCache = without({ lowCacheOnly: false }).filter((task) => isTaskLowCache(task, thresholdBps)).length;
    return {
      byHarness,
      byProvider,
      byTransport,
      bySession,
      byModel,
      byProtocol,
      anyProtocol: anyProtocol.length,
      problems,
      lowCache,
    };
  }, [recentTasks, filter, filterCtx, outcomes, thresholdBps]);
  const harnessIds = useMemo(() => {
    const ids = new Set(recentTasks.map(taskHarness));
    if (filter.harness !== "all") ids.add(filter.harness);
    const known = sortHarnessIds([...ids].filter((id) => id !== UNKNOWN_HARNESS));
    return ids.has(UNKNOWN_HARNESS) ? [...known, UNKNOWN_HARNESS] : known;
  }, [recentTasks, filter.harness]);
  const sessionOptions = useMemo(() => {
    const harnessOf = new Map<string, string | null | undefined>();
    for (const task of recentTasks) {
      if (task.session_id && !harnessOf.has(task.session_id)) harnessOf.set(task.session_id, task.harness_profile);
    }
    const counts = new Map(facets.bySession);
    if (filter.session !== "all" && !counts.has(filter.session)) counts.set(filter.session, 0);
    return [
      { value: "all", label: t.filters.allSessions },
      ...[...counts].map(([id, count]) => ({
        value: id,
        label: `${harnessMeta(harnessOf.get(id)).label} · ${shortId(id)} (${count})`,
      })),
    ];
  }, [recentTasks, facets.bySession, filter.session, t.filters.allSessions]);
  const modelOptions = useMemo(() => {
    const counts = new Map(facets.byModel);
    if (filter.model !== "all" && !counts.has(filter.model)) counts.set(filter.model, 0);
    return [
      { value: "all", label: t.filters.allModels },
      ...[...counts].map(([id, count]) => ({ value: id, label: `${id} (${count})` })),
    ];
  }, [facets.byModel, filter.model, t.filters.allModels]);
  const providerOptions = useMemo(() => {
    const counts = new Map(facets.byProvider);
    if (filter.provider !== "all" && !counts.has(filter.provider)) counts.set(filter.provider, 0);
    return [
      { value: "all", label: t.filters.allProviders },
      ...[...counts].map(([id, count]) => ({ value: id, label: `${id} (${count})` })),
    ];
  }, [facets.byProvider, filter.provider, t.filters.allProviders]);

  // Every facet set in the filter panel, as a removable chip. The search text stays in its box.
  const activeChips: ActiveChip[] = [];
  if (filter.harness !== "all") {
    const meta = harnessMeta(filter.harness === UNKNOWN_HARNESS ? null : filter.harness);
    activeChips.push({ key: "harness", name: meta.label, swatch: meta.color, clear: { harness: "all" } });
  }
  if (filter.problemsOnly) {
    activeChips.push({
      key: "problems",
      name: t.filters.problems,
      icon: <CircleAlert />,
      tone: "err",
      clear: { problemsOnly: false },
    });
  }
  if (filter.lowCacheOnly) {
    activeChips.push({
      key: "lowCache",
      name: t.filters.lowCache(lowCachePct),
      icon: <TrendingDown />,
      clear: { lowCacheOnly: false },
    });
  }
  if (filter.protocol !== "all") {
    activeChips.push({
      key: "protocol",
      name: `${t.filters.chip.protocol} ${PROTOCOL_LABEL[filter.protocol]}`,
      clear: { protocol: "all" },
    });
  }
  if (filter.transport !== "all") {
    activeChips.push({
      key: "transport",
      name: t.transport.kinds[filter.transport],
      clear: { transport: "all" },
    });
  }
  if (filter.provider !== "all") {
    activeChips.push({
      key: "provider",
      name: `${t.filters.chip.provider} ${filter.provider}`,
      clear: { provider: "all" },
    });
  }
  if (filter.session !== "all") {
    activeChips.push({
      key: "session",
      name: `${t.filters.chip.session} ${shortId(filter.session)}`,
      clear: { session: "all" },
    });
  }
  if (filter.model !== "all") {
    activeChips.push({ key: "model", name: `${t.filters.chip.model} ${filter.model}`, clear: { model: "all" } });
  }

  const taskPages = Math.max(1, Math.ceil(filteredTasks.length / TASK_PAGE_SIZE));
  const clampedTaskPage = Math.min(taskPage, taskPages);
  const shownTasks = filteredTasks.slice(
    (clampedTaskPage - 1) * TASK_PAGE_SIZE,
    clampedTaskPage * TASK_PAGE_SIZE,
  );

  return (
    <>
      {snapshot && arg && !selectedTask && (
        <Note tone="warn" icon={<CircleAlert />}>
          {t.taskGone(arg)}
        </Note>
      )}
      <StatGrid>
        <Stat
          label={t.stats.hitRate}
          icon={<Gauge />}
          value={formatBpsPct(stats.hitBps)}
          onClick={() => navigate("cache")}
          foot={
            <span className={warmMisses > 0 ? "text-err" : undefined}>
              {storedLow > 0 ? t.stats.lowTurns(formatNumber(storedLow), lowCachePct) : t.stats.noLowTurns}
            </span>
          }
        >
          <Meter
            ratio={(stats.hitBps ?? 0) / 10000}
            tone={stats.hitBps !== null && stats.hitBps < thresholdBps ? "warn" : undefined}
            label={t.stats.hitMeter}
          />
        </Stat>
        <Stat
          label={t.stats.requests}
          icon={<Activity />}
          value={formatNumber(metrics?.total_requests ?? 0)}
          foot={
            <>
              {failed > 0 && <span className="text-err">{t.stats.failures(formatNumber(failed))}</span>}
              {recentSummary.ttftP50Ms !== null && (
                <span className="inline-flex items-center gap-1" title={t.stats.ttftHint}>
                  {t.stats.ttft}
                  <Latency ms={recentSummary.ttftP50Ms} kind="ttft" />
                  <span className="text-fg-4">/</span>
                  <Latency ms={recentSummary.ttftP90Ms} kind="ttft" />
                </span>
              )}
              {failed === 0 && recentSummary.ttftP50Ms === null && <span>{t.stats.allOk}</span>}
              {activeTasks.length > 0 && <span>{t.stats.running(activeTasks.length)}</span>}
            </>
          }
        />
        <Stat
          label={t.stats.reuse}
          icon={<Layers />}
          value={formatPct(reuse)}
          onClick={() => navigate("sessions")}
          foot={<span>{t.stats.parked(parked, pool?.max_idle_sessions ?? 0)}</span>}
        />
        {usage ? (
          <Stat
            label={t.stats.costToday}
            icon={<CircleDollarSign />}
            value={todaySummary ? formatUsd(todaySummary.cost_usd) : "—"}
            onClick={() => navigate("usage", "today")}
            foot={
              todaySummary && todaySummary.unpriced_calls > 0 ? (
                <span className="text-warn">{t.stats.unpricedFoot(formatNumber(todaySummary.unpriced_calls))}</span>
              ) : (
                <span>{t.stats.costTotalFoot(formatUsd(usage.cost_usd), formatNumber(usage.calls))}</span>
              )
            }
          />
        ) : (
          <Stat
            label={t.stats.tokens}
            icon={<Sparkles />}
            value={formatCompact(stats.promptTokens + (metrics?.total_output_tokens ?? 0))}
            foot={
              <span>
                {t.stats.tokensFoot(
                  formatCompact(stats.promptTokens),
                  formatCompact(metrics?.total_output_tokens ?? 0),
                )}
              </span>
            }
          />
        )}
      </StatGrid>

      <div className="grid grid-cols-1 gap-4 xl:grid-cols-3">
        <Card
          className="xl:col-span-2"
          title={t.trendTitle}
          sub={filterActive ? t.filters.trendFiltered : undefined}
        >
          <CacheTrendChart tasks={filteredTasks} thresholdBps={thresholdBps} onSelect={openTask} />
          {usage && (
            <div className="mt-3 border-t border-[var(--lg-line)] pt-2">
              <span className="text-xs text-fg-3">{t.sheet.allTime}</span>
              <TokenBreakdown usage={usage.tokens} horizontal />
            </div>
          )}
        </Card>

        <div className="flex min-w-0 flex-col gap-4">
          <Card title={t.inFlight(activeTasks.length)}>
            {activeTasks.length > 0 ? (
              // Capped, so a burst of requests scrolls here instead of stretching the row.
              <div className="-mr-2 flex max-h-[520px] flex-col gap-3 overflow-y-auto pr-2">
                {activeTasks.map((task) => (
                  <InFlight
                    key={task.task_id}
                    task={task}
                    probe={probeTasks.has(task.task_id)}
                    onOpen={() => openTask(task)}
                    onOpenChat={task.auxiliary_task ? undefined : () => navigate("live", task.task_id)}
                  />
                ))}
              </div>
            ) : (
              <EmptyState icon={<Activity />} title={t.noRunning} />
            )}
          </Card>

          {toolSummary ? (
            <button
              type="button"
              className="lg-card flex w-full cursor-pointer items-center gap-3 px-4 py-3 text-left transition-colors hover:bg-hover"
              title={t.tools.openHint}
              onClick={() => navigate("tools")}
            >
              <span className="flex-none text-fg-4 [&>svg]:h-4 [&>svg]:w-4">
                <Wrench />
              </span>
              <span className="min-w-0 flex-1">
                <span className="block text-[12px] text-fg-3">{t.tools.title}</span>
                <span className="mt-0.5 flex flex-wrap items-baseline gap-x-3 text-[13px]">
                  {toolCallsStatus === "ready" ? (
                    <>
                      <span className="lg-num font-semibold text-fg">
                        {t.tools.today(formatNumber(toolsToday.calls))}
                      </span>
                      {toolsToday.failures > 0 && (
                        <span className="lg-num text-err">{t.tools.failures(formatNumber(toolsToday.failures))}</span>
                      )}
                    </>
                  ) : (
                    <span className="text-fg-3">
                      {toolCallsStatus === "loading"
                        ? t.tools.loading
                        : toolCallsStatus === "unsupported"
                          ? t.toolCallsUnsupported
                          : t.tools.loadFailed}
                    </span>
                  )}
                </span>
                {toolCallsStatus !== "unsupported" && (
                  <span className="mt-0.5 block text-[11.5px] text-fg-3">
                    {t.tools.stored(formatNumber(toolSummary.stored_records))}
                  </span>
                )}
              </span>
              <ArrowRight className="h-4 w-4 flex-none text-fg-4" />
            </button>
          ) : (
            <p className="m-0 px-1 text-[12px] text-fg-4">{t.toolCallsUnsupported}</p>
          )}
        </div>
      </div>

      <Card
        flush
        title={t.recent}
        sub={
          filterActive
            ? t.filters.matched(formatNumber(filteredTasks.length), formatNumber(recentTasks.length))
            : undefined
        }
      >
        {recentTasks.length > 0 && (
          <>
            <FilterBar
              query={filter.query}
              onQuery={(query) => patchFilter({ query })}
              placeholder={t.filters.search}
              chips={activeChips.map(({ clear, ...chip }) => ({ ...chip, onRemove: () => patchFilter(clear) }))}
              active={filterActive}
              onClear={() => patchFilter(EMPTY_TASK_FILTER)}
              panelId={FILTER_PANEL_ID}
            >
              <div className="lg-toolbar lg-chiprow" role="group" aria-label={t.filters.harness}>
                {harnessIds.map((id) => {
                  const meta = harnessMeta(id === UNKNOWN_HARNESS ? null : id);
                  return (
                    <button
                      key={id}
                      type="button"
                      className="lg-chip lg-chip-plain"
                      aria-pressed={filter.harness === id}
                      title={t.filters.harnessHint(meta.label)}
                      onClick={() => toggleHarness(id)}
                    >
                      <span className="lg-swatch" style={{ background: meta.color }} aria-hidden="true" />
                      {meta.label}
                      <span className="lg-seg-count">{facets.byHarness.get(id) ?? 0}</span>
                    </button>
                  );
                })}
                <button
                  type="button"
                  className="lg-chip"
                  data-tone="err"
                  aria-pressed={filter.problemsOnly}
                  title={t.filters.problemsHint}
                  onClick={() => patchFilter({ problemsOnly: !filter.problemsOnly })}
                >
                  <CircleAlert />
                  {t.filters.problems}
                  <span className="lg-seg-count">{facets.problems}</span>
                </button>
                <button
                  type="button"
                  className="lg-chip"
                  aria-pressed={filter.lowCacheOnly}
                  title={t.filters.lowCacheHint}
                  onClick={() => patchFilter({ lowCacheOnly: !filter.lowCacheOnly })}
                >
                  <TrendingDown />
                  {t.filters.lowCache(lowCachePct)}
                  <span className="lg-seg-count">{facets.lowCache}</span>
                </button>
              </div>
              <div className="lg-toolbar">
                <Segmented<"all" | TaskProtocol>
                  ariaLabel={t.protocolFilter}
                  value={filter.protocol}
                  onChange={(protocol) => patchFilter({ protocol })}
                  options={[
                    { value: "all", label: t.all, count: facets.anyProtocol },
                    {
                      value: "openai_responses",
                      label: PROTOCOL_LABEL.openai_responses,
                      count: facets.byProtocol.get("openai_responses") ?? 0,
                    },
                    {
                      value: "anthropic_messages",
                      label: PROTOCOL_LABEL.anthropic_messages,
                      count: facets.byProtocol.get("anthropic_messages") ?? 0,
                    },
                  ]}
                />
                <Select
                  ariaLabel={t.transport.label}
                  className="min-w-[145px] flex-[0.8]"
                  value={filter.transport}
                  onChange={(value) => patchFilter({ transport: value === "all" ? "all" : transportKind(value) })}
                  options={[
                    { value: "all", label: t.transport.all },
                    ...TOOL_TRANSPORTS.filter((kind) => facets.byTransport.has(kind) || kind === filter.transport)
                      .map((kind) => ({ value: kind, label: t.transport.kinds[kind] + " (" + (facets.byTransport.get(kind) ?? 0) + ")" })),
                  ]}
                />
                <Select
                  ariaLabel={t.filters.provider}
                  className="min-w-[155px] flex-[0.8]"
                  value={filter.provider}
                  onChange={(provider) => patchFilter({ provider })}
                  options={providerOptions}
                />
                <Select
                  ariaLabel={t.filters.session}
                  className="min-w-[180px] flex-1"
                  value={filter.session}
                  onChange={(session) => patchFilter({ session })}
                  options={sessionOptions}
                />
                <Select
                  ariaLabel={t.filters.model}
                  className="min-w-[180px] flex-1"
                  value={filter.model}
                  onChange={(model) => patchFilter({ model })}
                  options={modelOptions}
                />
              </div>
            </FilterBar>
          </>
        )}
        {shownTasks.length === 0 ? (
          <EmptyState icon={<Activity />} title={recentTasks.length > 0 ? t.filters.noMatch : t.noRequests} />
        ) : (
          <div className="lg-table-wrap lg-requests">
            <table className="lg-table">
              <thead>
                <tr>
                  <th>{t.col.time}</th>
                  <th>{t.col.harness} / {t.col.provider}</th>
                  <th>{t.col.model} · {t.sheet.activity}</th>
                  <th className="num">{t.col.hitRate}</th>
                  <th className="num">{t.col.io}</th>
                  <th className="num" title={t.sheet.ttft}>TTFT</th>
                  <th className="num">{t.col.elapsed}</th>
                  <th className="num" title={t.col.chargeHint}>{t.sheet.cost}</th>
                  <th className="num">{t.col.actions}</th>
                </tr>
              </thead>
              <tbody>
                {shownTasks.map((task) => {
                  const toolOutcome = outcomes.get(task.task_id);
                  const hasTools = !!toolSummary && (toolOutcome?.total ?? 0) > 0;
                  const hasContext = capturedTasks.has(task.task_id);
                  const modelName =
                    task.requested_model === task.resolved_model
                      ? task.resolved_model
                      : `${task.requested_model} → ${task.resolved_model}`;
                  return (
                    <tr
                      key={task.task_id}
                      data-clickable="true"
                      data-tone={taskTone(task, toolOutcome)}
                      tabIndex={0}
                      onClick={() => openTask(task)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter") openTask(task);
                      }}
                    >
                      <td className="lg-req-time">
                        <span className="lg-num">{formatClock(task.started_at_unix_ms)}</span>
                        {task.session_id && (
                          <button
                            type="button"
                            className="lg-cellfilter lg-num text-fg-3"
                            aria-pressed={filter.session === task.session_id}
                            title={t.filters.sessionHint + " · " + task.session_id}
                            onClick={(ev) => {
                              ev.stopPropagation();
                              patchFilter({ session: filter.session === task.session_id ? "all" : task.session_id ?? "all" });
                            }}
                            onKeyDown={(ev) => ev.stopPropagation()}
                          >
                            {shortId(task.session_id)}
                            {!task.session_reused && <span className="ml-1 text-accent-fg">{t.created}</span>}
                          </button>
                        )}
                      </td>
                      <td className="lg-req-source">
                        <button
                          type="button"
                          className="lg-cellfilter"
                          aria-pressed={filter.harness === taskHarness(task)}
                          title={t.filters.harnessHint(harnessMeta(task.harness_profile).label)}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            toggleHarness(taskHarness(task));
                          }}
                          onKeyDown={(ev) => ev.stopPropagation()}
                        >
                          <HarnessBadge id={task.harness_profile} />
                        </button>
                        <button
                          type="button"
                          className="lg-cellfilter"
                          aria-pressed={filter.provider === taskProvider(task)}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            toggleProvider(taskProvider(task));
                          }}
                          onKeyDown={(ev) => ev.stopPropagation()}
                        >
                          <ProviderBadge id={task.provider_id} mode={task.optimization_mode} compact />
                        </button>
                      </td>
                      <td className="lg-req-model">
                        <span className="lg-num block truncate text-fg" title={modelName}>{modelName}</span>
                        <div className="mt-1 flex flex-wrap items-center gap-1 empty:hidden">
                          <TransportBadge transport={task.tool_transport} />
                          {probeTasks.has(task.task_id) && <Tag>{t.probeTag}</Tag>}
                          {task.phase !== "completed" && <PhasePill task={task} />}
                          <ToolOutcome counts={toolOutcome} />
                          <TaskActivity
                            task={task}
                            onOpenSpills={
                              (task.spilled_tool_results ?? 0) > 0 && (toolSummary || hasContext)
                                ? () => openTaskSpills(task.task_id)
                                : undefined
                            }
                          />
                        </div>
                        <ToolTrail task={task} />
                      </td>
                      <td className="num" data-label={task.shared_usage ? t.sheet.groupHitRate : t.col.hitRate} title={task.shared_usage ? t.sheet.groupHitRate : undefined}>
                        <HitRate bps={reportedHitBps(task)} thresholdBps={thresholdBps} />
                      </td>
                      <td className="num lg-req-tokens" data-label={t.col.io}>
                        <TaskTokens task={task} />
                      </td>
                      <td className="num" data-label="TTFT" title={t.sheet.ttft}>
                        <Latency ms={task.ttft_ms} kind="ttft" />
                        <span className="block text-[11px] font-normal text-fg-3 empty:hidden">{firstOutputLabel(task, m)}</span>
                      </td>
                      <td className="num" data-label={t.col.elapsed}>
                        <Latency ms={task.elapsed_ms} kind="elapsed" />
                      </td>
                      <td className="num" data-label={t.sheet.cost}>
                        <TaskCharge task={task} />
                      </td>
                      <td className="num lg-req-actions">
                        <span className="lg-rowacts">
                          {hasTools && (
                            <button
                              type="button"
                              className="lg-rowact"
                              title={t.col.toolCalls}
                              aria-label={t.col.toolCalls}
                              onClick={(ev) => {
                                ev.stopPropagation();
                                navigate("tools", task.task_id);
                              }}
                              onKeyDown={(ev) => ev.stopPropagation()}
                            >
                              <Wrench />
                            </button>
                          )}
                          {hasContext && (
                            <button
                              type="button"
                              className="lg-rowact"
                              title={t.col.fullContext}
                              aria-label={t.col.fullContext}
                              onClick={(ev) => {
                                ev.stopPropagation();
                                navigate("context", task.task_id);
                              }}
                              onKeyDown={(ev) => ev.stopPropagation()}
                            >
                              <ScrollText />
                            </button>
                          )}
                          {!hasTools && !hasContext && <span className="text-fg-4">—</span>}
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
        <Pager page={clampedTaskPage} pages={taskPages} total={filteredTasks.length} onPage={setTaskPage} />
      </Card>

      <TaskSheet
        task={selectedTask}
        thresholdBps={thresholdBps}
        toolOutcome={selectedTask ? outcomes.get(selectedTask.task_id) : undefined}
        onClose={() => navigate("overview")}
        onOpenToolCalls={toolSummary ? (taskId) => navigate("tools", taskId) : undefined}
        onOpenSpills={
          selectedTask && (toolSummary || capturedTasks.has(selectedTask.task_id))
            ? openTaskSpills
            : undefined
        }
        hasContext={selectedTask ? capturedTasks.has(selectedTask.task_id) : false}
        onOpenContext={captureSummary ? (taskId) => navigate("context", taskId) : undefined}
        hasLowCache={selectedTask ? lowCacheTasks.has(selectedTask.task_id) : false}
        onOpenLowCache={(taskId) => navigate("cache", taskId)}
        onOpenConversation={(taskId) => navigate("live", taskId)}
      />
    </>
  );
}
