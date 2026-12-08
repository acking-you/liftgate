import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { HarnessLogo, ProviderLogo, providerBrand } from "../src/components/Brand";
import { InstanceFlow } from "../src/components/providers/InstanceFlow";
import {
  accountCount,
  instancesByGroup,
  laneCount,
  laneGroups,
  laneOf,
  leadInstance,
  links,
  liveRequests,
  removalPlan,
  traffic,
} from "../src/components/providers/model";
import { I18nProvider } from "../src/lib/i18n";
import { opensLoginTerminal, providerLoginCommand, signInKind } from "../src/lib/provider";
import type { ProviderTelemetrySummary, TaskSnapshot } from "../src/types/telemetry";

const profile = (id: string, driver: ProviderTelemetrySummary["driver"], extra: Partial<ProviderTelemetrySummary> = {}) =>
  ({
    id,
    display_name: "",
    driver,
    family:
      driver.endsWith("_acp") || driver === "codex_app_server" || driver === "grok_bot"
        ? "stateful_session"
        : "stateless_http",
    wire_protocol: "acp_session",
    tool_wire_mode: "native_api_tools",
    enabled: true,
    active: false,
    status: "ready",
    auth_configured: true,
    auth_source: "cli/none",
    default_model: "m",
    spill_enabled: false,
    ...extra,
  }) as ProviderTelemetrySummary;

const task = (id: string, provider: string, extra: Partial<TaskSnapshot> = {}) =>
  ({ task_id: id, provider_id: provider, harness_profile: "codex", started_at_unix_ms: Number(id), finished_at_unix_ms: 1, ...extra }) as TaskSnapshot;

test("the flow groups its tabs by sign-in and shows one lane's instances, the live one, the default and a shared sign-in", () => {
  const agy = profile("agy", "agy_acp", { active: true, shares_sign_in_with: ["agy-fast"] });
  const work = profile("agy-work", "agy_acp");
  const fast = profile("agy-fast", "agy_acp", { shares_sign_in_with: ["agy"] });
  const vllm = profile("my-vllm", "openai_responses", { endpoint: "http://127.0.0.1:8000/v1", auth_source: "none" });
  const routed = traffic([task("3", "agy-work", { finished_at_unix_ms: null })], [task("2", "agy-work"), task("1", "agy")]);
  const providers = [agy, work, fast, vllm];
  const html = renderToStaticMarkup(
    <I18nProvider>
      <InstanceFlow
        providers={providers}
        lane="agy_acp"
        selectedId="agy-work"
        live={liveRequests(routed)}
        busy={false}
        onLane={() => {}}
        onSelect={() => {}}
        onAdd={() => {}}
        onAddProvider={() => {}}
      />
    </I18nProvider>,
  );
  // A tab for every kind, grouped by how it signs in; Antigravity is selected and counts its three instances.
  expect(html.match(/role="tab"/g)).toHaveLength(8);
  expect(html).toContain("Grok Bot");
  for (const group of ["Sign in", "Official API key", "Custom"]) expect(html).toContain(`>${group}</span>`);
  expect(html).toMatch(/aria-selected="true"[^>]*>[^]*?Antigravity[^]*?>3</);
  // The self-hosted endpoint is a custom URL, not an OpenAI instance.
  expect(html).toMatch(/Custom URL<span[^>]*>1</);
  // agy and agy-fast share one account.
  expect(html).toContain("3 instances · 2 accounts");
  expect(html).not.toContain("my-vllm");
  expect(html).toMatch(/data-instance="agy-work" aria-current="true"[^]*?Answering · 1/);
  expect(html).toMatch(/data-instance="agy"[^]*?Same account as agy-fast[^]*?Default/);
  expect(html).toContain("Add instance");
  expect(html).toContain("sign in with another account");
});

