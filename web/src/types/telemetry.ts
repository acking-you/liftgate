export interface StderrLogEntry {
  timestamp_unix_ms: number;
  line: string;
}

export interface AcpProcessTelemetry {
  connected: boolean;
  standby?: boolean;
  pid: number | null;
  binary_path: string;
  session_cwd: string;
  os: string;
  arch: string;
  supervision_strategy: string;
  protocol_version: number;
  agent_name: string | null;
  agent_version: string | null;
  started_at_unix_ms: number;
  uptime_secs: number;
  default_model: string;
  acp_mode: string;
  rpc_requests_sent: number;
  rpc_responses_received: number;
  rpc_notifications_received: number;
  rpc_pending_in_flight: number;
  active_prompt_streams: number;
  agy_proxy?: string | null;
  auto_update_enabled?: boolean;
  latest_known_version?: string | null;
  last_update_check_unix_ms?: number | null;
  last_auto_update_unix_ms?: number | null;
  last_auto_updated_from?: string | null;
  auto_update_note?: string | null;
  recent_stderr: StderrLogEntry[];
}

export type SessionSlotState = "running" | "suspended" | "idle";

export type PromptCacheWarmth = "active" | "hot" | "warm" | "cold" | "unknown";

export interface SessionMcpSummary {
  harness_profile: string;
  orchestrator_mode?: string | null;
  is_passthrough: boolean;
  declared_tools: number;
  eager_tools: number;
  virtualized_hubs: number;
  wire_bytes: number;
}

export type OptimizationMode = "optimized" | "passthrough" | "custom";

export interface OptimizationPolicy {
  prompt_distillation: boolean;
  tool_virtualization: boolean;
  code_mode_enhancements: boolean;
  strip_billing_noise: boolean;
  spill_truncation?: boolean | null;
  /** Forward only the 10 most recent images / media parts (missing on older gateways). */
  media_retention?: boolean;
}

/** Wire driver of a provider profile (`ProviderDriverKind::as_str`). */
export type ProviderDriverKind =
  | "agy_acp"
  | "openai_responses"
  | "anthropic_messages"
  | "google_gemini"
  | "codex_app_server"
  | "grok_acp"
  | "claude_code"
  | "codebuddy_acp"
  | "grok_bot"
  | "gemini_app"
  | "pi_rpc"
  | "omp_rpc"
  | (string & {});

export type ProviderFamily = "stateful_session" | "stateless_http" | (string & {});

export type UpstreamWireProtocol =
  | "claude_tui"
  | "acp_session"
  | "app_server_session"
  | "grok_bot_rpc"
  | "gemini_app_web"
  | "pi_rpc_session"
  | "omp_rpc_session"
  | "openai_responses"
  | "anthropic_messages"
  | "google_generate_content"
  | (string & {});

export type ToolWireMode = "acp_loopback_mcp" | "native_api_tools" | (string & {});

/** Whether a provider can serve a request right now. */
export type ProviderReadiness = "ready" | "missing_credentials" | "disabled" | "unknown";

export interface ProviderTelemetrySummary {
  id: string;
  display_name: string;
  driver: ProviderDriverKind;
  family: ProviderFamily;
  wire_protocol: UpstreamWireProtocol;
  tool_wire_mode: ToolWireMode;
  enabled: boolean;
  active: boolean;
  /** Absent on gateways older than 0.3.0; derive from `enabled` / `auth_configured`. */
  status?: ProviderReadiness;
  auth_configured: boolean;
  auth_source: string;
  code_mode?: boolean;
  claude_session?: { version: string; model: string; code_mode: boolean };
  endpoint?: string | null;
  default_model: string;
  fast_model?: string | null;
  title_model?: string | null;
  spill_enabled: boolean;
  /** Opaque; changes whenever a setting deciding the provider's account changes (0.3.3+). */
  launch_revision?: string | null;
  data_dir?: string | null;
  isolated_state?: boolean;
  /** `data_dir` is one the gateway made, which deleting the instance with its sign-in removes. */
  managed_state?: boolean;
  is_builtin?: boolean;
  builtin?: boolean;
  /** Other instances signing in to the same account (same CLI login, variable or key). */
  shares_sign_in_with?: string[];
  /** The gateway can run this instance's official headless CLI sign-in. */
  uses_local_account?: boolean;
  native_login?: boolean;
  /** The dashboard can run a zero-terminal Web UI sign-in session (CLI or vault key) for this instance. */
  web_login?: boolean;
  /** The saved proxy it uses (`proxies.json`). */
  proxy_id?: string | null;
  /** A proxy URL of its own, masked. */
  configured_proxy?: string | null;
  /** It uses no proxy, even when a default is set. */
  force_direct_proxy?: boolean;
  /** The proxy its requests go through now, masked; null when direct. */
  effective_proxy?: string | null;
}

/** What removing an instance did with the directory it kept its sign-in in. */
export interface RemovedStateDir {
  path?: string;
  /** `deleted`: its own directory; `kept`: as asked; `shared`: another instance uses it; `custom`: one the person chose. */
  outcome: "deleted" | "kept" | "shared" | "custom" | "failed";
  shared_with?: string;
  error?: string;
}

export interface RemoveProviderResult {
  ok: boolean;
  removed: boolean;
  /** A built-in provider is reset to its defaults instead. */
  reset: boolean;
  active_provider?: string;
  /** Absent before 0.3.20, and `null` when the instance kept no directory of its own. */
  state_dir?: RemovedStateDir | null;
}

/** Credential source of a provider profile (the key itself is never sent to the dashboard). */
export type ProviderAuth = { kind: "none" } | { kind: "env"; var: string } | { kind: "stored" };

export interface ProviderModelEntry {
  id: string;
  display_name: string;
  context_window_tokens: number;
  auto_compact_token_limit: number;
  max_output_tokens?: number;
  harness_context_window_tokens?: number;
  harness_auto_compact_token_limit?: number;
  supports_reasoning?: boolean;
  supports_vision?: boolean;
}

/** Editable provider profile, as persisted in `providers.json`. */
export interface ProviderProfile {
  id: string;
  driver: ProviderDriverKind;
  display_name: string;
  enabled: boolean;
  endpoint?: string | null;
  command?: string | null;
  command_args?: string[];
  code_mode?: boolean;
  data_dir?: string | null;
  local_account?: string;
  /** Signs in with the CLI's default state, like the built-in instance (set on its forks). */
  cli_default_state?: boolean;
  auth: ProviderAuth;
  proxy_id?: string | null;
  proxy?: string | null;
  force_direct_proxy: boolean;
  default_model: string;
  fast_model?: string | null;
  title_model?: string | null;
  optimization?: OptimizationPolicy | null;
  custom_models?: ProviderModelEntry[];
  [extra: string]: unknown;
}

/** `GET /api/telemetry/providers/{id}`. */
export interface ProviderDetail {
  profile: ProviderProfile;
  builtin: boolean;
  has_stored_key: boolean;
  status: ProviderReadiness | null;
  effective_proxy?: string | null;
  resolved_data_dir?: string | null;
  isolated_state?: boolean;
  catalog: ProviderModelEntry[];
  /** `catalog` without `custom_models` overrides; absent on older gateways. */
  default_catalog?: ProviderModelEntry[];
}

/** Where a dashboard sign-in stands (`GET /api/telemetry/providers/login/{session}`). */
export type LoginState = "waiting" | "signing_in" | "testing" | "ready" | "saved_unverified" | "disabled" | "failed" | "cancelled";

