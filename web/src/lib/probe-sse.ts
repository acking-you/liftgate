import type { ProbeEvent, ProbeProtocol, ProbeSpec } from "@/types/telemetry";

function basePath(providerId?: string, passthrough = false): string {
  const route = providerId ? `/p/${encodeURIComponent(providerId)}${passthrough ? "@passthrough" : ""}` : "";
  return `${route}/v1`;
}

/** The SDK appends /chat/completions to the base URL. Keep both in sync with the probe. */
export function chatCompletionsUrls(origin: string, providerId?: string, passthrough = false) {
  const baseUrl = origin + basePath(providerId, passthrough);
  return { baseUrl, endpoint: `${baseUrl}/chat/completions` };
}

export function probePath({ providerId, protocol, passthrough }: ProbeSpec): string {
  switch (protocol) {
    case "openai_chat_completions":
      return chatCompletionsUrls("", providerId, passthrough).endpoint;
    case "openai_responses":
      return `${basePath(providerId)}/responses`;
    case "anthropic_messages":
      return `${basePath(providerId)}/messages`;
  }
}

export function probeBody({ model, prompt, protocol, imageUrls }: ProbeSpec) {
  if (protocol === "openai_responses") return { model, stream: true, input: prompt };
  if (protocol === "anthropic_messages") {
    return { model, stream: true, messages: [{ role: "user", content: prompt }], max_tokens: 1024 };
  }
  const content = imageUrls?.length
    ? [...imageUrls.map((url) => ({ type: "image_url", image_url: { url } })), { type: "text", text: prompt }]
    : prompt;
  return { model, stream: true, messages: [{ role: "user", content }], max_completion_tokens: 1024 };
}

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

/** What one frame from the selected client API says about a probe. */
export function probeEvents(protocol: ProbeProtocol, frame: SseFrame): ProbeEvent[] {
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
  if (protocol === "openai_chat_completions") {
    if (body.error || type === "error") return failure("error");
    const choice = Array.isArray(body.choices) ? obj(body.choices[0]) : {};
    const delta = obj(choice.delta);
    const events = text(delta.content);
    const id = str(body.id);
    // Liftgate's chat_id replaces only the prefix of the underlying Responses task id.
    if (delta.role === "assistant" && id?.startsWith("chatcmpl-")) {
      events.unshift({ kind: "task", taskId: id.replace(/^chatcmpl-/, "resp_") });
    }
    if (choice.finish_reason === "length" || choice.finish_reason === "content_filter") {
      events.push({ kind: "incomplete", reason: choice.finish_reason });
    }
    // The finish chunk can be followed by usage. Only [DONE] completes the stream.
    return events;
  }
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
