import type * as Moq from "@moq/net";
import { decodeObject, type ObjectHeader, SAMPLE_RATE } from "./header";
import { Playout } from "./playout";

export interface RemoteAudioOptions {
  /** Jitter buffer target in milliseconds (default 60). */
  jitterMs?: number;
  /** Audio queued beyond this many milliseconds is dropped (default 1000). */
  maxAheadMs?: number;
  /** Called for every received frame, before it plays. */
  onFrame?: (frame: ReceivedFrame) => void;
  /**
   * The output `AudioContext` (48 kHz). Create it inside the user gesture that
   * starts the session so the browser lets it run; the caller closes it.
   * Without one, `RemoteAudio` makes its own and closes it.
   */
  context?: AudioContext;
  /**
   * The decoder or the playout failed and the audio stopped for good. Called
   * once; the `RemoteAudio` has already released what it held.
   */
  onError?: (error: Error) => void;
}

export interface ReceivedFrame {
  header: ObjectHeader;
  /** The reply's audio group (the MoQ group sequence): the `groupId` of its `interrupted` event. */
  groupId: number;
  /** `performance.now()` (ms) when the object reached the client. */
  receivedAt: number;
  /** Time between now and the scheduled start of this frame's playout (ms). */
  playoutDelayMs: number;
  /** The audio output pipeline's own latency (ms), when the browser reports it. */
  outputLatencyMs: number;
  /** Root mean square of the frame's samples (0 to 1). */
  level: number;
}

/** What the playout has done so far, for a level meter or a headless check. */
export interface PlayoutStats {
  /** Objects that reached the client. */
  received: number;
  /** Frames decoded and scheduled on the audio output. */
  played: number;
  /** Frames dropped because the buffer was too deep. */
  dropped: number;
  /** Times the buffer ran dry and restarted. */
  underruns: number;
  /** Frames still scheduled on the audio output (not yet played to their end or cut). */
  scheduled: number;
  /** Frames whose decoded output could not be matched to their metadata (should stay 0). */
  unmatched: number;
  /** Loudest frame so far (RMS, 0 to 1). */
  peakLevel: number;
  /** Level of the latest frame (RMS, 0 to 1). */
  level: number;
  /** `performance.now()` (ms) when the first frame is due to sound. */
  firstPlayAt: number | undefined;
}

interface Pending {
  header: ObjectHeader;
  groupId: number;
  receivedAt: number;
}

/** Spacing of the ids the decoder carries, in microseconds (one Opus frame). */
const ID_STEP_US = 20_000;

