import { expect, test } from "bun:test";
import { chatEvents, chatRequestBody } from "../src/lib/chat/wire";
import { chatGatewayOf, onChatGateway, retainConversations, sendChatMessage } from "../src/lib/chat/store";
import { chatCompletionsUrls, probeBody, probeEvents, probePath, splitSseFrames } from "../src/lib/probe-sse";
import { dismissProbe, probeRunFor, startProbe } from "../src/lib/probes";
import type { ChatMessage, Conversation } from "../src/types/chat";

const target = { instance: null, model: "m", effort: "high" };

function conversation(id: string, updatedAt: number, turns: number): Conversation {
  const messages: ChatMessage[] = [];
  for (let i = 0; i < turns; i += 1) {
    messages.push({ id: `${id}-u${i}`, role: "user", text: `q${i}`, createdAt: i });
    messages.push({ id: `${id}-a${i}`, role: "assistant", text: `a${i}`, createdAt: i, status: "done" });
  }
  return { id, gateway: "http://gw-a", title: id, createdAt: 0, updatedAt, target, messages, dropped: 0 };
}

test("retention keeps the newest conversations and messages, never starting on a reply", () => {
  const list = [conversation("old", 1, 2), conversation("mid", 2, 2), conversation("new", 3, 6)];
  const { kept, evicted } = retainConversations(list, { maxConversations: 2, maxMessages: 5 }, new Set());
  expect(kept.map((c) => c.id)).toEqual(["new", "mid"]);
  expect(evicted).toEqual(["old"]);
  const newest = kept[0]!;
  // 12 messages cut to 5 would start on a reply, so the reply goes too.
  expect(newest.messages.map((m) => m.text)).toEqual(["q4", "a4", "q5", "a5"]);
  expect(newest.dropped).toBe(8);

  // A conversation streaming a reply is never evicted.
  const streaming = retainConversations(list, { maxConversations: 1, maxMessages: 50 }, new Set(["old"]));
  expect(streaming.kept.map((c) => c.id)).toEqual(["new", "old"]);
});

test("a chat turn is a stateless streamed Responses request", () => {
  const body = chatRequestBody({
    target,
    sessionId: "s",
    system: " Be brief. ",
    turns: [
      { role: "user", text: "look", images: [{ dataUrl: "data:image/png;base64,AA==" }] },
      { role: "assistant", text: "a cat", images: [] },
      { role: "user", text: "", images: [{ dataUrl: "data:image/png;base64,BB==" }] },
    ],
  });
  expect(body).toEqual({
    model: "m",
    stream: true,
    store: false,
    instructions: "Be brief.",
    reasoning: { effort: "high", summary: "auto" },
    input: [
      {
        role: "user",
        content: [
          { type: "input_image", image_url: "data:image/png;base64,AA==" },
          { type: "input_text", text: "look" },
        ],
      },
      { role: "assistant", content: [{ type: "output_text", text: "a cat" }] },
      { role: "user", content: [{ type: "input_image", image_url: "data:image/png;base64,BB==" }] },
    ],
  });

  const frame = (data: unknown) => ({ event: "", data: JSON.stringify(data) });
  const web = chatRequestBody({ target: { ...target, search: true }, sessionId: "s", system: "", turns: [] });
  expect(web.tools).toEqual([{ type: "web_search" }]);
  expect(web.include).toEqual(["web_search_call.action.sources"]);
  const url = "https://example.org/docs";
  const output = [
    { type: "web_search_call", action: { sources: [{ url }, { url: "javascript:void(0)" }] } },
    { content: [{ annotations: [{ type: "url_citation", url }, { type: "url_citation", url: "bad" }] }] },
  ];
  expect(chatEvents(frame({ type: "response.completed", response: { output } }))).toEqual([
    { kind: "web", sources: [url] },
    { kind: "done" },
  ]);
  expect(chatEvents(frame({ type: "response.output_text.delta", delta: "hi" }))).toEqual([{ kind: "text", delta: "hi" }]);
  expect(
    chatEvents(frame({ type: "response.completed", response: { usage: { input_tokens: 9, output_tokens: 2 } } })),
  ).toEqual([{ kind: "usage", usage: { input: 9, output: 2 } }, { kind: "done" }]);
  // An incomplete reply is not a finished one: it keeps its usage and says why it stopped.
  expect(
    chatEvents(
      frame({
        type: "response.incomplete",
        response: { usage: { input_tokens: 9, output_tokens: 64 }, incomplete_details: { reason: "max_output_tokens" } },
      }),
    ),
  ).toEqual([{ kind: "usage", usage: { input: 9, output: 64 } }, { kind: "incomplete", reason: "max_output_tokens" }]);
  expect(chatEvents(frame({ type: "response.failed", response: { error: { message: "nope" } } }))).toEqual([
    { kind: "error", message: "nope" },
  ]);
});

