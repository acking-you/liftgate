import type { Transcript } from "./evidence";
import type { Evidence, Selection } from "@/types/assistant";

export type Memory = {
  id: string;
  text: string;
  tag: string;
  topic: string | null;
  enabled: boolean;
  pinned: boolean;
  updated: number;
};

export type Turn = Selection & {
  id: string;
  at: number;
  segment?: string;
  resumed?: boolean;
  user: string;
  answer: string;
  evidence: Evidence[];
  memories: string[];
  actions: { tool: string; status?: number; awaiting?: boolean }[];
  error?: string;
};
export type Topic = {
  id: string;
  title: string;
  turns: Turn[];
  selection?: Selection & { segment: string };
};
export type Workspace = Selection & {
  revision: number;
  nativeAccess?: boolean;
  topics: Topic[];
  active: string;
  memory: Memory[];
  archives?: (Transcript & { id: string; at: number })[];
};

export const newId = () => crypto.randomUUID?.() ?? crypto.getRandomValues(new Uint32Array(4)).join("-");
export const newTopic = (): Topic => ({ id: newId(), title: "", turns: [] });

export function empty(): Workspace {
  const topic = newTopic();
  return { revision: 0, harness: "", model: "", topics: [topic], active: topic.id, memory: [] };
}

export function topicOf(data: Workspace): Topic {
  const topic = data.topics.find((t) => t.id === data.active);
  if (!topic) throw new Error("assistant_storage");
  return topic;
}

export function putTopic(data: Workspace, topic: Topic): Workspace {
  return { ...data, active: topic.id, topics: [topic, ...data.topics.filter((t) => t.id !== topic.id)] };
}

const store = "gateways";
function open(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open("liftgate-assistant", 1);
    request.onupgradeneeded = () => request.result.createObjectStore(store);
    request.onsuccess = () => resolve(request.result);
    request.onerror = request.onblocked = () => reject(new Error("assistant_storage"));
  });
}

export async function load(gateway: string): Promise<Workspace> {
  const db = await open();
  try {
    return await new Promise<Workspace>((resolve, reject) => {
      const get = db.transaction(store).objectStore(store).get(gateway);
      get.onsuccess = () => resolve(get.result ?? empty());
      get.onerror = () => reject(new Error("assistant_storage"));
    });
  } finally {
    db.close();
  }
}

/** Compare and put within a single read/write transaction. Another tab must not
 * silently erase messages, or send a stale draft after a switch. */
export async function save(gateway: string, data: Workspace): Promise<Workspace> {
  if (
    data.topics.length > 40 ||
    data.memory.length > 120 ||
    (data.archives?.length ?? 0) > 24 ||
    data.topics.some((t) => t.turns.length > 300) ||
    new Blob([JSON.stringify(data)]).size > 12 * 1024 * 1024
  )
    throw new Error("workspace_full");
  const db = await open();
  try {
    return await new Promise<Workspace>((resolve, reject) => {
      const tx = db.transaction(store, "readwrite");
      const table = tx.objectStore(store);
      const get = table.get(gateway);
      const next = { ...data, revision: data.revision + 1 };
      get.onsuccess = () => {
        if ((get.result?.revision ?? 0) !== data.revision) {
          reject(new Error("workspace_changed"));
          tx.abort();
        } else table.put(next, gateway);
      };
      tx.oncomplete = () => resolve(next);
      tx.onabort = tx.onerror = () => reject(new Error("assistant_storage"));
    });
  } finally {
    db.close();
  }
}

export function activeMemories(data: Workspace): Memory[] {
  return data.memory
    .filter((item) => item.enabled && (!item.topic || item.topic === data.active))
    .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated - a.updated);
}

/** The CLI resumes its own transcript. Only the new turn enters its prompt. */
export function buildPrompt(memory: Memory[], user: string, evidence: Evidence[], previous: number): string {
  const prompt = JSON.stringify({
    preferences: memory.map((item) => item.text),
    evidence,
    earlierTurnsAvailableViaHistory: previous || undefined,
    user,
  });
  if (new TextEncoder().encode(prompt).length > 120 * 1024) throw new Error("prompt_limit");
  return prompt;
}

/** Read only the current topic, including legacy messages. Never reattach old evidence,
 * unrelated imported sessions or the user's disabled memories. */
export function historyPage(topic: Topic, turn: number | null, offset: number) {
  const turns = topic.turns;
  if (!Number.isSafeInteger(offset) || offset < 0) return { error: "Invalid history offset" };
  if (turn != null) {
    const entry = turns[turn - 1];
    if (!entry) return { error: "Unknown turn", total: turns.length };
    const { user, answer, actions, error, harness, model, at } = entry;
    const text = JSON.stringify({ user, answer, actions, error });
    let end = Math.min(text.length, offset + 12000);
    if (end < text.length && /[\uD800-\uDBFF]/.test(text.charAt(end - 1))) end--;
    return { turn, at, harness, model, text: text.slice(offset, end), next_offset: end < text.length ? end : null };
  }
  const recent = turns.slice().reverse().slice(offset, offset + 12).map((entry, index) => ({
    turn: turns.length - offset - index,
    at: entry.at,
    harness: entry.harness,
    model: entry.model,
    user: entry.user.slice(0, 220),
    answer: entry.answer.slice(0, 360),
    error: entry.error,
  }));
  return {
    total: turns.length, turns: recent, next_offset: offset + recent.length < turns.length ? offset + recent.length : null,
  };
}

export function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
