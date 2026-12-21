import { ActiveSpeaker, type ActiveSpeakerOptions } from "./active-speaker";
import type { CameraOptions, CameraPublisher } from "./camera";
import { CameraSlot } from "./camera-slot";
import type { LocalBroadcast } from "./local";
import type { MicPublisher } from "./mic";
import { RemoteParticipant } from "./participant";
import type { PlayoutStats } from "./playback";
import { type ScreenOptions, screenName, screenOwner } from "./screen";
import type { Session } from "./session";
import { attempt, rms, under } from "./util";
import type { VideoStats } from "./video-playback";

/** What a `RoomCall` needs of a `Session`; a seam for tests. */
export type RoomSession = Pick<Session, "publish" | "subscribe" | "close">;

/** The room refused or lost something; `code` says what, for a localised message. */
export type RoomErrorCode = "room-full" | "not-publishing" | "closed";

export class RoomError extends Error {
  readonly code: RoomErrorCode;
  constructor(code: RoomErrorCode, message: string) {
    super(message);
    this.name = "RoomError";
    this.code = code;
  }
}

/** Default cap on broadcasts played at once: each one costs a decoder and an audio node. */
export const DEFAULT_MAX_SUBSCRIPTIONS = 64;

export interface RoomCallOptions {
  /** A prefix under the dialled room, `""` for none. */
  root: string;
  /** The broadcast name this side publishes under the root. Only needed to publish. */
  me?: string;
  /** 48 kHz output context for every voice, created inside the user gesture. The caller closes it. */
  playoutContext: AudioContext;
  /** Most broadcasts played at once. Default {@link DEFAULT_MAX_SUBSCRIPTIONS}. */
  maxSubscriptions?: number;
  /** How the active speaker is picked. */
  speaker?: ActiveSpeakerOptions;
  /** A broadcast of the room arrived (its first catalog or voice frame came in). */
  onPeerJoined?: (name: string) => void;
  /** A broadcast of the room went away (not when this side unsubscribes). */
  onPeerLeft?: (name: string) => void;
  /** A subscription from `setSubscriptions` failed; the others go on. */
  onSubscribeError?: (name: string, error: Error) => void;
  /** A participant's camera went on or off. */
  onPeerCamera?: (name: string, on: boolean) => void;
  /**
   * A participant's screen went on or off. `name` is the participant (`u-bob`),
   * not the screen broadcast (`u-bob-screen`), which never reaches `onPeerCamera`.
   */
  onPeerScreen?: (name: string, on: boolean) => void;
  /** A participant's decoder or playout failed. */
  onPeerError?: (name: string, error: Error) => void;
  /** This side's microphone capture or encoder failed: it no longer publishes. */
  onPublishError?: (error: Error) => void;
  /**
   * This side's camera capture or encoder failed, or the browser ended its
   * track (the device was unplugged): it no longer publishes (it is already
   * stopped). The microphone, a screen share and the room go on.
   */
  onCameraError?: (error: Error) => void;
  /** The browser's own "stop sharing" ended this side's screen share (it is already stopped). */
  onScreenEnded?: () => void;
  /** This side's screen capture or encoder failed: it no longer shares (it is already stopped). */
  onScreenError?: (error: Error) => void;
}

export interface PublishOptions {
  /** The microphone, from `getUserMedia`. The caller owns it and stops its tracks. */
  stream: MediaStream;
  /** Context for the level meter and the AudioWorklet capture fallback. The caller closes it. */
  captureContext: AudioContext;
}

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

/** What `startCamera` takes: the stream and the encoder's options (size, frame rate, bitrate). */
export interface CameraShareOptions extends Omit<CameraOptions, "onError" | "onEnded"> {
  /** The camera, from `getUserMedia`. The caller owns it and stops its tracks. */
  stream: MediaStream;
}

interface Sharing {
  video: CameraPublisher;
  audio: MicPublisher | undefined;
}

interface Publishing {
  local: LocalBroadcast;
  mic: MicPublisher;
  analyser: AnalyserNode;
  meter: MediaStreamAudioSourceNode;
  block: Float32Array<ArrayBuffer>;
  stream: MediaStream;
}

/**
 * One side of a room with many listeners: a dynamic set of broadcasts played
 * at once (added and removed at run time), and an optional publisher of this
 * side's own microphone. A listen-only session simply never publishes.
 *
 * It builds on the same `RemoteParticipant` as the one-to-one `PeerCall`. It
 * owns the session (`close()` closes it) but not the audio contexts or the
 * microphone stream.
 *
 * It does not discover broadcasts: the application gives the names, from its
 * own roster (`subscribe`, `unsubscribe`, `setSubscriptions`). A name not yet
 * published is waited for until it is, or until it is unsubscribed.
 */
