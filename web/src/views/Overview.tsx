import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  ArrowRight,
  CircleAlert,
  CircleDollarSign,
  FilterX,
  Gauge,
  Layers,
  SlidersHorizontal,
  Sparkles,
  TrendingDown,
  Wrench,
  X,
} from "lucide-react";
import { CacheTrendChart } from "@/components/charts";
import { useProbeTaskIds } from "@/lib/probes";
import {
  ModelRoute,
  PhasePill,
  TaskActivity,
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
  SearchInput,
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
  taskHitBps,
  taskPromptTokens,
} from "@/lib/format";
import { harnessMeta, sortHarnessIds } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { cacheStats, sessionReuseRatio } from "@/lib/stats";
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
} from "@/lib/taskfilter";
import { isFailure, toolOutcomesByTask } from "@/lib/toolcalls";
import { cn } from "@/lib/utils";
import type { TaskProtocol, TaskSnapshot } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

const TASK_PAGE_SIZE = 15;
const FILTER_PANEL_ID = "overview-task-filters";

const PROTOCOL_LABEL: Record<TaskProtocol, string> = {
  openai_responses: "Responses",
  anthropic_messages: "Messages",
};

/** One active filter facet, shown as a chip that clears just that facet. */
interface ActiveChip {
  key: string;
  name: string;
  swatch?: string;
  icon?: React.ReactNode;
  tone?: "err";
  clear: Partial<TaskFilter>;
}

/** The end of a running turn's latest output, for a two-line card. */
function latestOutput(task: TaskSnapshot): string {
  const text = task.output_tail ?? task.output_preview;
  return text.length > 160 ? `…${text.slice(-160)}` : text;
}

