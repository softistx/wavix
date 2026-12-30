import { SAMPLE_RATE, UnsupportedBrowserError } from "@softistx/wavix-client";
import { VoiceSessionError } from "./types";

/** RMS of the latest time-domain block of `analyser`. */
export function rms(analyser: AnalyserNode, block: Float32Array<ArrayBuffer>): number {
  analyser.getFloatTimeDomainData(block);
  let sum = 0;
  for (const x of block) sum += x * x;
  return Math.sqrt(sum / block.length);
}

/** Asks for the microphone; throws a `VoiceSessionError` coded `mic-denied` or `mic-unavailable`. */
export async function microphone(
  constraints: MediaTrackConstraints | undefined,
): Promise<MediaStream> {
  if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
    throw new VoiceSessionError("mic-unavailable", "this browser has no microphone access");
  }
  try {
    return await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1, ...constraints },
    });
  } catch (cause) {
    const name = cause instanceof DOMException ? cause.name : "";
    const denied = name === "NotAllowedError" || name === "SecurityError";
    throw new VoiceSessionError(
      denied ? "mic-denied" : "mic-unavailable",
      denied ? "microphone permission was refused" : `no usable microphone (${name || "unknown"})`,
      { cause },
    );
  }
}

/** The two audio contexts of a session, made together inside the user gesture. */
export interface Contexts {
  /** 48 kHz output for the agent's voice. */
  playout: AudioContext;
  /** Default-rate context for the level meter and the worklet capture fallback. */
  capture: AudioContext;
}

/** Runs each step on its own, so one that throws never skips the ones after it. */
export function runAll(steps: readonly (() => unknown)[]): void {
  for (const step of steps) {
    try {
      const result = step();
      if (result instanceof Promise) result.catch(() => {});
    } catch {
      // already closed, or never opened
    }
  }
}

/**
 * Creates and resumes the audio contexts synchronously. `connect` calls it
 * before its first `await`, while the click that started the session still
 * counts as a user gesture (Safari, and Chromium's autoplay policy, need it).
 */
export function createContexts(): Contexts {
  const playout = new AudioContext({ sampleRate: SAMPLE_RATE, latencyHint: "interactive" });
  let capture: AudioContext;
  try {
    capture = new AudioContext({ latencyHint: "interactive" });
  } catch (cause) {
    runAll([() => playout.close()]);
    throw cause;
  }
  for (const context of [playout, capture]) context.resume().catch(() => {});
  return { playout, capture };
}

/** Maps what the client package throws onto the hook's error codes. */
export function asVoiceError(cause: unknown): unknown {
  if (cause instanceof UnsupportedBrowserError) {
    return new VoiceSessionError("unsupported-browser", cause.message, { cause });
  }
  return cause;
}

export function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
