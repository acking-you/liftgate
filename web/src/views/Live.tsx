import * as React from "react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, BotMessageSquare, Brain, CircleAlert, Info, MessagesSquare, PanelRight, ScrollText } from "lucide-react";
import { CodeBlock, ProseBlock } from "@/components/CodeBlock";
import { ImagePreview } from "@/components/RichContent";
import { ModelRoute, PhasePill } from "@/components/TaskSheet";
import { ToolGlyph, ToolInputView, ToolOutputView } from "@/components/ToolExchange";
import { Button, Disclosure, Dot, EmptyState, HarnessBadge, Latency, Note, Pill, Tag } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { previewEvidence, taskEvidence } from "@/lib/assistant/evidence";
import { ApiError, errorMessage } from "@/lib/api";
import { formatBytes, formatNumber, formatSmartTime } from "@/lib/format";
import type { CodeLanguage } from "@/lib/highlight";
import { useI18n } from "@/lib/i18n";
import { type ChatItem, type LiveThread, buildChat, groupThreads, isContextText, splitFences } from "@/lib/live";
import { classifyTool, outputReportsFailure } from "@/lib/toolcalls";
import type { LiveConversation, TaskSnapshot } from "@/types/telemetry";
import type { ViewProps } from "@/views/types";

/** Rows mounted at first; earlier ones are a click away. */
const SHOWN_ROWS = 80;
/** How often an open conversation is read while it may still change. */
const POLL_MS = 1000;
/** How often the page renews the gateway's watch (it lapses after 30 s). */
const WATCH_MS = 10_000;
/** Turns of one conversation looked at for a kept copy, newest first. */
const LOOKBACK_TURNS = 4;

function codeLanguage(lang: string): CodeLanguage {
  const l = lang.toLowerCase();
  if (["js", "jsx", "ts", "tsx", "javascript", "typescript", "mjs"].includes(l)) return "js";
  if (["py", "python"].includes(l)) return "py";
  if (["sh", "bash", "zsh", "shell", "console", "shellscript"].includes(l)) return "sh";
  if (l === "json" || l === "jsonc") return "json";
  if (["xml", "html", "svg"].includes(l)) return "xml";
  return "text";
}

/** A reply with its fenced code blocks shown as code and the rest as wrapped text. */
function ChatText({ text, live = false }: { text: string; live?: boolean }): React.JSX.Element {
  const segments = useMemo(() => splitFences(text), [text]);
  return (
    <div className="flex min-w-0 flex-col gap-2">
      {segments.map((seg, i) =>
        seg.kind === "code" ? (
          <CodeBlock key={i} code={seg.code} language={codeLanguage(seg.lang)} maxHeight={360} />
        ) : (
          <p key={i} className="m-0 whitespace-pre-wrap break-words text-[13.5px] leading-[1.65] text-fg">
            {seg.text.replace(/^\n+|\n+$/g, "")}
            {live && i === segments.length - 1 && <span className="lg-caret" aria-hidden="true" />}
          </p>
        ),
      )}
      {live && (segments.length === 0 || segments[segments.length - 1]?.kind === "code") && (
        <span className="lg-caret" aria-hidden="true" />
      )}
    </div>
  );
}

function ToolRow({ item }: { item: Extract<ChatItem, { kind: "tool" }> }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.live;
  const failed = item.state === "failed";
  const excerpt = (item.arguments || item.output || "").slice(0, 140).replace(/\s+/g, " ");
  return (
    <Disclosure
      tone={failed ? "err" : undefined}
      head={
        <>
          <ToolGlyph kind={classifyTool(item.name)} failed={failed} size="sm" />
          <span className="lg-num flex-none text-fg">{item.name || t.result}</span>
          {item.state === "pending" && <Pill tone="accent">{t.toolPending}</Pill>}
          {failed && <Pill tone="err">{t.toolFailed}</Pill>}
          <span className="lg-clip lg-num min-w-0 flex-1 text-[11.5px] text-fg-4">{excerpt}</span>
        </>
      }
    >
      <div className="flex min-w-0 flex-col gap-2">
        {item.arguments && (
          <ToolInputView toolName={item.name} raw={item.arguments} label={t.args} maxHeight={320} />
        )}
        {item.output !== null && (
          <ToolOutputView
            toolName={item.name || undefined}
            blocks={[{ type: "text", bytes: item.output.length, text: item.output }]}
            failed={failed}
            maxHeight={320}
          />
        )}
      </div>
    </Disclosure>
  );
}

