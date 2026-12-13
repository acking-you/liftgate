import type { UpdateWindow } from "@/lib/liveUpdates";
import type { Topic, Turn } from "@/lib/assistant/workspace";

export type Harness = { id: string; supported: boolean };
export type Selection = { harness: string; model: string };
export type Evidence = { label: string; text: string };
export type Issue = "draft" | "publish";
export type Snapshot = {
  cursor: string;
  revision: string;
  topics?: Topic[];
  running: Record<string, { entry: Turn; stage: string }>;
  unsaved: boolean;
};
export type TopicEdit =
  | { kind: "import"; topics: Topic[] }
  | { kind: "create" | "delete"; topic: string }
  | { kind: "rename"; topic: string; title: string }
  | ({ kind: "select"; topic: string } & Selection);
export type Input = Selection & {
  topic: string;
  after?: string;
  user: string;
  evidence: Evidence[];
  memories: string[];
  preferences: string[];
  images: string[];
  interrupt: boolean;
  continue_previous?: boolean;
  issue?: Issue;
  source_turn?: string;
};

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
  watch: (start: (update: UpdateWindow) => void) => () => void;
  inspect: () => Promise<{ harnesses: Harness[] }>;
  sync: (signal: AbortSignal, revision?: string, cursor?: string) => Promise<Snapshot>;
  edit: (revision: string, edit: TopicEdit) => Promise<void>;
  image: (id: string, signal: AbortSignal) => Promise<{ image: string }>;
  run: (input: Input) => Promise<void>;
  stop: (topic: string, id: string) => Promise<void>;
  failures: () => Promise<{ entries: FailureEntry[] }>;
};