export class RoomCall {
  readonly #session: RoomSession;
  readonly #options: RoomCallOptions;
  readonly #max: number;
  readonly #participants = new Map<string, RemoteParticipant>();
  readonly #pending = new Map<string, AbortController>();
  readonly #canvases = new Map<string, HTMLCanvasElement>();
  readonly #speaker: ActiveSpeaker;
  #publishing: Publishing | undefined;
  /** The broadcast `<root>/<me>`, shared by the microphone and the camera; open while either holds it. */
  #local: LocalBroadcast | undefined;
  #claims = 0;
  readonly #camera = new CameraSlot();
  /** The screen broadcast, kept announced between shares so subscribers keep their subscription. */
  #screenLocal: LocalBroadcast | undefined;
  #sharing: Sharing | undefined;
  #closed = false;

  private constructor(session: RoomSession, options: RoomCallOptions) {
    this.#session = session;
    this.#options = options;
    this.#max = options.maxSubscriptions ?? DEFAULT_MAX_SUBSCRIPTIONS;
    this.#speaker = new ActiveSpeaker(options.speaker);
  }

  /** Starts a room session. Nothing is published or played until `startPublishing` and `subscribe`. */
  static join(session: RoomSession, options: RoomCallOptions): RoomCall {
    return new RoomCall(session, options);
  }

