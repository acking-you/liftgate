import type * as React from "react";
import { useEffect, useState } from "react";
import {
  Check,
  CircleAlert,
  CircleCheck,
  CircleX,
  ExternalLink,
  Eye,
  EyeOff,
  KeyRound,
  LoaderCircle,
  SendHorizontal,
  ShieldCheck,
  X,
} from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { Button, Note, Pill } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { LoginFailureStage, LoginPrompt, LoginState, LoginStatus } from "@/types/telemetry";

const FINAL: ReadonlySet<LoginState> = new Set(["ready", "saved_unverified", "disabled", "failed", "cancelled"]);

/** Nothing follows these states. */
export const isFinalLogin = (state: LoginState): boolean => FINAL.has(state);

/**
 * Follows a sign-in session until it is final: every 450 ms while it waits on the person, every
 * second while it tests, backing off to 5 s while the gateway does not answer. Only `session`'s
 * own status is returned, never the one before it.
 */
export function useLoginStatus(session: string | null): LoginStatus | null {
  const { client } = useGateway();
  const [seen, setSeen] = useState<{ session: string; status: LoginStatus } | null>(null);
  useEffect(() => {
    if (!session) return;
    let stopped = false;
    let timer: number | undefined;
    let misses = 0;
    const tick = async (): Promise<void> => {
      let delay: number;
      try {
        const next = await client.loginStatus(session);
        if (stopped) return;
        misses = 0;
        setSeen({ session, status: next });
        if (isFinalLogin(next.state)) return;
        delay = next.state === "waiting" || next.state === "signing_in" ? 450 : 1000;
      } catch {
        misses += 1;
        delay = Math.min(5000, 450 * 2 ** misses);
      }
      if (!stopped) timer = window.setTimeout(() => void tick(), delay);
    };
    void tick();
    return () => {
      stopped = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [session, client]);
  return seen !== null && seen.session === session ? seen.status : null;
}

/**
 * The step a sign-in that ended without being ready stopped at (Prepare, Authorize or Verify),
 * from the stage its metrics name; `null` while it runs or once it is ready.
 */
function stoppedAt(state: LoginState, stage: LoginFailureStage | null | undefined): number | null {
  if (state === "ready" || !isFinalLogin(state)) return null;
  switch (stage) {
    case "preflight":
    case "spawn":
      return 0;
    case "challenge":
    case "user_auth":
    case "token_exchange":
      return 1;
    case "sign_in_verify":
    case "connectivity_probe":
      return 2;
    default:
      // Saved, so the test failed or never finished; otherwise the sign-in itself stopped.
      return state === "disabled" || state === "saved_unverified" ? 2 : 1;
  }
}

function StepBar({
  state,
  stage,
}: {
  state: LoginState;
  stage: LoginFailureStage | null | undefined;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.signIn;
  const s = t.steps;
  const stopped = stoppedAt(state, stage);
  const activeIdx =
    stopped ?? (state === "waiting" ? 0 : state === "signing_in" ? 1 : state === "testing" ? 2 : 3);
  // A cancel is the person's choice and a saved but untested sign-in a warning, not a failure.
  const stopTone =
    state === "cancelled"
      ? "border-line-strong bg-sunken text-fg-3"
      : state === "saved_unverified"
        ? "border-warn/30 bg-warn/10 text-warn"
        : "border-err/30 bg-err/10 text-err";
  const labels = [s.prepare, s.auth, s.verify, s.done];

  return (
    <ol className="m-0 grid list-none grid-cols-4 gap-1.5 p-0" aria-label={t.stepsLabel}>
      {labels.map((label, idx) => {
        const done = state === "ready" || idx < activeIdx;
        const stop = idx === stopped;
        const current = idx === activeIdx && !isFinalLogin(state);
        return (
          <li
            key={label}
            aria-current={current ? "step" : undefined}
            className={cn(
              "flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-[11.5px] font-medium transition-colors",
              done
                ? "border-ok/30 bg-ok/10 text-ok"
                : stop
                  ? stopTone
                  : current
                    ? "border-accent-solid bg-accent-soft text-accent"
                    : "border-line bg-sunken/50 text-fg-4",
            )}
          >
            <span className="inline-grid size-4 shrink-0 place-items-center rounded-full text-[10px]">
              {done ? (
                <Check className="size-3" />
              ) : stop ? (
                <X className="size-3" />
              ) : current ? (
                <LoaderCircle className="size-3 animate-spin motion-reduce:animate-none" />
              ) : (
                idx + 1
              )}
            </span>
            <span className="truncate">{label}</span>
          </li>
        );
      })}
    </ol>
  );
}

function ConnectedPromptBox({
  session,
  prompt,
  hasAuthUrl,
}: {
  session: string;
  prompt: LoginPrompt;
  hasAuthUrl: boolean;
}): React.JSX.Element {
  const { client } = useGateway();
  return (
    <InteractivePromptBox
      prompt={prompt}
      hasAuthUrl={hasAuthUrl}
      onSubmitInput={async (payload) => {
        await client.submitLoginInput(session, payload);
      }}
    />
  );
}

function InteractivePromptBox({
  prompt,
  hasAuthUrl,
  onSubmitInput,
}: {
  prompt: LoginPrompt;
  hasAuthUrl: boolean;
  onSubmitInput: (payload: { prompt_seq: number; value: string }) => Promise<void>;
}): React.JSX.Element {
  const send = onSubmitInput;
  const { m } = useI18n();
  const t = m.providers.signIn;
  const [value, setValue] = useState("");
  const [reveal, setReveal] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    setValue("");
    setReveal(false);
    setSubmitting(false);
    setErr(null);
  }, [prompt.seq]);

  const submit = async (chosenValue: string): Promise<void> => {
    if (submitting) return;
    if (!chosenValue.trim() && !prompt.allow_empty) return;
    setSubmitting(true);
    setErr(null);
    try {
      await send({
        prompt_seq: prompt.seq,
        value: chosenValue,
      });
      setValue("");
    } catch (e) {
      setErr(errorMessage(e));
    } finally {
      setSubmitting(false);
    }
  };

  if (prompt.kind === "select" && prompt.options && prompt.options.length > 0) {
    return (
      <div className="flex flex-col gap-2 rounded-xl border border-line-strong bg-surface p-3">
        <div className="text-[12.5px] font-medium text-fg">{prompt.message}</div>
        <div className="flex flex-col gap-1.5">
          {prompt.options.map((opt) => (
            <button
              key={opt.id}
              type="button"
              disabled={submitting}
              onClick={() => void submit(opt.id)}
              className="flex items-center justify-between gap-2 rounded-lg border border-line bg-sunken/40 px-3 py-2 text-left text-[12.5px] transition-colors hover:border-accent-solid hover:bg-accent-soft disabled:opacity-50"
            >
              <span className="min-w-0 flex-1">
                <span className="block font-medium text-fg">{opt.label}</span>
                {opt.description && <span className="block text-[11.5px] text-fg-3">{opt.description}</span>}
              </span>
              <SendHorizontal className="size-3.5 shrink-0 text-accent" />
            </button>
          ))}
        </div>
        {err && (
          <p role="alert" className="m-0 text-[12px] text-err">
            {err}
          </p>
        )}
      </div>
    );
  }

  const isSecret = prompt.kind === "secret";
  const isAuthCode = prompt.kind === "auth_code";

  return (
    <form
      onSubmit={(ev) => {
        ev.preventDefault();
        void submit(value);
      }}
      className="flex flex-col gap-2 rounded-xl border border-line-strong bg-surface p-3"
    >
      <label htmlFor={`lg-login-prompt-${prompt.seq}`} className="text-[12.5px] font-medium text-fg">
        {isAuthCode && hasAuthUrl ? t.authCodeHint : prompt.message}
      </label>
      <div className="flex items-center gap-2">
        <div className="relative min-w-0 flex-1">
          <input
            id={`lg-login-prompt-${prompt.seq}`}
            type={isSecret && !reveal ? "password" : "text"}
            value={value}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            placeholder={prompt.placeholder ?? ""}
            onChange={(ev) => setValue(ev.target.value)}
            className={cn("lg-input w-full", (isSecret || isAuthCode) && "lg-num", isSecret && "pr-16")}
          />
          {isSecret && (
            <button
              type="button"
              onClick={() => setReveal((v) => !v)}
              className="absolute top-1/2 right-2 -translate-y-1/2 inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-fg-3 hover:text-fg"
            >
              {reveal ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
              {reveal ? t.hideSecret : t.showSecret}
            </button>
          )}
        </div>
        <Button
          type="submit"
          variant="primary"
          size="sm"
          disabled={submitting || (!value.trim() && !prompt.allow_empty)}
        >
          <SendHorizontal />
          {submitting ? t.submitting : t.submitPrompt}
        </Button>
      </div>
      {prompt.allow_empty && <p className="m-0 text-[11.5px] text-fg-3">{t.optionalHint}</p>}
      {err && (
        <p role="alert" className="m-0 text-[12px] text-err">
          {err}
        </p>
      )}
    </form>
  );
}

// Open on the original click. Browsers block new tabs opened after an async
// challenge arrives. Keep the manual link working if this tab is closed or blocked.
export function reserveCodeBuddyTab(
  title: string, progress: (seconds: number) => string, hint: string,
): (url?: string) => void {
  let tab: Window | null;
  let doc: Document;
  try {
    tab = window.open("about:blank", "_blank");
    if (!tab || tab.closed) return () => {};
    tab.opener = null;
    doc = tab.document;
  } catch {
    // A browser policy can deny access even if window.open returned a handle.
    return () => {};
  }
  doc.title = title;
  const meta = doc.createElement("meta");
  meta.name = "referrer";
  meta.content = "no-referrer";
  doc.head.append(meta);
  doc.body.style.cssText = "margin:18vh auto;padding:0 24px;max-width:28rem;font:16px/1.75 system-ui;color:#243653";
  const heading = doc.createElement("h2");
  const clock = doc.createElement("p");
  const note = doc.createElement("p");
  heading.textContent = title;
  clock.style.color = "#2563eb";
  clock.textContent = progress(0);
  note.textContent = hint;
  note.style.color = "#667085";
  doc.body.append(heading, doc.createElement("progress"), clock, note);
  const started = Date.now();
  const timer = window.setInterval(() => {
    if (tab.closed) window.clearInterval(timer);
    else clock.textContent = progress(Math.floor((Date.now() - started) / 1000));
  }, 1000);
  return (url) => {
    window.clearInterval(timer);
    try {
      if (tab.closed || tab.document !== doc) return;
      const target = url && URL.canParse(url) ? new URL(url) : null;
      if (!target || target.protocol !== "https:" || target.username || target.password ||
          !/^(?:[\w-]+\.)*codebuddy\.ai$/i.test(target.hostname)) {
        tab.close();
        return;
      }
      // A Location.replace initiated in the dashboard would send its origin.
      const link = doc.createElement("a");
      link.href = target.href;
      link.rel = "noreferrer noopener";
      link.referrerPolicy = "no-referrer";
      link.textContent = title;
      doc.body.replaceChildren(link);
      link.click();
    } catch {
      // The user already navigated away. Never redirect another page.
    }
  };
}

function ChallengeWait(): React.JSX.Element {
  const {m} = useI18n();
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const start = Date.now();
    const timer = window.setInterval(() => setSeconds(Math.floor((Date.now() - start) / 1000)), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return <>
    {m.providers.signIn.gettingLink(seconds)}
    {seconds >= 12 && <span className="mt-2 block text-xs text-fg-3">{m.providers.signIn.linkDelay}</span>}
  </>;
}

/** Complete interactive Web UI sign-in progress & challenge view (zero host terminal needed). */
export function SignInProgress({
  status,
  session,
  localName,
  onSubmitInput,
}: {
  localName?: string;
  status: LoginStatus | null;
  session?: string | null;
  onSubmitInput?: (payload: { prompt_seq: number; value: string }) => Promise<void>;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.signIn;
  const mt = m.providers.loginMetrics;
  const state = status?.state ?? "waiting";
  const id = status?.provider_id ?? "";
  const why = status?.message ?? "";
  const fresh = status?.new_instance ?? false;
  const text: Record<LoginState, string> = {
    waiting: t.waiting,
    signing_in: fresh && !localName ? t.signingInNew : t.signingIn,
    testing: localName ? m.accounts.verifying : t.testing,
    ready: localName ? m.accounts.saved(localName) : t.ready(id),
    saved_unverified: t.savedUnverified(id),
    disabled: t.disabled(id, why),
    failed: localName ? why || m.accounts.failed : fresh ? t.failedNew(why) : t.failed(why),
    cancelled: fresh && !localName ? t.cancelledNew : t.cancelled,
  };
  const icon =
    state === "ready" ? (
      <CircleCheck className="text-ok" />
    ) : state === "disabled" || state === "failed" || state === "saved_unverified" ? (
      <CircleAlert className="text-err" />
    ) : state === "cancelled" ? (
      <CircleX className="text-fg-3" />
    ) : (
      <LoaderCircle className="animate-spin text-accent motion-reduce:animate-none" />
    );

  const authUrl = status?.auth_url ?? null;
  const deviceCode = status?.device_code ?? null;
  const prompt = status?.prompt ?? null;
  const notices = status?.notices ?? [];
  const metrics = status?.metrics;
  const active = !isFinalLogin(state);
  const international = state === "signing_in" && status?.driver === "codebuddy_acp" &&
    status.upstream_provider === "external" && !prompt;

  return (
    <div className="flex w-full min-w-0 flex-col gap-3">
      <StepBar state={state} stage={status?.metrics?.failure_stage} />

      <div role="status" className="flex items-start justify-between gap-2 text-[12.5px] text-fg-2">
        <span className="flex min-w-0 items-start gap-2">
          <span className="mt-px shrink-0 [&_svg]:size-4" aria-hidden="true">
            {icon}
          </span>
          <span className="min-w-0 [overflow-wrap:anywhere]">{international
            ? authUrl ? t.linkReady : <ChallengeWait key={session} />
            : text[state]}</span>
        </span>
        {status?.upstream_provider && (
          <Pill tone="accent" icon={<ShieldCheck className="size-3" />}>
            {status.upstream_provider}
          </Pill>
        )}
      </div>

      {active && authUrl && (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-accent-solid/40 bg-accent-soft/40 p-3">
          <div className="min-w-0 flex-1">
            <div className="truncate font-mono text-[11.5px] text-fg-2" title={authUrl}>
              {authUrl}
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              size="sm"
              variant="primary"
              onClick={() => window.open(authUrl, "_blank", "noopener,noreferrer")}
            >
              <ExternalLink />
              {t.openAuthPage}
            </Button>
            <CopyButton value={authUrl} title={t.copyAuthUrl} />
          </div>
        </div>
      )}

      {active && deviceCode && (
        <div className="flex flex-col gap-1.5 rounded-xl border border-line-strong bg-sunken/60 p-3">
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 text-[12px] font-medium text-fg-2">
              <KeyRound className="size-3.5 text-accent" />
              {t.deviceCodeLabel}
            </span>
            <div className="flex items-center gap-1.5">
              <code className="lg-num rounded-lg border border-accent-solid/40 bg-surface px-3 py-1 text-[16px] font-bold tracking-wider text-accent">
                {deviceCode}
              </code>
              <CopyButton value={deviceCode} title={deviceCode} />
            </div>
          </div>
          <p className="m-0 text-[11.5px] text-fg-3">{t.deviceCodeHint}</p>
        </div>
      )}

      {active && session && prompt && (
        onSubmitInput ? (
          <InteractivePromptBox
            prompt={prompt}
            hasAuthUrl={authUrl !== null}
            onSubmitInput={onSubmitInput}
          />
        ) : (
          <ConnectedPromptBox session={session} prompt={prompt} hasAuthUrl={authUrl !== null} />
        )
      )}

      {notices.length > 0 && (
        <div className="flex flex-col gap-1.5">
          {notices.map((n, idx) => (
            <Note key={`${idx}-${n.message.slice(0, 24)}`}>
              <span className="text-[12px] [overflow-wrap:anywhere]">
                {n.message}{" "}
                {n.link_url && (
                  <a
                    href={n.link_url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="lg-link inline-flex items-center gap-0.5 font-medium"
                  >
                    {n.link_label ?? n.link_url}
                    <ExternalLink className="size-3" />
                  </a>
                )}
              </span>
            </Note>
          ))}
        </div>
      )}

      {!active && metrics && (
        <div className="flex flex-wrap items-center gap-2 rounded-lg border border-line bg-sunken/40 px-3 py-2 text-[11.5px] text-fg-3">
          {typeof metrics.total_duration_ms === "number" && (
            <span className="lg-num font-medium text-fg-2">
              {t.metricsLine(metrics.total_duration_ms, metrics.models_discovered ?? null)}
            </span>
          )}
          {metrics.failure_stage && metrics.failure_kind && (
            <Pill tone="err">
              {t.failureBadge(
                mt.stages[metrics.failure_stage] ?? metrics.failure_stage,
                mt.kinds[metrics.failure_kind] ?? metrics.failure_kind,
              )}
            </Pill>
          )}
        </div>
      )}
    </div>
  );
}
