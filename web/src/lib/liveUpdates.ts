/** A subscription owns only its reads, never a chat turn or a gateway job. */
export interface UpdateWindow {
  signal: AbortSignal;
  streaming: boolean;
  checkCapacity: () => void;
}

type Mode = "paused" | "streaming" | "polling";

/** HTTP/1 connections are shared with lazy chunks and foreground API calls.
 * Release long reads before a tab can freeze. Older tabs may already be
 * asleep with their sockets open, so check for a spare connection when
 * taking one. A blocked check switches this client to short reads. */
export class LiveUpdates {
  private readonly readers = new Set<(mode: Mode) => void>();
  private mode: Mode = "paused";
  private retry?: number;

  constructor(private readonly base: string) {}

  private readonly pause = () => this.change("paused");
  private readonly resume = () => {
    if (document.visibilityState === "hidden") this.pause();
    else if (this.mode === "paused") this.change("streaming");
  };

  private change(mode: Mode) {
    if (this.mode === mode) return;
    this.mode = mode;
    window.clearTimeout(this.retry);
    if (mode === "polling") this.retry = window.setTimeout(() => this.change("streaming"), 30_000);
    for (const read of this.readers) read(mode);
  }

  private async checkCapacity(signal: AbortSignal) {
    if (signal.aborted || this.mode !== "streaming") return;
    // Even an HTTP error means a request got through. Only a blocked request
    // should release the streams. Their normal error handlers own reconnects.
    const timer = window.setTimeout(() => {
      if (!signal.aborted) this.change("polling");
    }, 1000);
    try {
      await fetch(this.base + "/healthz", { method: "HEAD", cache: "no-store", signal });
    } catch {
      // The connection failed or the subscription ended during the check.
    } finally {
      window.clearTimeout(timer);
    }
  }

  watch(start: (update: UpdateWindow) => void): () => void {
    let current: AbortController | undefined;
    const read = (mode: Mode) => {
      current?.abort();
      if (mode === "paused") return;
      current = new AbortController();
      const { signal } = current;
      start({ signal, streaming: mode === "streaming", checkCapacity: () => void this.checkCapacity(signal) });
    };
    this.readers.add(read);
    if (this.readers.size === 1) {
      document.addEventListener("visibilitychange", this.resume);
      window.addEventListener("pagehide", this.pause);
      window.addEventListener("pageshow", this.resume);
      this.resume();
    } else {
      read(this.mode);
    }
    return () => {
      current?.abort();
      this.readers.delete(read);
      if (!this.readers.size) {
        this.pause();
        document.removeEventListener("visibilitychange", this.resume);
        window.removeEventListener("pagehide", this.pause);
        window.removeEventListener("pageshow", this.resume);
      }
    };
  }
}

/** One retained-history request at a time. A reconnect during a read asks
 * for one catch-up after it finishes. Slow polls never queue behind it. */
export function backfillReader(
  { signal, streaming }: UpdateWindow,
  read: (signal: AbortSignal) => Promise<void>,
): () => void {
  let pending = false;
  let again = false;
  let timer: number | undefined;
  const refresh = async () => {
    if (signal.aborted) return;
    if (pending) {
      again = true;
      return;
    }
    pending = true;
    do {
      again = false;
      try {
        await read(signal);
      } catch {
        // Keep existing events until the next successful read.
      }
    } while (again && !signal.aborted);
    pending = false;
    if (!streaming && !signal.aborted) timer = window.setTimeout(refresh, 3000);
  };
  signal.addEventListener("abort", () => window.clearTimeout(timer), { once: true });
  return refresh;
}
