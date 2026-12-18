import { memo, useEffect, useRef, useState, type FormEvent } from "react";
import { ArrowLeft, LockKeyhole, Minimize2, Maximize2, SquareTerminal, X } from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { Button, Card, Dot, Note } from "@/components/ui";
import type { HostRequest, InstallLine } from "@/lib/host";
import { useI18n } from "@/lib/i18n";
import type { Connection, Status } from "./terminal";

const shortcuts = [
  ["Esc", "\x1b"], ["Tab", "\t"], ["↑", "\x1b[A"], ["↓", "\x1b[B"],
  ["←", "\x1b[D"], ["→", "\x1b[C"], ["Ctrl+C", "\x03"], ["Ctrl+D", "\x04"],
  ["Enter", "\r"],
] as const;

export const HostTerminal = memo(function HostTerminal({ request, install }: {
  request: HostRequest;
  install?: { command: InstallLine; onBack: () => void };
}) {
  const { m: { host: t } } = useI18n();
  const [status, setStatus] = useState<Status>({ state: "idle" });
  const [closing, setClosing] = useState(false);
  const [large, enlarge] = useState(false);
  const node = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const link = useRef<Connection | undefined>(undefined);
  const generation = useRef(0);

  useEffect(() => {
    if (install && status.state === "idle") field.current?.focus();
  }, [install?.command, status.state]);

  useEffect(() => {
    setStatus({ state: "idle" });
    setClosing(false);
    const leave = () => {
      generation.current++;
      void link.current?.dispose().catch(() => {});
      link.current = undefined;
    };
    const hide = () => {
      leave();
      setStatus({ state: "idle" });
      setClosing(false);
    };
    window.addEventListener("pagehide", hide);
    return () => { window.removeEventListener("pagehide", hide); leave(); };
  }, [request]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const key = field.current?.value.trim();
    if (status.state !== "idle" || !key || !field.current) return;
    field.current.value = "";
    const seq = ++generation.current;
    setStatus({ state: "opening" });
    try {
      const { connect } = await import("./terminal");
      if (seq !== generation.current || !node.current) return;
      link.current = connect(node.current, request, key, (next) => {
        if (generation.current === seq) setStatus(next);
      }, install?.command);
    } catch {
      if (seq === generation.current) setStatus({ state: "idle", fault: "lost" });
    }
  };
  const disconnect = async () => {
    const seq = ++generation.current;
    setClosing(true);
    try {
      await link.current?.dispose();
      if (seq === generation.current) {
        if (install) install.onBack();
        else setStatus({ state: "idle" });
      }
    } catch {
      if (seq === generation.current) setStatus({ state: "idle", fault: "lost" });
    } finally {
      if (seq === generation.current) {
        link.current = undefined;
        setClosing(false);
        enlarge(false);
      }
    }
  };
  const active = status.state === "live";
  const hasScreen = active || status.state === "ended";
  const fault = status.state === "idle" || status.state === "ended" ? status.fault : undefined;

  return (
    <Card
      title={<span className="flex items-center gap-2 [overflow-wrap:anywhere]"><SquareTerminal size={17} />{install ? window.location.host : t.terminal}</span>}
      sub={active && status.reviewing ? t.review : hasScreen ? t.disconnect : t.account}
      actions={<>
        {active && (
          <span className="flex items-center gap-2 text-xs text-fg-3">
            <Dot tone={status.retrying ? "warn" : "ok"} live />
            {status.retrying ? t.retrying : t.connected} · {t.expires(new Date(status.expires * 1000).toLocaleTimeString())}
          </span>
        )}
        {hasScreen && !install && (
          <Button size="sm" icon aria-label={t.resize} title={t.resize} onClick={() => enlarge(!large)}>{large ? <Minimize2 /> : <Maximize2 />}</Button>
        )}
        {install || hasScreen ? (
          <Button size="sm" disabled={closing} onClick={disconnect}>
            {install ? <ArrowLeft /> : <X />}{closing ? t.closing : install ? t.backToInstance : active ? t.close : t.clear}
          </Button>
        ) : <LockKeyhole size={16} className="text-fg-3" />}
      </>}
      bodyClassName="flex min-w-0 flex-col gap-3"
    >
      {fault && <div role="alert"><Note tone="warn">{t[fault]}</Note></div>}
      {install && !hasScreen && (
        <code className="lg-num rounded-lg bg-sunken px-3 py-2 text-[13px] text-fg [overflow-wrap:anywhere]">{install.command}</code>
      )}
      {status.state === "ended" && !fault && (
        <div role="status" className="text-xs text-fg-2">{status.exit == null ? t.ended : t.exited(status.exit)}</div>
      )}
      {status.state === "idle" && (
        <div className="flex flex-wrap items-end gap-x-8 gap-y-4">
          <div className="flex min-w-0 grow flex-col gap-2 text-[13px] text-fg-2">
            <p>{t.issue}</p>
            <div className="flex w-fit items-center gap-3 rounded-lg border border-line bg-sunken px-3 py-1">
              <code className="lg-num text-fg">lg terminal grant</code><CopyButton value="lg terminal grant" />
            </div>
          </div>
          <form autoComplete="off" className="flex min-w-0 grow flex-wrap items-end gap-2" onSubmit={submit}>
            <label className="flex min-w-0 grow flex-col gap-2 text-[13px] text-fg-2">
              {t.grant}
              <input type="password" className="lg-input w-full min-w-0" ref={field} placeholder={t.grantHint}
                spellCheck={false} autoComplete="off" required maxLength={64} />
            </label>
            <Button variant="primary" type="submit"><SquareTerminal />{t.connect}</Button>
          </form>
        </div>
      )}
      {status.state === "opening" && <div role="status" className="text-sm text-fg-3">{t.connecting}</div>}
      {active && status.skipped > 0 && <Note tone="warn">{t.gap(status.skipped)}</Note>}
      <div className="min-w-0 overflow-hidden rounded-lg bg-[#10161f] p-3" hidden={status.state === "idle"}>
        <div ref={node} className={large ? "h-[76dvh]" : "h-[clamp(270px,44dvh,560px)]"} />
      </div>
      {active && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap gap-1">
            {shortcuts.map(([label, data]) => (
              <Button key={label} size="sm" className="lg-num" onMouseDown={(e) => e.preventDefault()} onClick={() => link.current?.send(data)}>
                {label}
              </Button>
            ))}
          </div>
          <div className="flex flex-wrap items-center gap-2 text-xs text-fg-3">
            {t.revoke}<code className="lg-num text-fg-2">lg terminal revoke</code><CopyButton value="lg terminal revoke" />
          </div>
        </div>
      )}
    </Card>
  );
});