export type LoginMethodKind = "cli_oauth" | "cli_device_code" | "api_key" | "env_var" | (string & {});

export type LoginPromptKind = "auth_code" | "text" | "secret" | "select" | (string & {});

export interface LoginPromptOption {
  id: string;
  label: string;
  description?: string | null;
}

export interface LoginPrompt {
  seq: number;
  kind: LoginPromptKind;
  message: string;
  placeholder?: string | null;
  allow_empty?: boolean;
  options?: LoginPromptOption[];
}

export interface LoginNotice {
  message: string;
  link_label?: string | null;
  link_url?: string | null;
}

export interface LoginPhaseTimings {
  spawn_ms?: number | null;
  challenge_ready_ms?: number | null;
  user_interaction_ms?: number | null;
  token_exchange_ms?: number | null;
  verification_ms?: number | null;
}

export type LoginFailureStage =
  | "preflight"
  | "spawn"
  | "challenge"
  | "user_auth"
  | "token_exchange"
  | "sign_in_verify"
  | "connectivity_probe"
  | (string & {});

export type LoginFailureKind =
  | "binary_not_found"
  | "provider_exists"
  | "isolation_unavailable"
  | "spawn_failed"
  | "cli_exited_nonzero"
  | "oauth_state_mismatch"
  | "oauth_access_denied"
  | "plan_not_entitled"
  | "invalid_credentials"
  | "network_or_proxy_error"
  | "timed_out"
  | "cancelled"
  | "not_signed_in_after_cli"
  | "probe_failed"
  | "internal_error"
  | (string & {});

export interface LoginAttemptMetrics {
  started_at_unix_ms?: number;
  finished_at_unix_ms?: number | null;
  total_duration_ms?: number | null;
  phases?: LoginPhaseTimings;
  prompts_shown?: number;
  inputs_submitted?: number;
  auth_url_emitted?: boolean;
  device_code_emitted?: boolean;
  proxy_used?: boolean;
  isolated_state_dir?: boolean;
  cli_exit_code?: number | null;
  models_discovered?: number | null;
  failure_stage?: LoginFailureStage | null;
  failure_kind?: LoginFailureKind | null;
  diagnostic?: string | null;
}

export interface LoginStatus {
  provider_id: string;
  driver: ProviderDriverKind;
  /** A new instance, created only once its sign-in succeeds. */
  new_instance: boolean;
  state: LoginState;
  message?: string | null;
  updated_at_unix_ms: number;
  method?: LoginMethodKind | null;
  upstream_provider?: string | null;
  auth_url?: string | null;
  device_code?: string | null;
  prompt?: LoginPrompt | null;
  notices?: LoginNotice[];
  metrics?: LoginAttemptMetrics;
}

export type LocalClient = "codex" | "codex-app" | "agy" | "agy-app" | "grok" | "codebuddy" | "pi" | "omp";
export interface LocalLogin {
  id: string;
  instances: string[];
  name: string;
  driver: ProviderDriverKind;
  available: boolean;
}
export interface ClientChoice {
  local?: boolean;
  client: LocalClient;
  can_launch: boolean;
  driver: ProviderDriverKind;
  available: boolean;
  selected: string | null;
}
export interface AccountBook {
  command_prefix?: string | null;
  accounts: LocalLogin[];
  clients: ClientChoice[];
  revision: number;
}
export interface StartLoginRequest {
  local_account?: { client: LocalClient; name: string };
  provider_id?: string;
  driver?: ProviderDriverKind;
  method?: LoginMethodKind;
  upstream_provider?: string;
  api_key?: string;
  env_var?: string;
}

/** `POST /api/telemetry/providers/login` (`202`). */
export interface LoginStarted {
  opened: boolean;
  session: string;
  provider_id: string;
  new_instance: boolean;
}

export interface LoginAttemptRecord {
  session_id: string;
  provider_id: string;
  driver: ProviderDriverKind;
  new_instance: boolean;
  method?: LoginMethodKind | null;
  upstream_provider?: string | null;
  outcome: LoginState;
  message?: string | null;
  metrics: LoginAttemptMetrics;
}

export interface LoginDriverBreakdown {
  driver: ProviderDriverKind;
  total: number;
  ready: number;
  disabled: number;
  failed: number;
  cancelled: number;
}

export interface LoginUpstreamBreakdown {
  upstream_provider: string;
  total: number;
  ready: number;
  failed: number;
}

export interface LoginFailureBucket {
  key: string;
  count: number;
}

export interface LoginMetricsReport {
  total_attempts: number;
  ready_count: number;
  disabled_count: number;
  failed_count: number;
  cancelled_count: number;
  success_rate_bps: number;
  median_duration_ms?: number | null;
  p95_duration_ms?: number | null;
  avg_challenge_ready_ms?: number | null;
  avg_verification_ms?: number | null;
  by_driver: LoginDriverBreakdown[];
  by_upstream_provider: LoginUpstreamBreakdown[];
  by_failure_stage: LoginFailureBucket[];
  by_failure_kind: LoginFailureBucket[];
  recent: LoginAttemptRecord[];
}

export type PiAuthCategory = "subscription" | "token_plan" | "platform_api" | "cloud";

export interface PiAuthProviderEntry {
  id: string;
  name: string;
  category: PiAuthCategory;
  featured: boolean;
  supports_oauth: boolean;
  supports_headless_code: boolean;
  supports_api_key: boolean;
  login_label?: string | null;
  env_var?: string | null;
  hint?: string | null;
  sample_models: string[];
}

/** What the gateway's host has of Pi, Oh My Pi and Node.js, sent when the CLI asked about cannot run. */
export interface PiSetup {
  /** The `pi` found, when it is older than `min_pi_version`. */
  pi_version?: string | null;
  min_pi_version: string;
  node_version?: string | null;
  min_node_version: string;
  node_runs_pi: boolean;
  omp_installed: boolean;
  node_upgrade_command: string;
  pi_install_command: string;
  pi_install_command_alt?: string | null;
  omp_install_command: string;
  omp_install_command_alt: string;
}

/** An agent CLI the gateway can install (`GET /api/telemetry/providers/cli-setup`). */
export type CliTool = "codex" | "grok" | "code_buddy" | "pi" | "omp";
export type CliInstallMethod = "npm" | "bun" | "brew" | "script";

/** What the host lacks to run an install command. */
export type CliInstallBlocked =
  | { kind: "missing"; program: string }
  | { kind: "node_too_old"; found?: string | null; needed: string };

export interface CliInstallPlan {
  method: CliInstallMethod;
  /** The command its publisher documents, run as shown. */
  command: string;
  blocked?: CliInstallBlocked | null;
}

/** The proxy downloads go through; never a user or password. */
export interface CliInstallProxy {
  /** `unset`: Liftgate sets no proxy, so the installer's own settings apply. */
  source: "liftgate" | "environment" | "direct" | "unset";
  host?: string | null;
}

export type CliInstallState = "running" | "succeeded" | "failed" | "cancelled";
export type CliInstallStage = "checking" | "downloading" | "verifying" | "extracting" | "testing" | "installing";
export type CliInstallFailure =
  | { kind: "spawn" }
  | { kind: "exited"; code?: number | null }
  | { kind: "timed_out" }
  | { kind: "lost" }
  | { kind: "not_found" };

