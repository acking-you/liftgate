import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { WebSignIn } from "@/components/WebSignIn";
import { Button, Loading } from "@/components/ui";
import { useI18n } from "@/lib/i18n";

interface Browser {
  cli?: boolean;
  id: string;
  name: string;
  trusted: boolean;
  signed_in: number;
  expires: number;
}

type Session = { mode: "local" } | { mode: "remote"; current: Browser | null; devices: Browser[] };
type Action = "login" | "trust" | "revoke" | "logout";
type Fault = "unavailable" | "invalid" | "limited" | "blocked";

interface WebAccess {
  current: Browser;
  devices: Browser[];
  error: string | null;
  busy: boolean;
  change: (action: Action, data?: Record<string, unknown>) => void;
}
const AccessContext = createContext<WebAccess | null>(null);

export function useWebAccess(): WebAccess | null {
  return useContext(AccessContext);
}

async function request(action: Action | "session", data?: Record<string, unknown>): Promise<Session> {
  const response = await fetch(`/api/web/${action}`, {
    method: action === "session" ? "GET" : "POST",
    credentials: "same-origin",
    cache: "no-store",
    redirect: "error",
    headers: data ? { "Content-Type": "application/json" } : undefined,
    body: data ? JSON.stringify(data) : undefined,
    signal: AbortSignal.timeout(12000),
  });
  if (!response.ok) throw new Error(String(response.status));
  const status = (await response.json()) as Session;
  if (status.mode !== "local" && status.mode !== "remote") throw new Error();
  return status;
}

/** Before loading any telemetry, determine whether this origin needs a browser
 * session. Local HTTP gateways and the offline demo retain their original flow. */
export function WebAccessGate({ demo, children }: { demo: boolean; children: ReactNode }): React.JSX.Element {
  const t = useI18n().m.access;
  const [session, setSession] = useState<Session | null>(() =>
    demo || location.protocol === "http:" ? { mode: "local" } : null,
  );
  const [fault, setFault] = useState<Fault | null>(null);
  const [busy, setBusy] = useState(false);
  const revision = useRef(0);
  const pending = useRef(false);

  const refresh = useCallback(async (): Promise<void> => {
    if (pending.current) return;
    const stamp = ++revision.current;
    try {
      const result = await request("session");
      if (stamp !== revision.current) return;
      if (result.mode === "remote" && location.hash && !location.hash.startsWith("#/")) {
        history.replaceState(null, "", location.pathname + location.search);
      }
      setSession(result);
      setFault((error) => (error === "unavailable" ? null : error));
    } catch {
      if (stamp === revision.current) setFault("unavailable");
    }
  }, []);

  const current = session?.mode === "remote" ? session.current : null;
  useEffect(() => {
    if (session?.mode === "local") return;
    if (!session) void refresh();
    const visible = (): void => { if (!document.hidden) void refresh(); };
    document.addEventListener("visibilitychange", visible);
    window.addEventListener("pageshow", visible);
    window.addEventListener("online", visible);
    const interval = current ? window.setInterval(visible, 30000) : undefined;
    return () => {
      revision.current++;
      document.removeEventListener("visibilitychange", visible);
      window.removeEventListener("pageshow", visible);
      window.removeEventListener("online", visible);
      window.clearInterval(interval);
    };
  }, [session?.mode, current?.id, refresh]);

  useEffect(() => {
    if (!current) return;
    const expires = current.expires * 1000 - Date.now();
    // Only the server can expire a session. A fast client clock would
    // otherwise log out a valid browser on every refresh.
    if (expires <= 0 || expires > 2_147_483_647) return;
    const timer = window.setTimeout(() => void refresh(), expires);
    return () => window.clearTimeout(timer);
  }, [current?.id, current?.expires, refresh]);

  const change = async (action: Action, data?: Record<string, unknown>): Promise<void> => {
    if (pending.current) return;
    pending.current = true;
    revision.current++;
    setBusy(true);
    setFault(null);
    try {
      let result = await request(action, data);
      if (action === "login" || action === "trust") {
        // A rejected Secure cookie must not briefly mount the gateway.
        result = await request("session");
        if (result.mode !== "remote" || !result.current) setFault("blocked");
        else if (action === "login" && !location.hash) location.hash = "#/providers";
      }
      setSession(result);
    } catch (error) {
      const code = error instanceof Error ? error.message : "";
      if (code === "401" && action !== "login") {
        setSession({ mode: "remote", current: null, devices: [] });
      } else {
        setFault(code === "401" ? "invalid" : code === "429" ? "limited" : "unavailable");
      }
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  if (session?.mode === "local") return <>{children}</>;
  if (!session) return fault ? (
    <main className="grid min-h-dvh place-content-center justify-items-center gap-4 px-5">
      <p role="alert">{t[fault]}</p>
      <Button onClick={() => { setFault(null); void refresh(); }}>{t.retry}</Button>
    </main>
  ) : <Loading />;
  const error = fault ? t[fault] : null;
  if (!current) return <WebSignIn busy={busy} error={error} signIn={(data) => void change("login", data)} />;
  return (
    <AccessContext.Provider value={{ current, devices: session.devices, error, busy, change }}>
      {children}
    </AccessContext.Provider>
  );
}
