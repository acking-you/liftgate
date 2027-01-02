import { taskPhaseLabel } from "@/lib/taskOutput";
import { TransportBadge } from "@/components/TransportBadge";
import { useEffect, useMemo, useState } from "react";
import {
  ArrowDownLeft, ArrowUpRight, BotMessageSquare, ChevronLeft, ChevronRight,
  Clock3, FileClock, ListFilter, MessagesSquare, PanelRight, Radio, Search,
  Timer, Wrench, X,
} from "lucide-react";
import { HarnessLogo } from "@/components/Brand";
import { Transcript } from "@/components/live/Transcript";
import "@/components/live/live.css";
import { ModelRoute, PhasePill, TaskCharge } from "@/components/TaskSheet";
import { Button, Dot, EmptyState, Latency } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useLiveTurn } from "@/hooks/useLiveTurn";
import { previewEvidence, taskEvidence } from "@/lib/assistant/evidence";
import { formatCompact, formatSmartTime, taskPromptTokens } from "@/lib/format";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { type LiveThread, groupThreads, threadTitle } from "@/lib/live";
import { taskToolCount } from "@/lib/toolcalls";
import type { TaskSnapshot } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

function ThreadRow({ thread, selected, onSelect }: {
  thread: LiveThread;
  selected: boolean;
  onSelect: () => void;
}) {
  const {m} = useI18n();
  const task = thread.newest;
  const name = task.harness_profile ? harnessMeta(task.harness_profile).label : task.provider_id;
  const title = threadTitle(thread) || m.live.noPrompt;
  return (
    <button type="button" className="lg-live-thread" aria-current={selected || undefined} onClick={onSelect}>
      <span className="flex min-w-0 items-center gap-2 text-[12px] text-fg-2">
        <HarnessLogo id={task.harness_profile} size={17} />
        <span className="truncate font-medium">{name}</span>
        {thread.running && <Dot tone="accent" live />}
        <span className="lg-num ml-auto shrink-0 text-[11px] text-fg-3">{formatSmartTime(task.started_at_unix_ms)}</span>
      </span>
      <span title={title} className="line-clamp-2 [overflow-wrap:anywhere]">{title}</span>
      <span className="flex min-w-0 items-center gap-2 text-[11.5px] text-fg-3">
        <span className="lg-num truncate">{task.resolved_model}</span>
        {task.error_message && <Dot tone="err" />}
        <span className="ml-auto shrink-0">{m.live.turns(thread.turns.length)}</span>
      </span>
    </button>
  );
}

function Metrics({ task }: { task: TaskSnapshot }) {
  const { m } = useI18n();
  const { callsByTask } = useGateway();
  const calls = callsByTask.get(task.task_id);
  const total = taskToolCount(task, calls?.length);
  return (
    <div className="lg-live-metrics">
      <TransportBadge transport={task.tool_transport} />
      <span title={m.overview.col.elapsed}><Clock3 />
        <Latency ms={task.elapsed_ms} kind="elapsed" pending={task.finished_at_unix_ms == null} />
      </span>
      <span><Timer />TTFT <Latency ms={task.ttft_ms} kind="ttft" /></span>
      {task.usage && <span title={m.overview.col.io + " · tokens"}>
        <ArrowDownLeft />{formatCompact(taskPromptTokens(task))}
        <ArrowUpRight />{formatCompact(task.usage.outputTokens)}
      </span>}
      {total > 0 && <a href={"#/tools/" + encodeURIComponent(task.task_id)} title={m.overview.col.toolCalls}>
        <Wrench />{m.live.calls} {total}
      </a>}
      {(task.cost_usd != null || task.credits_milli) ? <TaskCharge task={task} /> : null}
    </div>
  );
}

