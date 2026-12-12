/** The assistant can request earlier turns of the active topic over its own SSE channel. */
export type Harness = { id: string; supported: boolean };
export type Selection = { harness: string; model: string };
export type Evidence = { label: string; text: string };
export type AssistantEvent =
  | { kind: "ready"; count: number }
  | { kind: "working" }
  | { kind: "tool"; tool: string }
  | { kind: "session"; resumed: boolean }
  | { kind: "history"; id: string; turn: number | null; offset: number }
  | { kind: "outcome"; tool: string; status: number; awaiting: boolean }
  | { kind: "text"; text: string }
  | { kind: "done" }
  | { kind: "error"; code: string };

export type FailureEntry = {
  recorded_at_unix_ms: number;
  call_id: string;
  task_id: string;
  provider_id: string;
  model_id: string;
  harness_profile: string;
  wire_tool_name: string;
  client_tool_name?: string;
  route: string;
  status: string;
  error_kind: string;
  fingerprint: string;
};

export type AssistantApi = {
  inspect: () => Promise<{ harnesses: Harness[] }>;
  run: (
    turn: Selection & { prompt: string; access: "native"; segment: string; resume: boolean },
    signal: AbortSignal,
    onEvent: (event: AssistantEvent) => void | Promise<void>,
  ) => Promise<void>;
  history: (id: string, page: unknown, signal: AbortSignal) => Promise<{ accepted: boolean }>;
  failures: () => Promise<{ entries: FailureEntry[] }>;
};