function Reasoning({ text, live = false }: { text: string; live?: boolean }): React.JSX.Element {
  const { m } = useI18n();
  return (
    <Disclosure
      head={
        <>
          <Brain className="h-3.5 w-3.5 flex-none text-fg-3" />
          <span className="flex-none font-medium text-fg-2">{live ? m.live.thinkingLive : m.live.thinking}</span>
          {live && <Dot tone="accent" live />}
          <span className="lg-clip min-w-0 flex-1 text-[11.5px] text-fg-4">{text.slice(-140).replace(/\s+/g, " ")}</span>
        </>
      }
      meta={formatBytes(text.length)}
    >
      <ProseBlock text={text} title={m.live.thinking} maxHeight={280} />
    </Disclosure>
  );
}

function ChatRow({ item }: { item: ChatItem }): React.JSX.Element {
  const { m } = useI18n();
  switch (item.kind) {
    case "user":
      return (
        <div className="flex justify-end pl-[12%]">
          <div className="flex min-w-0 flex-col gap-2 rounded-[14px] rounded-br-[4px] bg-accent-solid px-3.5 py-2.5 text-white">
            {item.texts.map((text, i) => (
              <p key={i} className="m-0 whitespace-pre-wrap break-words text-[13.5px] leading-[1.6]">
                {text.trim()}
              </p>
            ))}
            {item.images.map((img, i) => (
              <ImagePreview key={i} mediaType={img.media_type} data={img.data} base64Bytes={img.base64_bytes} />
            ))}
          </div>
        </div>
      );
    case "context":
      return (
        <div className="flex justify-center">
          <div className="w-full max-w-[560px]">
            <Disclosure
              head={
                <>
                  <ScrollText className="h-3.5 w-3.5 flex-none text-fg-3" />
                  <span className="flex-none text-fg-2">{m.live.context}</span>
                  <span className="lg-clip min-w-0 flex-1 text-[11.5px] text-fg-4">
                    {item.texts[0]?.trim().slice(0, 80)}
                  </span>
                </>
              }
              meta={formatBytes(item.texts.reduce((sum, text) => sum + text.length, 0))}
            >
              <div className="flex flex-col gap-2">
                {item.texts.map((text, i) => (
                  <ProseBlock key={i} text={text} title={m.live.context} maxHeight={280} />
                ))}
              </div>
            </Disclosure>
          </div>
        </div>
      );
    case "assistant":
      return <ChatText text={item.text} />;
    case "reasoning":
      return <Reasoning text={item.text} />;
    case "image":
      return <ImagePreview mediaType={item.part.media_type} data={item.part.data} base64Bytes={item.part.base64_bytes} />;
    case "tool":
      return <ToolRow item={item} />;
  }
}

/**
 * Reads the newest kept turn of a conversation: its messages once (again only when the gateway
 * replaces them), then just the streamed answer every second while it runs.
 */
function useKeptTurn(thread: LiveThread | null): {
  kept: LiveConversation | null;
  keptTask: TaskSnapshot | null;
  error: string | null;
} {
  const { client } = useGateway();
  const threadRef = useRef(thread);
  threadRef.current = thread;
  const cache = useRef(new Map<string, LiveConversation>());
  const missing = useRef(new Set<string>());
  const [, setVersion] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const key = thread?.key ?? null;

  useEffect(() => {
    setError(null);
    cache.current.clear();
    missing.current.clear();
    if (key === null) return;
    let cancelled = false;
    let timer: number | undefined;
    const run = async (): Promise<void> => {
      const turns = threadRef.current?.turns.slice(0, LOOKBACK_TURNS) ?? [];
      const target = turns.find((turn) => !missing.current.has(turn.task_id));
      const cached = target ? cache.current.get(target.task_id) : undefined;
      const settled = cached?.finished === true && target?.finished_at_unix_ms !== null;
      if (target && !settled) {
        try {
          let conv = await client.liveConversation(target.task_id, cached === undefined);
          if (cached && conv.history_revision !== cached.history_revision) {
            conv = await client.liveConversation(target.task_id, true);
          } else if (cached) {
            conv = { ...conv, messages: cached.messages };
          }
          if (cancelled) return;
          cache.current.set(target.task_id, conv);
          // Keep only the turns still looked at, so browsing many conversations holds no more.
          const lookedAt = new Set(turns.map((turn) => turn.task_id));
          for (const id of cache.current.keys()) if (!lookedAt.has(id)) cache.current.delete(id);
          setError(null);
          setVersion((v) => v + 1);
        } catch (err) {
          if (cancelled) return;
          if (err instanceof ApiError && err.status === 404) {
            // Started before the page was watching, or evicted: try the turn before it.
            missing.current.add(target.task_id);
            setVersion((v) => v + 1);
            timer = window.setTimeout(() => void run(), 0);
            return;
          }
          setError(errorMessage(err));
        }
      }
      if (!cancelled) timer = window.setTimeout(() => void run(), POLL_MS);
    };
    void run();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, key]);

  const keptTask =
    thread?.turns.slice(0, LOOKBACK_TURNS).find((turn) => cache.current.has(turn.task_id) && !missing.current.has(turn.task_id)) ??
    null;
  return { kept: keptTask ? (cache.current.get(keptTask.task_id) ?? null) : null, keptTask, error };
}

