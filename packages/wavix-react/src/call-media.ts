import { assertBrowserSupport } from "@softistx/wavix-client";
import { asVoiceError, type Contexts, createContexts, microphone, runAll } from "./browser-media";
import type { CallBrowserClientOptions } from "./call-session";
import { type CallErrorCode, type CallMedia, CallSessionError } from "./call-types";
import type { CameraFailure } from "./camera-capture";
import { type ScreenFailure, stopTracks } from "./screen-capture";
import { VoiceSessionError } from "./types";

export const cameraFailure: CameraFailure = (code, message, cause) =>
  new CallSessionError(code, message, { cause });

export const screenFailure: ScreenFailure = (code, message, cause) =>
  new CallSessionError(code, message, { cause });

/** The microphone, the camera and the screen when on, and the two audio contexts, kept across reconnects. */
export class BrowserMedia implements CallMedia {
  #released = false;
  /** The camera stream while the camera is on; it outlives a reconnect. */
  camera: MediaStream | undefined;
  /** The screen capture while it is shared; it outlives a reconnect. */
  screen: MediaStream | undefined;
  stopCamera(): void {
    const stream = this.camera;
    this.camera = undefined;
    stopTracks(stream);
  }
  stopScreen(): void {
    const stream = this.screen;
    this.screen = undefined;
    stopTracks(stream);
  }
  constructor(
    readonly stream: MediaStream,
    readonly contexts: Contexts,
  ) {}
  release(): void {
    if (this.#released) return;
    this.#released = true;
    runAll([
      () => this.stopCamera(),
      () => this.stopScreen(),
      () => {
        for (const track of this.stream.getTracks()) track.stop();
      },
      () => this.contexts.playout.close(),
      () => this.contexts.capture.close(),
    ]);
  }
}

const SHARED_CODES: ReadonlySet<string> = new Set<CallErrorCode>([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
]);

/** Maps what the voice helpers and the client package throw onto the call's error codes. */
export function asCallError(cause: unknown): unknown {
  const mapped = asVoiceError(cause);
  if (mapped instanceof VoiceSessionError && SHARED_CODES.has(mapped.code)) {
    return new CallSessionError(mapped.code as CallErrorCode, mapped.message, { cause });
  }
  return mapped;
}

/** The audio contexts and the microphone of a call that reuses none. */
export async function newMedia(options: CallBrowserClientOptions): Promise<BrowserMedia> {
  // Everything up to the first `await` runs inside the user gesture.
  let contexts: Contexts;
  try {
    assertBrowserSupport();
    contexts = createContexts();
  } catch (cause) {
    throw asCallError(cause);
  }
  try {
    return new BrowserMedia(await microphone(options.audio), contexts);
  } catch (cause) {
    runAll([() => contexts.playout.close(), () => contexts.capture.close()]);
    throw asCallError(cause);
  }
}
