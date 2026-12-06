/** The routing view's tabs, in order. */
export const TABS = ["overview", "graphs", "harnesses", "sessions", "traces"] as const;

export type RoutingTab = (typeof TABS)[number];

/** `#/routing/<tab>/<sub>`: the tab, and what it selects (a graph, a session, a trace). */
export function parseArg(arg: string | null): { tab: RoutingTab; sub: string | null } {
  if (!arg) return { tab: "overview", sub: null };
  const [head, ...rest] = arg.split("/");
  const tab = TABS.find((t) => t === head) ?? "overview";
  return { tab, sub: rest.length > 0 ? rest.join("/") : null };
}

/** The address of a routing tab, and of what it selects. */
export function routingHash(tab: RoutingTab, sub?: string | null): string {
  return `#/routing${tab === "overview" && !sub ? "" : `/${tab}`}${sub ? `/${sub}` : ""}`;
}
