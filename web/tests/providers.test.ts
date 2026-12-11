import { expect, test } from "bun:test";
import { removalPlan } from "../src/components/providers/model";
import type { ProviderTelemetrySummary } from "../src/types/telemetry";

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
