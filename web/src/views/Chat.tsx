import * as React from "react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowUp, Globe, ImagePlus, MessageSquarePlus, MessagesSquare, Paperclip, Settings2, Square, Trash2, X } from "lucide-react";
import { ChatMessage } from "@/components/chat/ChatMessage";
import { ChatSettingsDialog } from "@/components/chat/ChatSettings";
import { TargetPicker, targetFor } from "@/components/chat/TargetPicker";
import "@/components/chat/chat.css";
import { Dot } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { CHAT_IMAGE_ACCEPT, MAX_CHAT_IMAGES, isChatImage, readChatImage } from "@/lib/chat/images";
import { useChatModels } from "@/lib/chat/models";
import {
  chatGatewayOf,
  deleteConversation,
  lastChatTarget,
  moveConversation,
  onChatGateway,
  regenerateChat,
  sendChatMessage,
  setChatTarget,
  setReplyInstance,
  stopChat,
  useChatState,
} from "@/lib/chat/store";
import { formatBytes, formatSmartTime } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { providerReadiness } from "@/lib/provider";
import type { ChatImage, ChatTarget, Conversation } from "@/types/chat";
import type { ViewProps } from "@/views/types";

/** How close to the bottom (px) still counts as following the reply. */
const FOLLOW_SLACK = 80;

function conversationIdOrNull(arg: string | null, conversations: readonly Conversation[]): string | null {
  return arg && conversations.some((c) => c.id === arg) ? arg : null;
}