export interface CliInstallJob {
  /** Names this run alone, across gateway restarts too. */
  id: string;
  tool: CliTool;
  method: CliInstallMethod;
  command: string;
  state: CliInstallState;
  stage: CliInstallStage;
  /** The last percentage the installer printed in this stage. */
  percent?: number | null;
  proxy: CliInstallProxy;
  /** Its last lines of output. */
  log: string[];
  started_at_ms: number;
  finished_at_ms?: number | null;
  /** How long it has run, or ran, by the gateway's clock. */
  elapsed_ms: number;
  installed_path?: string | null;
  /** Whether the CLI landed where the provider looks for it. */
  on_path: boolean;
  failure?: CliInstallFailure | null;
}

export interface CliSetupResponse {
  driver: ProviderDriverKind;
  tool: CliTool;
  program: string;
  installed: boolean;
  path?: string | null;
  configured_command?: string | null;
  /** Found only in a directory that is not on the gateway's `PATH`. */
  found_off_path?: string | null;
  /** The host's own copy, when the instance's configured command is missing. */
  host_path?: string | null;
  /** The runnable ones first. */
  plans: CliInstallPlan[];
  /** Whether the gateway installs for this page (its own dashboard on a loopback address). */
  can_install: boolean;
  /** Command dialect for a separately authorized host terminal. Absent on older gateways. */
  terminal?: "posix" | "cmd" | "powershell" | "pwsh" | null;
  proxy: CliInstallProxy;
  job?: CliInstallJob | null;
  /** Pi and Oh My Pi: what the host lacks to run them. */
  pi_setup?: PiSetup | null;
}

export interface PiCatalogResponse {
  /** Whether the host can run the CLI (`pi` 1.9 or later, or `omp`). */
  installed: boolean;
  setup?: PiSetup | null;
  providers: PiAuthProviderEntry[];
  connected_providers: string[];
}

/** `GET /api/telemetry/provider-templates`. */
export interface ProviderTemplate {
  driver: ProviderDriverKind;
  display_name: string;
  family: ProviderFamily;
  suggested_id?: string;
  suggested_display_name?: string;
  default_data_dir?: string | null;
  uses_isolated_state_dir?: boolean;
  profile: ProviderProfile;
}

/** `POST /api/telemetry/providers/test` success body. */
export interface ProviderProbeReport {
  ok: true;
  provider_id: string;
  driver: ProviderDriverKind;
  latency_ms: number;
  endpoint?: string;
  binary?: string;
  models_discovered?: number;
}

/** `POST /api/telemetry/providers/test` failure body (HTTP 502). */
export interface ProviderProbeFailure {
  ok: false;
  provider_id: string;
  kind: string;
  error: string;
}

export interface SessionSummary {
  session_id: string;
  provider_id?: string;
  model_id: string;
  state: SessionSlotState;
  cache_warmth?: PromptCacheWarmth;
  turn_count: number;
  message_count: number;
  last_context_tokens?: number;
  total_prompt_tokens?: number;
  total_cached_read_tokens?: number;
  cache_hit_rate_bps?: number | null;
  created_at_unix_ms: number;
  last_active_unix_ms: number;
  last_response_id: string | null;
  mcp?: SessionMcpSummary | null;
}

export interface SessionPoolTelemetry {
  active_leased_sessions: number;
  suspended_mcp_sessions?: number;
  idle_cached_sessions: number;
  max_idle_sessions: number;
  stored_responses: number;
  max_stored_responses: number;
  total_sessions_created: number;
  total_sessions_reused: number;
  mcp_continuations?: number;
  total_sessions_closed_or_evicted: number;
  sessions: SessionSummary[];
}

export type TaskProtocol = "openai_responses" | "anthropic_messages";

export type TaskPhase =
  | "initializing_session"
  | "thinking"
  | "searching_web"
  | "fetching_web"
  | "streaming_text"
  | "calling_client_tool"
  | "completed"
  | "failed"
  | "cancelled";

export interface AcpUsage {
  cacheCreation?: { ephemeral_5m_input_tokens: number; ephemeral_1h_input_tokens: number };
  inputTokens: number;
  outputTokens: number;
  cachedReadTokens: number;
  cachedWriteTokens: number;
  thoughtTokens: number;
  totalTokens: number;
}

export const TOOL_TRANSPORTS = ["mcp", "xml_fallback", "native", "none", "unknown"] as const;
export type ToolTransportKind = (typeof TOOL_TRANSPORTS)[number];
export type ClientToolTransport =
  | { kind: Exclude<ToolTransportKind, "xml_fallback"> }
  | {
      kind: "xml_fallback";
      reason: "mcp_disabled" | "listener_unavailable" | "desktop_plugin_unsupported"
        | "desktop_plugin_failed" | "session_without_plugin" | "chat_only" | "unknown";
    };

export interface XmlCounters {
  turns: number;
  calls: number;
  duplicates: number;
  truncations: number;
  recovered_envelopes: number;
  dropped_tails: number;
  corrections: number;
  aborts: number;
}

export interface TaskSnapshot {
  tool_transport?: ClientToolTransport;
  xml_fallback?: XmlCounters;
  task_id: string;
  provider_id?: string;
  /** Which routing rule chose `provider_id`; absent before routing and on older gateways. */
  route?: "path" | "header" | "session_pin" | "overlay" | "session" | "harness" | "default" | "unknown";
  /** The route graph the turn was routed with (`instance:<id>` for an explicit instance). */
  route_graph?: string | null;
  /** Name the caller used before a graph mapping or instance selection. */
  route_model?: string | null;
  /** The route trace of the turn. */
  route_trace?: string | null;
  /** The routing session (`ses_…`) the turn belongs to. */
  routing_session?: string | null;
  optimization_mode?: OptimizationMode | null;
  protocol: TaskProtocol;
  stream: boolean;
  requested_model: string;
  resolved_model: string;
  session_id: string | null;
  session_reused: boolean;
  /** Harness profile (`codex`, `claude-code`, …); absent until attributed or on older gateways. */
  harness_profile?: string | null;
  orchestrator_mode?: string | null;
  auxiliary_task?: string | null;
  phase: TaskPhase;
  started_at_unix_ms: number;
  finished_at_unix_ms: number | null;
  elapsed_ms: number;
  ttft_ms?: number | null;
  first_summary_ms?: number | null;
  first_text_ms?: number | null;
  first_tool_ms?: number | null;
  thought_chars: number;
  output_chars: number;
  client_tool_calls: string[];
  native_web_searches: number;
  native_web_fetches: number;
  vision_offloaded_images?: number;
  zero_rtt_mcp_ops?: number;
  spilled_tool_results?: number;
  prompt_preview: string;
  output_preview: string;
  /** The latest part of the answer while the turn runs (its last 2 KB); absent once it ends. */
  output_tail?: string | null;
  stop_reason: string | null;
  error_message: string | null;
  usage: AcpUsage | null;
  /** Display only. Already billed on another HTTP turn of the same native reply. */
  shared_usage?: AcpUsage | null;
  cache_hit_rate_bps?: number | null;
  /** Cost in USD at the model's current price; absent while unknown or unpriced. */
  cost_usd?: number | null;
  /** Provider-reported charge, in thousandths of one credit. */
  credits_milli?: number;
}

export type LowCacheHitReason =
  | "warm_cache_miss"
  | "warm_partial_hit"
  | "cold_session_start"
  | "unknown";

export type LowCacheDiagnosticCause =
  | "first_turn_cold_start"
  | "mid_conversation_cold_rebuild"
  | "warm_upstream_implicit_miss"
  | "warm_idle_ttl_expired"
  | "warm_model_switched"
  | "warm_large_delta_dilution"
  | "unknown";

