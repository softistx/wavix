import { CameraSlot } from "./camera-slot";
import type { LocalBroadcast } from "./local";
import type { MicPublisher } from "./mic";
import { RemoteParticipant } from "./participant";
import { PeerScreen } from "./peer-screen";
import type { PlayoutStats, RemoteAudioOptions } from "./playback";
import { screenName } from "./screen";
import { type ScreenShareOptions, ScreenSlot } from "./screen-slot";
import type { Session } from "./session";
import { attempt, rms, under } from "./util";
import type { VideoStats } from "./video-playback";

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
  /**
   * Also watch the peer's screen (`<root>/<peer>-screen`): draw it on
   * `setRemoteScreenCanvas` and play its sound. Default false. The tokens must
   * let this side subscribe to it.
   */
  peerScreen?: boolean;
  /** The peer's screen went on or off (needs `peerScreen`). */
  onRemoteScreen?: (on: boolean) => void;
  /** The browser's own "stop sharing" ended this side's screen share (it is already stopped). */
  onScreenEnded?: () => void;
  /** This side's screen capture or encoder failed: it no longer shares. The call goes on. */
  onScreenError?: (error: Error) => void;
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
 *
 * A screen share is optional too: `startScreenShare` publishes a capture as its
 * own broadcast, `<root>/<me>-screen`, and `peerScreen` watches the peer's.
 */
export class PeerCall {
  readonly #session: PeerSession;
  readonly #options: PeerCallOptions;
  readonly #mic: MicPublisher;
  readonly #analyser: AnalyserNode;
  readonly #meter: MediaStreamAudioSourceNode;
  readonly #block: Float32Array<ArrayBuffer>;
  readonly #local: Pick<LocalBroadcast, "publishCamera">;
  readonly #camera = new CameraSlot();
  readonly #screen = new ScreenSlot();
  readonly #peerScreen: PeerScreen | undefined;
  #participant: RemoteParticipant | undefined;
  #canvas: HTMLCanvasElement | undefined;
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
    if (options.peerScreen) {
      this.#peerScreen = new PeerScreen({
        session,
        path: under(options.root, screenName(options.peer)),
        playoutContext: options.playoutContext,
        onScreen: options.onRemoteScreen,
        onError: options.onVideoError,
      });
      void this.#peerScreen.watch();
    }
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
    let present!: () => void;
    const arrived = new Promise<void>((resolve) => {
      present = resolve;
    });
    this.#stopWaiting = present;
    this.#participant = new RemoteParticipant(remote, {
      playoutContext: this.#options.playoutContext,
      ...(this.#canvas ? { canvas: this.#canvas } : {}),
      onArrived: present,
      ...(this.#options.onFrame ? { onFrame: this.#options.onFrame } : {}),
      ...(this.#options.onPlayoutError ? { onPlayoutError: this.#options.onPlayoutError } : {}),
      ...(this.#options.onRemoteCamera ? { onCamera: this.#options.onRemoteCamera } : {}),
      ...(this.#options.onVideoError ? { onVideoError: this.#options.onVideoError } : {}),
      onEnded: () => {
        for (const listener of this.#leftListeners) listener();
        this.#leftListeners.clear();
      },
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
      attempt([() => this.#participant?.close()]);
      this.#participant = undefined;
      throw cause;
    } finally {
      if (onAbort) signal?.removeEventListener("abort", onAbort);
      this.#stopWaiting = undefined;
    }
  }

  /** Whether the peer's catalog lists a camera right now. */
  get remoteCamera(): boolean {
    return this.#participant?.camera ?? false;
  }

  /**
   * Draws the peer's camera on `canvas` while it is on (`null` stops drawing).
   * Set it before or after the peer turns its camera on.
   */
  setRemoteCanvas(canvas: HTMLCanvasElement | null): void {
    if (canvas === (this.#canvas ?? null)) return;
    this.#canvas = canvas ?? undefined;
    this.#participant?.setCanvas(canvas);
  }

  /** What the peer's video did on this side, once it plays. */
  videoStats(): VideoStats | undefined {
    return this.#participant?.videoStats();
  }

  /**
   * Publishes `stream`'s camera as the `video` track and lists it in the
   * catalog. Rejects (and leaves the call as it was) when the browser cannot
   * encode video or the stream has no camera. The caller owns the stream and
   * stops its tracks. A camera already on is replaced.
   */
  async startCamera(stream: MediaStream): Promise<void> {
    if (this.#closed) return;
    await this.#camera.start(
      this.#local,
      stream,
      {
        onError: (error) => {
          if (!this.#closed) this.#options.onCameraError?.(error);
        },
      },
      () => this.#closed,
    );
  }

  /** Stops publishing video: the group ends and the catalog drops `video`. The microphone is untouched. */
  stopCamera(): void {
    this.#camera.stop();
  }

  /** Whether this side is publishing video right now. */
  get cameraOn(): boolean {
    return this.#camera.on;
  }

  /**
   * Shares a screen as its own broadcast `<root>/<me>-screen`, beside the
   * microphone and camera (which keep going). A second call replaces the first.
   * Rejects with whatever the encoder throws (`UnsupportedBrowserError`),
   * leaving the call as it was. The caller owns the stream and stops its
   * tracks.
   */
  async startScreenShare(share: ScreenShareOptions): Promise<void> {
    if (this.#closed) return;
    await this.#screen.start(
      () => this.#session.publish(under(this.#options.root, screenName(this.#options.me))),
      share,
      { onEnded: this.#options.onScreenEnded, onError: this.#options.onScreenError },
      () => this.#closed,
    );
  }

  /** Stops sharing the screen; its broadcast stays announced for the next share. */
  stopScreenShare(): void {
    this.#screen.stop();
  }

  /** Whether this side shares its screen right now. */
  get sharing(): boolean {
    return this.#screen.on;
  }

  /** Whether the peer shares a screen right now (needs `peerScreen`). */
  get remoteScreen(): boolean {
    return this.#peerScreen?.on ?? false;
  }

  /** Draws the peer's shared screen on `canvas` while it is on (`null` stops drawing). */
  setRemoteScreenCanvas(canvas: HTMLCanvasElement | null): void {
    this.#peerScreen?.setCanvas(canvas);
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
    return this.#closed ? 0 : (this.#participant?.level() ?? 0);
  }

  /** What the peer's audio did on this side. */
  playoutStats(): PlayoutStats | undefined {
    return this.#participant?.stats();
  }

  /** Stops publishing and playing and closes the session. Safe to call twice. */
  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.#stopWaiting?.();
    this.#leftListeners.clear();
    attempt([
      () => this.#camera.stop(),
      () => this.#screen.close(),
      () => this.#peerScreen?.close(),
      () => this.#participant?.close(),
      () => this.#mic.stop(),
      () => this.#meter.disconnect(),
      () => this.#session.close(),
    ]);
  }
}
