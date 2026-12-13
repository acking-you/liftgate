import { expect, test } from "bun:test";
import { evidence, maxAttachment } from "../src/lib/assistant/evidence";
import {
  activeMemories,
  empty,
  newTopic,
  putTopic,
  topicOf,
  type Memory,
} from "../src/lib/assistant/workspace";

test("Disabled and out-of-scope notes stay out of the next harness request", () => {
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
  expect(activeMemories(data).map((item) => item.text)).toEqual(["here", "global"]);
  const next = putTopic(data, newTopic());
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
