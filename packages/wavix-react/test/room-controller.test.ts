import { describe, expect, test } from "bun:test";
import { createRoomController } from "../src/room-controller";
import { type RoomOptions, type RoomRequest, RoomSessionError } from "../src/room-types";
import { FakeRoomClient, roomCredentials } from "./room-fake";

const tick = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function setup(extra: Partial<RoomOptions> = {}) {
  const client = new FakeRoomClient();
  const requests: RoomRequest[] = [];
  const options: RoomOptions = {
    getCredentials: async (request) => {
      requests.push(request);
      return roomCredentials(
        requests.length,
        request.publish ? "u-me" : undefined,
        request.screen ? "u-me-screen" : undefined,
      );
    },
    client,
    reconnect: { attempts: 2, delayMs: 1 },
    ...extra,
  };
  const controller = createRoomController(options, () => client);
  return { client, controller, requests };
}

describe("joining and leaving", () => {
  test("idle, connecting, live, ended; leaving releases the media", async () => {
    const { client, controller } = setup();
    const seen: string[] = [];
    controller.subscribe(() => seen.push(controller.getSnapshot().state));
    await controller.join();
    expect(controller.getSnapshot()).toMatchObject({ state: "live", publishing: false });
    expect(client.requests[0]?.publish).toBe(false);
    controller.leave();
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "left" });
    expect(seen).toEqual(["connecting", "live", "ended"]);
    expect(client.medias[0]?.released).toBe(true);
  });

  test("a failing getCredentials is an error", async () => {
    const errors: string[] = [];
    const { controller } = setup({
      getCredentials: async () => {
        throw new Error("no");
      },
      onError: (e) => errors.push(e.code),
    });
    await controller.join();
    expect(controller.getSnapshot()).toMatchObject({ state: "error" });
    expect(errors).toEqual(["get-credentials-failed"]);
  });
});

describe("subscriptions", () => {
  test("are applied once connected and remembered", async () => {
    const { client, controller } = setup();
    controller.setSubscriptions(["u-a", "u-b", "u-a"]);
    expect(controller.getSnapshot().subscriptions).toEqual(["u-a", "u-b"]);
    await controller.join();
    expect(client.last.subscriptions).toEqual(["u-a", "u-b"]);
    controller.setSubscriptions(["u-b"]);
    expect(client.last.subscriptions).toEqual(["u-b"]);
  });

  test("peers and cameras follow the connection's reports", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.handlers.onPeerJoined("u-a");
    client.last.handlers.onPeerJoined("u-b");
    client.last.handlers.onPeerCamera("u-a", true);
    expect(controller.getSnapshot()).toMatchObject({ peers: ["u-a", "u-b"], cameras: ["u-a"] });
    client.last.handlers.onPeerLeft("u-a");
    expect(controller.getSnapshot()).toMatchObject({ peers: ["u-b"], cameras: [] });
  });

  test("a failed subscription is kept by name and the room goes on", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.handlers.onSubscribeError("u-x", { code: "room-full", message: "full" });
    expect(controller.getSnapshot().state).toBe("live");
    expect(controller.getSnapshot().subscribeErrors["u-x"]?.code).toBe("room-full");
  });
});

describe("levels", () => {
  test("are normalised and read from the connection", async () => {
    const { client, controller } = setup();
    expect(controller.levels().size).toBe(0);
    await controller.join();
    client.last.voices.set("u-a", 0.2);
    client.last.speaker = "u-a";
    client.last.local = 0.1;
    expect(controller.levels().get("u-a")).toBeGreaterThan(0.2);
    expect(controller.localLevel()).toBeGreaterThan(0);
    expect(controller.activeSpeaker()).toBe("u-a");
  });
});

describe("publishing", () => {
  test("starting asks for a publish token, reconnects, and keeps the media and the subscriptions", async () => {
    const { client, controller, requests } = setup();
    controller.setSubscriptions(["u-a"]);
    await controller.join();
    const first = client.last;
    await controller.setPublishing(true);
    expect(requests.map((r) => r.publish)).toEqual([false, true]);
    expect(first.closed).toBe(true);
    expect(first.keptMedia).toBe(true);
    expect(client.requests[1]?.reuse).toBe(client.medias[0]);
    expect(client.last.subscriptions).toEqual(["u-a"]);
    expect(controller.getSnapshot()).toMatchObject({ state: "live", publishing: true });
  });

  test("a refused microphone is a publish error and the room goes back to listening", async () => {
    const reported: string[] = [];
    const { client, controller, requests } = setup({
      onPublishError: (e) => reported.push(e.code),
    });
    await controller.join();
    client.failures = [new RoomSessionError("mic-denied", "refused")];
    await controller.setPublishing(true);
    expect(controller.getSnapshot()).toMatchObject({
      state: "live",
      publishing: false,
      publishError: { code: "mic-denied" },
    });
    expect(reported).toEqual(["mic-denied"]);
    expect(requests.map((r) => r.publish)).toEqual([false, false]);
  });

  test("stopping needs no new token", async () => {
    const { controller, requests } = setup();
    await controller.join();
    await controller.setPublishing(true);
    await controller.setPublishing(false);
    expect(controller.getSnapshot().publishing).toBe(false);
    expect(requests).toHaveLength(2);
  });

  test("publishing while not in the room does nothing", async () => {
    const { controller, requests } = setup();
    await controller.setPublishing(true);
    expect(requests).toHaveLength(0);
  });
});

