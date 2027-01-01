import { recoveryApi } from "./recovery";
import { backfillReader, LiveUpdates, type UpdateWindow } from "@/lib/liveUpdates";
import { isLoopbackPage } from "@/lib/provider";
import type { AssistantApi } from "@/types/assistant";
import type { HostRequest } from "@/lib/host";
import type {
  AutoUpdateChange,
  AutoUpdateTelemetrySummary,
  CacheTelemetrySummary,
  ContextCaptureConfigUpdate,
  ContextCaptureDetailResponse,
  ContextCaptureSummary,
  ContextCapturesResponse,
  GatewayTelemetrySnapshot,
  LiveConversation,
  LiveConversationList,
  LowCacheHitsResponse,
  LowCachePayloadDetailResponse,
  ModelPrice,
  OptimizationMode,
  OptimizationPolicy,
  QuotaReport,
  PricingResponse,
  ProviderDetail,
  ProviderProbeFailure,
  ProviderProbeReport,
  ProviderProfile,
  ProviderTemplate,
  RemoveProviderResult,
  LoginMetricsReport,
  LoginStarted,
  LoginStatus,
  CliInstallJob,
  CliInstallMethod,
  CliSetupResponse,
  PiCatalogResponse,
  ProviderDriverKind,
  StartLoginRequest,
  AccountBook,
  LocalClient,
  ProbeEvent,
  ProbeSpec,
  ProviderModelCard,
  SchedulerRunNow,
  SessionToolCatalog,
  ToolCallDetail,
  ToolCallsResponse,
  UsageResponse,
  UsageSeriesResponse,
  UsageSummary,
  QuotaEstimateReport,
  InstanceProxy,
  ProxyOverview,
  ProxyTestResult,
} from "@/types/telemetry";
import type { AgentGuide } from "@/types/guide";
import { MAX_SSE_PENDING_CHARS, probeBody, probeEvents, probePath, splitSseFrames } from "@/lib/probe-sse";
import type { Edit as SchedulerEdit, SchedulerReport } from "@/types/scheduler";
import { RoutingApi, RoutingError, type RoutingStream } from "@/lib/routing";
import { chatEvents, chatModelsOf, chatPath, chatRequestBody } from "@/lib/chat/wire";
import type { ChatEvent, ChatModel, ChatRequest } from "@/types/chat";

export type StreamConnectionState = "connecting" | "live" | "polling" | "reconnecting";

export class ApiError extends Error {
  readonly status: number;
  /** The gateway's `error.code`, when it gave one. */
  readonly code: string | undefined;