function InFlight({ task, probe, onOpen }: { task: TaskSnapshot; probe: boolean; onOpen: () => void }): React.JSX.Element {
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
          <PhasePill phase={task.phase} />
          {task.harness_profile && <HarnessBadge id={task.harness_profile} className="text-[12px] text-fg-2" />}
          {probe && <Tag>{m.overview.probeTag}</Tag>}
          <Tag>{protocolPath(task.protocol)}</Tag>
          <span className="text-[12.5px] text-fg-2">
            <ModelRoute task={task} />
          </span>
        </span>
        <span className="flex items-center gap-2 text-[12px] text-fg-3">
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
  const [filtersOpen, setFiltersOpen] = useState(false);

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
  const thresholdBps = cacheSummary?.low_cache_threshold_bps ?? 5000;
  const lowCachePct = Math.round(thresholdBps / 100);
  const stats = useMemo(() => cacheStats(cacheSummary, metrics), [cacheSummary, metrics]);
  const reuse = sessionReuseRatio(pool);
  const warmMisses = lowCacheRecords.filter((r) => r.reason === "warm_cache_miss").length;
  const storedLow = cacheSummary?.stored_low_cache_count ?? lowCacheRecords.length;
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
            <div className="lg-toolbar">
              <SearchInput
                className="min-w-[200px] flex-1"
                value={filter.query}
                onChange={(query) => patchFilter({ query })}
                placeholder={t.filters.search}
              />
              <Button
                size="sm"
                aria-expanded={filtersOpen}
                aria-controls={FILTER_PANEL_ID}
                onClick={() => setFiltersOpen((open) => !open)}
              >
                <SlidersHorizontal />
                {t.filters.toggle}
                {activeChips.length > 0 && <span className="lg-seg-count">{activeChips.length}</span>}
              </Button>
              {activeChips.map((chip) => (
                <span
                  key={chip.key}
                  className={cn(
                    "lg-chip lg-chip-plain cursor-default",
                    chip.tone === "err"
                      ? "border-err bg-err-soft text-err"
                      : "border-accent-solid bg-accent-soft text-accent",
                  )}
                >
                  {chip.swatch !== undefined && (
                    <span className="lg-swatch" style={{ background: chip.swatch }} aria-hidden="true" />
                  )}
                  {chip.icon}
                  <span className="max-w-[16rem] truncate">{chip.name}</span>
                  <button
                    type="button"
                    className="-mr-1 inline-flex cursor-pointer rounded-full p-0.5 hover:bg-hover"
                    aria-label={t.filters.remove(chip.name)}
                    title={t.filters.remove(chip.name)}
                    onClick={() => patchFilter(chip.clear)}
                  >
                    <X className="h-3 w-3" />
                  </button>
                </span>
              ))}
              {filterActive && (
                <Button size="sm" variant="ghost" onClick={() => patchFilter(EMPTY_TASK_FILTER)}>
                  <FilterX />
                  {t.filters.clear}
                </Button>
              )}
            </div>
            {filtersOpen && (
              <div id={FILTER_PANEL_ID} role="group" aria-label={t.filters.panel}>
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
              </div>
            )}
          </>
        )}
        {shownTasks.length === 0 ? (
          <EmptyState icon={<Activity />} title={recentTasks.length > 0 ? t.filters.noMatch : t.noRequests} />
        ) : (
          <div className="lg-table-wrap">
            <table className="lg-table">
              <thead>
                <tr>
                  <th>{t.col.time}</th>
                  <th>{t.col.harness}</th>
                  <th>{t.col.provider}</th>
                  <th>{t.col.model}</th>
                  <th className="num">{t.col.hitRate}</th>
                  <th className="num hide-sm">{t.col.io}</th>
                  <th className="num hide-sm">{t.col.elapsed}</th>
                  <th>{t.col.status}</th>
                </tr>
              </thead>
              <tbody>
                {shownTasks.map((task) => {
                  const toolOutcome = outcomes.get(task.task_id);
                  const hasOutcome =
                    toolOutcome !== undefined && toolOutcome.failed + toolOutcome.rejected + toolOutcome.waiting > 0;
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
                      <td className="lg-num whitespace-nowrap text-[12px] text-fg-3">
                        {formatClock(task.started_at_unix_ms)}
                      </td>
                      <td className="whitespace-nowrap text-[12px] text-fg-2">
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
                        {probeTasks.has(task.task_id) && (
                          <span className="ml-1.5 inline-flex">
                            <Tag>{t.probeTag}</Tag>
                          </span>
                        )}
                      </td>
                      <td className="whitespace-nowrap text-[12px] text-fg-2">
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
                      {/* One line: a long model route is cut with an ellipsis; the tooltip has it whole. */}
                      <td className="w-full max-w-0 text-[12px] text-fg" title={modelName}>
                        <span className="lg-num block truncate">
                          {task.requested_model !== task.resolved_model && (
                            <span className="text-fg-3">{task.requested_model} → </span>
                          )}
                          {task.resolved_model}
                        </span>
                      </td>
                      <td className="num whitespace-nowrap">
                        <HitRate bps={taskHitBps(task)} thresholdBps={thresholdBps} />
                      </td>
                      <td className="num hide-sm whitespace-nowrap">
                        {task.usage ? (
                          <>
                            {formatNumber(taskPromptTokens(task))}
                            <span className="text-fg-4"> / </span>
                            {formatNumber(task.usage.outputTokens)}
                          </>
                        ) : (
                          <span className="text-fg-4">—</span>
                        )}
                      </td>
                      <td className="num hide-sm whitespace-nowrap">
                        <Latency ms={task.elapsed_ms} kind="elapsed" />
                      </td>
                      <td className="whitespace-nowrap">
                        {task.phase !== "completed" || hasOutcome ? (
                          <span className="inline-flex items-center gap-1.5">
                            {task.phase !== "completed" && <PhasePill phase={task.phase} />}
                            <ToolOutcome counts={toolOutcome} />
                          </span>
                        ) : (
                          <span className="text-fg-4">—</span>
                        )}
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
      />
    </>
  );
}
