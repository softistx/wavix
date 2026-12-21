import type * as Moq from "@moq/net";
import { type CameraOptions, CameraPublisher } from "./camera";
import { AUDIO_ENTRY, type Catalog, type VideoCatalogEntry } from "./catalog";
import type { WavixEvent } from "./events";
import {
  encodeObject,
  encodeVideoObject,
  type ObjectHeader,
  SAMPLE_RATE,
  type VideoHeader,
} from "./header";
import { type MicOptions, MicPublisher } from "./mic";
import { publishScreen, type ScreenOptions } from "./screen";
import { audioTimescale, audioTimestamp, videoTimescale, videoTimestamp } from "./time";

/** Delivery priorities, higher first: the voice outranks the events, which outrank the picture. */
export const AUDIO_PRIORITY = 200;
export const EVENTS_PRIORITY = 100;
export const VIDEO_PRIORITY = 50;

/** The writer side of a participant's broadcast: `catalog`, `audio`, `video` and `events` tracks. */
export class LocalBroadcast {
  readonly #broadcast: Moq.Broadcast.Producer;
  readonly #catalogTrack: Moq.Track.Producer;
  readonly #audio: Moq.Track.Producer;
  readonly #video: Moq.Track.Producer;
  readonly #events: Moq.Track.Producer;
  #catalog: Catalog = { audio: AUDIO_ENTRY };
  #group: Moq.Group.Producer | undefined;
  #videoGroup: Moq.Group.Producer | undefined;
  #lastTimestamp = 0;

  constructor(broadcast: Moq.Broadcast.Producer) {
    this.#broadcast = broadcast;
    this.#catalogTrack = broadcast.createTrack("catalog");
    this.#catalogTrack.writeJson(this.#catalog);
    this.#audio = broadcast.createTrack("audio", {
      timescale: audioTimescale(),
      priority: AUDIO_PRIORITY,
    });
    // Created now, written only while the camera is on, and always below the audio.
    this.#video = broadcast.createTrack("video", {
      timescale: videoTimescale(),
      priority: VIDEO_PRIORITY,
    });
    this.#events = broadcast.createTrack("events", { priority: EVENTS_PRIORITY });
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

  /** Ends the open audio group, so a later microphone on this broadcast starts a fresh one. */
  endAudio(): void {
    this.#group?.close();
    this.#group = undefined;
    this.#lastTimestamp = 0;
  }

  /**
   * Writes one encoded video frame. A key frame closes the current group and
   * opens the next one (one group per GOP); a delta frame with no group open
   * (before the first key frame, or after the camera went off) is dropped, as a
   * subscriber could not decode it.
   */
  writeVideo(header: VideoHeader, payload: Uint8Array): void {
    if (header.key) {
      this.#videoGroup?.close();
      this.#videoGroup = this.#video.appendGroup();
    }
    this.#videoGroup?.writeFrame({
      payload: encodeVideoObject(header, payload),
      timestamp: videoTimestamp(header.timestamp),
    });
  }

  /**
   * Says in the catalog that the camera is on (`entry`) or off (`undefined`).
   * Off also ends the open video group, so subscribers see the track stop.
   */
  setVideo(entry: VideoCatalogEntry | undefined): void {
    if (!entry) {
      this.#videoGroup?.close();
      this.#videoGroup = undefined;
    }
    this.#catalog = { audio: AUDIO_ENTRY, ...(entry ? { video: entry } : {}) };
    this.#catalogTrack.writeJson(this.#catalog);
  }

  sendEvent(event: WavixEvent): void {
    this.#events.writeJson(event);
  }

  /** Captures the microphone and publishes it as the `audio` track. */
  publishMic(stream: MediaStream, options?: MicOptions): Promise<MicPublisher> {
    return MicPublisher.start(this, stream, options);
  }

  /** Captures the camera, encodes it and publishes it as the `video` track. */
  publishCamera(stream: MediaStream, options?: CameraOptions): Promise<CameraPublisher> {
    return CameraPublisher.start(this, stream, options);
  }

  /**
   * Encodes a screen capture (`getDisplayMedia`) for text: up to 1920 x 1080,
   * a low adaptive frame rate and a long group. See `ScreenOptions`.
   */
  publishScreen(stream: MediaStream, options?: ScreenOptions): Promise<CameraPublisher> {
    return publishScreen(this, stream, options);
  }

  close(): void {
    this.#group?.close();
    this.#videoGroup?.close();
    this.#broadcast.close();
  }
}
