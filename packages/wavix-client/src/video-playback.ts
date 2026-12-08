import type * as Moq from "@moq/net";
import type { VideoCatalogEntry } from "./catalog";
import { decodeVideoObject, VIDEO_TIMESCALE, type VideoHeader } from "./header";
import { UnsupportedBrowserError } from "./support";

export interface RemoteVideoOptions {
  /** Where the picture is drawn. Resized to the frame's size when it changes. */
  canvas: HTMLCanvasElement;
  /** The peer's `video` catalog entry: the codec and size to configure the decoder with. */
  config: VideoCatalogEntry;
  /**
   * A decoded frame older than this many milliseconds (counted from the moment
   * its object arrived) is dropped instead of drawn (default 250).
   */
  maxLateMs?: number;
  /** Called for every frame drawn. */
  onFrame?: (frame: { header: VideoHeader; groupId: number; receivedAt: number }) => void;
  /**
   * The decoder failed and the picture stopped for good. Called once; the
   * `RemoteVideo` has already released what it held.
   */
  onError?: (error: Error) => void;
}

/** What the video playback has done so far. */
export interface VideoStats {
  /** Objects that reached the client. */
  received: number;
  /** Frames drawn on the canvas. */
  drawn: number;
  /** Frames dropped: late, or skipped while waiting for a key frame. */
  dropped: number;
  /** Groups that started without a key frame and were skipped. */
  skippedGroups: number;
  /** Size of the latest frame drawn. */
  width: number;
  height: number;
}

interface Pending {
  header: VideoHeader;
  groupId: number;
  receivedAt: number;
}

/** Frames queued in the decoder past this many mean it is behind: wait for the next key frame. */
const MAX_DECODE_QUEUE = 8;
/** Arrival records kept for frames the decoder may never output. */
const MAX_PENDING = 240;

function attempt(step: () => unknown): void {
  try {
    const result = step();
    if (result instanceof Promise) result.catch(() => {});
  } catch {
    // already closed
  }
}

/**
 * Decodes the peer's `video` track (WebCodecs) and draws it to a canvas.
 *
 * Each group starts with a key frame; the frames of a group that arrive before
 * one are skipped, so a subscriber that joins mid-GOP, or a group whose first
 * object was lost, never feeds the decoder a picture it cannot rebuild. A
 * frame decoded later than `maxLateMs` after it arrived is dropped, and a
 * decoder that falls behind skips to the next key frame, so the picture
 * catches up instead of lagging.
 */
