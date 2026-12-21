import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createRoomBrowserClient } from "./room-browser-client";
import { createRoomController } from "./room-controller";
import type { RoomClient, RoomOptions, RoomSnapshot } from "./room-types";

export interface Room extends RoomSnapshot {
  /** Joins the room, listening. Call it from a click: the browser lets audio start only after a gesture. */
  join(): Promise<void>;
  /** Leaves the room and releases the audio. */
  leave(): void;
  /** Makes the played set exactly `names` (at most 64 at once by default). */
  setSubscriptions(names: readonly string[]): void;
  /**
   * Starts or stops publishing. Starting asks `getCredentials({ publish: true })`
   * for a fresh token and the microphone, then reconnects; call it from a click.
   */
  setPublishing(on: boolean): Promise<void>;
  /**
   * Starts sharing this person's screen as its own broadcast (`<me>-screen`),
   * beside the camera and microphone. Shows the browser's picker, so call it
   * from a click. When the current token has no screen grant it reconnects with
   * `getCredentials({ screen: true })`. A failure sets `screenError`.
   */
  startScreenShare(): Promise<void>;
  /** Stops sharing the screen. The microphone and the room go on. */
  stopScreenShare(): Promise<void>;
  /**
   * Starts publishing this side's camera on the same broadcast as the
   * microphone (`<me>`), with or without the microphone, beside a screen
   * share. The browser's camera prompt comes now, never at `join()`, so call
   * it from a click. When the current token has no publish grant it
   * reconnects with `getCredentials({ publish: true, camera: true })`. A
   * refusal, a missing camera or a camera the browser ended sets
   * `cameraError`; audio and the call go on. The camera survives reconnects
   * and stops when new credentials no longer allow publishing, on `leave()`
   * and on unmount.
   */
  startCamera(): Promise<void>;
  /** Stops the camera; the microphone, the screen share and the room go on. */
  stopCamera(): Promise<void>;
  /** `startCamera()` or `stopCamera()`. */
  setCamera(on: boolean): Promise<void>;
  toggleCamera(): Promise<void>;
  setMuted(muted: boolean): void;
  toggleMute(): void;
  /** A ref callback for the `<canvas>` that shows `name`'s camera. Stable per name. */
  videoRef(name: string): (canvas: HTMLCanvasElement | null) => void;
  /**
   * A ref callback for the `<canvas>` that shows `name`'s shared screen
   * (subscribe to `screenName(name)` first). Stable per name.
   */
  screenRef(name: string): (canvas: HTMLCanvasElement | null) => void;
  /** This side's microphone level, 0 to 1, refreshed every animation frame while publishing. */
  localLevel: number;
  /** Each played voice's level, 0 to 1, refreshed every animation frame while in the room. */
  levels: ReadonlyMap<string, number>;
  /** Who holds the floor now (with hysteresis), or `undefined` for a quiet room. */
  activeSpeaker: string | undefined;
}

let shared: RoomClient | undefined;
const browserClient = () => {
  shared ??= createRoomBrowserClient();
  return shared;
};

const EMPTY: ReadonlyMap<string, number> = new Map();

/**
 * One room with many listeners: its participants, their levels, the active
 * speaker, and publishing that can be turned on and off. `getCredentials` is
 * called for every connection attempt as `getCredentials({ publish, reconnect,
 * previous })`: mint the tokens with `mintRoomTokens` on your API, with
 * `publish` as asked.
 *
 * Levels refresh once per animation frame while in the room, and the hook
 * re-renders only when the set of levels or the speaker changed noticeably.
 */
export function useRoom(options: RoomOptions): Room {
  const [controller] = useState(() => createRoomController(options, browserClient));
  const snapshot = useSyncExternalStore(
    controller.subscribe,
    controller.getSnapshot,
    controller.getSnapshot,
  );

  useEffect(() => {
    controller.configure(options);
  });
  useEffect(() => () => controller.release(), [controller]);

  const refs = useRef(new Map<string, (canvas: HTMLCanvasElement | null) => void>());
  const videoRef = useCallback(
    (name: string) => {
      let ref = refs.current.get(name);
      if (!ref) {
        ref = (canvas) => controller.attachCanvas(name, canvas);
        refs.current.set(name, ref);
      }
      return ref;
    },
    [controller],
  );

  const screenRefs = useRef(new Map<string, (canvas: HTMLCanvasElement | null) => void>());
  const screenRef = useCallback(
    (name: string) => {
      let ref = screenRefs.current.get(name);
      if (!ref) {
        ref = (canvas) => controller.attachScreenCanvas(name, canvas);
        screenRefs.current.set(name, ref);
      }
      return ref;
    },
    [controller],
  );

  const enabled = snapshot.state === "live";
  const [meters, setMeters] = useState<{
    local: number;
    levels: ReadonlyMap<string, number>;
    speaker: string | undefined;
  }>({ local: 0, levels: EMPTY, speaker: undefined });
  useEffect(() => {
    if (!enabled) {
      setMeters({ local: 0, levels: EMPTY, speaker: undefined });
      return;
    }
    let frame = 0;
    const tick = () => {
      const local = Math.round(controller.localLevel() * 100) / 100;
      const levels = controller.levels();
      for (const [name, level] of levels) levels.set(name, Math.round(level * 100) / 100);
      const speaker = controller.activeSpeaker();
      setMeters((now) =>
        sameMeters(now, local, levels, speaker) ? now : { local, levels, speaker },
      );
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [controller, enabled]);

  return useMemo(
    () => ({
      ...snapshot,
      join: controller.join,
      leave: controller.leave,
      setSubscriptions: controller.setSubscriptions,
      setPublishing: controller.setPublishing,
      startScreenShare: () => controller.setScreenShare(true),
      stopScreenShare: () => controller.setScreenShare(false),
      startCamera: () => controller.setCamera(true),
      stopCamera: () => controller.setCamera(false),
      setCamera: controller.setCamera,
      toggleCamera: controller.toggleCamera,
      setMuted: controller.setMuted,
      toggleMute: controller.toggleMute,
      videoRef,
      screenRef,
      localLevel: meters.local,
      levels: meters.levels,
      activeSpeaker: meters.speaker,
    }),
    [snapshot, controller, videoRef, screenRef, meters],
  );
}

function sameMeters(
  now: { local: number; levels: ReadonlyMap<string, number>; speaker: string | undefined },
  local: number,
  levels: ReadonlyMap<string, number>,
  speaker: string | undefined,
): boolean {
  if (now.local !== local || now.speaker !== speaker || now.levels.size !== levels.size)
    return false;
  for (const [name, level] of levels) if (now.levels.get(name) !== level) return false;
  return true;
}
