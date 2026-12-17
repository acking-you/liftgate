import * as React from "react";
import { useState } from "react";
import { ArrowRight, CircleAlert, GitBranch, Layers, Library, LoaderCircle, Settings2, Trash2 } from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { routingHash } from "@/components/routing/nav";
import { AgyErrors } from "@/components/sessions/AgyErrors";
import { PoolSettingsSheet } from "@/components/sessions/PoolSettingsSheet";
import {
  Button,
  Card,
  Dot,
  EmptyState,
  HarnessBadge,
  HitRate,
  Loading,
  Meter,
  Note,
  Pill,
  ProviderBadge,
  Stat,
  StatGrid,
  Tag,
} from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { formatBytes, formatNumber, formatSmartTime, shortId } from "@/lib/format";
import { orchestratorModeLabel } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { WIRE_BUDGET_BYTES } from "@/lib/stats";
import type { PromptCacheWarmth, SessionSummary } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

const WARMTH_TONE: Record<PromptCacheWarmth, "ok" | "warn" | "neutral"> = {
  active: "ok",
  hot: "ok",
  warm: "warn",
  cold: "neutral",
  unknown: "neutral",
};

function SessionState({ session }: { session: SessionSummary }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.infra.sessions;
  const warmthKey = session.cache_warmth ?? "unknown";
  const warmth = { label: t.warmth[warmthKey], tone: WARMTH_TONE[warmthKey] };
  if (session.state === "running") {
    return (
      <Pill tone="accent" icon={<LoaderCircle className="lg-spin" />}>
        {t.running}
      </Pill>
    );
  }
  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      {session.state === "suspended" && (
        <Pill tone="accent" title={t.suspendedHint}>
          {t.suspended}
        </Pill>
      )}
      <span className="inline-flex items-center gap-1.5 whitespace-nowrap text-[12px] text-fg-2" title={t.warmthHint}>
        <Dot tone={warmth.tone} />
        {warmth.label}
      </span>
    </span>
  );
}

/** The harness a session serves and how its tools reach the model. */
function SessionHarness({ session }: { session: SessionSummary }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.infra.sessions;
  const mcp = session.mcp;
  if (!mcp) return <span className="text-[12px] text-fg-4">{t.noTools}</span>;
  const ratio = mcp.wire_bytes / WIRE_BUDGET_BYTES;
  return (
    <div className="md:min-w-[190px]">
      <div className="flex flex-wrap items-center gap-1.5 text-[12px]">
        <HarnessBadge id={mcp.harness_profile} className="text-[13px] font-medium text-fg" />
        <span className="inline-flex gap-1.5 max-md:hidden">
          <Tag>{orchestratorModeLabel(mcp.orchestrator_mode)}</Tag>
          <Tag>{mcp.is_passthrough ? t.passthrough : `Hub × ${mcp.virtualized_hubs}`}</Tag>
        </span>
      </div>
      <div className="mt-1.5 flex items-center gap-2 max-md:hidden">
        <Meter ratio={ratio} tone={ratio > 0.9 ? "warn" : undefined} label={t.wireRatio} />
        <span className="lg-num flex-none text-[12px] text-fg-3">
          {formatBytes(mcp.wire_bytes)} · Eager {mcp.eager_tools} / {mcp.declared_tools}
        </span>
      </div>
    </div>
  );
}

/**
 * The session pool: its sessions first, agy's stderr only while it has lines, and the pool's
 * switches, the ACP server and component auto-update behind the settings button.
 */