export function LiveView({ arg, navigate }: ViewProps) {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.live;
  const threads = useMemo(
    () => groupThreads([...(snapshot?.active_tasks ?? []), ...(snapshot?.recent_tasks ?? [])]),
    [snapshot?.active_tasks, snapshot?.recent_tasks],
  );
  const [query, setQuery] = useState("");
  const [railOpen, setRailOpen] = useState(false);
  const filter = query.trim().toLowerCase();
  const visible = filter ? threads.filter((th) => th.turns.some((turn) =>
    [turn.prompt_preview, turn.output_preview, turn.task_id, turn.provider_id, turn.harness_profile, turn.resolved_model, th.key]
      .some((value) => value?.toLowerCase().includes(filter)))) : threads;
  // Scrolling up pauses automatic selection without changing the URL. New turns
  // still arrive in the rail while the reader stays on this request.
  const [held, hold] = useState<string | null>(null);
  const [jump, setJump] = useState(0);
  useEffect(() => { hold(null); }, [arg, client]);
  const followKey = arg?.startsWith("thread:") ? arg.slice(7) : null;
  const selected = arg && !followKey ? arg : null;
  const heldThread = held && !selected ? threads.find((th) => th.turns.some((turn) => turn.task_id === held)) : null;
  const thread = heldThread ?? (arg
    ? threads.find((th) => followKey ? th.key === followKey : th.turns.some((turn) => turn.task_id === selected))
    : visible[0] ?? threads[0]);
  const turns = thread?.turns ?? [];
  const focus = selected ?? (heldThread ? held : null);
  const position = focus ? turns.findIndex((task) => task.task_id === focus) : 0;
  const current = turns[position] ?? null;
  const turn = useLiveTurn(current);
  const follow = (key: string) => {
    hold(null);
    setJump((v) => v + 1);
    setRailOpen(false);
    navigate("live", "thread:" + key);
  };
  const previous = turns[position + 1];
  const next = turns[position - 1];
  const pinned = !!focus;
  const runCount = visible.filter((th) => th.running).length;

  return (
    <section className="lg-live" data-rail={railOpen || !current ? "open" : undefined}>
      <nav className="lg-live-rail" aria-label={t.railAria}>
        <div className="lg-live-rail-head">
          <div className="flex items-center justify-between gap-2">
            <strong className="text-sm text-fg">{t.railAria} <span className="lg-num ml-1 text-xs text-fg-3">{visible.length}</span></strong>
            {current && <button className="lg-btn lg-live-toggle" data-variant="ghost" data-size="sm"
              aria-label={t.closeList} onClick={() => setRailOpen(false)}><X /></button>}
          </div>
          <label className="lg-live-filter">
            <Search className="size-3.5 shrink-0" />
            <input type="search" value={query} placeholder={t.intent} aria-label={t.intent}
              onChange={(ev) => setQuery(ev.target.value)} />
          </label>
        </div>
        <div className="lg-live-list">
          {threads.length === 0 && <EmptyState icon={<MessagesSquare />} title={t.empty} hint={t.emptyHint} />}
          {threads.length > 0 && !visible.length && <EmptyState title={t.noMatch} />}
          {visible.map((th, index) => (
            <div key={th.key}>
              {(index === 0 || index === runCount) && <div className="lg-live-group">
                {th.running ? <><Dot tone="accent" live />{t.running} · {runCount}</> : t.recent}
              </div>}
              <ThreadRow thread={th} selected={th.key === thread?.key}
                onSelect={() => follow(th.key)} />
            </div>
          ))}
        </div>
        {arg && !current && <Button onClick={() => navigate("live")}>{t.browse}</Button>}
      </nav>

      <div className="lg-live-reader">
        {current && thread ? (
          <>
            <header className="lg-live-header">
              <div className="flex min-w-0 items-center gap-2">
                <button className="lg-btn lg-live-toggle" data-size="sm" aria-label={t.railAria}
                  onClick={() => setRailOpen(true)}><ListFilter /></button>
                <HarnessLogo id={current.harness_profile} size={25} className="max-sm:hidden" />
                <div className="min-w-0 grow">
                  <div className="flex min-w-0 items-center gap-2">
                    <strong className="truncate text-[15px]">{harnessMeta(current.harness_profile).label}</strong>
                    <PhasePill task={current} />
                  </div>
                  <div className="mt-0.5 truncate text-[12px] text-fg-3" title={current.route_graph ?? undefined}>
                    {current.provider_id} · <ModelRoute task={current} />
                  </div>
                </div>
                <button className="lg-btn" data-variant="ghost" data-size="sm" title={m.chat.assistant}
                  aria-label={m.chat.assistant} onClick={() => previewEvidence(client, taskEvidence(current, snapshot?.gateway_version ?? ""))}>
                  <BotMessageSquare /><span className="max-xl:hidden">{m.chat.assistant}</span>
                </button>
                <button className="lg-btn" data-size="sm" aria-label={t.details} title={t.details}
                  onClick={() => navigate("overview", current.task_id)}>
                  <PanelRight /><span className="max-xl:hidden">{t.details}</span>
                </button>
              </div>
              <Metrics task={current} />
            </header>
            <div className="lg-live-controls">
              <div className="lg-live-pager">
                <button title={t.previous} aria-label={t.previous} disabled={!previous}
                  onClick={() => previous && navigate("live", previous.task_id)}><ChevronLeft /></button>
                <select aria-label={t.turn} value={current.task_id} onChange={(ev) => navigate("live", ev.target.value)}>
                  {turns.map((task, i) => <option key={task.task_id} value={task.task_id}>
                    {t.ordinal(turns.length - i)} · {formatSmartTime(task.started_at_unix_ms)}
                  </option>)}
                </select>
                <button title={t.next} aria-label={t.next} disabled={!next}
                  onClick={() => next && navigate("live", next.task_id)}><ChevronRight /></button>
              </div>
              <div className="lg-live-track" aria-label={t.turn}>
                {turns.slice(Math.max(0, position - 12), Math.max(24, position + 12)).reverse().map((task) =>
                  <button key={task.task_id} aria-label={formatSmartTime(task.started_at_unix_ms)}
                    title={formatSmartTime(task.started_at_unix_ms) + " · " + taskPhaseLabel(task, m)}
                    aria-current={task.task_id === current.task_id}
                    data-state={task.error_message ? "error" : task.finished_at_unix_ms == null ? "running" : undefined}
                    onClick={() => navigate("live", task.task_id)} />)}
              </div>
              <button type="button" className="lg-live-follow" aria-pressed={!pinned} onClick={() => follow(thread.key)}>
                <Radio className="size-3.5" />{pinned ? t.jumpLatest : t.follow}
              </button>
            </div>
            <Transcript key={(selected ?? thread.key) + ":" + jump}
              current={current} turns={turns.slice(position)} turn={turn}
              onHold={(paused) => hold(paused && !selected ? current.task_id : null)} />
            <footer className="lg-live-footer">
              <FileClock className="size-3.5 shrink-0" />
              {turn.source === "capture" ? <a className="lg-link" href={"#/context/" + encodeURIComponent(current.task_id)}>
                {t.capture} <ArrowUpRight />
              </a> : turn.loading ? t.loading : t[turn.source]}
              <span title={t.readOnly} className="truncate">{t.readOnly}</span>
            </footer>
          </>
        ) : <EmptyState icon={<MessagesSquare />} title={arg ? t.expired : t.empty} hint={t.emptyHint} />}
      </div>
    </section>
  );
}
