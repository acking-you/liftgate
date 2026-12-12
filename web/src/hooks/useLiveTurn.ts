import { useEffect, useMemo, useRef, useState } from "react";
import { useGateway } from "@/hooks/gateway";
import { useResource, useRevisionResource } from "@/hooks/useResource";
import { ApiError, errorMessage, type GatewayClient } from "@/lib/api";
import type { LiveConversation, TaskSnapshot } from "@/types/telemetry";

interface Copy {
  client: GatewayClient;
  id: string;
  conversation: LiveConversation | null;
  error?: string;
}

/** The watch is a 30-second lease. Keep only the selected turn in the browser. */
export function useLiveTurn(task: TaskSnapshot | null) {
  const { client, snapshot } = useGateway();
  const id = task?.task_id;
  const finished = task?.finished_at_unix_ms != null;
  const [copy, setCopy] = useState<Copy | null>(null);
  const memory = copy?.id === id && copy?.client === client ? copy : null;
  const terminal = useRef(finished);
  terminal.current = finished;

  useEffect(() => {
    let stopped = false;
    let timer: number | undefined;
    const renew = async () => {
      try { await client.liveConversations(); } catch { /* Reconnect on the next renewal. */ }
      if (!stopped) timer = window.setTimeout(renew, 10_000);
    };
    void renew();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [client]);

  useEffect(() => {
    if (!id) return;
    let stopped = false;
    let timer: number | undefined;
    let previous: LiveConversation | null = null;
    const poll = async () => {
      try {
        let next = await client.liveConversation(id, !previous);
        if (stopped) return;
        if (previous && next.history_revision !== previous.history_revision) {
          next = await client.liveConversation(id, true);
        } else if (previous) {
          next = { ...next, messages: previous.messages };
        }
        if (stopped) return;
        previous = next;
        setCopy({ client, id, conversation: next });
        if (next.finished) return;
      } catch (err) {
        if (stopped) return;
        const missing = err instanceof ApiError && err.status === 404;
        setCopy({ client, id, conversation: previous, error: missing ? undefined : errorMessage(err) });
        if (missing) {
          // The task can be announced just before its live history is registered.
          // Do not give up forever on the first 404, or retry an expired turn.
          if (!terminal.current) timer = window.setTimeout(poll, 2500);
          return;
        }
      }
      timer = window.setTimeout(poll, 1000);
    };
    void poll();
    return () => { stopped = true; window.clearTimeout(timer); };
  }, [client, id]);

  // Capture is controlled separately by the user. Never enable it from Live or
  // request unrelated payloads. The index can arrive after the final SSE update.
  const summary = snapshot?.context_capture;
  const lookup = !!id && finished && memory !== null && !memory.conversation && !!summary?.stored_records;
  const index = useRevisionResource(lookup ? () => client.contextCaptures() : null, client, summary?.revision ?? -1);
  const record = lookup ? index.data?.records.find((r) => r.task_id === id && r.raw_request_bytes == null) : null;
  const key = useMemo(() => ({ client, id, at: record?.recorded_at_unix_ms }), [client, id, record?.recorded_at_unix_ms]);
  const capture = useResource(record && id ? () => client.contextCaptureDetail(id) : null, key);
  const payload = record ? capture.data?.payload : null;
  const conversation = memory?.conversation;
  const fallback = task?.output_tail || task?.output_preview || "";
  return {
    source: conversation ? "memory" : payload ? "capture" : "preview",
    loading: !!id && (!memory || (lookup && (index.status === "loading" || capture.status === "loading"))),
    error: memory?.error ?? (lookup ? (index.error ?? capture.error) : null),
    messages: conversation?.messages ?? payload?.messages,
    omitted: conversation?.omitted_messages ?? 0,
    truncated: conversation?.history_truncated ?? payload?.payload_truncated ?? false,
    output: conversation?.output || payload?.assistant_output || payload?.assistant_output_preview || fallback,
    reasoning: conversation?.reasoning ?? payload?.assistant_reasoning ?? "",
    clipped: conversation ? conversation.output_dropped_bytes > 0
      : payload ? !!payload.assistant_output_truncated
      : task?.output_tail != null && task.output_chars > [...fallback].length,
  } as const;
}
