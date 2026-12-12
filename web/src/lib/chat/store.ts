import { useSyncExternalStore } from "react";
import { type GatewayClient, errorMessage } from "@/lib/api";
import { chatDbAvailable, deleteConversations, loadConversations, saveConversations } from "@/lib/chat/db";
import type {
  ChatEvent,
  ChatImage,
  ChatMessage,
  ChatSettings,
  ChatTarget,
  ChatTurn,
  Conversation,
} from "@/types/chat";

/**
 * The chat's conversations and the turns streaming into them. Module state, so a reply keeps
 * streaming while another view is open; IndexedDB keeps the conversations between visits, and
 * the retention settings bound what it keeps.
 */

export const CHAT_LIMITS = {
  conversations: { min: 1, max: 50, default: 5 },
  messages: { min: 20, max: 2000, default: 200 },
} as const;

const SETTINGS_KEY = "lg_chat_settings";
const TARGET_KEY = "lg_chat_target";
/** Streaming text redraws at most this often. */
const EMIT_MS = 50;
/** Streaming text is written to IndexedDB at most this often. */
const SAVE_MS = 1000;

export interface ChatState {
  loaded: boolean;
  /** Conversations, the most recently active first. */
  conversations: readonly Conversation[];
  settings: ChatSettings;
  /** Conversations with a turn streaming. */
  running: ReadonlySet<string>;
  /** Whether conversations outlive the page (IndexedDB opened). */
  persistent: boolean;
}

function clamp(value: unknown, limits: { min: number; max: number; default: number }): number {
  const n = typeof value === "number" && Number.isFinite(value) ? Math.round(value) : limits.default;
  return Math.min(limits.max, Math.max(limits.min, n));
}

function readJson(key: string): unknown {
  try {
    const raw = window.localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as unknown) : null;
  } catch {
    return null;
  }
}

function writeJson(key: string, value: unknown): void {
  try {
    window.localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // The preference simply does not persist when storage is unavailable.
  }
}

function readSettings(): ChatSettings {
  const raw = (readJson(SETTINGS_KEY) ?? {}) as Partial<ChatSettings>;
  return {
    maxConversations: clamp(raw.maxConversations, CHAT_LIMITS.conversations),
    maxMessages: clamp(raw.maxMessages, CHAT_LIMITS.messages),
    systemPrompt: typeof raw.systemPrompt === "string" ? raw.systemPrompt : "",
  };
}

/** The target a new conversation starts with: the last one picked, if any. */
export function lastChatTarget(): ChatTarget | null {
  const raw = readJson(TARGET_KEY) as Partial<ChatTarget> | null;
  if (!raw || typeof raw.model !== "string" || raw.model === "") return null;
  return {
    instance: typeof raw.instance === "string" && raw.instance !== "" ? raw.instance : null,
    model: raw.model,
    effort: typeof raw.effort === "string" ? raw.effort : null,
  };
}

let state: ChatState = {
  loaded: false,
  conversations: [],
  settings: readSettings(),
  running: new Set(),
  persistent: true,
};
const listeners = new Set<() => void>();
const controllers = new Map<string, AbortController>();
const dirty = new Set<string>();
/** Conversations being deleted: not written again while their deletion is pending. */
const removing = new Set<string>();
/** Evicted conversations whose deletion from IndexedDB failed; retried on the next change. */
const evictLater = new Set<string>();
let emitTimer: ReturnType<typeof setTimeout> | null = null;
let saveTimer: ReturnType<typeof setTimeout> | null = null;
let started = false;

function flushEmit(): void {
  emitTimer = null;
  for (const listener of listeners) listener();
}

function emit(now = true): void {
  if (now) {
    if (emitTimer !== null) clearTimeout(emitTimer);
    flushEmit();
  } else if (emitTimer === null) {
    emitTimer = setTimeout(flushEmit, EMIT_MS);
  }
}

