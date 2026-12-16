/** A frame older than this no longer counts as a participant's voice (frames are 20 ms). */
export const VOICE_SILENCE_MS = 120;

/** A broadcast name under an optional root: `""` gives the bare name. */
export function under(root: string, name: string): string {
  return root === "" ? name : `${root}/${name}`;
}

/** Root mean square of the analyser's current time-domain block, 0 to 1. */
export function rms(analyser: AnalyserNode, block: Float32Array<ArrayBuffer>): number {
  analyser.getFloatTimeDomainData(block);
  let sum = 0;
  for (const x of block) sum += x * x;
  return Math.sqrt(sum / block.length);
}

/** Runs each step on its own, so one that throws never skips the ones after it. */
export function attempt(steps: readonly (() => unknown)[]): void {
  for (const step of steps) {
    try {
      const result = step();
      if (result instanceof Promise) result.catch(() => {});
    } catch {
      // already closed, or never opened
    }
  }
}
