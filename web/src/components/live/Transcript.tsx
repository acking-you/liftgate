import { taskPhaseLabel } from "@/lib/taskOutput";
import * as React from "react";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, Brain, CircleAlert, ScrollText, Wrench } from "lucide-react";
import { HarnessLogo } from "@/components/Brand";
import { Markdown } from "@/components/chat/Markdown";
import { ProseBlock } from "@/components/CodeBlock";
import { ImagePreview } from "@/components/RichContent";
import { ToolGlyph, ToolInputView, ToolOutputView } from "@/components/ToolExchange";
import { ProviderActivity } from "@/components/ProviderActivity";
import { ToolTrail } from "@/components/ToolTrail";
import { Button, Disclosure, Dot, Loading, Note, Pill } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import type { useLiveTurn } from "@/hooks/useLiveTurn";
import { byteLength, formatBytes, formatSmartTime } from "@/lib/format";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { type ChatItem, buildChat, isContextText, isToolPreview } from "@/lib/live";
import { classifyTool, countBy, outputReportsFailure } from "@/lib/toolcalls";
import type { TaskSnapshot } from "@/types/telemetry";

const SHOWN_ROWS = 80;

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
          <span className="lg-num max-w-[56%] truncate text-fg">{item.name || t.result}</span>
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
            blocks={[{ type: "text", bytes: byteLength(item.output), text: item.output }]}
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
          <span className="lg-clip min-w-0 flex-1 text-[11.5px] text-fg-4">
            {text.slice(-140).replace(/(?:^|\n)#{1,6}\s+|\*\*|__|`/g, " ").replace(/\s+/g, " ")}
          </span>
        </>
      }
      meta={formatBytes(byteLength(text))}
    >
      <div className="lg-md-reasoning">
        <Markdown text={text} />
      </div>
    </Disclosure>
  );
}

