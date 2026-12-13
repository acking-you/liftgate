import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useGateway } from "@/hooks/gateway";
import { ApiError } from "@/lib/api";
import type { UpdateWindow } from "@/lib/liveUpdates";
import { chatGatewayOf } from "@/lib/chat/store";
import type { ChatImage } from "@/types/chat";
import type { Evidence, Harness, Issue, Snapshot, TopicEdit } from "@/types/assistant";
import { activeMemories, empty, load, save, topicOf, type Topic, type Workspace } from "./workspace";

export function errorCode(error: unknown) {
  return error instanceof ApiError
    ? (error.code ?? "unavailable")
    : error instanceof Error
      ? error.message
      : "unavailable";
}

type Draft = { text: string; evidence: Evidence[]; images: ChatImage[]; omit: string[]; issue?: Issue };
const blank = (): Draft => ({ text: "", evidence: [], images: [], omit: [] });
type Remote = Snapshot & { topics: Topic[] };

function topicEdit(data: Workspace, next: Workspace): TopicEdit | undefined {
  const before = topicOf(data);
  const after = topicOf(next);
  if (!next.topics.some((t) => t.id === before.id)) return { kind: "delete", topic: before.id };
  if (!data.topics.some((t) => t.id === after.id)) return { kind: "create", topic: after.id };
  if (before.id !== after.id) return;
  if (after.title !== before.title) return { kind: "rename", topic: after.id, title: after.title };
  if (after.selection && after.selection !== before.selection) {
    const { harness, model } = after.selection;
    return { kind: "select", topic: after.id, model, harness };
  }
}

/** One subscription per gateway. The browser owns only the viewing position,
 * unsent drafts and local preferences. No fetch owns a native process. */