export class RemoteVideo {
  readonly #options: RemoteVideoOptions;
  readonly #decoder: VideoDecoder;
  readonly #pending = new Map<number, Pending>();
  readonly #stats: VideoStats = {
    received: 0,
    drawn: 0,
    dropped: 0,
    skippedGroups: 0,
    width: 0,
    height: 0,
  };
  #subscriber: Moq.Track.Subscriber | undefined;
  #newest = -1;
  #closed = false;

  constructor(track: Moq.Track.Consumer, options: RemoteVideoOptions) {
    if (typeof VideoDecoder === "undefined" || typeof EncodedVideoChunk === "undefined") {
      throw new UnsupportedBrowserError(
        "this browser has no WebCodecs VideoDecoder (Chromium 94+, Firefox 130+ or Safari 26+ is needed)",
      );
    }
    this.#options = options;
    this.#decoder = new VideoDecoder({
      output: (frame) => this.#draw(frame),
      error: (error) => this.#fail(error),
    });
    this.#decoder.configure({
      codec: options.config.codec,
      codedWidth: options.config.width,
      codedHeight: options.config.height,
      optimizeForLatency: true,
    });
    this.#subscriber = track.subscribe();
    this.#read(this.#subscriber).catch((cause) => this.#fail(cause));
  }

  async #read(subscriber: Moq.Track.Subscriber): Promise<void> {
    while (!this.#closed) {
      const group = await subscriber.recvGroup().catch(() => undefined);
      if (!group) return;
      this.#newest = Math.max(this.#newest, group.sequence);
      this.#readGroup(group).catch((cause) => this.#fail(cause));
    }
  }

  async #readGroup(group: Moq.Group.Consumer): Promise<void> {
    let keyed = false;
    let skipped = 0;
    while (!this.#closed) {
      // A newer group took over: this one is history.
      if (group.sequence < this.#newest) return;
      const frame = await group.readFrame().catch(() => undefined);
      if (!frame || group.sequence < this.#newest) return;
      let object: ReturnType<typeof decodeVideoObject>;
      try {
        object = decodeVideoObject(frame.payload);
      } catch {
        continue; // a malformed object is skipped, the picture goes on
      }
      const { header, payload } = object;
      if (this.#closed || this.#decoder.state !== "configured") return;
      this.#stats.received += 1;
      if (!keyed) {
        if (!header.key) {
          skipped += 1;
          this.#stats.dropped += 1;
          if (skipped === 1) this.#stats.skippedGroups += 1;
          continue;
        }
        keyed = true;
        // A key frame resets whatever the decoder was behind on.
      } else if (this.#decoder.decodeQueueSize > MAX_DECODE_QUEUE) {
        // Behind: drop the rest of this group; the next one starts with a key frame.
        keyed = false;
        skipped += 1;
        this.#stats.dropped += 1;
        continue;
      }
      // Microseconds on the sender's clock; the decoder hands it back untouched,
      // which pairs a decoded picture with the object it came from.
      const timestamp = Math.round((header.timestamp * 1_000_000) / VIDEO_TIMESCALE);
      this.#pending.set(timestamp, {
        header,
        groupId: group.sequence,
        receivedAt: performance.now(),
      });
      if (this.#pending.size > MAX_PENDING) {
        const oldest = this.#pending.keys().next();
        if (!oldest.done) this.#pending.delete(oldest.value);
      }
      this.#decoder.decode(
        new EncodedVideoChunk({ type: header.key ? "key" : "delta", timestamp, data: payload }),
      );
    }
  }

  #draw(frame: VideoFrame): void {
    try {
      const meta = this.#pending.get(frame.timestamp);
      if (meta) {
        // Insertion order is arrival order: forget this frame and any the decoder skipped.
        for (const key of [...this.#pending.keys()]) {
          this.#pending.delete(key);
          if (key === frame.timestamp) break;
        }
      }
      const late = meta !== undefined && performance.now() - meta.receivedAt > this.#maxLate();
      if (late || this.#closed) {
        this.#stats.dropped += 1;
        return;
      }
      const canvas = this.#options.canvas;
      const width = frame.displayWidth;
      const height = frame.displayHeight;
      if (canvas.width !== width) canvas.width = width;
      if (canvas.height !== height) canvas.height = height;
      canvas.getContext("2d")?.drawImage(frame, 0, 0, width, height);
      this.#stats.drawn += 1;
      this.#stats.width = width;
      this.#stats.height = height;
      if (meta) {
        this.#options.onFrame?.({
          header: meta.header,
          groupId: meta.groupId,
          receivedAt: meta.receivedAt,
        });
      }
    } catch (cause) {
      this.#fail(cause);
    } finally {
      attempt(() => frame.close());
    }
  }

  #maxLate(): number {
    return this.#options.maxLateMs ?? 250;
  }

  /** A snapshot of what the playback has done so far. */
  stats(): VideoStats {
    return { ...this.#stats };
  }

  /** Blanks the canvas (the peer turned the camera off). */
  clear(): void {
    const { canvas } = this.#options;
    attempt(() => canvas.getContext("2d")?.clearRect(0, 0, canvas.width, canvas.height));
  }

  #release(): void {
    this.#closed = true;
    this.#pending.clear();
    const subscriber = this.#subscriber;
    if (subscriber) attempt(() => subscriber.close());
    if (this.#decoder.state !== "closed") attempt(() => this.#decoder.close());
  }

  #fail(cause: unknown): void {
    if (this.#closed) return;
    this.#release();
    this.#options.onError?.(cause instanceof Error ? cause : new Error(String(cause)));
  }

  /** Stops reading and releases the decoder. Safe to call twice. The canvas keeps its last picture. */
  close(): void {
    this.#release();
  }
}