export type LowCacheRoutingStrategy =
  | "previous_response_id"
  | "prefix_hash"
  | "mcp_suspended_continuation"
  | "compaction_dialogue_hash"
  | "persisted_session_resume"
  | "cold_new_session"
  | "cold_mid_conversation_rebuild"
  | "unknown";

export interface LowCacheRequestMetrics {
  routing_strategy: LowCacheRoutingStrategy;
  session_turn_index: number;
  session_idle_ms?: number | null;
  previous_session_context_tokens: number;
  model_switched: boolean;
  previous_model?: string | null;
  previous_response_id?: string | null;
  prefix_hash_hex?: string | null;
  base_state_hash_hex: string;
  tools_updated_on_warm_turn: boolean;
  stream: boolean;
  reasoning_effort?: string | null;
  total_message_count: number;
  conversational_message_count: number;
  user_message_count: number;
  assistant_message_count: number;
  delta_message_count: number;
  total_conversation_bytes: number;
  delta_messages_bytes: number;
  developer_instructions_blocks: number;
  developer_instructions_bytes: number;
  user_text_bytes: number;
  assistant_text_bytes: number;
  reasoning_part_count: number;
  reasoning_bytes: number;
  tool_call_part_count: number;
  tool_call_bytes: number;
  tool_result_part_count: number;
  tool_result_bytes: number;
  image_part_count: number;
  image_bytes: number;
  client_tool_count: number;
  client_tools_schema_bytes: number;
  acp_system_append_bytes: number;
  tools_delta_xml_bytes: number;
  outbound_acp_prompt_bytes: number;
  outbound_acp_text_blocks: number;
  outbound_acp_image_blocks: number;
  thought_tokens: number;
  thought_chars: number;
  output_chars: number;
  native_web_searches: number;
  native_web_fetches: number;
  vision_offloaded_images: number;
  emitted_client_tools: string[];
  stop_reason?: string | null;
}

export interface CapturedMessageSummary {
  index: number;
  role: string;
  in_delta: boolean;
  total_bytes: number;
  part_kinds: string[];
  excerpt: string;
}

export interface LowCacheRequestCapture {
  client_tool_names: string[];
  enable_native_web_search: boolean;
  force_native_web_search: boolean;
  enable_native_web_fetch: boolean;
  force_native_web_fetch: boolean;
  acp_system_append_excerpt?: string | null;
  tools_delta_xml_excerpt?: string | null;
  outbound_acp_prompt_excerpt: string;
  output_preview: string;
  message_digests: CapturedMessageSummary[];
  full_payload_saved: boolean;
  payload_file_path?: string | null;
}

export type CapturedAcpPromptBlock =
  | { type: "text"; bytes: number; text: string }
  | { type: "image"; mime_type: string; base64_bytes: number; data?: string | null };

export type CapturedFullPart =
  | {
      kind: "text";
      is_developer_instructions: boolean;
      bytes: number;
      text: string;
    }
  | { kind: "reasoning"; bytes: number; text: string }
  | { kind: "image"; media_type: string; declared_media_type?: string; base64_bytes: number; data?: string | null }
  | {
      kind: "tool_call";
      call_id: string;
      name: string;
      is_custom: boolean;
      bytes: number;
      arguments: string;
    }
  | {
      kind: "tool_result";
      call_id: string;
      is_error: boolean;
      bytes: number;
      output: string;
    };

export interface CapturedFullMessage {
  index: number;
  role: string;
  in_delta: boolean;
  total_bytes: number;
  parts: CapturedFullPart[];
}

/**
 * `GET /api/telemetry/live-conversations/{task_id}`: a running turn's conversation, kept in
 * gateway memory only while a dashboard watches (never on disk).
 */
export interface LiveConversation {
  task_id: string;
  /** Changes when the kept history is replaced; refetch the messages only then. */
  history_revision: number;
  /** Oldest first; absent when asked with `history=false`. */
  messages?: CapturedFullMessage[];
  total_messages: number;
  /** Older messages left out of the copy to stay within its budget. */
  omitted_messages: number;
  history_truncated: boolean;
  /** The answer streamed so far (its latest part). */
  output: string;
  output_dropped_bytes: number;
  reasoning: string;
  reasoning_dropped_bytes: number;
  finished: boolean;
}

/** `GET /api/telemetry/live-conversations`: each call keeps new turns copied for 30 s. */
export interface LiveConversationList {
  watching_until_unix_ms: number;
  conversations: Array<{
    task_id: string;
    history_revision: number;
    kept_messages: number;
    total_messages: number;
    finished: boolean;
  }>;
}

export interface CapturedToolSpec {
  name: string;
  kind: string;
  schema_bytes: number;
  description?: string | null;
  schema_or_format?: string | null;
}

export interface LowCacheFullRequestPayload {
  task_id: string;
  recorded_at_unix_ms: number;
  acp_system_append?: string | null;
  tools_delta_xml?: string | null;
  outbound_acp_prompt_blocks: CapturedAcpPromptBlock[];
  messages: CapturedFullMessage[];
  client_tools: CapturedToolSpec[];
  assistant_output_preview: string;
  payload_truncated: boolean;
}

export interface LowCachePayloadDetailResponse {
  record: LowCacheHitRecord;
  full_payload?: LowCacheFullRequestPayload | null;
}

export interface LowCacheHitRecord {
  task_id: string;
  recorded_at_unix_ms: number;
  protocol: TaskProtocol;
  requested_model: string;
  resolved_model: string;
  session_id: string | null;
  session_reused: boolean;
  reason: LowCacheHitReason;
  diagnostic_cause?: LowCacheDiagnosticCause;
  cache_miss?: {
    prior_session_state: "idle" | "suspended" | "missing" | "ambiguous" | "unknown";
    has_pending_calls: boolean | null;
    first_diff_index: number | null;
    first_diff_role: "user" | "assistant" | "unknown" | null;
    ephemeral_notice_delta: "none" | "added" | "dropped" | "changed" | "unknown";
    close_reason: "prefix_mismatch" | "pending_calls_mismatch" | "configuration_changed" | "ambiguous" | "unknown";
  };
  cache_hit_rate_bps: number;
  input_uncached_tokens: number;
  cached_read_tokens: number;
  cached_write_tokens: number;
  total_prompt_tokens: number;
  output_tokens: number;
  elapsed_ms: number;
  ttft_ms?: number | null;
  prompt_preview: string;
  request_metrics?: LowCacheRequestMetrics | null;
  request_capture?: LowCacheRequestCapture | null;
}

export interface CacheTelemetrySummary {
  revision: number;
  max_low_cache_records: number;
  low_cache_threshold_bps: number;
  capture_request_details?: boolean;
  persisted_path: string | null;
  payload_dir?: string | null;
  total_prompt_tokens: number;
  total_uncached_input_tokens: number;
  total_cached_read_tokens: number;
  total_cached_write_tokens: number;
  total_cache_creation?: AcpUsage["cacheCreation"];
  total_cache_hit_rate_bps: number | null;
  warm_prompt_tokens: number;
  warm_cached_read_tokens: number;
  warm_cache_hit_rate_bps: number | null;
  evaluated_turns: number;
  warm_evaluated_turns: number;
  total_low_cache_turns: number;
  stored_low_cache_count: number;
  auxiliary_turns?: number;
  auxiliary_prompt_tokens?: number;
}

