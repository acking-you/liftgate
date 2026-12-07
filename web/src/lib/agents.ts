import type { GuideOperation } from "@/types/guide";

/** Ways the Agents view shows to connect an agent. */
export type ConnectTab = "launcher" | "codex" | "claude" | "opencode" | "json" | "rest";

export const CONNECT_TABS: readonly ConnectTab[] = ["launcher", "codex", "claude", "opencode", "json", "rest"];

/** Launchers that take `--mcp`, in the order the guide lists them. */
const MCP_LAUNCHERS = ["cx", "cc", "oc", "omp", "pi", "dsh"] as const;

/**
 * The configuration snippet of each way to connect. `keyed`: the gateway needs its key, which
 * the HTTP variants send from `$LIFTGATE_API_KEY` (never the key itself).
 */
export function connectSnippets(base: string, mcpEndpoint: string, keyed: boolean): Record<ConnectTab, string> {
  const auth = keyed ? ' -H "Authorization: Bearer $LIFTGATE_API_KEY"' : "";
  const httpServer = keyed
    ? { url: mcpEndpoint, headers: { Authorization: "Bearer ${LIFTGATE_API_KEY}" } }
    : { url: mcpEndpoint };
  return {
    launcher: MCP_LAUNCHERS.map((l) => `lg ${l} --mcp`).join("\n"),
    codex: ["[mcp_servers.liftgate]", 'command = "lg"', 'args = ["mcp"]'].join("\n"),
    claude: [
      "claude mcp add liftgate -- lg mcp",
      `claude mcp add --transport http liftgate ${mcpEndpoint}${keyed ? ' --header "Authorization: Bearer $LIFTGATE_API_KEY"' : ""}`,
    ].join("\n"),
    opencode: JSON.stringify({ mcp: { liftgate: { type: "local", command: ["lg", "mcp"], enabled: true } } }, null, 2),
    json: [
      JSON.stringify({ mcpServers: { liftgate: { command: "lg", args: ["mcp"] } } }, null, 2),
      JSON.stringify({ mcpServers: { liftgate: httpServer } }, null, 2),
    ].join("\n\n"),
    rest: [
      `curl -s${auth} ${base}/api/guide`,
      `curl -s${auth} ${base}/api/guide/changesets`,
      `curl -s${auth} -H "X-Liftgate-Client: agent" ${base}/api/routing`,
      `curl -s${auth} -H "X-Liftgate-Client: agent" ${base}/api/telemetry/quota/estimates`,
    ].join("\n"),
  };
}

/** The areas operations fall in, sorted. */
export function operationTags(operations: readonly GuideOperation[]): string[] {
  return [...new Set(operations.map((op) => op.tag))].sort();
}

/** Operations in `tag` (every area when empty) whose path, tool, id or summary contains every word of `query`. */
export function filterOperations(operations: readonly GuideOperation[], query: string, tag: string): GuideOperation[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return operations.filter((op) => {
    if (tag && op.tag !== tag) return false;
    const haystack = `${op.method} ${op.path} ${op.mcp_tool} ${op.id} ${op.summary}`.toLowerCase();
    return words.every((w) => haystack.includes(w));
  });
}
