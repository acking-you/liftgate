export type HostRequest = <T>(path: string, init?: {
  method?: "POST" | "DELETE";
  headers?: Record<string, string>;
  body?: unknown;
  signal?: AbortSignal;
  keepalive?: boolean;
}) => Promise<T>;

export interface HostSample {
  timestamp_ms: number;
  interval_ms: number;
  logical_cpus: number;
  uptime_secs: number | null;
  cpu_percent: number | null;
  memory_total_bytes: number;
  memory_available_bytes: number;
  swap_total_bytes: number;
  swap_used_bytes: number;
  disk_read_bps: number | null;
  disk_write_bps: number | null;
  network_rx_bps: number | null;
  network_tx_bps: number | null;
}

export interface TerminalStart {
  id: string;
  expires_at: number;
}

export interface TerminalPage {
  data: string;
  next: number;
  dropped_bytes: number;
  end: { reason: "closed" | "exit" | "overflow"; code?: number | null } | null;
}