export interface LowCacheHitsResponse {
  summary: CacheTelemetrySummary;
  records: LowCacheHitRecord[];
}

export interface GatewayMetricsSummary {
  xml_fallback?: XmlCounters;
  total_requests: number;
  active_requests: number;
  completed_requests: number;
  failed_requests: number;
  cancelled_requests: number;
  openai_requests: number;
  anthropic_requests: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_thought_tokens: number;
  total_cached_tokens: number;
  total_cached_write_tokens?: number;
  cache_hit_rate_bps?: number | null;
}

export interface ElasticIoTelemetry {
  passthrough_sessions: number;
  virtualized_sessions: number;
  mcp_forwarded_tool_calls: number;
  mcp_orchestrator_calls: number;
  mcp_tool_using_turns: number;
  mcp_patch_calls: number;
  mcp_multi_file_patch_calls: number;
  mcp_patch_files_total: number;
  mcp_zero_rtt_searches: number;
  mcp_zero_rtt_spill_reads: number;
  mcp_zero_rtt_preflight_heals: number;
  mcp_tool_results_total: number;
  mcp_tool_results_spilled: number;
  context_spills_created: number;
  tool_result_spills_created?: number;
  history_spills_created?: number;
  context_spills_bytes: number;
}

export interface AvailableModel {
  modelId: string;
  name: string;
}

export type AutoUpdateTarget =
  | "liftgate"
  | "sidebar"
  | "agy"
  | "codex"
  | "claude"
  | "opencode"
  | "omp"
  | "pi"
  | "dsh";

export type AutoUpdateLastOutcome =
  | "never_checked"
  | "up_to_date"
  | "update_available"
  | "updated"
  | "deferred_busy"
  | "not_installed"
  | "skipped"
  | "failed"
  | "unknown";

export interface AutoUpdateTargetTelemetry {
  target: AutoUpdateTarget;
  enabled: boolean;
  installed_version?: string | null;
  binary_path?: string | null;
  latest_seen_version?: string | null;
  last_check_unix_ms?: number | null;
  last_update_unix_ms?: number | null;
  last_updated_from?: string | null;
  last_updated_to?: string | null;
  last_status: AutoUpdateLastOutcome;
  note?: string | null;
  /** A gateway start flag decides `enabled`; changing the switch takes effect after a restart without it. */
  pinned?: boolean;
}

/** A change to the fleet's idle auto-update settings (`POST /api/telemetry/auto-update`). */
export interface AutoUpdateChange {
  /** Back to the default switches first: `lg` and `agy` on, the harnesses off. */
  reset?: boolean;
  targets?: Partial<Record<AutoUpdateTarget, boolean>>;
  /** Minutes between idle sweeps, `5..=1440`. */
  interval_mins?: number;
}

/** What asking a scheduler job to run now did. */
export type SchedulerRunNow = "queued" | "pending" | "paused" | "unknown";

export interface AutoUpdateTelemetrySummary {
  interval_mins: number;
  idle_ready: boolean;
  busy_reason?: string | null;
  sweep_in_progress?: boolean;
  active_target?: AutoUpdateTarget | null;
  targets: AutoUpdateTargetTelemetry[];
  sidebar?: AutoUpdateTargetTelemetry | null;
  checking_sidebar?: boolean;
}

export interface GatewayTelemetrySnapshot {
  generated_at_unix_ms: number;
  gateway_version: string;
  active_provider?: string;
  optimization_mode?: OptimizationMode;
  optimization_policy?: OptimizationPolicy;
  providers?: ProviderTelemetrySummary[];
  vision_offload_enabled?: boolean;
  mcp_tool_bridge_enabled?: boolean;
  acp_process: AcpProcessTelemetry;
  session_pool: SessionPoolTelemetry;
  metrics: GatewayMetricsSummary;
  cache_telemetry?: CacheTelemetrySummary;
  elastic_io?: ElasticIoTelemetry;
  /** Present once the gateway records per-call tool I/O (issue #21). */
  tool_call_telemetry?: ToolCallTelemetrySummary;
  /** Present once the gateway supports opt-in full-context capture (issue #21). */
  context_capture?: ContextCaptureSummary;
  /** Recorded usage and cost (absent on gateways that predate pricing). */
  usage?: UsageSummary;
  /** Fleet idle auto-update configuration and status across lg, agy, and coding harnesses. */
  auto_update?: AutoUpdateTelemetrySummary | null;
  active_tasks: TaskSnapshot[];
  recent_tasks: TaskSnapshot[];
  available_models: AvailableModel[];
}

/* ===========================================================================
   Per-call tool I/O, session tool catalog & opt-in full-context capture.
   Mirrors `liftgate_types::telemetry`. A gateway that predates these features
   omits `tool_call_telemetry` / `context_capture` on the snapshot; views check
   for those before calling the endpoints below.
   =========================================================================== */

/** How a tool call travelled through the gateway. */
export type ToolCallRoute =
  /** Suspended or XML round-trip executed by the harness (`exec`, `Bash`, `apply_patch`, …). */
  | "client_roundtrip"
  /** `mcp_lg_ns__*` namespace hub unwrapped to the original client tool. */
  | "namespace_hub"
  /** `mcp_lg_call_client_tool` generic dispatcher unwrapped to a client tool. */
  | "generic_dispatcher"
  /** Gateway-local `mcp_lg_search_client_tools` answered without a round-trip. */
  | "zero_rtt_search"
  /** Gateway-local `mcp_lg_read_context_spill` paging. */
  | "zero_rtt_spill_read"
  /** Gateway-local preflight rejection (missing fields, V4A syntax, unknown or disabled tool). */
  | "zero_rtt_preflight"
  /** Gateway-hosted tool such as `mcp_lg_gateway_web_fetch`. */
  | "gateway_managed"
  /** Built-in tool the upstream provider ran itself (Codex web search, Grok WebFetch). */
  | "provider_hosted"
  | "unknown";

export type ToolCallStatus =
  | "pending"
  | "ok"
  | "error"
  | "preflight_rejected"
  /** The result never came back (session evicted, turn cancelled, result never sent). */
  | "abandoned"
  | "unknown";

export type ToolCallErrorKind =
  | "tool_error"
  | "script_exception"
  | "subprocess_error"
  | "sandbox_rejected"
  | "preflight_rejected"
  | "disabled_tool"
  | "unknown";

/** Row returned by `GET /api/telemetry/tool-calls`. */
export interface ToolCallRecord {
  tool_transport?: ClientToolTransport;
  call_id: string;
  /** Insertion order; records with `seq < summary.oldest_seq` were evicted. */
  seq: number;
  /** Buffer revision at which this record last changed (for `?since=` polling). */
  revision: number;
  task_id: string;
  /** Request that received this result, not the request that emitted the call. */
  result_task_id?: string | null;
  provider_id?: string;
  session_id: string | null;
  /** Session turn (one per HTTP request against the session). */
  turn_index: number;
  /** 0-based order of the call inside its turn. */
  step_index: number;
  harness_profile: string;
  orchestrator_mode?: string | null;
  model_id: string;
  route: ToolCallRoute;
  /** Tool name the model invoked (`mcp_lg_*` for MCP calls, the client name for XML calls). */
  wire_tool_name: string;
  /** Client tool that executed the call (null for gateway-local calls). */
  client_tool_name?: string | null;
  /** True for CodeMode orchestrators (`exec` / `execute` / `eval` / `REPL`). */
  is_orchestrator: boolean;
  /** Static Code Mode call sites, not runtime invocations. */
  nested_tool_sites?: Record<string, number>;
  code_language?: string | null;
  status: ToolCallStatus;
  error_kind?: ToolCallErrorKind | null;
  error_fingerprint?: string | null;
  v4a_auto_repaired?: boolean;
  output_sanitized?: boolean;
  output_spilled?: boolean;
  started_at_unix_ms: number;
  /** Owned by a parked MCP session. Kept on verified late results. */
  client_wait?: {
    parked_at_unix_ms: number;
    deadline_unix_ms: number;
    released_at_unix_ms?: number | null;
  } | null;
  duration_ms: number | null;
  input_bytes: number;
  output_bytes: number;
  /** UTF-8 byte length of the gateway-forwarded output after spill truncation or rewrite. */
  forwarded_output_bytes?: number | null;
  input_tokens_est: number;
  output_tokens_est: number;
  input_preview: string;
  output_preview: string;
}

