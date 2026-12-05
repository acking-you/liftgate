import { expect, test } from "bun:test";
import type { GatewayClient } from "../src/lib/api";
import { probeEvents, splitSseFrames } from "../src/lib/probe-sse";
import { applyProbeEvent, latestProbe, probeRuns, startProbe, stopProbe } from "../src/lib/probes";
import type { ProbeEvent, ProbeSpec } from "../src/types/telemetry";

const spec: ProbeSpec = { providerId: "agy-2", model: "gemini-4-carbon-high", protocol: "openai_responses", prompt: "hi" };

test("SSE frames split across reads come out whole, once", () => {
  const first = splitSseFrames('event: response.created\ndata: {"type":"response.created"');
  expect(first.frames).toEqual([]);
  const second = splitSseFrames(`${first.rest},"response":{"id":"resp_1"}}\r\n\r\ndata: [DONE]\n\ndata: {"partial"`);
  expect(second.frames).toEqual([
    { event: "response.created", data: '{"type":"response.created","response":{"id":"resp_1"}}' },
    { event: "message", data: "[DONE]" },
  ]);
  expect(second.rest).toBe('data: {"partial"');
});

test("a CRLF split between two reads still ends one line, not a frame", () => {
  const first = splitSseFrames("event: response.output_text.delta\r");
  expect(first.frames).toEqual([]);
  const second = splitSseFrames(`${first.rest}\ndata: {"delta":"Hi"}\r\n\r\n`);
  expect(second.frames).toEqual([{ event: "response.output_text.delta", data: '{"delta":"Hi"}' }]);
  expect(second.rest).toBe("");
});

test("a Responses stream names its task, streams text and reasoning, then ends", () => {
  const events = (data: object): ProbeEvent[] =>
    probeEvents("openai_responses", { event: "message", data: JSON.stringify(data) });
  expect(events({ type: "response.created", response: { id: "resp_1" } })).toEqual([{ kind: "task", taskId: "resp_1" }]);
  expect(events({ type: "response.output_text.delta", delta: "Hi" })).toEqual([{ kind: "text", delta: "Hi" }]);
  expect(events({ type: "response.reasoning_summary_text.delta", delta: "思考" })).toEqual([{ kind: "thinking", chars: 2 }]);
  expect(events({ type: "response.output_item.added" })).toEqual([]);
  expect(events({ type: "response.completed" })).toEqual([{ kind: "done" }]);
  expect(events({ type: "response.failed", response: { error: { message: "rate limited" } } })).toEqual([
    { kind: "error", message: "rate limited" },
  ]);
  expect(probeEvents("openai_responses", { event: "message", data: "not json" })).toEqual([]);
});

test("a Messages stream names its task, streams text and thinking, then ends", () => {
  const events = (data: object): ProbeEvent[] =>
    probeEvents("anthropic_messages", { event: "message", data: JSON.stringify(data) });
  expect(events({ type: "message_start", message: { id: "msg_1" } })).toEqual([{ kind: "task", taskId: "msg_1" }]);
  expect(events({ type: "content_block_delta", delta: { type: "text_delta", text: "Hi" } })).toEqual([
    { kind: "text", delta: "Hi" },
  ]);
  expect(events({ type: "content_block_delta", delta: { type: "thinking_delta", thinking: "hmm" } })).toEqual([
    { kind: "thinking", chars: 3 },
  ]);
  expect(events({ type: "message_stop" })).toEqual([{ kind: "done" }]);
  expect(events({ type: "error", error: { message: "overloaded" } })).toEqual([{ kind: "error", message: "overloaded" }]);
});

test("a run takes its events in order and none after it ends", () => {
  let run = { ...startRunShape(), status: "running" as const };
  run = applyProbeEvent(run, { kind: "task", taskId: "resp_1" }, 10);
  run = applyProbeEvent(run, { kind: "thinking", chars: 5 }, 20);
  run = applyProbeEvent(run, { kind: "text", delta: "Hi" }, 30);
  run = applyProbeEvent(run, { kind: "done" }, 40);
  const after = applyProbeEvent(run, { kind: "text", delta: " again" }, 50);
  expect(after).toBe(run);
  expect([run.taskId, run.firstTokenAt, run.text, run.status, run.finishedAt]).toEqual(["resp_1", 20, "Hi", "done", 40]);
  // Characters are counted as they stream, also those clipping drops later.
  expect(applyProbeEvent({ ...startRunShape() }, { kind: "text", delta: "héllo 👋" }, 1).chars).toBe(7);
});

/** A client that streams whatever the test hands it. */
function fakeClient(script: (signal: AbortSignal, emit: (event: ProbeEvent) => void) => Promise<void>): GatewayClient {
  return { streamProbe: (_spec: ProbeSpec, signal: AbortSignal, onEvent: (event: ProbeEvent) => void) => script(signal, onEvent) } as unknown as GatewayClient;
}

test("probes keep running in the store until they end, fail or are stopped", async () => {
  const done = startProbe(
    fakeClient(async (_signal, emit) => {
      emit({ kind: "task", taskId: "resp_done" });
      emit({ kind: "text", delta: "Hello" });
      emit({ kind: "done" });
    }),
    spec,
  );
  const failed = startProbe(
    fakeClient(() => Promise.reject(new Error("HTTP 502"))),
    { ...spec, model: "claude-opus-5-5-high" },
  );
  const stopped = startProbe(
    fakeClient(
      (signal) =>
        new Promise((_resolve, reject) => signal.addEventListener("abort", () => reject(new Error("aborted")))),
    ),
    { ...spec, model: "gemini-4-neon-high" },
  );
  stopProbe(stopped);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const byId = new Map(probeRuns().map((run) => [run.id, run]));
  expect([byId.get(done)?.status, byId.get(done)?.text, byId.get(done)?.taskId]).toEqual(["done", "Hello", "resp_done"]);
  expect([byId.get(failed)?.status, byId.get(failed)?.error]).toEqual(["failed", "HTTP 502"]);
  expect(byId.get(stopped)?.status).toBe("cancelled");
  expect(latestProbe(probeRuns(), "agy-2", "gemini-4-carbon-high")?.id).toBe(done);
  expect(latestProbe(probeRuns(), "agy-2")?.id).toBe(stopped);
});

function startRunShape() {
  return {
    id: "run",
    spec,
    status: "running" as const,
    startedAt: 0,
    firstTokenAt: null,
    finishedAt: null,
    taskId: null,
    text: "",
    clipped: false,
    chars: 0,
    thinkingChars: 0,
    error: null,
  };
}
