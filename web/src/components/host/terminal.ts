import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { ApiError } from "@/lib/api";
import type { HostRequest, InstallLine, TerminalPage, TerminalStart } from "@/lib/host";

export type Fault = "disabled" | "denied" | "limit" | "lost" | "overflow";
export type Status =
  | { state: "opening" }
  | { state: "live"; expires: number; retrying: boolean; skipped: number; reviewing: boolean }
  | { state: "ended"; exit?: number | null; fault?: Fault }
  | { state: "idle"; fault?: Fault };

export interface Connection {
  send: (data: string) => void;
  dispose: () => Promise<void>;
}

function fault(err: unknown): Fault {
  if (err instanceof ApiError) {
    switch (err.code) {
      case "terminal_disabled": return "disabled";
      case "terminal_limit": return "limit";
      case "terminal_grant_required": return "denied";
      case "terminal_backpressure": return "overflow";
    }
  }
  return "lost";
}

// Only the live transport owns a grant. Never put it in URLs, browser storage or React state.
export function connect(
  node: HTMLElement, request: HostRequest, key: string, update: (s: Status) => void, initialLine?: InstallLine,
): Connection {
  const term = new Terminal({
    cursorBlink: true, scrollback: 1500, fontSize: 14, lineHeight: 1.18,
    fontFamily: 'Menlo, Consolas, "Liberation Mono", monospace',
    theme: { background: "#10161f", foreground: "#e5edf7", cursor: "#97d3ff", selectionBackground: "#335885" },
    disableStdin: true, allowProposedApi: false, linkHandler: null,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  // Remote output cannot set links, change the page title or interact with the clipboard.
  for (const id of [0, 2, 8, 52]) term.parser.registerOscHandler(id, () => true);
  term.open(node);
  // Holding Enter while submitting the grant must not also confirm an install.
  if (initialLine) term.attachCustomKeyEventHandler((e) => !(e.key === "Enter" && e.repeat));
  const abort = new AbortController();
  const headers = { "x-liftgate-terminal-key": key };
  const signal = () => AbortSignal.any([abort.signal, AbortSignal.timeout(22000)]);
  let session: TerminalStart | undefined;
  let closing: Promise<void> | undefined;
  let skipped = 0;
  let resize: { cols: number; rows: number } | undefined;
  let input = "";
  let sending = false;
  let scheduled: number | undefined;
  let disposed = false;
  let reviewing = false;
  let frame = 0;
  const live = (retrying = false) => {
    if (!abort.signal.aborted && session) update({ state: "live", expires: session.expires_at, retrying, skipped, reviewing });
  };
  const path = (suffix = "") => {
    if (!session) throw new Error("Terminal is not open");
    return "terminal/" + encodeURIComponent(session.id) + suffix;
  };
  const release = () => {
    if (!closing && session) {
      closing = request<void>(path(), {
        method: "DELETE", headers, keepalive: true, signal: AbortSignal.timeout(5000),
      }).catch((err) => {
        // A completed, revoked or expired PTY is already gone.
        if (!(err instanceof ApiError && (err.status === 404 || err.status === 403))) throw err;
      }).finally(() => { headers["x-liftgate-terminal-key"] = ""; });
    }
    return closing ?? Promise.resolve();
  };
  const halt = () => {
    abort.abort();
    observer.disconnect();
    cancelAnimationFrame(frame);
    window.clearTimeout(scheduled);
    input = "";
    if (!disposed) term.options.disableStdin = true;
  };
  const fail = (reason: Fault) => {
    if (abort.signal.aborted) return;
    halt();
    if (session) {
      void release().catch(() => {});
      update({ state: "ended", fault: reason });
    } else {
      headers["x-liftgate-terminal-key"] = "";
      term.dispose();
      disposed = true;
      update({ state: "idle", fault: reason });
    }
  };

  // Coalesce keystrokes while a previous write is in flight. Never replay a POST.
  const flush = async () => {
    scheduled = undefined;
    if (!session || sending || abort.signal.aborted) return;
    sending = true;
    try {
      while ((input || resize) && !abort.signal.aborted) {
        if (resize) {
          const body = resize;
          resize = undefined;
          await request(path("/resize"), { method: "POST", headers, body, signal: signal() });
        } else {
          // At most 2048 UTF-16 units per frame. Keep surrogate pairs together.
          let n = Math.min(input.length, 2048);
          if (n < input.length && /[\ud800-\udbff]/.test(input.charAt(n - 1))) n--;
          const data = input.slice(0, n);
          input = input.slice(n);
          await request(path("/input"), { method: "POST", headers, body: { data }, signal: signal() });
        }
      }
    } catch (err) {
      fail(fault(err));
    } finally {
      sending = false;
    }
  };
  const schedule = () => {
    if (scheduled == null && !sending && session && !abort.signal.aborted) scheduled = window.setTimeout(flush, 8);
  };
  const send = (data: string) => {
    if (!session || abort.signal.aborted) return;
    if (reviewing && /[\r\n\x03\x04\x15]/.test(data)) {
      reviewing = false;
      live();
    }
    if (input.length + data.length > 32768) return fail("overflow");
    input += data;
    schedule();
  };
  term.onData(send);
  const measure = () => {
    const size = fit.proposeDimensions();
    if (!size || !node.clientWidth || !node.clientHeight) return;
    const cols = Math.min(500, Math.max(2, size.cols));
    const rows = Math.min(300, Math.max(2, size.rows));
    if (cols !== term.cols || rows !== term.rows) {
      term.resize(cols, rows);
      if (session) {
        resize = { cols, rows };
        schedule();
      }
    }
  };
  const observer = new ResizeObserver(() => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(measure);
  });

  const pump = async () => {
    let cursor = 0;
    let retries = 0;
    let pending = initialLine;
    while (!abort.signal.aborted) {
      let page: TerminalPage;
      try {
        page = await request<TerminalPage>(path(`?after=${cursor}&wait_ms=12000`), { headers, signal: signal() });
      } catch (err) {
        if (abort.signal.aborted) return;
        if ((err instanceof ApiError && err.status < 500 && err.status !== 409) || ++retries > 3) throw err;
        if (!pending) live(true);
        await new Promise((resolve) => setTimeout(resolve, 500 * 2 ** retries));
        continue;
      }
      if (abort.signal.aborted) return;
      if (page.dropped_bytes > 0) {
        skipped += page.dropped_bytes;
        // Reset partial control sequences at a gap before feeding more bytes.
        term.reset();
      }
      if (!pending && (retries || page.dropped_bytes)) live();
      retries = 0;
      if (page.data) await new Promise<void>((done) => term.write(page.data, done));
      cursor = page.next;
      if (pending && !page.end && !abort.signal.aborted) {
        // Wait for the first prompt before typing. Never append Enter or repeat
        // the write on a read retry, an ambiguous POST failure or a resize.
        if (!page.data || page.dropped_bytes) return fail("lost");
        const data = pending;
        pending = undefined;
        await request(path("/input"), { method: "POST", headers, body: { data }, signal: signal() });
        if (abort.signal.aborted) return;
        reviewing = true;
        term.options.disableStdin = false;
        term.focus();
        live();
      }
      if (page.end && !abort.signal.aborted) {
        halt();
        // We have the exit status and final screen. Discard the server's replay copy.
        void release().catch(() => {});
        update({ state: "ended", exit: page.end.code, fault: page.end.reason === "overflow" ? "overflow" : undefined });
      }
    }
  };

  const open = async () => {
    measure();
    // If the view unmounts during open, wait for the id to close the new PTY.
    session = await request<TerminalStart>("terminal", {
      method: "POST", headers, body: { cols: term.cols, rows: term.rows }, signal: AbortSignal.timeout(12000),
    });
    if (abort.signal.aborted) return release();
    observer.observe(node);
    if (!initialLine) {
      term.options.disableStdin = false;
      term.focus();
      live();
    }
    await pump();
  };
  void open().catch((err) => fail(fault(err)));
  return {
    send: (data) => { send(data); if (!disposed) term.focus(); },
    dispose: async () => {
      halt();
      if (!disposed) term.dispose();
      disposed = true;
      await release();
    },
  };
}
