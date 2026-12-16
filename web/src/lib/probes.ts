import { useMemo, useSyncExternalStore } from "react";
import { useGateway } from "@/hooks/gateway";
import { type GatewayClient, errorMessage } from "@/lib/api";
import { chatGatewayOf } from "@/lib/chat/store";
import type { ProbeEvent, ProbeSpec } from "@/types/telemetry";

export type ProbeStatus = "running" | "done" | "failed" | "cancelled";

/** One probe turn. Runs outlive the view that started them while the page stays open. */
export interface ProbeRun {
  id: string;
  /** The same origin or demo identity as browser chat, never the gateway API key. */
  gateway: string;
  spec: Omit<ProbeSpec, "imageUrls">;
  imageCount: number;
  status: ProbeStatus;
  startedAt: number;
  /** When the first answer or reasoning text arrived. */
  firstTokenAt: number | null;
  finishedAt: number | null;
  /** The gateway task of this turn (its response id), once the stream names it. */
  taskId: string | null;
  /** The answer so far; only its last part when `clipped`. */
  text: string;
  clipped: boolean;
  /** Characters of the whole answer, also those clipped. */
  chars: number;
  thinkingChars: number;
  incomplete?: "length" | "content_filter";
  error: string | null;
}

/** The simplest exchange there is: a greeting, answered in a few tokens. */
export const SIMPLE_PROMPT = "hi";

/** Finished runs kept besides the running ones. */
const KEEP_FINISHED = 40;
/** Answer characters kept per run; the gateway's task records the turn itself. */
const MAX_TEXT_CHARS = 64 * 1024;
/** Streaming text redraws at most this often. */
const EMIT_MS = 50;

let runs: readonly ProbeRun[] = [];
const listeners = new Set<() => void>();
const controllers = new Map<string, AbortController>();
let emitTimer: ReturnType<typeof setTimeout> | null = null;
let counter = 0;

function flush(): void {
  emitTimer = null;
  for (const listener of listeners) listener();
}

function emit(now: boolean): void {
  if (now) {
    if (emitTimer !== null) clearTimeout(emitTimer);
    flush();
  } else if (emitTimer === null) {
    emitTimer = setTimeout(flush, EMIT_MS);
  }
}

function update(id: string, change: (run: ProbeRun) => ProbeRun, now: boolean): void {
  let changed = false;
  runs = runs.map((run) => {
    if (run.id !== id) return run;
    const next = change(run);
    if (next !== run) changed = true;
    return next;
  });
  if (changed) emit(now);
}

/** `run` after `event`; a run that has ended takes no more events. */
export function applyProbeEvent(run: ProbeRun, event: ProbeEvent, at: number): ProbeRun {
  if (run.status !== "running") return run;
  switch (event.kind) {
    case "task":
      return run.taskId === event.taskId ? run : { ...run, taskId: event.taskId };
    case "text": {
      const joined = run.text + event.delta;
      const clipped = run.clipped || joined.length > MAX_TEXT_CHARS;
      const text = joined.length > MAX_TEXT_CHARS ? joined.slice(joined.length - MAX_TEXT_CHARS) : joined;
      const chars = run.chars + [...event.delta].length;
      return { ...run, text, clipped, chars, firstTokenAt: run.firstTokenAt ?? at };
    }
    case "thinking":
      return { ...run, thinkingChars: run.thinkingChars + event.chars, firstTokenAt: run.firstTokenAt ?? at };
    case "incomplete":
      return { ...run, incomplete: event.reason };
    case "done":
      return { ...run, status: "done", finishedAt: at };
    case "error":
      return { ...run, status: "failed", error: event.message, finishedAt: at };
  }
}

