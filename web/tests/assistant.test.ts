import { expect, test } from "bun:test";
import { evidence, maxAttachment, readExport } from "../src/lib/assistant/evidence";
import {
  activeMemories,
  buildPrompt,
  empty,
  newTopic,
  putTopic,
  topicOf,
  type Memory,
  type Turn,
} from "../src/lib/assistant/workspace";

test("switching harnesses keeps visible turns, excludes old attachments, and scopes memory", () => {
  const data = empty();
  const topic = topicOf(data);
  const note = (text: string, fields: Partial<Memory> = {}): Memory => ({
    id: text,
    text,
    tag: "",
    topic: null,
    enabled: true,
    pinned: false,
    updated: 0,
    ...fields,
  });
  data.memory = [
    note("global", { updated: 5 }),
    note("disabled", { enabled: false }),
    note("here", { topic: topic.id, pinned: true }),
    note("other", { topic: "other-topic" }),
  ];
  const turn = (harness: string): Turn => ({
    id: harness,
    harness,
    model: "test",
    at: 0,
    user: harness,
    answer: "ok",
    evidence: [{ label: "previous", text: "old artifact" }],
    memories: ["old"],
    actions: [{ tool: "pricing" }],
  });
  topic.turns = [turn("codex"), { ...turn("pi"), error: "stopped" }, turn("omp")];
  const current = [{ label: "current", text: "issue" }];
  const message = JSON.parse(buildPrompt(topic, activeMemories(data), "next", current));
  expect(message).toEqual({
    recent: ["codex", "omp"].map((harness) => ({ harness, model: "test", user: harness, assistant: "ok" })),
    preferences: ["here", "global"],
    user: "next",
    evidence: current,
  });
  const next = putTopic(data, newTopic());
  expect(activeMemories(next).map((item) => item.text)).toEqual(["global"]);
  expect(topicOf(next).turns).toHaveLength(0);
  expect(() => buildPrompt(topic, [], "文".repeat(45000), [])).toThrow("prompt_limit");
});

test("read-only session imports keep visible text and tool errors across client formats", async () => {
  const file = (entries: unknown[], name = "export.jsonl") =>
    new File([entries.map((e) => JSON.stringify(e)).join("\n")], name);
  const codex = await readExport(
    file([
      { type: "session_meta", payload: { cwd: "private" } },
      { type: "response_item", payload: { role: "developer", content: [{ text: "instructions" }] } },
      {
        type: "response_item",
        payload: { type: "message", role: "user", content: [{ type: "input_text", text: "hi" }] },
      },
      { type: "response_item", payload: { type: "reasoning", content: [{ text: "hidden" }] } },
      {
        type: "response_item",
        payload: { type: "message", role: "assistant", content: [{ type: "output_text", text: "hello" }] },
      },
    ]),
    "codex",
  );
  expect(codex.rows).toEqual([
    { role: "user", text: "hi" },
    { role: "assistant", text: "hello" },
  ]);
  for (const harness of ["pi", "omp"]) {
    const exported = file([
      {
        type: "message",
        message: {
          role: "assistant",
          content: [
            { type: "thinking", text: "hidden" },
            { type: "text", text: "check" },
          ],
        },
      },
      { type: "message", message: { role: "toolResult", isError: true, content: [{ type: "text", text: "failed" }] } },
    ]);
    const result = await readExport(exported, harness);
    expect(result.rows).toEqual([
      { role: "assistant", text: "check" },
      { role: "error", text: "failed" },
    ]);
  }
  const opencode = await readExport(
    file(
      [
        {
          messages: [
            {
              info: { role: "assistant" },
              parts: [
                { type: "reasoning", text: "hidden" },
                { type: "text", text: "done" },
              ],
            },
          ],
        },
      ],
      "export.json",
    ),
    "opencode",
  );
  expect(opencode.rows).toEqual([{ role: "assistant", text: "done" }]);
  await expect(readExport(new File([new Uint8Array(4 * 1024 * 1024 + 1)], "large.txt"), "pi")).rejects.toThrow(
    "file_limit",
  );
});

test("evidence is bounded and redacts common secrets and local identifiers before preview", () => {
  const item = evidence(
    "/Users/person/test.rs",
    [
      "Authorization: Bearer sample-value",
      "Cookie: session=first; remember=second",
      "EXAMPLE_API_KEY=private-value",
      "http://127.0.0.1:9000/",
      "user@example.org",
      "…".repeat(maxAttachment),
    ].join("\n"),
  );
  expect(item.label).toBe("[path]");
  expect(item.text.length).toBeLessThanOrEqual(maxAttachment);
  expect(item.text).not.toMatch(/sample-value|first|second|private-value|127\.0|example\.org/);
});
