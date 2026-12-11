import type * as React from "react";
import { useMemo, useState } from "react";
import { ArrowRight, CheckCircle2, KeyRound, RefreshCw, Search, Sparkles, Terminal } from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { Button, Pill } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type {
  LoginMethodKind,
  PiAuthCategory,
  PiAuthProviderEntry,
  PiOmpRuntimeDiagnostics,
} from "@/types/telemetry";

type FilterTab = "featured" | PiAuthCategory | "all";

/** Fallback seed so the picker renders immediately while `/api/telemetry/providers/pi-catalog` loads. */
export const FALLBACK_PI_PROVIDERS: readonly PiAuthProviderEntry[] = [
  {
    id: "google-ai-ultra",
    name: "Google AI Ultra plan",
    category: "subscription",
    featured: true,
    supports_oauth: true,
    supports_headless_code: false,
    supports_api_key: false,
    login_label: "Sign in with Google (AI Ultra)",
    hint: "Google OAuth PKCE + DPoP subscription access to Gemini 4 Carbon, Neon, Hydrogen and Gemini 3.5 Flash-Lite.",
    sample_models: ["gemini-4-carbon", "gemini-4-neon", "gemini-4-hydrogen", "gemini-3.5-flash-lite"],
  },
  {
    id: "openai-codex",
    name: "OpenAI Codex (ChatGPT Plus / Pro)",
    category: "subscription",
    featured: true,
    supports_oauth: true,
    supports_headless_code: true,
    supports_api_key: false,
    login_label: "Sign in with ChatGPT (Codex)",
    sample_models: ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6-luna"],
  },
  {
    id: "anthropic",
    name: "Anthropic (Claude Pro / Max or API Key)",
    category: "subscription",
    featured: true,
    supports_oauth: true,
    supports_headless_code: true,
    supports_api_key: true,
    login_label: "Sign in with Claude Pro / Max",
    sample_models: ["claude-opus-5-5", "claude-sonnet-5-5"],
  },
  {
    id: "github-copilot",
    name: "GitHub Copilot",
    category: "subscription",
    featured: true,
    supports_oauth: true,
    supports_headless_code: true,
    supports_api_key: true,
    login_label: "Sign in with GitHub Device Code",
    sample_models: ["claude-sonnet-4.5", "gpt-5.4"],
  },
];

export function defaultMethodForPiEntry(entry: PiAuthProviderEntry | undefined): LoginMethodKind {
  if (!entry) return "cli_oauth";
  if (entry.supports_oauth) return "cli_oauth";
  if (entry.supports_headless_code) return "cli_device_code";
  return "api_key";
}

function InstallCmdBox({ cmd }: { cmd: string }): React.JSX.Element {
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-lg border border-line bg-surface px-2.5 py-1.5">
      <Terminal className="size-3.5 shrink-0 text-fg-4" aria-hidden="true" />
      <code className="lg-num min-w-0 flex-1 overflow-x-auto whitespace-nowrap text-[11.5px] text-fg">
        {cmd}
      </code>
      <CopyButton value={cmd} title={cmd} />
    </div>
  );
}