/** Starts a probe turn; it runs until it ends, fails or `stopProbe` stops it. */
export function startProbe(client: GatewayClient, spec: ProbeSpec): string {
  counter += 1;
  const id = `probe-${Date.now().toString(36)}-${counter}`;
  const controller = new AbortController();
  controllers.set(id, controller);
  // Runs outlive the modal. Never keep screenshots in history or replay them on retry.
  const { imageUrls, ...summary } = spec;
  const run: ProbeRun = {
    id,
    gateway: chatGatewayOf(client),
    spec: summary,
    imageCount: imageUrls?.length ?? 0,
    status: "running",
    startedAt: Date.now(),
    firstTokenAt: null,
    finishedAt: null,
    taskId: null,
    text: "",
    clipped: false,
    chars: 0,
    thinkingChars: 0,
    error: null,
  };
  const keep = new Set(
    runs
      .filter((r) => r.status !== "running")
      .slice(0, KEEP_FINISHED - 1)
      .map((r) => r.id),
  );
  runs = [run, ...runs.filter((r) => r.status === "running" || keep.has(r.id))];
  emit(true);
  client
    .streamProbe(spec, controller.signal, (event) =>
      update(id, (r) => applyProbeEvent(r, event, Date.now()), event.kind !== "text" && event.kind !== "thinking"),
    )
    .then(
      () =>
        update(
          id,
          (r) =>
            r.status === "running"
              ? { ...r, status: "failed", error: "the stream ended before the turn finished", finishedAt: Date.now() }
              : r,
          true,
        ),
      (err: unknown) =>
        update(
          id,
          (r) =>
            r.status !== "running"
              ? r
              : controller.signal.aborted
                ? { ...r, status: "cancelled", finishedAt: Date.now() }
                : { ...r, status: "failed", error: errorMessage(err), finishedAt: Date.now() },
          true,
        ),
    )
    .finally(() => controllers.delete(id));
  return id;
}

/** Stops a running probe; the gateway cancels its turn. */
export function stopProbe(id: string): void {
  controllers.get(id)?.abort();
}

/** Forgets a finished probe. */
export function dismissProbe(id: string): void {
  const before = runs.length;
  runs = runs.filter((r) => r.id !== id || r.status === "running");
  if (runs.length !== before) emit(true);
}

const allRuns = (): readonly ProbeRun[] => runs;

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Runs for this gateway only, including those still streaming in the background. */
export function useProbeRuns(): readonly ProbeRun[] {
  const gateway = chatGatewayOf(useGateway().client);
  const snapshot = useSyncExternalStore(subscribe, allRuns, allRuns);
  return useMemo(() => snapshot.filter((run) => run.gateway === gateway), [snapshot, gateway]);
}

/** Instance, model and task names need only be unique within a gateway. */
export function probeRunFor(client: GatewayClient, id: string | null): ProbeRun | undefined {
  if (id === null) return undefined;
  const gateway = chatGatewayOf(client);
  return runs.find((run) => run.id === id && run.gateway === gateway);
}

/** One run, which changes only with its own events. */
export function useProbeRun(id: string | null): ProbeRun | undefined {
  const { client } = useGateway();
  const get = (): ProbeRun | undefined => probeRunFor(client, id);
  return useSyncExternalStore(subscribe, get, get);
}

/** Count running probes for one instance or the whole gateway. */
export function useRunningProbes(providerId?: string): number {
  const gateway = chatGatewayOf(useGateway().client);
  const get = (): number => {
    let count = 0;
    for (const run of runs) {
      if (run.gateway !== gateway || run.status !== "running") continue;
      if (providerId === undefined || run.spec.providerId === providerId) count++;
    }
    return count;
  };
  return useSyncExternalStore(subscribe, get, get);
}

/** Probes running per instance. Reuse the map while only the output changes. */
export function useRunningByInstance(): ReadonlyMap<string, number> {
  const gateway = chatGatewayOf(useGateway().client);
  const runningKey = (): string =>
    runs
      .filter((r) => r.gateway === gateway && r.status === "running")
      .map((r) => r.spec.providerId)
      .sort()
      .join("\n");
  const key = useSyncExternalStore(subscribe, runningKey, runningKey);
  return useMemo(() => {
    const out = new Map<string, number>();
    for (const id of key ? key.split("\n") : []) out.set(id, (out.get(id) ?? 0) + 1);
    return out;
  }, [key]);
}

/** The probe tasks on this gateway. Reuse the set while only the output changes. */
export function useProbeTaskIds(): ReadonlySet<string> {
  const gateway = chatGatewayOf(useGateway().client);
  const taskKey = (): string =>
    runs.flatMap((r) => (r.gateway === gateway && r.taskId ? [r.taskId] : [])).join(" ");
  const key = useSyncExternalStore(subscribe, taskKey, taskKey);
  return useMemo(() => new Set(key ? key.split(" ") : []), [key]);
}

/** The newest run for an instance, and for one of its models when `model` is given. */
export function latestProbe(list: readonly ProbeRun[], providerId: string, model?: string): ProbeRun | undefined {
  return list.find((r) => r.spec.providerId === providerId && (model === undefined || r.spec.model === model));
}

/** The newest run of each of an instance's models. */
export function latestByModel(list: readonly ProbeRun[], providerId: string): ReadonlyMap<string, ProbeRun> {
  const out = new Map<string, ProbeRun>();
  for (const run of list) {
    if (run.spec.providerId === providerId && !out.has(run.spec.model)) out.set(run.spec.model, run);
  }
  return out;
}
