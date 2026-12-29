import type { CameraPublisher } from "./camera";
import type { LocalBroadcast } from "./local";
import type { MicPublisher } from "./mic";
import type { ScreenOptions } from "./screen";
import { attempt } from "./util";

export interface ScreenShareOptions extends ScreenOptions {
  /** The capture, from `captureScreen()` or `getDisplayMedia`. The caller owns it and stops its tracks. */
  stream: MediaStream;
  /**
   * Also publish the capture's audio (tab or system sound) when it has some.
   * Default false. Needs `captureContext`.
   */
  audio?: boolean;
  /** Context for the audio capture fallback; only used with `audio`. The caller closes it. */
  captureContext?: AudioContext;
}

/** How a share that ends on its own is reported (it is already stopped). */
export interface ScreenSlotHooks {
  /** The browser's own "stop sharing" ended the track. */
  onEnded?: (() => void) | undefined;
  /** The screen capture or its encoder failed. */
  onError?: ((error: Error) => void) | undefined;
}

interface Sharing {
  video: CameraPublisher;
  audio: MicPublisher | undefined;
}

/**
 * The one screen share a call or a room side publishes, as its own broadcast:
 * starting replaces the one on, and a share the browser or the encoder ended
 * is stopped before it is reported. The broadcast stays announced between
 * shares, so subscribers keep their subscription. Shared by `PeerCall` and
 * `RoomCall`.
 */
export class ScreenSlot {
  #local: LocalBroadcast | undefined;
  #sharing: Sharing | undefined;
  #generation = 0;

  /** Whether a screen is being shared right now. */
  get on(): boolean {
    return this.#sharing !== undefined;
  }

  /**
   * Publishes `share.stream` on the broadcast `announce` opens (only when none
   * is held). Rejects, closing that broadcast, with whatever the encoder
   * throws. Resolves with nothing left running when a later `start` or a
   * `stop()` came first, or `abandoned()` says the owner went away.
   */
  async start(
    announce: () => LocalBroadcast,
    share: ScreenShareOptions,
    hooks: ScreenSlotHooks,
    abandoned: () => boolean,
  ): Promise<void> {
    this.stop();
    const generation = this.#generation;
    const { stream, audio: wantAudio, captureContext, ...encoding } = share;
    this.#local ??= announce();
    const local = this.#local;
    const failed = (error: Error) => {
      this.stop();
      hooks.onError?.(error);
    };
    let video: CameraPublisher;
    try {
      video = await local.publishScreen(stream, {
        ...encoding,
        onEnded: () => {
          this.stop();
          hooks.onEnded?.();
        },
        onError: failed,
      });
    } catch (cause) {
      this.#drop(local);
      throw cause;
    }
    let audio: MicPublisher | undefined;
    if (wantAudio && stream.getAudioTracks().length > 0) {
      try {
        audio = await local.publishMic(stream, {
          ...(captureContext ? { context: captureContext } : {}),
          onError: failed,
        });
      } catch {
        // A screen with no sound is still a screen share.
      }
    }
    if (generation !== this.#generation || abandoned()) {
      stopBoth({ video, audio });
      if (abandoned()) this.#drop(local);
      return;
    }
    this.#sharing = { video, audio };
    // The browser's "stop sharing" may have come while the audio started.
    if (stream.getVideoTracks()[0]?.readyState === "ended") {
      this.stop();
      hooks.onEnded?.();
    }
  }

  /** Stops the share; the broadcast stays announced. Does not stop the stream's tracks. */
  stop(): void {
    this.#generation += 1;
    const sharing = this.#sharing;
    this.#sharing = undefined;
    if (sharing) stopBoth(sharing);
  }

  /** Stops the share and closes the broadcast, when the call or room closes. */
  close(): void {
    this.stop();
    const local = this.#local;
    if (local) this.#drop(local);
  }

  #drop(local: LocalBroadcast): void {
    if (this.#local === local) this.#local = undefined;
    attempt([() => local.close()]);
  }
}

function stopBoth({ video, audio }: Sharing): void {
  attempt([() => audio?.stop(), () => video.stop()]);
}
