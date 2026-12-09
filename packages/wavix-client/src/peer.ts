import type { CameraPublisher } from "./camera";
import type { VideoCatalogEntry } from "./catalog";
import type { LocalBroadcast } from "./local";
import type { MicPublisher } from "./mic";
import type { PlayoutStats, RemoteAudio, RemoteAudioOptions } from "./playback";
import type { RemoteBroadcast } from "./remote";
import type { Session } from "./session";
import type { RemoteVideo, VideoStats } from "./video-playback";

/** What a `PeerCall` needs of a `Session`; a seam for tests. */
export type PeerSession = Pick<Session, "publish" | "subscribe" | "close">;

export interface PeerCallOptions {
  /** A prefix under the dialled room, `""` for none: names are relative to the room the relay roots the session at. */
  root: string;
  /** The broadcast this side publishes under the root, e.g. `u-alice`. */
  me: string;
  /** The broadcast the other person publishes under the root, e.g. `u-bob`. */
  peer: string;
  /** The microphone, from `getUserMedia`. The caller owns it and stops its tracks. */
  stream: MediaStream;
  /** 48 kHz output context for the peer's voice, created inside the user gesture. The caller closes it. */
  playoutContext: AudioContext;
  /** Context for the level meter and the AudioWorklet capture fallback. The caller closes it. */
  captureContext: AudioContext;
  /** The microphone capture or its encoder failed: this side no longer publishes. */
  onError?: (error: Error) => void;
  /** The peer's audio decoder or playout failed. */
  onPlayoutError?: (error: Error) => void;
  /** Called for every frame of the peer's voice as it arrives. */
  onFrame?: RemoteAudioOptions["onFrame"];
  /** Called when the peer's catalog gains (true) or loses (false) a `video` entry. */
  onRemoteCamera?: (on: boolean) => void;
  /** The camera capture or its encoder failed: this side no longer publishes video. The call goes on. */
  onCameraError?: (error: Error) => void;
  /** The peer's video decoder failed: its picture stops. The call goes on. */
  onVideoError?: (error: Error) => void;
}

/** A frame older than this no longer counts as the peer's voice (frames are 20 ms). */
const PEER_SILENCE_MS = 120;

/** A broadcast name under an optional root: `""` gives the bare name. */
function under(root: string, name: string): string {
  return root === "" ? name : `${root}/${name}`;
}

function rms(analyser: AnalyserNode, block: Float32Array<ArrayBuffer>): number {
  analyser.getFloatTimeDomainData(block);
  let sum = 0;
  for (const x of block) sum += x * x;
  return Math.sqrt(sum / block.length);
}

/** Runs each step on its own, so one that throws never skips the ones after it. */
function attempt(steps: readonly (() => unknown)[]): void {
  for (const step of steps) {
    try {
      const result = step();
      if (result instanceof Promise) result.catch(() => {});
    } catch {
      // already closed, or never opened
    }
  }
}

/**
 * One side of a one-to-one call over a connected `Session`: it publishes this
 * person's microphone as `<root>/<me>`, waits for `<root>/<peer>` to be
 * announced, plays it, and reports when it goes away.
 *
 * `PeerCall` owns the session (`close()` closes it) but not the microphone
 * stream or the audio contexts: the caller made them inside the user gesture
 * and keeps them across a reconnect.
 *
 * The room is symmetric: either person may join first, and the one who joins
 * first waits in `waitForPeer`.
 *
 * Video is optional and never ends the call: `startCamera` publishes a camera
 * stream as the `video` track (and says so in the catalog), `stopCamera` ends
 * it, and the peer's picture is drawn on the canvas given to
 * `setRemoteCanvas` while its catalog lists a camera.
 */