describe("reconnecting", () => {
  test("a drop reconnects with fresh credentials and restores publishing and canvases", async () => {
    const { client, controller, requests } = setup();
    const canvas = {} as HTMLCanvasElement;
    controller.attachCanvas("u-a", canvas);
    controller.setSubscriptions(["u-a"]);
    await controller.join();
    await controller.setPublishing(true);
    client.last.drop(new Error("lost"));
    await tick(30);
    expect(controller.getSnapshot()).toMatchObject({
      state: "live",
      reconnects: 1,
      publishing: true,
    });
    expect(requests.at(-1)).toMatchObject({ reconnect: true, publish: true });
    expect(client.last.subscriptions).toEqual(["u-a"]);
    expect(client.last.canvases.get("u-a")).toBe(canvas);
  });

  test("attempts running out is connection-lost", async () => {
    const { client, controller } = setup({ reconnect: { attempts: 1, delayMs: 1 } });
    await controller.join();
    client.failures = [new Error("down"), new Error("down")];
    client.last.drop(new Error("lost"));
    await tick(30);
    expect(controller.getSnapshot()).toMatchObject({
      state: "error",
      error: { code: "connect-failed" },
    });
  });

  test("a clean close ends the session", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.drop(null);
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "closed" });
  });
});

describe("mute and release", () => {
  test("mute is remembered across the connection", async () => {
    const { client, controller } = setup();
    controller.setMuted(true);
    await controller.join();
    expect(client.last.muted).toBe(true);
    controller.toggleMute();
    expect(client.last.muted).toBe(false);
  });

  test("release returns to idle and frees the media", async () => {
    const { client, controller } = setup();
    await controller.join();
    controller.release();
    expect(controller.getSnapshot().state).toBe("idle");
    expect(client.medias[0]?.released).toBe(true);
  });
});

describe("screen sharing", () => {
  test("starting reconnects with a screen grant, keeping the subscriptions", async () => {
    const { client, controller, requests } = setup();
    controller.setSubscriptions(["u-a"]);
    await controller.join();
    const first = client.last;
    await controller.setScreenShare(true);
    expect(requests.map((r) => r.screen)).toEqual([false, true]);
    expect(first.closed).toBe(true);
    expect(client.last.subscriptions).toEqual(["u-a"]);
    expect(client.last.sharing).toBe(true);
    expect(controller.getSnapshot()).toMatchObject({ state: "live", sharing: true });
  });

  test("a second share on a connection with a grant needs no new token", async () => {
    const { client, controller, requests } = setup();
    await controller.join();
    await controller.setScreenShare(true);
    await controller.setScreenShare(false);
    expect(requests.length).toBe(2);
    expect(client.last.screenCalls).toEqual([false]);
    expect(controller.getSnapshot().sharing).toBe(false);
  });

  test("a refused picker is a screen error and the room goes back to listening", async () => {
    const reported: string[] = [];
    const { client, controller } = setup({ onScreenError: (e) => reported.push(e.code) });
    await controller.join();
    client.failures = [new RoomSessionError("screen-denied", "refused")];
    await controller.setScreenShare(true);
    expect(controller.getSnapshot()).toMatchObject({
      state: "live",
      sharing: false,
      screenError: { code: "screen-denied" },
    });
    expect(reported).toEqual(["screen-denied"]);
  });

  test("a browser end of share clears the state", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setScreenShare(true);
    client.last.handlers.onScreenEnded();
    expect(controller.getSnapshot()).toMatchObject({ sharing: false, screenError: undefined });
  });

  test("remote screens are listed apart from peers and cameras", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.handlers.onPeerJoined("u-a");
    client.last.handlers.onPeerScreen("u-a", true);
    expect(controller.getSnapshot()).toMatchObject({
      peers: ["u-a"],
      cameras: [],
      screens: ["u-a"],
    });
    client.last.handlers.onPeerScreen("u-a", false);
    expect(controller.getSnapshot().screens).toEqual([]);
  });
});

