import type * as Moq from "@moq/net";
import { parseEvent, type WavixEvent } from "./events";
import { RemoteAudio, type RemoteAudioOptions } from "./playback";

/** The reader side of a participant's broadcast. */
export class RemoteBroadcast {
  readonly #broadcast: Moq.Broadcast.Consumer;
  readonly #request: Moq.Origin.Requesting;
  readonly #listeners = new Set<(event: WavixEvent) => void>();
  readonly #audio = new Set<RemoteAudio>();
  #reading = false;

  constructor(broadcast: Moq.Broadcast.Consumer, request: Moq.Origin.Requesting) {
    this.#broadcast = broadcast;
    this.#request = request;
  }

  /**
   * Decodes and plays the `audio` track. An `interrupted` event silences the
   * playout of the group it names at once.
   */
  playAudio(options?: RemoteAudioOptions): RemoteAudio {
    const audio = new RemoteAudio(this.#broadcast.track("audio"), options);
    this.#audio.add(audio);
    this.#readEvents();
    return audio;
  }

  /** Calls `listener` for each event on the `events` track until the broadcast ends. */
  onEvent(listener: (event: WavixEvent) => void): void {
    this.#listeners.add(listener);
    this.#readEvents();
  }

  /** One reader of the `events` track, shared by every listener and the playout. */
  #readEvents(): void {
    if (this.#reading) return;
    this.#reading = true;
    const track = this.#broadcast.track("events").subscribe().ordered();
    void (async () => {
      for (;;) {
        const value = await track.readJson().catch(() => undefined);
        if (value === undefined) return;
        const event = parseEvent(value);
        if (!event) continue;
        if (event.type === "interrupted") {
          for (const audio of this.#audio) audio.interrupt(event.groupId);
        }
        for (const listener of this.#listeners) listener(event);
      }
    })();
  }

  close(): void {
    this.#broadcast.close();
    this.#request.close();
  }
}