test("a pinned Chat Completions probe uses the advertised client URL and follows its Responses task", () => {
  const spec = {
    providerId: "codebuddy", protocol: "openai_chat_completions", model: "m", prompt: "hi", passthrough: true,
  } as const;
  const origin = "https://gateway.test";
  expect(chatCompletionsUrls(origin)).toEqual({ baseUrl: origin + "/v1", endpoint: origin + "/v1/chat/completions" });
  const urls = chatCompletionsUrls(origin, spec.providerId, spec.passthrough);
  expect(urls.baseUrl).toBe(origin + "/p/codebuddy@passthrough/v1");
  expect(urls.endpoint).toBe(urls.baseUrl + "/chat/completions");
  expect(origin + probePath(spec)).toBe(urls.endpoint);
  const turn = { model: "m", messages: [{ role: "user", content: "hi" }], stream: true };
  expect(probeBody(spec)).toEqual({ ...turn, max_completion_tokens: 1024 });
  const url = "data:image/png;base64,AA==";
  expect(probeBody({ ...spec, imageUrls: [url] }).messages).toEqual([
    { role: "user", content: [{ type: "image_url", image_url: { url } }, { type: "text", text: "hi" }] },
  ]);
  const responses = { ...spec, protocol: "openai_responses" } as const;
  const messages = { ...spec, protocol: "anthropic_messages" } as const;
  expect(probePath(responses)).toBe("/p/codebuddy/v1/responses");
  expect(probeBody(responses)).toEqual({ model: "m", input: "hi", stream: true });
  expect(probePath(messages)).toBe("/p/codebuddy/v1/messages");
  expect(probeBody(messages)).toEqual({ ...turn, max_tokens: 1024 });

  const events = (stream: string) => splitSseFrames(stream).frames.flatMap((frame) => probeEvents(spec.protocol, frame));
  expect(events(
    'data: {"id":"chatcmpl-abc","choices":[{"delta":{"role":"assistant","content":""}}]}\n\n' +
    'data: {"id":"chatcmpl-abc","choices":[{"delta":{"content":"你好"}}]}\n\n' +
    'data: {"choices":[{"delta":{},"finish_reason":"length"}]}\n\n' +
    'data: {"choices":[],"usage":{"total_tokens":22}}\n\n',
  )).toEqual([
    { kind: "task", taskId: "resp_abc" },
    { kind: "text", delta: "你好" },
    { kind: "incomplete", reason: "length" },
  ]);
  expect(events("data: [DONE]\n\n")).toEqual([{ kind: "done" }]);
  expect(events('data: {"error":{"message":"interrupted"}}\n\n')).toEqual([{ kind: "error", message: "interrupted" }]);
});

test("chat history and screenshot probes stay with their gateway", async () => {
  const sent: string[] = [];
  const client = (origin: string) =>
    ({
      demo: false,
      origin,
      streamProbe: async (_request: unknown, _signal: AbortSignal, onEvent: (event: { kind: "done" }) => void) => {
        await Promise.resolve();
        onEvent({ kind: "done" });
      },
      streamChat: async (_request: unknown, _signal: AbortSignal, onEvent: (event: { kind: "done" }) => void) => {
        sent.push(origin);
        onEvent({ kind: "done" });
      },
    }) as never;
  const a = client("http://gw-a/");
  const id = sendChatMessage(a, null, { text: "hi", images: [] }, target);
  await Promise.resolve();
  expect(chatGatewayOf(a)).toBe("http://gw-a");
  expect(() => sendChatMessage(client("http://gw-b"), id, { text: "more", images: [] }, target)).toThrow();
  expect(sent).toEqual(["http://gw-a/"]);
  expect(onChatGateway(conversation("c", 1, 1), a)).toBe(true);

  const b = client("http://gw-b");
  const probe = startProbe(a, {
    providerId: "same",
    model: "m",
    protocol: "openai_chat_completions",
    prompt: "hi",
    imageUrls: ["data:image/png;base64,AA=="],
  });
  expect(probeRunFor(a, probe)?.status).toBe("running");
  expect(probeRunFor(b, probe)).toBeUndefined();
  await Promise.resolve();
  const result = probeRunFor(a, probe);
  expect(result?.status).toBe("done");
  expect(result?.imageCount).toBe(1);
  expect(result?.spec).not.toHaveProperty("imageUrls");
  expect(probeRunFor(b, probe)).toBeUndefined();
  dismissProbe(probe);
});