function ThreadRow({
  thread,
  selected,
  onSelect,
}: {
  thread: LiveThread;
  selected: boolean;
  onSelect: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const task = thread.newest;
  const prompt = [...thread.turns].reverse().find(({ prompt_preview: text }) =>
    !isContextText(text, false) && !/^\s*(?:\[|<)?(?:tool[_ -]?(?:result|output)|function_call_output)\b/i.test(text),
  )?.prompt_preview;
  return (
    <button
      type="button"
      className="flex w-full cursor-pointer flex-col gap-1 rounded-[10px] border px-3 py-2.5 text-left transition-colors hover:bg-hover"
      style={{
        borderColor: selected ? "var(--lg-accent)" : "transparent",
        background: selected ? "var(--lg-accent-soft)" : undefined,
        opacity: thread.running || selected ? 1 : 0.78,
      }}
      aria-current={selected ? "true" : undefined}
      onClick={onSelect}
    >
      <span className="flex min-w-0 items-center gap-1.5">
        {thread.running && <Dot tone="accent" live />}
        {task.harness_profile ? (
          <HarnessBadge id={task.harness_profile} className="text-[12px] text-fg-2" />
        ) : (
          <span className="text-[12px] text-fg-2">{task.provider_id}</span>
        )}
        <span className="lg-num lg-clip min-w-0 flex-1 text-[11.5px] text-fg-3">{task.resolved_model}</span>
      </span>
      <span className="line-clamp-2 text-[12.5px] text-fg">{prompt || m.live.noPrompt}</span>
      <span className="lg-num text-[11px] text-fg-4">
        {m.live.turns(thread.turns.length)} · {formatSmartTime(task.started_at_unix_ms)}
      </span>
    </button>
  );
}

export function LiveView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.live;

  const threads = useMemo(
    () => groupThreads([...(snapshot?.active_tasks ?? []), ...(snapshot?.recent_tasks ?? [])]),
    [snapshot],
  );
  const [query, setQuery] = useState("");
  const filter = query.trim().toLowerCase();
  const visible = filter
    ? threads.filter((th) =>
        th.turns.some((turn) =>
          [turn.prompt_preview, turn.task_id, turn.provider_id, turn.harness_profile, turn.resolved_model, th.key].some(
            (value) => value?.toLowerCase().includes(filter),
          ),
        ),
      )
    : threads;
  // The rail follows a session. A task deep link must stay pinned even as new turns arrive.
  const followKey = arg?.startsWith("thread:") ? arg.slice(7) : null;
  const thread = arg
    ? threads.find((th) => (followKey ? th.key === followKey : th.turns.some((turn) => turn.task_id === arg)))
    : threads[0];
  const pinned = !followKey && arg ? thread?.turns.find((turn) => turn.task_id === arg) : null;
  const selected =
    pinned && thread ? { ...thread, key: "turn:" + pinned.task_id, newest: pinned, turns: [pinned] } : (thread ?? null);
  const running = visible.filter((th) => th.running);
  const finished = visible.filter((th) => !th.running).slice(0, filter ? 60 : 12);

  // While the page is open the gateway keeps copying new turns; it stops 30 s after we leave.
  useEffect(() => {
    const renew = (): void => {
      client.liveConversations().catch(() => undefined);
    };
    renew();
    const id = window.setInterval(renew, WATCH_MS);
    return () => window.clearInterval(id);
  }, [client]);

  const { kept, keptTask, error } = useKeptTurn(selected);
  const current = selected?.newest ?? null;
  const currentKept = kept !== null && keptTask?.task_id === current?.task_id;
  const items = useMemo(
    () => buildChat(kept?.messages ?? [], (output, isError) => isError || outputReportsFailure(output)),
    [kept?.messages],
  );
  const [showAll, setShowAll] = useState(false);
  useEffect(() => setShowAll(false), [selected?.key]);
  const shownItems = showAll ? items : items.slice(-SHOWN_ROWS);
  const hiddenRows = items.length - shownItems.length;

  const live = current !== null && current.finished_at_unix_ms === null;
  const output = currentKept ? (kept?.output ?? "") : (current?.output_tail ?? current?.output_preview ?? "");
  const reasoning = currentKept ? (kept?.reasoning ?? "") : "";
  const outputDropped = currentKept
    ? (kept?.output_dropped_bytes ?? 0) > 0
    : current?.output_tail != null && (current?.output_chars ?? 0) > output.length;
  // A previous turn's copy ends with what it was asked; its answer streamed separately.
  const previousAnswer = !currentKept && kept ? kept.output : "";
  const showCurrentAnswer = current !== null && (currentKept ? true : live || output.length > 0);

  // Follow the end as it grows, unless the reader scrolled up.
  const scroller = useRef<HTMLDivElement>(null);
  const [following, setFollowing] = useState(true);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && following) el.scrollTop = el.scrollHeight;
  }, [following, items.length, output, reasoning, previousAnswer, selected?.key]);
  useEffect(() => setFollowing(true), [selected?.key]);

  return (
    <div className="grid min-w-0 gap-4 lg:grid-cols-[300px_minmax(0,1fr)]">
      <nav
        className="lg-card flex min-w-0 flex-col gap-1 p-2 [&>*]:shrink-0 max-h-[35svh] overflow-y-auto lg:max-h-[calc(100vh-150px)]"
        aria-label={t.railAria}
      >
        <input
          className="lg-input w-full shrink-0"
          type="search"
          value={query}
          placeholder={t.intent}
          aria-label={t.intent}
          onChange={(ev) => setQuery(ev.target.value)}
        />
        {threads.length > 0 && !visible.length && <EmptyState title={t.noMatch} />}
        {threads.length === 0 ? (
          <EmptyState icon={<MessagesSquare />} title={t.empty} hint={t.emptyHint} />
        ) : (
          <>
            {running.length > 0 && <div className="lg-nav-label px-2 pt-1">{t.running}</div>}
            {running.map((th) => (
              <ThreadRow
                key={th.key}
                thread={th}
                selected={th.key === thread?.key}
                onSelect={() => navigate("live", "thread:" + th.key)}
              />
            ))}
            {finished.length > 0 && <div className="lg-nav-label px-2 pt-2">{t.recent}</div>}
            {finished.map((th) => (
              <ThreadRow
                key={th.key}
                thread={th}
                selected={th.key === thread?.key}
                onSelect={() => navigate("live", "thread:" + th.key)}
              />
            ))}
          </>
        )}
      </nav>

      <section className="lg-card flex h-[82svh] min-h-[500px] min-w-0 flex-col lg:h-[calc(100vh-150px)]">
        {current === null ? (
          <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6">
            <EmptyState icon={<MessagesSquare />} title={arg ? t.expired : t.empty} hint={arg ?? t.emptyHint} />
            {arg && <Button onClick={() => navigate("live")}>{t.browse}</Button>}
          </div>
        ) : (
          <>
            <header className="lg-card-head flex-wrap gap-2">
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                <PhasePill phase={current.phase} />
                {current.harness_profile && (
                  <HarnessBadge id={current.harness_profile} className="text-[12.5px] text-fg-2" />
                )}
                <span className="text-[12.5px] text-fg-2">
                  <ModelRoute task={current} />
                </span>
                <span className="flex items-center gap-1 text-[12px] text-fg-3">
                  <Latency ms={current.elapsed_ms} kind="elapsed" pending={live} />
                </span>
                {current.usage && <Tag>{formatNumber(current.usage.totalTokens)} tok</Tag>}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {!following && (
                  <Button size="sm" onClick={() => setFollowing(true)}>
                    <ArrowDown />
                    {t.jumpLatest}
                  </Button>
                )}
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => previewEvidence(client, taskEvidence(current, snapshot?.gateway_version ?? ""))}
                >
                  <BotMessageSquare />
                  {m.chat.assistant}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => navigate("overview", current.task_id)}>
                  <PanelRight />
                  {t.details}
                </Button>
              </div>
            </header>
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-line px-4 py-2 text-xs text-fg-3">
              <select
                className="lg-input max-w-full sm:max-w-56"
                aria-label={t.turn}
                value={pinned?.task_id ?? ""}
                onChange={(ev) => navigate("live", ev.target.value || "thread:" + thread?.key)}
              >
                <option value="">{t.follow}</option>
                {thread?.turns.map((turn) => (
                  <option key={turn.task_id} value={turn.task_id}>
                    {new Date(turn.started_at_unix_ms).toLocaleTimeString()} · {turn.task_id}
                  </option>
                ))}
              </select>
              {current.route_graph && (
                <span className="lg-clip">
                  {current.route_graph} → {current.provider_id ?? "…"}
                </span>
              )}
              <span>
                TTFT <Latency ms={current.ttft_ms} kind="ttft" />
              </span>
              <span>
                {t.calls} {current.client_tool_calls.length}
              </span>
              {current.native_web_searches > 0 && (
                <span>
                  {t.search} {current.native_web_searches}
                </span>
              )}
            </div>
            {current.error_message && <Note tone="err">{current.error_message}</Note>}

            <div
              ref={scroller}
              className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-5 py-4 [&>*]:shrink-0"
              onScroll={(ev) => {
                const el = ev.currentTarget;
                const atEnd = el.scrollHeight - el.scrollTop - el.clientHeight < 32;
                if (atEnd !== following) setFollowing(atEnd);
              }}
            >
              {error && (
                <Note tone="err" icon={<CircleAlert />}>
                  {t.loadFailed(error)}
                </Note>
              )}
              {(kept?.omitted_messages ?? 0) > 0 && !showAll && hiddenRows === 0 && (
                <p className="m-0 text-center text-[12px] text-fg-4">{t.omitted(kept?.omitted_messages ?? 0)}</p>
              )}
              {hiddenRows > 0 && (
                <div className="flex justify-center">
                  <Button size="sm" variant="ghost" onClick={() => setShowAll(true)}>
                    {t.earlier(hiddenRows)}
                  </Button>
                </div>
              )}
              {shownItems.map((item) => (
                <ChatRow key={`${kept?.task_id ?? ""}:${item.id}`} item={item} />
              ))}

              {previousAnswer && <ChatText text={previousAnswer} />}
              {!currentKept && keptTask && keptTask.client_tool_calls.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 text-[11.5px] text-fg-3">
                  <span>{t.calledTools}</span>
                  {keptTask.client_tool_calls.map((name, i) => (
                    <Tag key={i}>{name}</Tag>
                  ))}
                </div>
              )}

              {!currentKept && <Note icon={<Info />}>{kept ? t.previousTurn : t.notKept}</Note>}
              {!currentKept && current.prompt_preview.trim() && (
                <ChatRow item={{ kind: "user", id: "current", texts: [current.prompt_preview], images: [] }} />
              )}

              {showCurrentAnswer && (
                <div className="flex min-w-0 flex-col gap-2">
                  {reasoning && <Reasoning text={reasoning} live={live && output.length === 0} />}
                  {outputDropped && output && <span className="text-[11.5px] text-fg-4">{t.outputDropped}…</span>}
                  {output ? (
                    <ChatText text={output} live={live} />
                  ) : live ? (
                    <p className="m-0 flex items-center gap-2 text-[12.5px] text-fg-3">
                      <Dot tone="accent" live />
                      {current.ttft_ms == null ? t.waiting : t.thinkingLive}
                    </p>
                  ) : null}
                  {current.client_tool_calls.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5 text-[11.5px] text-fg-3">
                      <span>{t.calledTools}</span>
                      {current.client_tool_calls.map((name, i) => (
                        <Tag key={i}>{name}</Tag>
                      ))}
                    </div>
                  )}
                </div>
              )}
              {currentKept && kept?.history_truncated && (
                <p className="m-0 text-center text-[11.5px] text-fg-4">{t.truncated}</p>
              )}
            </div>

            <footer className="border-t border-line px-5 py-2 text-[11.5px] text-fg-4">{t.readOnly}</footer>
          </>
        )}
      </section>
    </div>
  );
}
