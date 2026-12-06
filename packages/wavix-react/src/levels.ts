/**
 * Maps an RMS (0 to 1) to a 0..1 level that reads well on a visualizer: the
 * range from -60 dBFS to -12 dBFS (speech sits around -40 to -20) on a dB scale.
 */
export function normaliseLevel(rms: number): number {
  if (!(rms > 0)) return 0;
  const db = 20 * Math.log10(rms);
  return Math.min(1, Math.max(0, (db + 60) / 48));
}

/**
 * An attack-and-release smoother: a rise is followed at once, a fall slowly,
 * so a bar does not flicker between words. `dtMs` is the time since the last
 * call; `releaseMs` is the time constant of the fall.
 */
export function smooth(previous: number, next: number, dtMs: number, releaseMs = 120): number {
  if (next >= previous) return next;
  const keep = Math.exp(-Math.max(0, dtMs) / releaseMs);
  return next + (previous - next) * keep;
}

/** Levels move in steps this size; a repaint below it is not worth a render. */
export const LEVEL_STEP = 0.01;

export function quantise(level: number): number {
  return Math.round(level / LEVEL_STEP) * LEVEL_STEP;
}