export type ToolOutputBlock =
  | { type: "text"; bytes: number; text: string }
  | {
      type: "image";
      mime_type: string;
      base64_bytes: number;
      width?: number | null;
      height?: number | null;
      data?: string | null;
    };

/** Full record returned by `GET /api/telemetry/tool-calls/{call_id}`. */
export interface ToolCallDetail extends ToolCallRecord {
  /** Arguments exactly as the model emitted them on the wire tool. */
  wire_arguments: string;
  /** Arguments forwarded to the client after unwrapping or repair (null when unchanged). */
  client_arguments?: string | null;
  output_blocks: ToolOutputBlock[];
  /** Output text handed back to the model after spill or gateway annotation. */
  forwarded_output?: string | null;
  forwarded_output_bytes?: number | null;
  /** True when the per-field byte cap clipped the stored input or output. */
  input_truncated?: boolean;
  output_truncated?: boolean;
  forwarded_output_truncated?: boolean;
}

/** Ring-buffer status carried on the snapshot as `tool_call_telemetry`. */
export interface ToolCallTelemetrySummary {
  /** Identifies the gateway's buffer; revisions and `seq` start over when it changes. */
  store_id?: string;
  revision: number;
  oldest_seq: number;
  max_records: number;
  max_field_bytes: number;
  max_total_bytes: number;
  stored_records: number;
  stored_bytes: number;
  total_recorded: number;
  total_evicted: number;
  persisted_failures?: number;
  top_failure_patterns?: ToolFailurePattern[];
}

export interface ToolFailurePattern {
  fingerprint: string;
  tool_name: string;
  error_kind: ToolCallErrorKind;
  signature: string;
  count: number;
  last_seen_unix_ms: number;
  sample_call_id?: string | null;
}

export interface ToolCallsResponse {
  summary: ToolCallTelemetrySummary;
  /** Records changed after `since` (all retained records without it), oldest first. */
  records: ToolCallRecord[];
}

/** Where a declared client tool ended up after 3-tier virtualization. */
export type CatalogToolTier =
  | "orchestrator"
  | "direct"
  | "folded_into_orchestrator"
  | "namespace_hub_action"
  | "slack_backfill"
  | "search_index_only"
  | "unknown";

export interface CatalogToolEntry {
  client_name: string;
  tier: CatalogToolTier;
  /** Wire tool that serves this client tool (hub name for folded actions). */
  wire_name?: string | null;
  client_kind: string;
  client_description?: string | null;
  /** JSON Schema or custom grammar exactly as the client declared it. */
  client_schema?: string | null;
  client_bytes: number;
  /** Description / schema mounted on `lg` for this tool (null when it is not mounted directly). */
  wire_description?: string | null;
  wire_schema?: string | null;
  /** Wire bytes attributable to this tool (hub bytes are split across its actions). */
  wire_bytes: number;
  /** TypeScript declaration indexed for 0-RTT search (Codex `code_mode_host`). */
  ts_signature?: string | null;
}

export interface CatalogWireTool {
  wire_name: string;
  role: "orchestrator" | "direct" | "namespace_hub" | "slack_backfill" | "gateway" | "unknown";
  description?: string | null;
  input_schema: string;
  bytes: number;
  /** Client tools folded behind this wire tool. */
  folded_actions: string[];
}

export type ContextSegmentKey =
  | "wire_tools"
  | "bridge_rules"
  | "orchestrator_contract"
  | "client_tools_update"
  | "developer_instructions"
  | "user_text"
  | "assistant_text"
  | "reasoning"
  | "tool_calls"
  | "tool_results"
  | "images";

export interface ContextSegment {
  key: ContextSegmentKey;
  bytes: number;
  tokens_est: number;
}

/** `GET /api/telemetry/sessions/{session_id}/tool-catalog`. */
export interface SessionToolCatalog {
  session_id: string;
  harness_profile: string;
  orchestrator_mode?: string | null;
  is_passthrough: boolean;
  model_id: string;
  /** When the context composition was sampled (0 before the first completed turn). */
  captured_at_unix_ms: number;
  wire_budget_bytes: number;
  eager_tool_budget: number;
  /** Bytes of the tool list as the client declared it (never sent upstream verbatim). */
  client_tools_bytes: number;
  /** Context composition of the session's latest completed turn. */
  segments: ContextSegment[];
  wire_tools: CatalogWireTool[];
  tools: CatalogToolEntry[];
  /** `<api_gateway_bridge_rules>` sent in `_meta.antigravity.systemPrompt.append`. */
  bridge_rules_prompt?: string | null;
  /** The CodeMode orchestrator contract embedded in the bridge rules. */
  orchestrator_contract_prompt?: string | null;
  search_index_entries: number;
}

/** Full-context capture status carried on the snapshot as `context_capture`. */
export interface ContextCaptureSummary {
  revision: number;
  enabled: boolean;
  /** Failed turns are captured (request, error, tool calls) even while `enabled` is off. */
  capture_failures?: boolean;
  max_records: number;
  max_total_bytes: number;
  stored_records: number;
  stored_bytes: number;
  /** Skipped because writes fell behind or a single payload exceeded the limit. */
  skipped_records?: number;
  capture_dir?: string | null;
}

export interface ContextCaptureRecord {
  task_id: string;
  recorded_at_unix_ms: number;
  provider_id?: string;
  optimization_mode?: OptimizationMode | null;
  session_id: string | null;
  harness_profile?: string | null;
  resolved_model: string;
  session_turn_index: number;
  cache_hit_rate_bps?: number | null;
  total_prompt_tokens: number;
  output_tokens: number;
  message_count: number;
  delta_message_count: number;
  payload_bytes: number;
  prompt_preview: string;
  /** Places lg rewrote the harness context before forwarding; absent on older captures. */
  rewrite_count?: number;
  /** Subset of `rewrite_count` that spilled an oversized tool output; absent when zero. */
  spill_count?: number;
  /** Bounded error preview; present only when the turn failed. */
  error?: string | null;
  /** Errored or preflight-rejected tool calls a completed turn carried; absent when none. */
  tool_error_count?: number | null;
  /** Size of a request body lg could not parse or normalize; its payload keeps the body verbatim. */
  raw_request_bytes?: number | null;
}

export type ContextRewriteKind =
  | "prompt_distilled"
  | "prompt_dropped"
  | "tool_result_sanitized"
  | "tool_result_spilled";

