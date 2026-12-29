import { RemoteParticipant } from "./participant";
import type { Session } from "./session";
import { attempt } from "./util";

/** Wait before subscribing again, so a relay that answers blind never spins. */
const RESUBSCRIBE_MS = 250;

export interface PeerScreenOptions {
  session: Pick<Session, "subscribe">;
  /** The peer's screen broadcast, root included. */
  path: string;
  playoutContext: AudioContext;
  /** The peer's screen went on or off. */
  onScreen?: ((on: boolean) => void) | undefined;
  /** The screen's decoder or playout failed. The call goes on. */
  onError?: ((error: Error) => void) | undefined;
}

/**
 * Watches the other person's screen broadcast for as long as the call lasts:
 * draws it on the canvas while their catalog lists a picture, plays its sound,
 * and subscribes again when the broadcast goes away (they reconnected).
 */
export class PeerScreen {
  readonly #options: PeerScreenOptions;
  readonly #abort = new AbortController();
  #participant: RemoteParticipant | undefined;
  #canvas: HTMLCanvasElement | undefined;
  #on = false;

  constructor(options: PeerScreenOptions) {
    this.#options = options;
  }

  /** Whether the peer shares a screen right now. */
  get on(): boolean {
    return this.#on;
  }

  setCanvas(canvas: HTMLCanvasElement | null): void {
    this.#canvas = canvas ?? undefined;
    this.#participant?.setCanvas(canvas);
  }

  /** Subscribes and follows the broadcast until `close()`. Never rejects. */
  async watch(): Promise<void> {
    const { signal } = this.#abort;
    while (!signal.aborted) {
      try {
        await this.#follow(signal);
      } catch (cause) {
        // `close()` or a closed session ends the watch; anything else is reported.
        if (!signal.aborted) this.#options.onError?.(toError(cause));
        return;
      }
      await pause(RESUBSCRIBE_MS, signal);
    }
  }

  /** One subscription, from the announcement to the broadcast going away. */
  async #follow(signal: AbortSignal): Promise<void> {
    const remote = await this.#options.session.subscribe(this.#options.path, signal);
    if (signal.aborted) {
      remote.close();
      return;
    }
    let ended!: () => void;
    const gone = new Promise<void>((resolve) => {
      ended = resolve;
    });
    signal.addEventListener("abort", ended, { once: true });
    const participant = new RemoteParticipant(remote, {
      playoutContext: this.#options.playoutContext,
      ...(this.#canvas ? { canvas: this.#canvas } : {}),
      onCamera: (on) => this.#set(on),
      onEnded: ended,
      ...(this.#options.onError
        ? { onPlayoutError: this.#options.onError, onVideoError: this.#options.onError }
        : {}),
    });
    this.#participant = participant;
    await gone;
    signal.removeEventListener("abort", ended);
    if (this.#participant === participant) this.#participant = undefined;
    attempt([() => participant.close()]);
    if (!signal.aborted) this.#set(false);
  }

  #set(on: boolean): void {
    if (on === this.#on || this.#abort.signal.aborted) return;
    this.#on = on;
    this.#options.onScreen?.(on);
  }

  close(): void {
    this.#abort.abort();
    this.#on = false;
    attempt([() => this.#participant?.close()]);
    this.#participant = undefined;
  }
}

function toError(cause: unknown): Error {
  return cause instanceof Error ? cause : new Error(String(cause));
}

function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) return resolve();
    const done = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal.addEventListener("abort", done);
  });
}
