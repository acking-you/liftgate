import type * as React from "react";
import { useEffect, useState } from "react";
import { CircleAlert, CircleCheck, CircleX, LoaderCircle } from "lucide-react";
import { useGateway } from "@/hooks/gateway";
import { useI18n } from "@/lib/i18n";
import type { LoginState, LoginStatus } from "@/types/telemetry";

const FINAL: ReadonlySet<LoginState> = new Set(["ready", "saved_unverified", "verified_reload_unconfirmed", "disabled", "failed", "cancelled"]);

/** Nothing follows these states. */
export const isFinalLogin = (state: LoginState): boolean => FINAL.has(state);

/** Follows a sign-in session, once a second, until it ends. */
export function useLoginStatus(session: string | null): LoginStatus | null {
  const { client } = useGateway();
  const [status, setStatus] = useState<LoginStatus | null>(null);
  useEffect(() => {
    setStatus(null);
    if (!session) return;
    let stopped = false;
    let timer: number | undefined;
    const tick = async (): Promise<void> => {
      try {
        const next = await client.loginStatus(session);
        if (stopped) return;
        setStatus(next);
        if (isFinalLogin(next.state)) return;
      } catch {
        // A missed poll is retried; the session lives in a file the gateway keeps.
      }
      if (!stopped) timer = window.setTimeout(() => void tick(), 1000);
    };
    void tick();
    return () => {
      stopped = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [session, client]);
  return status;
}

/** Where a sign-in stands, in one line. */
export function SignInProgress({ status }: { status: LoginStatus | null }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.signIn;
  const state = status?.state ?? "waiting";
  const id = status?.provider_id ?? "";
  const why = status?.message ?? "";
  const fresh = status?.new_instance ?? false;
  const text: Record<LoginState, string> = {
    waiting: t.waiting,
    signing_in: fresh ? t.signingInNew : t.signingIn,
    testing: t.testing,
    ready: t.ready(id),
    saved_unverified: t.savedUnverified(id),
    verified_reload_unconfirmed: t.verifiedReloadUnconfirmed(id),
    disabled: t.disabled(id, why),
    failed: fresh ? t.failedNew(why) : t.failed(why),
    cancelled: fresh ? t.cancelledNew : t.cancelled,
  };
  const icon =
    state === "ready" ? (
      <CircleCheck className="text-ok" />
    ) : state === "disabled" || state === "failed" || state === "saved_unverified" || state === "verified_reload_unconfirmed" ? (
      <CircleAlert className="text-err" />
    ) : state === "cancelled" ? (
      <CircleX className="text-fg-3" />
    ) : (
      <LoaderCircle className="animate-spin text-accent motion-reduce:animate-none" />
    );
  return (
    <p role="status" className="m-0 flex items-start gap-2 text-[12.5px] text-fg-2">
      <span className="mt-px shrink-0 [&_svg]:size-4" aria-hidden="true">
        {icon}
      </span>
      <span className="min-w-0 [overflow-wrap:anywhere]">{text[state]}</span>
    </p>
  );
}
