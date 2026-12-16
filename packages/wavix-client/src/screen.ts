import { type CameraOptions, CameraPublisher } from "./camera";
import type { LocalBroadcast } from "./local";
import { UnsupportedBrowserError } from "./support";

/** The suffix of a participant's screen broadcast: `u-bob` shares as `u-bob-screen`. */
export const SCREEN_SUFFIX = "-screen";

/** The screen broadcast of the participant whose camera broadcast is `name`. */
export function screenName(name: string): string {
  return `${name}${SCREEN_SUFFIX}`;
}

/** The participant a screen broadcast belongs to, or `undefined` when `name` is not a screen. */
export function screenOwner(name: string): string | undefined {
  return name.length > SCREEN_SUFFIX.length && name.endsWith(SCREEN_SUFFIX)
    ? name.slice(0, -SCREEN_SUFFIX.length)
    : undefined;
}

/** The largest picture sent: full HD, so text stays sharp. */
export const SCREEN_MAX_WIDTH = 1920;
export const SCREEN_MAX_HEIGHT = 1080;
/**
 * Frames per second sent by default: the light profile for large rooms, enough
 * for slides and text. A higher rate is an explicit option (`fps`, optionally
 * with `minFps` to adapt between the two).
 */
export const SCREEN_FPS = 5;
/** The ceiling of the encoder, in bit/s: slides use a fraction of it (see the large-rooms guide). */
export const SCREEN_BITRATE = 800_000;
/** A longer group than the camera's: a sharp key frame of a still page is big. */
export const SCREEN_KEY_FRAME_INTERVAL_MS = 4000;

export type ScreenShareErrorCode = "screen-denied" | "screen-unavailable";

/**
 * `getDisplayMedia` failed. `screen-denied`: the user dismissed the picker or
 * refused. `screen-unavailable`: nothing could be captured (no surface, a
 * policy block). A browser with no `getDisplayMedia` throws
 * `UnsupportedBrowserError` instead.
 */
export class ScreenShareError extends Error {
  readonly code: ScreenShareErrorCode;
  constructor(code: ScreenShareErrorCode, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "ScreenShareError";
    this.code = code;
  }
}

export interface ScreenCaptureOptions {
  /** Also capture the tab's or the system's audio (default false). Not every surface offers it. */
  audio?: boolean;
  /** Frames per second asked of the browser (default {@link SCREEN_FPS}). */
  fps?: number;
}

/**
 * Asks the browser for a screen, a window or a tab (`getDisplayMedia`) with the
 * track's `contentHint` set to `"detail"`, so a browser that scales or drops
 * frames favours sharpness over smoothness. Call it from a click.
 *
 * The caller owns the stream and stops its tracks.
 */
export async function captureScreen(options: ScreenCaptureOptions = {}): Promise<MediaStream> {
  const media = (globalThis as { navigator?: Navigator }).navigator?.mediaDevices;
  if (typeof media?.getDisplayMedia !== "function") {
    throw new UnsupportedBrowserError("this browser cannot share a screen (no getDisplayMedia)");
  }
  const fps = options.fps ?? SCREEN_FPS;
  let stream: MediaStream;
  try {
    stream = await media.getDisplayMedia({
      video: {
        width: { max: SCREEN_MAX_WIDTH },
        height: { max: SCREEN_MAX_HEIGHT },
        frameRate: { ideal: fps, max: fps },
      },
      audio: options.audio ? { echoCancellation: false, noiseSuppression: false } : false,
    });
  } catch (cause) {
    const name = (cause as { name?: unknown } | null)?.name;
    const denied = name === "NotAllowedError" || name === "AbortError" || name === "SecurityError";
    throw new ScreenShareError(
      denied ? "screen-denied" : "screen-unavailable",
      denied ? "the screen share was refused or dismissed" : "no screen could be captured",
      { cause },
    );
  }
  for (const track of stream.getVideoTracks()) track.contentHint = "detail";
  return stream;
}

export type ScreenOptions = CameraOptions;

/**
 * Publishes a screen capture as the broadcast's `video` track. The same
 * encoder as the camera, tuned for text: up to 1920 x 1080 at 5 fps, about
 * 0.8 Mbit/s at most and one key frame every 4 s. Any option overrides a
 * default; `fps: 15, minFps: 5` adapts the rate to how much the picture moves.
 */
export function publishScreen(
  local: LocalBroadcast,
  stream: MediaStream,
  options: ScreenOptions = {},
): Promise<CameraPublisher> {
  for (const track of stream.getVideoTracks()) track.contentHint = "detail";
  return CameraPublisher.start(local, stream, {
    maxWidth: SCREEN_MAX_WIDTH,
    maxHeight: SCREEN_MAX_HEIGHT,
    fps: SCREEN_FPS,
    bitrate: SCREEN_BITRATE,
    keyFrameIntervalMs: SCREEN_KEY_FRAME_INTERVAL_MS,
    ...options,
  });
}
