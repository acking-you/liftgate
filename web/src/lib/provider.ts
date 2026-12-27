import type { ProviderDriverKind, ProviderReadiness, ProviderTelemetrySummary } from "@/types/telemetry";

export interface ProviderMeta {
  id: string;
  label: string;
  short: string;
  color: string;
}

const DRIVER_LABELS: Readonly<Record<string, string>> = {
  agy_acp: "Antigravity ACP",
  openai_responses: "OpenAI Responses",
  anthropic_messages: "Anthropic Messages",
  google_gemini: "Google Gemini",
  codex_app_server: "Codex App-Server",
  grok_acp: "Grok ACP",
  claude_code: "Claude Code (TUI)",
  codebuddy_acp: "CodeBuddy Code ACP",
  grok_bot: "Grok Bot",
  gemini_app: "Gemini App",
  pi_rpc: "Pi Agent",
  omp_rpc: "Oh My Pi",
};

const CANONICAL_DRIVER_ORDER: readonly string[] = [
  "agy_acp",
  "openai_responses",
  "anthropic_messages",
  "google_gemini",
  "codex_app_server",
  "grok_acp",
  "claude_code",
  "codebuddy_acp",
  "grok_bot",
  "gemini_app",
  "pi_rpc",
  "omp_rpc",
];

const BUILTIN_IDS: ReadonlySet<string> = new Set([
  "agy",
  "openai",
  "anthropic",
  "gemini",
  "codex-app-server",
  "claude-code",
  "grok-acp",
  "grok-bot",
  "gemini-app",
  "pi",
  "omp",
]);

export function driverLabel(driver: ProviderDriverKind): string {
  return DRIVER_LABELS[driver] ?? driver;
}

/** Hosts of each API vendor's own endpoint; any other host serves a compatible API. Codex is the one CLI that can use another. */
const VENDOR_HOSTS: Readonly<Record<string, RegExp>> = {
  openai_responses: /(^|\.)openai\.com$/,
  codex_app_server: /^(api\.openai|chatgpt)\.com$/,
  anthropic_messages: /(^|\.)anthropic\.com$/,
  google_gemini: /(^|\.)googleapis\.com$/,
};

/** The host of an endpoint URL, or `null` when there is none or it does not parse. */
export function endpointHost(endpoint: string | null | undefined): string | null {
  if (!endpoint) return null;
  try {
    return new URL(endpoint).hostname || null;
  } catch {
    return null;
  }
}

/**
 * Whether an API provider or Codex talks to its vendor's own endpoint; no endpoint means the
 * driver's default, which is. `false` for a driver without a vendor endpoint (any other local CLI,
 * or one this build does not know).
 */
export function usesVendorEndpoint(p: { driver: ProviderDriverKind; endpoint?: string | null }): boolean {
  const hosts = VENDOR_HOSTS[p.driver];
  if (!hosts) return false;
  if (!p.endpoint) return true;
  const host = endpointHost(p.endpoint);
  return host !== null && hosts.test(host);
}

/** The server a Codex instance uses instead of OpenAI's, or "". It takes a key only: a ChatGPT sign-in is for OpenAI alone. */
export function codexServer(p: { driver: ProviderDriverKind; endpoint?: string | null }): string {
  const endpoint = p.driver === "codex_app_server" ? (p.endpoint ?? "").trim() : "";
  return usesVendorEndpoint({ driver: p.driver, endpoint }) ? "" : endpoint;
}

const KNOWN_PROVIDERS: Readonly<Record<string, ProviderMeta>> = {
  agy: { id: "agy", label: "Antigravity (agy)", short: "agy", color: "#06b6d4" },
  openai: { id: "openai", label: "OpenAI Platform", short: "openai", color: "#10b981" },
  anthropic: { id: "anthropic", label: "Anthropic Platform", short: "anthropic", color: "#d97706" },
  gemini: { id: "gemini", label: "Google Gemini API", short: "gemini", color: "#3b82f6" },
  "codex-app-server": { id: "codex-app-server", label: "Codex App-Server", short: "codex", color: "#14b8a6" },
  "claude-code": { id: "claude-code", label: "Claude Code", short: "cc", color: "#c6613f" },
  "grok-acp": { id: "grok-acp", label: "Grok ACP", short: "grok", color: "#8b5cf6" },
  "grok-bot": { id: "grok-bot", label: "Grok Bot", short: "grok-bot", color: "#6366f1" },
  "gemini-app": { id: "gemini-app", label: "Gemini App", short: "gemini-app", color: "#3b82f6" },
  pi: { id: "pi", label: "Pi Coding Agent", short: "pi", color: "#4f46e5" },
  omp: { id: "omp", label: "Oh My Pi (omp)", short: "omp", color: "#06b6d4" },
};

