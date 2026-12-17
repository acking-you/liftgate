import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import { Eye, EyeOff, Layers, Network, Play, RefreshCw } from "lucide-react";
import { AgentAccess, agentTabOf } from "@/components/AgentAccess";
import { ChatCompletionsUrls } from "@/components/ChatCompletionsUrls";
import { CopyButton, CopyRows } from "@/components/CopyButton";
import { Button, Card, Dot, HarnessBadge, Note, Pill, Segmented, Tag, type Tone } from "@/components/ui";
import { useWebAccess } from "@/hooks/webAccess";
import { remoteTarget } from "@/lib/agents";
import { useGateway } from "@/hooks/gateway";
import { type Resource, useResource } from "@/hooks/useResource";
import type { LauncherInventory, LauncherStorage } from "@/lib/api";
import { formatSmartTime, shortId } from "@/lib/format";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { providerReadiness } from "@/lib/provider";
import type { AgentGuide } from "@/types/guide";
import type { SessionSummary, TaskSnapshot } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

type Messages = ReturnType<typeof useI18n>["m"];
type ConnectText = Messages["infra"]["connect"];

/** A harness and the launchers that start it, in the order the table lists them. */
interface HarnessEntry {
  id: string;
  launchers: readonly string[];
}

const HARNESSES: readonly HarnessEntry[] = [
  { id: "codex", launchers: ["cx", "cxa"] },
  { id: "claude-code", launchers: ["cc", "cd"] },
  { id: "opencode", launchers: ["oc"] },
  { id: "omp", launchers: ["omp"] },
  { id: "pi", launchers: ["pi"] },
  { id: "dsh", launchers: ["dsh"] },
  // Both WorkBuddy builds keep their homes under the one `wb` directory.
  { id: "workbuddy", launchers: ["wb", "wba"] },
];

type HarnessStatus = "detected" | "missing" | "unknown";

const STATUS_TONE: Record<HarnessStatus, Tone> = { detected: "ok", missing: "neutral", unknown: "neutral" };

/** Sessions in the pool and the latest activity seen for one harness. */
interface HarnessActivity {
  sessions: SessionSummary[];
  lastActive: number;
}

/** A key with all but its last four characters hidden (all of it when it is short). */
function maskKey(key: string): string {
  return key.length >= 16 ? `${"•".repeat(8)}${key.slice(-4)}` : "•".repeat(8);
}

function codexSnippet(origin: string, model: string): string {
  return `# ~/.codex/config.toml
model = "${model}"
model_provider = "agy"
model_catalog_json = "~/.codex/agy-models.json"
web_search = "live"

[model_providers.agy]
name = "Liftgate"
base_url = "${origin}/v1"
env_key = "AGY_GATEWAY_API_KEY"
wire_api = "responses"`;
}

function claudeSnippet(origin: string, key: string, model: string): string {
  return `# Linux / macOS
export ANTHROPIC_BASE_URL="${origin}"
export ANTHROPIC_AUTH_TOKEN="${key}"
export ANTHROPIC_MODEL="${model}"
claude

# Windows PowerShell
$env:ANTHROPIC_BASE_URL="${origin}"
$env:ANTHROPIC_AUTH_TOKEN="${key}"
$env:ANTHROPIC_MODEL="${model}"
claude`;
}

/** Each harness's pool sessions (latest first) and the latest activity of its sessions and turns. */
function harnessActivity(
  sessions: readonly SessionSummary[],
  tasks: readonly TaskSnapshot[],
): Map<string, HarnessActivity> {
  const byHarness = new Map<string, HarnessActivity>();
  const entry = (id: string): HarnessActivity => {
    let found = byHarness.get(id);
    if (!found) {
      found = { sessions: [], lastActive: 0 };
      byHarness.set(id, found);
    }
    return found;
  };
  for (const session of sessions) {
    const id = session.mcp?.harness_profile;
    if (!id) continue;
    const found = entry(id);
    found.sessions.push(session);
    found.lastActive = Math.max(found.lastActive, session.last_active_unix_ms);
  }
  for (const task of tasks) {
    if (!task.harness_profile) continue;
    const found = entry(task.harness_profile);
    found.lastActive = Math.max(found.lastActive, task.finished_at_unix_ms ?? task.started_at_unix_ms);
  }
  for (const found of byHarness.values()) {
    found.sessions.sort((a, b) => b.last_active_unix_ms - a.last_active_unix_ms);
  }
  return byHarness;
}

