/**
 * Thrown when the browser lacks what the audio path needs (WebCodecs
 * `AudioEncoder` / `AudioDecoder`, Web Audio, or a way to capture the
 * microphone). `code` is always `unsupported-browser`.
 */
export class UnsupportedBrowserError extends Error {
  readonly code = "unsupported-browser" as const;
  constructor(message: string) {
    super(message);
    this.name = "UnsupportedBrowserError";
  }
}

/**
 * Checks, before anything is asked of the user, that the browser has the
 * WebCodecs audio classes and Web Audio. Throws {@link UnsupportedBrowserError}
 * naming what is missing.
 */
export function assertBrowserSupport(): void {
  const g = globalThis as Record<string, unknown>;
  const missing = ["AudioEncoder", "AudioDecoder", "AudioData", "EncodedAudioChunk", "AudioContext"]
    .filter((name) => typeof g[name] === "undefined")
    .join(", ");
  if (missing) {
    throw new UnsupportedBrowserError(
      `this browser lacks ${missing} (WebCodecs audio and Web Audio are required)`,
    );
  }
}
