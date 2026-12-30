import { type ControllerState, set } from "./controller-state";
import {
  type ReconnectOptions,
  type VoiceError,
  type VoiceErrorCode,
  VoiceSessionError,
} from "./types";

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

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });

/** How a retry reconnects and how it gives up; given by the connection module. */
export interface RetrySteps {
  open(state: ControllerState, signal: AbortSignal, reconnect: boolean): Promise<void>;
  fail(state: ControllerState, error: VoiceError): void;
}

/** Reconnects with a new `getSession({ reconnect: true, previous })`, or fails once the attempts run out. */
export async function retry(
  state: ControllerState,
  cause: VoiceError,
  signal: AbortSignal,
  steps: RetrySteps,
): Promise<void> {
  const policy: ReconnectOptions =
    state.options.reconnect === false ? { attempts: 0 } : (state.options.reconnect ?? {});
  const attempts = policy.attempts ?? 2;
  const delayMs = policy.delayMs ?? 500;
  let last = cause;
  for (let attempt = 1; attempt <= attempts && !FINAL.has(last.code); attempt++) {
    if (signal.aborted) return;
    set(state, {
      state: "connecting",
      reconnects: state.snapshot.reconnects + 1,
      userSpeaking: false,
    });
    await sleep(delayMs * attempt, signal);
    if (signal.aborted) return;
    try {
      await steps.open(state, signal, true);
      return;
    } catch (error) {
      if (signal.aborted) return;
      last = toError(error, "connect-failed");
    }
  }
  if (!signal.aborted) steps.fail(state, last);
}