export class PeerCall {
  readonly #session: PeerSession;
  readonly #options: PeerCallOptions;
  readonly #mic: MicPublisher;
  readonly #analyser: AnalyserNode;
  readonly #meter: MediaStreamAudioSourceNode;
  readonly #block: Float32Array<ArrayBuffer>;
  readonly #local: Pick<LocalBroadcast, "publishCamera">;
  #camera: CameraPublisher | undefined;
  #remote: RemoteBroadcast | undefined;
  #audio: RemoteAudio | undefined;
  #video: RemoteVideo | undefined;
  #canvas: HTMLCanvasElement | undefined;
  #remoteEntry: VideoCatalogEntry | undefined;
  #lastFrameAt = Number.NEGATIVE_INFINITY;
  #closed = false;
  #leftListeners = new Set<() => void>();
  #stopWaiting: (() => void) | undefined;

  private constructor(
    session: PeerSession,
    options: PeerCallOptions,
    mic: MicPublisher,
    local: Pick<LocalBroadcast, "publishCamera">,
  ) {
    this.#local = local;
    this.#session = session;
    this.#options = options;
    this.#mic = mic;
    this.#analyser = options.captureContext.createAnalyser();
    this.#analyser.fftSize = 1024;
    this.#meter = options.captureContext.createMediaStreamSource(options.stream);
    this.#meter.connect(this.#analyser);
    this.#block = new Float32Array(this.#analyser.fftSize);
  }

  /** Publishes the microphone as `<root>/<me>`. Does not wait for the peer. */
  static async join(session: PeerSession, options: PeerCallOptions): Promise<PeerCall> {
    const local = session.publish(under(options.root, options.me));
    let mic: MicPublisher;
    try {
      mic = await local.publishMic(options.stream, {
        context: options.captureContext,
        ...(options.onError ? { onError: options.onError } : {}),
      });
    } catch (cause) {
      local.close();
      throw cause;
    }
    try {
      return new PeerCall(session, options, mic, local);
    } catch (cause) {
      attempt([() => mic.stop(), () => local.close()]);
      throw cause;
    }
  }

