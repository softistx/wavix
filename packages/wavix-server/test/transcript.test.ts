import { describe, expect, test } from "bun:test";
import { createFakeTranscriber, transcriptSegmentProblem } from "../src/index";

/** The body the agent's own specs serialize: one shape for both sides. */
const segment = await Bun.file(
  new URL("../../../crates/wavix-proto/fixtures/transcript-segment.json", import.meta.url),
).json();

function post(body: unknown, headers: Record<string, string> = {}): Request {
  return new Request("http://sink.test/segments", {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
}

describe("transcriptSegmentProblem", () => {
  test("accepts what the agent sends", () => {
    expect(transcriptSegmentProblem(segment)).toBeNull();
  });

  test("names the first field that is wrong", () => {
    expect(transcriptSegmentProblem(null)).toBe("the body is not an object");
    expect(transcriptSegmentProblem({ ...segment, speaker: 3 })).toBe("speaker is not a string");
    expect(transcriptSegmentProblem({ ...segment, segment: "1" })).toBe(
      "segment is not an integer",
    );
    expect(transcriptSegmentProblem({ ...segment, endMs: undefined })).toBe(
      "endMs is not an integer",
    );
  });
});

describe("createFakeTranscriber", () => {
  test("keeps a segment once however often it is posted", async () => {
    const sink = createFakeTranscriber();
    expect((await sink.handle(post(segment))).status).toBe(204);
    expect((await sink.handle(post(segment))).status).toBe(204);
    expect(sink.segments).toEqual([segment]);
    expect(sink.posts).toBe(2);
  });

  test("fails first when asked to", async () => {
    const sink = createFakeTranscriber({ failures: 1 });
    expect((await sink.handle(post(segment))).status).toBe(503);
    expect(sink.segments).toEqual([]);
    expect((await sink.handle(post(segment))).status).toBe(204);
    expect(sink.segments).toEqual([segment]);
  });

  test("checks the bearer when one is set", async () => {
    const sink = createFakeTranscriber({ bearer: "test-bearer" });
    expect((await sink.handle(post(segment))).status).toBe(401);
    const ok = await sink.handle(post(segment, { authorization: "Bearer test-bearer" }));
    expect(ok.status).toBe(204);
  });

  test("refuses a bad body and a wrong method", async () => {
    const sink = createFakeTranscriber();
    expect((await sink.handle(post({ ...segment, text: 1 }))).status).toBe(400);
    expect((await sink.handle(new Request("http://sink.test/segments"))).status).toBe(405);
    expect(sink.posts).toBe(0);
  });
});
