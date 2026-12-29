import { ScreenShareError, UnsupportedBrowserError } from "@softistx/wavix-client";

/** Builds the error of a call or a room from a screen share's code. */
export type ScreenFailure = (
  code: "screen-denied" | "screen-unavailable",
  message: string,
  cause: unknown,
) => Error;

/** A capture failure as `screen-denied` or `screen-unavailable`; anything else goes to `otherwise`. */
export function captureFailure(
  cause: unknown,
  failure: ScreenFailure,
  otherwise: (cause: unknown) => unknown,
): unknown {
  return cause instanceof ScreenShareError
    ? failure(cause.code, cause.message, cause)
    : otherwise(cause);
}

/** A capture that could not be published: a browser lacking the encoder keeps its own code. */
export function screenEncodeFailure(
  cause: unknown,
  failure: ScreenFailure,
  otherwise: (cause: unknown) => unknown,
): unknown {
  if (cause instanceof UnsupportedBrowserError) return otherwise(cause);
  const message = cause instanceof Error ? cause.message : String(cause);
  return failure("screen-unavailable", `cannot encode the screen: ${message}`, cause);
}

/** Stops every track of a capture, so the browser's sharing indicator goes away. */
export function stopTracks(stream: MediaStream | undefined): void {
  for (const track of stream?.getTracks() ?? []) {
    try {
      track.stop();
    } catch {
      // already stopped
    }
  }
}
