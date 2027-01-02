/** Liftgate's routing API, as the gateway serves it (`/api/routing`, `/api/routes`, …). */

export type ErrorClass =
  | "quota_exhausted"
  | "rate_limited"
  | "auth_failed"
  | "model_unavailable"
  | "context_overflow"
  | "upstream_unavailable"
  | "timeout"
  | "connection"
  | "protocol"
  | "invalid_request"
  | "slow_start"
  | "any"
  | "unknown";

export type NodeKind = "instance" | "pool" | "chain" | "route" | "unknown";
export type Select = "weighted" | "priority" | "least_busy" | "quota" | "unknown";
export type Stick = "session" | "request" | "unknown";
export type AllCooling = "soonest" | "fail" | "unknown";
export type ReturnPolicy = "stay" | "when_recovered" | "unknown";
/** `"auto"`, `"none"` or seconds. */
export type CooldownSpec = "auto" | "none" | number;

export interface When {
  errors: ErrorClass[];
  slow_start_ms?: number;
  cooldown?: CooldownSpec;
  cooldown_scope?: "instance" | "instance_model";
}

export interface ModelRule {
  only?: string[];
  except?: string[];
  map?: Record<string, string>;
}

export interface AutoMembers {
  source?: string;
  exclude?: string[];
  weights?: Record<string, number>;
}

export interface RouteNode {
  id?: string;
  kind: NodeKind;
  label?: string;
  weight?: number;
  model_weights?: Record<string, number>;
  when?: When;
  optimization?: Record<string, unknown>;
  instance?: string;
  models?: ModelRule;
  /** (route) The graph this node stands for. */
  route?: string;
  members?: RouteNode[];
  auto_members?: AutoMembers;
  select?: Select;
  stick?: Stick;
  failover?: When;
  when_all_cooling?: AllCooling;
  /** (pool) At most this many of its accounts have their CLI running at once. */
  max_online?: number;
  stages?: RouteNode[];
  return?: ReturnPolicy;
  max_attempts?: number;
  max_failover_ms?: number;
}

export interface RouteGraph {
  id: string;
  name?: string;
  revision?: number;
  preferred?: string;
  on_unknown_model?: "preferred" | "reject";
  catalog?: { listing?: ModelListing; qualified?: boolean };
  /** Models made of several instances' models, by the name requests use. */
  model_groups?: Record<string, ModelGroup>;
  root: RouteNode;
}

/** How harness model menus list a graph's models. */
export type ModelListing = "split" | "merged" | "all";

/** One instance's model in a model group. */
export interface GroupMember {
  instance: string;
  /** The model the instance serves; the group's name when unset. */
  model?: string;
  /** Share of new sessions (default 1, 0 takes none). */
  weight?: number;
}

/** Several instances' models offered as one model, shared out by weight. */
export interface ModelGroup {
  label?: string;
  members: GroupMember[];
}

export interface Fragment {
  liftgate: "route-fragment";
  version: number;
  nodes: RouteNode[];
}

export interface Cooldown {
  instance: string;
  model?: string;
  /** Only the models that draw on this quota group ("Gemini Models"). */
  quota_group?: { label: string; families: string[] };
  error: ErrorClass;
  until_ms: number;
  trace?: string;
}

export type AuthorKind = "dashboard" | "cli" | "agent" | "unknown";
export interface Author {
  kind: AuthorKind;
  session?: string;
}

export interface CommitRecord {
  revision: number;
  at_ms: number;
  author: Author;
  message?: string;
  routes: string[];
  bindings: boolean;
  /** The agent whose commit a person approved. */
  proposed_by?: Author;
}

export type Scope = "config" | { session: string };

export interface ChangesetSummary {
  id: string;
  scope: Scope;
  author: Author;
  created_ms: number;
  updated_ms: number;
  ops: number;
  base_revision: number;
  stale: boolean;
  /** Bumped by every change: what `If-Match` compares. */
  version: number;
  /** An agent committed it and it waits for a person. */
  submitted?: Submission;
}

export interface Submission {
  at_ms: number;
  author: Author;
  message?: string;
  apply: Apply;
}

export interface Issue {
  level: "error" | "warning";
  code: string;
  route?: string;
  node?: string;
  detail?: string;
}

export interface ValidationReport {
  errors: Issue[];
  warnings: Issue[];
}

export interface Bindings {
  default: string;
  harness?: Record<string, string>;
}

export interface RoutingConfig {
  graphs: Record<string, RouteGraph>;
  bindings: Bindings;
}

export interface SessionDraftView {
  session: string;
  base_graph: string;
  base_revision: number;
  graph: RouteGraph;
  graph_changed: boolean;
  reset_overlay: boolean;
  use_route?: string | null;
  pins?: Record<string, string>;
}

/** What one edit did besides the obvious. */
export interface OpEffectView {
  created?: string[];
  /** Settings a node lost in its new place (`node.field`). */
  dropped?: string[];
  routes?: string[];
}