const PROVIDER_ORDER = ["agy", "openai", "anthropic", "gemini", "gemini-app", "codex-app-server", "claude-code", "grok-acp", "grok-bot", "omp", "pi"];

/** Fallback swatches for custom providers, picked deterministically from the id. */
const CUSTOM_COLORS = ["#64748b", "#e11d48", "#0ea5e9", "#a855f7", "#84cc16", "#f97316"];

function hashIndex(id: string, modulo: number): number {
  let h = 0;
  for (let i = 0; i < id.length; i += 1) h = (h * 31 + id.charCodeAt(i)) >>> 0;
  return h % modulo;
}

export function providerMeta(id: string | null | undefined): ProviderMeta {
  const clean = (id ?? "agy").trim().toLowerCase() || "agy";
  const known = KNOWN_PROVIDERS[clean];
  if (known) return known;
  return {
    id: clean,
    label: clean,
    short: clean,
    color: CUSTOM_COLORS[hashIndex(clean, CUSTOM_COLORS.length)] ?? "#64748b",
  };
}

export function sortProviderIds(ids: readonly string[]): string[] {
  return [...ids].sort((a, b) => {
    const ia = PROVIDER_ORDER.indexOf(a);
    const ib = PROVIDER_ORDER.indexOf(b);
    if (ia !== -1 && ib !== -1) return ia - ib;
    if (ia !== -1) return -1;
    if (ib !== -1) return 1;
    return a.localeCompare(b);
  });
}

/** Built-in profiles can be reset to their defaults but never removed. */
export function isBuiltinProvider(p: Pick<ProviderTelemetrySummary, "id" | "is_builtin" | "builtin">): boolean {
  return p.is_builtin ?? p.builtin ?? BUILTIN_IDS.has(p.id);
}

export function sortProviders(providers: readonly ProviderTelemetrySummary[]): ProviderTelemetrySummary[] {
  return [...providers].sort((a, b) => {
    const da = CANONICAL_DRIVER_ORDER.indexOf(a.driver);
    const db = CANONICAL_DRIVER_ORDER.indexOf(b.driver);
    if (da !== -1 && db !== -1 && da !== db) return da - db;
    if (da !== -1 && db === -1) return -1;
    if (da === -1 && db !== -1) return 1;
    if (da === -1 && db === -1 && a.driver !== b.driver) return a.driver.localeCompare(b.driver);

    const aBuiltin = isBuiltinProvider(a);
    const bBuiltin = isBuiltinProvider(b);
    if (aBuiltin !== bBuiltin) return aBuiltin ? -1 : 1;
    if (a.active !== b.active) return a.active ? -1 : 1;
    return a.id.localeCompare(b.id);
  });
}

/** Readiness reported by the gateway, derived for gateways that predate the `status` field. */
export function providerReadiness(
  p: Pick<ProviderTelemetrySummary, "status" | "enabled" | "auth_configured">,
): ProviderReadiness {
  if (p.status) return p.status;
  if (!p.enabled) return "disabled";
  return p.auth_configured ? "ready" : "missing_credentials";
}

export function isStatefulProvider(p: ProviderTelemetrySummary): boolean {
  return p.family === "stateful_session";
}

/** Provider IDs: lowercase letters, digits, `-` and `_`, starting with a letter or digit. */
export const PROVIDER_ID_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/;

/**
 * The terminal command that signs an instance in: the CLI's own login for agy and for Codex
 * without a key, Grok Bot's Cursor sign-in unless it reads a variable, otherwise a hidden key
 * prompt. Codex `--cli` opts out of API-key auth and can clear a stored key, so only CLI logins
 * get it.
 */
export function providerLoginCommand(p: Pick<ProviderTelemetrySummary, "driver" | "id" | "auth_source" | "endpoint">): string {
  return loginCommand(p.id, p.driver, opensLoginTerminal(p));
}

/** Drivers that sign in through their CLI (Grok Bot: in the browser) when no key is given. */
const CLI_LOGIN_DRIVERS: ReadonlySet<string> = new Set(["codex_app_server", "grok_acp", "claude_code", "codebuddy_acp", "grok_bot"]);