/** Decodes Opus objects with WebCodecs and plays them through a jitter buffer. */
export class RemoteAudio {
  readonly #context: AudioContext;
  readonly #ownsContext: boolean;
  readonly #decoder: AudioDecoder;
  readonly #options: RemoteAudioOptions;
  /**
   * What each frame handed to the decoder was, by the unique timestamp it
   * carries (the decoder gives it back with the decoded audio), so a frame
   * is never matched to another's group or header.
   */
  readonly #pending = new Map<number, Pending>();
  #nextId = 0;
  /** The scheduled sources, with the reply they belong to and when they end (audio clock). */
  readonly #sources = new Map<AudioBufferSourceNode, { groupId: number; end: number }>();
  readonly #playout: Playout;
  #closed = false;
  #stats: PlayoutStats = {
    received: 0,
    played: 0,
    dropped: 0,
    underruns: 0,
    scheduled: 0,
    unmatched: 0,
    peakLevel: 0,
    level: 0,
    firstPlayAt: undefined,
  };

  constructor(track: Moq.Track.Consumer, options: RemoteAudioOptions = {}) {
    this.#options = options;
    this.#ownsContext = options.context === undefined;
    this.#context =
      options.context ?? new AudioContext({ sampleRate: SAMPLE_RATE, latencyHint: "interactive" });
    this.#playout = new Playout({
      jitterS: (options.jitterMs ?? 60) / 1000,
      maxAheadS: (options.maxAheadMs ?? 1000) / 1000,
    });
    this.#decoder = new AudioDecoder({
      output: (data) => this.#play(data),
      error: (error) => this.#fail(error),
    });
    this.#decoder.configure({ codec: "opus", sampleRate: SAMPLE_RATE, numberOfChannels: 1 });
    this.#context.resume().catch(() => {});
    this.#read(track.subscribe()).catch((cause) => this.#fail(cause));
  }

  async #read(subscriber: Moq.Track.Subscriber): Promise<void> {
    while (!this.#closed) {
      const group = await subscriber.recvGroup().catch(() => undefined);
      if (!group) return;
      this.#readGroup(group).catch((cause) => this.#fail(cause));
    }
  }

  async #readGroup(group: Moq.Group.Consumer): Promise<void> {
    while (!this.#closed) {
      if (!this.#playout.accepts(group.sequence)) return;
      const frame = await group.readFrame().catch(() => undefined);
      if (!frame || !this.#playout.accepts(group.sequence)) return;
      let object: ReturnType<typeof decodeObject>;
      try {
        object = decodeObject(frame.payload);
      } catch {
        continue; // a malformed object is skipped, the reply goes on
      }
      const { header, payload } = object;
      // Nothing to decode into once the decoder closed (an error, or `close()`).
      if (this.#closed || this.#decoder.state !== "configured") return;
      this.#stats.received += 1;
      const id = this.#nextId++ * ID_STEP_US;
      this.#pending.set(id, { header, groupId: group.sequence, receivedAt: performance.now() });
      this.#decoder.decode(
        new EncodedAudioChunk({
          type: "key",
          timestamp: id,
          data: payload,
        }),
      );
    }
  }

  #play(data: AudioData): void {
    try {
      this.#schedule(data);
    } catch (cause) {
      this.#fail(cause);
    } finally {
      closeQuietly(data);
    }
  }

  #schedule(data: AudioData): void {
    const meta = this.#match(data.timestamp);
    if (meta && !this.#playout.accepts(meta.groupId)) return;
    const receivedAt = meta?.receivedAt ?? performance.now();
    const context = this.#context;
    const buffer = context.createBuffer(1, data.numberOfFrames, SAMPLE_RATE);
    const samples = new Float32Array(data.numberOfFrames);
    data.copyTo(samples, { planeIndex: 0, format: "f32-planar" });
    buffer.copyToChannel(samples, 0);
    const duration = data.numberOfFrames / SAMPLE_RATE;

    let sum = 0;
    for (const x of samples) sum += x * x;
    const level = Math.sqrt(sum / Math.max(1, samples.length));

    const now = context.currentTime;
    const slot = this.#playout.schedule(now, duration);
    if (!slot) {
      this.#stats.dropped += 1;
      return;
    }
    if (slot.restarted && this.#stats.played > 0) this.#stats.underruns += 1;
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.connect(context.destination);
    // A frame without metadata (never expected) joins the newest reply's group.
    const groupId = meta?.groupId ?? Number.MAX_SAFE_INTEGER;
    this.#sources.set(source, { groupId, end: slot.start + duration });
    source.onended = () => {
      this.#sources.delete(source);
      this.#stats.scheduled = this.#sources.size;
    };
    source.start(slot.start);

    const playoutDelayMs = (slot.start - now) * 1000;
    const stats = this.#stats;
    stats.played += 1;
    stats.scheduled = this.#sources.size;
    stats.level = level;
    stats.peakLevel = Math.max(stats.peakLevel, level);
    stats.firstPlayAt ??= receivedAt + playoutDelayMs;
    if (meta) {
      this.#options.onFrame?.({
        header: meta.header,
        groupId: meta.groupId,
        receivedAt,
        playoutDelayMs,
        outputLatencyMs: ((context.outputLatency || 0) + context.baseLatency) * 1000,
        level,
      });
    }
  }

  /**
   * The metadata of the frame the decoder just output. The decoder returns
   * the timestamp it was given (to the microsecond); frames it dropped (older ids) are forgotten.
   * Without a match (a decoder that rewrites timestamps) the oldest pending
   * frame stands in, and `unmatched` counts it.
   */
  #match(timestamp: number): Pending | undefined {
    // The decoder rebuilds timestamps from sample counts, up to a microsecond off.
    const id = Math.round(timestamp / ID_STEP_US) * ID_STEP_US;
    const meta = this.#pending.get(id);
    if (meta) {
      for (const key of this.#pending.keys()) {
        if (key > id) break;
        this.#pending.delete(key);
      }
      return meta;
    }
    this.#stats.unmatched += 1;
    const oldest = this.#pending.keys().next();
    if (oldest.done) return undefined;
    const fallback = this.#pending.get(oldest.value);
    this.#pending.delete(oldest.value);
    return fallback;
  }

  /** A snapshot of what the playout has done so far. */
  stats(): PlayoutStats {
    return { ...this.#stats };
  }

  /**
   * Drops everything queued: every scheduled source stops at once and the next
   * frame starts a fresh buffer, so old and new audio never overlap. It does
   * not refuse late frames of the reply; `interrupt(groupId)` does that.
   */
  flush(): void {
    this.#stopSources();
    this.#playout.reset();
  }

  /**
   * The agent cut reply `groupId` off (an `interrupted` event): silences what
   * is already scheduled and drops the reply's frames still on their way.
   */
  interrupt(groupId: number): void {
    let keepUntil = 0;
    for (const [source, info] of this.#sources) {
      if (info.groupId > groupId) {
        keepUntil = Math.max(keepUntil, info.end);
        continue;
      }
      try {
        source.stop();
      } catch {
        // already ended
      }
      // Dropped from `scheduled` when the browser reports it ended.
    }
    this.#playout.interrupt(groupId, keepUntil);
  }

  #stopSources(): void {
    for (const source of this.#sources.keys()) {
      try {
        source.stop();
      } catch {
        // already ended
      }
    }
  }

  /** Stops reading and releases the decoder and the context; each step on its own, so one failure skips none. */
  #release(): void {
    this.#closed = true;
    this.#stopSources();
    try {
      if (this.#decoder.state !== "closed") this.#decoder.close();
    } catch {
      // already closed
    }
    if (this.#ownsContext && this.#context.state !== "closed") {
      this.#context.close().catch(() => {});
    }
  }

  #fail(cause: unknown): void {
    if (this.#closed) return;
    this.#release();
    this.#options.onError?.(cause instanceof Error ? cause : new Error(String(cause)));
  }

  /** Stops playing and releases the decoder. Safe to call twice, or after a decode error. */
  close(): void {
    this.#release();
  }
}

function closeQuietly(data: AudioData): void {
  try {
    data.close();
  } catch {
    // already closed
  }
}
