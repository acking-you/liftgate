import { useState } from "react";
import { Button, Card, Note, Pill, Select } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { ApiError, errorMessage, type ResourceOverrides, type ResourceSettings } from "@/lib/api";
import { useI18n } from "@/lib/i18n";

const groups = {
  turns: ["max_active_turns", "max_queued_turns", "queue_timeout_secs", "max_inflight_requests", "turn_timeout_secs",
    "claude_slots", "claude_idle_secs", "claude_tool_wait_secs"],
  memory: ["low_memory", "runtime_threads", "max_workers", "lazy_workers", "process_per_session", "agy_heap_mib", "agy_cpus",
    "allocator_eager_commit", "allocator_purge_ms", "allocator_collect_interval", "allocator_park_ms",
    "min_start_mib", "critical_mib", "pressure_mib", "pressure_samples", "memory_poll_ms"],
  host: ["host_sample_ms", "terminal_sessions", "terminal_scrollback_kib", "terminal_idle_secs"],
  storage: ["snapshot_interval_ms", "max_body_bytes", "max_line_bytes", "channel_capacity", "max_idle_sessions", "max_stored_responses"],
  probes: ["idle_session_secs", "park_idle_worker", "quota_warmup", "quota_guard", "agy_quota_acp", "agy_usage", "version_probes",
    "catalog_timeout_secs", "catalog_backoff_secs", "worker_stop_secs"],
} as const;

type Group = keyof typeof groups;
type Draft = Record<string, string>;

function asDraft(saved: ResourceOverrides): Draft {
  return Object.fromEntries(Object.entries(saved).map(([key, value]) => [key, String(value)]));
}

export function ResourceSettingsCard(): React.JSX.Element | null {
  const { client } = useGateway();
  const query = useResource(client.resources?.bind(client) ?? null, client);
  const { m } = useI18n();
  if (query.status === "error") return (
    <Note tone="err">
      {query.error} <Button size="sm" onClick={query.reload}>{m.resources.retry}</Button>
    </Note>
  );
  if (!query.data || !client.saveResources) return null;
  return <Editor key={client.origin} initial={query.data} />;
}

function Editor({ initial }: { initial: ResourceSettings }): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.resources;
  const [state, setState] = useState(initial);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { active, next } = state;
  const machine = active.machine;
  const memory = Math.min(machine.physical_mib ?? Infinity, machine.cgroup_mib ?? Infinity);
  const ram = Number.isFinite(memory) ? `${memory} MiB` : "—";
  const current = active.effective;
  const custom = [next.saved, next.environment, next.command_line].some((layer) => Object.keys(layer).length > 0);
  const display = (v: boolean | number | undefined): string =>
    typeof v === "boolean" ? (v ? t.on : t.off) : String(v ?? "—");

  const save = async (): Promise<void> => {
    if (!draft || busy || !client.saveResources) return;
    const saved: ResourceOverrides = {};
    for (const [key, raw] of Object.entries(draft)) {
      if (!raw.trim()) continue;
      if (raw === "true" || raw === "false") saved[key] = raw === "true";
      else if (/^\d+$/.test(raw) && Number.isSafeInteger(Number(raw))) saved[key] = Number(raw);
      else { setError(t.number); return; }
    }
    setBusy(true);
    setError(null);
    try {
      setState(await client.saveResources(next.saved, saved));
      setDraft(null);
    } catch (err) {
      setError(err instanceof ApiError && err.status === 409 ? t.changed : errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const reload = async (): Promise<void> => {
    if (!client.resources || busy) return;
    setBusy(true);
    try {
      const updated = await client.resources();
      setState(updated);
      setDraft(asDraft(updated.next.saved));
      setError(null);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title={t.title}
      sub={t.service(ram, machine.cpus)}
      actions={<Pill tone={state.restart_required ? "warn" : "neutral"}>
        {state.restart_required ? t.restart : custom ? t.custom : t.automatic}
      </Pill>}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-[13px] text-fg-2">
          {t.summary(current.max_active_turns ? String(current.max_active_turns) : t.unlimited,
            Number(current.max_queued_turns), `${Number(current.max_body_bytes) / 1048576} MiB`)}
        </span>
        {!draft && (
          <Button size="sm" onClick={() => setDraft(asDraft(next.saved))}>{t.edit}</Button>
        )}
      </div>

      {draft && (
        <div className="mt-3 flex flex-col gap-3">
          <p className="lg-hint m-0">{t.hint}</p>
          {(Object.keys(groups) as Group[]).filter((group) => groups[group].some((key) => key in current)).map((group) => (
            <details key={group} open={group === "turns"} className="border-t border-line pt-2">
              <summary className="cursor-pointer text-[13px] font-medium">{t.groups[group]}</summary>
              <div className="mt-2 grid grid-cols-[1fr_minmax(6rem,38%)] items-center gap-x-2 gap-y-2.5">
                {groups[group].filter((key) => key in current).map((key) => {
                  const value = draft[key] ?? "";
                  const source = key in next.command_line ? t.flag : key in next.environment ? t.env : null;
                  const fallback = display(key in next.saved ? next.defaults[key] : next.effective[key]);
                  const label = t.labels[key];
                  const change = (raw: string) => setDraft({ ...draft, [key]: raw });
                  return (
                    <label key={key} className="contents">
                      <span className="min-w-0 text-[13px] text-fg-2" title={key}>
                        {label}
                        <span className="mt-0.5 block text-[11px] text-fg-3">
                          {t.current} {display(current[key])}
                          {next.effective[key] !== current[key] && ` · ${t.next} ${display(next.effective[key])}`}
                          {source && ` · ${source}`}
                        </span>
                      </span>
                      {typeof current[key] === "boolean" ? (
                        <Select ariaLabel={label} value={value} onChange={change} disabled={busy}
                          options={[
                            { value: "", label: `${t.automatic} · ${fallback}` },
                            { value: "true", label: t.on },
                            { value: "false", label: t.off },
                          ]} />
                      ) : (
                        <input className="lg-input min-w-0" aria-label={label} type="text" inputMode="numeric"
                          placeholder={`${t.automatic} · ${fallback}`} disabled={busy}
                          value={value} onChange={(e) => change(e.target.value)} />
                      )}
                    </label>
                  );
                })}
              </div>
            </details>
          ))}
          <p className="lg-hint m-0">{t.zero}</p>
          {error && <Note tone="err">
            {error} <Button size="sm" disabled={busy} onClick={() => void reload()}>{t.retry}</Button>
          </Note>}
          <div className="flex flex-wrap gap-1">
            <Button size="sm" disabled={busy} variant="ghost" onClick={() => setDraft({})}>{t.reset}</Button>
            <div className="flex-1" />
            <Button size="sm" disabled={busy} onClick={() => { setDraft(null); setError(null); }}>{m.common.cancel}</Button>
            <Button size="sm" disabled={busy} variant="primary" onClick={() => void save()}>{m.common.save}</Button>
          </div>
        </div>
      )}
    </Card>
  );
}
