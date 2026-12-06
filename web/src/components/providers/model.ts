import { usesVendorEndpoint } from "@/lib/provider";
import type { ProviderDriverKind, ProviderTelemetrySummary, TaskSnapshot } from "@/types/telemetry";

/** Which routing rule chose a turn's provider (`TaskSnapshot.route`). */
export type RouteSource = NonNullable<TaskSnapshot["route"]>;

/** How a provider authenticates, from its `auth_source` label. */
export type Credential =
  | { kind: "cli" }
  | { kind: "env"; name: string }
  | { kind: "stored" }
  | { kind: "none" }
  | { kind: "other"; raw: string };

export function credentialOf(authSource: string): Credential {
  if (authSource.startsWith("cli")) return { kind: "cli" };
  if (authSource.startsWith("env:")) return { kind: "env", name: authSource.slice(4) };
  if (authSource.startsWith("stored")) return { kind: "stored" };
  if (authSource === "none" || authSource === "") return { kind: "none" };
  return { kind: "other", raw: authSource };
}

/** A turn that reached a provider. */
export type Routed = TaskSnapshot & { provider_id: string };

/** Requests a person or agent made, newest first: no gateway side requests, nothing unroutable. */
export function traffic(active: readonly TaskSnapshot[], recent: readonly TaskSnapshot[]): Routed[] {
  const seen = new Set<string>();
  const out: Routed[] = [];
  for (const task of [...active, ...recent]) {
    const { provider_id } = task;
    if (seen.has(task.task_id) || task.auxiliary_task || !provider_id || provider_id === "unresolved") continue;
    seen.add(task.task_id);
    out.push({ ...task, provider_id });
  }
  return out.sort((a, b) => b.started_at_unix_ms - a.started_at_unix_ms);
}

export const isLive = (task: Pick<TaskSnapshot, "finished_at_unix_ms">): boolean => task.finished_at_unix_ms === null;

/** The client a turn came from; turns with no detected client share the empty id, shown as Unknown. */
export const clientOf = (task: Pick<TaskSnapshot, "harness_profile">): string => task.harness_profile ?? "";

export function liveRequests(tasks: ReadonlyArray<Pick<TaskSnapshot, "provider_id" | "finished_at_unix_ms">>): Map<string, number> {
  const counts = new Map<string, number>();
  for (const task of tasks) {
    if (task.provider_id && isLive(task)) counts.set(task.provider_id, (counts.get(task.provider_id) ?? 0) + 1);
  }
  return counts;
}

/** Clients that used each provider, most frequent first. */
export function clientsByProvider(tasks: readonly Routed[]): Map<string, { id: string; count: number }[]> {
  const counts = new Map<string, Map<string, number>>();
  for (const task of tasks) {
    const byClient = counts.get(task.provider_id) ?? new Map<string, number>();
    byClient.set(clientOf(task), (byClient.get(clientOf(task)) ?? 0) + 1);
    counts.set(task.provider_id, byClient);
  }
  return new Map(
    [...counts].map(([provider, byClient]) => [
      provider,
      [...byClient].map(([id, count]) => ({ id, count })).sort((a, b) => b.count - a.count || a.id.localeCompare(b.id)),
    ]),
  );
}

/** One client → provider connection in the routing map. */
export interface Link {
  client: string;
  provider: string;
  count: number;
  /** A request on this connection is in flight. */
  live: boolean;
  /** The newest request on this connection. */
  latest: Routed;
}

/** Connections from newest to oldest; `tasks` must be newest first. */
export function links(tasks: readonly Routed[]): Link[] {
  const byKey = new Map<string, Link>();
  for (const task of tasks) {
    const key = clientOf(task) + "\u0000" + task.provider_id;
    const link = byKey.get(key);
    if (link) {
      link.count += 1;
      link.live ||= isLive(task);
    } else {
      byKey.set(key, { client: clientOf(task), provider: task.provider_id, count: 1, live: isLive(task), latest: task });
    }
  }
  return [...byKey.values()];
}

/** Requests per routing rule, or `null` when the gateway does not report rules. */
export function routeCounts(tasks: readonly TaskSnapshot[]): Record<"explicit" | "session_pin" | "default", number> | null {
  const counts = { explicit: 0, session_pin: 0, default: 0 };
  let reported = false;
  for (const { route } of tasks) {
    if (!route) continue;
    reported = true;
    if (route === "path" || route === "header") counts.explicit += 1;
    else if (route === "session_pin" || route === "overlay" || route === "session") counts.session_pin += 1;
    else if (route === "default" || route === "harness") counts.default += 1;
  }
  return reported ? counts : null;
}

/** Drivers whose instances sign in through their own CLI: a new instance logs in to an account. */
export const CLI_DRIVERS: readonly ProviderDriverKind[] = ["agy_acp", "codex_app_server", "grok_acp"];
/** Drivers of the vendors' own APIs: a new instance gets its own key. */
export const API_DRIVERS: readonly ProviderDriverKind[] = ["openai_responses", "anthropic_messages", "google_gemini"];

