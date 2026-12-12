/** Only explicit, human-selected evidence leaves the browser. */
export type Harness = { id: string; supported: boolean };
export type Selection = { harness: string; model: string };
export type Evidence = { label: string; text: string };
export type Proposal = {
  kind: "review";
  id: string;
  tool: string;
  effect: string;
  before: unknown;
  args: unknown;
  seconds: number;
};
export type Outcome = {
  kind: "outcome";
  id: string;
  tool: string;
  status: number;
  awaiting: boolean;
  after: unknown;
};
export type AssistantEvent =
  | { kind: "ready"; count: number }
  | { kind: "working" }
  | { kind: "tool"; tool: string }
  | Proposal
  | Outcome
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
    turn: Selection & { prompt: string },
    signal: AbortSignal,
    onEvent: (event: AssistantEvent) => void,
  ) => Promise<void>;
  decide: (id: string, approve: boolean) => Promise<{ accepted: boolean }>;
  failures: () => Promise<{ entries: FailureEntry[] }>;
};