/** One gateway change to the harness context: what the harness sent and what went upstream. */
export interface ContextRewrite {
  kind: ContextRewriteKind | (string & {});
  /** Index into `messages` of the rewritten message. */
  message_index?: number | null;
  part_index?: number | null;
  /** Wire slot of a rewritten prompt: `primary_base`, `anthropic_system`, or `developer_item`. */
  slot?: string | null;
  call_id?: string | null;
  tool_name?: string | null;
  /** Sizes before any capture cap. */
  original_bytes: number;
  rewritten_bytes: number;
  original: string;
  /** Absent when the gateway dropped the part entirely. */
  rewritten?: string | null;
  /** `true` when `original` or `rewritten` hit the per-part or total capture cap. */
  truncated?: boolean;
}

export interface ContextCapturesResponse {
  summary: ContextCaptureSummary;
  records: ContextCaptureRecord[];
}

export interface UpstreamWireSummary {
  provider_id: string;
  driver: ProviderDriverKind;
  wire_protocol: UpstreamWireProtocol;
  optimization_mode: OptimizationMode;
  isomorphic_wire: boolean;
  raw_system_bytes: number;
  forwarded_system_bytes: number;
  raw_tool_count: number;
  raw_tool_bytes: number;
  forwarded_tool_count: number;
  forwarded_tool_bytes: number;
  spill_enabled: boolean;
  cache_breakpoints_aligned: number;
  zero_rtt_continuations: number;
}

export type HostSystemPromptDisposition =
  | "retained_with_append"
  | "base_retained_context_suppressed"
  | "overridden_by_gateway"
  | "retained_unmodified"
  | "unknown"
  | (string & {});

export interface ProviderHostPromptTrace {
  driver: ProviderDriverKind;
  agent_name?: string | null;
  agent_version?: string | null;
  disposition: HostSystemPromptDisposition;
  session_reused?: boolean;
  session_wire_field: string;
  host_components?: string[];
  suppressed_or_neutralized?: string[];
  effective_system_prompt?: string | null;
  effective_system_bytes: number;
}

export interface FullContextPayload extends LowCacheFullRequestPayload {
  /** Stage-3 upstream delivery summary (`Raw Harness -> Gateway Optimization -> Upstream Provider Wire`). */
  upstream_wire?: UpstreamWireSummary | null;
  /** How a stateful CLI's own host prompt met this turn, with the session prompt in effect. */
  provider_host_prompt?: ProviderHostPromptTrace | null;
  /** Reasoning the model produced during this turn. */
  assistant_reasoning?: string | null;
  /** Complete text output of this turn. */
  assistant_output?: string | null;
  /** Reasoning beyond the per-field capture cap was dropped. */
  assistant_reasoning_truncated?: boolean;
  /** Output beyond the per-field capture cap was dropped. */
  assistant_output_truncated?: boolean;
  /** Every place lg changed the harness context before forwarding it, in message order. */
  rewrites?: ContextRewrite[];
  /** Tool definitions exactly as lg sent them upstream. */
  forwarded_tools?: CapturedForwardedTool[];
  /** System blocks lg added on top of the harness prompt. */
  injected_system?: CapturedInjectedBlock[];
  /** Error that ended the turn; absent for completed turns. */
  error?: string | null;
  /** Tool calls of this turn plus those whose results arrived with its request (failed turns). */
  tool_calls?: ToolCallDetail[];
  /** Request body as received (bounded), kept only when lg could not parse or normalize it. */
  raw_request?: string | null;
}

export type ForwardedToolRole =
  | "orchestrator"
  | "direct"
  | "namespace_hub"
  | "slack_backfill"
  | "gateway"
  | "unknown";

export interface CapturedForwardedTool {
  name: string;
  role: ForwardedToolRole | (string & {});
  /** `custom` when sent as a freeform tool; `input_schema` then holds its grammar. */
  kind?: "function" | "custom" | "unknown" | (string & {});
  description?: string | null;
  input_schema: string;
  bytes: number;
  /** Client tools this definition serves. */
  serves?: string[];
}

export interface CapturedInjectedBlock {
  kind:
    | "bridge_rules"
    | "web_tools"
    | "tool_aliases"
    | "mcp_server_instructions"
    | "progress_reminder"
    | "unknown"
    | (string & {});
  text: string;
  bytes: number;
}

/** `GET /api/telemetry/context-captures/{task_id}`. */
export interface ContextCaptureDetailResponse {
  record: ContextCaptureRecord;
  payload: FullContextPayload;
  /** Catalog versions for comparison, separate from observed request data. */
  prompt_reference?: { previous: string; current: string } | null;
}

/** Body of `POST /api/telemetry/context-capture`. */
export interface ContextCaptureConfigUpdate {
  enabled?: boolean;
  capture_failures?: boolean;
  max_records?: number;
  /** Disk quota in MiB (16..=65536). */
  max_total_mib?: number;
}

/* ---------- Usage & pricing (`/api/telemetry/usage`, `/api/telemetry/pricing`) ---------- */

/** Tokens split the way providers bill them; `thought` is a share of `output`. */
export interface UsageTokens {
  cache_write_5m?: number;
  cache_write_1h?: number;
  input: number;
  cached_input: number;
  cache_write: number;
  output: number;
  thought: number;
  /** Provider-reported credits in thousandths (CodeBuddy); not tokens and not priced. Absent when zero. */
  credits_milli?: number;
}

export interface ProviderUsage {
  provider_id: string;
  calls: number;
  auxiliary_calls: number;
  tokens: UsageTokens;
  cost_usd: number;
  cache_savings_usd: number;
  unpriced_calls: number;
  /** Each model this instance served, costliest first; only `GET /api/telemetry/usage` lists them. */
  models?: ModelUsage[];
}

export interface UsageSummary {
  revision: number;
  /** Start of the covered range: when recording started (or was reset), or the requested `from`. */
  since_unix_ms: number;
  /** End of the requested range; absent for the all-time totals. */
  until_unix_ms?: number;
  /** Where bucketed history starts; earlier usage only counts toward the all-time totals. */
  history_from_unix_ms?: number;
  calls: number;
  tokens: UsageTokens;
  /** Cost of priced usage. */
  cost_usd: number;
  /** What cache hits saved versus uncached input, priced per price period. */
  cache_savings_usd?: number;
  /** Calls on models without a price, left out of `cost_usd`. */
  unpriced_calls: number;
  by_provider?: ProviderUsage[];
}

/** Usage within one interval of `GET /api/telemetry/usage/series`. */
export interface UsageInterval {
  start_unix_ms: number;
  end_unix_ms: number;
  calls: number;
  auxiliary_calls: number;
  tokens: UsageTokens;
  /** Cost of priced usage in the interval. */
  cost_usd: number;
  cache_savings_usd: number;
  /** Calls on models without a price, left out of `cost_usd`. */
  unpriced_calls: number;
  by_provider?: ProviderUsage[];
}

/** One interval per consecutive pair of requested bounds, e.g. the viewer's local midnights. */
export interface UsageSeriesResponse {
  revision: number;
  /** Width of the usage buckets the intervals are cut from. */
  bucket_ms: number;
  /** Where bucketed history starts; intervals before it read as zero. */
  history_from_unix_ms: number;
  intervals: UsageInterval[];
}

export interface ModelUsage {
  model_id: string;
  pricing_key: string;
  calls: number;
  auxiliary_calls: number;
  tokens: UsageTokens;
  /** Null when the model has neither a default nor a custom price. */
  cost_usd: number | null;
  first_used_at_unix_ms: number;
  last_used_at_unix_ms: number;
}