/** Text whose copy differs from what is shown: the gateway key stays masked on screen. */
function SnippetBlock({ title, display, copy }: { title: React.ReactNode; display: string; copy: string }): React.JSX.Element {
  return (
    <figure className="lg-codeblock m-0">
      <figcaption className="lg-codeblock-head">
        <span className="flex min-w-0 items-center gap-2 truncate">{title}</span>
        <span className="flex flex-none items-center gap-1">
          <CopyButton value={copy} />
        </span>
      </figcaption>
      <pre className="lg-code lg-code-plain" tabIndex={0}>
        {display}
      </pre>
    </figure>
  );
}

function SectionHead({ title, sub }: { title: string; sub?: string }): React.JSX.Element {
  return (
    <header className="flex min-w-0 flex-col gap-0.5">
      <h2 className="m-0 text-[14px] font-semibold text-fg">{title}</h2>
      {sub !== undefined && <p className="m-0 text-[12.5px] text-fg-3">{sub}</p>}
    </header>
  );
}

/** Gateway status, its address and its key (masked until asked). */
function GatewayStrip({ showKey, onToggleKey, t }: { showKey: boolean; onToggleKey: () => void; t: ConnectText }): React.JSX.Element {
  const { client, snapshot, connectionState, lastError, apiKey } = useGateway();
  const { m } = useI18n();
  const remote = useWebAccess() !== null;
  const st = m.shell.status;
  const status: { tone: Tone; label: string } = client.demo
    ? { tone: "ok", label: st.demo }
    : connectionState === "live" || connectionState === "polling"
      ? { tone: "ok", label: st[connectionState] }
      : { tone: lastError ? "err" : "warn", label: connectionState === "connecting" ? st.connecting : st.reconnecting };
  return (
    <section className="lg-card">
      <div className="lg-card-body flex flex-wrap items-center gap-x-8 gap-y-3 text-[13px]">
        <span className="inline-flex items-center gap-2">
          <span className="text-fg-3">{t.gateway}</span>
          <Dot tone={status.tone} live={status.tone !== "ok"} />
          <span className="font-medium text-fg">{status.label}</span>
          {snapshot && <Tag>{`v${snapshot.gateway_version}`}</Tag>}
        </span>
        <span className="inline-flex min-w-0 items-center gap-2">
          <span className="text-fg-3">{t.address}</span>
          <code className="lg-num truncate text-[12.5px] text-fg">{client.origin}</code>
          <CopyButton value={client.origin} />
        </span>
        {remote ? <Pill tone="ok">{m.access.signedIn}</Pill> : (
          <span className="inline-flex min-w-0 items-center gap-2">
            <span className="text-fg-3">{t.apiKey}</span>
            {apiKey ? (
              <>
                <code className="lg-num truncate text-[12.5px] text-fg">{showKey ? apiKey : maskKey(apiKey)}</code>
                <Button
                  size="sm"
                  variant="ghost"
                  icon
                  aria-label={showKey ? t.hideKey : t.showKey}
                  aria-pressed={showKey}
                  title={showKey ? t.hideKey : t.showKey}
                  onClick={onToggleKey}
                >
                  {showKey ? <EyeOff /> : <Eye />}
                </Button>
                <CopyButton value={apiKey} title={t.copyKey} />
              </>
            ) : (
              <span className="text-fg-3" title={t.noKeyHint}>
                {t.noKey}
              </span>
            )}
          </span>
        )}
      </div>
    </section>
  );
}

