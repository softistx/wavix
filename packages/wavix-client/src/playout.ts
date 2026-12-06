/**
 * The jitter buffer's schedule, pure so it can be tested without an audio
 * device: when does the next decoded frame start playing?
 */
export interface PlayoutOptions {
  /** Buffer built before the first frame of a talk spurt plays, in seconds (default 0.06). */
  jitterS?: number;
  /**
   * Audio already queued beyond which a frame is dropped rather than added, in
   * seconds (default 1). It keeps a burst from turning into seconds of delay.
   */
  maxAheadS?: number;
}

export interface PlayoutSlot {
  /** When the frame starts, on the audio clock (seconds). */
  start: number;
  /** True when the buffer ran dry (or just began) and was rebuilt at the jitter target. */
  restarted: boolean;
}

export class Playout {
  readonly #jitter: number;
  readonly #maxAhead: number;
  #next = 0;
  #floor = -1;

  constructor(options: PlayoutOptions = {}) {
    this.#jitter = options.jitterS ?? 0.06;
    this.#maxAhead = options.maxAheadS ?? 1;
  }

  /**
   * Places a frame of `durationS` seconds that is ready at `now` (the audio
   * clock). Frames follow one another with no gap while the buffer holds;
   * a late frame, or the first one after silence, restarts it at `now + jitter`.
   * Returns `undefined` when the buffer is already `maxAheadS` deep.
   */
  schedule(now: number, durationS: number): PlayoutSlot | undefined {
    const restarted = this.#next <= now;
    if (!restarted && this.#next - now > this.#maxAhead) return undefined;
    const start = restarted ? now + this.#jitter : this.#next;
    this.#next = start + durationS;
    return { start, restarted };
  }

  /** Seconds of audio still queued at `now`. */
  queued(now: number): number {
    return Math.max(0, this.#next - now);
  }

  /**
   * The agent cut reply `groupId` off: it and every earlier reply are over.
   * Refuses their late frames from now on and forgets what they had queued.
   * `keepUntil` is when the audio of other replies still scheduled ends (on
   * the audio clock): the next frame is placed after it, never over it.
   */
  interrupt(groupId: number, keepUntil = 0): void {
    this.#floor = Math.max(this.#floor, groupId);
    this.#next = keepUntil;
  }

  /** False for a frame of a reply that was interrupted. */
  accepts(groupId: number): boolean {
    return groupId > this.#floor;
  }

  /** Forgets what is queued (a new reply starts clean). */
  reset(): void {
    this.#next = 0;
  }
}
