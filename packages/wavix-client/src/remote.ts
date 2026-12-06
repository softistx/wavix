import type * as Moq from "@moq/net";
import { parseEvent, type WavixEvent } from "./events";
import { RemoteAudio, type RemoteAudioOptions } from "./playback";

/** The reader side of a participant's broadcast. */
export class RemoteBroadcast {
  readonly #broadcast: Moq.Broadcast.Consumer;
  readonly #request: Moq.Origin.Requesting;

  constructor(broadcast: Moq.Broadcast.Consumer, request: Moq.Origin.Requesting) {
    this.#broadcast = broadcast;
    this.#request = request;
  }

  /** Decodes and plays the `audio` track. */
  playAudio(options?: RemoteAudioOptions): RemoteAudio {
    return new RemoteAudio(this.#broadcast.track("audio"), options);
  }

  /** Calls `listener` for each event on the `events` track until the broadcast ends. */
  onEvent(listener: (event: WavixEvent) => void): void {
    const track = this.#broadcast.track("events").subscribe().ordered();
    void (async () => {
      for (;;) {
        const value = await track.readJson().catch(() => undefined);
        if (value === undefined) return;
        const event = parseEvent(value);
        if (event) listener(event);
      }
    })();
  }

  close(): void {
    this.#broadcast.close();
    this.#request.close();
  }
}
