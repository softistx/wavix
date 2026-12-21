import type { CameraOptions, CameraPublisher } from "./camera";
import type { LocalBroadcast } from "./local";

/**
 * The one camera a call or a room side publishes: starting replaces the one
 * on, a failure or a track ended by the browser clears it before it is
 * reported, and a start that a later start or a `stop()` overtook is undone.
 * Shared by `PeerCall` and `RoomCall`.
 */
export class CameraSlot {
  #camera: CameraPublisher | undefined;
  #generation = 0;

  /** Whether a camera is publishing right now. */
  get on(): boolean {
    return this.#camera !== undefined;
  }

  /**
   * Publishes `stream`'s camera on `local`. Rejects (leaving the slot empty)
   * when the browser cannot encode video or the stream has no camera.
   * Resolves `false`, with nothing left running, when a later `start` or a
   * `stop()` came first or `abandoned()` says the owner went away.
   */
  async start(
    local: Pick<LocalBroadcast, "publishCamera">,
    stream: MediaStream,
    options: CameraOptions,
    abandoned: () => boolean,
  ): Promise<boolean> {
    this.stop();
    const generation = this.#generation;
    const camera: CameraPublisher = await local.publishCamera(stream, {
      ...options,
      onError: (error) => {
        if (this.#camera === camera) this.#camera = undefined;
        options.onError?.(error);
      },
    });
    if (generation !== this.#generation || abandoned()) {
      camera.stop();
      return false;
    }
    this.#camera = camera;
    return true;
  }

  /** Stops publishing video: the group ends and the catalog drops `video`. Does not stop the stream's tracks. */
  stop(): void {
    this.#generation += 1;
    const camera = this.#camera;
    this.#camera = undefined;
    camera?.stop();
  }
}
