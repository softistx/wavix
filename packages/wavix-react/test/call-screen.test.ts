import { describe, expect, test } from "bun:test";
import { createCallController } from "../src/call-controller";
import { type CallOptions, CallSessionError } from "../src/call-types";
import { callCredentials, FakeCallClient, tick } from "./call-fake";

function setup(extra: Partial<CallOptions> = {}, screen: string | undefined = "u-a-screen") {
  const client = new FakeCallClient();
  const options: CallOptions = {
    getCredentials: async () => ({ ...callCredentials(1), ...(screen ? { screen } : {}) }),
    client,
    reconnect: { attempts: 2, delayMs: 1 },
    ...extra,
  };
  const controller = createCallController(options, () => client);
  return { client, controller };
}

describe("screen sharing in a call", () => {
  test("starts and stops, the call going on", async () => {
    const { client, controller } = setup({ screenAudio: true });
    await controller.join();
    const started = controller.startScreenShare();
    // The picker opened inside the caller's own turn, so within the click.
    expect(client.last.screenCalls).toEqual([{ on: true, audio: true }]);
    await started;
    expect(controller.getSnapshot()).toMatchObject({ state: "waiting-peer", sharing: true });
    await controller.stopScreenShare();
    expect(controller.getSnapshot()).toMatchObject({ sharing: false, screenError: undefined });
    expect(client.last.closed).toBe(false);
  });

  test("before joining it does nothing", async () => {
    const { controller } = setup();
    await controller.startScreenShare();
    expect(controller.getSnapshot()).toMatchObject({ sharing: false, screenError: undefined });
  });

  test("without `screen` in the credentials it is a screen error", async () => {
    const reported: string[] = [];
    const { client, controller } = setup({ onScreenError: (e) => reported.push(e.code) }, "");
    await controller.join();
    await controller.startScreenShare();
    expect(client.last.screenCalls).toEqual([]);
    expect(controller.getSnapshot()).toMatchObject({
      state: "waiting-peer",
      sharing: false,
      screenError: { code: "screen-unavailable" },
    });
    expect(reported).toEqual(["screen-unavailable"]);
  });

  test("a refused picker is a screen error; the next share clears it", async () => {
    const { client, controller } = setup();
    await controller.join();
    client.last.screenFailure = new CallSessionError("screen-denied", "refused");
    await controller.startScreenShare();
    expect(controller.getSnapshot()).toMatchObject({
      state: "waiting-peer",
      sharing: false,
      screenError: { code: "screen-denied" },
      error: undefined,
    });
    await controller.startScreenShare();
    expect(controller.getSnapshot()).toMatchObject({ sharing: true, screenError: undefined });
  });

  test("the browser's stop sharing ends it without an error, a failure with one", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.startScreenShare();
    client.last.handlers.onScreenEnded?.();
    expect(controller.getSnapshot()).toMatchObject({ sharing: false, screenError: undefined });
    await controller.startScreenShare();
    client.last.handlers.onScreenEnded?.({ code: "screen-unavailable", message: "encoder" });
    expect(controller.getSnapshot()).toMatchObject({
      sharing: false,
      screenError: { code: "screen-unavailable" },
    });
  });

  test("the share and the remote screen canvas survive a reconnect", async () => {
    const { client, controller } = setup();
    const canvas = {} as HTMLCanvasElement;
    controller.attachRemoteScreenCanvas(canvas);
    await controller.join();
    client.last.handlers.onPeerScreen?.(true);
    await controller.startScreenShare();
    expect(controller.getSnapshot().remoteScreen).toBe(true);
    client.last.drop(new Error("gone"));
    expect(controller.getSnapshot()).toMatchObject({ remoteScreen: false });
    await tick(10);
    expect(client.connections).toHaveLength(2);
    expect(client.last.screenCanvas).toBe(canvas);
    expect(controller.getSnapshot()).toMatchObject({ sharing: true });
  });

  test("stopped while reconnecting, it does not come back", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.startScreenShare();
    client.last.drop(new Error("gone"));
    await controller.stopScreenShare();
    await tick(10);
    expect(client.connections).toHaveLength(2);
    expect(client.last.sharing).toBe(false);
    expect(controller.getSnapshot()).toMatchObject({ sharing: false });
  });

  test("stopped while the picker is open, nothing is reported", async () => {
    const { client, controller } = setup();
    await controller.join();
    let close: () => void = () => {};
    client.last.picker = new Promise((resolve) => {
      close = resolve;
    });
    client.last.screenFailure = new CallSessionError("screen-denied", "refused");
    const started = controller.startScreenShare();
    await controller.stopScreenShare();
    close();
    await started;
    expect(controller.getSnapshot()).toMatchObject({ sharing: false, screenError: undefined });
  });

  test("hanging up ends the share", async () => {
    const { client, controller } = setup();
    await controller.join();
    await controller.startScreenShare();
    controller.hangUp();
    expect(controller.getSnapshot()).toMatchObject({ state: "ended", sharing: false });
    expect(client.medias[0]?.screen).toBe(false);
  });
});
