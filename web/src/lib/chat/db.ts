import type { Conversation } from "@/types/chat";

/**
 * Conversations live in this browser's IndexedDB, never on the gateway: one record per
 * conversation, written whole. When IndexedDB is unavailable (private windows on some
 * browsers), the chat keeps them in memory for the page's life.
 */
const DB_NAME = "liftgate-chat";
const STORE = "conversations";

let opening: Promise<IDBDatabase | null> | null = null;

function open(): Promise<IDBDatabase | null> {
  if (opening) return opening;
  opening = new Promise((resolve) => {
    let request: IDBOpenDBRequest;
    try {
      request = indexedDB.open(DB_NAME, 1);
    } catch {
      resolve(null);
      return;
    }
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains(STORE)) request.result.createObjectStore(STORE, { keyPath: "id" });
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => resolve(null);
    request.onblocked = () => resolve(null);
  });
  return opening;
}

function done(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error("IndexedDB write failed"));
    tx.onabort = () => reject(tx.error ?? new Error("IndexedDB write aborted"));
  });
}

/** Whether conversations outlive the page; `false` once IndexedDB could not be opened. */
export async function chatDbAvailable(): Promise<boolean> {
  return (await open()) !== null;
}

export async function loadConversations(): Promise<Conversation[]> {
  const db = await open();
  if (!db) return [];
  return new Promise((resolve) => {
    const request = db.transaction(STORE, "readonly").objectStore(STORE).getAll();
    request.onsuccess = () => resolve(Array.isArray(request.result) ? (request.result as Conversation[]) : []);
    request.onerror = () => resolve([]);
  });
}

export async function saveConversations(conversations: readonly Conversation[]): Promise<void> {
  const db = await open();
  if (!db || conversations.length === 0) return;
  const tx = db.transaction(STORE, "readwrite");
  const store = tx.objectStore(STORE);
  for (const conversation of conversations) store.put(conversation);
  await done(tx);
}

export async function deleteConversations(ids: readonly string[]): Promise<void> {
  const db = await open();
  if (!db || ids.length === 0) return;
  const tx = db.transaction(STORE, "readwrite");
  const store = tx.objectStore(STORE);
  for (const id of ids) store.delete(id);
  await done(tx);
}
