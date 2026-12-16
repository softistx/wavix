export interface ActiveSpeakerOptions {
  /** A level at or under this is silence (an RMS, 0 to 1). Default 0.02. */
  threshold?: number;
  /** The speaker keeps the floor this long after it falls silent, in ms. Default 800. */
  holdMs?: number;
  /** A challenger takes the floor only above the speaker's level times this. Default 1.5. */
  switchRatio?: number;
}

/**
 * Picks who is speaking from the levels of a room, with hysteresis so the
 * answer does not flicker between two people talking at once. Pure: feed it the
 * levels and the time.
 */
export class ActiveSpeaker {
  readonly #threshold: number;
  readonly #holdMs: number;
  readonly #ratio: number;
  #current: string | undefined;
  #lastLoudAt = Number.NEGATIVE_INFINITY;

  constructor(options: ActiveSpeakerOptions = {}) {
    this.#threshold = options.threshold ?? 0.02;
    this.#holdMs = options.holdMs ?? 800;
    this.#ratio = options.switchRatio ?? 1.5;
  }

  /** The name now holding the floor, or `undefined` for a quiet room. */
  update(levels: ReadonlyMap<string, number>, now: number): string | undefined {
    let loudest: string | undefined;
    let loudestLevel = this.#threshold;
    for (const [name, level] of levels) {
      if (level > loudestLevel) {
        loudest = name;
        loudestLevel = level;
      }
    }
    const current = this.#current;
    const currentLevel = current === undefined ? 0 : (levels.get(current) ?? 0);
    if (current !== undefined && currentLevel > this.#threshold) this.#lastLoudAt = now;
    if (loudest === undefined) {
      if (current !== undefined && now - this.#lastLoudAt > this.#holdMs) this.#current = undefined;
      return this.#current;
    }
    if (current === undefined || loudest === current) {
      this.#current = loudest;
      this.#lastLoudAt = now;
    } else if (currentLevel <= this.#threshold && now - this.#lastLoudAt > this.#holdMs) {
      this.#current = loudest;
      this.#lastLoudAt = now;
    } else if (currentLevel > this.#threshold && loudestLevel > currentLevel * this.#ratio) {
      this.#current = loudest;
      this.#lastLoudAt = now;
    }
    return this.#current;
  }

  /** Forgets the speaker, e.g. when its participant leaves. */
  reset(): void {
    this.#current = undefined;
    this.#lastLoudAt = Number.NEGATIVE_INFINITY;
  }
}
