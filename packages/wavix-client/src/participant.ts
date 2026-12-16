import type { VideoCatalogEntry } from "./catalog";
import type { PlayoutStats, ReceivedFrame, RemoteAudio } from "./playback";
import type { RemoteBroadcast } from "./remote";
import { VOICE_SILENCE_MS } from "./util";
import type { RemoteVideo, VideoStats } from "./video-playback";

export interface RemoteParticipantOptions {
  /** 48 kHz output context for the voice, created inside the user gesture. The caller closes it. */
  playoutContext: AudioContext;
  /** The canvas to draw the camera on from the start (`setCanvas` changes it later). */
  canvas?: HTMLCanvasElement;
  /** Called for every frame of the voice as it arrives. */
  onFrame?: (frame: ReceivedFrame) => void;
  /** Called once, when the first catalog or voice frame proves the participant is really there. */
  onArrived?: () => void;
  /** The catalog gained (true) or lost (false) a `video` entry. */
  onCamera?: (on: boolean) => void;
  /** The voice's decoder or playout failed. */
  onPlayoutError?: (error: Error) => void;
  /** The video decoder failed: the picture stops. */
  onVideoError?: (error: Error) => void;
  /** The participant's broadcast went away (not when this side closes). */
  onEnded?: () => void;
}

/**
 * One remote participant of a call or a room: its voice played, its level, and
 * its camera drawn on a canvas while its catalog lists one. The shared part of
 * `PeerCall` (one) and `RoomCall` (many).
 *
 * It owns the `RemoteBroadcast` it is given and closes it with `close()`.
 */
export class RemoteParticipant {
  readonly #remote: RemoteBroadcast;
  readonly #options: RemoteParticipantOptions;
  readonly #audio: RemoteAudio;
  #video: RemoteVideo | undefined;
  #canvas: HTMLCanvasElement | undefined;
  #entry: VideoCatalogEntry | undefined;
  #lastFrameAt = Number.NEGATIVE_INFINITY;
  #arrived = false;
  #closed = false;

  constructor(remote: RemoteBroadcast, options: RemoteParticipantOptions) {
    this.#remote = remote;
    this.#options = options;
    this.#canvas = options.canvas;
    this.#audio = remote.playAudio({
      context: options.playoutContext,
      onFrame: (frame) => {
        this.#lastFrameAt = frame.receivedAt;
        this.#arrive();
        options.onFrame?.(frame);
      },
      ...(options.onPlayoutError ? { onError: options.onPlayoutError } : {}),
    });
    remote.onCatalog((catalog) => {
      if (this.#closed) return;
      this.#arrive();
      const was = this.#entry !== undefined;
      this.#entry = catalog.video;
      this.#syncVideo();
      if (was !== (catalog.video !== undefined)) options.onCamera?.(catalog.video !== undefined);
    });
    remote.onEnded(() => {
      if (!this.#closed) options.onEnded?.();
    });
  }

  #arrive(): void {
    if (this.#arrived || this.#closed) return;
    this.#arrived = true;
    this.#options.onArrived?.();
  }

  /** Whether the first catalog or voice frame has arrived. */
  get arrived(): boolean {
    return this.#arrived;
  }

  /** Whether the catalog lists a camera right now. */
  get camera(): boolean {
    return this.#entry !== undefined;
  }

  /** Draws the camera on `canvas` while it is on (`null` stops drawing). */
  setCanvas(canvas: HTMLCanvasElement | null): void {
    if (canvas === (this.#canvas ?? null)) return;
    this.#video?.close();
    this.#video = undefined;
    this.#canvas = canvas ?? undefined;
    this.#syncVideo();
  }

  #syncVideo(): void {
    const entry = this.#entry;
    const canvas = this.#canvas;
    if (!entry || !canvas || this.#closed) {
      if (this.#video && !entry) {
        this.#video.clear();
        this.#video.close();
        this.#video = undefined;
      }
      return;
    }
    if (this.#video) return;
    try {
      this.#video = this.#remote.playVideo({
        canvas,
        config: entry,
        onError: (error) => {
          this.#video = undefined;
          if (!this.#closed) this.#options.onVideoError?.(error);
        },
      });
    } catch (error) {
      this.#options.onVideoError?.(error instanceof Error ? error : new Error(String(error)));
    }
  }

  /** The voice level now: an RMS, 0 to 1 (0 when it is silent). */
  level(): number {
    if (this.#closed) return 0;
    return performance.now() - this.#lastFrameAt < VOICE_SILENCE_MS ? this.#audio.stats().level : 0;
  }

  /** What the voice did on this side. */
  stats(): PlayoutStats {
    return this.#audio.stats();
  }

  /** What the video did on this side, once it plays. */
  videoStats(): VideoStats | undefined {
    return this.#video?.stats();
  }

  /** Stops the voice and the picture and closes the broadcast. Safe to call twice. */
  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    for (const step of [
      () => this.#video?.close(),
      () => this.#audio.close(),
      () => this.#remote.close(),
    ]) {
      try {
        step();
      } catch {
        // already closed
      }
    }
  }
}
