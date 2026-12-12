/** The chat page's wire and storage shapes. Conversations live in this browser only. */

/** A model the chat can pick, read from the gateway's `/v1/codex-models` (or an instance's). */
export interface ChatModel {
  id: string;
  name: string;
  contextWindow: number | null;
  /** Effort levels the model takes, low to high; empty when it takes none. */
  efforts: string[];
  defaultEffort: string | null;
  images: boolean;
}

/** Where a turn goes: an instance's own route, or the default graph (`instance: null`). */
export interface ChatTarget {
  search?: boolean;
  instance: string | null;
  model: string;
  effort: string | null;
}

export interface ChatImage {
  id: string;
  mediaType: string;
  /** `data:<mediaType>;base64,…` */
  dataUrl: string;
  name: string;
  bytes: number;
  width: number;
  height: number;
}

export interface ChatUsage {
  input: number;
  output: number;
}

/** `incomplete`: the gateway ended the reply early (output limit, content filter); its text is kept. */
export type ChatMessageStatus = "streaming" | "done" | "incomplete" | "stopped" | "error";

export interface ChatMessage {
  id: string;
  role: "user" | "assistant";
  text: string;
  createdAt: number;
  images?: ChatImage[];
  /** Assistant only: what the model reasoned, when the stream shows it. */
  reasoning?: string;
  status?: ChatMessageStatus;
  /** Why an `incomplete` reply ended, as the gateway named it (`max_output_tokens`, `content_filter`, …). */
  incompleteReason?: string;
  error?: string;
  target?: ChatTarget;
  /** The gateway task (response id) of the turn. */
  taskId?: string;
  previous?: { model: string; text: string };
  searched?: boolean;
  queries?: string[];
  sources?: string[];
  /** The instance that answered, once the gateway's task list names it. */
  instance?: string;
  usage?: ChatUsage;
  firstTokenMs?: number;
  durationMs?: number;
}

export interface Conversation {
  id: string;
  /**
   * The gateway the conversation was held with (its address, or `demo`). Its history is sent
   * only there; continuing it on another gateway takes an explicit move.
   */
  gateway: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  target: ChatTarget;
  messages: ChatMessage[];
  /** Messages dropped from the start to stay under the per-conversation limit. */
  dropped: number;
}

export interface ChatSettings {
  maxConversations: number;
  maxMessages: number;
  systemPrompt: string;
}

/** One message as the gateway gets it. */
export interface ChatTurn {
  role: "user" | "assistant";
  text: string;
  images: ReadonlyArray<Pick<ChatImage, "dataUrl">>;
}

export interface ChatRequest {
  target: ChatTarget;
  /** Sent as `x-liftgate-session-id`, so the gateway keeps the conversation on one session. */
  sessionId: string;
  system: string;
  turns: ChatTurn[];
}

export type ChatEvent =
  | { kind: "web"; sources: string[]; queries?: string[] }
  | { kind: "task"; taskId: string }
  | { kind: "text"; delta: string }
  | { kind: "reasoning"; delta: string }
  | { kind: "usage"; usage: ChatUsage }
  | { kind: "done" }
  | { kind: "incomplete"; reason: string | null }
  | { kind: "error"; message: string };
