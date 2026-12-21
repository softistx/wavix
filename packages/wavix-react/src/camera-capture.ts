import { UnsupportedBrowserError } from "@softistx/wavix-client";

/** Builds the error a client throws for a camera failure, with its own code type. */
export type CameraFailure = (
  code: "camera-denied" | "camera-unavailable",
  message: string,
  cause?: unknown,
) => Error;

/**
 * Asks the browser for the camera (default: 1280x720 ideal, 24 fps, front
 * camera). Shows the permission prompt, so call it from a click. Throws what
 * `fail` makes of a refusal (`camera-denied`) or of anything else
 * (`camera-unavailable`).
 */
export async function openCamera(
  constraints: MediaTrackConstraints | undefined,
  fail: CameraFailure,
): Promise<MediaStream> {
  if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
    throw fail("camera-unavailable", "this browser has no camera access");
  }
  try {
    return await navigator.mediaDevices.getUserMedia({
      video: {
        width: { ideal: 1280 },
        height: { ideal: 720 },
        frameRate: { ideal: 24 },
        facingMode: "user",
        ...constraints,
      },
    });
  } catch (cause) {
    const name = cause instanceof DOMException ? cause.name : "";
    const denied = name === "NotAllowedError" || name === "SecurityError";
    throw fail(
      denied ? "camera-denied" : "camera-unavailable",
      denied ? "camera permission was refused" : `no usable camera (${name || "unknown"})`,
      cause,
    );
  }
}

/** What the encoder's refusal to start a camera becomes: always `camera-unavailable`. */
export function encodeFailure(cause: unknown, fail: CameraFailure): Error {
  if (cause instanceof UnsupportedBrowserError) {
    return fail("camera-unavailable", cause.message, cause);
  }
  const reason = cause instanceof Error ? cause.message : String(cause);
  return fail("camera-unavailable", `cannot encode the camera: ${reason}`, cause);
}

/** The camera's video only, for a self-view `<video muted autoPlay playsInline>`. */
export function previewOf(stream: MediaStream | undefined): MediaStream | undefined {
  return stream ? new MediaStream(stream.getVideoTracks()) : undefined;
}
