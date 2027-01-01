import { useCallback, useEffect, useState } from "react";

export const VIEW_IDS = [
  "overview",
  "host",
  "live",
  "chat",
  "accounts",
  "usage",
  "scheduler",
  "tools",
  "catalog",
  "context",
  "cache",
  "sessions",
  "recovery",
  "updates",
  "models",
  "providers",
  "proxies",
  "routing",
  "connect",
  "optimization",
] as const;

export type ViewId = (typeof VIEW_IDS)[number];

export interface Route {
  view: ViewId;
  /** Optional selection carried in the URL, e.g. a session id for the catalog. */
  arg: string | null;
}

/**
 * Views merged into another one, so links to them still land: the view each now lives in, and
 * whether it keeps the old argument (the Agents view's tab is the Connect view's agent tab). A
 * bare link to the Agents view opens its default tab, so Connect scrolls to that section.
 */
const MOVED: ReadonlyMap<string, { view: ViewId; keepArg: boolean; defaultArg?: string }> = new Map([
  ["agents", { view: "connect", keepArg: true, defaultArg: "connect" }],
  ["launchers", { view: "connect", keepArg: false }],
  ["diagnostics", { view: "connect", keepArg: false, defaultArg: "check" }],
]);

function hashOf(view: ViewId, arg?: string | null): string {
  return `#/${view}${arg ? `/${encodeURIComponent(arg)}` : ""}`;
}

/** The route a hash names, and the hash to show instead when it names a view that moved. */
function parseHash(hash: string): Route & { canonical: string | null } {
  const match = /^#\/([a-z]+)(?:\/(.+))?$/.exec(hash);
  const name = match?.[1];
  const moved = name === undefined ? undefined : MOVED.get(name);
  const view = moved?.view ?? VIEW_IDS.find((id) => id === name) ?? "overview";
  const rawArg = (moved && !moved.keepArg ? undefined : match?.[2]) ?? moved?.defaultArg;
  let arg: string | null = null;
  if (rawArg) {
    try {
      arg = decodeURIComponent(rawArg);
    } catch {
      arg = rawArg;
    }
  }
  return { view, arg, canonical: moved ? hashOf(view, arg) : null };
}

/** Reads the current hash, rewriting a moved view's hash in place (no new history entry). */
function readRoute(): Route {
  const { view, arg, canonical } = parseHash(window.location.hash);
  if (canonical !== null) window.history.replaceState(null, "", canonical);
  return { view, arg };
}

/** Hash routing keeps every view linkable while the gateway serves a single static page. */
export function useHashRoute(): Route & { navigate: (view: ViewId, arg?: string | null) => void } {
  const [route, setRoute] = useState<Route>(readRoute);

  useEffect(() => {
    const onChange = (): void => setRoute(readRoute());
    window.addEventListener("hashchange", onChange);
    return () => window.removeEventListener("hashchange", onChange);
  }, []);

  const navigate = useCallback((view: ViewId, arg?: string | null) => {
    const next = hashOf(view, arg);
    if (window.location.hash === next) return;
    window.location.hash = next;
  }, []);

  return { ...route, navigate };
}
