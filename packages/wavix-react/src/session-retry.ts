import type { ReconnectOptions } from "./types";

/** Resolves after `ms`, or as soon as `signal` aborts. */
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

export interface Reconnection<E extends { code: string }> {
  policy: ReconnectOptions | false | undefined;
  /** What dropped the link. */
  cause: E;
  signal: AbortSignal;
  /** Codes a retry cannot fix. */
  final: ReadonlySet<string>;
  /** Shows that an attempt is coming, before each wait. */
  waiting(): void;
  /** One attempt: `undefined` once connected or aborted, else what failed. */
  attempt(): Promise<E | undefined>;
  fail(error: E): void;
}

/** Attempts (2 by default, 500 ms times the attempt apart) until one connects, or fails. */
export async function reconnectWithBackoff<E extends { code: string }>(
  plan: Reconnection<E>,
): Promise<void> {
  const { signal, final } = plan;
  const policy: ReconnectOptions = plan.policy === false ? { attempts: 0 } : (plan.policy ?? {});
  const attempts = policy.attempts ?? 2;
  const delayMs = policy.delayMs ?? 500;
  let last = plan.cause;
  for (let attempt = 1; attempt <= attempts && !final.has(last.code); attempt++) {
    if (signal.aborted) return;
    plan.waiting();
    await sleep(delayMs * attempt, signal);
    if (signal.aborted) return;
    const failed = await plan.attempt();
    if (failed === undefined) return;
    last = failed;
  }
  if (!signal.aborted) plan.fail(last);
}