export interface UsageResponse {
  summary: UsageSummary;
  /** Costliest first. */
  models: ModelUsage[];
  /** Per-provider usage breakdown, costliest first. */
  providers?: ProviderUsage[];
}

/** USD per 1M tokens. */
export interface ModelPrice {
  cache_write_1h?: number;
  input: number;
  cached_input: number;
  cache_write: number;
  output: number;
}

export interface ScheduledPrice {
  effective_from_unix_ms: number;
  price: ModelPrice;
}

export interface ModelPricingEntry {
  key: string;
  label: string | null;
  model_ids: string[];
  default_price: ModelPrice | null;
  upcoming_defaults: ScheduledPrice[];
  custom_price: ModelPrice | null;
  source_url: string | null;
}

export interface PricingResponse {
  revision: number;
  currency: string;
  defaults_as_of: string;
  entries: ModelPricingEntry[];
}

/* ---------- Plan quota (`GET /api/telemetry/quota`) ---------- */

export type QuotaMeterStatus = "active" | "exhausted" | "paused" | "unknown" | (string & {});

/** One rolling allowance window (5-hour, weekly, billing period, spend cap). */
export interface QuotaMeter {
  id: string;
  /** Provider wording, used when the window length alone does not name the meter. */
  label?: string | null;
  /** Window length in minutes (300 = 5 hours, 10080 = weekly). */
  window_mins?: number | null;
  /** Share still available, 0..1; absent when the provider reports only the window. */
  remaining?: number | null;
  resets_at_unix_ms?: number | null;
  status: QuotaMeterStatus;
  /** Provider explanation of this meter. */
  note?: string | null;
}

/** Meters that share one pool (a model family, a metered limit). */
export interface QuotaGroup {
  id: string;
  label: string;
  models?: string | null;
  meters: QuotaMeter[];
}

export interface QuotaCredits {
  balance?: string | null;
  unlimited: boolean;
  /** One-off full resets the account can redeem. */
  reset_credits?: number | null;
}

export interface QuotaSnapshot {
  plan?: string | null;
  note?: string | null;
  groups: QuotaGroup[];
  credits?: QuotaCredits | null;
  /** The provider says plan usage is blocked right now, whatever the meters show. */
  blocked?: boolean;
}

export type QuotaFailureKind =
  | "not_installed"
  | "signed_out"
  | "unsupported"
  | "timeout"
  | "upstream"
  | "malformed"
  | "unknown"
  | (string & {});

export interface ProviderQuota {
  provider_id: string;
  display_name: string;
  driver: ProviderDriverKind;
  /** `launch_revision` of the profile the answer was read with (absent before 0.3.3). */
  launch_revision?: string | null;
  /** When `snapshot` (or, without one, the failure) was read. */
  fetched_at_unix_ms: number;
  cached: boolean;
  /** Present when the gateway supports cache-only polls; `true` while it refreshes this instance in the background. */
  background_refresh?: boolean;
  /** CLI readings are dated independently. Past resets are history only. */
  last_windows?: Array<{ meter: QuotaMeter; sampled_at_unix_ms?: number | null }>;
  /** With `error` too: the newest read failed for a passing reason and this is the last good answer. */
  snapshot?: QuotaSnapshot | null;
  error?: { kind: QuotaFailureKind; message: string } | null;
}

export interface QuotaReport {
  providers: ProviderQuota[];
}

/* ---------- Plan quota in USD (`GET /api/telemetry/quota/estimates`) ---------- */

/**
 * How much of a window an estimate saw: none (< 3 %), low (< 10 %), medium (< 30 %), high.
 * Mixed pricing caps confidence at low. `unpriced` means no priced cost matched a drop.
 */
export type EstimateConfidence = "none" | "unpriced" | "low" | "medium" | "high" | "unknown" | (string & {});

/**
 * What one quota window is worth in USD: between two samples of the same window, the share used
 * against what the instance's usage cost at API prices meanwhile.
 */
export interface QuotaMeterEstimate {
  group_id: string;
  group_label: string;
  meter_id: string;
  label?: string | null;
  window_mins?: number | null;
  /** Share left at the latest sample. */
  remaining?: number | null;
  resets_at_unix_ms?: number | null;
  sampled_at_unix_ms: number;
  /** Lookback selected for this meter. Older gateways report only the overall range. */
  lookback_ms?: number;
  /** A full window in USD once priced usage covers at least 3% of a window. */
  window_usd?: number | null;
  remaining_usd?: number | null;
  used_usd?: number | null;
  /** Share of a window the estimate observed, and what it cost. */
  observed_fraction: number;
  observed_usd: number;
  intervals: number;
  windows: number;
  confidence: EstimateConfidence;
  /** Used spans containing both priced and unpriced calls. Absent on older gateways. */
  mixed_intervals?: number;
  /** Includes calls in spans excluded from the estimate. */
  unpriced_calls: number;
  window_start_unix_ms?: number | null;
  /** What the gateway priced for the instance since the current window began. */
  window_spend_usd?: number | null;
  last_hour_usd: number;
  /** Unpriced calls in the last hour, independent of which spans the estimate uses. */
  last_hour_unpriced_calls?: number;
}

export interface InstanceQuotaEstimate {
  provider_id: string;
  meters: QuotaMeterEstimate[];
}

export interface QuotaEstimateReport {
  generated_at_unix_ms: number;
  /** Longest lookback used in this report. */
  lookback_ms: number;
  instances: InstanceQuotaEstimate[];
}

/** Chat Completions is a client API. Its task still runs as OpenAI Responses. */
export type ProbeProtocol = TaskProtocol | "openai_chat_completions";

/** One probe turn: a prompt sent through an instance's own route (`/p/<id>`). */
export interface ProbeSpec {
  providerId: string;
  model: string;
  protocol: ProbeProtocol;
  passthrough?: boolean;
  /** Inline data URLs for this send only. */
  imageUrls?: readonly string[];
  prompt: string;
}

/** What a probe's stream reports: its gateway task, answer and reasoning as they arrive, and how it ended. */
export type ProbeEvent =
  | { kind: "task"; taskId: string }
  | { kind: "text"; delta: string }
  | { kind: "thinking"; chars: number }
  | { kind: "incomplete"; reason: "length" | "content_filter" }
  | { kind: "done" }
  | { kind: "error"; message: string };

/** A model the gateway serves for an instance (`/p/<id>/v1/models`). */
export interface ProviderModelCard {
  id: string;
  name: string;
  contextWindow: number | null;
  maxOutputTokens: number | null;
}

/** A saved outbound proxy (`proxies.json`); the password in `url` is masked. */
export interface ProxyView {
  id: string;
  name: string;
  url: string;
  has_credentials: boolean;
  is_default: boolean;
}

/** `GET /api/proxies`. */
export interface ProxyOverview {
  default_proxy_id: string | null;
  /** The default the gateway was started with (`--agy-proxy`), until one is chosen here. */
  startup_proxy?: string | null;
  /** The host's system proxy, masked, to offer saving it. */
  system_proxy?: string | null;
  proxies: ProxyView[];
}

/** How an instance reaches its upstream (`PUT /api/proxies/providers/{id}`). */
export type InstanceProxy =
  | { mode: "default" }
  | { mode: "direct" }
  | { mode: "saved"; proxy_id: string }
  | { mode: "url"; url: string };

/** `POST /api/proxies/test`. */
export interface ProxyTestResult {
  ok: boolean;
  status: number | null;
  latency_ms: number;
  error: "timeout" | "unreachable" | "upstream_error" | null;
}
