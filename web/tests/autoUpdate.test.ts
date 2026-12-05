import { expect, test } from "bun:test";
import { INTERVAL_PRESETS, TARGET_HARNESS, intervalChoices } from "../src/lib/autoUpdate";

test("the interval menu offers the CLI presets and keeps a custom current value", () => {
  expect(intervalChoices(30)).toEqual([...INTERVAL_PRESETS]);
  expect(intervalChoices(45)).toEqual([5, 15, 30, 45, 60, 120, 360, 720, 1440]);
  // Out of range or fractional values are not offered.
  expect(intervalChoices(2)).toEqual([...INTERVAL_PRESETS]);
  expect(intervalChoices(90.5)).toEqual([...INTERVAL_PRESETS]);
});

test("each harness target shows under its harness", () => {
  expect(TARGET_HARNESS.claude).toBe("claude-code");
  expect(TARGET_HARNESS.liftgate).toBeUndefined();
});