export interface ChangesetView extends ChangesetSummary {
  config?: RoutingConfig;
  session?: SessionDraftView;
  can_undo: boolean;
  can_redo: boolean;
  report: ValidationReport;
  effects?: OpEffectView[];
}

export interface NodeChange {
  node: string;
  fields: string[];
}

export interface GraphDiff {
  route: string;
  change: "added" | "removed" | "changed" | "unknown";
  fields?: string[];
  added?: string[];
  removed?: string[];
  moved?: string[];
  changed?: NodeChange[];
}

export interface ConfigDiff {
  graphs?: GraphDiff[];
  default?: [string, string];
  harness?: Array<{ harness: string; from?: string; to?: string }>;
}

export interface DraftDiff {
  config?: ConfigDiff;
  graph?: GraphDiff;
  conflict?: { base_revision: number; live_revision: number; theirs: ConfigDiff; ours: ConfigDiff };
  pins_changed?: boolean;
  reset_overlay?: boolean;
  use_route?: string | null;
}

export type Apply = "next_user_turn" | "next_request";

export interface CommitOutcome {
  committed: boolean;
  revision: number;
  routes: string[];
  bindings: boolean;
  apply: Apply;
  sessions_switching: number;
  session?: string;
  /** An agent's commit waits for a person (the routing settings ask for review). */
  awaiting_review?: boolean;
  changeset?: string;
}

export interface GraphSummary {
  id: string;
  name: string;
  revision: number;
  default: boolean;
  harnesses: string[];
  instances: string[];
  nodes: number;
  stages: number;
  automatic: boolean;
  sessions: number;
  /** Graphs its route nodes stand for. */
  uses?: string[];
  /** Graphs with a route node that stands for it. */
  used_by?: string[];
}

export interface HarnessInfo {
  id: string;
  label: string;
  route?: string;
  effective: string;
  sessions: number;
  launchers: string[];
}

export interface Overview {
  revision: number;
  default: string;
  graphs: GraphSummary[];
  harnesses: HarnessInfo[];
  cooldowns: Cooldown[];
  changesets: ChangesetSummary[];
  history: CommitRecord[];
  load_error?: string;
}

export interface InstanceView {
  id: string;
  display_name: string;
  driver: string;
  ready: boolean;
  automatic: boolean;
  enabled: boolean;
  stateful: boolean;
  /** Runs a CLI on the gateway's machine, which a pool's `max_online` counts. */
  local_cli?: boolean;
  /** Whether that CLI runs, and whether a turn needs it. */
  presence?: "offline" | "idle" | "busy";
  /** The instances that sign in to the same account. */
  same_account?: string[];
  models: number;
  /** Its model ids, when asked for. */
  model_ids?: string[];
  in_flight: number;
  cooldowns: Cooldown[];
}

export interface CatalogServe {
  instance: string;
  node: string;
  served_as?: string;
  share: number;
  ready: boolean;
  /** An earlier stage serves the model too: this one only takes it over after a failure. */
  fallback?: boolean;
}

export interface CatalogModel {
  id: string;
  served_by: CatalogServe[];
  /** A `model@instance` entry. */
  qualified?: boolean;
  /** A model group: `served_by` are its members. */
  group?: boolean;
  label?: string;
  /** Harness model menus list it (requests can name every entry). */
  listed?: boolean;
}

export interface GraphCatalog {
  route: string;
  revision: number;
  listing?: ModelListing;
  models: CatalogModel[];
}

export type RouteSourceKind = "path" | "header" | "overlay" | "session" | "harness" | "default" | "unknown";

export interface TraceGraphRef {
  id: string;
  revision: number;
  overlay?: boolean;
  source: RouteSourceKind;
}

export interface BoundMember {
  pool: string;
  member: string;
  instance?: string;
  pinned: boolean;
}

export interface SessionView {
  id: string;
  aliases: string[];
  harness?: string;
  launch?: string;
  created_ms: number;
  last_active_ms: number;
  turns: number;
  active: boolean;
  graph: TraceGraphRef;
  chosen_graph?: string;
  overlay_base?: string;
  /** The base graph's revision when the tuned copy was made, and now. */
  overlay_base_revision?: number;
  overlay_base_live?: number;
  /** Changes committed to its own routing, oldest first. */
  notes?: SessionNote[];
  place: { bindings?: Record<string, string>; pins?: Record<string, string>; stages?: Record<string, number> };
  bound: BoundMember[];
  pending?: { on_user_turn: boolean; committed_ms: number; overlay?: boolean; graph?: string | null; routes: string[] };
  last?: { instance?: string; model?: string; at_ms?: number; trace?: string };
  config_revision: number;
  stale: boolean;
  document?: RouteGraph;
}

export type CandidateStatus = "eligible" | "cooling" | "not_ready" | "no_model" | "tried" | "zero_weight" | "unavailable" | "unknown";