  constructor(status: number, message: string, code?: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

/** True when the gateway simply does not implement the endpoint yet. */
export function isUnsupported(err: unknown): boolean {
  return err instanceof ApiError && (err.status === 404 || err.status === 405 || err.status === 501);
}

export function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export interface SnapshotHandlers {
  /** Only consecutive stream frames may be coalesced. A refresh drives
   * polling views even when the gateway has served no new requests. */
  onSnapshot: (snapshot: GatewayTelemetrySnapshot, refresh?: boolean) => void;
  onState: (state: StreamConnectionState) => void;
  onError: (message: string | null) => void;
}

export type ResourceOverrides = Record<string, boolean | number>;

export interface ResourceReport {
  machine: { physical_mib: number | null; cgroup_mib: number | null; cpus: number };
  defaults: ResourceOverrides;
  saved: ResourceOverrides;
  environment: ResourceOverrides;
  command_line: ResourceOverrides;
  effective: ResourceOverrides;
}

export interface ResourceSettings {
  active: ResourceReport;
  next: ResourceReport;
  restart_required: boolean;
}

export interface CacheConfigUpdate {
  max_low_cache_records?: number;
  low_cache_threshold_pct?: number;
  capture_request_details?: boolean;
}

/** Either a preset or a full policy; the gateway rejects anything else. */
export type OptimizationUpdate = { mode: Exclude<OptimizationMode, "custom"> } | { policy: OptimizationPolicy };

export interface OptimizationUpdateResult {
  ok: boolean;
  optimization_mode: OptimizationMode;
  optimization_policy: OptimizationPolicy;
}

function parseProbeFailure(body: string): ProviderProbeFailure | null {
  try {
    const parsed = JSON.parse(body) as Partial<ProviderProbeFailure>;
    if (parsed.ok === false && typeof parsed.error === "string") {
      return {
        ok: false,
        provider_id: parsed.provider_id ?? "",
        kind: parsed.kind ?? "error",
        error: parsed.error,
      };
    }
  } catch {
    // Not a probe failure body; the caller rethrows the original error.
  }
  return null;
}

export interface LauncherInventory {
  command_prefix: string;
  directories: LauncherStorage[];
  more_profiles: boolean;
}

export interface LauncherStorage {
  recent?: { id: string; thread_name: string }[] | null;
  launcher: string;
  profile_id: string | null;
  path: string;
  present: boolean;
}

/** Everything the dashboard asks of a gateway; the dev-only demo backend implements it too. */
export interface AccountApi {
  list(): Promise<AccountBook>;
  localStatus(): Promise<Partial<Record<LocalClient, boolean>>>;
  select(client: LocalClient, account: string, revision: number): Promise<void>;
  launch(client: LocalClient, account: string, revision: number): Promise<void>;
  forget(account: string, revision: number): Promise<void>;
  link(account: string, provider_id: string): Promise<{ provider_id: string }>;
}

interface QuotaOptions {
  provider?: string;
  refresh?: boolean;
  cacheOnly?: boolean;
  /** Apply bulk discovery rules even when the dashboard reads one row at a time. */
  background?: boolean;
}

export interface GatewayClient {
  readonly recovery?: import("./recovery").RecoveryApi;
  readonly accounts?: AccountApi;
  readonly host?: HostRequest;
  readonly assistant?: AssistantApi;
  /** True when the data is synthetic (dev demo mode). */
  readonly demo: boolean;
  /** Origin harnesses should be pointed at, used by the integration snippets. */
  readonly origin: string;
  /** Liftgate's routing API (graphs, changesets, sessions, traces); `null` in the demo. */
  readonly routing: RoutingApi | null;

  subscribe(handlers: SnapshotHandlers): () => void;
  snapshot(signal?: AbortSignal): Promise<GatewayTelemetrySnapshot>;

  lowCacheHits(): Promise<LowCacheHitsResponse>;
  lowCacheHitDetail(taskId: string): Promise<LowCachePayloadDetailResponse>;
  clearLowCacheHits(resetTotals: boolean): Promise<CacheTelemetrySummary>;
  updateCacheConfig(update: CacheConfigUpdate): Promise<CacheTelemetrySummary>;

  closeSession(sessionId: string): Promise<boolean>;
  setVisionOffload(enabled: boolean): Promise<void>;
  setMcpToolBridge(enabled: boolean): Promise<void>;
  resources?(): Promise<ResourceSettings>;
  saveResources?(previous: ResourceOverrides, saved: ResourceOverrides): Promise<ResourceSettings>;
  /** Copies an instance under a new ID that signs in to the same account. */
  forkProvider(providerId: string, fork?: { new_id?: string; display_name?: string }): Promise<{ provider_id: string }>;
  /**
   * Starts the sign-in of an instance, or of a new one of `driver` (created only once its sign-in
   * succeeds), which the gateway runs itself; follow it with `loginStatus`.
   */
  startLogin(request: StartLoginRequest): Promise<LoginStarted>;
  /** Puts the browser extension in place and says what pairs it with this gateway. */
  pairBrowser(): Promise<{ key: string; folder: string | null }>;
  /** Ends the pairing, so that no browser works for this gateway. */
  unpairBrowser(): Promise<{ connected: null }>;
  loginStatus(session: string): Promise<LoginStatus>;
  submitLoginInput(session: string, payload: { prompt_seq?: number; value: string }): Promise<{ ok: boolean }>;
  /** Cancels a sign-in; a new instance it was signing in is never created. */
  cancelLogin(session: string, options?: { keepalive?: boolean }): Promise<LoginStatus>;
  loginMetrics(): Promise<LoginMetricsReport>;
  /** Whether `driver`'s CLI runs on the gateway host, and how to install it. */
  cliSetup(driver: ProviderDriverKind, providerId?: string): Promise<CliSetupResponse>;
  /** Installs `driver`'s CLI on the gateway host by `method` (`202` with the install). */
  startCliInstall(
    driver: ProviderDriverKind,
    method: CliInstallMethod,
    providerId?: string,
  ): Promise<{ job: CliInstallJob }>;
  /** The current or last install. */
  cliInstallStatus(): Promise<{ job: CliInstallJob | null }>;
  cancelCliInstall(id: string): Promise<{ cancelled: boolean }>;
  piCatalog(providerId?: string): Promise<PiCatalogResponse>;
  piLogout(providerId: string, upstreamProvider: string): Promise<{ ok: boolean; connected_providers: string[] }>;
  ompCatalog(providerId?: string): Promise<PiCatalogResponse>;
  ompLogout(providerId: string, upstreamProvider: string): Promise<{ ok: boolean; connected_providers: string[] }>;
  /** Makes `providerId` the default for new sessions; running sessions keep their provider. */
  setActiveProvider(providerId: string): Promise<{ ok: boolean; active_provider: string }>;
  /** Applies a preset (`mode`) or a complete policy. */
  setOptimizationPolicy(update: OptimizationUpdate): Promise<OptimizationUpdateResult>;
  /** Live connectivity probe; resolves with the failure body instead of throwing on HTTP 502. */
  testProvider(providerId: string): Promise<ProviderProbeReport | ProviderProbeFailure>;
  /** Editable profile, stored-key presence and live catalog of one provider. */
  providerDetail(providerId: string): Promise<ProviderDetail>;
  /** Default profiles per driver, for the "Add provider" form. */
  providerTemplates(): Promise<{ templates: ProviderTemplate[] }>;
  /** Creates or replaces a provider. `apiKey`: `undefined` keeps, `""` removes, else stores. */
  upsertProvider(profile: ProviderProfile, apiKey: string | undefined, create: boolean): Promise<{ ok: boolean }>;
  /**
   * Removes a custom provider or resets a built-in one. `purge` also deletes the instance's own
   * sign-in directory, never a shared one or one the person chose.
   */
  removeProvider(providerId: string, purge?: boolean): Promise<RemoveProviderResult>;
  setProviderEnabled(providerId: string, enabled: boolean): Promise<{ ok: boolean }>;

  /** Saved outbound proxies (`GET /api/proxies`). */
  proxies(): Promise<ProxyOverview>;
  /** Saves a proxy; its ID is made from the name. */
  createProxy(proxy: { name: string; url: string }): Promise<ProxyOverview>;
  /** Renames a saved proxy or changes its address (its masked address keeps the password). */
  updateProxy(id: string, edit: { name: string; url: string }): Promise<ProxyOverview>;
  /** Deletes a saved proxy; instances using it move to the default proxy. */
  deleteProxy(id: string): Promise<ProxyOverview>;
  /** Makes a saved proxy the default, or `null` for none. */
  setDefaultProxy(id: string | null): Promise<ProxyOverview>;
  /** Whether a request through the proxy reaches the internet. */
  testProxy(target: { proxy_id?: string; url?: string }): Promise<ProxyTestResult>;
  setInstanceProxy(providerId: string, proxy: InstanceProxy): Promise<ProxyOverview>;

  /** Calls changed after `since` (every retained call when omitted). */
  toolCalls(since?: number): Promise<ToolCallsResponse>;
  toolCallDetail(callId: string): Promise<ToolCallDetail>;
  toolCatalog(sessionId: string): Promise<SessionToolCatalog>;

  contextCaptures(): Promise<ContextCapturesResponse>;
  contextCaptureDetail(taskId: string): Promise<ContextCaptureDetailResponse>;
  updateContextCapture(update: ContextCaptureConfigUpdate): Promise<ContextCaptureSummary>;
  clearContextCaptures(): Promise<ContextCaptureSummary>;

  /** Kept live conversations; each call keeps the gateway copying new turns for 30 s. */
  liveConversations(): Promise<LiveConversationList>;
  /** One kept turn's conversation; `history: false` leaves its messages out. */
  liveConversation(taskId: string, history: boolean): Promise<LiveConversation>;

  launchers(): Promise<LauncherInventory>;

  /** Everything recorded, or only the usage within `range`. */
  usage(range?: UsageRange): Promise<UsageResponse>;
  /** The timing wheel, its jobs and recent events, after applying `edit` when given. */
  scheduler(edit?: SchedulerEdit): Promise<SchedulerReport>;
  /** Queues one run of a scheduler job now, ahead of its next deadline. */
  runSchedulerJob(id: string): Promise<{ run: SchedulerRunNow }>;
  /** Saves a change to the fleet's idle auto-update settings; answers the summary that follows. */
  setAutoUpdate(change: AutoUpdateChange): Promise<{ auto_update: AutoUpdateTelemetrySummary | null }>;
  /**
   * Plan quota of every enabled stateful provider, or only `provider`. `refresh` asks the
   * gateway to skip its short cache (it still reuses an answer a few seconds old); `cacheOnly`
   * reads only that cache and wins over `refresh`.
   */
  quota(options?: QuotaOptions): Promise<QuotaReport>;
  /** What each plan-quota window is worth in USD, from the gateway's own samples (never reads a CLI). */
  quotaEstimates(options?: { provider?: string; lookbackHours?: number }): Promise<QuotaEstimateReport>;
  /** The agent guide: conventions, topics, every operation with its MCP tool, workflows. */
  guide(): Promise<AgentGuide>;
  /** One guide topic, as Markdown. */
  guideTopic(topic: string): Promise<string>;
  /** Usage per interval between consecutive `bounds` (ascending unix ms, e.g. local midnights). */
  usageSeries(bounds: readonly number[]): Promise<UsageSeriesResponse>;
  resetUsage(): Promise<UsageSummary>;
  pricing(): Promise<PricingResponse>;
  /** `null` restores the default price of `key`. */
  setModelPrice(key: string, price: ModelPrice | null): Promise<PricingResponse>;

  /** The models the gateway serves for an instance: its `/p/<id>/v1/models`. */
  providerModels(providerId: string): Promise<ProviderModelCard[]>;
  /**
   * Streams one probe turn through the selected client API on an instance's own route.
   * Resolves when the stream ends and rejects when the request fails or `signal` aborts it.
   */
  streamProbe(spec: ProbeSpec, signal: AbortSignal, onEvent: (event: ProbeEvent) => void): Promise<void>;

  /** The models a chat can pick: the default graph's (`instance` null) or one instance's. */
  chatModels(instance: string | null): Promise<ChatModel[]>;
  /**
   * Streams one chat turn through `/v1/responses` (an instance's own route when the target
   * names one). Resolves when the stream ends and rejects when the request fails or `signal`
   * aborts it.
   */
  streamChat(request: ChatRequest, signal: AbortSignal, onEvent: (event: ChatEvent) => void): Promise<void>;
}

/** A half-open time range `[from, to)` in unix ms. */
export interface UsageRange {
  from: number;
  to: number;
}

const RECONNECT_DELAY_MS = 2000;

export class HttpGatewayClient implements GatewayClient {
  readonly recovery = recoveryApi((path, method, body, signal) =>
    this.request(path, { method, body, signal, headers: { "X-Liftgate-Client": "dashboard" }, cache: "no-store", redirect: "error" }),
  );
  readonly demo = false;
  private readonly base: string;
  private readonly key: string;
  private readonly updates: LiveUpdates;

  readonly routing: RoutingApi;
  readonly host?: HostRequest;
  readonly accounts?: AccountApi;

  constructor(baseUrl: string, apiKey: string) {
    this.base = baseUrl.trim().replace(/\/+$/, "");
    this.key = apiKey.trim();
    this.updates = new LiveUpdates(this.base);
    if (isLoopbackPage(this.origin)) {
      const send = <T>(body?: unknown) => this.request<T>("/api/telemetry/accounts", {
        method: body ? "POST" : "GET", body, headers: { "X-Liftgate-Client": "dashboard" },
        mode: "same-origin", redirect: "error", cache: "no-store",
      });
      this.accounts = {
        list: () => send<AccountBook>(),
        localStatus: () => this.request("/api/telemetry/accounts", {
          method: "GET", headers: { "X-Liftgate-Client": "dashboard", "X-Liftgate-Login-Status": "local" },
          mode: "same-origin", redirect: "error", cache: "no-store",
        }),
        select: (client, account, revision) => send<void>({ action: "select", client, account, revision }),
        launch: (client, account, revision) => send<void>({ action: "launch", client, account, revision }),
        forget: (account, revision) => send<void>({ action: "forget", account, revision }),
        link: (account, provider_id) => send({ action: "link", account, provider_id }),
      };
    }
    // Only the UI served by this gateway may send an operator grant. Never send
    // it to a manually selected third-party API origin or follow a redirect.
    if (typeof window !== "undefined" && window.isSecureContext && (!this.base || this.base === window.location.origin)) {
      this.host = (path, init) => this.request(`/api/host/${path}`, {
        ...init, mode: "same-origin", redirect: "error", cache: "no-store",
      });
    }
    this.routing = new RoutingApi((path, init) => this.routingCall(path, init), this.routingStream);
  }

  private readonly routingStream: RoutingStream = (path, event, onData, hooks) => {
    let resync = document.visibilityState === "hidden";
    return this.updates.watch((update) => {
      const { streaming } = update;
      const refresh = hooks?.backfill && backfillReader(update, hooks.backfill);
      if (!streaming) {
        resync = true;
        refresh?.();
        return;
      }
      this.stream(update, path, event, {
        open: () => {
          if (resync) hooks?.onResume?.();
          resync = true;
          refresh?.();
        },
        frame: (data) => {
          try {
            onData(JSON.parse(data));
          } catch {
            // A frame that is not JSON is skipped.
          }
        },
      });
    });
  };

  /** Each visible interval owns its connection and reconnect timer. */
  private stream(
    { signal, checkCapacity }: UpdateWindow,
    path: string,
    event: string,
    handlers: { frame: (data: string) => void; open?: () => void; drop?: () => void },
  ): void {
    // EventSource cannot send headers, so the key rides the query string.
    const query = this.key.length > 0 ? `?api_key=${encodeURIComponent(this.key)}` : "";
    let source: EventSource | undefined;
    let timer: number | undefined;
    const connect = () => {
      if (signal.aborted) return;
      const next = new EventSource(this.base + path + query);
      source = next;
      next.onopen = () => {
        if (signal.aborted || source !== next) return;
        checkCapacity();
        handlers.open?.();
      };
      next.addEventListener(event, (ev: MessageEvent<string>) => {
        if (!signal.aborted && source === next) handlers.frame(ev.data);
      });
      next.onerror = () => {
        if (signal.aborted || source !== next) return;
        next.close();
        source = undefined;
        handlers.drop?.();
        timer = window.setTimeout(connect, RECONNECT_DELAY_MS);
      };
    };
    signal.addEventListener("abort", () => {
      source?.close();
      window.clearTimeout(timer);
    }, { once: true });
    connect();
  }

  /** A routing API call as the dashboard: refusals keep their code and envelope. */
  private async routingCall(
    path: string,
    init?: { method?: string; body?: unknown; headers?: Record<string, string>; signal?: AbortSignal },
  ): Promise<unknown> {
    const hasBody = init?.body !== undefined;
    const resp = await fetch(`${this.base}${path}`, {
      method: init?.method ?? "GET",
      headers: { ...this.headers(hasBody), "X-Liftgate-Client": "dashboard", ...init?.headers },
      signal: init?.signal,
      body: hasBody ? JSON.stringify(init?.body) : undefined,
    });
    const text = await resp.text();
    let body: unknown = null;
    if (text.trim().length > 0) {
      try {
        body = JSON.parse(text);
      } catch {
        body = text;
      }
    }
    if (!resp.ok) {
      const error = (body as { error?: Record<string, unknown> } | null)?.error;
      if (error && typeof error.code === "string") {
        const { code, message, type: _type, ...detail } = error;
        throw new RoutingError(resp.status, code, typeof message === "string" ? message : code, detail);
      }
      if (resp.status === 404 || resp.status === 405) throw new ApiError(resp.status, `HTTP ${resp.status}`);
      throw new ApiError(resp.status, typeof body === "string" && body ? body : `HTTP ${resp.status}`);
    }
    return body;
  }

  get origin(): string {
    if (this.base.length > 0) return this.base;
    if (typeof window !== "undefined" && (window.location.protocol === "https:" || window.location.port !== "5173")) {
      return window.location.origin;
    }
    return "http://127.0.0.1:8787";
  }

  private headers(json = false): Record<string, string> {
    const headers: Record<string, string> = {};
    if (this.key.length > 0) headers.Authorization = `Bearer ${this.key}`;
    if (json) headers["Content-Type"] = "application/json";
    return headers;
  }

  private async request<T>(
    path: string,
    init?: { method?: string; body?: unknown; headers?: Record<string, string>; keepalive?: boolean; signal?: AbortSignal; cache?: RequestCache; mode?: RequestMode; redirect?: RequestRedirect },
  ): Promise<T> {
    const hasBody = init?.body !== undefined;
    const resp = await fetch(`${this.base}${path}`, {
      method: init?.method ?? "GET",
      headers: { ...this.headers(hasBody), ...init?.headers },
      body: hasBody ? JSON.stringify(init?.body) : undefined,
      keepalive: init?.keepalive,
      signal: init?.signal,
      cache: init?.cache,
      mode: init?.mode,
      redirect: init?.redirect,
    });
    if (!resp.ok) throw await failureOf(resp);
    return (await resp.json()) as T;
  }

  subscribe(handlers: SnapshotHandlers): () => void {
    let everLive = false;
    return this.updates.watch((update) => {
      const { signal, streaming } = update;
      let timer: number | undefined;
      let receiving = false;
      let pending = false;
      const poll = async () => {
        if (pending || signal.aborted) return;
        pending = true;
        try {
          const snap = await this.snapshot(signal);
          if (signal.aborted || receiving) return;
          handlers.onSnapshot(snap, true);
          handlers.onError(null);
          if (!streaming) handlers.onState("polling");
        } catch (err) {
          if (signal.aborted || receiving) return;
          handlers.onError(errorMessage(err));
          handlers.onState("reconnecting");
        } finally {
          pending = false;
          if (!streaming && !signal.aborted) timer = window.setTimeout(poll, RECONNECT_DELAY_MS);
        }
      };
      void poll();
      if (!streaming) {
        signal.addEventListener("abort", () => window.clearTimeout(timer), { once: true });
        return;
      }
      handlers.onState(everLive ? "reconnecting" : "connecting");
      this.stream(update, "/api/telemetry/events", "snapshot", {
        frame: (data) => {
          try {
            handlers.onSnapshot(JSON.parse(data) as GatewayTelemetrySnapshot, !receiving);
            receiving = true;
            everLive = true;
            handlers.onState("live");
            handlers.onError(null);
          } catch (err) {
            handlers.onError(errorMessage(err));
          }
        },
        drop: () => {
          receiving = false;
          handlers.onState("reconnecting");
          void poll();
        },
      });
    });
  }

  snapshot(signal?: AbortSignal): Promise<GatewayTelemetrySnapshot> {
    return this.request("/api/telemetry/snapshot", { signal, cache: "no-store" });
  }

  lowCacheHits(): Promise<LowCacheHitsResponse> {
    return this.request("/api/telemetry/low-cache-hits");
  }

  lowCacheHitDetail(taskId: string): Promise<LowCachePayloadDetailResponse> {
    return this.request(`/api/telemetry/low-cache-hits/${encodeURIComponent(taskId)}`);
  }

  clearLowCacheHits(resetTotals: boolean): Promise<CacheTelemetrySummary> {
    return this.request(
      `/api/telemetry/low-cache-hits/clear${resetTotals ? "?reset_totals=true" : ""}`,
      { method: "POST" },
    );
  }

  updateCacheConfig(update: CacheConfigUpdate): Promise<CacheTelemetrySummary> {
    return this.request("/api/telemetry/cache-config", { method: "POST", body: update });
  }

  async closeSession(sessionId: string): Promise<boolean> {
    const body = await this.request<{ closed?: boolean }>(
      `/api/telemetry/sessions/${encodeURIComponent(sessionId)}/close`,
      { method: "POST" },
    );
    return Boolean(body.closed);
  }

  async setVisionOffload(enabled: boolean): Promise<void> {
    await this.request(`/api/telemetry/vision-offload?enabled=${enabled}`, { method: "POST" });
  }

  resources(): Promise<ResourceSettings> {
    return this.request("/api/telemetry/resources", { cache: "no-store" });
  }

  saveResources(previous: ResourceOverrides, saved: ResourceOverrides): Promise<ResourceSettings> {
    return this.request("/api/telemetry/resources", {
      method: "PUT",
      headers: { "x-liftgate-client": "dashboard" },
      body: { previous, saved },
    });
  }

  async setMcpToolBridge(enabled: boolean): Promise<void> {
    await this.request(`/api/telemetry/mcp-tool-bridge?enabled=${enabled}`, { method: "POST" });
  }

  toolCalls(since?: number): Promise<ToolCallsResponse> {
    return this.request(
      since === undefined ? "/api/telemetry/tool-calls" : `/api/telemetry/tool-calls?since=${since}`,
    );
  }

  toolCallDetail(callId: string): Promise<ToolCallDetail> {
    return this.request(`/api/telemetry/tool-calls/${encodeURIComponent(callId)}`);
  }

  toolCatalog(sessionId: string): Promise<SessionToolCatalog> {
    return this.request(`/api/telemetry/sessions/${encodeURIComponent(sessionId)}/tool-catalog`);
  }

  contextCaptures(): Promise<ContextCapturesResponse> {
    return this.request("/api/telemetry/context-captures");
  }

  contextCaptureDetail(taskId: string): Promise<ContextCaptureDetailResponse> {
    return this.request(`/api/telemetry/context-captures/${encodeURIComponent(taskId)}`);
  }

  updateContextCapture(update: ContextCaptureConfigUpdate): Promise<ContextCaptureSummary> {
    return this.request("/api/telemetry/context-capture", { method: "POST", body: update });
  }

  clearContextCaptures(): Promise<ContextCaptureSummary> {
    return this.request("/api/telemetry/context-captures/clear", { method: "POST" });
  }

  liveConversations(): Promise<LiveConversationList> {
    return this.request("/api/telemetry/live-conversations");
  }

  liveConversation(taskId: string, history: boolean): Promise<LiveConversation> {
    return this.request(
      `/api/telemetry/live-conversations/${encodeURIComponent(taskId)}?history=${history ? "true" : "false"}`,
    );
  }

  usage(range?: UsageRange): Promise<UsageResponse> {
    return this.request(
      range
        ? `/api/telemetry/usage?from=${Math.floor(range.from)}&to=${Math.floor(range.to)}`
        : "/api/telemetry/usage",
    );
  }

  launchers(): Promise<LauncherInventory> {
    return this.request("/api/telemetry/launchers", { headers: { "X-Liftgate-Client": "dashboard" } });
  }

  runSchedulerJob(id: string): Promise<{ run: SchedulerRunNow }> {
    return this.request("/api/telemetry/scheduler/run", { method: "POST", body: { id } });
  }

  setAutoUpdate(change: AutoUpdateChange): Promise<{ auto_update: AutoUpdateTelemetrySummary | null }> {
    return this.request("/api/telemetry/auto-update", { method: "POST", body: change });
  }

  scheduler(edit?: SchedulerEdit): Promise<SchedulerReport> {
    return this.request("/api/telemetry/scheduler", {
      headers: { "X-Liftgate-Client": "dashboard" },
      ...(edit ? { method: "POST", body: edit } : {}),
    });
  }

  quota(options: QuotaOptions = {}): Promise<QuotaReport> {
    const params = new URLSearchParams();
    if (options.provider) params.set("provider", options.provider);
    if (options.background) params.set("background", "1");
    if (options.cacheOnly) params.set("cache_only", "1");
    else if (options.refresh) params.set("refresh", "1");
    const query = params.toString();
    // A keyless gateway on a LAN address answers quota reads only to clients that name
    // themselves, which a cross-site `<img src>` cannot.
    return this.request(query ? `/api/telemetry/quota?${query}` : "/api/telemetry/quota", {
      headers: { "X-Liftgate-Client": "dashboard" },
    });
  }

  quotaEstimates(options: { provider?: string; lookbackHours?: number } = {}): Promise<QuotaEstimateReport> {
    const params = new URLSearchParams();
    if (options.provider) params.set("provider", options.provider);
    if (options.lookbackHours) params.set("lookback_hours", String(Math.round(options.lookbackHours)));
    const query = params.toString();
    return this.request(query ? `/api/telemetry/quota/estimates?${query}` : "/api/telemetry/quota/estimates", {
      headers: { "X-Liftgate-Client": "dashboard" },
    });
  }

  guide(): Promise<AgentGuide> {
    return this.request("/api/guide");
  }

  async guideTopic(topic: string): Promise<string> {
    const resp = await fetch(`${this.base}/api/guide/${encodeURIComponent(topic)}`, { headers: this.headers() });
    if (!resp.ok) throw await failureOf(resp);
    return resp.text();
  }

  usageSeries(bounds: readonly number[]): Promise<UsageSeriesResponse> {
    return this.request(`/api/telemetry/usage/series?bounds=${bounds.map((b) => Math.floor(b)).join(",")}`);
  }

  resetUsage(): Promise<UsageSummary> {
    return this.request("/api/telemetry/usage/reset", { method: "POST" });
  }

  pricing(): Promise<PricingResponse> {
    return this.request("/api/telemetry/pricing");
  }

  setModelPrice(key: string, price: ModelPrice | null): Promise<PricingResponse> {
    return this.request("/api/telemetry/pricing", { method: "POST", body: { key, price } });
  }

  forkProvider(providerId: string, fork: { new_id?: string; display_name?: string } = {}): Promise<{ provider_id: string }> {
    return this.request(`/api/telemetry/providers/${encodeURIComponent(providerId)}/fork`, { method: "POST", body: fork });
  }
  // Handed to `useResource` as it is.
  readonly pairBrowser = (): Promise<{ key: string; folder: string | null }> =>
    this.request("/api/telemetry/browser", { method: "POST", body: {} });
  unpairBrowser(): Promise<{ connected: null }> {
    return this.request("/api/telemetry/browser", { method: "DELETE", headers: { "X-Liftgate-Client": "dashboard" } });
  }
  startLogin(request: StartLoginRequest): Promise<LoginStarted> {
    return this.request("/api/telemetry/providers/login", {
      method: "POST", headers: { "X-Liftgate-Client": "dashboard" }, body: request,
      ...(request.local_account && { mode: "same-origin", redirect: "error" }),
    });
  }
  loginStatus(session: string): Promise<LoginStatus> {
    return this.request(`/api/telemetry/providers/login/${encodeURIComponent(session)}`, { headers: { "X-Liftgate-Client": "dashboard" } });
  }
  submitLoginInput(session: string, payload: { prompt_seq?: number; value: string }): Promise<{ ok: boolean }> {
    return this.request(`/api/telemetry/providers/login/${encodeURIComponent(session)}/input`, {
      method: "POST",
      headers: { "X-Liftgate-Client": "dashboard" },
      body: payload,
    });
  }
  /** `keepalive` lets the cancel outlive the page (sent while it unloads). */
  cancelLogin(session: string, { keepalive = false }: { keepalive?: boolean } = {}): Promise<LoginStatus> {
    return this.request(`/api/telemetry/providers/login/${encodeURIComponent(session)}`, {
      method: "DELETE",
      headers: { "X-Liftgate-Client": "dashboard" },
      keepalive,
    });
  }
  loginMetrics(): Promise<LoginMetricsReport> {
    return this.request("/api/telemetry/providers/login-metrics", { headers: { "X-Liftgate-Client": "dashboard" } });
  }
  cliSetup(driver: ProviderDriverKind, providerId?: string): Promise<CliSetupResponse> {
    const q = providerId ? `&provider_id=${encodeURIComponent(providerId)}` : "";
    return this.request(`/api/telemetry/providers/cli-setup?driver=${encodeURIComponent(driver)}${q}`, {
      headers: { "X-Liftgate-Client": "dashboard" },
    });
  }
  startCliInstall(
    driver: ProviderDriverKind,
    method: CliInstallMethod,
    providerId?: string,
  ): Promise<{ job: CliInstallJob }> {
    return this.request("/api/telemetry/providers/cli-install", {
      method: "POST",
      headers: { "X-Liftgate-Client": "dashboard" },
      body: { driver, method, ...(providerId ? { provider_id: providerId } : {}) },
    });
  }
  cliInstallStatus(): Promise<{ job: CliInstallJob | null }> {
    return this.request("/api/telemetry/providers/cli-install", { headers: { "X-Liftgate-Client": "dashboard" } });
  }
  cancelCliInstall(id: string): Promise<{ cancelled: boolean }> {
    return this.request(`/api/telemetry/providers/cli-install?id=${encodeURIComponent(id)}`, {
      method: "DELETE",
      headers: { "X-Liftgate-Client": "dashboard" },
    });
  }
  piCatalog(providerId?: string): Promise<PiCatalogResponse> {
    const q = providerId ? `?provider_id=${encodeURIComponent(providerId)}` : "";
    return this.request(`/api/telemetry/providers/pi-catalog${q}`, { headers: { "X-Liftgate-Client": "dashboard" } });
  }
  piLogout(providerId: string, upstreamProvider: string): Promise<{ ok: boolean; connected_providers: string[] }> {
    return this.request("/api/telemetry/providers/pi-logout", {
      method: "POST",
      headers: { "X-Liftgate-Client": "dashboard" },
      body: { provider_id: providerId, upstream_provider: upstreamProvider },
    });
  }
  ompCatalog(providerId?: string): Promise<PiCatalogResponse> {
    const q = providerId ? `?provider_id=${encodeURIComponent(providerId)}` : "";
    return this.request(`/api/telemetry/providers/omp-catalog${q}`, { headers: { "X-Liftgate-Client": "dashboard" } });
  }
  ompLogout(providerId: string, upstreamProvider: string): Promise<{ ok: boolean; connected_providers: string[] }> {
    return this.request("/api/telemetry/providers/omp-logout", {
      method: "POST",
      headers: { "X-Liftgate-Client": "dashboard" },
      body: { provider_id: providerId, upstream_provider: upstreamProvider },
    });
  }

  setActiveProvider(providerId: string): Promise<{ ok: boolean; active_provider: string }> {
    return this.request("/api/telemetry/providers/active", {
      method: "POST",
      body: { provider_id: providerId },
    });
  }

  setOptimizationPolicy(update: OptimizationUpdate): Promise<OptimizationUpdateResult> {
    return this.request("/api/telemetry/optimization", { method: "POST", body: update });
  }

  providerDetail(providerId: string): Promise<ProviderDetail> {
    return this.request(`/api/telemetry/providers/${encodeURIComponent(providerId)}`);
  }

  providerTemplates(): Promise<{ templates: ProviderTemplate[] }> {
    return this.request("/api/telemetry/provider-templates");
  }

  upsertProvider(profile: ProviderProfile, apiKey: string | undefined, create: boolean): Promise<{ ok: boolean }> {
    const body: Record<string, unknown> = { profile, create };
    if (apiKey !== undefined) body.api_key = apiKey;
    return this.request("/api/telemetry/providers/upsert", { method: "POST", body });
  }

  removeProvider(providerId: string, purge = false): Promise<RemoveProviderResult> {
    const body: Record<string, unknown> = { provider_id: providerId };
    if (purge) body.purge = true;
    return this.request("/api/telemetry/providers/remove", { method: "POST", body });
  }

  setProviderEnabled(providerId: string, enabled: boolean): Promise<{ ok: boolean }> {
    return this.request("/api/telemetry/providers/enabled", {
      method: "POST",
      body: { provider_id: providerId, enabled },
    });
  }

  proxies(): Promise<ProxyOverview> {
    return this.request("/api/proxies");
  }

  createProxy(proxy: { name: string; url: string }): Promise<ProxyOverview> {
    return this.request("/api/proxies", { method: "POST", body: proxy });
  }

  updateProxy(id: string, edit: { name: string; url: string }): Promise<ProxyOverview> {
    return this.request(`/api/proxies/${encodeURIComponent(id)}`, { method: "PUT", body: edit });
  }

  deleteProxy(id: string): Promise<ProxyOverview> {
    return this.request(`/api/proxies/${encodeURIComponent(id)}?force=true`, { method: "DELETE" });
  }

  setDefaultProxy(id: string | null): Promise<ProxyOverview> {
    return this.request("/api/proxies/default", { method: "PUT", body: { proxy_id: id } });
  }

  testProxy(target: { proxy_id?: string; url?: string }): Promise<ProxyTestResult> {
    return this.request("/api/proxies/test", { method: "POST", body: target });
  }

  setInstanceProxy(providerId: string, proxy: InstanceProxy): Promise<ProxyOverview> {
    return this.request(`/api/proxies/providers/${encodeURIComponent(providerId)}`, {
      method: "PUT",
      body: proxy,
    });
  }

  async testProvider(providerId: string): Promise<ProviderProbeReport | ProviderProbeFailure> {
    const resp = await fetch(`${this.base}/api/telemetry/providers/test`, {
      method: "POST",
      headers: this.headers(true),
      body: JSON.stringify({ provider_id: providerId }),
    });
    const text = await resp.text();
    if (resp.ok) return JSON.parse(text) as ProviderProbeReport;
    const failure = parseProbeFailure(text);
    if (failure) return failure;
    throw new ApiError(resp.status, `HTTP ${resp.status}`);
  }

  async providerModels(providerId: string): Promise<ProviderModelCard[]> {
    const data = await this.request<{ data?: Array<Record<string, unknown>> }>(
      `/p/${encodeURIComponent(providerId)}/v1/models`,
    );
    const count = (value: unknown): number | null => (typeof value === "number" && value > 0 ? value : null);
    return (data.data ?? []).flatMap((card) =>
      typeof card.id === "string"
        ? [
            {
              id: card.id,
              name: typeof card.display_name === "string" && card.display_name !== card.id ? card.display_name : "",
              contextWindow: count(card.context_window),
              maxOutputTokens: count(card.max_output_tokens),
            },
          ]
        : [],
    );
  }

  async streamProbe(spec: ProbeSpec, signal: AbortSignal, onEvent: (event: ProbeEvent) => void): Promise<void> {
    const resp = await fetch(this.base + probePath(spec), {
      method: "POST",
      headers: { ...this.headers(true), Accept: "text/event-stream" },
      body: JSON.stringify(probeBody(spec)),
      signal,
    });
    if (!resp.ok) throw await failureOf(resp);
    const reader = resp.body?.getReader();
    if (!reader) throw new Error("the gateway sent no stream");
    const decoder = new TextDecoder();
    let buffer = "";
    let ended = false;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const split = splitSseFrames(buffer + decoder.decode(value, { stream: true }));
      buffer = split.rest;
      if (buffer.length > MAX_SSE_PENDING_CHARS) throw new Error("the stream sent an oversized event");
      for (const frame of split.frames) {
        for (const event of probeEvents(spec.protocol, frame)) {
          if (event.kind === "done" || event.kind === "error") ended = true;
          onEvent(event);
        }
      }
    }
    if (!ended) onEvent({ kind: "error", message: "the stream ended before the turn finished" });
  }

  async chatModels(instance: string | null): Promise<ChatModel[]> {
    return chatModelsOf(await this.request<unknown>(chatPath(instance, "/v1/codex-models")));
  }

  private assistantRequest<T>(body: unknown, signal?: AbortSignal): Promise<T> {
    return this.request("/api/assistant", {
      method: "POST", body, signal: signal ?? AbortSignal.timeout(40_000),
      headers: { "X-Liftgate-Client": "dashboard-assistant" },
    });
  }

  readonly assistant: AssistantApi = {
    watch: (start) => this.updates.watch(start),
    inspect: () => this.assistantRequest({ action: "inspect" }),
    sync: (signal, revision, cursor) => this.assistantRequest({ action: "sync", revision, cursor }, signal),
    edit: (revision, edit) => this.assistantRequest({ action: "edit", revision, edit }),
    run: (input) => this.assistantRequest({ action: "run", access: "native", input }),
    stop: (topic, id) => this.assistantRequest({ action: "stop", topic, id }),
    image: (id, signal) => this.assistantRequest({ action: "image", id }, signal),
    failures: () => this.request("/api/telemetry/tool-failures?limit=100"),
  };

  async streamChat(request: ChatRequest, signal: AbortSignal, onEvent: (event: ChatEvent) => void): Promise<void> {
    const resp = await fetch(`${this.base}${chatPath(request.target.instance, "/v1/responses")}`, {
      method: "POST",
      headers: {
        ...this.headers(true),
        Accept: "text/event-stream",
        "x-liftgate-session-id": request.sessionId,
      },
      body: JSON.stringify(chatRequestBody(request)),
      signal,
    });
    if (!resp.ok) throw await failureOf(resp);
    const reader = resp.body?.getReader();
    if (!reader) throw new Error("the gateway sent no stream");
    const decoder = new TextDecoder();
    let buffer = "";
    let ended = false;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const split = splitSseFrames(buffer + decoder.decode(value, { stream: true }));
      buffer = split.rest;
      if (buffer.length > MAX_SSE_PENDING_CHARS) throw new Error("the stream sent an oversized event");
      for (const frame of split.frames) {
        for (const event of chatEvents(frame)) {
          if (event.kind === "done" || event.kind === "incomplete" || event.kind === "error") ended = true;
          onEvent(event);
        }
      }
    }
    // A last frame the stream closed without its blank line still counts.
    const tail = splitSseFrames(`${buffer}${decoder.decode()}\n\n`);
    for (const frame of tail.frames) {
      for (const event of chatEvents(frame)) {
        if (ended) break;
        if (event.kind === "done" || event.kind === "incomplete" || event.kind === "error") ended = true;
        onEvent(event);
      }
    }
    if (!ended) onEvent({ kind: "error", message: "the stream ended before the turn finished" });
  }
}

/** The gateway's error message for a failed response, or its status line. */
async function failureOf(resp: Response): Promise<ApiError> {
  let detail = `HTTP ${resp.status}`;
  let code: string | undefined;
  try {
    const body = (await resp.json()) as { error?: { message?: string; code?: string } };
    if (body.error?.message) detail = body.error.message;
    if (typeof body.error?.code === "string") code = body.error.code;
  } catch {
    // Non-JSON error body: the status line is all we have.
  }
  return new ApiError(resp.status, detail, code);
}