export function SessionsView({ navigate }: ViewProps): React.JSX.Element {
  const { client, snapshot, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.infra.sessions;
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const acp = snapshot?.acp_process;
  const pool = snapshot?.session_pool;
  const sessions = pool?.sessions ?? [];
  const stderr = acp?.recent_stderr ?? [];
  const thresholdBps = snapshot?.cache_telemetry?.low_cache_threshold_bps ?? 5000;
  const idle = pool?.idle_cached_sessions ?? 0;
  const suspended = pool?.suspended_mcp_sessions ?? 0;
  // The routing session each upstream session serves, as its turns report it.
  const routingOf = new Map<string, string>();
  for (const task of [...(snapshot?.recent_tasks ?? []), ...(snapshot?.active_tasks ?? [])]) {
    if (task.session_id && task.routing_session) routingOf.set(task.session_id, task.routing_session);
  }

  const release = async (id: string): Promise<void> => {
    setBusy(id);
    setError(null);
    try {
      await client.closeSession(id);
      await refresh();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        {acp && (
          <span className="inline-flex min-w-0 items-center gap-2 text-[13px]">
            <Dot tone={acp.connected ? "ok" : acp.standby ? "neutral" : "err"} />
            <span className="text-fg-3">{acp.agent_name ?? "Antigravity ACP Server"}</span>
            <span className="text-fg-2">{acp.connected ? t.connected(acp.pid) : acp.standby ? t.standby : t.disconnected}</span>
          </span>
        )}
        <Button className="ml-auto" aria-haspopup="dialog" onClick={() => setSettingsOpen(true)}>
          <Settings2 />
          {t.settings}
        </Button>
      </div>

      {error && (
        <Note tone="err" icon={<CircleAlert />}>
          {t.failed(error)}
        </Note>
      )}

      {pool && (
        <StatGrid>
          <Stat
            label={t.stat.running}
            value={formatNumber(pool.active_leased_sessions)}
            foot={<span>{t.stat.runningFoot(formatNumber(sessions.length))}</span>}
          />
          <Stat
            label={t.stat.parked}
            value={formatNumber(idle + suspended)}
            unit={`/ ${formatNumber(pool.max_idle_sessions)}`}
            foot={<span>{t.stat.parkedFoot(idle, suspended)}</span>}
          />
          <Stat
            label={t.stat.continuations}
            value={formatNumber(pool.mcp_continuations ?? 0)}
            foot={<span>{t.stat.continuationsFoot}</span>}
          />
          <Stat
            label={t.stat.responses}
            value={formatNumber(pool.stored_responses)}
            unit={`/ ${formatNumber(pool.max_stored_responses)}`}
            foot={<span>{t.stat.responsesFoot}</span>}
          />
        </StatGrid>
      )}

      {stderr.length > 0 && <AgyErrors lines={stderr} />}

      <Card
        flush
        title={t.sessionsTitle(sessions.length)}
        sub={
          pool
            ? t.poolSub(
                formatNumber(pool.total_sessions_created),
                formatNumber(pool.total_sessions_reused),
                formatNumber(pool.total_sessions_closed_or_evicted),
              )
            : undefined
        }
      >
        {!snapshot ? (
          <Loading />
        ) : sessions.length === 0 ? (
          <EmptyState icon={<Layers />} title={t.empty} hint={t.emptyHint} />
        ) : (
          <div className="lg-table-wrap">
            <table className="lg-table text-[13px]">
              <thead>
                <tr>
                  <th>{t.col.session}</th>
                  <th>{t.col.harness}</th>
                  <th className="hide-sm">{t.col.model}</th>
                  <th className="hide-sm">{t.col.state}</th>
                  <th className="num hide-sm">{t.col.turns}</th>
                  <th className="num">{t.col.hitRate}</th>
                  <th className="num hide-sm">{t.col.context}</th>
                  <th className="num hide-sm">{t.col.lastActive}</th>
                  <th>
                    <span className="sr-only">{t.col.actions}</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {sessions.map((sess) => {
                  const routing = routingOf.get(sess.session_id);
                  return (
                    <tr key={sess.session_id}>
                      <td className="whitespace-nowrap">
                        <span className="inline-flex items-center gap-1">
                          <span className="lg-num text-[12.5px] text-fg" title={sess.session_id}>
                            {shortId(sess.session_id)}
                          </span>
                          <span className="max-md:hidden">
                            <CopyButton value={sess.session_id} title={t.copyId} />
                          </span>
                        </span>
                        {/* On phones the state rides under the id instead of taking a column. */}
                        <div className="mt-1 md:hidden">
                          <SessionState session={sess} />
                        </div>
                      </td>
                      <td>
                        <SessionHarness session={sess} />
                      </td>
                      <td className="lg-num hide-sm whitespace-nowrap text-[12.5px]">
                        <span className="inline-flex items-center gap-2">
                          <ProviderBadge id={sess.provider_id} compact className="text-fg-2" />
                          <span>{sess.model_id}</span>
                        </span>
                      </td>
                      <td className="hide-sm">
                        <SessionState session={sess} />
                      </td>
                      <td className="num hide-sm">
                        {sess.turn_count} / {sess.message_count}
                      </td>
                      <td className="num">
                        <HitRate bps={sess.cache_hit_rate_bps} thresholdBps={thresholdBps} />
                      </td>
                      <td className="num hide-sm">
                        {(sess.last_context_tokens ?? 0) > 0 ? formatNumber(sess.last_context_tokens ?? 0) : "—"}
                      </td>
                      <td className="num hide-sm whitespace-nowrap">{formatSmartTime(sess.last_active_unix_ms)}</td>
                      <td className="whitespace-nowrap text-right">
                        <span className="inline-flex gap-1.5">
                          {routing && (
                            <Button
                              size="sm"
                              aria-label={m.shell.views.routing}
                              title={m.shell.views.routing}
                              onClick={() => {
                                window.location.hash = routingHash("sessions", routing);
                              }}
                            >
                              <GitBranch />
                              <span className="max-md:hidden">{m.shell.views.routing}</span>
                            </Button>
                          )}
                          {sess.mcp && (
                            <Button
                              size="sm"
                              aria-label={t.catalog}
                              title={t.catalog}
                              onClick={() => navigate("catalog", sess.session_id)}
                            >
                              <Library />
                              <span className="max-md:hidden">{t.catalogShort}</span>
                            </Button>
                          )}
                          {sess.state !== "running" && (
                            <Button
                              size="sm"
                              variant="danger"
                              aria-label={t.release}
                              title={t.release}
                              disabled={busy !== null}
                              onClick={() => void release(sess.session_id)}
                            >
                              <Trash2 />
                              <span className="max-md:hidden">{t.releaseShort}</span>
                            </Button>
                          )}
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
        <div className="flex flex-wrap items-center justify-end gap-2 border-t border-line px-4 py-2.5">
          <button
            type="button"
            className="lg-link"
            onClick={() => {
              window.location.hash = routingHash("sessions");
            }}
          >
            {t.bindings}
            <ArrowRight />
          </button>
        </div>
      </Card>

      <PoolSettingsSheet
        open={settingsOpen}
        onOpenChange={setSettingsOpen}
        onOpenScheduler={() => {
          setSettingsOpen(false);
          navigate("scheduler", "auto-update");
        }}
      />
    </>
  );
}
