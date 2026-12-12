import type { GatewayClient } from "@/lib/api";
import type { Evidence } from "@/types/assistant";
import type { CapturedFullMessage, TaskSnapshot, ToolCallRecord } from "@/types/telemetry";
import { isContextText } from "@/lib/live";

export type TranscriptRow = { role: "user" | "assistant" | "tool" | "error" | "document"; text: string };
export type Transcript = { title: string; harness: string; rows: TranscriptRow[]; partial: boolean };
export const maxAttachment = 16000;

// Best effort only. Always preview, never forward an imported document automatically.
export function redact(text: string): string {
  return (
    text
      .replace(/-----BEGIN [^-]*PRIVATE KEY-----[\s\S]*?(?:-----END [^-]*PRIVATE KEY-----|$)/gi, "[private key]")
      // Header values can contain several credentials separated by spaces, commas or semicolons.
      .replace(/\b((?:set-)?cookie|(?:proxy-)?authorization)["']?[ \t]*[:=][ \t]*["']?[^\r\n"']*/gi, "$1 [redacted]")
      .replace(
        /(x-api-key|api[_-]?key|password|access[_-]?token|secret|bearer)["']?\s*[:= ]\s*["']?(?:Bearer\s+)?[^\s,"'}]+/gi,
        "$1 [redacted]",
      )
      .replace(/\b(?:sk-|github_pat_|gh[pousr]_|glpat-|xox[baprs]-)[a-zA-Z0-9_.-]{10,}/g, "[token]")
      .replace(/(https?:\/\/)[^/\s]+@/gi, "$1[redacted]@")
      .replace(
        /\b(?:localhost|127\.\d+\.\d+\.\d+|10\.\d+\.\d+\.\d+|192\.168\.\d+\.\d+|172\.(?:1[6-9]|2\d|3[01])\.\d+\.\d+)(?::\d+)?\b/gi,
        "[local]",
      )
      .replace(/(?:\/(?:Users|home|private\/var|var\/folders|tmp)\/|[A-Za-z]:\\+Users\\+)[^\s"']+/g, "[path]")
      .replace(/[\w.+-]+@[\w.-]+\.[A-Za-z]{2,}/g, "[email]")
  );
}

export function evidence(label: string, value: unknown): Evidence {
  const text = redact(typeof value === "string" ? value : JSON.stringify(value, null, 2));
  return {
    label: redact(label).slice(0, 160),
    text: text.length <= maxAttachment ? text : text.slice(0, maxAttachment - 2) + "\n…",
  };
}

// The client object represents a single connection lifetime, even if a later
// connection uses the same URL. Never forward a late result to its successor.
const previews = new WeakMap<GatewayClient, (item: Evidence) => void>();

export function onEvidence(client: GatewayClient, preview: (item: Evidence) => void) {
  previews.set(client, preview);
  return () => {
    if (previews.get(client) === preview) previews.delete(client);
  };
}

/** Opens a preview on the originating gateway. The user still chooses what to send. */
export function previewEvidence(client: GatewayClient, item: Evidence): boolean {
  const preview = previews.get(client);
  if (!preview) return false;
  preview(item);
  return true;
}

export function taskEvidence(task: TaskSnapshot, version: string): Evidence {
  const {
    task_id,
    route_graph,
    route_trace,
    provider_id,
    harness_profile,
    requested_model,
    resolved_model,
    optimization_mode,
    started_at_unix_ms,
    phase,
    elapsed_ms,
    ttft_ms,
    client_tool_calls,
    error_message,
  } = task;
  return evidence(task_id, {
    version,
    task_id,
    route_graph,
    route_trace,
    provider_id,
    harness_profile,
    requested_model,
    resolved_model,
    optimization_mode,
    started_at_unix_ms,
    phase,
    elapsed_ms,
    ttft_ms,
    client_tool_calls,
    error_message,
  });
}

export async function toolEvidence(client: GatewayClient, tool: ToolCallRecord) {
  const data = await client.toolCallDetail(tool.call_id);
  if (data.call_id !== tool.call_id || data.task_id !== tool.task_id) throw new Error("unavailable");
  return evidence(tool.wire_tool_name + " · " + tool.call_id, {
    call_id: data.call_id,
    task_id: data.task_id,
    provider: data.provider_id,
    model: data.model_id,
    harness: data.harness_profile,
    route: data.route,
    error: data.error_kind,
    repaired: data.v4a_auto_repaired,
    sanitized: data.output_sanitized,
    spilled: data.output_spilled,
    input: data.wire_arguments.slice(0, 3000),
    forwarded: data.client_arguments?.slice(0, 3000),
    output: data.output_blocks
      .flatMap((b) => (b.type === "text" ? [b.text] : []))
      .join("\n")
      .slice(0, 4000),
    forwarded_output: data.forwarded_output?.slice(0, 4000),
  });
}

function visible(messages: CapturedFullMessage[], answer: string): TranscriptRow[] {
  const rows: TranscriptRow[] = [];
  for (const msg of messages) {
    if (!["assistant", "user", "tool"].includes(msg.role)) continue;
    for (const part of msg.parts) {
      if (part.kind === "text" && !isContextText(part.text, part.is_developer_instructions)) {
        rows.push({
          role: msg.role === "assistant" ? "assistant" : msg.role === "tool" ? "tool" : "user",
          text: part.text,
        });
      } else if (part.kind === "tool_call") rows.push({ role: "tool", text: part.name + "\n" + part.arguments });
      else if (part.kind === "tool_result") rows.push({ role: part.is_error ? "error" : "tool", text: part.output });
    }
  }
  if (answer) rows.push({ role: "assistant", text: answer });
  return rows;
}

export async function liveTranscript(client: GatewayClient, task: TaskSnapshot): Promise<Transcript> {
  const kept = await client.liveConversation(task.task_id, true);
  return {
    title: task.task_id,
    harness: task.harness_profile ?? "Liftgate",
    rows: visible(kept.messages ?? [], kept.output),
    partial: kept.history_truncated || kept.omitted_messages > 0 || kept.output_dropped_bytes > 0 || !kept.finished,
  };
}

export async function captureTranscript(client: GatewayClient, id: string): Promise<Transcript> {
  const { record, payload } = await client.contextCaptureDetail(id);
  return {
    title: id,
    harness: record.harness_profile ?? "Liftgate",
    rows: visible(payload.messages, payload.assistant_output ?? payload.assistant_output_preview),
    partial: payload.payload_truncated || !!payload.assistant_output_truncated || !payload.assistant_output,
  };
}

type Json = Record<string, unknown>;
const obj = (value: unknown): Json => (value && typeof value === "object" ? (value as Json) : {});
const stringify = (v: unknown) => (typeof v === "string" ? v : JSON.stringify(v ?? ""));

/** User-selected exports only. Never scan a home, follow file references or reattach a CLI. */
export async function readExport(file: File, harness: string): Promise<Transcript> {
  if (file.size > 4 * 1024 * 1024) throw new Error("file_limit");
  const raw = await file.text();
  const rows: TranscriptRow[] = [];
  let partial = false;
  const add = (role: TranscriptRow["role"], value: unknown) => {
    if (rows.length >= 2000) {
      partial = true;
      return;
    }
    const text = stringify(value);
    if (text.trim()) rows.push({ role, text });
  };
  if (/\.(txt|md)$/i.test(file.name)) {
    for (let i = 0; i < raw.length; i += 8000) add("document", raw.slice(i, i + 8000));
  } else {
    let records: unknown[];
    try {
      const root: unknown = JSON.parse(raw);
      const list = obj(root).messages ?? obj(root).entries ?? root;
      records = Array.isArray(list) ? list : [list];
    } catch {
      records = [];
      for (const line of raw.split(/\r?\n/)) {
        if (!line.trim()) continue;
        try {
          records.push(JSON.parse(line));
        } catch {
          partial = true;
        }
        if (records.length >= 5000) {
          partial = true;
          break;
        }
      }
    }
    if (records.length > 5000) partial = true;
    for (const row of records.slice(0, 5000)) {
      if (rows.length >= 2000) {
        partial = true;
        break;
      }
      const item = obj(row);
      const message = obj(item.message ?? (item.type === "response_item" ? item.payload : item));
      const role = message.role ?? obj(message.info).role;
      if (role === "system" || role === "developer" || message.type === "reasoning") continue;
      const content = message.parts ?? message.content;
      const parts = Array.isArray(content) ? content : [message];
      for (const part of parts) {
        if (rows.length >= 2000) {
          partial = true;
          break;
        }
        const block = obj(part);
        if (["thinking", "reasoning", "redacted_thinking", "image"].includes(String(block.type))) continue;
        if (["function_call", "toolCall", "tool_use", "tool"].includes(String(block.type))) {
          const state = obj(block.state);
          add(state.status === "error" ? "error" : "tool", {
            name: block.name ?? block.tool,
            input: block.arguments ?? block.input ?? state.input,
            output: state.output ?? state.error,
          });
        } else if (
          ["function_call_output", "tool_result"].includes(String(block.type)) ||
          role === "toolResult" ||
          role === "tool"
        ) {
          add(block.is_error || message.isError ? "error" : "tool", block.output ?? block.text ?? block.content);
        } else if (role === "user" || role === "assistant") {
          const text = typeof part === "string" ? part : (block.text ?? block.content);
          if (typeof text === "string" && !isContextText(text, false)) add(role, text);
        }
      }
    }
  }
  if (!rows.length) throw new Error("no_messages");
  return { harness, rows, partial, title: file.name };
}

/** Explicit browser-only read of a public GitHub file at the current HEAD, pinned to the
 * commit returned by GitHub. Never include credentials, follow redirects or proxy a URL. */
export async function publicSource(repo: string, path: string, signal: AbortSignal): Promise<string> {
  if (
    !/^[\w.-]+\/[\w.-]+$/.test(repo) ||
    !path ||
    path.length > 500 ||
    [...repo.split("/"), ...path.split("/")].some((p) => !p || p === "." || p === ".." || !/^[\w.-]+$/.test(p))
  ) {
    throw new Error("source_error");
  }
  const get = async (url: string, accept: string) => {
    const response = await fetch("https://api.github.com/repos/" + repo + url, {
      headers: { Accept: accept },
      credentials: "omit",
      redirect: "error",
      referrerPolicy: "no-referrer",
      signal,
    });
    if (!response.ok || !response.body) throw new Error("source_error");
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let size = 0,
      text = "";
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return text + decoder.decode();
        size += value.byteLength;
        if (size > 1024 * 1024) throw new Error("file_limit");
        text += decoder.decode(value, { stream: true });
      }
    } finally {
      await reader.cancel().catch(() => undefined);
    }
  };
  // Read just the commit identity. The full HEAD response can contain every file diff.
  const commits: unknown = JSON.parse(await get("/commits?per_page=1", "application/vnd.github+json"));
  const head = Array.isArray(commits) ? obj(commits[0]).sha : null;
  if (typeof head !== "string" || !/^[a-f0-9]{40}$/.test(head)) throw new Error("source_error");
  const raw = await get("/contents/" + path + "?ref=" + head, "application/vnd.github.raw+json");
  return "https://github.com/" + repo + "/blob/" + head + "/" + path + "\n" + raw;
}
