import { describe, expect, test } from "bun:test";
import { brainRequestProblem, createFakeBrain, sseFrame } from "../src/index";

const request = {
  session: "s-1",
  room: "room",
  turn: 1,
  language: "en",
  text: "hello there",
  speaker: "u-ada",
};

function post(body: unknown, headers: Record<string, string> = {}): Request {
  return new Request("http://brain.test/turn", {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
}

describe("createFakeBrain", () => {
  test("echoes what it heard as word deltas, then done", async () => {
    const brain = createFakeBrain();
    const response = await brain.handle(post(request));
    expect(response.headers.get("content-type")).toBe("text/event-stream");
    const text = await response.text();
    expect(text).toContain('event: delta\ndata: {"text":"You "}');
    expect(text).toContain('{"text":"hello "}');
    expect(text.endsWith("event: done\ndata: {}\n\n")).toBe(true);
    expect(brain.requests).toEqual([request]);
  });

  test("records who asked, by which name and what came before", async () => {
    const brain = createFakeBrain();
    const addressed = {
      ...request,
      addressed: "Marvin",
      context: [{ speaker: "u-bob", text: "hi", startMs: 0, endMs: 500 }],
    };
    await (await brain.handle(post(addressed))).text();
    expect(brain.requests).toEqual([addressed]);
  });

  test("replays a scripted reply, per request", async () => {
    const brain = createFakeBrain({ reply: (r) => `Turn ${r.turn}, ok.` });
    const text = await (await brain.handle(post({ ...request, turn: 4 }))).text();
    expect(text).toContain('{"text":"Turn "}');
    expect(text).toContain('{"text":"4, "}');
  });

  test("answers with a code only when it fails", async () => {
    const brain = createFakeBrain({ errorCode: "model-down" });
    const text = await (await brain.handle(post(request))).text();
    expect(text).toBe('event: error\ndata: {"code":"model-down"}\n\n');
  });

  test("checks the bearer when one is set", async () => {
    const brain = createFakeBrain({ bearer: "sekret-value-123" });
    expect((await brain.handle(post(request))).status).toBe(401);
    expect((await brain.handle(post(request, { authorization: "Bearer wrong" }))).status).toBe(401);
    const ok = await brain.handle(post(request, { authorization: "Bearer sekret-value-123" }));
    expect(ok.status).toBe(200);
    await ok.text();
  });

  test("refuses a bad body and a wrong method", async () => {
    const brain = createFakeBrain();
    expect((await brain.handle(post({ ...request, turn: "1" }))).status).toBe(400);
    expect((await brain.handle(new Request("http://brain.test/turn"))).status).toBe(405);
    expect(brain.requests).toEqual([]);
  });

  test("counts an answer the agent cuts off", async () => {
    const brain = createFakeBrain({ reply: "one two three four five", deltaDelayMs: 20 });
    const response = await brain.handle(post(request));
    const reader = (response.body as ReadableStream<Uint8Array>).getReader();
    await reader.read();
    await reader.cancel();
    expect(brain.aborted).toBe(1);
  });
});

describe("brain request check and frames", () => {
  test("names what is wrong", () => {
    expect(brainRequestProblem(request)).toBeNull();
    expect(
      brainRequestProblem({ ...request, interrupted: { turn: 1, heardText: "hi" } }),
    ).toBeNull();
    expect(brainRequestProblem(null)).not.toBeNull();
    expect(brainRequestProblem({ ...request, text: 3 })).toBe("text is not a string");
    expect(brainRequestProblem({ ...request, speaker: undefined })).toBe("speaker is not a string");
    expect(brainRequestProblem({ ...request, addressed: 1 })).toBe("addressed is not a string");
    expect(brainRequestProblem({ ...request, context: [{ speaker: "u-bob" }] })).toBe(
      "context is not a list of { speaker, text, startMs, endMs }",
    );
    expect(brainRequestProblem({ ...request, interrupted: { turn: 1 } })).toBe(
      "interrupted is not { turn, heardText }",
    );
  });

  test("frames the three events", () => {
    expect(sseFrame({ type: "delta", text: 'a "b"\n' })).toBe(
      'event: delta\ndata: {"text":"a \\"b\\"\\n"}\n\n',
    );
    expect(sseFrame({ type: "done" })).toBe("event: done\ndata: {}\n\n");
  });
});