function flushSave(): void {
  saveTimer = null;
  // A conversation being deleted stays marked: written again only if its deletion fails.
  const ids = [...dirty].filter((id) => !removing.has(id));
  for (const id of ids) dirty.delete(id);
  const byId = new Map(state.conversations.map((c) => [c.id, c]));
  const changed = ids.flatMap((id) => {
    const conversation = byId.get(id);
    return conversation ? [conversation] : [];
  });
  void saveConversations(changed).catch(() => {
    // A failed write (quota, private window) leaves the page's copy; the next change retries.
    for (const c of changed) dirty.add(c.id);
  });
}

function scheduleSave(id: string, now: boolean): void {
  dirty.add(id);
  if (now) {
    if (saveTimer !== null) clearTimeout(saveTimer);
    flushSave();
  } else if (saveTimer === null) {
    saveTimer = setTimeout(flushSave, SAVE_MS);
  }
}

function newId(prefix: string): string {
  const random =
    typeof crypto !== "undefined" && "randomUUID" in crypto
      ? crypto.randomUUID().replace(/-/g, "").slice(0, 16)
      : Math.random().toString(36).slice(2, 18);
  return `${prefix}_${Date.now().toString(36)}${random}`;
}

function sorted(conversations: readonly Conversation[]): Conversation[] {
  return [...conversations].sort((a, b) => b.updatedAt - a.updatedAt);
}

/** `conversation` with only its newest `max` messages, never starting on a reply. */
function trimmed(conversation: Conversation, max: number): Conversation {
  const { messages } = conversation;
  if (messages.length <= max) return conversation;
  let start = messages.length - max;
  while (start < messages.length - 1 && messages[start]?.role === "assistant") start += 1;
  return { ...conversation, messages: messages.slice(start), dropped: conversation.dropped + start };
}

/**
 * Applies the retention settings: each conversation keeps its newest messages, and only the
 * most recent conversations stay (one streaming a turn is never dropped).
 */
export function retainConversations(
  conversations: readonly Conversation[],
  settings: Pick<ChatSettings, "maxConversations" | "maxMessages">,
  running: ReadonlySet<string>,
): { kept: Conversation[]; evicted: string[]; trimmedIds: string[] } {
  const trimmedIds: string[] = [];
  const all = sorted(conversations).map((c) => {
    const next = trimmed(c, settings.maxMessages);
    if (next !== c) trimmedIds.push(c.id);
    return next;
  });
  const kept: Conversation[] = [];
  const evicted: string[] = [];
  let room = settings.maxConversations;
  for (const c of all) {
    if (room > 0 || running.has(c.id)) {
      kept.push(c);
      room -= 1;
    } else {
      evicted.push(c.id);
    }
  }
  return { kept, evicted, trimmedIds };
}

function commit(conversations: readonly Conversation[], saveIds: readonly string[], saveNow: boolean): void {
  const { kept, evicted, trimmedIds } = retainConversations(conversations, state.settings, state.running);
  state = { ...state, conversations: kept };
  for (const id of new Set([...saveIds, ...trimmedIds])) {
    if (kept.some((c) => c.id === id)) scheduleSave(id, saveNow);
  }
  const gone = [...new Set([...evicted, ...evictLater])].filter((id) => !kept.some((c) => c.id === id));
  if (gone.length > 0) {
    for (const id of gone) {
      dirty.delete(id);
      evictLater.delete(id);
    }
    void deleteConversations(gone).catch(() => {
      for (const id of gone) evictLater.add(id);
    });
  }
  emit();
}

function start(): void {
  if (started) return;
  started = true;
  void Promise.all([loadConversations(), chatDbAvailable()]).then(([stored, persistent]) => {
    // A turn interrupted by a reload left its reply streaming: it ended there.
    const cleaned = stored
      .filter((c) => c && typeof c.id === "string" && Array.isArray(c.messages))
      .map((c) => (typeof c.gateway === "string" ? c : { ...c, gateway: "" }))
      .map((c) =>
        c.messages.some((msg) => msg.status === "streaming")
          ? {
              ...c,
              messages: c.messages.map((msg) => (msg.status === "streaming" ? { ...msg, status: "stopped" as const } : msg)),
            }
          : c,
      );
    // Conversations made before the load finished stay.
    const fresh = state.conversations.filter((c) => !cleaned.some((s) => s.id === c.id));
    state = { ...state, loaded: true, persistent };
    commit([...cleaned, ...fresh], [], false);
  });
}

