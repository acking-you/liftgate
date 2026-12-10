import { expect, test } from "bun:test";
import { routeOf } from "../src/views/Proxies";
import type { ProviderTelemetrySummary, ProxyOverview } from "../src/types/telemetry";

const saved = (id: string, is_default = false) => ({ id, name: id, url: "http://127.0.0.1:7890", has_credentials: false, is_default });
const overview: ProxyOverview = { default_proxy_id: "clash", proxies: [saved("clash", true), saved("hk")] };
const instance = (fields: Partial<ProviderTelemetrySummary>) => ({ id: "openai", ...fields }) as ProviderTelemetrySummary;

test("an instance's route follows the gateway's order: direct, saved, own URL, default", () => {
  expect(routeOf(instance({}), overview)).toBe("clash");
  expect(routeOf(instance({ proxy_id: "hk" }), overview)).toBe("hk");
  expect(routeOf(instance({ proxy_id: "deleted" }), overview)).toBe("clash");
  expect(routeOf(instance({ force_direct_proxy: true, proxy_id: "hk" }), overview)).toBeNull();
  expect(routeOf(instance({ configured_proxy: "http://10.0.0.2:8080" }), overview)).toBeUndefined();
  expect(routeOf(instance({}), { ...overview, startup_proxy: "direct" })).toBeUndefined();
  expect(routeOf(instance({}), { ...overview, default_proxy_id: null })).toBeNull();
});
