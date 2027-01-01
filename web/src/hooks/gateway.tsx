import { dashboardLaunch, type ConnectionConfig } from "@/lib/dashboardLaunch";
import { useWebAccess } from "./webAccess";
import * as React from "react";
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import {
  type GatewayClient,
  HttpGatewayClient,
  type StreamConnectionState,
  errorMessage,
  isUnsupported,
} from "@/lib/api";
import type {
  GatewayTelemetrySnapshot,
  LowCacheHitRecord,
  ToolCallRecord,
} from "@/types/telemetry";

const STORAGE_CONNECTION = "agy_gateway_connection";

let bootstrapped: ConnectionConfig | null = null;

function remember(config: ConnectionConfig): ConnectionConfig {
  try {
    // One update keeps credentials bound to the selected gateway even when
    // another tab changes settings or storage runs out of space.
    localStorage.setItem(STORAGE_CONNECTION, JSON.stringify(config));
    localStorage.removeItem("agy_gateway_base_url");
    localStorage.removeItem("agy_gateway_api_key");
  } catch {
    // A private browser window may allow only the in-memory configuration.
  }
  bootstrapped = config;
  return config;
}

function savedConnection(): ConnectionConfig {
  try {
    const raw = localStorage.getItem(STORAGE_CONNECTION);
    const saved = raw === null
      ? { baseUrl: localStorage.getItem("agy_gateway_base_url") ?? "", apiKey: localStorage.getItem("agy_gateway_api_key") ?? "" }
      : JSON.parse(raw);
    if (typeof saved?.baseUrl === "string" && typeof saved?.apiKey === "string") {
      return { baseUrl: saved.baseUrl.trim().replace(/\/+$/, ""), apiKey: saved.apiKey };
    }
  } catch {
    // Ignore an inaccessible or malformed record as a whole.
  }
  return { baseUrl: "", apiKey: "" };
}

function initialConnection(): ConnectionConfig {
  if (bootstrapped) return bootstrapped;
  const saved = savedConnection();
  const { pathname, search, hash } = window.location;
  const launch = dashboardLaunch(hash, saved);
  if (launch) {
    window.history.replaceState(null, "", pathname + search + launch.hash);
    if (launch.connection) return remember(launch.connection);
  }
  bootstrapped = saved;
  return saved;
}

/** The providers as the dashboard shows them: a heartbeat that changes any of it is never skipped. */
function providersKey(snapshot: GatewayTelemetrySnapshot): string {
  return JSON.stringify(snapshot.providers ?? []);
}

/** Skip re-renders for heartbeat snapshots that carry nothing new. */
function isSameSnapshot(prev: GatewayTelemetrySnapshot, next: GatewayTelemetrySnapshot): boolean {
  return (
    next.active_tasks.length === 0 &&
    prev.active_tasks.length === 0 &&
    providersKey(next) === providersKey(prev) &&
    next.metrics.total_requests === prev.metrics.total_requests &&
    next.metrics.completed_requests === prev.metrics.completed_requests &&
    next.metrics.failed_requests === prev.metrics.failed_requests &&
    next.metrics.cancelled_requests === prev.metrics.cancelled_requests &&
    (next.cache_telemetry?.revision ?? 0) === (prev.cache_telemetry?.revision ?? 0) &&
    (next.tool_call_telemetry?.revision ?? 0) === (prev.tool_call_telemetry?.revision ?? 0) &&
    (next.context_capture?.revision ?? 0) === (prev.context_capture?.revision ?? 0) &&
    (next.usage?.revision ?? 0) === (prev.usage?.revision ?? 0) &&
    next.vision_offload_enabled === prev.vision_offload_enabled &&
    next.mcp_tool_bridge_enabled === prev.mcp_tool_bridge_enabled &&
    next.acp_process.standby === prev.acp_process.standby &&
    next.acp_process.connected === prev.acp_process.connected &&
    next.acp_process.recent_stderr.length === prev.acp_process.recent_stderr.length &&
    next.session_pool.sessions.length === prev.session_pool.sessions.length &&
    next.session_pool.idle_cached_sessions === prev.session_pool.idle_cached_sessions &&
    (next.session_pool.suspended_mcp_sessions ?? 0) ===
      (prev.session_pool.suspended_mcp_sessions ?? 0) &&
    (next.session_pool.mcp_continuations ?? 0) === (prev.session_pool.mcp_continuations ?? 0) &&
    next.available_models.length === prev.available_models.length &&
    next.acp_process.uptime_secs - prev.acp_process.uptime_secs < 10
  );
}

export type ToolCallStreamStatus = "loading" | "ready" | "unsupported" | "error";

