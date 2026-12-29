import * as React from "react";
import { useEffect, useState } from "react";
import {
  CircleAlert,
  CircleDollarSign,
  Timer,
  RefreshCw,
  FlaskConical,
  Gauge,
  Layers,
  History,
  LayoutDashboard,
  BotMessageSquare,
  Library,
  Menu,
  MessagesSquare,
  Network,
  PlugZap,
  Route,
  SlidersHorizontal,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  ScrollText,
  Settings2,
  Server,
  UsersRound,
  Wrench,
} from "lucide-react";
import { useWebAccess } from "@/hooks/webAccess";
import { DevicesModal } from "@/components/DevicesModal";
import { Assistant } from "@/components/assistant/Assistant";
import { LiftgateMark } from "@/components/Brand";
import { LocaleToggle } from "@/components/LocaleToggle";
import { ProviderTabs, isProviderView } from "@/components/providers/ProviderTabs";
import { ConnectionModal, ProbeModal } from "@/components/modals";
import { ThemeToggle } from "@/components/ThemeToggle";
import { PageLoads, usePageLoad } from "@/hooks/useResource";
import { Button, Dot, Loading, Note } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { type ViewId, useHashRoute } from "@/hooks/useHashRoute";
import { useI18n } from "@/lib/i18n";
import { conversationKey } from "@/lib/live";
import { providerMeta, providerReadiness } from "@/lib/provider";
import { chatGatewayOf, useChatRunningCount } from "@/lib/chat/store";
import { useRunningProbes } from "@/lib/probes";
import { isFailure } from "@/lib/toolcalls";
import type { ProbeProtocol } from "@/types/telemetry";
import { ChatView } from "@/views/Chat";
import { OverviewView } from "@/views/Overview";

function PageSkeleton() {
  usePageLoad(true);
  return (
    <div>
      <Loading />
      <div className="lg-skeleton" aria-hidden="true">
        <span /><span /><span />
      </div>
    </div>
  );
}

// Keep the startup path to the shell, overview and conversation. Other views load on first use.
const AccountsView = React.lazy(() => import("@/views/Accounts"));
const CacheView = React.lazy(() => import("@/views/Cache").then((m) => ({ default: m.CacheView })));
const CatalogView = React.lazy(() => import("@/views/Catalog").then((m) => ({ default: m.CatalogView })));
const ConnectView = React.lazy(() => import("@/views/Connect").then((m) => ({ default: m.ConnectView })));
const ContextView = React.lazy(() => import("@/views/Context").then((m) => ({ default: m.ContextView })));
const HostView = React.lazy(() => import("@/views/Host").then((m) => ({ default: m.HostView })));
const LiveView = React.lazy(() => import("@/views/Live").then((m) => ({ default: m.LiveView })));
const ModelsView = React.lazy(() => import("@/views/Models").then((m) => ({ default: m.ModelsView })));
const RoutingView = React.lazy(() => import("@/views/Routing").then((m) => ({ default: m.RoutingView })));
const OptimizationView = React.lazy(() => import("@/views/Optimization").then((m) => ({ default: m.OptimizationView })));
const ProvidersView = React.lazy(() => import("@/views/Providers").then((m) => ({ default: m.ProvidersView })));
const ProxiesView = React.lazy(() => import("@/views/Proxies").then((m) => ({ default: m.ProxiesView })));
const UpdatesView = React.lazy(() => import("@/components/AutoUpdateCard").then((m) => ({ default: m.AutoUpdateCard })));
const RecoveryView = React.lazy(() => import("@/views/Recovery"));
const SessionsView = React.lazy(() => import("@/views/Sessions").then((m) => ({ default: m.SessionsView })));
const ToolCallsView = React.lazy(() => import("@/views/ToolCalls").then((m) => ({ default: m.ToolCallsView })));
const SchedulerView = React.lazy(() => import("@/views/Scheduler").then((m) => ({ default: m.SchedulerView })));
const UsageView = React.lazy(() => import("@/views/Usage").then((m) => ({ default: m.UsageView })));

const SIDEBAR_KEY = "lg_sidebar_collapsed";

interface NavItem {
  id: ViewId;
  icon: React.ComponentType;
}

