import { WriteDuration } from "@/components/TokenBreakdown";
import * as React from "react";
import { useMemo, useState } from "react";
import {
  ArrowRight,
  ChevronRight,
  CircleAlert,
  CircleCheck,
  Gauge,
  Info,
  Layers,
  Trash2,
  TrendingDown,
} from "lucide-react";
import { SegmentedBar } from "@/components/charts";
import { ContinuityFacts, LowCacheSheet, ReasonPills } from "@/components/LowCacheSheet";
import {
  Button,
  Card,
  ConfirmButton,
  EmptyState,
  Field,
  HarnessBadge,
  Meter,
  Note,
  Pager,
  SearchInput,
  Segmented,
  Stat,
  StatGrid,
  SwitchRow,
} from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import {
  formatBpsPct,
  formatClock,
  formatDurationMs,
  formatNumber,
  formatSmartTime,
  shortId,
} from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { explainLowCache } from "@/lib/lowcache";
import { cacheKpi } from "@/lib/stats";
import { cn } from "@/lib/utils";
import type {
  CacheTelemetrySummary,
  LowCacheHitReason,
  LowCacheHitRecord,
  SessionSummary,
} from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

const PAGE_SIZE = 10;
const SESSION_ROWS = 6;
const SETTINGS_ID = "cache-settings";

interface Banner {
  tone: "ok" | "err";
  text: string;
}

function recordKey(rec: LowCacheHitRecord): string {
  return `${rec.task_id}-${rec.recorded_at_unix_ms}`;
}

/** A pooled session whose upstream prompt cache is still warm (used in the last 5 minutes). */
function isWarmSession(session: SessionSummary): boolean {
  return session.cache_warmth === "active" || session.cache_warmth === "hot" || session.cache_warmth === "warm";
}