test("lanes split API instances by endpoint, open on the default and forks get a free ID", () => {
  const providers = [
    profile("my-vllm", "openai_responses", { endpoint: "http://127.0.0.1:8000/v1" }),
    profile("openai", "openai_responses", { endpoint: "https://api.openai.com/v1" }),
    profile("kiro", "anthropic_messages", { endpoint: "https://kiro.example/api" }),
    profile("anthropic", "anthropic_messages"),
    profile("agy-2", "agy_acp"),
    profile("agy", "agy_acp", { active: true }),
    profile("grok-bot", "grok_bot", { endpoint: "https://api2.cursor.sh" }),
  ];
  expect(laneGroups(providers)).toEqual([
    { group: "login", lanes: ["agy_acp", "codex_app_server", "grok_acp", "grok_bot"] },
    { group: "official", lanes: ["openai_responses", "anthropic_messages", "google_gemini"] },
    { group: "custom", lanes: ["custom"] },
  ]);
  expect(providers.map(laneOf)).toEqual([
    "custom",
    "openai_responses",
    "custom",
    "anthropic_messages",
    "agy_acp",
    "agy_acp",
    "grok_bot",
  ]);
  expect(laneCount(providers, "custom")).toBe(2);
  expect(leadInstance(providers, "agy_acp")?.id).toBe("agy");
  expect(leadInstance(providers, "grok_bot")?.id).toBe("grok-bot");
  expect(leadInstance(providers, "custom")?.id).toBe("my-vllm");
  expect(leadInstance(providers, "anthropic_messages")?.id).toBe("anthropic");
  expect(leadInstance(providers, "grok_acp")).toBeUndefined();
  // The Models menu lists the same instances under the same groups, in tab order.
  expect(instancesByGroup(providers).map((g) => [g.group, g.instances.map((p) => p.id)])).toEqual([
    ["login", ["agy-2", "agy", "grok-bot"]],
    ["official", ["openai", "anthropic"]],
    ["custom", ["my-vllm", "kiro"]],
  ]);
  // A CLI this build does not know keeps a tab of its own among the sign-in ones.
  expect(laneGroups([profile("kimi", "kimi_acp")])[0]?.lanes).toContain("kimi_acp");
  const shared = [
    { id: "agy", shares_sign_in_with: ["agy-fast", "agy-slow"] },
    { id: "agy-2" },
    { id: "agy-fast", shares_sign_in_with: ["agy", "agy-slow"] },
    { id: "agy-slow", shares_sign_in_with: ["agy", "agy-fast"] },
  ];
  expect(accountCount(shared)).toBe(2);
  expect(accountCount([])).toBe(0);
});

test("deleting an instance takes its own sign-in and key, never a shared or chosen directory", () => {
  const own = removalPlan(
    profile("agy-3", "agy_acp", { isolated_state: true, managed_state: true, data_dir: "/home/me/.liftgate/providers/agy-3" }),
  );
  expect(own).toEqual({ ownDir: "/home/me/.liftgate/providers/agy-3", customDir: null, storedKey: false, shared: [], cli: "agy" });
  const fork = removalPlan(
    profile("agy-3-fork", "agy_acp", {
      isolated_state: true,
      managed_state: true,
      data_dir: "/home/me/.liftgate/providers/agy-3",
      shares_sign_in_with: ["agy-3"],
    }),
  );
  expect([fork.ownDir, fork.customDir, fork.shared]).toEqual([null, null, ["agy-3"]]);
  // A directory the person chose stays, even one named like the gateway's own.
  const chosen = removalPlan(profile("codex-work", "codex_app_server", { isolated_state: true, data_dir: "/srv/providers/codex-work" }));
  expect([chosen.ownDir, chosen.customDir, chosen.cli]).toEqual([null, "/srv/providers/codex-work", "codex"]);
  // Sharing a variable leaves each instance a directory of its own.
  const env = removalPlan(
    profile("codex-2", "codex_app_server", {
      auth_source: "env:OPENAI_API_KEY",
      isolated_state: true,
      managed_state: true,
      data_dir: "/home/me/.liftgate/providers/codex-2",
      shares_sign_in_with: ["codex-3"],
    }),
  );
  expect([env.ownDir, env.shared]).toEqual(["/home/me/.liftgate/providers/codex-2", []]);
  const keyed = removalPlan(profile("kiro", "anthropic_messages", { auth_source: "stored:vault" }));
  expect(keyed).toEqual({ ownDir: null, customDir: null, storedKey: true, shared: [], cli: null });
  const grokBot = removalPlan(profile("grok-bot-2", "grok_bot", { auth_source: "stored:vault" }));
  expect(grokBot).toEqual({ ownDir: null, customDir: null, storedKey: true, shared: [], cli: null });
});

test("each kind of instance signs in its own way", () => {
  const kind = (driver: ProviderTelemetrySummary["driver"], auth_source: string) =>
    signInKind({
      driver,
      auth_source,
      family:
        driver.endsWith("_acp") || driver === "codex_app_server" || driver === "grok_bot"
          ? "stateful_session"
          : "stateless_http",
    });
  expect(kind("agy_acp", "cli/none")).toBe("login");
  expect(kind("codex_app_server", "cli/none")).toBe("login");
  expect(kind("codex_app_server", "stored:vault")).toBe("key");
  expect(kind("grok_acp", "cli/none")).toBe("login");
  expect(kind("grok_acp", "stored:vault")).toBe("key");
  expect(kind("grok_bot", "cli/none")).toBe("login");
  expect(kind("grok_bot", "stored:vault")).toBe("login");
  expect(kind("grok_bot", "env:CURSOR_ACCESS_TOKEN")).toBe("key");
  expect(kind("openai_responses", "env:OPENAI_API_KEY")).toBe("key");
  expect(kind("openai_responses", "cli/none")).toBeNull();
});

