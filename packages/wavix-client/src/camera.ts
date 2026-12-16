import type { VideoCatalogEntry } from "./catalog";
import { VIDEO_TIMESCALE } from "./header";
import type { LocalBroadcast } from "./local";
import { UnsupportedBrowserError } from "./support";

// MediaStreamTrackProcessor is Chromium-only and missing from lib.dom.
interface TrackProcessor {
  readable: ReadableStream<VideoFrame>;
}
declare const MediaStreamTrackProcessor: new (init: { track: MediaStreamTrack }) => TrackProcessor;

/** The largest frame sent, whatever the camera gives. */
export const MAX_WIDTH = 1280;
export const MAX_HEIGHT = 720;
export const VIDEO_FPS = 24;
/** About 1.2 Mbit/s: a 720p call picture the relay's per-session cap must allow (see the relay README). */
export const VIDEO_BITRATE = 1_200_000;
/** One key frame, and so one MoQ group, every 2 seconds. */
export const KEY_FRAME_INTERVAL_MS = 2000;

/** The encoders tried in order: VP8 first, then H.264 (baseline, Annex B; level 3.1, or 4.0 past 720p). */
function candidates(size: {
  width: number;
  height: number;
}): readonly { codec: string; extra?: Partial<VideoEncoderConfig> }[] {
  const level = size.width * size.height > MAX_WIDTH * MAX_HEIGHT ? "avc1.420028" : "avc1.42001f";
  return [{ codec: "vp8" }, { codec: level, extra: { avc: { format: "annexb" } } }];
}

/** A delta frame above this share of the average frame size says the picture is moving. */
const BUSY_SHARE = 0.1;

export interface CameraOptions {
  /** The capture or the encoder failed (or the camera was unplugged): the camera no longer publishes. */
  onError?: (error: Error) => void;
  /** Frame size ceiling (default 1280 x 720). The picture keeps its aspect ratio. */
  maxWidth?: number;
  maxHeight?: number;
  /** Frames per second sent (default 24). */
  fps?: number;
  /** Target bitrate in bit/s (default 1 200 000). */
  bitrate?: number;
  /** Time between key frames, and so between groups (default 2000 ms). */
  keyFrameIntervalMs?: number;
  /**
   * Adaptive rate: the lowest frames per second sent while the picture holds
   * still. The rate rises to `fps` while delta frames come out large (the
   * picture moves) and falls back to `minFps` once they are small again.
   * Default: no adaptation, `fps` always.
   */
  minFps?: number;
  /**
   * The track ended on its own (the camera was unplugged, or the browser's own
   * "stop sharing" was used). The publisher stops itself first. Without it an
   * ended track is reported through `onError`.
   */
  onEnded?: () => void;
}

/** The size to encode: the camera's, shrunk to fit the ceiling, with even sides. */
export function fitSize(
  width: number,
  height: number,
  maxWidth: number,
  maxHeight: number,
): { width: number; height: number } {
  const scale = Math.min(1, maxWidth / width, maxHeight / height);
  const even = (n: number) => Math.max(2, Math.floor((n * scale) / 2) * 2);
  return { width: even(width), height: even(height) };
}

async function encoderConfig(
  size: { width: number; height: number },
  options: Required<Pick<CameraOptions, "fps" | "bitrate">>,
): Promise<VideoEncoderConfig> {
  for (const { codec, extra } of candidates(size)) {
    const config: VideoEncoderConfig = {
      codec,
      ...size,
      framerate: options.fps,
      bitrate: options.bitrate,
      latencyMode: "realtime",
      ...extra,
    };
    const support = await VideoEncoder.isConfigSupported(config).catch(() => undefined);
    if (support?.supported) return config;
  }
  throw new UnsupportedBrowserError("this browser cannot encode VP8 or H.264 with WebCodecs");
}

function attempt(step: () => unknown): void {
  try {
    const result = step();
    if (result instanceof Promise) result.catch(() => {});
  } catch {
    // already closed
  }
}

