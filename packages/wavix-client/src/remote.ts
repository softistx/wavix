import type * as Moq from "@moq/net";
import { type Catalog, parseCatalog } from "./catalog";
import { parseEvent, type WavixEvent } from "./events";
import { RemoteAudio, type RemoteAudioOptions } from "./playback";
import { RemoteVideo, type RemoteVideoOptions } from "./video-playback";

/** The reader side of a participant's broadcast. */
export class RemoteBroadcast {
  readonly #broadcast: Moq.Broadcast.Consumer;
  readonly #request: Moq.Origin.Requesting;
  readonly #listeners = new Set<(event: WavixEvent) => void>();
  readonly #endListeners = new Set<() => void>();
  readonly #audio = new Set<RemoteAudio>();
  readonly #catalogListeners = new Set<(catalog: Catalog) => void>();
  #catalog: Catalog | undefined;
  #readingCatalog = false;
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
   * Decodes the `video` track and draws it to `options.canvas`. Call it once
   * the catalog lists a `video` entry (`onCatalog`), passing that entry as
   * `options.config`; close the returned `RemoteVideo` when the camera goes off.
   */
  playVideo(options: RemoteVideoOptions): RemoteVideo {
    return new RemoteVideo(this.#broadcast.track("video"), options);
  }

  /**
   * Calls `listener` with the publisher's catalog now (when one already
   * arrived) and each time it changes, until the broadcast ends. A person's
   * catalog gains a `video` entry when the camera goes on and loses it when it
   * goes off.
   */
  onCatalog(listener: (catalog: Catalog) => void): void {
    this.#catalogListeners.add(listener);
    if (this.#catalog) this.#callCatalog(listener, this.#catalog);
    this.#readCatalog();
  }

  #callCatalog(listener: (catalog: Catalog) => void, catalog: Catalog): void {
    try {
      listener(catalog);
    } catch (error) {
      console.error("wavix: a catalog listener threw", error);
    }
  }

  #readCatalog(): void {
    if (this.#readingCatalog) return;
    this.#readingCatalog = true;
    const track = this.#broadcast.track("catalog").subscribe().ordered();
    void (async () => {
      while (!this.#closing) {
        const value = await track.readJson().catch(() => undefined);
        if (value === undefined) return;
        const catalog = parseCatalog(value);
        if (!catalog) continue;
        this.#catalog = catalog;
        for (const listener of this.#catalogListeners) this.#callCatalog(listener, catalog);
      }
    })();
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
   * left the room or its route died), not when this side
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
    // `closed` settles when this request's handle on the broadcast is closed:
    // the publisher left, or its route died. Our own `close()` is told apart
    // by `#closing`. (The request's `active` handle is not watched: it also
    // changes when the relay's blind answer is replaced by the announced
    // route right after connecting, which is not the agent leaving.)
    const settled = () => {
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
    };
    void Promise.resolve(this.#broadcast.closed).then(settled, settled);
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
    this.#catalogListeners.clear();
    this.#broadcast.close();
    this.#request.close();
  }
}
