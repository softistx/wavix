import { describe, expect, test } from "bun:test";
import { createCallController, PEER_LEFT_GRACE_MS } from "../src/call-controller";
import { type CallOptions, CallSessionError } from "../src/call-types";
import { callCredentials, FakeCallClient, tick } from "./call-fake";

function setup(extra: Partial<CallOptions> = {}) {
  const client = new FakeCallClient();
  const requests: { reconnect: boolean; previous: unknown }[] = [];
  const options: CallOptions = {
    getCredentials: async (request) => {
      requests.push(request);
      return callCredentials(requests.length);
    },
    client,
    reconnect: { attempts: 2, delayMs: 1 },
    ...extra,
  };
  const controller = createCallController(options, () => client);
  return { client, controller, requests };
}

describe("state transitions", () => {
  test("idle, connecting, waiting-peer, live, ended", async () => {
    const { client, controller } = setup();
    const seen: string[] = [];
    controller.subscribe(() => seen.push(controller.getSnapshot().state));
    expect(controller.getSnapshot().state).toBe("idle");
    await controller.join();
    expect(controller.getSnapshot().state).toBe("waiting-peer");
    expect(controller.getSnapshot().transport?.transport).toBe("webtransport");
    client.last.peerJoins();
    expect(controller.getSnapshot().state).toBe("live");
    controller.hangUp();
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "hung-up" });
    expect(seen).toEqual(["connecting", "waiting-peer", "live", "ended"]);
    expect(client.last.closed).toBe(true);
    expect(client.medias[0]?.released).toBe(true);
  });

  test("a peer who joined while the connection was opening makes it live at once", async () => {
    const { client, controller } = setup();
    client.onConnect = (connection) => connection.peerJoins();
    await controller.join();
    expect(controller.getSnapshot().state).toBe("live");
  });

  test("stays connecting until the connection is ready", async () => {
    const { client, controller } = setup();
    let release: () => void = () => {};
    client.gate = new Promise((resolve) => {
      release = resolve;
    });
    const joined = controller.join();
    await tick();
    expect(controller.getSnapshot().state).toBe("connecting");
    release();
    await joined;
    expect(controller.getSnapshot().state).toBe("waiting-peer");
  });

  test("join while active does nothing; join after ended opens a fresh call", async () => {
    const { client, controller, requests } = setup();
    await controller.join();
    await controller.join();
    expect(requests).toHaveLength(1);
    controller.hangUp();
    await controller.join();
    expect(requests).toHaveLength(2);
    expect(requests[1]?.reconnect).toBe(false);
    expect(client.connections).toHaveLength(2);
  });

  test("hangUp while idle or after the call ended does nothing", () => {
    const { controller } = setup();
    controller.hangUp();
    expect(controller.getSnapshot().state).toBe("idle");
  });

  test("hangUp while connecting aborts the attempt and releases what it made", async () => {
    const { client, controller } = setup();
    let release: () => void = () => {};
    client.gate = new Promise((resolve) => {
      release = resolve;
    });
    const joined = controller.join();
    await tick();
    controller.hangUp();
    release();
    await joined;
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "hung-up" });
    expect(client.last.closed).toBe(true);
    expect(client.medias.every((m) => m.released)).toBe(true);
  });
});

describe("peer-left", () => {
  test("ends the call with peer-left and releases the microphone", async () => {
    const { client, controller } = setup();
    let ended: string | undefined;
    controller.configure({
      getCredentials: async () => callCredentials(1),
      client,
      onEnded: (reason) => {
        ended = reason;
      },
    });
    await controller.join();
    client.last.peerJoins();
    client.last.peerLeaves();
    await tick(PEER_LEFT_GRACE_MS + 30);
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "peer-left" });
    expect(ended).toBe("peer-left");
    expect(client.medias[0]?.released).toBe(true);
  });

  test("a link drop right after peer-left reconnects instead of ending the call", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.peerJoins();
    client.last.peerLeaves();
    client.last.drop(new Error("network down"));
    await tick(30);
    expect(client.connections).toHaveLength(2);
    expect(controller.getSnapshot().state).toBe("waiting-peer");
  });

  test("a clean close right after peer-left keeps its reason", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.peerJoins();
    client.last.peerLeaves();
    client.last.drop(null);
    await tick();
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "peer-left" });
  });

  test("a clean close alone ends the call as closed", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.drop(null);
    await tick();
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", endReason: "closed" });
  });
});

