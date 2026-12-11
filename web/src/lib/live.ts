import type { CapturedFullMessage, CapturedFullPart, TaskSnapshot } from "@/types/telemetry";

/** One conversation as the gateway saw it: the turns of one routing session, newest first. */
export interface LiveThread {
  key: string;
  turns: TaskSnapshot[];
  newest: TaskSnapshot;
  running: boolean;
}

/** The session a turn belongs to: its routing session, else its provider session, else itself. */
export function conversationKey(task: TaskSnapshot): string {
  return task.routing_session ?? task.session_id ?? task.task_id;
}

/** Running conversations first, then the most recently started. Side tasks are left out. */
export function groupThreads(tasks: readonly TaskSnapshot[]): LiveThread[] {
  const byKey = new Map<string, TaskSnapshot[]>();
  for (const task of tasks) {
    if (task.auxiliary_task) continue;
    const key = conversationKey(task);
    const turns = byKey.get(key);
    if (turns) turns.push(task);
    else byKey.set(key, [task]);
  }
  const threads: LiveThread[] = [];
  for (const [key, turns] of byKey) {
    turns.sort((a, b) => b.started_at_unix_ms - a.started_at_unix_ms);
    const newest = turns[0];
    if (!newest) continue;
    threads.push({ key, turns, newest, running: turns.some((t) => t.finished_at_unix_ms === null) });
  }
  return threads.sort(
    (a, b) => Number(b.running) - Number(a.running) || b.newest.started_at_unix_ms - a.newest.started_at_unix_ms,
  );
}

/** Wrappers harnesses send as user text that a person did not write. */
export function isContextText(text: string, flagged: boolean): boolean {
  if (flagged) return true;
  const trimmed = text.trim();
  if (trimmed.length === 0) return true;
  if (trimmed.startsWith("# AGENTS.md instructions") || trimmed.startsWith("<INSTRUCTIONS>")) return true;
  // `<environment_context>…</environment_context>`, `<user_instructions>…`, `<system-reminder>…`
  return /^<([a-z][\w-]*)[\s>][\s\S]*<\/\1>$/i.test(trimmed);
}

export type ToolState = "pending" | "ok" | "failed";

/** A row of the transcript. Tool results are folded into the call they answer. */
export type ChatItem =
  | { kind: "user"; id: string; texts: string[]; images: Array<Extract<CapturedFullPart, { kind: "image" }>> }
  | { kind: "context"; id: string; texts: string[] }
  | { kind: "assistant"; id: string; text: string }
  | { kind: "reasoning"; id: string; text: string }
  | { kind: "image"; id: string; part: Extract<CapturedFullPart, { kind: "image" }> }
  | {
      kind: "tool";
      id: string;
      name: string;
      arguments: string;
      output: string | null;
      state: ToolState;
    };

function stripCallPrefix(id: string): string {
  return id.trim().replace(/^(?:call_|toolu_)/, "");
}

/** Turns the messages a request carried into chat rows, pairing each tool call with its result. */
export function buildChat(
  messages: readonly CapturedFullMessage[],
  failed: (output: string, isError: boolean) => boolean,
): ChatItem[] {
  const items: ChatItem[] = [];
  const calls = new Map<string, Extract<ChatItem, { kind: "tool" }>>();
  for (const message of messages) {
    const id = `m${message.index}`;
    let user: Extract<ChatItem, { kind: "user" }> | null = null;
    let context: Extract<ChatItem, { kind: "context" }> | null = null;
    message.parts.forEach((part, partIndex) => {
      const partId = `${id}p${partIndex}`;
      switch (part.kind) {
        case "text":
          if (message.role === "user") {
            if (isContextText(part.text, part.is_developer_instructions)) {
              if (!context) {
                context = { kind: "context", id: partId, texts: [] };
                items.push(context);
              }
              context.texts.push(part.text);
            } else {
              if (!user) {
                user = { kind: "user", id: partId, texts: [], images: [] };
                items.push(user);
              }
              user.texts.push(part.text);
            }
          } else if (part.text.trim()) {
            items.push({ kind: "assistant", id: partId, text: part.text });
          }
          break;
        case "reasoning":
          if (part.text.trim() && part.text !== "[redacted_thinking]") {
            items.push({ kind: "reasoning", id: partId, text: part.text });
          }
          break;
        case "image":
          if (message.role === "user") {
            if (!user) {
              user = { kind: "user", id: partId, texts: [], images: [] };
              items.push(user);
            }
            user.images.push(part);
          } else {
            items.push({ kind: "image", id: partId, part });
          }
          break;
        case "tool_call": {
          const call: Extract<ChatItem, { kind: "tool" }> = {
            kind: "tool",
            id: partId,
            name: part.name,
            arguments: part.arguments,
            output: null,
            state: "pending",
          };
          calls.set(part.call_id, call);
          calls.set(stripCallPrefix(part.call_id), call);
          items.push(call);
          break;
        }
        case "tool_result": {
          const call = calls.get(part.call_id) ?? calls.get(stripCallPrefix(part.call_id));
          const state: ToolState = failed(part.output, part.is_error) ? "failed" : "ok";
          if (call) {
            call.output = part.output;
            call.state = state;
          } else {
            items.push({ kind: "tool", id: partId, name: "", arguments: "", output: part.output, state });
          }
          break;
        }
      }
    });
  }
  return items;
}

export type ChatSegment = { kind: "text"; text: string } | { kind: "code"; code: string; lang: string };

/** Splits Markdown-style fenced code blocks out of a reply, so they render as code. */
export function splitFences(text: string): ChatSegment[] {
  const segments: ChatSegment[] = [];
  const fence = /^```([\w+-]*)[^\n]*\n([\s\S]*?)(?:^```[ \t]*$|(?![\s\S]))/gm;
  let last = 0;
  for (const match of text.matchAll(fence)) {
    const start = match.index ?? 0;
    if (start > last) segments.push({ kind: "text", text: text.slice(last, start) });
    segments.push({ kind: "code", lang: match[1] ?? "", code: (match[2] ?? "").replace(/\n$/, "") });
    last = start + match[0].length;
  }
  if (last < text.length) segments.push({ kind: "text", text: text.slice(last) });
  return segments.filter((s) => s.kind === "code" || s.text.trim().length > 0);
}
