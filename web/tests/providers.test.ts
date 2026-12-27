import { dashboardLaunch } from "../src/lib/dashboardLaunch";
import { expect, test } from "bun:test";
import { removalPlan } from "../src/components/providers/model";
import { installLine } from "../src/lib/host";
import type { ProviderTelemetrySummary } from "../src/types/telemetry";

test("terminal prefill requires a supported shell and cannot submit a line or type control keys", () => {
  const command = "curl -fsSL https://example.test/install.sh | bash";
  expect(installLine("posix", command)).toBe(command);
  expect(installLine(undefined, command)).toBeUndefined();
  expect(installLine(null, command)).toBeUndefined();
  expect(installLine("posix", " ")).toBeUndefined();
  expect(installLine("posix", "a".repeat(1025))).toBeUndefined();
  for (const key of ["\r", "\n", "\t", "\x00", "\x03", "\x1b", "\x7f", "\u2028"]) {
    expect(installLine("posix", command + key)).toBeUndefined();
  }
  const ps = "irm https://example.test/install.ps1 | iex";
  for (const shell of ["pwsh", "powershell"] as const) {
    expect(installLine(shell, ps)).toBe(shell + '.exe -NoProfile -Command "' + ps + '"');
    expect(installLine(shell, ps + '" & echo extra')).toBeUndefined();
  }
  expect(installLine("cmd", ps)).toBeUndefined();
  expect(installLine("cmd", "npm install -g tool")).toBe("npm install -g tool");
});

const profile = (id: string, driver: ProviderTelemetrySummary["driver"], extra: Partial<ProviderTelemetrySummary> = {}) =>
  ({
    id,
    display_name: "",
    driver,
    family: driver.endsWith("_acp") || driver === "codex_app_server" ? "stateful_session" : "stateless_http",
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
});

test("dashboard launches scrub credentials and only reuse sign-in for a matching gateway", () => {
  expect(dashboardLaunch("#api_key=demo&route=%2Fproviders%2Fteam")).toEqual({
    connection: { baseUrl: "", apiKey: "demo" }, hash: "#/providers/team",
  });
  expect(dashboardLaunch("#base_url=https%3A%2F%2Fexample.test%2F")).toEqual({
    connection: { baseUrl: "https://example.test", apiKey: "" }, hash: "",
  });
  const usage = "#base_url=&route=%2Fusage";
  const local = { baseUrl: "", apiKey: "local-demo" };
  expect(dashboardLaunch(usage, local)?.connection).toEqual(local);
  expect(dashboardLaunch("#api_key=", local)?.connection?.apiKey).toBe("");
  expect(dashboardLaunch(usage, { baseUrl: "https://other.test", apiKey: "unrelated" })).toEqual({
    connection: { baseUrl: "", apiKey: "" }, hash: "#/usage",
  });
  expect(dashboardLaunch("#/usage")).toBeNull();
});