/** Configuration, Codex's indexed conversations and earlier profiles, and pool sessions of one harness. */
function HarnessDetail({
  harness,
  inventory,
  activity,
  showKey,
  onOpenSessions,
}: {
  harness: HarnessEntry;
  inventory: LauncherInventory | null;
  activity: HarnessActivity | undefined;
  showKey: boolean;
  onOpenSessions: () => void;
}): React.JSX.Element {
  const { client, snapshot, apiKey } = useGateway();
  const { m } = useI18n();
  const t = m.infra.connect;
  const storage = m.shell.storage;
  const s = m.infra.sessions;
  const origin = client.origin;
  const model = snapshot?.acp_process.default_model ?? "gemini-4-carbon-high";
  const prefix = inventory?.command_prefix ?? "lg";
  const dirs = inventory?.directories ?? [];
  const isCodex = harness.id === "codex";
  const indexed = isCodex ? dirs.filter((row) => row.profile_id === null && (row.recent?.length ?? 0) > 0) : [];
  const legacy = isCodex ? dirs.filter((row) => row.profile_id !== null) : [];
  const sessions = activity?.sessions ?? [];
  const label = harnessMeta(harness.id).label;

  const config: React.ReactNode =
    harness.id === "codex" ? (
      <SnippetBlock title={<code>{t.detail.codexFile}</code>} display={codexSnippet(origin, model)} copy={codexSnippet(origin, model)} />
    ) : harness.id === "claude-code" ? (
      <SnippetBlock
        title={t.detail.env}
        display={claudeSnippet(origin, apiKey ? (showKey ? apiKey : maskKey(apiKey)) : "local-agy", model)}
        copy={claudeSnippet(origin, apiKey || "local-agy", model)}
      />
    ) : (
      <p className="lg-hint m-0">{t.detail.configNone}</p>
    );

  return (
    <div className="grid gap-5 border-t border-line p-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
      <div className="flex min-w-0 flex-col gap-3">
        <h3 className="lg-section-title m-0">{`${label} · ${t.detail.config}`}</h3>
        {config}
        {indexed.length > 0 && (
          <div className="flex min-w-0 flex-col gap-1">
            <h3 className="lg-section-title m-0">{storage.recent}</h3>
            <p className="lg-hint m-0">{storage.recentHint}</p>
            <ul className="m-0 list-none divide-y divide-line p-0">
              {indexed.flatMap(
                (row) =>
                  row.recent?.map((thread) => {
                    const copy = row.launcher === "cx" ? `${prefix} cx resume ${thread.id}` : thread.id;
                    return (
                      <li key={row.launcher + thread.id} className="flex flex-wrap items-center justify-between gap-2 py-2">
                        <span className="min-w-0 text-fg [overflow-wrap:anywhere]">{thread.thread_name}</span>
                        <span className="inline-flex items-center gap-2 text-[12px] text-fg-3">
                          {t.harness.variant[row.launcher] ?? row.launcher} <code>{thread.id.slice(0, 8)}</code>
                          <CopyButton value={copy} title={`${m.common.copy} · ${copy}`} />
                        </span>
                      </li>
                    );
                  }) ?? [],
              )}
            </ul>
          </div>
        )}
        {legacy.length > 0 && (
          <div className="flex min-w-0 flex-col gap-1">
            <h3 className="lg-section-title m-0">{storage.legacy}</h3>
            <p className="lg-hint m-0">{storage.legacyHint}</p>
            <ul className="m-0 list-none divide-y divide-line p-0">
              {legacy.map((row) => {
                const command = `${prefix} cxa --history-profile ${row.profile_id ?? ""}`;
                return (
                  <li key={row.path} className="flex min-w-0 flex-col gap-0.5 py-2">
                    <code className="text-[12px] text-fg-2 [overflow-wrap:anywhere]">{row.path}</code>
                    <span className="flex items-center gap-1">
                      <code className="text-[11.5px] text-fg-3 [overflow-wrap:anywhere]">{command}</code>
                      <CopyButton value={command} title={`${m.common.copy} · ${command}`} />
                    </span>
                  </li>
                );
              })}
            </ul>
          </div>
        )}
        {isCodex && inventory?.more_profiles && <Note>{storage.moreProfiles}</Note>}
      </div>
      <div className="flex min-w-0 flex-col gap-3">
        <h3 className="lg-section-title m-0">{t.detail.sessions}</h3>
        {sessions.length === 0 ? (
          <p className="lg-hint m-0">{t.detail.sessionsNone}</p>
        ) : (
          <ul className="m-0 list-none divide-y divide-line p-0">
            {sessions.slice(0, 6).map((session) => (
              <li key={session.session_id} className="flex flex-wrap items-center justify-between gap-2 py-2">
                <span className="inline-flex min-w-0 items-center gap-2">
                  <code className="lg-num text-[12px] text-fg" title={session.session_id}>
                    {shortId(session.session_id)}
                  </code>
                  <span className="lg-num truncate text-[12px] text-fg-3">{session.model_id}</span>
                  {session.state === "running" && <Pill tone="accent">{s.running}</Pill>}
                  {session.state === "suspended" && <Pill tone="accent">{s.suspended}</Pill>}
                </span>
                <span className="lg-num text-[12px] text-fg-3">{formatSmartTime(session.last_active_unix_ms)}</span>
              </li>
            ))}
          </ul>
        )}
        <div>
          <Button size="sm" onClick={onOpenSessions}>
            <Layers />
            {t.detail.openSessions}
          </Button>
        </div>
      </div>
    </div>
  );
}

