import { describe, expect, test } from "bun:test";
import { BrowserMedia } from "../src/room-media";

function track(stopped: string[], name: string, fails = false) {
  return {
    stop() {
      if (fails) throw new Error("this track cannot stop");
      stopped.push(name);
    },
  };
}

describe("room media", () => {
  test("a camera track that throws on stop does not leave the next ones running", () => {
    const stopped: string[] = [];
    const tracks = [track(stopped, "first", true), track(stopped, "second")];
    const media = new BrowserMedia({} as never);
    media.cameraStream = { getTracks: () => tracks } as unknown as MediaStream;
    media.stopCamera();
    expect(stopped).toEqual(["second"]);
    expect(media.cameraStream).toBeUndefined();
  });
});