describe("reconnect", () => {
  test("asks getCredentials again with reconnect and the previous credentials, keeping the microphone", async () => {
    const { client, controller, requests } = setup();
    await controller.join();
    client.last.peerJoins();
    const first = client.last;
    first.drop(new Error("network down"));
    expect(controller.getSnapshot().state).toBe("reconnecting");
    await tick(30);
    expect(requests).toHaveLength(2);
    expect(requests[1]).toMatchObject({ reconnect: true, previous: callCredentials(1) });
    expect(client.connections[1]?.credentials.token).toEqual(callCredentials(2).token);
    expect(first.keptMedia).toBe(true);
    expect(client.reused[1]).toBe(client.medias[0]);
    expect(client.medias).toHaveLength(1);
    expect(controller.getSnapshot()).toMatchObject({ state: "waiting-peer", reconnects: 1 });
    client.last.peerJoins();
    expect(controller.getSnapshot().state).toBe("live");
  });

  test("fails with connection-lost once the attempts run out, and releases the microphone", async () => {
    const { client, controller } = setup();
    let error: string | undefined;
    controller.configure({
      getCredentials: async () => callCredentials(1),
      client,
      reconnect: { attempts: 2, delayMs: 1 },
      onError: (e) => {
        error = e.code;
      },
    });
    await controller.join();
    client.failures = [new Error("no route"), new Error("no route")];
    client.last.drop(new Error("network down"));
    await tick(60);
    expect(controller.getSnapshot()).toMatchObject({
      state: "error",
      error: { code: "connect-failed" },
    });
    expect(error).toBe("connect-failed");
    expect(client.medias[0]?.released).toBe(true);
  });

  test("reconnect: false fails at once", async () => {
    const { client, controller } = setup({ reconnect: false });
    await controller.join();
    client.last.drop(new Error("network down"));
    await tick(5);
    expect(controller.getSnapshot()).toMatchObject({
      state: "error",
      error: { code: "connection-lost" },
    });
  });

  test("hangUp while reconnecting stops the retries", async () => {
    const { client, controller } = setup({ reconnect: { attempts: 2, delayMs: 20 } });
    await controller.join();
    client.last.drop(new Error("network down"));
    expect(controller.getSnapshot().state).toBe("reconnecting");
    controller.hangUp();
    await tick(80);
    expect(client.connections).toHaveLength(1);
    expect(controller.getSnapshot().state).toBe("ended");
    expect(client.medias[0]?.released).toBe(true);
  });
});

describe("errors", () => {
  test("getCredentials failing is get-credentials-failed", async () => {
    const { controller } = setup({
      getCredentials: async () => {
        throw new Error("401");
      },
    });
    await controller.join();
    expect(controller.getSnapshot()).toMatchObject({
      state: "error",
      error: { code: "get-credentials-failed", message: "401" },
    });
  });

  test("a coded error from the client keeps its code and is not retried when final", async () => {
    const { client, controller } = setup();
    client.failures = [new CallSessionError("mic-denied", "refused")];
    await controller.join();
    expect(controller.getSnapshot().error).toEqual({ code: "mic-denied", message: "refused" });
    expect(client.connections).toHaveLength(0);
  });

  test("the peer never joining is peer-timeout, not retried", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.timeout();
    expect(controller.getSnapshot()).toMatchObject({
      state: "error",
      error: { code: "peer-timeout" },
    });
    await tick(30);
    expect(client.connections).toHaveLength(1);
  });

  test("a join after an error starts clean", async () => {
    const { client, controller } = setup();
    client.failures = [new Error("no route")];
    await controller.join();
    expect(controller.getSnapshot().state).toBe("error");
    await controller.join();
    expect(controller.getSnapshot()).toMatchObject({ state: "waiting-peer", error: undefined });
  });
});