/**
 * Encodes a camera (or screen) stream (WebCodecs, VP8 or H.264) and writes it to a local
 * broadcast: at most 1280 x 720 at 24 fps and about 1.2 Mbit/s, a key frame
 * every 2 seconds, and one MoQ group per key frame. Capture uses
 * `MediaStreamTrackProcessor` where it exists (Chromium) and
 * `requestVideoFrameCallback` over a hidden `<video>` elsewhere.
 *
 * Starting it puts `video` in the broadcast's catalog; `stop()` ends the group
 * and takes it out. A later `start` begins with a key frame.
 */
export class CameraPublisher {
  readonly #local: LocalBroadcast;
  readonly #encoder: VideoEncoder;
  readonly #onError: ((error: Error) => void) | undefined;
  readonly #track: MediaStreamTrack;
  readonly #intervalUs: number;
  readonly #slowIntervalUs: number;
  readonly #busyBytes: number;
  readonly #onTrackEnded: (() => void) | undefined;
  #busy = true;
  readonly #keyEveryUs: number;
  #entry: VideoCatalogEntry | undefined;
  #reader: ReadableStreamDefaultReader<VideoFrame> | undefined;
  #teardown: (() => void) | undefined;
  #sequence = 0;
  #stopped = false;
  #firstUs: number | undefined;
  #lastFedUs: number | undefined;
  #lastKeyUs: number | undefined;
  readonly #onEnded = () => {
    if (this.#onTrackEnded && !this.#stopped) {
      this.stop();
      this.#onTrackEnded();
    } else this.#fail(new Error("the camera stopped"));
  };

  private constructor(
    local: LocalBroadcast,
    track: MediaStreamTrack,
    config: VideoEncoderConfig,
    options: CameraOptions,
  ) {
    this.#local = local;
    this.#track = track;
    this.#onError = options.onError;
    const fps = options.fps ?? VIDEO_FPS;
    this.#intervalUs = 1_000_000 / fps;
    this.#slowIntervalUs = 1_000_000 / Math.min(fps, options.minFps ?? fps);
    this.#busyBytes = ((options.bitrate ?? VIDEO_BITRATE) / 8 / fps) * BUSY_SHARE;
    this.#onTrackEnded = options.onEnded;
    this.#keyEveryUs = (options.keyFrameIntervalMs ?? KEY_FRAME_INTERVAL_MS) * 1000;
    this.#entry = {
      codec: config.codec,
      width: config.width,
      height: config.height,
      fps,
    };
    this.#encoder = new VideoEncoder({
      output: (chunk) => this.#onChunk(chunk),
      error: (error) => this.#fail(error),
    });
    this.#encoder.configure(config);
  }

  static async start(
    local: LocalBroadcast,
    stream: MediaStream,
    options: CameraOptions = {},
  ): Promise<CameraPublisher> {
    const track = stream.getVideoTracks()[0];
    if (!track) throw new Error("the stream has no video track");
    if (typeof VideoEncoder === "undefined" || typeof VideoFrame === "undefined") {
      throw new UnsupportedBrowserError(
        "this browser has no WebCodecs VideoEncoder (Chromium 94+, Firefox 130+ or Safari 26+ is needed)",
      );
    }
    const settings = track.getSettings();
    const size = fitSize(
      settings.width ?? MAX_WIDTH,
      settings.height ?? MAX_HEIGHT,
      options.maxWidth ?? MAX_WIDTH,
      options.maxHeight ?? MAX_HEIGHT,
    );
    const config = await encoderConfig(size, {
      fps: options.fps ?? VIDEO_FPS,
      bitrate: options.bitrate ?? VIDEO_BITRATE,
    });
    const publisher = new CameraPublisher(local, track, config, options);
    try {
      if (typeof MediaStreamTrackProcessor !== "undefined") {
        publisher.#readTrack(track);
      } else {
        await publisher.#captureWithElement(track);
      }
    } catch (cause) {
      publisher.#entry = undefined;
      publisher.stop();
      throw cause;
    }
    track.addEventListener("ended", publisher.#onEnded);
    local.setVideo(publisher.#entry);
    return publisher;
  }

  #readTrack(track: MediaStreamTrack): void {
    const reader = new MediaStreamTrackProcessor({ track }).readable.getReader();
    this.#reader = reader;
    void (async () => {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) return;
        this.#feed(value);
      }
    })().catch((cause) => this.#fail(cause));
  }

  async #captureWithElement(track: MediaStreamTrack): Promise<void> {
    const video = document.createElement("video") as HTMLVideoElement;
    if (typeof video.requestVideoFrameCallback !== "function") {
      throw new UnsupportedBrowserError(
        "this browser has neither MediaStreamTrackProcessor nor requestVideoFrameCallback",
      );
    }
    video.muted = true;
    video.playsInline = true;
    video.srcObject = new MediaStream([track]);
    let handle = 0;
    this.#teardown = () => {
      attempt(() => video.cancelVideoFrameCallback(handle));
      attempt(() => video.pause());
      video.srcObject = null;
    };
    await video.play();
    const onFrame = () => {
      if (this.#stopped) return;
      try {
        // The media clock of a live stream is not reliable: stamp with the page's.
        this.#feed(new VideoFrame(video, { timestamp: Math.round(performance.now() * 1000) }));
      } catch (cause) {
        this.#fail(cause);
        return;
      }
      handle = video.requestVideoFrameCallback(onFrame);
    };
    handle = video.requestVideoFrameCallback(onFrame);
  }

  /** Hands one captured frame to the encoder (or drops it) and releases it. */
  #feed(frame: VideoFrame): void {
    try {
      if (this.#stopped || this.#encoder.state === "closed") return;
      const at = frame.timestamp;
      this.#firstUs ??= at;
      // The camera may run faster than the send rate, or the encoder behind: drop, never queue.
      const interval = this.#busy ? this.#intervalUs : this.#slowIntervalUs;
      if (this.#lastFedUs !== undefined && at - this.#lastFedUs < interval * 0.9) return;
      if (this.#encoder.encodeQueueSize > 3) return;
      const key = this.#lastKeyUs === undefined || at - this.#lastKeyUs >= this.#keyEveryUs;
      if (key) this.#lastKeyUs = at;
      this.#lastFedUs = at;
      this.#encoder.encode(frame, { keyFrame: key });
    } catch (cause) {
      this.#fail(cause);
    } finally {
      attempt(() => frame.close());
    }
  }

  #fail(cause: unknown): void {
    if (this.#stopped) return;
    const error = cause instanceof Error ? cause : new Error(String(cause));
    this.stop();
    this.#onError?.(error);
  }

  #onChunk(chunk: EncodedVideoChunk): void {
    if (this.#stopped) return;
    if (chunk.type === "delta") this.#busy = chunk.byteLength > this.#busyBytes;
    const data = new Uint8Array(chunk.byteLength);
    chunk.copyTo(data);
    const elapsedUs = chunk.timestamp - (this.#firstUs ?? chunk.timestamp);
    this.#local.writeVideo(
      {
        sequence: this.#sequence++,
        timestamp: Math.round((elapsedUs * VIDEO_TIMESCALE) / 1_000_000),
        key: chunk.type === "key",
      },
      data,
    );
  }

  /** The catalog entry this publisher declared (the codec actually in use). */
  get entry(): VideoCatalogEntry | undefined {
    return this.#entry;
  }

  /**
   * Stops capturing, closes the encoder, ends the open group and takes `video`
   * out of the catalog. It does not stop the camera's tracks: the caller owns
   * the stream. Safe to call twice.
   */
  stop(): void {
    if (this.#stopped) return;
    this.#stopped = true;
    attempt(() => this.#track.removeEventListener("ended", this.#onEnded));
    const reader = this.#reader;
    if (reader) attempt(() => reader.cancel());
    const teardown = this.#teardown;
    if (teardown) attempt(teardown);
    if (this.#encoder.state !== "closed") attempt(() => this.#encoder.close());
    if (this.#entry) attempt(() => this.#local.setVideo(undefined));
  }
}
