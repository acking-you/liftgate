export interface RecoveryPolicy {
  scan_seconds: number;
  idle_seconds: number;
  failed_seconds: number;
  paste_bytes: number;
  history_bytes: number;
  capacity_bytes: number;
  high_percent: number;
  low_percent: number;
  metadata_days: number;
}

export type Stage = "P0" | "P1" | "P2" | "P3" | "fresh";
export interface RecoveryTransfer {
  tool_match_failure?: string;
  method?: "direct" | "live_tool" | "live_prefix" | "native_resume" | "transcript_fork" | "inline_history" | "reader";
  reuse?: "first_turn" | "awaiting_tool" | "compacted_tool" | "exact_prefix" | "verified_checkpoint" | "no_checkpoint" | "ambiguous" | "foreign_results" | "expired_tool_results" | "auxiliary_history" | "no_text_boundary" | "large_delta";
  matched_messages?: number;
  delta_messages?: number;
  archived_images?: number;
  pruned_prefix_images?: number;
  native_usage?: import("@/types/telemetry").AcpUsage;
  usage_shared?: boolean;
  reader_calls?: number;
  first_summary_ms?: number;
  first_text_ms?: number;
  summary_source?: "transcript";
  text_source?: "transcript" | "display" | "stop";
  trigger: "ordinary" | "live" | "resume" | "external_tools" | "input_limit" | "both" | "large_history" | "large_tool_history";
  paste_limit?: number;
  terminal?: {
    prepare_ms: number;
    paste_ms: number;
    pasted_bytes: number;
    hook_text_bytes?: number;
    first_difference_byte?: number;
    suffix_visible: boolean;
    enter_sent: boolean;
    hook_received: boolean;
    ack_ms: number | null;
    issue: string | null;
  };
  normalized_bytes: number;
  input_limit: number;
  prompt_bytes: number;
  image_count: number;
  image_bytes: number;
  image_count_limit: number;
  image_bytes_limit: number;
  prepared_count: number;
  prepared_bytes: number;
  removed: number;
  removed_bytes: number;
  optimized: number;
  count_exceeded: boolean;
  bytes_exceeded: boolean;
  submitted_ms: number | null;
  reader_bytes: number;
  reader_parts: number;
  confirmed_parts: number;
}
export interface Recovery {
  session_ref?: string;
  transfer?: RecoveryTransfer;
  id: string;
  usage_id: string | null;
  source_usage_id: string | null;
  source: string;
  source_model: string | null;
  requested_model: string;
  instance: string;
  model: string;
  protocol: string;
  stage: Stage;
  failed_stage: Stage | null;
  status: "loading" | "running" | "waiting" | "completed" | "failed" | "cancelled";
  failure: string | null;
  messages: number;
  calls: number;
  results: number;
  tools: number;
  images: number;
  estimated_tokens: number;
  file_bytes: number;
  files: "none" | "staging" | "present" | "reclaimed" | "cleanup_failed";
  created_ms: number;
  accessed_ms: number;
  acknowledged_ms: number | null;
  elapsed_ms: number | null;
  deleted_ms: number | null;
  retired_ms: number | null;
  reclaim_ms: number | null;
}

export interface RecoveryPage {
  policy: RecoveryPolicy;
  stats: {
    active: number; total: number; imports: number; successful: number;
    failed: number; waiting: number; disk_bytes: number; reclaimed: number;
    stages: Partial<Record<Stage, number>>; sources: Record<string, number>;
  };
  records: Recovery[];
  matched: number;
  last_scan_ms: number;
  orphaned: number;
  storage_errors: number;
  storage_ready: boolean;
}
export interface Collection { reclaimed: number; freed_bytes: number; protected: number; errors: number }

type Request = <T>(path: string, method: "GET" | "PUT" | "POST", body?: unknown, signal?: AbortSignal) => Promise<T>;

export function recoveryApi(request: Request) {
  const path = (id: string) => {
    if (!/^[a-f0-9]{32}$/.test(id)) throw new Error("Invalid recovery ID");
    return "/api/recovery/" + id;
  };
  return {
    page: (filter: string, offset: number, limit: number, signal: AbortSignal) =>
      request<RecoveryPage>("/api/recovery?" + new URLSearchParams({ filter, offset: String(offset), limit: String(limit) }), "GET", undefined, signal),
    detail: (id: string, signal: AbortSignal) => request<Recovery>(path(id), "GET", undefined, signal),
    collect: () => request<Collection>("/api/recovery/gc", "POST"),
    release: (id: string) => request<Collection>(path(id) + "/release", "POST"),
    save: (body: RecoveryPolicy) => request<RecoveryPolicy>("/api/recovery/policy", "PUT", body),
  };
}
export type RecoveryApi = ReturnType<typeof recoveryApi>;
export const isProtected = (row: Recovery) => ["loading", "running", "waiting"].includes(row.status);
export const percentage = (value: number, total: number) => total === 0 ? "—" : (value * 100 / total).toFixed(1).replace(/\.0$/, "") + "%";
