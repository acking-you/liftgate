import { expect, test } from "bun:test";
import { isValidProxyId, selectionForProvider } from "../src/views/Proxies";
import type { ProviderTelemetrySummary } from "../src/types/telemetry";

function summary(overrides: Partial<ProviderTelemetrySummary>): ProviderTelemetrySummary {
  return {
    id: "openai",
    display_name: "OpenAI",
    driver: "openai_responses",
    family: "stateless_http",
    wire_protocol: "openai_responses",
    tool_wire_mode: "native_api_tools",
    enabled: true,
    active: false,
    auth_configured: true,
    auth_source: "stored:vault",
    default_model: "gpt-5.4",
    spill_enabled: false,
    ...overrides,
  };
}

test("proxy ID validation matches gateway ProxyId rules and rejects port numbers and reserved keywords", () => {
  expect(isValidProxyId("clash-local")).toBe(true);
  expect(isValidProxyId("hk_socks_1")).toBe(true);
  expect(isValidProxyId("default")).toBe(true);
  expect(isValidProxyId("7890")).toBe(false);
  expect(isValidProxyId("direct")).toBe(false);
  expect(isValidProxyId("off")).toBe(false);
  expect(isValidProxyId("inherit")).toBe(false);
  expect(isValidProxyId("-bad")).toBe(false);
});

test("instance proxy selector reflects direct, named, custom, and inherited modes", () => {
  expect(selectionForProvider(summary({}))).toBe("__default__");
  expect(selectionForProvider(summary({ force_direct_proxy: true, proxy_id: "hk" }))).toBe("__direct__");
  expect(selectionForProvider(summary({ proxy_id: "hk" }))).toBe("named:hk");
  expect(selectionForProvider(summary({ configured_proxy: "http://127.0.0.1:7890" }))).toBe("__custom__");
});
