import type * as Moq from "@moq/net";
import { parseEvent, type WavixEvent } from "./events";
import { RemoteAudio, type RemoteAudioOptions } from "./playback";

/** The reader side of a participant's broadcast. */
export class RemoteBroadcast {
  readonly #broadcast: Moq.Broadcast.Consumer;
  readonly #request: Moq.Origin.Requesting;
  readonly #listeners = new Set<(event: WavixEvent) => void>();
  readonly #endListeners = new Set<() => void>();
  readonly #audio = new Set<RemoteAudio>();
  #reading = false;
  #watching = false;
  #closing = false;
  #ended = false;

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

  /**
   * Calls `listener` for each event on the `events` track until the broadcast ends.
   * A listener that throws is reported (`console.error`) and skipped for that
   * event; the others, and the next events, are not affected.
   */
  onEvent(listener: (event: WavixEvent) => void): void {
    this.#listeners.add(listener);
    this.#readEvents();
  }

  /**
   * Calls `listener` once when the publisher's broadcast goes away (the agent
   * left the room, or republished under the same path), not when this side
   * calls `close()`. Called at once when it already ended.
   */
  onEnded(listener: () => void): void {
    if (this.#ended) {
      listener();
      return;
    }
    this.#endListeners.add(listener);
    this.#watchEnd();
  }

  #watchEnd(): void {
    if (this.#watching) return;
    this.#watching = true;
    const broadcast = this.#broadcast;
    const request = this.#request;
    const gone = new Promise<void>((resolve) => {
      void Promise.resolve(broadcast.closed).then(
        () => resolve(),
        () => resolve(),
      );
      void (async () => {
        // `active` is this request's view of the path: undefined once the
        // route died, another handle once a republish took the path.
        while (!this.#closing && request.active.peek() === broadcast) {
          await request.active.changed();
        }
        resolve();
      })().catch(() => resolve());
    });
    void gone.then(() => {
      if (this.#closing || this.#ended) return;
      this.#ended = true;
      for (const listener of this.#endListeners) {
        try {
          listener();
        } catch (error) {
          console.error("wavix: an end listener threw", error);
        }
      }
      this.#endListeners.clear();
    });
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
          for (const audio of this.#audio) {
            try {
              audio.interrupt(event.groupId);
            } catch (error) {
              console.error("wavix: interrupt failed", error);
            }
          }
        }
        for (const listener of this.#listeners) {
          try {
            listener(event);
          } catch (error) {
            console.error("wavix: an event listener threw", error);
          }
        }
      }
    })();
  }

  close(): void {
    this.#closing = true;
    this.#endListeners.clear();
    this.#broadcast.close();
    this.#request.close();
  }
}