/** The recording settings, folded into one row at the bottom of the page until opened. */
function CacheSettings({
  summary,
  onBanner,
}: {
  summary: CacheTelemetrySummary | undefined;
  onBanner: (banner: Banner) => void;
}): React.JSX.Element {
  const { client, refresh, reloadLowCache } = useGateway();
  const { m } = useI18n();
  const t = m.cache.config;
  const tv = m.cache.view;
  const [open, setOpen] = useState(false);
  // What the reader typed. The other field follows the gateway, and is not saved.
  const [typedMax, setTypedMax] = useState<string>();
  const [typedPct, setTypedPct] = useState<string>();
  const [saving, setSaving] = useState(false);
  const capture = summary?.capture_request_details ?? true;
  const maxRecords = typedMax ?? String(summary?.max_low_cache_records ?? 1000);
  const thresholdPct = typedPct ?? String(Math.round((summary?.low_cache_threshold_bps ?? 5000) / 100));
  const dirty = typedMax !== undefined || typedPct !== undefined;

  const save = async (ev: React.FormEvent): Promise<void> => {
    ev.preventDefault();
    const max = Number.parseInt(maxRecords.trim(), 10);
    const pct = Number.parseInt(thresholdPct.trim(), 10);
    if (!Number.isFinite(max) || max < 0 || max > 50_000) {
      onBanner({ tone: "err", text: t.recordsRange });
      return;
    }
    if (!Number.isFinite(pct) || pct < 0 || pct > 100) {
      onBanner({ tone: "err", text: t.thresholdRange });
      return;
    }
    setSaving(true);
    try {
      const next = await client.updateCacheConfig({
        max_low_cache_records: typedMax === undefined ? undefined : max,
        low_cache_threshold_pct: typedPct === undefined ? undefined : pct,
      });
      setTypedMax(undefined);
      setTypedPct(undefined);
      onBanner({
        tone: "ok",
        text: t.saved(formatNumber(next.max_low_cache_records), Math.round(next.low_cache_threshold_bps / 100)),
      });
      await Promise.all([refresh(), reloadLowCache()]);
    } catch (err) {
      onBanner({ tone: "err", text: t.saveFailed(errorMessage(err)) });
    } finally {
      setSaving(false);
    }
  };

  const toggleCapture = async (next: boolean): Promise<void> => {
    try {
      await client.updateCacheConfig({ capture_request_details: next });
      onBanner({ tone: "ok", text: t.captureToggled(next) });
      await refresh();
    } catch (err) {
      onBanner({ tone: "err", text: t.toggleFailed(errorMessage(err)) });
    }
  };

  const clear = async (resetTotals: boolean): Promise<void> => {
    try {
      await client.clearLowCacheHits(resetTotals);
      onBanner({
        tone: "ok",
        text: resetTotals ? t.clearedReset : t.cleared,
      });
      await Promise.all([refresh(), reloadLowCache()]);
    } catch (err) {
      onBanner({ tone: "err", text: t.clearFailed(errorMessage(err)) });
    }
  };

  return (
    <section className="lg-card">
      <button
        type="button"
        className="flex w-full cursor-pointer flex-wrap items-center gap-x-3 gap-y-1 rounded-[inherit] px-4 py-3 text-left hover:bg-hover"
        aria-expanded={open}
        aria-controls={SETTINGS_ID}
        onClick={() => setOpen((o) => !o)}
      >
        <ChevronRight
          className="h-4 w-4 flex-none text-fg-3 transition-transform duration-150"
          style={open ? { transform: "rotate(90deg)" } : undefined}
          aria-hidden="true"
        />
        <span className="text-[14px] font-semibold text-fg">{tv.settings}</span>
        {summary && (
          <span className="lg-num text-[12px] text-fg-3">
            {tv.settingsSummary(
              Math.round(summary.low_cache_threshold_bps / 100),
              formatNumber(summary.max_low_cache_records),
              capture,
            )}
          </span>
        )}
      </button>
      {open && (
        <form
          id={SETTINGS_ID}
          className="flex flex-col gap-4 border-t border-line px-4 pb-4 pt-4"
          onSubmit={(ev) => void save(ev)}
        >
          <div className="grid grid-cols-1 gap-x-10 gap-y-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
            <div className="grid grid-cols-2 gap-3">
              <Field label={t.maxRecords} htmlFor="cache-max-records">
                <input
                  id="cache-max-records"
                  className="lg-input lg-num"
                  type="number"
                  min={0}
                  max={50000}
                  value={maxRecords}
                  onChange={(e) => setTypedMax(e.target.value)}
                />
              </Field>
              <Field label={t.threshold} htmlFor="cache-threshold">
                <input
                  id="cache-threshold"
                  className="lg-input lg-num"
                  type="number"
                  min={0}
                  max={100}
                  value={thresholdPct}
                  onChange={(e) => setTypedPct(e.target.value)}
                />
              </Field>
            </div>
            <SwitchRow
              title={t.capture}
              hint={t.captureHint}
              checked={capture}
              onChange={(next) => void toggleCapture(next)}
            />
          </div>
          {summary?.persisted_path && (
            <p className="lg-hint m-0">
              <span className="lg-num text-fg-2 [overflow-wrap:anywhere]">{summary.persisted_path}</span>
            </p>
          )}
          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
            <Button type="submit" variant="primary" disabled={saving || !dirty}>
              {saving ? t.saving : t.save}
            </Button>
            <span className="flex flex-wrap items-center gap-1.5">
              <ConfirmButton
                label={t.clear}
                confirmLabel={t.clearConfirm}
                icon={<Trash2 />}
                disabled={(summary?.stored_low_cache_count ?? 0) === 0}
                onConfirm={() => void clear(false)}
              />
              <ConfirmButton label={t.reset} confirmLabel={t.resetConfirm} onConfirm={() => void clear(true)} />
            </span>
          </div>
        </form>
      )}
    </section>
  );
}