export interface GatewayState {
  client: GatewayClient;
  snapshot: GatewayTelemetrySnapshot | null;
  gatewayNow: () => number;
  connectionState: StreamConnectionState;
  lastError: string | null;
  baseUrl: string;
  apiKey: string;
  updateConnection: (baseUrl: string, apiKey: string) => void;
  refresh: () => Promise<void>;
  lowCacheRecords: LowCacheHitRecord[];
  lowCacheLoading: boolean;
  reloadLowCache: () => Promise<void>;
  /** Retained tool calls, oldest first, kept current from `?since=` deltas. */
  toolCalls: ToolCallRecord[];
  /** In invocation order, shared by the chat, live conversation and request views. */
  callsByTask: ReadonlyMap<string, ToolCallRecord[]>;
  toolCallsStatus: ToolCallStreamStatus;
  toolCallsError: string | null;
  reloadToolCalls: () => void;
}

const GatewayContext = createContext<GatewayState | null>(null);

export function GatewayProvider({
  demoClient,
  children,
}: {
  /** Dev-only synthetic backend; when set the HTTP client is never constructed. */
  demoClient?: GatewayClient;
  children: React.ReactNode;
}): React.JSX.Element {
  const remote = useWebAccess() !== null;
  const [config, setConfig] = useState<ConnectionConfig>(() =>
    remote ? { baseUrl: "", apiKey: "" } : initialConnection(),
  );
  const client = useMemo<GatewayClient>(
    () => demoClient ?? new HttpGatewayClient(config.baseUrl, config.apiKey),
    [demoClient, config],
  );

  const [snapshot, setSnapshot] = useState<GatewayTelemetrySnapshot | null>(null);
  // Most idle SSE heartbeats are deduplicated. Keep the clock current even
  // when React reuses the previous snapshot and a detail opens much later.
  const clock = useRef<number | null>(null);
  const gatewayNow = useCallback(() => clock.current == null ? Date.now() : clock.current + performance.now(), []);
  const [connectionState, setConnectionState] = useState<StreamConnectionState>("connecting");
  const [lastError, setLastError] = useState<string | null>(null);
  const [lowCacheRecords, setLowCacheRecords] = useState<LowCacheHitRecord[]>([]);
  const [lowCacheLoading, setLowCacheLoading] = useState(false);
  const fetchedCacheRevision = useRef(-1);

  const [toolCallMap, setToolCallMap] = useState<ReadonlyMap<string, ToolCallRecord>>(
    () => new Map(),
  );
  const [toolCallsStatus, setToolCallsStatus] = useState<ToolCallStreamStatus>("loading");
  const [toolCallsError, setToolCallsError] = useState<string | null>(null);
  /** Revision covered by `toolCallMap`; -1 forces a full fetch. */
  const fetchedToolRevision = useRef(-1);
  /** Buffer `toolCallMap` came from; `null` before the first fetch. */
  const fetchedToolStore = useRef<string | undefined | null>(null);
  /** Client whose fetch is outstanding; a new client never waits on an old client's request. */
  const toolFetchOwner = useRef<GatewayClient | null>(null);
  /** Another pass was requested while the owner's fetch was outstanding. */
  const toolSyncQueued = useRef(false);
  /** The next pass refetches everything instead of a `?since=` delta. */
  const toolFullReload = useRef(false);
  const activeClient = useRef(client);
  activeClient.current = client;

  const syncToolCalls = useCallback(async (): Promise<void> => {
    if (toolFetchOwner.current === client) {
      // The running loop picks this up before it finishes.
      toolSyncQueued.current = true;
      return;
    }
    toolFetchOwner.current = client;
    try {
      for (;;) {
        toolSyncQueued.current = false;
        const full = toolFullReload.current || fetchedToolRevision.current < 0;
        toolFullReload.current = false;
        const since = full ? undefined : fetchedToolRevision.current;
        const data = await client.toolCalls(since);
        if (activeClient.current !== client) return;
        const { revision, oldest_seq, store_id } = data.summary;
        if (since !== undefined && (store_id !== fetchedToolStore.current || revision < since)) {
          // A restarted gateway answered: its history starts over, so refetch all of it.
          toolFullReload.current = true;
          continue;
        }
        setToolCallMap((prev) => {
          const next = new Map(since === undefined ? [] : prev);
          for (const rec of data.records) next.set(rec.call_id, rec);
          for (const [id, rec] of next) {
            if (rec.seq < oldest_seq) next.delete(id);
          }
          return next;
        });
        fetchedToolStore.current = store_id;
        fetchedToolRevision.current = revision;
        if (!toolSyncQueued.current && !toolFullReload.current) break;
      }
      setToolCallsStatus("ready");
      setToolCallsError(null);
    } catch (err) {
      if (activeClient.current !== client) return;
      if (isUnsupported(err)) {
        setToolCallsStatus("unsupported");
      } else {
        setToolCallsStatus((prev) => (prev === "ready" ? prev : "error"));
        setToolCallsError(errorMessage(err));
      }
    } finally {
      if (toolFetchOwner.current === client) toolFetchOwner.current = null;
    }
  }, [client]);

  const reloadToolCalls = useCallback((): void => {
    toolFullReload.current = true;
    void syncToolCalls();
  }, [syncToolCalls]);

  const reloadLowCache = useCallback(async (): Promise<void> => {
    setLowCacheLoading(true);
    try {
      const data = await client.lowCacheHits();
      if (activeClient.current !== client) return;
      setLowCacheRecords(data.records ?? []);
      fetchedCacheRevision.current = data.summary?.revision ?? -1;
    } catch {
      // The snapshot stream already surfaces connectivity problems.
    } finally {
      if (activeClient.current === client) setLowCacheLoading(false);
    }
  }, [client]);

  const refresh = useCallback(async (): Promise<void> => {
    try {
      const next = await client.snapshot();
      if (activeClient.current !== client) return;
      clock.current = next.generated_at_unix_ms - performance.now();
      setSnapshot(next);
      setLastError(null);
    } catch (err) {
      if (activeClient.current === client) setLastError(errorMessage(err));
    }
  }, [client]);

  useEffect(() => {
    fetchedCacheRevision.current = -1;
    fetchedToolRevision.current = -1;
    fetchedToolStore.current = null;
    toolSyncQueued.current = false;
    toolFullReload.current = false;
    clock.current = null;
    setSnapshot(null);
    setLowCacheLoading(false);
    setLowCacheRecords([]);
    setToolCallMap(new Map());
    setToolCallsStatus("loading");
    setToolCallsError(null);
    setConnectionState("connecting");
    return client.subscribe({
      onSnapshot: (next, refresh) => {
        if (activeClient.current !== client) return;
        clock.current = next.generated_at_unix_ms - performance.now();
        setSnapshot((prev) => (!refresh && prev !== null && isSameSnapshot(prev, next) ? prev : next));
      },
      onState: setConnectionState,
      onError: setLastError,
    });
  }, [client]);

  const cacheRevision = snapshot?.cache_telemetry?.revision ?? -1;
  useEffect(() => {
    if (cacheRevision >= 0 && cacheRevision !== fetchedCacheRevision.current) {
      void reloadLowCache();
    }
  }, [cacheRevision, reloadLowCache]);

  const hasSnapshot = snapshot !== null;
  const toolRevision = snapshot?.tool_call_telemetry?.revision;
  const toolStore = snapshot?.tool_call_telemetry?.store_id;
  useEffect(() => {
    if (!hasSnapshot) return;
    if (toolRevision === undefined) {
      // The gateway predates per-call tool telemetry.
      setToolCallsStatus("unsupported");
      return;
    }
    const restarted =
      fetchedToolStore.current !== null && toolStore !== fetchedToolStore.current;
    if (restarted || toolRevision < fetchedToolRevision.current) {
      // A new gateway process: revisions and seq started over, so drop the old history.
      fetchedToolRevision.current = -1;
    }
    if (toolRevision !== fetchedToolRevision.current) void syncToolCalls();
  }, [hasSnapshot, toolRevision, toolStore, syncToolCalls]);

  const toolCalls = useMemo(
    () => [...toolCallMap.values()].sort((a, b) => a.seq - b.seq),
    [toolCallMap],
  );

  const callsByTask = useMemo(() => {
    const byTask = new Map<string, ToolCallRecord[]>();
    for (const call of toolCalls) {
      const calls = byTask.get(call.task_id);
      if (calls) calls.push(call);
      else byTask.set(call.task_id, [call]);
    }
    return byTask;
  }, [toolCalls]);

  const updateConnection = useCallback((baseUrl: string, apiKey: string): void => {
    if (remote) return;
    const next = { baseUrl: baseUrl.trim().replace(/\/+$/, ""), apiKey: apiKey.trim() };
    setConfig(remember(next));
  }, [remote]);

  const value = useMemo<GatewayState>(
    () => ({
      client,
      snapshot,
      gatewayNow,
      connectionState,
      lastError,
      baseUrl: config.baseUrl,
      apiKey: config.apiKey,
      updateConnection,
      refresh,
      lowCacheRecords,
      lowCacheLoading,
      reloadLowCache,
      toolCalls,
      callsByTask,
      toolCallsStatus,
      toolCallsError,
      reloadToolCalls,
    }),
    [
      client,
      snapshot,
      gatewayNow,
      connectionState,
      lastError,
      config,
      updateConnection,
      refresh,
      lowCacheRecords,
      lowCacheLoading,
      reloadLowCache,
      toolCalls,
      callsByTask,
      toolCallsStatus,
      toolCallsError,
      reloadToolCalls,
    ],
  );

  return <GatewayContext.Provider value={value}>{children}</GatewayContext.Provider>;
}

export function useGateway(): GatewayState {
  const ctx = useContext(GatewayContext);
  if (!ctx) throw new Error("useGateway must be used inside <GatewayProvider>");
  return ctx;
}

/** Tick only the visible, pending detail. No dashboard-wide render or poll. */
export function useGatewayClock(active: boolean): number {
  const { gatewayNow } = useGateway();
  const [now, setNow] = useState(gatewayNow);
  useEffect(() => {
    if (!active) return;
    setNow(gatewayNow());
    const id = window.setInterval(() => setNow(gatewayNow()), 1000);
    return () => window.clearInterval(id);
  }, [active, gatewayNow]);
  return now;
}