function ConversationList({
  conversations,
  running,
  current,
  onOpen,
  onDelete,
}: {
  conversations: readonly Conversation[];
  running: ReadonlySet<string>;
  current: string | null;
  onOpen: (id: string) => void;
  onDelete: (id: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.chat;
  if (conversations.length === 0) return <div className="lg-chat-rail-empty">{t.empty}</div>;
  return (
    <ul className="lg-chat-list">
      {conversations.map((c) => {
        const last = c.messages[c.messages.length - 1];
        const live = running.has(c.id);
        const status =
          live
            ? t.running
            : last?.status === "error"
              ? t.failed
              : last?.status === "stopped"
                ? t.stopped
                : last?.status === "incomplete"
                  ? t.incomplete
                  : null;
        return (
          <li key={c.id} className="lg-chat-list-row">
            <button
              type="button"
              className="lg-chat-list-item"
              aria-current={c.id === current ? "page" : undefined}
              onClick={() => onOpen(c.id)}
            >
              <span className="lg-clip block text-[13px] font-medium text-fg">
                {c.title === "🖼" ? t.untitledImage : c.title}
              </span>
              <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11.5px] text-fg-4">
                {status && (
                  <>
                    <Dot tone={live ? "accent" : last?.status === "error" ? "err" : "neutral"} live={live} />
                    <span className={live ? "text-accent" : last?.status === "error" ? "text-err" : undefined}>
                      {status}
                    </span>
                    <span aria-hidden="true">·</span>
                  </>
                )}
                <span className="lg-num lg-clip">
                  {c.target.model}
                  {c.target.instance ? ` @ ${c.target.instance}` : ""}
                </span>
                <span className="ml-auto flex-none">{formatSmartTime(c.updatedAt)}</span>
              </span>
            </button>
            <button
              type="button"
              className="lg-btn lg-chat-list-del"
              data-size="sm"
              data-variant="ghost"
              data-icon="true"
              title={t.deleteChat}
              aria-label={t.deleteChat}
              onClick={() => onDelete(c.id)}
            >
              <Trash2 />
            </button>
          </li>
        );
      })}
    </ul>
  );
}

// Keep drafts in memory only, including images. Keyed remounts isolate late attachment reads.
const drafts = new Map<string, { text: string; images: ChatImage[] }>();

function Composer({
  busy,
  ready,
  canSend,
  onSend,
  onStop,
  resetKey,
}: {
  busy: boolean;
  /** Stored conversations have loaded: until then a send could start a duplicate chat. */
  ready: boolean;
  canSend: (images: readonly ChatImage[]) => string | null;
  onSend: (text: string, images: ChatImage[]) => void;
  onStop: () => void;
  resetKey: string;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.chat.composer;
  const [text, setText] = useState(drafts.get(resetKey)?.text ?? "");
  const [images, setImages] = useState<ChatImage[]>(drafts.get(resetKey)?.images ?? []);
  const [notice, setNotice] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const area = useRef<HTMLTextAreaElement | null>(null);
  const fileInput = useRef<HTMLInputElement | null>(null);
  const dragDepth = useRef(0);

  useEffect(() => { area.current?.focus(); }, []);
  useLayoutEffect(() => {
    drafts.delete(resetKey);
    if (text || images.length) drafts.set(resetKey, { text, images });
    while (drafts.size > 8) drafts.delete(drafts.keys().next().value ?? "");
  }, [text, images, resetKey]);

  useLayoutEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`;
  }, [text]);

  const addFiles = useCallback(
    async (files: readonly File[]): Promise<void> => {
      if (files.length === 0) return;
      setNotice(null);
      const accepted = files.filter(isChatImage);
      if (accepted.length < files.length) setNotice(t.unsupported);
      const room = MAX_CHAT_IMAGES - images.length;
      if (accepted.length > room) setNotice(t.tooMany(MAX_CHAT_IMAGES));
      const read: ChatImage[] = [];
      for (const file of accepted.slice(0, Math.max(0, room))) {
        try {
          read.push(await readChatImage(file));
        } catch {
          setNotice(t.readFailed(file.name));
        }
      }
      if (read.length > 0) setImages((prev) => [...prev, ...read].slice(0, MAX_CHAT_IMAGES));
    },
    [images.length, t],
  );

  const submit = (): void => {
    if (busy || !ready) return;
    const body = text.trim();
    if (body === "" && images.length === 0) return;
    const blocked = canSend(images);
    if (blocked) {
      setNotice(blocked);
      return;
    }
    drafts.delete(resetKey);
    onSend(body, images);
    setText("");
    setImages([]);
    setNotice(null);
  };

  const empty = text.trim() === "" && images.length === 0;
  const size = images.reduce((sum, image) => sum + image.bytes, 0);

  return (
    <div
      className="lg-chat-composer"
      data-dragging={dragging}
      onDragEnter={(ev) => {
        if (!ev.dataTransfer.types.includes("Files")) return;
        ev.preventDefault();
        dragDepth.current += 1;
        setDragging(true);
      }}
      onDragOver={(ev) => {
        if (ev.dataTransfer.types.includes("Files")) ev.preventDefault();
      }}
      onDragLeave={() => {
        dragDepth.current = Math.max(0, dragDepth.current - 1);
        if (dragDepth.current === 0) setDragging(false);
      }}
      onDrop={(ev) => {
        if (!ev.dataTransfer.types.includes("Files")) return;
        ev.preventDefault();
        dragDepth.current = 0;
        setDragging(false);
        void addFiles([...ev.dataTransfer.files]);
      }}
    >
      {dragging && (
        <div className="lg-chat-drop">
          <ImagePlus />
          {t.drop}
        </div>
      )}
      {images.length > 0 && (
        <div className="lg-chat-attachments">
          {images.map((image) => (
            <span className="lg-chat-attachment" key={image.id} title={`${image.name} · ${image.width} × ${image.height}`}>
              <img src={image.dataUrl} alt={image.name} />
              <button
                type="button"
                className="lg-chat-attachment-x"
                aria-label={t.remove(image.name)}
                onClick={() => setImages((prev) => prev.filter((i) => i.id !== image.id))}
              >
                <X />
              </button>
            </span>
          ))}
        </div>
      )}
      <textarea
        ref={area}
        className="lg-chat-input"
        rows={1}
        placeholder={t.placeholder}
        value={text}
        onChange={(ev) => setText(ev.target.value)}
        onKeyDown={(ev) => {
          // Safari ends an IME composition with an Enter whose keyCode is 229 and isComposing false.
          if (ev.key === "Enter" && !ev.shiftKey && !ev.nativeEvent.isComposing && ev.nativeEvent.keyCode !== 229) {
            ev.preventDefault();
            submit();
          }
        }}
        onPaste={(ev) => {
          const files = [...ev.clipboardData.files];
          if (files.length > 0) {
            ev.preventDefault();
            void addFiles(files);
          }
        }}
      />
      <div className="lg-chat-composer-bar">
        <button
          type="button"
          className="lg-btn"
          data-size="sm"
          data-variant="ghost"
          data-icon="true"
          title={t.attach}
          aria-label={t.attach}
          onClick={() => fileInput.current?.click()}
        >
          <Paperclip />
        </button>
        <input
          ref={fileInput}
          type="file"
          accept={CHAT_IMAGE_ACCEPT}
          multiple
          hidden
          onChange={(ev) => {
            void addFiles([...(ev.target.files ?? [])]);
            ev.target.value = "";
          }}
        />
        <span className="lg-chat-composer-note" role={notice ? "alert" : undefined} data-tone={notice ? "err" : undefined}>
          {notice ?? (images.length > 0 ? `${images.length} / ${MAX_CHAT_IMAGES} · ${formatBytes(size)}` : "")}
        </span>
        {busy ? (
          <button type="button" className="lg-chat-send" data-stop="true" title={t.stop} aria-label={t.stop} onClick={onStop}>
            <Square />
          </button>
        ) : (
          <button type="button" className="lg-chat-send" title={t.send} aria-label={t.send} disabled={empty || !ready} onClick={submit}>
            <ArrowUp />
          </button>
        )}
      </div>
    </div>
  );
}

/** The chat page: conversations on the left, the open one with its composer on the right. */
export function ChatView({ arg, navigate }: ViewProps): React.JSX.Element {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const draftKey = JSON.stringify([chatGatewayOf(client), arg]);
  const t = m.chat;
  const state = useChatState();
  const providers = snapshot?.providers ?? [];
  const conversation = (arg && state.conversations.find((c) => c.id === arg)) || null;
  const pin = arg?.startsWith("instance:") ? arg.slice("instance:".length) : null;
  const pinnedDraft = pin !== null;
  const [draftTarget, setDraftTarget] = useState<ChatTarget | null>(() => pinnedDraft ? null : lastChatTarget());
  // A manual choice may point to a different instance or explicitly to the graph.
  // Check it against the latest snapshot even when its model list is cached.
  const choice = conversation?.target ?? draftTarget;
  const pinned = choice ? choice.instance : pin;
  const instance = pinned ? providers.find((p) => p.id === pinned) : undefined;
  const readiness = instance && (instance.enabled ? providerReadiness(instance) : "disabled");
  const unavailable = pinned === null ? null
    : !snapshot ? t.picker.loading
    : !instance ? t.picker.missingInstance(pinned)
    : readiness === "disabled" || readiness === "missing_credentials"
      ? pinned + " · " + m.providers.status[readiness]
      : null;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [railOpen, setRailOpen] = useState(false);
  // An instance link is an unsent draft. Don't resolve it via the last used
  // model or the default graph, even if its own catalog is slow or unavailable.
  const initial = useChatModels(client, pin, !choice && !unavailable);
  const first = initial.models?.find((model) => model.id === instance?.default_model) ?? initial.models?.[0];
  const target = unavailable ? null : choice ?? (first ? targetFor(pin, first, null) : null);
  const busy = conversation !== null && state.running.has(conversation.id);
  // A chat held with another gateway sends nothing until the user moves it here.
  const owned = conversation === null || onChatGateway(conversation, client);
  const [railError, setRailError] = useState<string | null>(null);
  const scroller = useRef<HTMLDivElement | null>(null);
  const follow = useRef(true);
  const dock = useRef<HTMLDivElement>(null);

  // Keep the unpositioned companion clear of the model picker and multiline drafts.
  useLayoutEffect(() => {
    const el = dock.current;
    const main = el?.closest<HTMLElement>(".lg-main");
    if (!el || !main) return;
    const resize = new ResizeObserver(() => {
      main.style.setProperty("--lg-chat-dock-height", el.offsetHeight + "px");
    });
    resize.observe(el);
    return () => {
      resize.disconnect();
      main.style.removeProperty("--lg-chat-dock-height");
    };
  }, []);

  // A link to a chat that is gone (evicted, or another browser's) opens a new one.
  useEffect(() => {
    if (state.loaded && arg && !pinnedDraft && !conversation) navigate("chat");
  }, [state.loaded, arg, pinnedDraft, conversation, navigate]);

  // A new chat starts from the target picked last, which may have changed in another chat.
  useEffect(() => {
    if (pinnedDraft || conversationIdOrNull(arg, state.conversations) !== null) return;
    const last = lastChatTarget();
    if (last) setDraftTarget(last);
  }, [pinnedDraft, arg, state.conversations]);
  const targetModels = useChatModels(client, target?.instance ?? null, target !== null);
  const targetModel = targetModels.models?.find((model) => model.id === target?.model) ?? null;

  const changeTarget = (next: ChatTarget): void => {
    if (conversation) setChatTarget(conversation.id, next);
    else setDraftTarget(next);
  };

  // Which instance answered a routed turn: the gateway's task list names it.
  const tasks = useMemo(
    () => [...(snapshot?.active_tasks ?? []), ...(snapshot?.recent_tasks ?? [])],
    [snapshot?.active_tasks, snapshot?.recent_tasks],
  );
  useEffect(() => {
    if (!conversation) return;
    for (const message of conversation.messages) {
      if (message.role !== "assistant" || !message.taskId || message.instance) continue;
      const task = tasks.find((tk) => tk.task_id === message.taskId);
      if (task?.provider_id) setReplyInstance(conversation.id, message.id, task.provider_id);
    }
  }, [conversation, tasks]);

  // Follow the reply as it streams, unless the reader scrolled up.
  const lastMessage = conversation?.messages[conversation.messages.length - 1];
  const contentKey = `${lastMessage?.id}:${lastMessage?.text.length}:${lastMessage?.reasoning?.length}:${lastMessage?.status}`;
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && follow.current) el.scrollTop = el.scrollHeight;
  }, [contentKey]);
  useLayoutEffect(() => {
    follow.current = true;
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
    setRailOpen(false);
  }, [conversation?.id]);

  const conversationId = conversation?.id ?? null;
  const regenerate = useCallback(() => {
    if (!conversationId || !target) return;
    try {
      regenerateChat(client, conversationId, target);
    } catch {
      // Held with another gateway: the banner above the composer offers the move.
    }
  }, [client, conversationId, target]);

  const send = (text: string, images: ChatImage[]): void => {
    if (!target) return;
    follow.current = true;
    try {
      const id = sendChatMessage(client, conversation?.id ?? null, { text, images }, target);
      if (!conversation) navigate("chat", id);
    } catch {
      // Held with another gateway: the banner above the composer offers the move.
    }
  };

  const canSend = (images: readonly ChatImage[]): string | null => {
    if (!target) return t.composer.pickModel;
    if (images.length > 0 && targetModel && !targetModel.images) return t.composer.noImages(targetModel.name);
    return null;
  };

  const lastAnswer = [...(conversation?.messages ?? [])].reverse().find((msg) => msg.role === "assistant");
  const answeredBy = lastAnswer?.instance ?? null;
  const routeNote = pinned
    ? t.route.pinned(pinned)
    : answeredBy
      ? `${t.route.graph} · ${t.route.answeredBy(answeredBy)}`
      : t.route.graph;

  return (
    <div className="lg-chat" data-rail={railOpen ? "open" : undefined}>
      <div className="lg-chat-scrim" aria-hidden="true" onClick={() => setRailOpen(false)} />
      <aside className="lg-chat-rail" aria-label={t.conversations}>
        <div className="lg-chat-rail-head">
          <button type="button" className="lg-btn w-full justify-center" onClick={() => navigate("chat")}>
            <MessageSquarePlus />
            {t.newChat}
          </button>
        </div>
        <ConversationList
          conversations={state.conversations}
          running={state.running}
          current={conversation?.id ?? null}
          onOpen={(id) => navigate("chat", id)}
          onDelete={(id) => {
            setRailError(null);
            deleteConversation(id).then(
              () => {
                if (id === conversation?.id) navigate("chat");
              },
              (err: unknown) => setRailError(t.deleteFailed(err instanceof Error ? err.message : String(err))),
            );
          }}
        />
        {railError && (
          <div className="lg-chat-rail-error" role="alert">
            {railError}
          </div>
        )}
        <div className="lg-chat-rail-foot">
          <span>
            {state.persistent
              ? t.retention(state.settings.maxConversations, state.settings.maxMessages)
              : t.noStorage}
          </span>
          <button
            type="button"
            className="lg-btn"
            data-size="sm"
            data-variant="ghost"
            data-icon="true"
            title={t.settings}
            aria-label={t.settings}
            onClick={() => setSettingsOpen(true)}
          >
            <Settings2 />
          </button>
        </div>
      </aside>

      <section className="lg-chat-main">
        <header className="lg-chat-head">
          <button
            type="button"
            className="lg-btn lg-chat-rail-toggle"
            data-size="sm"
            data-variant="ghost"
            data-icon="true"
            title={t.showList}
            aria-label={t.showList}
            onClick={() => setRailOpen(true)}
          >
            <MessagesSquare />
          </button>
          <strong className="shrink-0 text-sm">{t.web}</strong>
          <button className="lg-btn shrink-0" data-size="sm" onClick={() => navigate("chat", "assistant")}>
            {t.assistant} ↗
          </button>
          <span className="lg-chat-route lg-clip">{routeNote}</span>
          {conversation && (
            <span className="lg-num ml-auto flex-none text-[12px] text-fg-4 max-md:hidden">
              {t.messages(conversation.messages.length, state.settings.maxMessages)}
            </span>
          )}
        </header>

        <div
          className="lg-chat-scroll"
          ref={scroller}
          onScroll={(ev) => {
            const el = ev.currentTarget;
            follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < FOLLOW_SLACK;
          }}
        >
          <div className="lg-chat-column">
            {!conversation && (
              <div className="lg-chat-hero">
                <MessagesSquare />
                <h2>{t.hero.title}</h2>
                <p>{unavailable ? <a href="#/providers" className="lg-link">{unavailable}</a>
                  : !target && pinnedDraft ? initial.loading ? t.picker.loading
                    : initial.error ? t.picker.loadFailed(initial.error) : t.picker.noModels
                  : pinned ? t.route.pinned(pinned) : t.hero.body}</p>
              </div>
            )}
            {conversation && conversation.dropped > 0 && <div className="lg-chat-dropped">{t.dropped(conversation.dropped)}</div>}
            {conversation?.messages.map((message) => (
              <ChatMessage
                key={message.id}
                message={message}
                modelName={
                  message.target?.model === targetModel?.id ? targetModel?.name : undefined
                }
                last={message.id === lastAnswer?.id && message.id === lastMessage?.id}
                busy={busy || !owned || !target}
                onRegenerate={regenerate}
              />
            ))}
          </div>
        </div>

        <div className="lg-chat-dock" ref={dock}>
          {conversation && owned && unavailable && (
            <div className="lg-chat-gateway" role="status">
              <a href="#/providers" className="lg-link">{unavailable}</a>
            </div>
          )}
          {conversation && !owned && (
            <div className="lg-chat-gateway" role="status">
              <span>
                {t.otherGateway.body(conversation.gateway || t.otherGateway.unknown, chatGatewayOf(client))}
              </span>
              <button type="button" className="lg-btn" data-size="sm" onClick={() => moveConversation(conversation.id, client)}>
                {t.otherGateway.move}
              </button>
            </div>
          )}
          <div className="mx-auto mb-2 flex max-w-[780px] items-center gap-2">
            <TargetPicker client={client} providers={providers} target={choice ?? target}
              onChange={(next) => changeTarget({ ...next, search: choice?.search })} />
            <button className="lg-btn shrink-0" data-size="sm" data-variant={target?.search ? "primary" : "ghost"}
              title={t.searchHint} disabled={!target || busy || !owned} aria-pressed={!!target?.search} onClick={() => target && changeTarget({...target, search: !target.search})}>
              <Globe />{t.search}
            </button>
          </div>
          <Composer
            key={draftKey}
            busy={busy}
            ready={state.loaded && owned && !!target}
            canSend={canSend}
            onSend={send}
            onStop={() => conversation && stopChat(conversation.id)}
            resetKey={draftKey}
          />
        </div>
      </section>

      <ChatSettingsDialog
        open={settingsOpen}
        onOpenChange={setSettingsOpen}
        state={state}
        onCleared={() => navigate("chat")}
      />
    </div>
  );
}