export function PiProviderPicker({
  driver = "pi_rpc",
  providers,
  connectedProviders,
  piInstalled,
  runtime,
  selectedId,
  method,
  onSelectProvider,
  onChangeMethod,
  onSwitchToOmp,
  onRecheck,
}: {
  driver?: "pi_rpc" | "omp_rpc";
  providers: readonly PiAuthProviderEntry[];
  connectedProviders: readonly string[];
  piInstalled: boolean;
  runtime?: PiOmpRuntimeDiagnostics | null;
  selectedId: string;
  method: LoginMethodKind;
  onSelectProvider: (id: string, defaultMethod: LoginMethodKind) => void;
  onChangeMethod: (method: LoginMethodKind) => void;
  onSwitchToOmp?: () => void;
  onRecheck?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.addInstance;
  const [tab, setTab] = useState<FilterTab>("featured");
  const [query, setQuery] = useState("");

  const list = providers.length > 0 ? providers : FALLBACK_PI_PROVIDERS;
  const connected = useMemo(() => new Set(connectedProviders), [connectedProviders]);
  const googleUltra = useMemo(() => list.find((p) => p.id === "google-ai-ultra"), [list]);
  const selectedEntry = useMemo(() => list.find((p) => p.id === selectedId), [list, selectedId]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return list.filter((entry) => {
      if (q) {
        return (
          entry.id.toLowerCase().includes(q) ||
          entry.name.toLowerCase().includes(q) ||
          (entry.hint ?? "").toLowerCase().includes(q) ||
          entry.sample_models.some((sm) => sm.toLowerCase().includes(q))
        );
      }
      if (tab === "all") return true;
      if (tab === "featured") return entry.featured;
      return entry.category === tab;
    });
  }, [list, tab, query]);

  const availableMethods = useMemo(() => {
    if (!selectedEntry) return ["cli_oauth"] as LoginMethodKind[];
    const out: LoginMethodKind[] = [];
    if (selectedEntry.supports_oauth) out.push("cli_oauth");
    if (selectedEntry.supports_headless_code) out.push("cli_device_code");
    if (selectedEntry.supports_api_key) out.push("api_key");
    return out.length > 0 ? out : (["cli_oauth"] as LoginMethodKind[]);
  }, [selectedEntry]);

  const tabs: readonly FilterTab[] = ["featured", "subscription", "token_plan", "platform_api", "cloud", "all"];

  return (
    <div className="flex flex-col gap-3">
      {!piInstalled && (
        <div className="flex flex-col gap-2.5 rounded-xl border border-warn/40 bg-warn-soft/40 p-3.5 text-[12px] text-fg-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="font-semibold text-fg">
              {driver === "omp_rpc"
                ? t.setupCard.ompMissingTitle
                : runtime?.pi_outdated && runtime.pi_version
                  ? t.setupCard.piOutdatedTitle(runtime.pi_version, runtime.min_pi_version ?? "1.9.0")
                  : t.setupCard.piMissingTitle}
            </span>
            {onRecheck && (
              <Button type="button" size="sm" variant="ghost" onClick={onRecheck}>
                <RefreshCw className="size-3.5" />
                {t.setupCard.recheck}
              </Button>
            )}
          </div>

          {driver === "pi_rpc" && runtime && !runtime.node_meets_minimum ? (
            <>
              <p className="m-0 text-warn">
                {t.setupCard.piNodeTooOld(runtime.node_version ?? null, runtime.min_node_version)}
              </p>
              <div className="flex flex-col gap-2 rounded-lg border border-accent-solid/35 bg-accent-soft/35 p-2.5">
                <p className="m-0 font-medium text-fg">
                  {runtime.omp_installed ? t.setupCard.recommendOmpInstalled : t.setupCard.recommendOmpInstall}
                </p>
                {!runtime.omp_installed && <InstallCmdBox cmd={runtime.omp_install_command} />}
                {onSwitchToOmp && (
                  <div>
                    <Button type="button" size="sm" variant="primary" onClick={onSwitchToOmp}>
                      <Sparkles className="size-3.5" />
                      {t.setupCard.switchToOmp}
                      <ArrowRight className="size-3.5" />
                    </Button>
                  </div>
                )}
              </div>
              <div className="flex flex-col gap-1.5">
                <span className="text-[11.5px] text-fg-3">
                  {t.setupCard.upgradeNodeAndInstallPi(runtime.min_node_version)}
                </span>
                <InstallCmdBox cmd={`${runtime.node_upgrade_command} && ${runtime.pi_install_command}`} />
              </div>
            </>
          ) : driver === "pi_rpc" ? (
            <div className="flex flex-col gap-1.5">
              <span>{t.setupCard.installPiCmdLabel}</span>
              <InstallCmdBox
                cmd={runtime?.pi_install_command ?? "npm install -g @earendil-works/pi-coding-agent"}
              />
              {runtime?.pi_alt_install_command && (
                <>
                  <span className="text-[11.5px] text-fg-3">{t.setupCard.altCmdLabel}</span>
                  <InstallCmdBox cmd={runtime.pi_alt_install_command} />
                </>
              )}
            </div>
          ) : (
            <div className="flex flex-col gap-1.5">
              <span>{t.setupCard.installOmpCmdLabel}</span>
              <InstallCmdBox
                cmd={runtime?.omp_install_command ?? "curl -fsSL https://omp.sh/install | sh"}
              />
              <span className="text-[11.5px] text-fg-3">{t.setupCard.altCmdLabel}</span>
              <InstallCmdBox
                cmd={runtime?.omp_alt_install_command ?? "bun install -g @oh-my-pi/pi-coding-agent"}
              />
            </div>
          )}
        </div>
      )}

      {/* Hero Featured Card: Google AI Ultra */}
      {googleUltra && !query.trim() && (
        <button
          type="button"
          aria-pressed={selectedId === googleUltra.id}
          onClick={() => onSelectProvider(googleUltra.id, defaultMethodForPiEntry(googleUltra))}
          className={cn(
            "flex flex-col gap-1.5 rounded-xl border p-3.5 text-left transition-all",
            selectedId === googleUltra.id
              ? "border-accent-solid bg-accent-soft/60 ring-2 ring-accent-solid/25"
              : "border-line-strong bg-surface hover:border-accent-solid/60",
          )}
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="inline-flex items-center gap-2 text-[13.5px] font-semibold text-fg">
              <Sparkles className="size-4 text-accent" />
              {googleUltra.name}
              <code className="lg-num rounded bg-sunken px-1.5 py-0.5 text-[11px] font-normal text-fg-3">
                google-ai-ultra
              </code>
            </span>
            <div className="flex items-center gap-1.5">
              {connected.has(googleUltra.id) && (
                <Pill tone="ok" icon={<CheckCircle2 className="size-3" />}>
                  {t.piConnectedBadge}
                </Pill>
              )}
              <Pill tone="accent">{t.piFeaturedBadge}</Pill>
            </div>
          </div>
          {googleUltra.hint && <p className="m-0 text-[12px] text-fg-2">{googleUltra.hint}</p>}
          <div className="mt-0.5 flex flex-wrap gap-1.5">
            {googleUltra.sample_models.map((mod) => (
              <code
                key={mod}
                className="lg-num rounded-md border border-line bg-surface px-1.5 py-0.5 text-[11px] text-fg-2"
              >
                {mod}
              </code>
            ))}
          </div>
        </button>
      )}

      {/* Search & Category Tabs */}
      <div className="flex flex-col gap-2">
        <div className="relative">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-fg-4" />
          <input
            type="search"
            value={query}
            aria-label={t.piSearchLabel}
            placeholder={t.piSearchPlaceholder}
            onChange={(ev) => setQuery(ev.target.value)}
            className="lg-input w-full pl-8 text-[12.5px]"
          />
        </div>
        {!query.trim() && (
          <div className="flex flex-wrap gap-1">
            {tabs.map((k) => (
              <button
                key={k}
                type="button"
                aria-pressed={tab === k}
                onClick={() => setTab(k)}
                className={cn(
                  "rounded-lg border px-2.5 py-1 text-[11.5px] font-medium transition-colors",
                  tab === k
                    ? "border-accent-solid bg-accent-soft text-accent"
                    : "border-line bg-surface text-fg-3 hover:text-fg",
                )}
              >
                {t.piCategories[k]}
              </button>
            ))}
          </div>
        )}
      </div>

      {/* Scrollable Provider Grid */}
      <div className="grid max-h-[210px] grid-cols-1 gap-1.5 overflow-y-auto pr-1 sm:grid-cols-2">
        {filtered
          .filter((p) => query.trim() || p.id !== "google-ai-ultra")
          .map((entry) => {
            const active = selectedId === entry.id;
            const isConn = connected.has(entry.id);
            return (
              <button
                key={entry.id}
                type="button"
                aria-pressed={active}
                onClick={() => onSelectProvider(entry.id, defaultMethodForPiEntry(entry))}
                className={cn(
                  "flex min-w-0 flex-col gap-0.5 rounded-lg border px-3 py-2 text-left transition-colors",
                  active
                    ? "border-accent-solid bg-accent-soft/50 ring-1 ring-accent-solid/30"
                    : "border-line bg-surface hover:border-line-strong",
                )}
              >
                <div className="flex items-center justify-between gap-1.5">
                  <span className="truncate text-[12.5px] font-medium text-fg">{entry.name}</span>
                  {isConn && (
                    <CheckCircle2 className="size-3.5 shrink-0 text-ok" aria-label={t.piConnectedBadge} />
                  )}
                </div>
                <div className="flex items-center gap-1.5 text-[11px] text-fg-3">
                  <code className="lg-num truncate">{entry.id}</code>
                  <span>·</span>
                  <span className="truncate">
                    {entry.supports_oauth
                      ? t.piMethodKinds.oauth
                      : entry.supports_headless_code
                        ? t.piMethodKinds.device
                        : t.piMethodKinds.key}
                  </span>
                </div>
              </button>
            );
          })}
      </div>

      {/* Method Selector when the chosen Pi provider supports multiple methods (e.g. Browser OAuth vs Device Code vs API Key) */}
      {availableMethods.length > 1 && (
        <div className="flex flex-col gap-1.5 rounded-lg border border-line bg-sunken/40 p-2.5">
          <span className="inline-flex items-center gap-1.5 text-[11.5px] font-medium text-fg-2">
            <KeyRound className="size-3.5 text-fg-3" />
            {t.methodLabel}
          </span>
          <div className="flex flex-wrap gap-1.5">
            {availableMethods.map((mk) => (
              <button
                key={mk}
                type="button"
                aria-pressed={method === mk}
                onClick={() => onChangeMethod(mk)}
                className={cn(
                  "rounded-md border px-2.5 py-1 text-[12px] font-medium transition-colors",
                  method === mk
                    ? "border-accent-solid bg-accent-soft text-accent"
                    : "border-line bg-surface text-fg-2 hover:border-line-strong",
                )}
              >
                {mk === "cli_oauth"
                  ? t.methods.cli_oauth
                  : mk === "cli_device_code"
                    ? t.methods.cli_device_code
                    : t.methods.api_key}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
