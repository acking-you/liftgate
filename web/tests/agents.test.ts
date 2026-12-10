import { expect, test } from "bun:test";
import { connectSnippets } from "../src/lib/agents";

const base = "http://127.0.0.1:8787";

test("connect snippets never carry a key and send it from the environment when the gateway needs one", () => {
  const text = (snippets: Array<{ text: string }>): string => snippets.map((s) => s.text).join("\n");
  const open = connectSnippets(base, false);
  // One launcher per harness, each copied on its own.
  expect(open.launcher.map((s) => `${s.title}: ${s.text}`)).toEqual([
    "codex: lg cx --mcp",
    "claude-code: lg cc --mcp",
    "opencode: lg oc --mcp",
    "omp: lg omp --mcp",
    "pi: lg pi --mcp",
    "dsh: lg dsh --mcp",
  ]);
  expect(text(open.codex)).toContain('command = "lg"');
  expect(text(open.rest)).toContain(`curl -s ${base}/api/guide`);
  expect(text(open.rest)).not.toContain("Authorization");
  expect(JSON.parse(text(open.opencode)).mcp.liftgate.command).toEqual(["lg", "mcp"]);
  // stdio and HTTP are separate snippets: each is one command or one valid JSON document.
  expect(open.claude.map((s) => s.title)).toEqual(["stdio", "HTTP"]);
  expect(open.json.map((s) => JSON.parse(s.text).mcpServers.liftgate)).toEqual([
    { command: "lg", args: ["mcp"] },
    { type: "http", url: `${base}/mcp` },
  ]);

  const keyed = connectSnippets("https://gateway.example", true);
  expect(text(keyed.rest)).toContain('-H "Authorization: Bearer $LIFTGATE_API_KEY" https://gateway.example/api/guide');
  expect(text(keyed.claude)).toContain("--transport http liftgate https://gateway.example/mcp --header");
  expect(JSON.parse(keyed.json[1]?.text ?? "{}").mcpServers.liftgate.headers).toEqual({ Authorization: "Bearer ${LIFTGATE_API_KEY}" });
});