export function useAssistant(visible: boolean) {
  const { client } = useGateway();
  const api = client.assistant;
  const gateway = chatGatewayOf(client);
  const viewKey = "liftgate-assistant-topic:" + gateway;
  const [local, setLocal] = useState<Workspace>();
  const [remote, setRemote] = useState<Remote>();
  const [selected, setSelected] = useState(() => {
    try { return sessionStorage.getItem(viewKey); } catch { return null; }
  });
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [harnesses, setHarnesses] = useState<Harness[]>();
  const [loading, setLoading] = useState(false);
  const [storageError, setStorageError] = useState("");
  const [temporary, setTemporary] = useState(false);
  const [legacy, setLegacy] = useState<Workspace>();
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [opened, setOpened] = useState(false);
  const [retry, setRetry] = useState(0);
  const poll = useRef<AbortController | null>(null);
  const locked = useRef(false);
  const navigation = useRef(0);
  const current = useRef<Remote | undefined>(undefined);
  const choose = (id: string) => {
    navigation.current++;
    setSelected(id);
    try { sessionStorage.setItem(viewKey, id); } catch { /* tab-only preference */ }
  };

  const data = useMemo(() => {
    if (!local) return;
    if (!remote) return local.topics.some((t) => t.id === local.active) ? local : undefined;
    const topics = remote.topics.map((item) => {
      const run = remote.running[item.id];
      if (!run || item.turns.at(-1)?.id !== run.entry.id) return item;
      return { ...item, turns: [...item.turns.slice(0, -1), run.entry] };
    });
    const viewed = topics.find((t) => t.id === (selected ?? local.active)) ?? topics[0];
    if (!viewed) return;
    return { ...local, topics, active: viewed.id, harness: viewed.selection?.harness ?? local.harness,
      model: viewed.selection?.model ?? local.model };
  }, [remote, local, selected]);
  const topic = data && topicOf(data);
  const draft = (topic && drafts[topic.id]) || blank();
  const notes = data ? activeMemories(data) : [];
  const running = remote?.running ?? {};
  const run = topic && running[topic.id];
  const active = run?.entry;
  const stage = run?.stage ?? (topic?.turns.at(-1)?.answer && !topic.turns.at(-1)?.error ? "done" : undefined);

  useEffect(() => { setError(""); }, [topic?.id]);
  useEffect(() => { if (visible) setOpened(true); }, [visible]);
  const detect = useCallback(async () => {
    if (!api) return;
    setLoading(true);
    try {
      setHarnesses((await api.inspect()).harnesses);
    } catch {
      setHarnesses(undefined);
    } finally {
      setLoading(false);
    }
  }, [api]);
  useEffect(() => { if (opened) void detect(); }, [opened, detect]);

  const sync = useCallback(async (watch?: UpdateWindow) => {
    if (!api || (watch && (watch.signal.aborted || poll.current))) return;
    poll.current?.abort();
    const controller = new AbortController();
    poll.current = controller;
    const { signal } = controller;
    const cancel = () => controller.abort();
    watch?.signal.addEventListener("abort", cancel, { once: true });
    const previous = current.current;
    const timer = window.setTimeout(() => controller.abort(new DOMException("Timeout", "TimeoutError")), 25_000);
    try {
      const snapshot = await api.sync(signal, previous?.revision, watch?.streaming ? previous?.cursor : undefined);
      if (signal.aborted) return;
      setStorageError(snapshot.unsaved ? "assistant_storage" : "");
      if (snapshot.cursor === previous?.cursor) return previous;
      const next = { ...snapshot, topics: snapshot.topics ?? previous?.topics ?? [] };
      current.current = next;
      setRemote(next);
      return next;
    } finally {
      window.clearTimeout(timer);
      watch?.signal.removeEventListener("abort", cancel);
      if (poll.current === controller) poll.current = null;
    }
  }, [api]);

  useEffect(() => {
    if (!opened) return;
    let live = true;
    let timer: number;
    const start = async () => {
      try {
        let stored: Workspace;
        try {
          stored = await load(gateway);
          if (live) setTemporary(false);
        } catch (err) {
          // A private window without IndexedDB must still be able to reattach
          // and stop a gateway job. Native access starts disabled as usual.
          if (!api) throw err;
          stored = empty();
          if (live) setTemporary(true);
        }
        if (!live) return;
        if (!api) { setLocal(stored); return; }
        const initial = await sync();
        if (!live || !initial) return;
        const old = stored.revision ? stored.topics : [];
        const missing = old.filter((item) => !initial.topics.some((t) => t.id === item.id));
        if (missing.length || !initial.topics.length) {
          // Import only missing topics. Never replace a newer server copy or
          // send a browser grant, notes, or archives to the gateway.
          try {
            const edit: TopicEdit = missing.length
              ? { kind: "import", topics: missing }
              : { kind: "create", topic: stored.active || empty().active };
            await api.edit(initial.revision, edit);
          } catch (err) {
            if (errorCode(err) === "workspace_changed") throw err;
            if (!missing.length) throw err;
            if (!initial.topics.length) {
              await api.edit(initial.revision, { kind: "create", topic: empty().active });
            }
          }
          if (!live) return;
          await sync();
        }
        if (!live) return;
        const migrated = old.every((topic) => current.current?.topics.some((t) =>
          t.id === topic.id && topic.turns.every((turn, i) => t.turns[i]?.id === turn.id)));
        let prefs = stored;
        if (migrated && old.length) {
          prefs = await save(gateway, { ...stored, topics: [] });
        } else if (!old.length) {
          prefs = { ...stored, topics: [] };
        }
        if (!live) return;
        setLegacy(migrated ? undefined : stored);
        setLocal(prefs);
      } catch (err) {
        if (!live) return;
        if (err instanceof ApiError && [401, 403, 404, 405].includes(err.status)) {
          setStorageError("assistant_local");
          return;
        }
        setStorageError(errorCode(err));
        if (api) timer = window.setTimeout(() => setRetry((v) => v + 1), 2000);
      }
    };
    void start();
    return () => {
      live = false;
      window.clearTimeout(timer);
      poll.current?.abort();
    };
  }, [api, gateway, opened, retry, sync]);

  // Keep following a running topic for the companion, but never leave an
  // idle, closed assistant holding a socket. The cursor catches up on return.
  const observing = !!local && (visible || Object.keys(running).length > 0);
  useEffect(() => {
    if (!api || !observing) return;
    return api.watch((update) => {
      const { signal, streaming } = update;
      let timer: number | undefined;
      let checked = false;
      const watch = async () => {
        if (signal.aborted) return;
        if (locked.current || poll.current) {
          timer = window.setTimeout(watch, 150);
          return;
        }
        let delay = streaming ? 100 : 1500;
        try {
          // A changed cursor returns immediately. Check only once we hold
          // a real long poll, not on each token update.
          if (streaming && !checked) {
            timer = window.setTimeout(() => {
              checked = true;
              update.checkCapacity();
            }, 250);
          }
          await sync(update);
        } catch (err) {
          if (signal.aborted) return;
          if (!(err instanceof DOMException && err.name === "AbortError")) {
            setStorageError("assistant_disconnected");
            delay = 2000;
          }
        } finally {
          window.clearTimeout(timer);
        }
        if (!signal.aborted) timer = window.setTimeout(watch, delay);
      };
      signal.addEventListener("abort", () => window.clearTimeout(timer), { once: true });
      void watch();
    });
  }, [api, observing, sync]);

  const change = (patch: Partial<Draft>) => {
    if (!topic) return;
    setDrafts((prev) => ({ ...prev, [topic.id]: { ...(prev[topic.id] ?? blank()), ...patch } }));
  };
  const reportError = (err: unknown) => {
    const code = errorCode(err);
    if (code === "workspace_changed") {
      // Refresh a conflicting snapshot. Never replay a send, stop or deletion.
      if (err instanceof ApiError) void sync().catch(() => setStorageError("assistant_disconnected"));
      else setRetry((v) => v + 1);
    }
    setError(code);
  };
  const update = async (next: Workspace) => {
    if (!data || !local) return;
    const edit = topicEdit(data, next);
    if (api && !edit && next.active !== data.active) {
      choose(next.active);
      return next;
    }
    if (locked.current) return;
    locked.current = true;
    setSaving(true);
    try {
      if (api && edit) {
        if (!remote) throw new Error("assistant_disconnected");
        const from = navigation.current;
        try {
          await api.edit(remote.revision, edit);
        } catch (err) {
          // Another topic can finish while the user clicks New. Creating a
          // fresh UUID is independent of that edit and can be retried safely.
          if (edit.kind !== "create" || errorCode(err) !== "workspace_changed") throw err;
          const latest = await sync();
          if (!latest || latest.topics.some((t) => t.id === edit.topic)) throw err;
          await api.edit(latest.revision, edit);
        }
        const saved = await sync();
        const viewed = saved?.topics.find((t) => t.id === next.active) ?? saved?.topics[0];
        if (viewed && navigation.current === from) choose(viewed.id);
        if (edit.kind === "delete") setDrafts((prev) => {
          const rest = { ...prev };
          delete rest[edit.topic];
          return rest;
        });
      }
      if (!api || next.memory !== data.memory || next.archives !== data.archives || next.nativeAccess !== data.nativeAccess || edit?.kind === "select") {
        const prefs = api ? {
          ...local, active: next.active, harness: topicOf(next).selection?.harness ?? next.harness,
          model: topicOf(next).selection?.model ?? next.model, nativeAccess: next.nativeAccess,
          memory: next.memory, archives: next.archives,
        } : next;
        setLocal(temporary ? prefs : await save(gateway, prefs));
      }
      return next;
    } catch (err) {
      reportError(err);
    } finally {
      locked.current = false;
      setSaving(false);
    }
  };

  const configured = !!remote && !!data?.nativeAccess && !!data.model &&
    !!harnesses?.some((h) => h.supported && h.id === data.harness);
  const send = async (action?: { text: string; publish?: boolean; source?: string; resume?: boolean }) => {
    // Filing from a specific message or resuming never consumes an unrelated draft.
    const useDraft = !action || (action.publish && !action.source);
    const user = [action?.text, useDraft && draft.text].filter(Boolean).join("\n\n").trim();
    if (!api || !topic || !data || (!user && !draft.images.length && !draft.evidence.length) || !configured || locked.current) return;
    locked.current = true;
    setSaving(true);
    setError("");
    const memory = notes.filter((n) => !draft.omit.includes(n.id));
    try {
      await api.run({
        topic: topic.id, after: topic.turns.at(-1)?.id, interrupt: !!active,
        continue_previous: action?.resume,
        harness: data.harness, model: data.model, user,
        preferences: memory.map((m) => m.text), memories: memory.map((m) => m.id),
        evidence: useDraft ? draft.evidence : [],
        images: useDraft ? draft.images.map((image) => image.dataUrl.slice(image.dataUrl.indexOf(",") + 1)) : [],
        issue: action?.publish ? "publish" : action ? undefined : draft.issue,
        source_turn: action?.source,
      });
      if (useDraft) change(blank());
      await sync();
    } catch (err) {
      reportError(err);
    } finally {
      locked.current = false;
      setSaving(false);
    }
  };
  const stop = async () => {
    if (!api || !topic || !active) return;
    try {
      await api.stop(topic.id, active.id);
      await sync();
    } catch (err) {
      reportError(err);
    }
  };
  return {
    data, topic, update, storageError, temporary, legacy, restore: () => setRetry((v) => v + 1),
    draft, change, notes, harnesses, detect, loading, configured, send, active, running,
    stage, error, setError, saving, busy: saving, stop,
  };
}

export type AssistantState = ReturnType<typeof useAssistant>;