describe("camera", () => {
  test("joining asks for no camera; starting reconnects with a publish grant, camera only", async () => {
    const { client, controller, requests } = setup();
    await controller.join();
    expect(client.requests[0]).toMatchObject({ camera: false, microphone: false });
    await controller.setCamera(true);
    expect(requests.map((r) => [r.publish, r.camera])).toEqual([
      [false, false],
      [true, true],
    ]);
    expect(client.requests[1]).toMatchObject({ publish: true, microphone: false, camera: true });
    expect(controller.getSnapshot()).toMatchObject({
      state: "live",
      cameraOn: true,
      publishing: false,
    });
    expect(controller.getSnapshot().localPreview).toBe(client.last.preview);
  });

  test("a connection with a grant starts and stops the camera without a new token", async () => {
    const { client, controller, requests } = setup();
    await controller.join();
    await controller.setPublishing(true);
    const before = requests.length;
    await controller.setCamera(true);
    expect(requests.length).toBe(before);
    expect(client.last.cameraCalls).toEqual([true]);
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: true, publishing: true });
    await controller.setCamera(false);
    expect(client.last.cameraCalls).toEqual([true, false]);
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: false, localPreview: undefined });
    expect(controller.getSnapshot().publishing).toBe(true);
  });

  test("the camera and the screen share stop independently", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setScreenShare(true);
    await controller.setCamera(true);
    expect(controller.getSnapshot()).toMatchObject({ sharing: true, cameraOn: true });
    await controller.setCamera(false);
    expect(controller.getSnapshot()).toMatchObject({ sharing: true, cameraOn: false });
    expect(client.requests.at(-1)).toMatchObject({ screen: true });
  });

  test("a refusal is a camera error and the room goes back to listening", async () => {
    const reported: string[] = [];
    const { client, controller } = setup({ onCameraError: (e) => reported.push(e.code) });
    await controller.join();
    client.failures = [new RoomSessionError("camera-denied", "refused")];
    await controller.setCamera(true);
    expect(controller.getSnapshot()).toMatchObject({
      state: "live",
      cameraOn: false,
      cameraError: { code: "camera-denied" },
    });
    expect(reported).toEqual(["camera-denied"]);
    await controller.setCamera(true);
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: true, cameraError: undefined });
  });

  test("a camera the browser ended is reported and cleared", async () => {
    const reported: string[] = [];
    const { client, controller } = setup({ onCameraError: (e) => reported.push(e.code) });
    await controller.join();
    await controller.setCamera(true);
    client.last.handlers.onCameraEnded?.({ code: "camera-unavailable", message: "gone" });
    expect(controller.getSnapshot()).toMatchObject({
      cameraOn: false,
      localPreview: undefined,
      cameraError: { code: "camera-unavailable" },
    });
    expect(reported).toEqual(["camera-unavailable"]);
  });

  test("a dropped connection brings the camera back", async () => {
    const { client, controller, requests } = setup();
    await controller.join();
    await controller.setCamera(true);
    client.last.drop(new Error("lost"));
    await tick(30);
    expect(controller.getSnapshot()).toMatchObject({ state: "live", cameraOn: true });
    expect(client.requests.at(-1)).toMatchObject({ camera: true, publish: true });
    expect(requests.at(-1)).toMatchObject({ reconnect: true, camera: true });
  });

  test("the camera survives the reconnect a microphone start or stop triggers", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setCamera(true);
    await controller.setPublishing(true);
    expect(client.requests.at(-1)).toMatchObject({ camera: true, microphone: true });
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: true, publishing: true });
    await controller.setPublishing(false);
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: true, publishing: false });
  });

  test("credentials with no grant stop the camera on a reconnect and report it", async () => {
    const reported: string[] = [];
    let allow = true;
    const client = new FakeRoomClient();
    const controller = createRoomController(
      {
        getCredentials: async () => roomCredentials(1, allow ? "u-me" : undefined),
        client,
        reconnect: { attempts: 2, delayMs: 1 },
        onCameraError: (e) => reported.push(e.code),
      },
      () => client,
    );
    await controller.join();
    await controller.setCamera(true);
    allow = false;
    client.last.drop(new Error("lost"));
    await tick(30);
    expect(controller.getSnapshot()).toMatchObject({ state: "live", cameraOn: false });
    expect(reported).toEqual(["publish-refused"]);
    expect(client.requests.at(-1)).toMatchObject({ camera: false, publish: false });
  });

  test("an unmount (release) stops the camera and frees its media", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setCamera(true);
    controller.release();
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: false, localPreview: undefined });
    expect(client.medias.every((m) => m.released)).toBe(true);
  });

  test("leaving releases the media and clears the camera", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setCamera(true);
    controller.leave();
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: false, localPreview: undefined });
    expect(client.medias.every((m) => m.released)).toBe(true);
  });
});