  /** Names currently played (arrived or not) or waited for. */
  get subscriptions(): readonly string[] {
    return [...new Set([...this.#participants.keys(), ...this.#pending.keys()])];
  }

  /** Whether this side publishes its microphone right now. */
  get publishing(): boolean {
    return this.#publishing !== undefined;
  }

  /** Whether this side publishes its camera right now. */
  get cameraOn(): boolean {
    return this.#camera.on;
  }

  /** Whether this side shares its screen right now. */
  get sharing(): boolean {
    return this.#sharing !== undefined;
  }

  /**
   * Plays the broadcast `name` under the root. Resolves once it is announced
   * and wired (not once it has spoken); a name already subscribed is a no-op.
   * Rejects with a `room-full` `RoomError` past the cap, or with the signal's
   * reason when `signal` aborts first.
   */
  async subscribe(name: string, signal?: AbortSignal): Promise<void> {
    if (this.#closed) throw new RoomError("closed", "The room is closed");
    if (this.#participants.has(name) || this.#pending.has(name)) return;
    if (this.#participants.size + this.#pending.size >= this.#max) {
      throw new RoomError("room-full", `Already playing ${this.#max} broadcasts`);
    }
    const abort = new AbortController();
    this.#pending.set(name, abort);
    const onOuterAbort = () => abort.abort(signal?.reason);
    signal?.addEventListener("abort", onOuterAbort, { once: true });
    try {
      const remote = await this.#session.subscribe(under(this.#options.root, name), abort.signal);
      if (this.#closed || abort.signal.aborted) {
        remote.close();
        abort.signal.throwIfAborted();
        return;
      }
      const canvas = this.#canvases.get(name);
      const o = this.#options;
      this.#participants.set(
        name,
        new RemoteParticipant(remote, {
          playoutContext: o.playoutContext,
          ...(canvas ? { canvas } : {}),
          onArrived: () => o.onPeerJoined?.(name),
          onCamera: (on) => {
            const owner = screenOwner(name);
            if (owner === undefined) o.onPeerCamera?.(name, on);
            else o.onPeerScreen?.(owner, on);
          },
          onPlayoutError: (error) => o.onPeerError?.(name, error),
          onVideoError: (error) => o.onPeerError?.(name, error),
          onEnded: () => {
            this.#drop(name);
            o.onPeerLeft?.(name);
          },
        }),
      );
    } finally {
      signal?.removeEventListener("abort", onOuterAbort);
      if (this.#pending.get(name) === abort) this.#pending.delete(name);
    }
  }

  /** Stops playing `name`, or stops waiting for it. No `onPeerLeft` call. */
  unsubscribe(name: string): void {
    this.#pending.get(name)?.abort(new RoomError("closed", "Unsubscribed"));
    this.#pending.delete(name);
    this.#drop(name);
  }

  #drop(name: string): void {
    const participant = this.#participants.get(name);
    this.#participants.delete(name);
    if (participant) attempt([() => participant.close()]);
  }

  /**
   * Makes the played set exactly `names`: subscribes the new ones (in
   * parallel, failures to `onSubscribeError`) and drops the others. Resolves
   * when every new subscription has settled.
   */
  async setSubscriptions(names: readonly string[]): Promise<void> {
    const wanted = new Set(names);
    for (const name of this.subscriptions) if (!wanted.has(name)) this.unsubscribe(name);
    await Promise.all(
      [...wanted].map((name) =>
        this.subscribe(name).catch((cause: unknown) => {
          if (this.#closed || (cause instanceof RoomError && cause.code === "closed")) return;
          this.#options.onSubscribeError?.(
            name,
            cause instanceof Error ? cause : new Error(String(cause)),
          );
        }),
      ),
    );
  }

  /** Draws `name`'s camera on `canvas` while it is on (`null` stops drawing). */
  setCanvas(name: string, canvas: HTMLCanvasElement | null): void {
    if (canvas) this.#canvases.set(name, canvas);
    else this.#canvases.delete(name);
    this.#participants.get(name)?.setCanvas(canvas);
  }

  /** Draws `name`'s screen (the broadcast `<name>-screen`) on `canvas` while it is shared. */
  setScreenCanvas(name: string, canvas: HTMLCanvasElement | null): void {
    this.setCanvas(screenName(name), canvas);
  }

  /** Whether `name`'s catalog lists a camera right now. */
  hasCamera(name: string): boolean {
    return this.#participants.get(name)?.camera ?? false;
  }

  /** Whether `name` shares a screen right now (and this side plays `<name>-screen`). */
  hasScreen(name: string): boolean {
    return this.#participants.get(screenName(name))?.camera ?? false;
  }

  /** Every played voice's level now (an RMS, 0 to 1, 0 when silent). */
  levels(): Map<string, number> {
    const levels = new Map<string, number>();
    if (this.#closed) return levels;
    for (const [name, participant] of this.#participants) {
      // A screen's sound is not a voice: it never takes the floor.
      if (screenOwner(name) === undefined) levels.set(name, participant.level());
    }
    return levels;
  }

  /** Who holds the floor now, with hysteresis; call it on every meter tick. */
  activeSpeaker(now: number = performance.now()): string | undefined {
    return this.#speaker.update(this.levels(), now);
  }

  /** What `name`'s voice did on this side. */
  playoutStats(name: string): PlayoutStats | undefined {
    return this.#participants.get(name)?.stats();
  }

  /** What `name`'s video did on this side, once it plays. */
  videoStats(name: string): VideoStats | undefined {
    return this.#participants.get(name)?.videoStats();
  }

  /**
   * Publishes the microphone as `<root>/<me>`. A second call replaces the
   * first. Rejects with `not-publishing` when the room was joined without `me`.
   */
  async startPublishing(publish: PublishOptions): Promise<void> {
    if (this.#closed) throw new RoomError("closed", "The room is closed");
    const me = this.#options.me;
    if (me === undefined)
      throw new RoomError("not-publishing", "This room was joined without a `me` name");
    this.stopPublishing();
    const local = this.#claim(me);
    let mic: MicPublisher;
    try {
      mic = await local.publishMic(publish.stream, {
        context: publish.captureContext,
        ...(this.#options.onPublishError ? { onError: this.#options.onPublishError } : {}),
      });
    } catch (cause) {
      this.#unclaim();
      throw cause;
    }
    if (this.#closed) {
      attempt([() => mic.stop(), () => this.#unclaim()]);
      return;
    }
    const analyser = publish.captureContext.createAnalyser();
    analyser.fftSize = 1024;
    const meter = publish.captureContext.createMediaStreamSource(publish.stream);
    meter.connect(analyser);
    this.#publishing = {
      local,
      mic,
      analyser,
      meter,
      block: new Float32Array(analyser.fftSize),
      stream: publish.stream,
    };
  }

  /**
   * Stops publishing the microphone; the room stays joined and the played set
   * is untouched. A camera on keeps going on the same broadcast.
   */
  stopPublishing(): void {
    const p = this.#publishing;
    this.#publishing = undefined;
    if (p) attempt([() => p.mic.stop(), () => p.meter.disconnect(), () => this.#unclaim()]);
  }

  /**
   * Publishes the camera as the `video` track of `<root>/<me>`, the broadcast
   * of the microphone, with or without a microphone published, beside a screen
   * share (its own broadcast). A second call replaces the first. Rejects with
   * `not-publishing` when the room was joined without `me`, and with whatever
   * the encoder throws (`UnsupportedBrowserError`); the room is left as it was.
   *
   * The browser is never asked for the camera here: the caller opens the
   * stream, owns it and stops its tracks. A failure or a track ended by the
   * browser stops the camera and calls `onCameraError`.
   */
  async startCamera(camera: CameraShareOptions): Promise<void> {
    if (this.#closed) throw new RoomError("closed", "The room is closed");
    const me = this.#options.me;
    if (me === undefined)
      throw new RoomError("not-publishing", "This room was joined without a `me` name");
    const { stream, ...encoding } = camera;
    // Hold the broadcast before dropping the old camera, so a replacement never closes it.
    const local = this.#claim(me);
    this.stopCamera();
    let started = false;
    try {
      started = await this.#camera.start(
        local,
        stream,
        {
          ...encoding,
          onError: (error) => {
            this.#cameraStopped();
            if (!this.#closed) this.#options.onCameraError?.(error);
          },
        },
        () => this.#closed,
      );
    } catch (cause) {
      this.#unclaim();
      throw cause;
    }
    if (started) this.#cameraClaim = true;
    else this.#unclaim();
  }

  /**
   * Stops publishing the camera: the group ends and the catalog drops `video`.
   * The microphone and a screen share go on. It does not stop the stream's
   * tracks: the caller owns it.
   */
  stopCamera(): void {
    this.#camera.stop();
    this.#cameraStopped();
  }

  #cameraClaim = false;

  /** The camera is no longer on: give back its hold on the broadcast. */
  #cameraStopped(): void {
    if (!this.#cameraClaim) return;
    this.#cameraClaim = false;
    this.#unclaim();
  }

  /** Takes a hold on `<root>/<me>`, announcing it first when nothing holds it. */
  #claim(me: string): LocalBroadcast {
    this.#claims += 1;
    this.#local ??= this.#session.publish(under(this.#options.root, me));
    return this.#local;
  }

  /** Gives a hold back; the last one closes the broadcast. */
  #unclaim(): void {
    this.#claims -= 1;
    if (this.#claims > 0) return;
    const local = this.#local;
    this.#local = undefined;
    attempt([() => local?.close()]);
  }

  /**
   * Shares a screen as its own broadcast `<root>/<me>-screen`, beside the
   * camera and microphone (which keep going). A second call replaces the first.
   * Rejects with `not-publishing` when the room was joined without `me`, and
   * with whatever the encoder throws (`UnsupportedBrowserError`).
   *
   * The share stops by itself, and `onScreenEnded` is called, when the browser's
   * own "stop sharing" ends the track.
   */
  async startScreenShare(share: ScreenShareOptions): Promise<void> {
    if (this.#closed) throw new RoomError("closed", "The room is closed");
    const me = this.#options.me;
    if (me === undefined)
      throw new RoomError("not-publishing", "This room was joined without a `me` name");
    this.stopScreenShare();
    const { stream, audio: wantAudio, captureContext, ...encoding } = share;
    this.#screenLocal ??= this.#session.publish(under(this.#options.root, screenName(me)));
    const local = this.#screenLocal;
    const stop = (after: (() => void) | undefined) => (error?: Error) => {
      this.stopScreenShare();
      if (error) this.#options.onScreenError?.(error);
      else after?.();
    };
    let video: CameraPublisher;
    try {
      video = await local.publishScreen(stream, {
        ...encoding,
        onEnded: () => stop(this.#options.onScreenEnded)(),
        onError: (error) => stop(undefined)(error),
      });
    } catch (cause) {
      this.#screenLocal = undefined;
      attempt([() => local.close()]);
      throw cause;
    }
    let audio: MicPublisher | undefined;
    if (wantAudio && stream.getAudioTracks().length > 0) {
      try {
        audio = await local.publishMic(stream, {
          ...(captureContext ? { context: captureContext } : {}),
          onError: (error) => stop(undefined)(error),
        });
      } catch {
        // A screen with no sound is still a screen share.
      }
    }
    if (this.#closed) {
      attempt([() => audio?.stop(), () => video.stop(), () => local.close()]);
      return;
    }
    this.#sharing = { video, audio };
    // The browser's "stop sharing" may have come while the audio started.
    if (stream.getVideoTracks()[0]?.readyState === "ended") {
      this.stopScreenShare();
      this.#options.onScreenEnded?.();
    }
  }

  /**
   * Stops sharing the screen. The broadcast stays announced with no picture,
   * so listeners keep their subscription for the next share. It does not stop
   * the capture's tracks: the caller owns the stream.
   */
  stopScreenShare(): void {
    const s = this.#sharing;
    this.#sharing = undefined;
    if (s) attempt([() => s.audio?.stop(), () => s.video.stop()]);
  }

  /** Stops sending (true) or resumes (false) this side's microphone while publishing. */
  setMuted(muted: boolean): void {
    for (const track of this.#publishing?.stream.getAudioTracks() ?? []) track.enabled = !muted;
  }

  /** This side's microphone level now (0 when not publishing). */
  localLevel(): number {
    const p = this.#publishing;
    return p && !this.#closed ? rms(p.analyser, p.block) : 0;
  }

  /** Stops publishing and playing and closes the session. Safe to call twice. */
  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    for (const abort of this.#pending.values())
      abort.abort(new RoomError("closed", "The room is closed"));
    this.#pending.clear();
    for (const name of [...this.#participants.keys()]) this.#drop(name);
    this.stopPublishing();
    this.stopCamera();
    this.stopScreenShare();
    const screen = this.#screenLocal;
    this.#screenLocal = undefined;
    attempt([() => screen?.close(), () => this.#session.close()]);
  }
}
