import type { SseFrame } from "@/lib/probe-sse";
import type { ChatEvent, ChatModel, ChatRequest } from "@/types/chat";

const str = (value: unknown): string | null => (typeof value === "string" ? value : null);
const num = (value: unknown): number | null => (typeof value === "number" && Number.isFinite(value) ? value : null);
const obj = (value: unknown): Record<string, unknown> =>
  value !== null && typeof value === "object" ? (value as Record<string, unknown>) : {};

/** The route a chat turn takes: an instance's own (`/p/<id>`), else the default graph. */
export function chatPath(instance: string | null, endpoint: string): string {
  return instance ? `/p/${encodeURIComponent(instance)}${endpoint}` : endpoint;
}

/** The `/v1/responses` body of a chat turn: the whole kept history, stateless, streamed. */
export function chatRequestBody(request: ChatRequest): Record<string, unknown> {
  const input = request.turns.map((turn) => {
    if (turn.role === "assistant") {
      return { role: "assistant", content: [{ type: "output_text", text: turn.text }] };
    }
    const content: Record<string, unknown>[] = turn.images.map((image) => ({
      type: "input_image",
      image_url: image.dataUrl,
    }));
    if (turn.text.length > 0 || content.length === 0) content.push({ type: "input_text", text: turn.text });
    return { role: "user", content };
  });
  const body: Record<string, unknown> = { model: request.target.model, stream: true, store: false, input };
  if (request.target.search) {
    body.tools = [{ type: "web_search" }];
    body.include = ["web_search_call.action.sources"];
  }
  const system = request.system.trim();
  if (system.length > 0) body.instructions = system;
  if (request.target.effort) body.reasoning = { effort: request.target.effort, summary: "auto" };
  return body;
}

function webEvents(output: unknown): ChatEvent[] {
  if (!Array.isArray(output)) return [];
  const urls = new Set<string>();
  const queries = new Set<string>();
  let searched = false;
  const add = (value: unknown) => {
    if (typeof value !== "string" || value.length > 2048 || urls.size >= 16) return;
    try {
      const url = new URL(value);
      if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) urls.add(url.href);
    } catch {
      // Ignore malformed citations without losing the answer.
    }
  };
  for (const raw of output) {
    const item = obj(raw);
    if (item.type === "web_search_call") {
      searched = true;
      const action = obj(item.action);
      for (const q of [action.query, ...(Array.isArray(action.queries) ? action.queries.slice(0, 16) : [])]) {
        if (typeof q === "string" && queries.size < 16 && q.trim()) queries.add(q.trim().slice(0, 512));
      }
      add(action.url);
      if (Array.isArray(action.sources)) for (const source of action.sources) add(obj(source).url);
    }
    if (!Array.isArray(item.content)) continue;
    for (const part of item.content) {
      const notes = obj(part).annotations;
      if (Array.isArray(notes)) for (const note of notes) {
        if (obj(note).type === "url_citation") add(obj(note).url);
      }
    }
  }
  if (!searched && !urls.size) return [];
  return [{ kind: "web", sources: [...urls], ...(queries.size ? { queries: [...queries] } : {}) }];
}

/** What one frame of the gateway's `/v1/responses` stream says about a chat turn. */
export function chatEvents(frame: SseFrame): ChatEvent[] {
  if (frame.data === "[DONE]") return [{ kind: "done" }];
  let body: Record<string, unknown>;
  try {
    body = obj(JSON.parse(frame.data));
  } catch {
    return [];
  }
  const type = str(body.type) ?? frame.event;
  switch (type) {
    case "response.web_search_call.searching":
      return [{ kind: "web", sources: [] }];
    case "response.output_item.added":
    case "response.output_item.done":
      return webEvents([body.item]);
    case "response.created": {
      const id = str(obj(body.response).id);
      return id ? [{ kind: "task", taskId: id }] : [];
    }
    case "response.output_text.delta": {
      const delta = str(body.delta);
      return delta ? [{ kind: "text", delta }] : [];
    }
    case "response.reasoning_summary_text.delta":
    case "response.reasoning_text.delta": {
      const delta = str(body.delta);
      return delta ? [{ kind: "reasoning", delta }] : [];
    }
    case "response.reasoning_summary_part.done":
      return [{ kind: "reasoning", delta: "\n\n" }];
    case "response.completed":
    case "response.incomplete": {
      const response = obj(body.response);
      const usage = obj(response.usage);
      const input = num(usage.input_tokens);
      const output = num(usage.output_tokens);
      const events = webEvents(response.output);
      if (input !== null || output !== null) events.push({ kind: "usage", usage: { input: input ?? 0, output: output ?? 0 } });
      // An incomplete reply keeps its text, but says why it stopped short.
      events.push(
        type === "response.incomplete"
          ? { kind: "incomplete", reason: str(obj(response.incomplete_details).reason) }
          : { kind: "done" },
      );
      return events;
    }
    case "response.failed":
      return [{ kind: "error", message: str(obj(obj(body.response).error).message) ?? "response.failed" }];
    case "error":
      return [{ kind: "error", message: str(obj(body.error).message) ?? str(body.message) ?? "error" }];
    default:
      return [];
  }
}

const EFFORT_ORDER = ["minimal", "low", "medium", "high", "xhigh", "max"];

/** The models of a `/v1/codex-models` answer the chat can offer: listed ones, in its order. */
export function chatModelsOf(answer: unknown): ChatModel[] {
  const models = obj(answer).models;
  if (!Array.isArray(models)) return [];
  return models.flatMap((raw): ChatModel[] => {
    const card = obj(raw);
    const id = str(card.slug);
    if (!id || card.visibility === "hide") return [];
    const levels = Array.isArray(card.supported_reasoning_levels) ? card.supported_reasoning_levels : [];
    const efforts = [
      ...new Set(levels.map((level) => str(obj(level).effort)).filter((e): e is string => !!e)),
    ].sort((a, b) => EFFORT_ORDER.indexOf(a) - EFFORT_ORDER.indexOf(b));
    const name = str(card.display_name);
    const window = num(card.context_window);
    const modalities = Array.isArray(card.input_modalities) ? card.input_modalities : ["text", "image"];
    return [
      {
        id,
        name: name && name.trim() !== "" ? name : id,
        contextWindow: window && window > 0 ? window : null,
        efforts,
        defaultEffort: str(card.default_reasoning_level),
        images: modalities.includes("image"),
      },
    ];
  });
}
