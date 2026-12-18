import type { CliSetupResponse } from "@/types/telemetry";

/** Only a reviewed, printable line from the installer catalog can seed a fresh PTY.
 * In particular, a line break, key binding or escape sequence could execute input. */
export type InstallLine = string & { readonly __installLine: unique symbol };

export function installLine(shell: CliSetupResponse["terminal"], command: string): InstallLine | undefined {
  if (shell !== "posix" && shell !== "cmd" && shell !== "pwsh" && shell !== "powershell") return;
  if (typeof command !== "string" || command.length > 1024 || !command.trim() || /[^ -~]/.test(command)) return;
  if (command.startsWith("irm ")) {
    // The Windows terminal runs cmd.exe. Keep its pipe inside the PowerShell argument.
    if (shell !== "pwsh" && shell !== "powershell") return;
    if (!/^irm https:\/\/[a-zA-Z0-9./_-]+\.ps1 \| iex$/.test(command)) return;
    return `${shell}.exe -NoProfile -Command "${command}"` as InstallLine;
  }
  return command as InstallLine;
}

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
