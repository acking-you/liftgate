import type { GuideOperation } from "@/types/guide";

/** Only called for a signed-in dashboard. Quote the IPv6 brackets for shells. */
export function remoteTarget(): string {
  return location.hostname.startsWith("[") ? `"${location.origin}"` : location.origin;
}

/** Ways the Agents view shows to connect an agent. */
export type ConnectTab = "launcher" | "codex" | "claude" | "opencode" | "json" | "rest";

export const CONNECT_TABS: readonly ConnectTab[] = ["launcher", "codex", "claude", "opencode", "json", "rest"];

/** One thing to copy: a command or a piece of configuration. */
export interface Snippet {
  /** The harness a launcher starts, the file the text goes in, or the transport; `null`: a terminal. */
  title: string | null;
  text: string;
}

/** Launchers that take `--mcp`, with the harness each starts, in the order the guide lists them. */
const MCP_LAUNCHERS = [
  ["cx", "codex"],
  ["cc", "claude-code"],
  ["oc", "opencode"],
  ["omp", "omp"],
  ["pi", "pi"],
  ["dsh", "dsh"],
] as const;

/**
 * What to copy for each way to connect, one snippet per alternative so each copies on its own.
 * `base` is the gateway as the dashboard reaches it. `keyed`: the gateway needs its key, which
 * the HTTP variants send from `$LIFTGATE_API_KEY` (never the key itself). A launcher's title is
 * its harness id.
 */
export function connectSnippets(base: string, keyed: boolean): Record<ConnectTab, Snippet[]> {
  const mcp = `${base}/mcp`;
  const auth = keyed ? ' -H "Authorization: Bearer $LIFTGATE_API_KEY"' : "";
  const http = keyed
    ? { type: "http", url: mcp, headers: { Authorization: "Bearer ${LIFTGATE_API_KEY}" } }
    : { type: "http", url: mcp };
  const servers = (liftgate: object): string => JSON.stringify({ mcpServers: { liftgate } }, null, 2);
  return {
    launcher: MCP_LAUNCHERS.map(([launcher, harness]) => ({ title: harness, text: `lg ${launcher} --mcp` })),
    codex: [{ title: "~/.codex/config.toml", text: ["[mcp_servers.liftgate]", 'command = "lg"', 'args = ["mcp"]'].join("\n") }],
    claude: [
      { title: "stdio", text: "claude mcp add liftgate -- lg mcp" },
      {
        title: "HTTP",
        text: `claude mcp add --transport http liftgate ${mcp}${keyed ? ' --header "Authorization: Bearer $LIFTGATE_API_KEY"' : ""}`,
      },
    ],
    opencode: [
      {
        title: "opencode.json",
        text: JSON.stringify({ mcp: { liftgate: { type: "local", command: ["lg", "mcp"], enabled: true } } }, null, 2),
      },
    ],
    json: [
      { title: "stdio", text: servers({ command: "lg", args: ["mcp"] }) },
      { title: "HTTP", text: servers(http) },
    ],
    rest: [
      {
        title: null,
        text: [
          `curl -s${auth} ${base}/api/guide`,
          `curl -s${auth} ${base}/api/guide/changesets`,
          `curl -s${auth} -H "X-Liftgate-Client: agent" ${base}/api/routing`,
          `curl -s${auth} -H "X-Liftgate-Client: agent" ${base}/api/telemetry/quota/estimates`,
        ].join("\n"),
      },
    ],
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
    const haystack = `${op.method} ${op.path} ${op.mcp_tool ?? ""} ${op.id} ${op.summary}`.toLowerCase();
    return words.every((w) => haystack.includes(w));
  });
}