  /**
   * Resolves once the peer is really present: its broadcast is announced and
   * its first catalog or audio frame has arrived. A subscription handle alone
   * never counts, since a relay may answer it before anyone has joined.
   * Rejects with the signal's reason when `signal` aborts first, and resolves
   * quietly when the call is closed meanwhile.
   */
  async waitForPeer(signal?: AbortSignal): Promise<void> {
    const remote = await this.#session.subscribe(
      under(this.#options.root, this.#options.peer),
      signal,
    );
    if (this.#closed || signal?.aborted) {
      remote.close();
      signal?.throwIfAborted();
      return;
    }
    this.#remote = remote;
    let present!: () => void;
    const arrived = new Promise<void>((resolve) => {
      present = resolve;
    });
    this.#stopWaiting = present;
    this.#audio = remote.playAudio({
      context: this.#options.playoutContext,
      onFrame: (frame) => {
        this.#lastFrameAt = frame.receivedAt;
        present();
        this.#options.onFrame?.(frame);
      },
      ...(this.#options.onPlayoutError ? { onError: this.#options.onPlayoutError } : {}),
    });
    remote.onCatalog((catalog) => {
      if (this.#closed) return;
      present();
      const was = this.#remoteEntry !== undefined;
      this.#remoteEntry = catalog.video;
      this.#syncRemoteVideo();
      if (was !== (catalog.video !== undefined)) {
        this.#options.onRemoteCamera?.(catalog.video !== undefined);
      }
    });
    remote.onEnded(() => {
      if (this.#closed) return;
      for (const listener of this.#leftListeners) listener();
      this.#leftListeners.clear();
    });
    let onAbort: (() => void) | undefined;
    const aborted = new Promise<never>((_, reject) => {
      if (!signal) return;
      onAbort = () => reject(signal.reason);
      signal.addEventListener("abort", onAbort, { once: true });
    });
    try {
      await Promise.race([arrived, aborted]);
    } catch (cause) {
      attempt([() => this.#audio?.close(), () => this.#remote?.close()]);
      this.#audio = undefined;
      this.#remote = undefined;
      throw cause;
    } finally {
      if (onAbort) signal?.removeEventListener("abort", onAbort);
      this.#stopWaiting = undefined;
    }
  }

  /** Whether the peer's catalog lists a camera right now. */
  get remoteCamera(): boolean {
    return this.#remoteEntry !== undefined;
  }

  /**
   * Draws the peer's camera on `canvas` while it is on (`null` stops drawing).
   * Set it before or after the peer turns its camera on.
   */
  setRemoteCanvas(canvas: HTMLCanvasElement | null): void {
    if (canvas === (this.#canvas ?? null)) return;
    this.#video?.close();
    this.#video = undefined;
    this.#canvas = canvas ?? undefined;
    this.#syncRemoteVideo();
  }

  /** What the peer's video did on this side, once it plays. */
  videoStats(): VideoStats | undefined {
    return this.#video?.stats();
  }

  #syncRemoteVideo(): void {
    const entry = this.#remoteEntry;
    const canvas = this.#canvas;
    const remote = this.#remote;
    if (!entry || !canvas || !remote || this.#closed) {
      if (this.#video && !entry) {
        this.#video.clear();
        this.#video.close();
        this.#video = undefined;
      }
      return;
    }
    if (this.#video) return;
    try {
      this.#video = remote.playVideo({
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

  /**
   * Publishes `stream`'s camera as the `video` track and lists it in the
   * catalog. Rejects (and leaves the call as it was) when the browser cannot
   * encode video or the stream has no camera. The caller owns the stream and
   * stops its tracks. A camera already on is replaced.
   */
  async startCamera(stream: MediaStream): Promise<void> {
    if (this.#closed) return;
    this.#camera?.stop();
    this.#camera = undefined;
    const camera = await this.#local.publishCamera(stream, {
      onError: (error) => {
        if (this.#camera === camera) this.#camera = undefined;
        if (!this.#closed) this.#options.onCameraError?.(error);
      },
    });
    if (this.#closed) {
      camera.stop();
      return;
    }
    this.#camera = camera;
  }

  /** Stops publishing video: the group ends and the catalog drops `video`. The microphone is untouched. */
  stopCamera(): void {
    this.#camera?.stop();
    this.#camera = undefined;
  }

  /** Whether this side is publishing video right now. */
  get cameraOn(): boolean {
    return this.#camera !== undefined;
  }

  /** Calls `listener` once when the peer's broadcast goes away (not when this side closes). */
  onPeerLeft(listener: () => void): void {
    this.#leftListeners.add(listener);
  }

  /** Stops sending (true) or resumes (false) this side's microphone. The room stays joined. */
  setMuted(muted: boolean): void {
    for (const track of this.#options.stream.getAudioTracks()) track.enabled = !muted;
  }

  /** This side's microphone level now: an RMS, 0 to 1 (not normalised). */
  localLevel(): number {
    return this.#closed ? 0 : rms(this.#analyser, this.#block);
  }

  /** The peer's voice level now: an RMS, 0 to 1 (0 when it is silent or absent). */
  remoteLevel(): number {
    const audio = this.#audio;
    if (!audio || this.#closed) return 0;
    return performance.now() - this.#lastFrameAt < PEER_SILENCE_MS ? audio.stats().level : 0;
  }

  /** What the peer's audio did on this side. */
  playoutStats(): PlayoutStats | undefined {
    return this.#audio?.stats();
  }

  /** Stops publishing and playing and closes the session. Safe to call twice. */
  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.#stopWaiting?.();
    this.#leftListeners.clear();
    attempt([
      () => this.#camera?.stop(),
      () => this.#video?.close(),
      () => this.#audio?.close(),
      () => this.#remote?.close(),
      () => this.#mic.stop(),
      () => this.#meter.disconnect(),
      () => this.#session.close(),
    ]);
  }
}