test("a self-hosted OpenAI-compatible endpoint gets a monogram, not the vendor's mark", () => {
  const html = renderToStaticMarkup(
    <ProviderLogo provider={{ id: "my-vllm", driver: "openai_responses", endpoint: "http://127.0.0.1:8000/v1" }} />,
  );
  expect(html).toMatch(/>MV<\/span>/);
});

test("each copy of a mark owns its gradient ids", () => {
  const html = renderToStaticMarkup(
    <>
      <ProviderLogo provider={{ id: "codex-app-server", driver: "codex_app_server" }} />
      <HarnessLogo id="codex" />
    </>,
  );
  const ids = [...html.matchAll(/id="([^"]+)"/g)].map((m) => m[1]);
  expect(ids).toHaveLength(2);
  expect(new Set(ids).size).toBe(2);
  for (const id of ids) expect(html).toContain(`url(#${id})`);
});

test("vendor marks only for the vendor's own endpoint", () => {
  expect(providerBrand({ driver: "openai_responses" })).toBe("openai");
  expect(providerBrand({ driver: "openai_responses", endpoint: "https://api.openai.com/v1" })).toBe("openai");
  expect(providerBrand({ driver: "openai_responses", endpoint: "http://127.0.0.1:8000/v1" })).toBeNull();
  expect(providerBrand({ driver: "anthropic_messages", endpoint: "https://kiro.example/api" })).toBeNull();
  expect(providerBrand({ driver: "agy_acp" })).toBe("antigravity");
  expect(providerBrand({ driver: "grok_bot" })).toBe("grok");
  expect(providerBrand({ driver: "grok_bot", endpoint: "https://api2.cursor.sh" })).toBe("grok");
});

test("traffic keeps each routed turn once, newest first, and wires clients to instances", () => {
  const live = task("5", "agy", { finished_at_unix_ms: null, route: "session_pin" });
  const routed = traffic(
    [live],
    [
      live,
      task("4", "unresolved"),
      task("3", "agy", { auxiliary_task: "session_title_or_topic" } as Partial<TaskSnapshot>),
      task("2", "openai", { harness_profile: null, route: "path" }),
      task("1", "agy", { route: "default" }),
    ],
  );
  expect(routed.map((t) => t.task_id)).toEqual(["5", "2", "1"]);
  expect(links(routed).map((l) => [l.client, l.provider, l.count, l.live])).toEqual([
    ["codex", "agy", 2, true],
    ["", "openai", 1, false],
  ]);
});

test("Codex key-based profiles are not prompted to clear their key by switching to CLI auth", () => {
  const p = { id: "codex-work", driver: "codex_app_server" as const };
  for (const auth_source of ["stored:vault", "env:OPENAI_API_KEY"]) {
    expect(providerLoginCommand({ ...p, auth_source })).toBe("lg provider login codex-work");
    expect(opensLoginTerminal({ ...p, auth_source })).toBe(false);
  }
  expect(providerLoginCommand({ ...p, auth_source: "cli/none" })).toBe("lg provider login codex-work --cli");
  expect(opensLoginTerminal({ ...p, auth_source: "cli/none" })).toBe(true);
  // Grok Build signs in through `grok login` too; a key-based Grok instance takes a key.
  expect(providerLoginCommand({ id: "grok-2", driver: "grok_acp", auth_source: "cli/none" })).toBe("lg provider login grok-2 --cli");
  expect(opensLoginTerminal({ driver: "grok_acp", auth_source: "cli/none" })).toBe(true);
  expect(providerLoginCommand({ id: "grok-3", driver: "grok_acp", auth_source: "stored:vault" })).toBe("lg provider login grok-3");
  // Grok Bot uses terminal browser PKCE for both desktop-backed (`cli/none`) and isolated vault
  // (`stored:vault`) instances, falling back to key prompt only when bound to an env variable.
  expect(providerLoginCommand({ id: "grok-bot", driver: "grok_bot", auth_source: "cli/none" })).toBe("lg provider login grok-bot --cli");
  expect(opensLoginTerminal({ driver: "grok_bot", auth_source: "cli/none" })).toBe(true);
  expect(providerLoginCommand({ id: "grok-bot-2", driver: "grok_bot", auth_source: "stored:vault" })).toBe("lg provider login grok-bot-2 --cli");
  expect(opensLoginTerminal({ driver: "grok_bot", auth_source: "stored:vault" })).toBe(true);
  expect(providerLoginCommand({ id: "grok-bot-env", driver: "grok_bot", auth_source: "env:CURSOR_ACCESS_TOKEN" })).toBe("lg provider login grok-bot-env");
  expect(opensLoginTerminal({ driver: "grok_bot", auth_source: "env:CURSOR_ACCESS_TOKEN" })).toBe(false);
});