const NAV: ReadonlyArray<{ group: "use" | "observe" | "infra"; items: ReadonlyArray<NavItem> }> = [
  {
    group: "use",
    items: [{ id: "chat", icon: BotMessageSquare }, { id: "accounts", icon: UsersRound }],
  },
  {
    group: "observe",
    items: [
      { id: "overview", icon: LayoutDashboard },
      { id: "live", icon: MessagesSquare },
      { id: "host", icon: Server },
      { id: "usage", icon: CircleDollarSign },
      { id: "scheduler", icon: Timer },
      { id: "tools", icon: Wrench },
      { id: "catalog", icon: Library },
      { id: "context", icon: ScrollText },
      { id: "cache", icon: Gauge },
    ],
  },
  {
    group: "infra",
    items: [
      { id: "providers", icon: Network },
      { id: "routing", icon: Route },
      { id: "connect", icon: PlugZap },
      { id: "updates", icon: RefreshCw },
      { id: "optimization", icon: SlidersHorizontal },
      { id: "sessions", icon: Layers },
      { id: "recovery", icon: History },
    ],
  },
];

export function App(): React.JSX.Element {
  const { client, snapshot, connectionState, lastError, lowCacheRecords, toolCalls } = useGateway();
  const { m } = useI18n();
  const access = useWebAccess();
  const { view, arg, navigate } = useHashRoute();
  const [quickAccounts, setQuickAccounts] = useState(false);
  const localAccounts = Boolean(client.accounts && !access);
  useEffect(() => {
    if (!localAccounts) {
      setQuickAccounts(false);
      return;
    }
    const shortcut = (ev: KeyboardEvent) => {
      if (ev.defaultPrevented || ev.isComposing || ev.altKey || ev.shiftKey || !(ev.metaKey || ev.ctrlKey)
        || ev.key.toLowerCase() !== "k" || document.querySelector('[role="dialog"]')
        || (ev.target instanceof HTMLElement && (ev.target.isContentEditable
          || ev.target.closest("input,textarea,select,.xterm")))) return;
      ev.preventDefault();
      setQuickAccounts(true);
    };
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, [localAccounts]);
  const [loads, setLoads] = useState(0);
  const page = view === "chat" && arg === "assistant" ? "assistant" : view;
  const busy = loads > 0 || (!snapshot && !lastError);
  // Models and Proxies share the Providers nav item and title.
  const inProviders = isProviderView(view);
  const title = view === "chat" && arg === "assistant" ? m.chat.assistant : m.shell.views[inProviders ? "providers" : view];
  const [collapsed, setCollapsed] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(SIDEBAR_KEY) === "1";
    } catch {
      return false;
    }
  });
  const [drawer, setDrawer] = useState(false);
  const [connectionOpen, setConnectionOpen] = useState(false);
  const [probeOpen, setProbeOpen] = useState(false);
  const [probeProtocol, setProbeProtocol] = useState<ProbeProtocol>("openai_responses");
  const probing = useRunningProbes();
  const chatRunning = useChatRunningCount();

  const acp = snapshot?.acp_process;
  const providers = snapshot?.providers ?? [];
  const activeProvider = providers.find((p) => p.active) ?? null;
  const optMode = snapshot?.optimization_mode ?? "optimized";

  useEffect(() => {
    setDrawer(false);
    window.scrollTo({ top: 0 });
  }, [view]);

  useEffect(() => {
    document.title = `${title} · Liftgate`;
  }, [title]);

  const toggleCollapsed = (): void => {
    setCollapsed((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(SIDEBAR_KEY, next ? "1" : "0");
      } catch {
        // The preference simply does not persist when storage is unavailable.
      }
      return next;
    });
  };


  const stderrLines = acp?.recent_stderr.length ?? 0;
  const activeCount = snapshot?.active_tasks.length ?? 0;
  // Conversations with a turn running now (side tasks such as titles are not conversations).
  const liveCount = new Set(
    (snapshot?.active_tasks ?? []).filter((t) => !t.auxiliary_task).map(conversationKey),
  ).size;
  const toolFailures = toolCalls.filter(isFailure).length;
  const counts: Partial<Record<ViewId, { text: string; tone?: "live" | "err"; title?: string }>> = {
    chat: chatRunning > 0 ? { text: String(chatRunning), tone: "live" } : undefined,
    overview: activeCount > 0 ? { text: String(activeCount), tone: "live" } : undefined,
    live: liveCount > 0 ? { text: String(liveCount), tone: "live" } : undefined,
    usage: snapshot?.usage?.calls ? { text: String(snapshot.usage.calls) } : undefined,
    // Failures outrank volume: a red count is the cue to open the call stream.
    tools: !snapshot?.tool_call_telemetry
      ? undefined
      : toolFailures > 0
        ? { text: String(toolFailures), tone: "err", title: m.shell.toolFailuresBadge(toolFailures) }
        : { text: String(snapshot.tool_call_telemetry.stored_records) },
    context: snapshot?.context_capture?.enabled ? { text: m.shell.capturing, tone: "live" } : undefined,
    cache: {
      text: String(snapshot?.cache_telemetry?.stored_low_cache_count ?? lowCacheRecords.length),
    },
    // agy's stderr lines outrank the pool size: a red count is the cue to read them there.
    sessions:
      stderrLines > 0
        ? { text: String(stderrLines), tone: "err", title: m.infra.sessions.stderr(stderrLines) }
        : { text: String(snapshot?.session_pool.sessions.length ?? 0) },
    // Running probes (the Models tab's), else how many instances are ready.
    providers:
      probing > 0
        ? { text: String(probing), tone: "live", title: m.shell.probeRun.runningCount(probing) }
        : providers.length > 0
          ? {
              text: String(providers.filter((p) => providerReadiness(p) === "ready").length),
              title: providers.map((p) => `${p.id}: ${providerReadiness(p)}`).join("\n"),
            }
          : undefined,
  };

  // One status, worst news first: no stream, then a dead ACP process (only when the default
  // provider runs on `agy`; HTTP-only setups never start one), then live.
  const st = m.shell.status;
  const status: { tone: "ok" | "warn" | "err"; label: string; title: string } = client.demo
    ? { tone: "ok", label: st.demo, title: st.demoTitle }
    : connectionState !== "live" && connectionState !== "polling"
      ? {
          tone: lastError ? "err" : "warn",
          label: connectionState === "connecting" ? st.connecting : st.reconnecting,
          title: st.connectingTitle,
        }
      : acp && !acp.connected && !acp.standby && (activeProvider === null || activeProvider.driver === "agy_acp")
        ? { tone: "err", label: st.acpDown, title: st.acpDownTitle }
        : connectionState === "polling"
          ? { tone: "ok", label: st.polling, title: st.pollingTitle }
          : { tone: "ok", label: st.live, title: st.liveTitle };

  return (
    <div className="lg-shell" data-collapsed={collapsed} data-drawer={drawer}>
      <div className="lg-scrim" aria-hidden="true" onClick={() => setDrawer(false)} />

      <aside className="lg-side" aria-label={m.shell.navAria}>
        <div className="lg-brand">
          <LiftgateMark size={26} />
          <div className="lg-brand-text min-w-0">
            <div className="text-[14px] font-semibold leading-tight text-fg">Liftgate</div>
            <div className="lg-num text-[11px] leading-tight text-fg-4">
              {snapshot ? `v${snapshot.gateway_version}` : m.shell.brandSub}
            </div>
          </div>
        </div>

        <nav className="lg-nav">
          {NAV.map((group) => (
            <div className="lg-nav-group" key={group.group}>
              <div className="lg-nav-label">{m.shell.groups[group.group]}</div>
              {group.items.map((item) => {
                if (item.id === "host" && client.demo) return null;
                if (item.id === "accounts" && !localAccounts) return null;
                const Icon = item.icon;
                const count = counts[item.id];
                const label = m.shell.views[item.id];
                return (
                  <button
                    key={item.id}
                    type="button"
                    className="lg-nav-item"
                    aria-current={view === item.id || (item.id === "providers" && inProviders) ? "page" : undefined}
                    title={collapsed ? label : count?.title}
                    onClick={() => navigate(item.id)}
                  >
                    <Icon />
                    <span className="lg-nav-text">{label}</span>
                    {count && (
                      <span className="lg-nav-count" data-tone={count.tone}>
                        {count.text}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          ))}
        </nav>

      </aside>

      <div className="min-w-0">
        <header className="lg-top">
          <span key={page} className="lg-route-progress" data-pending={busy} aria-hidden="true" />
          <Button
            variant="ghost"
            icon
            className="min-[901px]:hidden"
            aria-label={m.shell.openNav}
            onClick={() => setDrawer(true)}
          >
            <Menu />
          </Button>
          <Button
            variant="ghost"
            icon
            className="max-[900px]:hidden"
            aria-label={collapsed ? m.shell.expandSidebar : m.shell.collapseSidebar}
            title={collapsed ? m.shell.expandSidebar : m.shell.collapseSidebar}
            onClick={toggleCollapsed}
          >
            {collapsed ? <PanelLeftOpen /> : <PanelLeftClose />}
          </Button>
          <h1 className="m-0 truncate text-[15px] font-semibold text-fg">{title}</h1>

          <div className="ml-auto flex items-center gap-1.5">
            <span
              className="mr-1 flex items-center gap-1.5 whitespace-nowrap text-[12px] text-fg-3"
              title={status.title}
            >
              <Dot tone={status.tone} live={status.tone !== "ok"} />
              <span className="max-sm:hidden">{status.label}</span>
            </span>
            {activeProvider && (
              <button
                type="button"
                className="lg-provider-chip max-md:hidden"
                data-mode={optMode}
                aria-current={inProviders ? "page" : undefined}
                title={m.shell.providerChip(activeProvider.id, m.shell.optShort[optMode])}
                onClick={() => navigate("providers")}
              >
                <span
                  className="lg-swatch"
                  style={{ background: providerMeta(activeProvider.id).color }}
                  aria-hidden="true"
                />
                <span className="lg-num">{activeProvider.id}</span>
                <span className="lg-provider-chip-mode">{m.shell.optShort[optMode]}</span>
              </button>
            )}
            <Button aria-label={m.shell.probe} onClick={() => setProbeOpen(true)}>
              <Play />
              <span className="max-sm:hidden">{m.shell.probe}</span>
            </Button>
            <Button aria-label={access ? m.access.devices : m.shell.connectionSettings} onClick={() => setConnectionOpen(true)}>
              <Settings2 />
              <span className="max-sm:hidden">{access ? m.access.devices : m.shell.connection}</span>
            </Button>
            <LocaleToggle />
            <ThemeToggle />
          </div>
        </header>

        <main className="lg-main" data-view={view} aria-busy={busy}>
          {client.demo && (
            <Note tone="accent" icon={<FlaskConical />}>
              {m.shell.demoNote(<code>?demo</code>)}
            </Note>
          )}
          {lastError && !client.demo && (
            <Note tone="err" icon={<CircleAlert />}>
              {m.shell.unreachable(<code>{lastError}</code>, <code>lg start</code>)}
            </Note>
          )}

          <PageLoads value={setLoads}>
            <React.Suspense key={page} fallback={<PageSkeleton />}>
              {inProviders && <ProviderTabs view={view} arg={arg} navigate={navigate} />}
              {view === "accounts" && (
                <AccountsView page quick={quickAccounts} setQuick={setQuickAccounts} navigate={navigate} />
              )}
              {view === "chat" && arg !== "assistant" && <ChatView key={arg?.startsWith("instance:") ? arg : "chat"} arg={arg} navigate={navigate} />}
              {view === "host" && <HostView />}
              {view === "overview" && <OverviewView arg={arg} navigate={navigate} />}
              {view === "live" && <LiveView arg={arg} navigate={navigate} />}
              {view === "scheduler" && <SchedulerView key={arg} arg={arg} navigate={navigate} />}
              {view === "usage" && <UsageView arg={arg} navigate={navigate} />}
              {view === "tools" && <ToolCallsView arg={arg} navigate={navigate} />}
              {view === "catalog" && <CatalogView arg={arg} navigate={navigate} />}
              {view === "context" && <ContextView arg={arg} navigate={navigate} />}
              {view === "cache" && <CacheView arg={arg} navigate={navigate} />}
              {view === "updates" && <UpdatesView onOpenScheduler={() => navigate("scheduler", "auto-update")} />}
              {view === "recovery" && <RecoveryView arg={arg} navigate={navigate} />}
              {view === "sessions" && <SessionsView arg={arg} navigate={navigate} />}
              {view === "models" && <ModelsView arg={arg} navigate={navigate} />}
              {view === "proxies" && <ProxiesView />}
              {view === "routing" && <RoutingView />}
              {view === "connect" && (
                <ConnectView
                  arg={arg}
                  navigate={navigate}
                  onProbeChat={() => {
                    setProbeProtocol("openai_chat_completions");
                    setProbeOpen(true);
                  }}
                />
              )}
              {view === "optimization" && <OptimizationView />}
              {view === "providers" && (
                <ProvidersView
                  selectedId={arg}
                  open={(id) => navigate("providers", id)}
                  close={() => navigate("providers")}
                  openTask={(taskId) => navigate("overview", taskId)}
                />
              )}
            </React.Suspense>
          </PageLoads>
          {view !== "accounts" && quickAccounts && localAccounts && (
            <React.Suspense fallback={null}>
              <AccountsView page={false} quick setQuick={setQuickAccounts} navigate={navigate} />
            </React.Suspense>
          )}
          {!access && <Assistant key={client.demo ? "demo" : client.origin} view={view} arg={arg} navigate={navigate} />}
        </main>
      </div>

      {access
        ? <DevicesModal open={connectionOpen} onOpenChange={setConnectionOpen} />
        : <ConnectionModal open={connectionOpen} onOpenChange={setConnectionOpen} />}
      <ProbeModal
        key={chatGatewayOf(client)}
        open={probeOpen}
        onOpenChange={setProbeOpen}
        protocol={probeProtocol}
        onProtocolChange={setProbeProtocol}
        onOpenTask={(taskId) => {
          setProbeOpen(false);
          navigate("overview", taskId);
        }}
      />
    </div>
  );
}
