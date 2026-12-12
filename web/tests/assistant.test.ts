import { expect, test } from "bun:test";
import { evidence, maxAttachment } from "../src/lib/assistant/evidence";
import {
  activeMemories,
  buildPrompt,
  historyPage,
  empty,
  newTopic,
  putTopic,
  topicOf,
  type Memory,
  type Turn,
} from "../src/lib/assistant/workspace";

test("private attachments and out-of-scope notes stay out of the next harness request", () => {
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
  const message = JSON.parse(buildPrompt(activeMemories(data), "next", current, topic.turns.length));
  expect(message).toEqual({
    earlierTurnsAvailableViaHistory: 3,
    preferences: ["here", "global"],
    user: "next",
    evidence: current,
  });
  // A requested history page includes earlier client text without replaying private attachments.
  const history = JSON.stringify(historyPage(topic, null, 0));
  expect(history).toContain("codex");
  expect(history).toContain("omp");
  expect(history).not.toContain("old artifact");
  expect(JSON.stringify(historyPage(topic, 1, 0))).not.toContain("old artifact");
  const next = putTopic(data, newTopic());
  expect(JSON.stringify(historyPage(topicOf(next), null, 0))).not.toContain("codex");
  expect(activeMemories(next).map((item) => item.text)).toEqual(["global"]);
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
