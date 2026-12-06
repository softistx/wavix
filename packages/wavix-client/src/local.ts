import type * as Moq from "@moq/net";
import type { WavixEvent } from "./events";
import { encodeObject, type ObjectHeader, SAMPLE_RATE } from "./header";
import { type MicOptions, MicPublisher } from "./mic";
import { audioTimescale, audioTimestamp } from "./time";

/** The writer side of a participant's broadcast: `catalog`, `audio` and `events` tracks. */
export class LocalBroadcast {
  readonly #broadcast: Moq.Broadcast.Producer;
  readonly #audio: Moq.Track.Producer;
  readonly #events: Moq.Track.Producer;
  #group: Moq.Group.Producer | undefined;
  #lastTimestamp = 0;

  constructor(broadcast: Moq.Broadcast.Producer) {
    this.#broadcast = broadcast;
    broadcast
      .createTrack("catalog")
      .writeJson({ audio: { codec: "opus", sampleRate: SAMPLE_RATE, channels: 1 } });
    this.#audio = broadcast.createTrack("audio", { timescale: audioTimescale(), priority: 200 });
    this.#events = broadcast.createTrack("events", { priority: 100 });
    broadcast.announce();
  }

  /** Writes one Opus frame; a new group starts after a silence (talk spurt). */
  writeAudio(header: ObjectHeader, opus: Uint8Array): void {
    const silent = header.timestamp - this.#lastTimestamp > (SAMPLE_RATE * 60) / 1000;
    this.#lastTimestamp = header.timestamp;
    if (!this.#group || silent) {
      this.#group?.close();
      this.#group = this.#audio.appendGroup();
    }
    this.#group.writeFrame({
      payload: encodeObject(header, opus),
      timestamp: audioTimestamp(header.timestamp),
    });
  }

  sendEvent(event: WavixEvent): void {
    this.#events.writeJson(event);
  }

  /** Captures the microphone and publishes it as the `audio` track. */
  publishMic(stream: MediaStream, options?: MicOptions): Promise<MicPublisher> {
    return MicPublisher.start(this, stream, options);
  }

  close(): void {
    this.#group?.close();
    this.#broadcast.close();
  }
}
