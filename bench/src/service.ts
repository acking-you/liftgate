import { tr } from "./i18n";
import { createContext, useCallback, useEffect, useRef, useState } from "react";
import { base, readReport, type Cohort } from "./data";

// Only the binary injects this marker. The portable HTML makes no HTTP requests.
const root = document.querySelector<HTMLMetaElement>('meta[name="lg-bench-api"]')?.content;
export const connected = Boolean(root && location.protocol === "http:");

export type Status = {
  version: string;
  auto_update: boolean;
  base: string;
  lg_port: number | null;
  active: string | null;
  storage_revision: string;
  storage_connected: boolean;
  storage: { backend: "local" | "clickhouse"; capture_traces: boolean; recommend_traces: boolean };
};
export type Summary = {
  id: string;
  name: string;
  state: "running" | "completed" | "cancelled" | "incomplete" | "failed" | "imported";
  revision: number;
  created_ms: number;
  updated_ms: number;
  planned: number;
  finished: number;
  scored: number;
  capture_traces: boolean;
  error?: string;
};
type Saved = { summary: Summary; cohorts: Cohort[] };
export const Connection = createContext<{ status?: Status; byCohort: Map<string, Summary> }>({
  byCohort: new Map(),
});

export async function request<T>(path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  if (!connected)
    throw Error(tr("离线页面无法访问运行器。", "The offline page cannot access the runner."));
  const response = await fetch(root + path, {
    signal,
    ...(body !== undefined
      ? {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        }
      : {}),
  });
  if (!response.ok) {
    const json = await response.json().catch(() => null);
    throw Error(json?.error?.message ?? "Bench HTTP " + response.status);
  }
  return response.json();
}

const pageSize = 20;
export function useService(focus: string | null) {
  const [status, setStatus] = useState<Status>();
  const [error, setError] = useState("");
  const [saved, save] = useState<Saved[]>([]);
  const [more, setMore] = useState(false);
  const [pages, setPages] = useState(1);
  const [revise, rerun] = useState(0);
  const cache = useRef(new Map<string, Saved>());
  const revision = useRef("");
  const refresh = useCallback(() => rerun((n) => n + 1), []);
  const switched = useCallback(() => {
    cache.current.clear();
    save([]);
    setPages(1);
    setMore(false);
    refresh();
  }, [refresh]);
  useEffect(() => {
    if (!connected) return;
    let timer = 0;
    const ac = new AbortController();
    const get = <T>(path: string) => request<T>(path, undefined, ac.signal);
    async function read() {
      let interval = 12000;
      try {
        const info = await get<Status>("/status");
        if (ac.signal.aborted) return;
        if (info.base !== base)
          throw Error(
            tr(
              "当前评测器与前端的源码版本不同，请重新加载。",
              "The runner and dashboard use different source revisions. Reload the page.",
            ),
          );
        setStatus(info);
        if (revision.current !== info.storage_revision || !info.storage_connected) {
          cache.current.clear();
          save([]);
          setMore(false);
          revision.current = info.storage_revision;
        }
        if (!info.storage_connected) {
          setError("");
          return;
        }
        const rows: Summary[] = [];
        for (let p = 0; p < pages; p++) {
          const part = await get<Summary[]>("/runs?limit=" + (pageSize + 1) + "&offset=" + p * pageSize);
          rows.push(...part.slice(0, pageSize));
          if (p === pages - 1 || part.length <= pageSize) {
            setMore(part.length > pageSize);
            break;
          }
        }
        const unique = Array.from(new Map(rows.map((s) => [s.id, s])).values());
        const result: Saved[] = [];
        for (const s of unique) {
          const known = cache.current.get(s.id);
          if (known?.summary.revision === s.revision) {
            result.push(known);
            continue;
          }
          const cohorts = s.finished ? readReport(await get("/runs/" + s.id + "/report")) : [];
          result.push({ summary: s, cohorts });
        }
        // Search can link directly to a run outside the current page.
        let warning = "";
        if (focus && /^[a-f0-9-]{36}$/.test(focus) && !unique.some((s) => s.id === focus)) {
          try {
            const job = await get<{ summary: Summary; report: unknown }>("/runs/" + focus);
            result.push({
              summary: job.summary,
              cohorts: job.summary.finished ? readReport(job.report) : [],
            });
          } catch (e) {
            if (ac.signal.aborted) return;
            // A deep link from another database must not hide the current run list.
            cache.current.delete(focus);
            warning = e instanceof Error ? e.message : tr("找不到指定的运行记录。", "Run not found.");
          }
        }
        if (ac.signal.aborted) return;
        // Keep previously opened cohorts available in the comparison picker.
        for (const item of result) cache.current.set(item.summary.id, item);
        save(
          Array.from(cache.current.values()).sort((a, b) => b.summary.created_ms - a.summary.created_ms),
        );
        setError(warning);
        if (info.active || result.some((s) => s.summary.state === "running")) interval = 2000;
      } catch (e) {
        if (!ac.signal.aborted)
          setError(e instanceof Error ? e.message : tr("无法连接评测器", "Cannot connect to the runner"));
      } finally {
        if (!ac.signal.aborted) timer = window.setTimeout(read, interval);
      }
    }
    void read();
    return () => {
      ac.abort();
      clearTimeout(timer);
    };
  }, [revise, pages, focus]);

  const byCohort = new Map<string, Summary>();
  for (const item of saved) for (const c of item.cohorts) byCohort.set(c.id, item.summary);
  const launched = (id: string) => {
    refresh();
    location.hash = "#/jobs/" + id;
  };
  return {
    saved,
    status,
    refresh,
    switched,
    launched,
    more,
    older: () => setPages((p) => p + 1),
    byCohort,
    error,
  };
}
export type Service = ReturnType<typeof useService>;