function ChatRow({ item }: { item: ChatItem }): React.JSX.Element {
  const { m } = useI18n();
  switch (item.kind) {
    case "user":
      return (
        <div className="flex justify-end pl-[12%]">
          <div className="lg-live-user">
            {item.texts.map((text, i) => (
              <p key={i} className="m-0 whitespace-pre-wrap break-words text-[14px] leading-[1.65]">
                {text.trim()}
              </p>
            ))}
            {item.images.map((img, i) => (
              <ImagePreview
                key={i}
                mediaType={img.media_type}
                declaredMediaType={img.declared_media_type}
                data={img.data}
                base64Bytes={img.base64_bytes}
              />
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
              meta={formatBytes(item.texts.reduce((sum, text) => sum + byteLength(text), 0))}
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
      return <Markdown text={item.text} />;
    case "reasoning":
      return <Reasoning text={item.text} />;
    case "image":
      return (
        <ImagePreview
          mediaType={item.part.media_type}
          declaredMediaType={item.part.declared_media_type}
          data={item.part.data}
          base64Bytes={item.part.base64_bytes}
        />
      );
    case "tool":
      return <ToolRow item={item} />;
  }
}

/** Collapse runs of tool and reasoning blocks together without hiding any prose. */
function History({ items }: { items: ChatItem[] }) {
  const { m } = useI18n();
  const groups: ChatItem[][] = [];
  const activity = (row?: ChatItem) => row?.kind === "tool" || row?.kind === "reasoning";
  for (const item of items) {
    const previous = groups.at(-1);
    if (activity(item) && previous && activity(previous[0])) previous.push(item);
    else groups.push([item]);
  }
  return groups.map((group) => {
    const calls = group.filter((row) => row.kind === "tool");
    const rows = group.map((item) => <ChatRow key={item.id} item={item} />);
    if (group.length < 2 || !calls.length) return rows;
    const failures = calls.filter((row) => row.state === "failed").length;
    const names = countBy(calls, (r) => r.name || m.live.result)
      .map(([name, n]) => name + (n === 1 ? "" : " ×" + n)).join("  ·  ");
    return (
      <Disclosure key={group[0]?.id}
        head={<><Wrench className="size-3.5 shrink-0" />
          <span className="shrink-0 font-medium">{m.live.calls} · {calls.length}</span>
          <span className="truncate font-mono text-[11.5px] text-fg-3">{names}</span></>}
        meta={failures ? <Pill tone="err">{m.live.toolFailed} {failures}</Pill> : null}>
        <div className="flex min-w-0 flex-col gap-2">{rows}</div>
      </Disclosure>
    );
  });
}

function Prompt({ task }: { task: TaskSnapshot }) {
  const text = task.prompt_preview.trim();
  if (!text) return null;
  if (isToolPreview(text)) {
    return <ToolRow item={{ kind: "tool", id: task.task_id, name: "", arguments: "", output: text, state: outputReportsFailure(text) ? "failed" : "ok" }} />;
  }
  if (isContextText(text, false)) return <ChatRow item={{ kind: "context", id: task.task_id, texts: [text] }} />;
  return <ChatRow item={{ kind: "user", id: task.task_id, texts: [text], images: [] }} />;
}

function Author({ task }: { task: TaskSnapshot }) {
  return (
    <div className="lg-live-author">
      <HarnessLogo id={task.harness_profile} size={18} />
      <strong>{task.harness_profile ? harnessMeta(task.harness_profile).label : task.provider_id}</strong>
      <span className="truncate">{task.resolved_model}</span>
      <span className="lg-num">{formatSmartTime(task.started_at_unix_ms)}</span>
    </div>
  );
}

/** No copy available: preserve chronological order and speaker roles from
 * request summaries. Never display a tool result as the user's prompt. */
function Earlier({ tasks }: { tasks: TaskSnapshot[] }) {
  return tasks.map((task) => (
    <div className="lg-live-entry" key={task.task_id}>
      <Prompt task={task} />
      <Author task={task} />
      {task.output_preview && <Markdown text={task.output_preview} />}
      {task.error_message && <Note tone="err">{task.error_message}</Note>}
      <ToolTrail task={task} />
    </div>
  ));
}

export function Transcript({ current, turns, turn, onHold }: {
  onHold: (paused: boolean) => void;
  current: TaskSnapshot;
  turns: TaskSnapshot[];
  turn: ReturnType<typeof useLiveTurn>;
}) {
  const { m } = useI18n();
  const { callsByTask } = useGateway();
  const t = m.live;
  const taskId = current.task_id;
  const live = current.finished_at_unix_ms == null;
  const items = useMemo(() => buildChat(turn.messages ?? [], (output, error) => error || outputReportsFailure(output)), [turn.messages]);
  const previous = turn.source === "preview" ? turns.slice(1).reverse() : [];
  const [limit, setLimit] = useState(SHOWN_ROWS);
  const hidden = Math.max(0, Math.max(items.length, previous.length) - limit);
  const scroller = useRef<HTMLDivElement>(null);
  const anchor = useRef<number | null>(null);
  const [following, setFollowing] = useState(true);
  const callCount = callsByTask.get(taskId)?.length ?? 0;
  const followOutput = (next: boolean) => {
    if (next !== following) {
      setFollowing(next);
      onHold(!next);
    }
  };
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !following) return;
    // Viewport changes can reflow a settled reply with no new stream event.
    const observer = new ResizeObserver(() => { el.scrollTop = el.scrollHeight; });
    observer.observe(el);
    return () => observer.disconnect();
  }, [following]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    if (anchor.current !== null) {
      el.scrollTop = el.scrollHeight - anchor.current;
      anchor.current = null;
    } else if (following) el.scrollTop = el.scrollHeight;
  }, [following, items, limit, turn.output, turn.reasoning, turn.loading, callCount, taskId]);

  return (
    <div className="lg-live-transcript">
      <div className="lg-live-scroll" ref={scroller} onScroll={(ev) => {
        const el = ev.currentTarget;
        followOutput(el.scrollHeight - el.scrollTop - el.clientHeight < 40);
      }}>
        <div className="lg-live-column">
          {turn.error && <Note tone="err" icon={<CircleAlert />}>{t.loadFailed(turn.error)}</Note>}
          {turn.loading && !turn.messages ? <Loading /> : <>
            {hidden > 0 && <div className="text-center">
              <Button size="sm" variant="ghost" onClick={() => {
                const el = scroller.current;
                if (el) anchor.current = el.scrollHeight - el.scrollTop;
                followOutput(false);
                setLimit((n) => n + SHOWN_ROWS);
              }}>{t.earlier(Math.min(hidden, SHOWN_ROWS))}</Button>
            </div>}
            {!hidden && turn.omitted > 0 && <div className="lg-live-hint">{t.omitted(turn.omitted)}</div>}
            {turn.truncated && <div className="lg-live-hint">{t.truncated}</div>}
            {items.length > 0 ? <History items={items.slice(-limit)} /> : <>
              <Earlier tasks={previous.slice(-limit)} />
              <Prompt task={current} />
            </>}
            <div className="lg-live-entry" key={taskId}>
              <Author task={current} />
              {turn.reasoning && <Reasoning text={turn.reasoning} live={live && !turn.output} />}
              <ProviderActivity taskId={taskId} />
              {turn.clipped && <span className="lg-live-hint">{t.outputDropped}</span>}
              {turn.output && <Markdown text={turn.output} />}
              {live && (turn.output ? <span className="lg-caret" /> :
                <div className="flex items-center gap-2 text-xs text-fg-3">
                  <Dot tone="accent" live />{current.ttft_ms == null ? t.waiting : taskPhaseLabel(current, m)}
                </div>)}
              {current.error_message && <Note tone="err" icon={<CircleAlert />}>{current.error_message}</Note>}
              <ToolTrail task={current} includeHosted={false} />
              {!live && !turn.output && !current.error_message && !callCount && !current.client_tool_calls.length &&
                <div className="lg-live-hint">{t.noOutput}</div>}
            </div>
          </>}
        </div>
      </div>
      {!following && <div className="lg-live-jump">
        <Button size="sm" onClick={() => followOutput(true)}><ArrowDown />{t.jumpLatest}</Button>
      </div>}
    </div>
  );
}