export const signsInWithCli = (driver: ProviderDriverKind): boolean => CLI_DRIVERS.includes(driver);

/** A tab of the instance flow: one driver's instances, or every instance on a URL of the person's choosing. */
export type Lane = ProviderDriverKind | "custom";
/** How a lane's instances sign in: an account in a local CLI, a key for a vendor's own API, or a key for a custom URL. */
export type LaneGroup = "login" | "official" | "custom";

type LaneSubject = Pick<ProviderTelemetrySummary, "driver" | "family" | "endpoint">;

/** A CLI instance's driver; an API instance's driver on its vendor's own endpoint, else `custom`. */
export function laneOf(p: LaneSubject): Lane {
  if (p.family === "stateful_session" || signsInWithCli(p.driver)) return p.driver;
  return usesVendorEndpoint(p) ? p.driver : "custom";
}

/**
 * The tabs, grouped by how their instances sign in. Every known lane shows, even without
 * instances, so each kind can be added from its tab; a CLI driver this build does not know shows
 * while it has instances (an unknown API driver's instances are custom).
 */
export function laneGroups(providers: readonly LaneSubject[]): { group: LaneGroup; lanes: Lane[] }[] {
  const unknownCli = [
    ...new Set(providers.filter((p) => p.family === "stateful_session" && !signsInWithCli(p.driver)).map((p) => p.driver)),
  ].sort();
  return [
    { group: "login", lanes: [...CLI_DRIVERS, ...unknownCli] },
    { group: "official", lanes: [...API_DRIVERS] },
    { group: "custom", lanes: ["custom"] },
  ];
}

/** Instances grouped like the Providers tabs (sign in, official API key, custom), in tab order. */
export function instancesByGroup<P extends LaneSubject>(providers: readonly P[]): { group: LaneGroup; instances: P[] }[] {
  // Each instance's lane is worked out once (an API instance's parses its endpoint).
  const byLane = new Map<Lane, P[]>();
  for (const p of providers) {
    const lane = laneOf(p);
    byLane.set(lane, [...(byLane.get(lane) ?? []), p]);
  }
  return laneGroups(providers)
    .map(({ group, lanes }) => ({ group, instances: lanes.flatMap((lane) => byLane.get(lane) ?? []) }))
    .filter((g) => g.instances.length > 0);
}

export function laneCount(providers: readonly LaneSubject[], lane: Lane): number {
  return providers.filter((p) => laneOf(p) === lane).length;
}

/** The instance a lane's tab opens on: the default when it is one of them, else the first. */
export function leadInstance<P extends LaneSubject & Pick<ProviderTelemetrySummary, "active">>(
  providers: readonly P[],
  lane: Lane,
): P | undefined {
  const mine = providers.filter((p) => laneOf(p) === lane);
  return mine.find((p) => p.active) ?? mine[0];
}

/** The command of each local CLI, whose own sign-in an instance never touches. */
const CLI_COMMANDS: Readonly<Record<string, string>> = { agy_acp: "agy", codex_app_server: "codex", grok_acp: "grok" };

/** What deleting an instance takes with it and what it leaves; the gateway decides the same way. */
export interface RemovalPlan {
  /** Its own sign-in directory, `<state root>/providers/<id>`, deleted with it. */
  ownDir: string | null;
  /** A directory of the person's choosing, kept. */
  customDir: string | null;
  /** Its stored key, deleted with it. */
  storedKey: boolean;
  /** Instances on the same account, which stay signed in. */
  shared: readonly string[];
  /** The local CLI whose own sign-in stays as it is, for a CLI instance. */
  cli: string | null;
}

export function removalPlan(
  p: Pick<ProviderTelemetrySummary, "driver" | "data_dir" | "isolated_state" | "managed_state" | "shares_sign_in_with" | "auth_source">,
): RemovalPlan {
  // A directory other instances sign in with stays, whoever it belongs to. Only a CLI login signs
  // in with its directory: instances sharing a key or a variable each keep a directory of their own.
  const shared = credentialOf(p.auth_source).kind === "cli" ? (p.shares_sign_in_with ?? []) : [];
  const dir = p.isolated_state && shared.length === 0 ? (p.data_dir ?? null) : null;
  // Only a directory the gateway made goes; one the person chose stays.
  const managed = dir !== null && p.managed_state === true;
  return {
    ownDir: managed ? dir : null,
    customDir: managed ? null : dir,
    storedKey: credentialOf(p.auth_source).kind === "stored",
    shared,
    cli: CLI_COMMANDS[p.driver] ?? null,
  };
}

/** How many accounts these instances sign in to; instances that share one count once. */
export function accountCount(instances: readonly Pick<ProviderTelemetrySummary, "id" | "shares_sign_in_with">[]): number {
  // The gateway groups by sign-in, so each instance lists every other member of its group.
  return instances.filter((p, i) => !instances.slice(0, i).some((q) => p.shares_sign_in_with?.includes(q.id))).length;
}
