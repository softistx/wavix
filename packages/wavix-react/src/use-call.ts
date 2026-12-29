import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { createCallBrowserClient } from "./call-browser-client";
import { type CallController, createCallController } from "./call-controller";
import type { CallClient, CallOptions, CallSnapshot } from "./call-types";
import { useAudioLevel } from "./use-audio-level";

export interface Call extends CallSnapshot {
  /** Joins the call. Call it from a click: the browser lets audio start only after a gesture. */
  join(): Promise<void>;
  /** Ends the call and releases the microphone. */
  hangUp(): void;
  setMuted(muted: boolean): void;
  toggleMute(): void;
  /** Turns the camera on or off. A failure sets `cameraError`; the call goes on as audio. */
  setCamera(on: boolean): Promise<void>;
  toggleCamera(): Promise<void>;
  /** Pass to `<canvas ref={call.remoteVideoRef} />`: the other person's camera is drawn there. */
  remoteVideoRef: (canvas: HTMLCanvasElement | null) => void;
  /**
   * Shares this person's screen as its own broadcast (`<me>-screen`), beside
   * the microphone and camera. Shows the browser's picker, so call it from a
   * click. Needs `screen` in the credentials and this side in the room
   * (`waiting-peer` or `live`). A failure sets `screenError`; the call goes on.
   */
  startScreenShare(): Promise<void>;
  /** Stops sharing the screen. The microphone, camera and call go on. */
  stopScreenShare(): Promise<void>;
  /** Pass to `<canvas ref={call.remoteScreenRef} />`: the other person's screen is drawn there. */
  remoteScreenRef: (canvas: HTMLCanvasElement | null) => void;
  /** This person's microphone level, 0 to 1, refreshed every animation frame while in the room. */
  localLevel: number;
  /** The other person's voice level, 0 to 1. */
  remoteLevel: number;
}

let shared: CallClient | undefined;
const browserClient = () => {
  shared ??= createCallBrowserClient();
  return shared;
};

const IN_THE_ROOM = new Set(["waiting-peer", "live"]);

/**
 * One one-to-one call: state, mute, levels and hang-up. `getCredentials` is
 * called for every connection attempt (a token is single use) as
 * `getCredentials({ reconnect, previous })`: mint the tokens with
 * `mintCallTokens` on your API, and on a reconnect mint fresh ones for the
 * same call.
 *
 * Ringing, accepting and declining are your application's own signalling:
 * call `join()` on both sides once the call is accepted. The one who joins
 * first sits in `waiting-peer`. When the other person's broadcast goes away
 * the call ends with `endReason: "peer-left"`.
 */
export function useCall(options: CallOptions): Call {
  const [controller] = useState(() => createCallController(options, browserClient));
  const snapshot = useSyncExternalStore(
    controller.subscribe,
    controller.getSnapshot,
    controller.getSnapshot,
  );

  useEffect(() => {
    controller.configure(options);
  });
  useEffect(() => () => controller.release(), [controller]);

  const remoteVideoRef = useCallback(
    (canvas: HTMLCanvasElement | null) => controller.attachRemoteCanvas(canvas),
    [controller],
  );
  const remoteScreenRef = useCallback(
    (canvas: HTMLCanvasElement | null) => controller.attachRemoteScreenCanvas(canvas),
    [controller],
  );
  const reader = useMemo(() => levelReader(controller), [controller]);
  const enabled = IN_THE_ROOM.has(snapshot.state);
  const localLevel = useAudioLevel("mic", { session: reader, enabled });
  const remoteLevel = useAudioLevel("agent", { session: reader, enabled });

  return useMemo(
    () => ({
      ...snapshot,
      join: controller.join,
      hangUp: controller.hangUp,
      setMuted: controller.setMuted,
      toggleMute: controller.toggleMute,
      setCamera: controller.setCamera,
      toggleCamera: controller.toggleCamera,
      remoteVideoRef,
      startScreenShare: controller.startScreenShare,
      stopScreenShare: controller.stopScreenShare,
      remoteScreenRef,
      localLevel,
      remoteLevel,
    }),
    [snapshot, controller, remoteVideoRef, remoteScreenRef, localLevel, remoteLevel],
  );
}

/** `useAudioLevel`'s two sources, read as this call's local and remote sides. */
function levelReader(controller: CallController) {
  return {
    level: (source: "mic" | "agent") => controller.level(source === "mic" ? "local" : "remote"),
  };
}