/** `lg provider login <id>`, with `--cli` for a Codex, Grok, CodeBuddy or Grok Bot instance that signs in without a key. */
export function loginCommand(id: string, driver: ProviderDriverKind, withoutKey: boolean): string {
  if (driver === "pi_rpc") return `lg provider login ${id} --pi-provider <provider>`;
  if (driver === "omp_rpc") return `lg provider login ${id} --omp-provider <provider>`;
  const cliLogin = CLI_LOGIN_DRIVERS.has(driver) && withoutKey;
  return `lg provider login ${id}${cliLogin ? " --cli" : ""}`;
}

/**
 * The `lg provider login` that does what a dashboard sign-in was asked to (the method, Pi's
 * provider, the variable), for the gateway host when the page cannot run it.
 */
export function signInCommand({
  id,
  driver,
  isNew,
  method,
  upstream,
  envVar,
}: {
  id: string;
  driver: ProviderDriverKind;
  isNew: boolean;
  method: string;
  upstream?: string;
  envVar?: string;
}): string {
  const parts = ["lg provider login", id];
  if (isNew) parts.push("--driver", driver);
  if (driver === "pi_rpc" || driver === "omp_rpc") {
    parts.push(driver === "omp_rpc" ? "--omp-provider" : "--pi-provider", upstream || "<provider>");
    if (method === "api_key") parts.push("--pi-api-key");
    else if (method === "cli_device_code") parts.push("--no-browser");
  } else if (method === "env_var") {
    parts.push("--env", envVar || "<VAR>");
  } else if (method === "cli_oauth" || method === "cli_device_code") {
    if (CLI_LOGIN_DRIVERS.has(driver)) parts.push("--cli");
    if (driver === "codebuddy_acp" && upstream && upstream !== "internal") {
      parts.push("--codebuddy-site", upstream);
    }
    if (method === "cli_device_code") parts.push("--no-browser");
  }
  return parts.join(" ");
}

/** Whether this kind of instance signs in through its CLI's own account flow (Grok Bot: Cursor sign-in). */
export function opensLoginTerminal(p: Pick<ProviderTelemetrySummary, "driver" | "auth_source" | "endpoint">): boolean {
  if (p.driver === "grok_bot") return !p.auth_source.startsWith("env:");
  return (
    p.driver === "agy_acp" ||
    p.driver === "pi_rpc" ||
    p.driver === "omp_rpc" ||
    (CLI_LOGIN_DRIVERS.has(p.driver) && p.auth_source === "cli/none" && !codexServer(p))
  );
}

/** Whether the dashboard can run this instance's sign-in itself, with no terminal. */
export function supportsWebSignIn(
  p: Pick<ProviderTelemetrySummary, "driver" | "auth_source" | "endpoint" | "family" | "native_login" | "web_login">,
): boolean {
  if (p.web_login !== undefined) return p.web_login;
  if (p.family === "stateless_http") return true;
  return p.native_login ?? opensLoginTerminal(p);
}

/** Whether instances of this driver work on a website, in a browser the dashboard connects. */
export const worksInBrowser = (driver: ProviderDriverKind | null): boolean => driver === "gemini_app";

/** How the gateway reaches an instance: a web chat, a session it keeps open, or an API. */
export function connectionKind(p: ProviderTelemetrySummary): "chat" | "stateful" | "http" {
  if (worksInBrowser(p.driver)) return "chat";
  return isStatefulProvider(p) ? "stateful" : "http";
}

/** How an instance signs in: its CLI's own login, a key, or nothing at all (a keyless endpoint). */
export function signInKind(p: Pick<ProviderTelemetrySummary, "driver" | "auth_source" | "endpoint" | "family">): "login" | "key" | null {
  if (opensLoginTerminal(p)) return "login";
  if (p.auth_source !== "cli/none" || codexServer(p)) return "key";
  return p.family === "stateful_session" ? "login" : null;
}

/** A dashboard served from a loopback address, where the gateway may open a terminal for it. */
export function isLoopbackPage(origin: string): boolean {
  return (
    typeof window !== "undefined" &&
    origin === window.location.origin &&
    window.location.protocol === "http:" &&
    /^(localhost|127(?:\.\d+){3}|\[::1\])$/.test(window.location.hostname)
  );
}