/** Where the picked low-hit turn's prefix parted from the turn before, right under the list. */
function PrefixPanel({
  record,
  onOpen,
}: {
  record: LowCacheHitRecord;
  onOpen: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.cache.view;
  const title = t.prefixTitle(formatClock(record.recorded_at_unix_ms));
  return (
    <section className="flex flex-col gap-3 border-t border-line px-4 pb-4 pt-3" aria-label={title}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="lg-section-title m-0">{title}</h3>
        <Button size="sm" onClick={onOpen}>
          {t.openDetails}
          <ArrowRight />
        </Button>
      </div>
      <Note icon={<Info />}>{explainLowCache(record)}</Note>
      <ContinuityFacts record={record} />
      {record.prompt_preview && (
        <p className="m-0 line-clamp-2 text-[12.5px] text-fg-3" title={record.prompt_preview}>
          {record.prompt_preview}
        </p>
      )}
    </section>
  );
}

export function CacheView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { snapshot, lowCacheRecords, lowCacheLoading } = useGateway();
  const { m } = useI18n();
  const t = m.cache.view;
  const summary = snapshot?.cache_telemetry;
  const metrics = snapshot?.metrics;
  // The same figures as Overview's hit-rate stat, from the same helper.
  const { stats, thresholdBps, storedLow, warmMisses } = useMemo(
    () => cacheKpi(summary, metrics, lowCacheRecords),
    [summary, metrics, lowCacheRecords],
  );
  const lowPct = Math.round(thresholdBps / 100);
  const maxRecords = summary?.max_low_cache_records ?? 1000;

  const [reason, setReason] = useState<"all" | LowCacheHitReason>("all");
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(1);
  const [pickedKey, setPickedKey] = useState<string | null>(null);
  const [opened, setOpened] = useState<LowCacheHitRecord | null>(null);
  const [banner, setBanner] = useState<Banner | null>(null);

  // `#/cache/<task_id>` opens that turn's saved tool round-trips directly.
  const linked = arg !== null ? (lowCacheRecords.find((r) => r.task_id === arg) ?? null) : null;
  const sheetRecord = opened ?? linked;

  const counts = useMemo(() => {
    const out: Record<LowCacheHitReason, number> = {
      warm_cache_miss: 0,
      warm_partial_hit: 0,
      cold_session_start: 0,
      unknown: 0,
    };
    for (const rec of lowCacheRecords) out[rec.reason] += 1;
    return out;
  }, [lowCacheRecords]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return lowCacheRecords.filter((rec) => {
      if (reason !== "all" && rec.reason !== reason) return false;
      if (q === "") return true;
      return (
        rec.task_id.toLowerCase().includes(q) ||
        rec.resolved_model.toLowerCase().includes(q) ||
        rec.requested_model.toLowerCase().includes(q) ||
        (rec.session_id?.toLowerCase().includes(q) ?? false) ||
        rec.prompt_preview.toLowerCase().includes(q)
      );
    });
  }, [lowCacheRecords, reason, query]);
  const pages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
  const clampedPage = Math.min(page, pages);
  const shown = filtered.slice((clampedPage - 1) * PAGE_SIZE, clampedPage * PAGE_SIZE);
  // The panel under the list always explains a turn: the picked one, else the first on the page.
  const focused = shown.find((rec) => recordKey(rec) === pickedKey) ?? shown[0] ?? null;

  const sessions = useMemo(() => snapshot?.session_pool?.sessions ?? [], [snapshot?.session_pool?.sessions]);
  const warmSessions = sessions.filter(isWarmSession).length;
  const sessionRates = useMemo(
    () =>
      sessions
        .filter((s) => typeof s.cache_hit_rate_bps === "number")
        .sort((a, b) => b.last_active_unix_ms - a.last_active_unix_ms),
    [sessions],
  );

  return (
    <>
      <StatGrid>
        <Stat
          label={m.overview.stats.hitRate}
          icon={<Gauge />}
          value={formatBpsPct(stats.hitBps)}
          foot={
            <>
              <span title={t.totalSub}>{t.hitFoot(formatNumber(stats.evaluatedTurns))}</span>
              {(summary?.auxiliary_turns ?? 0) > 0 && (
                <span title={t.auxiliaryHint}>{t.auxiliary(formatNumber(summary?.auxiliary_turns ?? 0))}</span>
              )}
            </>
          }
        >
          <Meter
            ratio={(stats.hitBps ?? 0) / 10000}
            tone={stats.hitBps !== null && stats.hitBps < thresholdBps ? "warn" : undefined}
            label={m.overview.stats.hitMeter}
          />
        </Stat>
        <Stat
          label={t.lowTurns(lowPct)}
          icon={<TrendingDown />}
          value={<span className={storedLow > 0 ? "text-warn" : undefined}>{formatNumber(storedLow)}</span>}
          foot={
            <>
              <span className={warmMisses > 0 ? "text-err" : undefined}>
                {warmMisses > 0 ? t.warmMisses(formatNumber(warmMisses)) : t.noWarmMisses}
              </span>
              {summary && summary.total_low_cache_turns > storedLow && (
                <span>{t.lowTotal(formatNumber(summary.total_low_cache_turns))}</span>
              )}
            </>
          }
        />
        <Stat
          label={t.hotSessions}
          icon={<Layers />}
          value={formatNumber(warmSessions)}
          onClick={() => navigate("sessions")}
          foot={<span title={t.hotHint}>{t.hotFoot(formatNumber(sessions.length))}</span>}
        />
      </StatGrid>

      <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1.7fr)_minmax(0,1fr)]">
        <Card
          flush
          title={t.records}
          sub={
            <>
              {t.kept(formatNumber(storedLow), formatNumber(maxRecords))}
              {lowCacheRecords.length > 0 && <span className="max-md:hidden"> · {t.recordsHint}</span>}
            </>
          }
        >
          <div className="lg-toolbar">
            <Segmented<"all" | LowCacheHitReason>
              ariaLabel={t.reasonFilter}
              value={reason}
              onChange={(next) => {
                setReason(next);
                setPage(1);
              }}
              options={[
                { value: "all", label: t.all, count: lowCacheRecords.length },
                { value: "warm_cache_miss", label: m.cache.reason.warm_cache_miss, count: counts.warm_cache_miss },
                { value: "warm_partial_hit", label: t.partial, count: counts.warm_partial_hit },
                {
                  value: "cold_session_start",
                  label: m.cache.reason.cold_session_start,
                  count: counts.cold_session_start,
                },
              ]}
            />
            <SearchInput
              value={query}
              onChange={(next) => {
                setQuery(next);
                setPage(1);
              }}
              placeholder={t.search}
              className="w-full sm:w-64"
            />
          </div>
          {shown.length === 0 ? (
            <EmptyState
              icon={<Gauge />}
              title={lowCacheRecords.length === 0 ? (lowCacheLoading ? t.loading : t.none) : t.noMatch}
              hint={
                lowCacheRecords.length === 0 ? (lowCacheLoading ? undefined : t.noneHint(lowPct)) : t.noMatchHint
              }
            />
          ) : (
            <>
              <div className="lg-table-wrap">
                <table className="lg-table">
                  <thead>
                    <tr>
                      <th>{t.col.time}</th>
                      <th>{t.col.reason}</th>
                      <th>{t.col.hitRate}</th>
                      <th className="hide-sm">{t.col.modelSession}</th>
                      <th className="num hide-sm">{t.col.turn}</th>
                      <th className="num hide-sm">{t.col.readOfTotal}</th>
                      <th className="num hide-sm">{t.col.elapsed}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {shown.map((rec) => {
                      const metrics = rec.request_metrics;
                      const isFocused = focused !== null && recordKey(focused) === recordKey(rec);
                      return (
                        <tr
                          key={recordKey(rec)}
                          data-clickable="true"
                          aria-selected={isFocused}
                          tabIndex={0}
                          onClick={() => setPickedKey(recordKey(rec))}
                          onDoubleClick={() => setOpened(rec)}
                          onKeyDown={(ev) => {
                            if (ev.key !== "Enter") return;
                            // Enter on the turn already explained below opens its full attribution.
                            if (isFocused) setOpened(rec);
                            else setPickedKey(recordKey(rec));
                          }}
                        >
                          <td className="lg-num whitespace-nowrap text-[12px] text-fg-3">
                            {formatSmartTime(rec.recorded_at_unix_ms)}
                          </td>
                          <td>
                            <ReasonPills record={rec} />
                          </td>
                          <td>
                            <div className="flex items-center gap-2 md:w-[104px]">
                              <span className="lg-num w-11 text-[12px] font-medium text-fg">
                                {formatBpsPct(rec.cache_hit_rate_bps, 1)}
                              </span>
                              <span className="flex-1 max-md:hidden">
                                <Meter
                                  ratio={rec.cache_hit_rate_bps / 10000}
                                  tone={rec.cache_hit_rate_bps === 0 ? "err" : "warn"}
                                  label={t.turnHitRate}
                                />
                              </span>
                            </div>
                          </td>
                          <td className="hide-sm">
                            <div className="lg-num text-[12px] text-fg">{rec.resolved_model}</div>
                            <div className="lg-num whitespace-nowrap text-[11.5px] text-fg-4">
                              {rec.session_id
                                ? `${rec.session_reused ? t.reused : t.created} ${shortId(rec.session_id)}`
                                : rec.task_id}
                              {metrics?.session_idle_ms != null && t.idle(formatDurationMs(metrics.session_idle_ms))}
                            </div>
                          </td>
                          <td className="num hide-sm">{metrics ? `#${metrics.session_turn_index}` : "—"}</td>
                          <td className="num hide-sm whitespace-nowrap">
                            {formatNumber(rec.cached_read_tokens)}
                            <span className="text-fg-4"> / </span>
                            {formatNumber(rec.total_prompt_tokens)}
                          </td>
                          <td className="num hide-sm whitespace-nowrap">{formatDurationMs(rec.elapsed_ms)}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
              <Pager page={clampedPage} pages={pages} total={filtered.length} onPage={setPage} />
              {focused && <PrefixPanel record={focused} onOpen={() => setOpened(focused)} />}
            </>
          )}
        </Card>

        <Card title={t.bySession} sub={t.bySessionSub}>
          <div className="flex flex-col gap-5">
            {sessionRates.length === 0 ? (
              <p className="lg-hint m-0">{t.noSessions}</p>
            ) : (
              <ul className="m-0 flex list-none flex-col gap-3 p-0">
                {sessionRates.slice(0, SESSION_ROWS).map((session) => {
                  const bps = session.cache_hit_rate_bps ?? 0;
                  const low = bps < thresholdBps;
                  return (
                    <li key={session.session_id} className="flex flex-col gap-1">
                      <div className="flex items-baseline justify-between gap-3">
                        <span className="flex min-w-0 items-center gap-2 text-[13px]">
                          <HarnessBadge id={session.mcp?.harness_profile} className="text-fg" />
                          <span className="lg-num truncate text-[12px] text-fg-3" title={session.session_id}>
                            {shortId(session.session_id)} · {session.model_id}
                          </span>
                        </span>
                        <span className={cn("lg-num flex-none text-[13px] font-medium", low ? "text-warn" : "text-fg")}>
                          {formatBpsPct(bps)}
                        </span>
                      </div>
                      <Meter ratio={bps / 10000} tone={low ? "warn" : undefined} label={t.sessionHit} />
                    </li>
                  );
                })}
              </ul>
            )}
            {sessions.length > 0 && (
              <Button size="sm" variant="ghost" className="self-start" onClick={() => navigate("sessions")}>
                {t.allSessions(formatNumber(sessions.length))}
                <ArrowRight />
              </Button>
            )}

            <div className="border-t border-line pt-4">
              <div className="flex items-baseline justify-between gap-3 text-[12px] text-fg-3">
                <span>{t.warm}</span>
                <span className="lg-num text-[14px] font-semibold text-fg">{formatBpsPct(stats.warmHitBps, 1)}</span>
              </div>
              <div className="mt-1.5">
                <Meter ratio={(stats.warmHitBps ?? 0) / 10000} label={t.warmMeter} />
              </div>
              <div className="mt-1.5 text-[12px] text-fg-3">
                {t.warmFoot(
                  formatNumber(stats.warmTurns),
                  formatNumber(summary?.total_low_cache_turns ?? lowCacheRecords.length),
                )}
              </div>
            </div>

            <div>
              <h3 className="lg-section-title">{t.inputMix(formatNumber(stats.promptTokens))}</h3>
              <SegmentedBar
                ariaLabel={t.inputMixAria}
                format={formatNumber}
                parts={[
                  { key: "read", label: t.cacheRead, value: stats.cachedRead, color: "var(--lg-s1)" },
                  { key: "write", label: t.cacheWrite, value: stats.cachedWrite, color: "var(--lg-s4)", ink: "dark" },
                  { key: "input", label: t.uncached, value: stats.uncachedInput, color: "var(--lg-s-neutral)" },
                ]}
              />
              <WriteDuration usage={{
                cache_write: stats.cachedWrite,
                cache_write_5m: summary?.total_cache_creation?.ephemeral_5m_input_tokens,
                cache_write_1h: summary?.total_cache_creation?.ephemeral_1h_input_tokens,
              }} />
            </div>
          </div>
        </Card>
      </div>

      {banner && (
        <Note tone={banner.tone} icon={banner.tone === "ok" ? <CircleCheck /> : <CircleAlert />}>
          {banner.text}
        </Note>
      )}

      <CacheSettings summary={summary} onBanner={setBanner} />

      <LowCacheSheet
        record={sheetRecord}
        replayTools={opened === null && linked !== null}
        onClose={() => {
          setOpened(null);
          if (arg !== null) navigate("cache");
        }}
      />
    </>
  );
}