/** One row per harness: whether its data is on the gateway host, how to start it, and its sessions. */
function HarnessCard({
  launchers,
  activity,
  status,
  selected,
  onSelect,
  showKey,
  onOpenSessions,
}: {
  launchers: Resource<LauncherInventory>;
  activity: Map<string, HarnessActivity>;
  status: (harness: HarnessEntry) => HarnessStatus;
  selected: HarnessEntry;
  onSelect: (harness: HarnessEntry) => void;
  showKey: boolean;
  onOpenSessions: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.infra.connect;
  const storage = m.shell.storage;
  const prefix = launchers.data?.command_prefix ?? "lg";
  const dirsOf = (harness: HarnessEntry): LauncherStorage[] =>
    (launchers.data?.directories ?? []).filter(
      (row) => row.profile_id === null && harness.launchers.includes(row.launcher),
    );
  return (
    <Card
      flush
      title={t.harness.title}
      sub={t.harness.sub}
      actions={
        <Button size="sm" disabled={launchers.refreshing} onClick={launchers.reload}>
          <RefreshCw />
          {storage.refresh}
        </Button>
      }
    >
      {launchers.status === "unsupported" && (
        <div className="px-4 pb-3">
          <Note>{storage.unsupported}</Note>
        </div>
      )}
      {launchers.error && (
        <div className="px-4 pb-3">
          <Note tone="err">{launchers.error}</Note>
        </div>
      )}
      <div className="lg-table-wrap">
        <table className="lg-table">
          <thead>
            <tr>
              <th>{t.harness.col.harness}</th>
              <th title={t.harness.statusHint}>{t.harness.col.status}</th>
              <th>{t.harness.col.commands}</th>
              <th className="hide-sm" title={storage.hint}>
                {t.harness.col.dir}
              </th>
              <th className="num">{t.harness.col.sessions}</th>
            </tr>
          </thead>
          <tbody>
            {HARNESSES.map((harness) => {
              const state = status(harness);
              const dirs = dirsOf(harness);
              const seen = activity.get(harness.id);
              const count = seen?.sessions.length ?? 0;
              return (
                <tr
                  key={harness.id}
                  data-clickable="true"
                  aria-selected={selected.id === harness.id}
                  tabIndex={0}
                  title={t.harness.select(harnessMeta(harness.id).label)}
                  onClick={() => onSelect(harness)}
                  onKeyDown={(ev) => {
                    if (ev.target !== ev.currentTarget) return;
                    if (ev.key === "Enter" || ev.key === " ") {
                      ev.preventDefault();
                      onSelect(harness);
                    }
                  }}
                >
                  <td className="whitespace-nowrap">
                    <HarnessBadge id={harness.id} className="font-medium text-fg" />
                  </td>
                  <td className="whitespace-nowrap">
                    <Pill tone={STATUS_TONE[state]} title={t.harness.statusHint}>
                      {t.harness.status[state]}
                    </Pill>
                  </td>
                  <td>
                    <div className="flex flex-col gap-0.5">
                      {harness.launchers.map((launcher) => {
                        const command = `${prefix} ${launcher}`;
                        const variant = t.harness.variant[launcher];
                        return (
                          <span key={launcher} className="inline-flex items-center gap-1.5 whitespace-nowrap">
                            <code className="lg-num text-[12.5px] font-semibold text-fg">{command}</code>
                            {variant && <span className="text-[11.5px] text-fg-3">{variant}</span>}
                            <CopyButton value={command} title={`${m.common.copy} · ${command}`} />
                          </span>
                        );
                      })}
                    </div>
                  </td>
                  <td className="hide-sm">
                    {dirs.length === 0 ? (
                      <span className="text-[12px] text-fg-4">{launchers.data ? t.harness.noDir : t.harness.none}</span>
                    ) : (
                      <div className="flex min-w-0 flex-col gap-0.5">
                        {dirs.map((row) => (
                          <span key={row.launcher + row.path} className="inline-flex min-w-0 items-center gap-1.5">
                            <Dot tone={row.present ? "ok" : "neutral"} />
                            <code
                              className="text-[12px] text-fg-2 [overflow-wrap:anywhere]"
                              title={row.present ? storage.present : storage.absent}
                            >
                              {row.path}
                            </code>
                          </span>
                        ))}
                      </div>
                    )}
                  </td>
                  <td className="num whitespace-nowrap">
                    {count > 0 || (seen?.lastActive ?? 0) > 0 ? (
                      <>
                        <div>{count > 0 ? t.harness.sessionCount(count) : t.harness.none}</div>
                        <div className="text-[11.5px] text-fg-3">{formatSmartTime(seen?.lastActive ?? 0)}</div>
                      </>
                    ) : (
                      <span className="text-fg-4">{t.harness.none}</span>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <HarnessDetail
        harness={selected}
        inventory={launchers.data}
        activity={activity.get(selected.id)}
        showKey={showKey}
        onOpenSessions={onOpenSessions}
      />
    </Card>
  );
}

interface Check {
  key: string;
  label: string;
  tone: Tone;
  value: React.ReactNode;
  action?: React.ReactNode;
}

/** What the gateway, agy, providers, harness data, the guide and the key look like right now. */
function SelfCheck({
  guide,
  launchers,
  detected,
  onOpenSessions,
  onOpenProviders,
}: {
  guide: Resource<AgentGuide>;
  launchers: Resource<LauncherInventory>;
  detected: number;
  onOpenSessions: () => void;
  onOpenProviders: () => void;
}): React.JSX.Element {
  const { client, snapshot, connectionState, lastError, apiKey } = useGateway();
  const { m } = useI18n();
  const remote = useWebAccess() !== null;
  const t = m.infra.connect.check;
  const checks: Check[] = [];

  checks.push(
    client.demo
      ? { key: "gateway", label: t.gateway, tone: "ok", value: t.gatewayDemo }
      : connectionState === "live" || connectionState === "polling"
        ? { key: "gateway", label: t.gateway, tone: "ok", value: t.gatewayLive(snapshot?.gateway_version ?? "?") }
        : {
            key: "gateway",
            label: t.gateway,
            tone: lastError ? "err" : "warn",
            value: lastError ? (
              <>
                {t.gatewayDown} <code>{lastError}</code>
              </>
            ) : (
              m.shell.status.connecting
            ),
          },
  );

  const acp = snapshot?.acp_process;
  if (acp) {
    const providers = snapshot?.providers ?? [];
    const active = providers.find((p) => p.active) ?? null;
    const usesAgy = active === null || active.driver === "agy_acp";
    const stderrLines = acp.recent_stderr.length;
    const base = acp.connected ? t.acpUp : !usesAgy ? t.acpUnused : acp.standby ? m.infra.sessions.standby : t.acpDown;
    checks.push({
      key: "acp",
      label: t.acp,
      tone: acp.connected ? (stderrLines > 0 ? "warn" : "ok") : usesAgy && !acp.standby ? "err" : "neutral",
      value: stderrLines > 0 ? `${base} · ${t.stderr(stderrLines)}` : base,
      action: (
        <Button size="sm" variant="ghost" onClick={onOpenSessions}>
          <Layers />
          {t.openSessions}
        </Button>
      ),
    });
  }

  if (snapshot) {
    const providers = snapshot.providers ?? [];
    const ready = providers.filter((p) => providerReadiness(p) === "ready").length;
    checks.push({
      key: "providers",
      label: t.providers,
      tone: ready > 0 ? "ok" : "warn",
      value: providers.length > 0 ? t.providersReady(ready, providers.length) : t.providersNone,
      action: (
        <Button size="sm" variant="ghost" onClick={onOpenProviders}>
          <Network />
          {t.openProviders}
        </Button>
      ),
    });
  }

  if (!remote) {
    checks.push({
      key: "harnesses",
      label: t.harnesses,
      tone: launchers.data ? (detected > 0 ? "ok" : "warn") : launchers.status === "error" ? "err" : "neutral",
      value: launchers.data
        ? t.harnessesFound(detected, HARNESSES.length)
        : launchers.status === "unsupported"
          ? m.shell.storage.unsupported
          : (launchers.error ?? t.loading),
    });
  }

  checks.push({
    key: "guide",
    label: t.guide,
    tone: guide.data ? "ok" : guide.status === "unsupported" ? "warn" : guide.status === "error" ? "err" : "neutral",
    value: guide.data
      ? t.guideOps(guide.data.operations.length)
      : guide.status === "unsupported"
        ? t.guideMissing
        : (guide.error ?? t.loading),
  });

  if (guide.data && !remote) {
    const required = guide.data.auth.required;
    checks.push({
      key: "key",
      label: t.key,
      tone: required && !apiKey ? "err" : "ok",
      value: !required ? t.keyNotNeeded : apiKey ? t.keySet : t.keyNeeded,
    });
  }

  return (
    <Card title={t.title}>
      <ul className="m-0 list-none divide-y divide-line p-0">
        {checks.map((check) => (
          <li key={check.key} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 first:pt-0 last:pb-0">
            <Dot tone={check.tone} />
            <span className="w-40 shrink-0 text-[13px] text-fg">{check.label}</span>
            <span className="min-w-0 flex-1 text-[12.5px] text-fg-2 [overflow-wrap:anywhere]">{check.value}</span>
            {check.action}
          </li>
        ))}
      </ul>
    </Card>
  );
}

/**
 * Everything about connecting to the gateway on one page: its address and key, each harness and
 * how to start it, how an agent drives Liftgate over MCP or REST, and a self-check.
 */
export function ConnectView({ arg, navigate, onProbeChat }: ViewProps & { onProbeChat: () => void }): React.JSX.Element {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.infra.connect;
  const [showKey, setShowKey] = useState(false);
  const [selected, setSelected] = useState<HarnessEntry>(HARNESSES[0] ?? { id: "codex", launchers: ["cx", "cxa"] });
  const guide = useResource(() => client.guide(), client);
  const remote = useWebAccess() !== null;
  const launchers = useResource(remote ? null : () => client.launchers(), client);
  const section = arg === "check" ? "check" : arg ? "developer" : "quick";
  type Watch = { since: number; until: number; harness: string; hit?: TaskSnapshot };
  const [check, setCheck] = useState<Watch | "arming" | "failed" | null>(null);
  const pending = React.useRef<AbortController | null>(null);
  const watch = typeof check === "object" ? check : null;
  useEffect(() => {
    setCheck(null);
    return () => {
      pending.current?.abort();
      pending.current = null;
    };
  }, [client, selected]);

  // A displayed heartbeat can predate the click by several seconds. Start both
  // ends of the window at a fresh gateway timestamp, independent of browser time.
  const arm = async () => {
    pending.current?.abort();
    const request = new AbortController();
    pending.current = request;
    const timeout = window.setTimeout(() => request.abort(), 10_000);
    setCheck("arming");
    try {
      const { generated_at_unix_ms: since } = await client.snapshot(request.signal);
      if (pending.current === request) setCheck({ harness: selected.id, since, until: since + 120_000 });
    } catch {
      if (pending.current === request) setCheck("failed");
    } finally {
      window.clearTimeout(timeout);
      if (pending.current === request) pending.current = null;
    }
  };
  useEffect(() => {
    if (!watch || watch.hit || !snapshot || watch.harness !== selected.id) return;
    const hit = [...snapshot.active_tasks, ...snapshot.recent_tasks].find(
      (task) =>
        !task.auxiliary_task &&
        task.started_at_unix_ms > watch.since &&
        task.started_at_unix_ms <= watch.until &&
        task.harness_profile === watch.harness,
    );
    if (hit) setCheck((value) => (value === watch ? { ...watch, hit } : value));
  }, [watch, snapshot, selected]);
  const prefix = launchers.data?.command_prefix ?? "lg";
  const command = (launcher: string): string =>
    remote ? `lg ${launcher} --remote ${remoteTarget()}` : `${prefix} ${launcher}`;
  const hit = watch?.hit;
  const expired = watch && snapshot && snapshot.generated_at_unix_ms > watch.until;

  const sessions = snapshot?.session_pool.sessions;
  const recent = snapshot?.recent_tasks;
  const active = snapshot?.active_tasks;
  const activity = useMemo(
    () => harnessActivity(sessions ?? [], [...(recent ?? []), ...(active ?? [])]),
    [sessions, recent, active],
  );

  const status = (harness: HarnessEntry): HarnessStatus => {
    const rows = launchers.data?.directories;
    if (!rows) return "unknown";
    return rows.some((row) => row.profile_id === null && row.present && harness.launchers.includes(row.launcher))
      ? "detected"
      : "missing";
  };
  const detected = HARNESSES.filter((harness) => status(harness) === "detected").length;

  return (
    <>
      <GatewayStrip showKey={showKey} onToggleKey={() => setShowKey((v) => !v)} t={t} />

      <div className="flex flex-wrap items-center justify-between gap-2">
        <Segmented
          value={section}
          ariaLabel={t.gateway}
          onChange={(next) => navigate("connect", next === "quick" ? null : next === "developer" ? "connect" : "check")}
          options={[
            { value: "quick", label: t.quick },
            { value: "developer", label: t.developer },
            { value: "check", label: t.check.title },
          ]}
        />
        <Button size="sm" onClick={() => navigate("updates")}><RefreshCw />{m.shell.views.updates}</Button>
      </div>
      {section === "quick" && (
        <>
          <Card title={t.start} sub={remote ? m.access.launchHint : t.harness.sub}>
            <div className="grid gap-5 lg:grid-cols-3">
              <div className="flex min-w-0 flex-col gap-3">
                <strong className="text-[13px]">01 · {t.choose}</strong>
                <div className="flex flex-wrap gap-1">
                  {HARNESSES.map((item) => (
                    <Button
                      key={item.id}
                      size="sm"
                      variant={item === selected ? "primary" : "ghost"}
                      aria-pressed={item === selected}
                      onClick={() => setSelected(item)}
                    >
                      {harnessMeta(item.id).label}
                    </Button>
                  ))}
                </div>
              </div>
              <div className="flex min-w-0 flex-col gap-3">
                <strong className="text-[13px]">02 · {t.launch}</strong>
                {selected.launchers.map((launcher) => (
                  <div
                    className="flex items-center justify-between gap-2 rounded-lg border border-line px-3 py-1.5"
                    key={launcher}
                  >
                    <code className="min-w-0 break-all">{command(launcher)}</code>
                    <span className="ml-auto text-xs text-fg-3">{t.harness.variant[launcher]}</span>
                    <CopyButton value={command(launcher)} />
                  </div>
                ))}
              </div>
              <div className="flex min-w-0 flex-col items-start gap-3">
                <strong className="text-[13px]">03 · {t.verify}</strong>
                <span className="text-xs text-fg-3" role="status">
                  {hit ? (
                    <>
                      <Dot tone="ok" /> {t.received} · {hit.resolved_model} {hit.provider_id}
                    </>
                  ) : check === "arming" ? (
                    t.arming
                  ) : check === "failed" ? (
                    t.watchFailed
                  ) : watch ? (
                    <>
                      <Dot tone={expired ? "warn" : "accent"} live={!expired} /> {expired ? t.noTurn : t.wait}
                    </>
                  ) : (
                    t.checkHint
                  )}
                </span>
                <div className="flex flex-wrap gap-1">
                  {hit && (
                    <Button size="sm" onClick={() => navigate("live", hit.task_id)}>
                      {m.chat.inspect} ↗
                    </Button>
                  )}
                  <Button size="sm" disabled={!snapshot || check === "arming"} onClick={() => void arm()}>
                    {check ? t.restart : t.listen}
                  </Button>
                  {expired && !hit && (
                    <Button size="sm" onClick={() => navigate("connect", "check")}>
                      {t.check.title}
                    </Button>
                  )}
                </div>
              </div>
            </div>
          </Card>
          {remote ? (
            <Card title={m.access.switchTitle} sub={m.access.switchHint}>
              <CopyRows
                labelClassName="w-32"
                wrap
                rows={[
                  [m.access.useRemote, `lg remote ${remoteTarget()}`],
                  [m.access.listRemotes, "lg remote list"],
                  [m.access.useLocal, "lg remote local"],
                ]}
              />
            </Card>
          ) : (
            <>
              <Card
                title="OpenAI Chat Completions"
                sub={t.chatClients}
                actions={<Button size="sm" onClick={onProbeChat}><Play />{t.probeChat}</Button>}
              >
                <ChatCompletionsUrls />
              </Card>
              <details className="min-w-0">
                <summary className="mb-3 cursor-pointer text-[13px] font-medium text-fg-2">{t.advanced}</summary>
                <HarnessCard
                  launchers={launchers}
                  activity={activity}
                  status={status}
                  selected={selected}
                  onSelect={setSelected}
                  showKey={showKey}
                  onOpenSessions={() => navigate("sessions")}
                />
              </details>
            </>
          )}
        </>
      )}
      {section === "developer" && (
        <section className="flex min-w-0 scroll-mt-4 flex-col gap-3">
          <SectionHead title={t.agent.title} sub={t.agent.sub} />
          <AgentAccess
            guide={guide}
            tab={agentTabOf(arg)}
            onTab={(next) => navigate("connect", next)}
            onOpenRouting={() => navigate("routing")}
          />
        </section>
      )}

      {section === "check" && (
        <SelfCheck
          guide={guide}
          launchers={launchers}
          detected={detected}
          onOpenSessions={() => navigate("sessions")}
          onOpenProviders={() => navigate("providers")}
        />
      )}
    </>
  );
}
