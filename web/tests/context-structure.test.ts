import { expect, test } from "bun:test";
import { injectedRows } from "../src/components/RequestStructure";
import type { FullContextPayload } from "../src/types/telemetry";

function emptyPayload(overrides: Partial<FullContextPayload>): FullContextPayload {
  return {
    task_id: "resp_test",
    recorded_at_unix_ms: 1_700_000_000_000,
    acp_system_append: null,
    tools_delta_xml: null,
    outbound_acp_prompt_blocks: [],
    messages: [],
    client_tools: [],
    assistant_output_preview: "",
    payload_truncated: false,
    ...overrides,
  };
}

test("injectedRows separates harness caller instructions from lg additions and deduplicates compaction directives", () => {
  const compactionXml = "<compaction_directive>\nSummarize prior work.\n</compaction_directive>";
  const payload = emptyPayload({
    acp_system_append:
      "<api_gateway_bridge_rules>\n- Rule 1\n</api_gateway_bridge_rules>\n\n<caller_system_instructions>\nHarness prompt.\n</caller_system_instructions>",
    tools_delta_xml: compactionXml,
    injected_system: [
      {
        kind: "mcp_server_instructions",
        text: "Caller workspace tools bridged by Liftgate on MCP server `lg`.",
        bytes: 62,
      },
      {
        kind: "compaction_directive",
        text: compactionXml,
        bytes: compactionXml.length,
      },
    ],
  });

  const rows = injectedRows(payload);
  const added = rows.filter((r) => !r.fromHarness);
  const harness = rows.filter((r) => r.fromHarness);

  expect(harness.map((r) => r.tag)).toEqual(["caller_system_instructions"]);
  expect(added.map((r) => r.source)).toEqual([
    "acp_append",
    "mcp_server_instructions",
    "compaction_directive",
  ]);
  expect(added[0]?.tag).toBe("api_gateway_bridge_rules");
});
