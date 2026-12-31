import { assertBrowserSupport, captureScreen } from "@softistx/wavix-client";
import { asVoiceError, type Contexts, createContexts, microphone, runAll } from "./browser-media";
import { type CameraFailure, openCamera } from "./camera-capture";
import type { RoomBrowserClientOptions } from "./room-session";
import {
  type RoomConnectRequest,
  type RoomErrorCode,
  type RoomMedia,
  RoomSessionError,
} from "./room-types";
import { captureFailure, type ScreenFailure, stopTracks } from "./screen-capture";
import { VoiceSessionError } from "./types";

/** The audio contexts, and the microphone once a publish asked for it; kept across reconnects. */
export class BrowserMedia implements RoomMedia {
  #released = false;
  stream: MediaStream | undefined;
  /** The screen capture, kept across reconnects like the microphone. */
  screenStream: MediaStream | undefined;
  /** The camera stream while the camera is on; it outlives a reconnect and is never asked for twice. */
  cameraStream: MediaStream | undefined;
  constructor(readonly contexts: Contexts) {}
  stopScreen(): void {
    const stream = this.screenStream;
    this.screenStream = undefined;
    stopTracks(stream);
  }
  stopCamera(): void {
    const stream = this.cameraStream;
    this.cameraStream = undefined;
    runAll([
      () => {
        for (const track of stream?.getTracks() ?? []) track.stop();
      },
    ]);
  }
  release(): void {
    if (this.#released) return;
    this.#released = true;
    runAll([
      () => this.stopCamera(),
      () => this.stopScreen(),
      () => {
        for (const track of this.stream?.getTracks() ?? []) track.stop();
      },
      () => this.contexts.playout.close(),
      () => this.contexts.capture.close(),
    ]);
  }
}

const SHARED_CODES: ReadonlySet<string> = new Set<RoomErrorCode>([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
  "screen-denied",
  "screen-unavailable",
]);

export const cameraFailure: CameraFailure = (code, message, cause) =>
  new RoomSessionError(code, message, { cause });

export const screenFailure: ScreenFailure = (code, message, cause) =>
  new RoomSessionError(code, message, { cause });

export function asRoomError(cause: unknown): unknown {
  const mapped = asVoiceError(cause);
  if (mapped instanceof VoiceSessionError && SHARED_CODES.has(mapped.code)) {
    return new RoomSessionError(mapped.code as RoomErrorCode, mapped.message, { cause });
  }
  return mapped;
}

/** The media of a room that reuses none; synchronous, so it runs inside the user gesture. */
export function newMedia(): BrowserMedia {
  try {
    assertBrowserSupport();
    return new BrowserMedia(createContexts());
  } catch (cause) {
    throw asRoomError(cause);
  }
}

/** Asks for each device the request wants and `media` does not hold yet. */
export async function acquireDevices(
  media: BrowserMedia,
  request: RoomConnectRequest,
  options: RoomBrowserClientOptions,
): Promise<void> {
  if (request.microphone && !media.stream) media.stream = await microphone(options.audio);
  if (request.camera && !media.cameraStream) {
    media.cameraStream = await openCamera(options.camera, cameraFailure);
  }
  if (request.screen && !media.screenStream) {
    try {
      media.screenStream = await captureScreen({ audio: request.screenAudio });
    } catch (cause) {
      throw captureFailure(cause, screenFailure, asRoomError);
    }
  }
}

/** What a failed connect leaves lit: nothing a later retry would not use. */
export function discardAfterFailure(
  media: BrowserMedia,
  request: RoomConnectRequest,
  aborted: boolean,
  cause: unknown,
): void {
  // A new microphone is the connection's to stop on failure; reused media belongs to the controller.
  const ownsMedia = !request.reuse;
  // A leave that came while a prompt was open must not leave what it returned lit.
  if (ownsMedia || aborted) media.release();
  else if (request.screen) media.stopScreen();
  // A refused camera is not kept lit; one a dropped relay interrupted waits for the retry.
  if (!ownsMedia && request.camera && cause instanceof RoomSessionError) {
    if (cause.code !== "connect-failed" && cause.code !== "connection-lost") media.stopCamera();
  }
  if (!ownsMedia && request.microphone && media.stream && cause instanceof Error) {
    // Keep the contexts; a refused publish must not keep the microphone lit.
    for (const track of media.stream.getTracks()) track.stop();
    media.stream = undefined;
  }
}