export interface SpillEvent {
  kind: "history" | "tool_result" | "tool_catalog" | "instructions" | "context";
  reason: "byte_limit" | "message_limit" | "both_limits" | "prompt_budget" | "archive_budget" | "schema_budget" | "instructions_budget" | "tool_result_budget" | "instruction_examples" | "catalog_compaction";
  storage: "created" | "reused" | "failed" | "memory";
  original_bytes: number;
  budget_bytes?: number;
  inline_bytes?: number;
  history?: {
    scope: "cold_replay" | "warm_delta" | "tool_reply";
    first: number;
    last: number;
    message_limit: number;
    inline_from: number | null;
  };
}

export type TraceStep =
  | { step: "spill"; instance: string; event: SpillEvent; occurrences?: number }
  | { step: "unknown_model"; model: string; preferred?: string; rejected: boolean }
  | { step: "stage"; node: string; stage: number; skipped?: number[] }
  | {
      step: "pool";
      node: string;
      decision: string;
      chosen: string;
      instance?: string;
      roll?: number;
      candidates?: Array<{ node: string; instance?: string; weight: number; status: CandidateStatus }>;
    }
  | {
      step: "attempt";
      node: string;
      instance: string;
      model?: string;
      outcome: "ok" | "failed" | "unknown";
      error?: ErrorClass;
      first_byte_ms?: number;
      elapsed_ms: number;
    }
  | { step: "failover"; node: string; via: "pool" | "chain" | "unknown"; error: ErrorClass; to: string; cooldown_until_ms?: number }
  | { step: "cooldown"; instance: string; model?: string; error: ErrorClass; until_ms: number }
  | { step: "online"; instance: string; offline?: string[]; waited_ms: number }
  | { step: "unknown" };

export type TraceStatus = "running" | "ok" | "failed" | "rejected" | "unknown";

export interface RouteTrace {
  id: string;
  started_ms: number;
  session?: string;
  harness?: string;
  model?: string;
  task?: string;
  graph: TraceGraphRef;
  steps: TraceStep[];
  result: { status: TraceStatus; instance?: string; model?: string; error?: ErrorClass; duration_ms: number };
}

/** An edit operation (`POST /api/changesets/{id}/ops`). */
export type Op =
  | { op: "create_route"; id: string; name?: string; from?: string; root?: RouteNode }
  | { op: "delete_route"; id: string }
  | { op: "set_route"; route?: string; set: Record<string, unknown>; clear?: string[] }
  | { op: "add"; route?: string; parent: string; index?: number; node: RouteNode }
  | { op: "remove"; route?: string; node: string }
  | { op: "move"; route?: string; node: string; parent: string; index?: number }
  | { op: "update"; route?: string; node: string; set?: Record<string, unknown>; clear?: string[] }
  | { op: "wrap"; route?: string; nodes: string[]; kind: "pool" | "chain"; id?: string }
  | { op: "unwrap"; route?: string; node: string }
  | { op: "paste"; route?: string; fragment?: Fragment; library?: string; at?: string; axis: "horizontal" | "vertical" | "inside" }
  | { op: "replace"; route?: string; document: RouteGraph }
  | { op: "set_model_group"; route?: string; name: string; group: ModelGroup }
  | { op: "remove_model_group"; route?: string; name: string }
  | { op: "set_default"; route: string }
  | { op: "bind_harness"; harness: string; route: string | null }
  | { op: "rebind"; instance: string | null }
  | { op: "use_route"; route: string | null }
  | { op: "reset_overlay" }
  | { op: "rebase_overlay" };

export interface SimulateInput {
  model?: string;
  harness?: string;
  session?: string;
  route?: string;
  failures?: Array<{ instance: string; error: ErrorClass }>;
  seed?: number;
  new_user_turn?: boolean;
}

export type NoteKind = "tuned" | "reset" | "rebound" | "moved_graph" | "saved_as";

/** A change committed to one session's own routing. */
export interface SessionNote {
  at_ms: number;
  turn: number;
  author: Author;
  changes: NoteKind[];
  message?: string;
  apply: Apply;
  proposed_by?: Author;
}

export interface RoutingSettings {
  agent_commits: "direct" | "review" | "unknown";
}

export interface SavedFragment {
  name: string;
  description?: string;
  fragment: Fragment;
  saved_ms: number;
  author: Author;
}

/** Failed attempts in recent traces, by error class and instance. */
export interface FailureStats {
  since_ms: number;
  traces: number;
  classes: Record<string, number>;
  instances: Record<string, Record<string, number>>;
}

export interface RevisionDiff {
  route: string;
  from: number;
  to: number;
  diff?: GraphDiff;
  before: RouteGraph;
  after: RouteGraph;
}

export type ChangesetChange = "opened" | "edited" | "submitted" | "committed" | "discarded";

/** `GET /api/routing/events`: what changed in routing. */
export type RoutingEvent =
  | { type: "committed"; changeset: string; record: CommitRecord }
  | { type: "session_committed"; changeset: string; session: string; note: SessionNote }
  | { type: "changeset"; changeset: string; scope: Scope; change: ChangesetChange; author: Author; at_ms: number }
  | { type: "settings"; settings: RoutingSettings; at_ms: number }
  | { type: "fragments"; name: string; at_ms: number };
