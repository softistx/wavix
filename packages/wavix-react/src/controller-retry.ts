import { type ControllerState, set } from "./controller-state";
import { reconnectWithBackoff } from "./session-retry";
import { type VoiceError, type VoiceErrorCode, VoiceSessionError } from "./types";

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<VoiceErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
]);

export function toError(cause: unknown, fallback: VoiceErrorCode): VoiceError {
  if (cause instanceof VoiceSessionError) return { code: cause.code, message: cause.message };
  const message = cause instanceof Error ? cause.message : String(cause);
  return { code: fallback, message };
}

/** How a retry reconnects and how it gives up; given by the connection module. */
export interface RetrySteps {
  open(state: ControllerState, signal: AbortSignal, reconnect: boolean): Promise<void>;
  fail(state: ControllerState, error: VoiceError): void;
}

/** Reconnects with a new `getSession({ reconnect: true, previous })`, or fails once the attempts run out. */
export function retry(
  state: ControllerState,
  cause: VoiceError,
  signal: AbortSignal,
  steps: RetrySteps,
): Promise<void> {
  return reconnectWithBackoff<VoiceError>({
    policy: state.options.reconnect,
    cause,
    signal,
    final: FINAL,
    waiting: () =>
      set(state, {
        state: "connecting",
        reconnects: state.snapshot.reconnects + 1,
        userSpeaking: false,
      }),
    attempt: async () => {
      try {
        await steps.open(state, signal, true);
      } catch (error) {
        if (!signal.aborted) return toError(error, "connect-failed");
      }
      return undefined;
    },
    fail: (error) => steps.fail(state, error),
  });
}