describe("mute and levels", () => {
  test("mute applies to the connection, and survives a reconnect", async () => {
    const { client, controller } = setup();
    await controller.join();
    controller.toggleMute();
    expect(controller.getSnapshot().muted).toBe(true);
    expect(client.last.muted).toBe(true);
    client.last.drop(new Error("down"));
    await tick(30);
    expect(client.last.muted).toBe(true);
    controller.setMuted(false);
    expect(client.last.muted).toBe(false);
    expect(controller.getSnapshot().muted).toBe(false);
  });

  test("levels are normalised and 0 when not connected", async () => {
    const { client, controller } = setup();
    expect(controller.level("local")).toBe(0);
    await controller.join();
    client.last.local = 0.1;
    client.last.remote = 0.004;
    expect(controller.level("local")).toBeGreaterThan(0.5);
    expect(controller.level("remote")).toBeLessThan(0.5);
    expect(controller.level("remote")).toBeGreaterThan(0);
    controller.hangUp();
    expect(controller.level("local")).toBe(0);
  });
});

describe("release", () => {
  test("an unmount releases the microphone and returns to idle", async () => {
    const { client, controller } = setup();
    await controller.join();
    controller.release();
    expect(controller.getSnapshot().state).toBe("idle");
    expect(client.last.closed).toBe(true);
    expect(client.medias[0]?.released).toBe(true);
  });
});

describe("camera", () => {
  test("toggleCamera turns it on and off and exposes the preview", async () => {
    const { client, controller } = setup();
    await controller.join();
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: false, localPreview: undefined });
    await controller.toggleCamera();
    expect(controller.getSnapshot().cameraOn).toBe(true);
    expect(controller.getSnapshot().localPreview).toBe(client.last.preview);
    await controller.toggleCamera();
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: false, localPreview: undefined });
    expect(client.last.cameraCalls).toEqual([true, false]);
  });

  test("video: true starts the camera once the call is joined", async () => {
    const { client, controller } = setup({ video: true });
    await controller.join();
    await tick();
    expect(client.last.cameraCalls).toEqual([true]);
    expect(controller.getSnapshot().cameraOn).toBe(true);
  });

  test("a refused camera sets cameraError and never ends the call", async () => {
    const seen: string[] = [];
    const { client, controller } = setup({ onCameraError: (e) => seen.push(e.code) });
    await controller.join();
    client.last.cameraFailure = new CallSessionError("camera-denied", "refused");
    await controller.toggleCamera();
    expect(controller.getSnapshot()).toMatchObject({
      state: "waiting-peer",
      cameraOn: false,
      error: undefined,
      cameraError: { code: "camera-denied" },
    });
    expect(seen).toEqual(["camera-denied"]);
    await controller.toggleCamera();
    expect(controller.getSnapshot()).toMatchObject({ cameraOn: true, cameraError: undefined });
  });

  test("the camera stopping on its own is reported and the call goes on", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setCamera(true);
    client.last.cameraStops(new Error("device lost"));
    expect(controller.getSnapshot()).toMatchObject({
      state: "waiting-peer",
      cameraOn: false,
      cameraError: { code: "camera-unavailable" },
    });
  });

  test("remoteCamera follows the peer and resets at the end; the canvas is attached", async () => {
    const { client, controller } = setup();
    const canvas = {} as HTMLCanvasElement;
    controller.attachRemoteCanvas(canvas);
    await controller.join();
    expect(client.last.canvas).toBe(canvas);
    client.last.peerJoins();
    client.last.peerCamera(true);
    expect(controller.getSnapshot().remoteCamera).toBe(true);
    client.last.peerCamera(false);
    expect(controller.getSnapshot().remoteCamera).toBe(false);
    client.last.peerCamera(true);
    controller.hangUp();
    expect(controller.getSnapshot()).toMatchObject({ remoteCamera: false, cameraOn: false });
  });

  test("a camera that was on comes back after a reconnect", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.setCamera(true);
    client.last.drop(new Error("lost"));
    await tick(30);
    expect(client.connections.length).toBe(2);
    expect(client.last.cameraCalls).toEqual([true]);
    expect(controller.getSnapshot().cameraOn).toBe(true);
  });
});
