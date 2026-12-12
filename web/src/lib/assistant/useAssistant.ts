import { useCallback, useEffect, useRef, useState } from "react";
import { useGateway } from "@/hooks/gateway";
import { ApiError } from "@/lib/api";
import { chatGatewayOf } from "@/lib/chat/store";
import type { AssistantEvent, Evidence, Harness, Outcome, Proposal } from "@/types/assistant";
import {
  activeMemories,
  buildPrompt,
  load,
  newId,
  putTopic,
  save,
  topicOf,
  type Turn,
  type Workspace,
} from "./workspace";

export function errorCode(error: unknown) {
  return error instanceof ApiError
    ? (error.code ?? "unavailable")
    : error instanceof Error
      ? error.message
      : "unavailable";
}

type Draft = { text: string; evidence: Evidence[]; omit: string[] };
const blank = (): Draft => ({ text: "", evidence: [], omit: [] });

/** Owned by the app shell, so opening a panel or navigating never restarts the run. */
export function useAssistant(visible: boolean) {
  const { client } = useGateway();
  const api = client.assistant;
  const gateway = chatGatewayOf(client);
  const [data, setData] = useState<Workspace>();
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [harnesses, setHarnesses] = useState<Harness[]>();
  const [loading, setLoading] = useState(false);
  const [storageError, setStorageError] = useState("");
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [active, setActive] = useState<Turn>();
  const [stage, setStage] = useState<AssistantEvent["kind"]>();
  const [review, setReview] = useState<Proposal & { expires: number }>();
  const [pending, setPending] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>();
  const run = useRef<AbortController | null>(null);
  const locked = useRef(false);
  const mounted = useRef(false);
  const attempted = useRef<typeof api>(undefined);
  const opened = useRef(false);
  const topic = data && topicOf(data);
  const draft = (topic && drafts[topic.id]) || blank();
  const notes = data ? activeMemories(data) : [];

  useEffect(() => {
    setOutcome(undefined);
    setError("");
  }, [topic?.id]);

  const restore = useCallback(async () => {
    try {
      const stored = await load(gateway);
      if (!mounted.current) return;
      setData(stored);
      setStorageError("");
    } catch (err) {
      setStorageError(errorCode(err));
    }
  }, [gateway]);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      run.current?.abort();
    };
  }, []);
  useEffect(() => {
    if (visible && !opened.current) {
      opened.current = true;
      void restore();
    }
  }, [visible, restore]);
  useEffect(
    () => () => {
      run.current?.abort();
    },
    [client],
  );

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
  useEffect(() => {
    if (visible && api && attempted.current !== api) {
      attempted.current = api;
      void detect();
    }
  }, [visible, api, detect]);

  const change = (patch: Partial<Draft>) => {
    if (!topic) return;
    setDrafts((prev) => ({ ...prev, [topic.id]: { ...(prev[topic.id] ?? blank()), ...patch } }));
  };
  const store = async (value: Workspace) => {
    if (locked.current || (storageError && storageError !== "workspace_full")) return;
    locked.current = true;
    setSaving(true);
    try {
      const saved = await save(gateway, value);
      if (mounted.current) {
        setData(saved);
        setStorageError("");
        // Deleting a topic also forgets its unsent text and selected excerpts.
        setDrafts((previous) =>
          Object.fromEntries(Object.entries(previous).filter(([id]) => saved.topics.some((entry) => entry.id === id))),
        );
      }
      return saved;
    } catch (err) {
      setStorageError(errorCode(err));
    } finally {
      locked.current = false;
      setSaving(false);
    }
  };
  const update = async (next: Workspace) => {
    if (!run.current && !active) return store(next);
  };
  const configured = !!data?.model && !!harnesses?.some((h) => h.supported && h.id === data.harness);
  const send = async () => {
    const user = draft.text.trim();
    if (!api || !topic || !data || !user || !configured || run.current || active || locked.current) return;
    const controller = new AbortController();
    run.current = controller;
    const memory = notes.filter((n) => !draft.omit.includes(n.id));
    let turn: Turn = {
      id: newId(),
      at: Date.now(),
      harness: data.harness,
      model: data.model,
      user,
      answer: "",
      evidence: draft.evidence,
      memories: memory.map((m) => m.id),
      actions: [],
    };
    const record = (base: Workspace, entry: Turn) =>
      putTopic(base, {
        ...topic,
        title: topic.title || user.slice(0, 44),
        turns: [...topic.turns, entry],
      });
    let started: Workspace | undefined;
    setError("");
    setOutcome(undefined);
    setStage(undefined);
    try {
      const prompt = buildPrompt(topic, memory, user, draft.evidence);
      // Claim the next revision before dispatch. A stale tab must never send.
      started = await store(record(data, { ...turn, error: "interrupted" }));
      if (!started) return;
      if (controller.signal.aborted) throw new Error("stopped");
      change(blank());
      setActive(turn);
      await api.run({ harness: data.harness, model: data.model, prompt }, controller.signal, (event) => {
        if (controller.signal.aborted) return;
        setStage(event.kind);
        if (event.kind === "review") {
          setReview({ ...event, expires: Date.now() + event.seconds * 1000 });
          setPending(false);
        }
        if (event.kind === "outcome") {
          setReview(undefined);
          setOutcome(event);
          turn = {
            ...turn,
            actions: [...turn.actions, { tool: event.tool, status: event.status, awaiting: event.awaiting }],
          };
        }
        if (event.kind === "text") turn = { ...turn, answer: [turn.answer, event.text].filter(Boolean).join("\n\n") };
        if (event.kind === "tool") turn = { ...turn, actions: [...turn.actions, { tool: event.tool }] };
        setActive(turn);
      });
    } catch (err) {
      const code = controller.signal.aborted ? "stopped" : errorCode(err);
      if (started) turn = { ...turn, error: code };
      else setError(code);
    } finally {
      setReview(undefined);
      if (started && mounted.current) {
        const next = record(started, turn);
        if (!(await store(next))) setData(next); // Leave the unsaved reply available for export.
      }
      run.current = null;
      setActive(undefined);
    }
  };
  const decide = async (approve: boolean) => {
    if (!api || !review || pending) return;
    setPending(true);
    try {
      await api.decide(review.id, approve);
    } catch (err) {
      setError(errorCode(err));
      setPending(false);
    }
  };
  return {
    data,
    topic,
    update,
    storageError,
    restore,
    draft,
    change,
    notes,
    harnesses,
    detect,
    loading,
    configured,
    send,
    active,
    stage,
    review,
    decide,
    pending,
    outcome,
    error,
    setError,
    saving,
    busy: !!active || saving,
    stop: () => run.current?.abort(),
  };
}

export type AssistantState = ReturnType<typeof useAssistant>;
