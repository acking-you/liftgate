import type { ProbeEvent, TaskProtocol } from "@/types/telemetry";

export interface SseFrame {
  event: string;
  data: string;
}

/** Longest unfinished frame kept while waiting for its end; the gateway never sends one this long. */
export const MAX_SSE_PENDING_CHARS = 1 << 20;

/** Splits the complete frames off `buffer`, returning the unfinished rest to wait for more bytes. */
export function splitSseFrames(buffer: string): { frames: SseFrame[]; rest: string } {
  // A final "\r" may be the first half of a "\r\n" still on its way: it waits for the next bytes.
  const held = buffer.endsWith("\r") ? "\r" : "";
  const text = buffer.slice(0, buffer.length - held.length).replace(/\r\n?/g, "\n");
  const frames: SseFrame[] = [];
  let start = 0;
  for (;;) {
    const end = text.indexOf("\n\n", start);
    if (end < 0) break;
    const raw = text.slice(start, end);
    start = end + 2;
    let event = "message";
    const data: string[] = [];
    for (const line of raw.split("\n")) {
      if (line.startsWith("event:")) event = line.slice(6).trim();
      else if (line.startsWith("data:")) data.push(line.slice(line.startsWith("data: ") ? 6 : 5));
    }
    if (data.length > 0) frames.push({ event, data: data.join("\n") });
  }
  return { frames, rest: text.slice(start) + held };
}

const str = (value: unknown): string | null => (typeof value === "string" ? value : null);
const obj = (value: unknown): Record<string, unknown> =>
  value !== null && typeof value === "object" ? (value as Record<string, unknown>) : {};

/** What one frame of the gateway's `/v1/responses` or `/v1/messages` stream says about a probe. */
export function probeEvents(protocol: TaskProtocol, frame: SseFrame): ProbeEvent[] {
  if (frame.data === "[DONE]") return [{ kind: "done" }];
  let body: Record<string, unknown>;
  try {
    body = obj(JSON.parse(frame.data));
  } catch {
    return [];
  }
  const type = str(body.type) ?? frame.event;
  const text = (value: unknown): ProbeEvent[] => {
    const delta = str(value);
    return delta ? [{ kind: "text", delta }] : [];
  };
  const thinking = (value: unknown): ProbeEvent[] => {
    const delta = str(value);
    return delta ? [{ kind: "thinking", chars: [...delta].length }] : [];
  };
  const failure = (fallback: string): ProbeEvent[] => [
    { kind: "error", message: str(obj(body.error).message) ?? str(body.message) ?? fallback },
  ];
  if (protocol === "openai_responses") {
    switch (type) {
      case "response.created": {
        const id = str(obj(body.response).id);
        return id ? [{ kind: "task", taskId: id }] : [];
      }
      case "response.output_text.delta":
        return text(body.delta);
      case "response.reasoning_summary_text.delta":
      case "response.reasoning_text.delta":
        return thinking(body.delta);
      case "response.completed":
      case "response.incomplete":
        return [{ kind: "done" }];
      case "response.failed":
        return [{ kind: "error", message: str(obj(obj(body.response).error).message) ?? "response.failed" }];
      case "error":
        return failure("error");
      default:
        return [];
    }
  }
  switch (type) {
    case "message_start": {
      const id = str(obj(body.message).id);
      return id ? [{ kind: "task", taskId: id }] : [];
    }
    case "content_block_delta": {
      const delta = obj(body.delta);
      if (delta.type === "text_delta") return text(delta.text);
      if (delta.type === "thinking_delta") return thinking(delta.thinking);
      return [];
    }
    case "message_stop":
      return [{ kind: "done" }];
    case "error":
      return failure("error");
    default:
      return [];
  }
}