function subscribe(listener: () => void): () => void {
  start();
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function snapshot(): ChatState {
  return state;
}

export function useChatState(): ChatState {
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}

function runningCount(): number {
  return state.running.size;
}

/** How many conversations are streaming a reply; re-renders only when that count changes. */
export function useChatRunningCount(): number {
  return useSyncExternalStore(subscribe, runningCount, runningCount);
}

function patchConversation(id: string, change: (c: Conversation) => Conversation, saveNow: boolean, emitNow = true): void {
  let changed = false;
  const conversations = state.conversations.map((c) => {
    if (c.id !== id) return c;
    const next = change(c);
    if (next !== c) changed = true;
    return next;
  });
  if (!changed) return;
  state = { ...state, conversations };
  scheduleSave(id, saveNow);
  emit(emitNow);
}

function patchMessage(conversationId: string, messageId: string, change: (m: ChatMessage) => ChatMessage, saveNow: boolean, emitNow = true): void {
  patchConversation(
    conversationId,
    (c) => {
      let changed = false;
      const messages = c.messages.map((msg) => {
        if (msg.id !== messageId) return msg;
        const next = change(msg);
        if (next !== msg) changed = true;
        return next;
      });
      return changed ? { ...c, messages } : c;
    },
    saveNow,
    emitNow,
  );
}

function titleOf(text: string, images: number): string {
  const line = text.trim().split("\n")[0]?.trim() ?? "";
  if (line.length > 0) return line.length > 48 ? `${line.slice(0, 47)}…` : line;
  return images > 0 ? "🖼" : "…";
}

/** The kept history as the gateway gets it: failed replies with nothing in them left out. */
function turnsOf(messages: readonly ChatMessage[]): ChatTurn[] {
  return messages.flatMap((msg): ChatTurn[] => {
    if (msg.role === "assistant" && msg.text.trim().length === 0) return [];
    return [{ role: msg.role, text: msg.text, images: msg.images ?? [] }];
  });
}

function runTurn(client: GatewayClient, conversationId: string, replyId: string): void {
  const conversation = state.conversations.find((c) => c.id === conversationId);
  if (!conversation) return;
  const history = conversation.messages.filter((msg) => msg.id !== replyId);
  const target = conversation.target;
  const controller = new AbortController();
  controllers.set(conversationId, controller);
  state = { ...state, running: new Set([...state.running, conversationId]) };
  emit();
  const startedAt = performance.now();
  let ended = false;

  const finish = (change: (m: ChatMessage) => ChatMessage): void => {
    if (ended) return;
    ended = true;
    controllers.delete(conversationId);
    const running = new Set(state.running);
    running.delete(conversationId);
    state = { ...state, running };
    patchMessage(
      conversationId,
      replyId,
      (msg) => change({ ...msg, durationMs: Math.round(performance.now() - startedAt) }),
      true,
    );
    emit();
  };

  const onEvent = (event: ChatEvent): void => {
    if (ended) return;
    switch (event.kind) {
      case "web":
        patchMessage(conversationId, replyId, (msg) => ({
          ...msg, searched: true,
          queries: [...new Set([...(msg.queries ?? []), ...(event.queries ?? [])])].slice(0, 16),
          sources: [...new Set([...(msg.sources ?? []), ...event.sources])].slice(0, 16),
        }), false);
        return;
      case "task":
        patchMessage(conversationId, replyId, (msg) => ({ ...msg, taskId: event.taskId }), false);
        return;
      case "text":
      case "reasoning":
        patchMessage(
          conversationId,
          replyId,
          (msg) => ({
            ...msg,
            ...(event.kind === "text"
              ? { text: msg.text + event.delta }
              : { reasoning: (msg.reasoning ?? "") + event.delta }),
            firstTokenMs: msg.firstTokenMs ?? Math.round(performance.now() - startedAt),
          }),
          false,
          false,
        );
        return;
      case "usage":
        patchMessage(conversationId, replyId, (msg) => ({ ...msg, usage: event.usage }), false);
        return;
      case "done":
        finish((msg) => ({ ...msg, status: "done" }));
        return;
      case "incomplete":
        finish((msg) => ({
          ...msg,
          status: "incomplete",
          ...(event.reason ? { incompleteReason: event.reason } : {}),
        }));
        return;
      case "error":
        finish((msg) => ({ ...msg, status: "error", error: event.message }));
        return;
    }
  };

  client
    .streamChat(
      { target, sessionId: `lg-chat-${conversationId}`, system: state.settings.systemPrompt, turns: turnsOf(history) },
      controller.signal,
      onEvent,
    )
    .then(
      () => finish((msg) => (msg.status === "streaming" ? { ...msg, status: "done" } : msg)),
      (err: unknown) =>
        finish((msg) =>
          controller.signal.aborted
            ? { ...msg, status: "stopped" }
            : { ...msg, status: "error", error: errorMessage(err) },
        ),
    );
}

function reply(target: ChatTarget): ChatMessage {
  return {
    id: newId("msg"),
    role: "assistant",
    text: "",
    createdAt: Date.now(),
    status: "streaming",
    target,
    ...(target.instance ? { instance: target.instance } : {}),
  };
}

/** The gateway a client talks to, as conversations record it: its address, or `demo`. */
export function chatGatewayOf(client: Pick<GatewayClient, "demo" | "origin">): string {
  return client.demo ? "demo" : client.origin.replace(/\/+$/, "");
}

/** Whether `conversation` was held with the gateway `client` talks to. */
export function onChatGateway(conversation: Conversation, client: Pick<GatewayClient, "demo" | "origin">): boolean {
  return conversation.gateway === chatGatewayOf(client);
}

function ownedOrThrow(conversation: Conversation, client: GatewayClient): void {
  // Its history goes only to the gateway it was held with; another one takes `moveConversation`.
  if (!onChatGateway(conversation, client)) {
    throw new Error(`conversation belongs to ${conversation.gateway || "another gateway"}`);
  }
}

/**
 * Sends a message, starting a conversation when `conversationId` is null, and streams the
 * reply. Returns the conversation's id. Throws for a conversation held with another gateway.
 */
export function sendChatMessage(
  client: GatewayClient,
  conversationId: string | null,
  input: { text: string; images: ChatImage[] },
  target: ChatTarget,
): string {
  writeJson(TARGET_KEY, target);
  const now = Date.now();
  const user: ChatMessage = {
    id: newId("msg"),
    role: "user",
    text: input.text,
    createdAt: now,
    ...(input.images.length > 0 ? { images: input.images } : {}),
  };
  const answer = reply(target);
  const existing = conversationId ? state.conversations.find((c) => c.id === conversationId) : undefined;
  if (existing) ownedOrThrow(existing, client);
  const conversation: Conversation = existing
    ? { ...existing, target, updatedAt: now, messages: [...existing.messages, user, answer] }
    : {
        id: newId("chat"),
        gateway: chatGatewayOf(client),
        title: titleOf(input.text, input.images.length),
        createdAt: now,
        updatedAt: now,
        target,
        messages: [user, answer],
        dropped: 0,
      };
  commit([conversation, ...state.conversations.filter((c) => c.id !== conversation.id)], [conversation.id], true);
  runTurn(client, conversation.id, answer.id);
  if (target.search) setChatTarget(conversation.id, { ...target, search: false });
  return conversation.id;
}

/** Answers the conversation's last message again, replacing the reply it has, with `target`. */
export function regenerateChat(client: GatewayClient, conversationId: string, target: ChatTarget): void {
  const conversation = state.conversations.find((c) => c.id === conversationId);
  if (!conversation || state.running.has(conversationId)) return;
  ownedOrThrow(conversation, client);
  writeJson(TARGET_KEY, target);
  const messages = [...conversation.messages];
  const previous = messages.at(-1);
  while (messages.length > 0 && messages[messages.length - 1]?.role === "assistant") messages.pop();
  if (messages.length === 0) return;
  const answer = reply(target);
  if (previous?.role === "assistant") {
    answer.previous = previous.text ? { text: previous.text, model: previous.target?.model ?? "" } : previous.previous;
  }
  commit(
    [{ ...conversation, target, updatedAt: Date.now(), messages: [...messages, answer] }, ...state.conversations.filter((c) => c.id !== conversationId)],
    [conversationId],
    true,
  );
  runTurn(client, conversationId, answer.id);
  if (target.search) setChatTarget(conversationId, { ...target, search: false });
}

export function stopChat(conversationId: string): void {
  controllers.get(conversationId)?.abort();
}

export function setChatTarget(conversationId: string, target: ChatTarget): void {
  writeJson(TARGET_KEY, target);
  patchConversation(conversationId, (c) => ({ ...c, target }), false);
}

/** Records which instance answered, once the gateway's task list names it. */
export function setReplyInstance(conversationId: string, messageId: string, instance: string): void {
  patchMessage(conversationId, messageId, (msg) => (msg.instance === instance ? msg : { ...msg, instance }), false);
}

/**
 * Moves a conversation to the gateway `client` talks to, on the user's explicit say: its kept
 * history will be sent there from the next message on.
 */
export function moveConversation(conversationId: string, client: GatewayClient): void {
  const gateway = chatGatewayOf(client);
  patchConversation(conversationId, (c) => (c.gateway === gateway ? c : { ...c, gateway }), true);
}

/**
 * Deletes conversations from this browser. They leave the list only once IndexedDB has
 * deleted them; a failed deletion keeps them listed (and saved as they are) and rejects, so
 * the caller can say so and the user can try again.
 */
async function removeConversations(ids: readonly string[]): Promise<void> {
  if (ids.length === 0) return;
  for (const id of ids) {
    removing.add(id);
    stopChat(id);
  }
  try {
    if (state.persistent) await deleteConversations(ids);
  } catch (err) {
    for (const id of ids) removing.delete(id);
    // Changes held back while the deletion was pending are written now.
    for (const id of ids) if (dirty.has(id)) scheduleSave(id, true);
    throw err instanceof Error ? err : new Error(String(err));
  }
  for (const id of ids) {
    removing.delete(id);
    dirty.delete(id);
  }
  const gone = new Set(ids);
  state = { ...state, conversations: state.conversations.filter((c) => !gone.has(c.id)) };
  emit();
}

export function deleteConversation(conversationId: string): Promise<void> {
  return removeConversations([conversationId]);
}

export function clearConversations(): Promise<void> {
  return removeConversations(state.conversations.map((c) => c.id));
}

export function updateChatSettings(change: Partial<ChatSettings>): void {
  const settings: ChatSettings = {
    maxConversations: clamp(change.maxConversations ?? state.settings.maxConversations, CHAT_LIMITS.conversations),
    maxMessages: clamp(change.maxMessages ?? state.settings.maxMessages, CHAT_LIMITS.messages),
    systemPrompt: change.systemPrompt ?? state.settings.systemPrompt,
  };
  writeJson(SETTINGS_KEY, settings);
  state = { ...state, settings };
  commit(state.conversations, [], true);
}

/** Bytes the kept conversations take, roughly: their JSON's length. */
export function chatStorageBytes(conversations: readonly Conversation[]): number {
  let total = 0;
  for (const c of conversations) {
    for (const msg of c.messages) {
      total += msg.text.length + (msg.reasoning?.length ?? 0);
      for (const image of msg.images ?? []) total += image.dataUrl.length;
    }
  }
  return total;
}
